//! File drop actions run in the Files helper, never on the compositor loop.
//! The URI list comes from the existing size/time-limited transfer channel.
use gio::prelude::*;
use gtk::glib;
use std::{
    collections::HashSet,
    ffi::OsString,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy)]
enum Action {
    Trash,
    Terminal,
    Files,
    Application,
}

fn invalid(message: &str) -> glib::Error {
    glib::Error::new(gio::IOErrorEnum::InvalidArgument, message)
}

fn parse_files(bytes: &[u8]) -> Result<Vec<gio::File>, glib::Error> {
    let (files, _) = crate::file_actions::read_payload(bytes, false)?;
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for file in files {
        // Do not turn remote URIs or objects already in trash into local paths.
        if file.uri_scheme().as_deref() != Some("file")
            || file
                .path()
                .is_none_or(|path| !path.is_absolute() || path.parent().is_none())
        {
            return Err(invalid("Поддерживаются только локальные файлы и папки"));
        }
        if seen.insert(file.uri()) {
            result.push(file);
        }
    }
    if result.is_empty() {
        return Err(invalid("Пустой список файлов"));
    }
    Ok(result)
}

fn program(name: &str) -> PathBuf {
    std::env::current_exe()
        .ok()
        .map(|path| path.with_file_name(name))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from(name))
}

fn spawn(name: &str, args: &[OsString], directory: &Path) -> Result<(), glib::Error> {
    std::process::Command::new(program(name))
        .args(args)
        .current_dir(directory)
        .spawn()
        .map(|_| ())
        .map_err(|error| glib::Error::new(gio::IOErrorEnum::Failed, &error.to_string()))
}

fn execute(action: Action, target: gio::File, files: Vec<gio::File>) -> Result<(), glib::Error> {
    match action {
        Action::Trash => {
            let mut first_error = None;
            for file in files {
                // GIO trash is reversible. Never fall back to file.delete().
                if let Err(error) = file.trash(gio::Cancellable::NONE) {
                    first_error.get_or_insert(error);
                }
            }
            first_error.map_or(Ok(()), Err)
        }
        Action::Application => {
            let path = target
                .path()
                .ok_or_else(|| invalid("Некорректная запись приложения"))?;
            let entry = gio::DesktopAppInfo::from_filename(path)
                .ok_or_else(|| invalid("Не удалось прочитать запись приложения"))?;
            if !entry.supports_files() && !entry.supports_uris() {
                return Err(invalid(
                    "Приложение не поддерживает открытие файлов через значок",
                ));
            }
            // GIO expands Desktop Entry %f/%F/%u/%U and launches once or
            // multiple times as required. No shell command interpolation.
            let context = gio::AppLaunchContext::new();
            context.unsetenv("GDK_BACKEND");
            entry.launch(&files, Some(&context))
        }
        Action::Terminal | Action::Files => {
            let mut seen = HashSet::new();
            for file in files {
                let path = file
                    .path()
                    .ok_or_else(|| invalid("Требуется локальный путь"))?;
                let is_dir = file
                    .query_file_type(gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE)
                    == gio::FileType::Directory;
                let directory = if is_dir {
                    path.clone()
                } else {
                    path.parent()
                        .ok_or_else(|| invalid("Не найдена родительская папка"))?
                        .to_owned()
                };
                if !directory.is_dir() {
                    return Err(invalid("Папка не существует"));
                }
                match action {
                    Action::Terminal => {
                        if seen.insert(directory.clone()) {
                            spawn(
                                "uwu-terminal",
                                &["--working-directory".into(), directory.as_os_str().into()],
                                &directory,
                            )?;
                        }
                    }
                    Action::Files => {
                        if is_dir {
                            spawn("uwu-files", &[directory.as_os_str().into()], &directory)?;
                        } else {
                            spawn(
                                "uwu-files",
                                &[
                                    directory.as_os_str().into(),
                                    "--selection".into(),
                                    "show".into(),
                                    path.into_os_string(),
                                ],
                                &directory,
                            )?;
                        }
                    }
                    _ => unreachable!(),
                }
            }
            Ok(())
        }
    }
}

pub(crate) fn run(app: &gtk::Application, target: gio::File, kind: &str) {
    let action = match kind {
        "trash" => Action::Trash,
        "terminal" => Action::Terminal,
        "files" => Action::Files,
        "application" => Action::Application,
        _ => return,
    };
    let hold = app.hold();
    let app = app.clone();
    glib::MainContext::default().spawn_local(async move {
        let _hold = hold;
        let result = gio::spawn_blocking(move || {
            let bytes = crate::read_input(
                std::io::stdin().lock(),
                crate::file_actions::MAX_CLIPBOARD_BYTES,
                std::time::Duration::from_secs(10),
            )
            .map_err(|error| glib::Error::new(gio::IOErrorEnum::Failed, &error.to_string()))?;
            execute(action, target, parse_files(&bytes)?)
        })
        .await;
        if let Err(error) = result.unwrap_or_else(|_| Err(invalid("Операция прервана")))
        {
            let title = if matches!(action, Action::Trash) {
                "Не удалось переместить все файлы в корзину"
            } else {
                "Не удалось открыть файлы в приложении"
            };
            crate::browser::present_error(&app, None, title, &error);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_and_deduplicates_whole_uri_list_before_action() {
        let files = parse_files(
            b"# comment\r\nfile:///tmp/a%20b\r\nfile:///tmp/a%20b\r\nfile:///tmp/c\r\n",
        )
        .unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].path().unwrap(), Path::new("/tmp/a b"));
        for data in [
            b"file:///tmp/a\ntrash:///x\n".as_slice(),
            b"file:///\n",
            b"https://example.org/a\n",
            b"",
        ] {
            assert!(parse_files(data).is_err());
        }
    }
}
