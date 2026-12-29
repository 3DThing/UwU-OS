//! Resolve XDG overrides before validating them. A broken or hidden file
//! still shadows its namesake in lower-priority configuration directories.
use gio::{DesktopAppInfo, glib::KeyFile};
use std::{collections::BTreeMap, ffi::OsString, fs, path::PathBuf};
pub const ENTRY: &str = "Desktop Entry";
pub fn discover(roots: impl IntoIterator<Item = PathBuf>) -> BTreeMap<OsString, Vec<PathBuf>> {
    let mut files = BTreeMap::<_, Vec<_>>::new();
    for root in roots {
        if let Ok(dir) = fs::read_dir(root.join("autostart")) {
            for file in dir.flatten() {
                let path = file.path();
                if path.extension().is_some_and(|s| s == "desktop") {
                    let paths = files.entry(file.file_name()).or_default();
                    if !paths.contains(&path) {
                        paths.push(path);
                    }
                }
            }
        }
    }
    files
}
pub fn validate(k: &KeyFile) -> Result<(), String> {
    if let Ok(bin) = k.string(ENTRY, "TryExec")
        && gio::glib::find_program_in_path(bin.as_str()).is_none()
    {
        return Err(format!("Не найден TryExec · {bin}"));
    }
    if DesktopAppInfo::from_keyfile(k).is_none() {
        return Err("Проверьте программу и команду запуска".into());
    }
    Ok(())
}
pub fn evaluate(k: &KeyFile) -> Result<(), String> {
    if k.boolean(ENTRY, "Hidden").unwrap_or(false) {
        return Err("Выключено во всех окружениях".into());
    }
    if !k
        .boolean(ENTRY, "X-GNOME-Autostart-enabled")
        .unwrap_or(true)
    {
        return Err("Выключено в настройках записи".into());
    }
    let matches = |key| {
        k.string(ENTRY, key)
            .is_ok_and(|s| s.split(';').any(|n| matches!(n, "Paw" | "UwU")))
    };
    if (k.has_key(ENTRY, "OnlyShowIn").unwrap_or(false) && !matches("OnlyShowIn"))
        || matches("NotShowIn")
    {
        return Err("Выключено в UwU OS".into());
    }
    validate(k)
}
pub fn set_local(k: &KeyFile, on: bool) {
    let only = k.has_key(ENTRY, "OnlyShowIn").unwrap_or(false);
    let key = if only { "OnlyShowIn" } else { "NotShowIn" };
    let list = k.string(ENTRY, key).unwrap_or_default();
    let exclude = k.string(ENTRY, "NotShowIn").unwrap_or_default();
    let mut names: Vec<_> = list
        .split(';')
        .filter(|n| {
            !n.is_empty()
                && !matches!(*n, "Paw" | "UwU")
                && (!only || !exclude.split(';').any(|x| x == *n))
        })
        .collect();
    if only == on {
        names.extend(["UwU", "Paw"])
    }
    if only {
        let _ = k.remove_key(ENTRY, "NotShowIn");
    }
    if !only && names.is_empty() {
        let _ = k.remove_key(ENTRY, key);
    } else {
        let mut value = names.join(";");
        if !value.is_empty() {
            value.push(';');
        }
        k.set_string(ENTRY, key, &value);
    }
}
