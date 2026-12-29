//! Only explicitly toggled columns override the responsive defaults.
use crate::tasks::Column;
use std::{
    io::{self, Write},
    path::PathBuf,
};
fn path() -> PathBuf {
    gtk::glib::user_config_dir().join("uwu-system-monitor/columns.ini")
}
fn key(column: Column) -> &'static str {
    use Column::*;
    match column {
        Pid => "pid",
        Status => "status",
        Disk => "disk",
        Tcp => "tcp",
        Gpu => "gpu",
        Uid => "uid",
        _ => unreachable!(),
    }
}
fn group(detailed: bool) -> &'static str {
    if detailed {
        "processes"
    } else {
        "applications"
    }
}
pub fn load() -> io::Result<gtk::glib::KeyFile> {
    read(&path())
}
fn read(path: &std::path::Path) -> io::Result<gtk::glib::KeyFile> {
    let file = gtk::glib::KeyFile::new();
    let data = match std::fs::read_to_string(path) {
        Ok(data) => data,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(file),
        Err(e) => return Err(e),
    };
    if data.trim().is_empty() {
        return Err(io::Error::other("Пустой файл настроек столбцов"));
    }
    file.load_from_data(&data, gtk::glib::KeyFileFlags::KEEP_COMMENTS)
        .map_err(io::Error::other)?;
    for group in ["applications", "processes"] {
        for key in ["pid", "status", "disk", "tcp", "gpu", "uid"] {
            if file.has_key(group, key).unwrap_or(false) {
                file.boolean(group, key).map_err(io::Error::other)?;
            }
        }
    }
    Ok(file)
}
#[test]
fn invalid_columns_are_preserved() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path().join("columns.ini");
    assert!(read(&p).is_ok());
    for data in ["", "invalid", "[applications]\npid=maybe"] {
        std::fs::write(&p, data).unwrap();
        assert!(read(&p).is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), data);
    }
}
pub fn values(file: &gtk::glib::KeyFile, id: Column) -> [Option<bool>; 2] {
    [false, true].map(|mode| file.boolean(group(mode), key(id)).ok())
}
pub fn save(detailed: bool, change: Option<(Column, bool)>) -> io::Result<()> {
    let path = path();
    let file = load()?;
    if let Some((id, v)) = change {
        file.set_boolean(group(detailed), key(id), v)
    } else {
        let _ = file.remove_group(group(detailed));
    }
    let parent = path.parent().unwrap();
    std::fs::create_dir_all(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    let data = file.to_data();
    tmp.write_all(if data.trim().is_empty() {
        b"# UwU\n"
    } else {
        data.as_bytes()
    })?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}
