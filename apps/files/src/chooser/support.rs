//! File chooser policy, independent of GTK widgets.
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    ffi::{CString, OsStr, OsString},
    fs, io,
    os::unix::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
};

pub fn access(path: &Path, mode: libc::c_int) -> io::Result<()> {
    let path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    // Check effective credentials, including ACLs. This does not reserve a
    // pathname or replace the application's own checks at write time.
    if unsafe { libc::faccessat(libc::AT_FDCWD, path.as_ptr(), mode, libc::AT_EACCESS) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub fn check_paths(
    paths: Vec<PathBuf>,
    saving: bool,
    directory: bool,
    writable: bool,
) -> Result<(Vec<PathBuf>, Vec<String>), String> {
    let mut existing = Vec::new();
    if paths.is_empty() {
        return Err("Не выбран файл или папка".into());
    }
    for path in &paths {
        if saving {
            let parent = path.parent().ok_or("Недопустимый путь")?;
            if !parent.is_dir() {
                return Err("Папка назначения недоступна".into());
            }
            access(parent, libc::W_OK | libc::X_OK)
                .map_err(|e| format!("{}: {e}", parent.display()))?;
            match fs::symlink_metadata(path) {
                Ok(meta) => {
                    // Never silently follow a symlink when offering replacement.
                    if !meta.is_file() {
                        return Err(format!("Нельзя заменить объект «{}»", path.display()));
                    }
                    access(path, libc::W_OK).map_err(|e| format!("{}: {e}", path.display()))?;
                    existing.push(
                        path.file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned(),
                    );
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.to_string()),
            }
        } else {
            let meta = fs::metadata(path).map_err(|e| e.to_string())?;
            if (directory && !meta.is_dir()) || (!directory && !meta.is_file()) {
                return Err("Выбранный объект недоступен".into());
            }
            let mode = libc::R_OK
                | if directory { libc::X_OK } else { 0 }
                | if writable { libc::W_OK } else { 0 };
            access(path, mode).map_err(|e| format!("{}: {e}", path.display()))?;
        }
    }
    Ok((paths, existing))
}

// SaveFiles keeps input order; reserve names logically within this request,
// without touching the application data. The application still handles races.
pub fn unique_paths(paths: Vec<PathBuf>) -> io::Result<Vec<PathBuf>> {
    let mut reserved: HashSet<PathBuf> = paths.iter().cloned().collect();
    let mut result = Vec::with_capacity(paths.len());
    for path in paths {
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                result.push(path);
                continue;
            }
            Err(e) => return Err(e),
            Ok(_) => {}
        }
        let stem = path.file_stem().unwrap_or(OsStr::new("file"));
        let extension = path.extension();
        let mut found = None;
        for i in 2..=10000 {
            let mut name = stem.to_os_string();
            name.push(format!(" ({i})"));
            if let Some(ext) = extension {
                name.push(".");
                name.push(ext);
            }
            let candidate = path.with_file_name(name);
            if reserved.contains(&candidate) {
                continue;
            }
            match fs::symlink_metadata(&candidate) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    reserved.insert(candidate.clone());
                    found = Some(candidate);
                    break;
                }
                Err(e) => return Err(e),
                Ok(_) => {}
            }
        }
        result.push(found.ok_or_else(|| io::Error::other("Нет свободного имени"))?);
    }
    Ok(result)
}

#[derive(Default, Deserialize, Serialize)]
struct History {
    folders: HashMap<String, Vec<u8>>,
}

fn history_path() -> PathBuf {
    gtk::glib::user_config_dir()
        .join("uwu-os")
        .join("file-chooser-history.json")
}
fn read_history(path: &Path) -> History {
    // Limit corrupt or unexpectedly large config files.
    if fs::metadata(path).is_ok_and(|m| m.len() <= 256 * 1024) {
        fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    } else {
        History::default()
    }
}
pub fn last_folder(app: &str, save: bool) -> Option<PathBuf> {
    if app.is_empty() {
        return None;
    }
    let bytes = read_history(&history_path())
        .folders
        .remove(&format!("{app}:{save}"))?;
    let path = PathBuf::from(OsString::from_vec(bytes));
    path.is_absolute().then_some(path)
}
pub fn remember_folder(app: &str, save: bool, folder: &Path) -> io::Result<()> {
    if app.is_empty() || app.len() > 256 || !folder.is_absolute() {
        return Ok(());
    }
    let path = history_path();
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(parent)?;
    let mut history = read_history(&path);
    let key = format!("{app}:{save}");
    if history.folders.len() >= 128
        && !history.folders.contains_key(&key)
        && let Some(old) = history.folders.keys().next().cloned()
    {
        history.folders.remove(&old);
    }
    history
        .folders
        .insert(key, folder.as_os_str().as_bytes().to_vec());
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(temp.as_file_mut(), &history).map_err(io::Error::other)?;
    temp.persist(&path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn conflicts_preserve_existing_and_requested_names() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a.txt");
        let b = d.path().join("a (2).txt");
        fs::write(&a, "old").unwrap();
        let r = unique_paths(vec![a.clone(), b.clone()]).unwrap();
        assert_eq!(r, vec![d.path().join("a (3).txt"), b]);
        assert_eq!(fs::read_to_string(a).unwrap(), "old");
        assert!(!r[0].exists());
    }
    #[test]
    fn rejects_missing_parent_directory_and_save_symlink() {
        let d = tempfile::tempdir().unwrap();
        let target = d.path().join("file");
        fs::write(&target, "data").unwrap();
        let link = d.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(check_paths(vec![link.clone()], true, false, false).is_err());
        assert!(check_paths(vec![link], false, false, false).is_ok());
        assert!(check_paths(vec![d.path().join("missing/file")], true, false, false).is_err());
        assert!(check_paths(vec![d.path().to_owned()], true, false, false).is_err());
        assert_eq!(
            check_paths(vec![target], true, false, false).unwrap().1,
            vec!["file"]
        );
    }
}
