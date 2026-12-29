pub(crate) mod previews;

use std::{
    cell::Cell,
    collections::HashMap,
    error::Error,
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    rc::Rc,
};

use notify::{EventKind, RecursiveMode, Watcher};
use smithay::reexports::calloop::{EventLoop, channel, ping::make_ping};

use crate::wayland::Session;

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Entry {
    #[serde(with = "encoded_path")]
    pub path: PathBuf,
    pub directory: bool,
}

mod encoded_path {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::{
        ffi::OsString,
        path::{Path, PathBuf},
    };

    pub fn serialize<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
        path.as_os_str().serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PathBuf, D::Error> {
        OsString::deserialize(deserializer).map(PathBuf::from)
    }
}

pub(crate) fn directory() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".config"));
    let dirs = fs::read_to_string(config.join("user-dirs.dirs")).unwrap_or_default();
    for line in dirs.lines() {
        let Some(value) = line.trim().strip_prefix("XDG_DESKTOP_DIR=") else {
            continue;
        };
        let value = value.trim();
        let Some(value) = value
            .strip_prefix('"')
            .and_then(|value| value.strip_suffix('"'))
        else {
            continue;
        };
        let (base, suffix) = if let Some(suffix) = value.strip_prefix("$HOME/") {
            (home.clone(), suffix)
        } else if let Some(suffix) = value.strip_prefix('/') {
            (PathBuf::from("/"), suffix)
        } else if value == "$HOME" {
            return None;
        } else {
            continue;
        };
        let mut path = String::new();
        let mut chars = suffix.chars();
        while let Some(character) = chars.next() {
            if character == '\\' {
                path.extend(chars.next());
            } else {
                path.push(character);
            }
        }
        let path = base.join(path);
        return (path != home).then_some(path);
    }
    Some(home.join("Desktop"))
}

enum Scan {
    Missing,
    Complete(Vec<Entry>, HashMap<PathBuf, previews::Stamp>),
    Failed(std::io::Error),
    Partial(std::io::Error),
}

fn entries(directory: &Path) -> Scan {
    let list = match fs::read_dir(directory) {
        Ok(list) => list,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Scan::Missing,
        Err(e) => return Scan::Failed(e),
    };
    let mut entries = Vec::new();
    for item in list {
        let entry = match item {
            Ok(v) => v,
            Err(e) => return Scan::Partial(e),
        };
        if entry.file_name().as_encoded_bytes().starts_with(b".") {
            continue;
        }
        let kind = match entry.file_type() {
            Ok(v) => v,
            Err(e) => return Scan::Partial(e),
        };
        let path = entry.path();
        let directory = kind.is_dir() || (kind.is_symlink() && path.is_dir());
        if directory || kind.is_file() || kind.is_symlink() {
            entries.push(Entry { path, directory });
        }
    }
    entries.sort_unstable_by(|a, b| b.directory.cmp(&a.directory).then(a.path.cmp(&b.path)));
    let stamps = entries
        .iter()
        .filter(|e| !e.directory)
        .filter_map(|e| previews::Stamp::read(&e.path).map(|s| (e.path.clone(), s)))
        .collect();
    Scan::Complete(entries, stamps)
}

#[test]
fn desktop_scan_distinguishes_missing_empty_and_failed() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("desktop");
    assert!(matches!(entries(&path), Scan::Missing));
    fs::write(&path, "file").unwrap();
    assert!(matches!(entries(&path), Scan::Failed(_)));
    assert!(matches!(entries(tmp.path()),Scan::Complete(list,_) if list.len()==1));
}

pub fn attach(event_loop: &EventLoop<Session>, state: &mut Session) -> Result<(), Box<dyn Error>> {
    let Some(directory) = directory() else {
        return Ok(());
    };
    let (ping, source) = make_ping()?;
    let initial_scan = ping.clone();
    let watched_directory = directory.clone();
    let mut watcher =
        notify::recommended_watcher(move |event: notify::Result<notify::Event>| match event {
            Ok(event)
                if !matches!(event.kind, EventKind::Access(_))
                    && (event.need_rescan()
                        || event.paths.iter().any(|path| {
                            path == &watched_directory
                                || path.parent() == Some(watched_directory.as_path())
                        })) =>
            {
                ping.ping();
            }
            Err(error) => tracing::warn!(%error, "Desktop watcher"),
            _ => {}
        })?;
    let identity = |path: &Path| {
        let metadata = path.metadata().ok()?;
        metadata.is_dir().then(|| (metadata.dev(), metadata.ino()))
    };
    let mut watching = identity(&directory).filter(|_| {
        watcher
            .watch(&directory, RecursiveMode::NonRecursive)
            .is_ok()
    });
    if let Some(parent) = directory.ancestors().skip(1).find(|path| path.is_dir()) {
        watcher.watch(parent, RecursiveMode::NonRecursive)?;
    }
    let (preview_sender, preview_updates) = channel::channel::<previews::Result>();
    state
        .shell
        .dock
        .desktop
        .attach_desktop_previews(preview_sender);
    event_loop
        .handle()
        .insert_source(preview_updates, |event, _, state| {
            if let channel::Event::Msg(result) = event
                && state.shell.dock.desktop.finish_desktop_preview(result)
            {
                state.invalidate_primary();
            }
        })
        .map_err(|error| error.error)?;
    let (results, updates) = channel::channel::<Scan>();
    let busy = Rc::new(Cell::new(false));
    let pending = Rc::new(Cell::new(false));
    let scan_busy = busy.clone();
    let scan_pending = pending.clone();
    let retry = initial_scan.clone();
    let retry_later = super::retry_timer(event_loop, retry.clone());
    let mut delay = 1;
    event_loop
        .handle()
        .insert_source(updates, move |event, _, state| {
            if let channel::Event::Msg(scan) = event {
                scan_busy.set(false);
                if scan_pending.replace(false) {
                    retry.ping();
                }
                let (entries, stamps) = match scan {
                    Scan::Missing => (Vec::new(), HashMap::new()),
                    Scan::Complete(entries, stamps) => (entries, stamps),
                    Scan::Failed(error) | Scan::Partial(error) => {
                        tracing::warn!(%error,"Desktop snapshot incomplete");
                        if state.shell.dock.set_desktop_unavailable(true) {
                            state.invalidate_primary();
                        }
                        if retry_later(delay) {
                            delay = (delay * 2).min(30);
                        }
                        return;
                    }
                };
                delay = 1;
                if state.shell.dock.set_desktop_unavailable(false) {
                    state.invalidate_primary();
                }
                let changed = state.shell.dock.set_desktop_entries(entries);
                let previews_changed = state.shell.dock.desktop.sync_desktop_previews(stamps);
                state.dirty |= changed || previews_changed;
            }
        })
        .map_err(|error| error.error)?;
    initial_scan.ping();
    event_loop
        .handle()
        .insert_source(source, move |_, _, _state| {
            let current = identity(&directory);
            if current != watching {
                if watching.is_some() {
                    let _ = watcher.unwatch(&directory);
                }
                watching = current.filter(|_| {
                    watcher
                        .watch(&directory, RecursiveMode::NonRecursive)
                        .is_ok()
                });
            }
            if busy.replace(true) {
                pending.set(true);
                return;
            }
            let directory = directory.clone();
            let results = results.clone();
            gio::spawn_blocking(move || {
                let _ = results.send(entries(&directory));
            });
        })
        .map_err(|error| error.error)?;
    Ok(())
}
