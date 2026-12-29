use std::{
    error::Error,
    path::{Path, PathBuf},
    time::Duration,
};

use notify::{Event, EventKind, RecursiveMode, Watcher};
use smithay::reexports::calloop::{
    EventLoop, channel,
    ping::make_ping,
    timer::{TimeoutAction, Timer},
};

use crate::wayland::Session;

use super::{
    DesignAssets, ShellTextures, WallpaperStamp, read_theme, theme, wallpaper, wallpaper_stamp,
};
use crate::system::preferences::Appearance;

pub(super) type WallpaperKey = (Option<PathBuf>, Option<WallpaperStamp>);

pub(crate) struct Prepared {
    pub(super) assets: DesignAssets,
    pub(super) user_wallpaper: Option<PathBuf>,
    pub(super) stamp: Option<WallpaperStamp>,
    pub(super) wallpaper: Option<wallpaper::PreparedWallpaper>,
}

pub(super) fn prepare(
    directory: Option<&Path>,
    user: &Appearance,
    previous: WallpaperKey,
) -> Result<Prepared, Box<dyn Error>> {
    let theme = match (&user.theme, directory) {
        (Some(path), _) => read_theme(path)?,
        (None, Some(dir)) => read_theme(&dir.join("theme.json"))?,
        (None, None) => theme::base_theme()?,
    };
    // Panel preferences are bound at commit, independently of the theme.
    let assets = DesignAssets::new(theme, directory, user.theme.as_deref(), Default::default())?;
    let path = user
        .wallpaper
        .as_deref()
        .or(assets.theme.wallpaper.as_deref());
    let stamp = wallpaper_stamp(path)?;
    let wallpaper = if path != previous.0.as_deref() || stamp != previous.1 {
        Some(wallpaper::PreparedWallpaper::new(theme::load_wallpaper(
            path,
        )?))
    } else {
        None
    };
    Ok(Prepared {
        assets,
        user_wallpaper: user.wallpaper.clone(),
        stamp,
        wallpaper,
    })
}

type Completion = Result<Box<Prepared>, String>;

#[derive(Default)]
pub(crate) struct Loader {
    sender: Option<channel::Sender<Completion>>,
    directory: Option<PathBuf>,
    previous: WallpaperKey,
    running: bool,
    superseded: bool,
    ready: Option<Box<Prepared>>,
}

impl Loader {
    pub(crate) fn attach(
        &mut self,
        event_loop: &EventLoop<Session>,
        directory: Option<&Path>,
    ) -> std::io::Result<()> {
        let (sender, receiver) = channel::channel::<Completion>();
        event_loop
            .handle()
            .insert_source(receiver, |event, _, state| {
                let channel::Event::Msg(result) = event else {
                    return;
                };
                let visual = &mut state.visual;
                visual.loader.running = false;
                if std::mem::take(&mut visual.loader.superseded) {
                    drop(result);
                    visual.schedule_design();
                    return;
                }
                match result {
                    Ok(prepared) => {
                        visual.loader.ready = Some(prepared);
                        state.dirty = true;
                    }
                    Err(error) => tracing::warn!(%error, "Design preparation rejected"),
                }
            })
            .map_err(|error| error.error)?;
        self.sender = Some(sender);
        self.directory = directory.map(Path::to_owned);
        Ok(())
    }

    pub(crate) fn wallpaper_path(&self) -> Option<&Path> {
        self.previous.0.as_deref()
    }

    pub(crate) fn committed(&mut self, textures: &ShellTextures) {
        self.previous = textures.wallpaper_key();
    }

    pub(crate) fn take(&mut self) -> Option<Box<Prepared>> {
        self.ready.take()
    }

    pub(crate) fn ready(&self) -> bool {
        self.ready.is_some()
    }

    pub(crate) fn busy(&self) -> bool {
        self.running || self.ready.is_some()
    }

    // Only one decode may be active. Read the latest request from the session
    // when it finishes, even if several writes targeted the same theme path.
    pub(crate) fn invalidate(&mut self) {
        self.ready = None;
        self.superseded = self.running;
    }

    pub(crate) fn start(&mut self, appearance: Appearance) {
        let Some(sender) = self.sender.clone() else {
            return;
        };
        let directory = self.directory.clone();
        let previous = self.previous.clone();
        match std::thread::Builder::new()
            .name("uwu-design".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(|| {
                    prepare(directory.as_deref(), &appearance, previous)
                        .map(Box::new)
                        .map_err(|error| error.to_string())
                })
                .unwrap_or_else(|_| Err("Design worker panicked".into()));
                let _ = sender.send(result);
            }) {
            Ok(_) => self.running = true,
            Err(error) => tracing::warn!(%error, "Unable to start design worker"),
        }
    }
}

pub fn watch(event_loop: &EventLoop<Session>, directory: &Path) -> Result<(), Box<dyn Error>> {
    let (ping, source) = make_ping()?;
    let menu = directory.join("menu.json");
    let panel = directory.join("panel.json");
    let theme = directory.join("theme.json");
    let notifications = directory.join("notifications.json");
    let icons = directory.join("Icons");
    let wallpapers = directory.join("WallPaper");
    let mut watcher =
        notify::recommended_watcher(move |event: notify::Result<Event>| match event {
            Ok(event)
                if matches!(
                    event.kind,
                    EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
                ) && event.paths.iter().any(|path| {
                    path == &panel
                        || path == &menu
                        || path == &theme
                        || path == &notifications
                        || path.starts_with(&wallpapers)
                        || (path.parent() == Some(icons.as_path())
                            && matches!(
                                path.extension().and_then(|ext| ext.to_str()),
                                Some("svg" | "png")
                            ))
                }) =>
            {
                ping.ping()
            }
            Err(error) => eprintln!("Design watcher: {error}"),
            _ => {}
        })?;
    watcher.watch(directory, RecursiveMode::NonRecursive)?;
    watcher.watch(&directory.join("Icons"), RecursiveMode::NonRecursive)?;
    let wallpapers = directory.join("WallPaper");
    if wallpapers.is_dir() {
        watcher.watch(&wallpapers, RecursiveMode::Recursive)?;
    }
    let handle = event_loop.handle().downgrade();
    let mut pending = None;
    event_loop
        .handle()
        .insert_source(source, move |_, _, state| {
            // Keep the watcher alive for as long as its event source is registered.
            let _watcher = &watcher;
            let Some(handle) = handle.upgrade() else {
                return;
            };
            // Reject stale work immediately, even during the debounce interval.
            state.visual.design_changing();
            if let Some(timer) = pending.take() {
                handle.remove(timer);
            }
            match handle.insert_source(
                Timer::from_duration(Duration::from_millis(150)),
                |_, _, state| {
                    state.visual.design_settled();
                    TimeoutAction::Drop
                },
            ) {
                Ok(timer) => pending = Some(timer),
                Err(error) => {
                    eprintln!("Design debounce timer: {error}");
                    state.visual.design_settled();
                }
            }
        })
        .map_err(|error| error.error)?;
    Ok(())
}
