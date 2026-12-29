pub mod selection;

use gio::{glib, prelude::*};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Folder,
    Document,
    File,
}

impl Kind {
    pub fn reserve(self, directory: &gio::File) -> Result<(gio::File, String), glib::Error> {
        let (stem, extension) = match self {
            Self::Folder => ("Новая папка", ""),
            Self::Document => ("Новый документ", ".txt"),
            Self::File => ("Новый файл", ""),
        };
        for number in 1.. {
            let name = if number == 1 {
                format!("{stem}{extension}")
            } else {
                format!("{stem} {number}{extension}")
            };
            let file = directory.child(&name);
            let result = if self == Self::Folder {
                file.make_directory(gio::Cancellable::NONE)
            } else {
                file.create(gio::FileCreateFlags::NONE, gio::Cancellable::NONE)
                    .map(drop)
            };
            match result {
                Ok(()) => return Ok((file, name)),
                Err(error) if error.matches(gio::IOErrorEnum::Exists) => {}
                Err(error) => return Err(error),
            }
        }
        unreachable!()
    }
}

pub struct NameEdit {
    pub file: gio::File,
    pub original: String,
    pub kind: Option<Kind>,
}

impl NameEdit {
    /// Finish an edit. Cancellation preserves the existing or newly reserved file.
    pub fn finish(&self, name: Option<&str>) -> Result<gio::File, glib::Error> {
        let Some(name) = name else {
            return Ok(self.file.clone());
        };
        if name == self.original {
            return Ok(self.file.clone());
        }
        if name.trim().is_empty() || matches!(name, "." | "..") || name.contains(['/', '\0']) {
            return Err(glib::Error::new(
                gio::IOErrorEnum::InvalidFilename,
                "Недопустимое имя файла",
            ));
        }
        let name = if self.kind == Some(Kind::Document)
            && std::path::Path::new(name).extension().is_none()
        {
            format!("{name}.txt")
        } else {
            name.to_owned()
        };
        if name == self.original {
            return Ok(self.file.clone());
        }
        self.file.set_display_name(&name, gio::Cancellable::NONE)
    }
}

pub fn error_message(error: &glib::Error) -> &str {
    if error.matches(gio::IOErrorEnum::Exists) {
        "Имя уже существует"
    } else {
        error.message()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, sync::Barrier, thread};

    #[test]
    fn finish_preserves_original_on_cancel_unchanged_or_invalid_name() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("original.png");
        fs::write(&path, "contents").unwrap();
        let edit = NameEdit {
            file: gio::File::for_path(&path),
            original: "original.png".into(),
            kind: None,
        };
        for name in [None, Some("original.png")] {
            assert!(edit.finish(name).unwrap().equal(&edit.file));
        }
        for name in ["", " ", ".", "..", "a/b", "a\0b"] {
            let error = edit.finish(Some(name)).unwrap_err();
            assert!(error.matches(gio::IOErrorEnum::InvalidFilename));
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), "contents");
        let renamed = edit.finish(Some("Обои.png")).unwrap();
        assert_eq!(renamed.path().unwrap(), temp.path().join("Обои.png"));
        assert!(!path.exists());
    }

    #[test]
    fn concurrent_creation_reserves_distinct_defaults_and_conflicts_preserve_files() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path();
        let start = Barrier::new(2);
        let mut defaults = thread::scope(|scope| {
            let reserve = || {
                let folder = gio::File::for_path(path);
                start.wait();
                Kind::File.reserve(&folder).unwrap().1
            };
            let first = scope.spawn(reserve);
            let second = reserve();
            [first.join().unwrap(), second]
        });
        defaults.sort();
        assert_eq!(defaults, ["Новый файл", "Новый файл 2"]);

        let occupied = path.join("existing.txt");
        fs::write(&occupied, "existing").unwrap();
        let folder = gio::File::for_path(path);
        let (file, original) = Kind::Document.reserve(&folder).unwrap();
        let edit = NameEdit {
            file,
            original: original.clone(),
            kind: Some(Kind::Document),
        };
        let error = edit.finish(Some("existing")).unwrap_err();
        assert!(error.matches(gio::IOErrorEnum::Exists));
        assert_eq!(fs::read_to_string(&occupied).unwrap(), "existing");
        assert!(path.join(&original).is_file());

        let result = edit.finish(Some("finished")).unwrap();
        assert_eq!(result.path().unwrap(), path.join("finished.txt"));
        assert!(!path.join(original).exists());
    }
}
