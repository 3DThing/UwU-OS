mod browser;
mod file_actions;
mod navigation;
use uwu_gtk_chrome::theme;
mod dock_drop;
mod thumbnail_queue;
mod trash;

use gtk::{glib, prelude::*};

const APP_ID: &str = "org.uwuos.Files";

fn main() -> glib::ExitCode {
    let mut args = std::env::args_os().skip(1);
    let target = args.next();
    let operation = args
        .next()
        .filter(|flag| flag == "--selection")
        .and_then(|_| args.next());
    let paths = args.collect::<Vec<_>>();
    let id = if matches!(
        operation.as_deref().and_then(std::ffi::OsStr::to_str),
        Some("trash" | "empty-trash")
    ) {
        "org.uwuos.Files.Confirmation"
    } else {
        APP_ID
    };
    glib::set_prgname(Some(id));
    let application = gtk::Application::new(Some(id), gio::ApplicationFlags::NON_UNIQUE);
    application.connect_activate(move |app| {
        let home = gio::File::for_path(glib::home_dir());
        let target = target
            .as_ref()
            .map_or_else(|| home.clone(), gio::File::for_commandline_arg);
        let theme_path = theme::active_path();
        let theme_monitor = theme::install(theme_path.clone());
        let operation = operation.as_deref().and_then(std::ffi::OsStr::to_str);
        if let Some(action) = operation.and_then(file_actions::Action::parse) {
            file_actions::run(
                app,
                None,
                target,
                paths.iter().map(gio::File::for_path).collect(),
                action,
            );
            return;
        }
        if let Some(operation @ ("volume-open" | "volume-eject")) = operation {
            let Some(key) = paths
                .first()
                .and_then(|argument| argument.to_str())
                .and_then(|argument| serde_json::from_str::<uwu_volumes::Key>(argument).ok())
            else {
                browser::present_error(
                    app,
                    None,
                    "Не удалось определить носитель",
                    &glib::Error::new(
                        gio::IOErrorEnum::InvalidArgument,
                        "Некорректный идентификатор устройства",
                    ),
                );
                return;
            };
            let eject = operation == "volume-eject";
            let hold = app.hold();
            let app = app.clone();
            glib::MainContext::default().spawn_local(async move {
                let _hold = hold;
                if eject {
                    match uwu_volumes::eject(&key).await {
                        Ok(removal) => {
                            browser::present_volume_message(&app, None, removal.message())
                        }
                        Err(error) => browser::present_error(
                            &app,
                            None,
                            "Не удалось безопасно извлечь носитель",
                            &error,
                        ),
                    }
                } else {
                    match uwu_volumes::open(&key).await {
                        Ok(root) => {
                            let layout = theme::layout(theme_path.as_deref());
                            browser::Browser::open(
                                &app,
                                home,
                                gio::File::for_path(root),
                                layout,
                                theme_path,
                                theme_monitor,
                                None,
                            );
                        }
                        Err(error) => browser::present_error(
                            &app,
                            None,
                            "Не удалось открыть носитель",
                            &error,
                        ),
                    }
                }
            });
            return;
        }
        if operation == Some("report-error") {
            let detail = paths.first().map_or_else(
                || "Файловая операция прервана".into(),
                |text| text.to_string_lossy().into_owned(),
            );
            browser::present_error(
                app,
                None,
                "Не удалось переместить файлы",
                &glib::Error::new(gio::IOErrorEnum::Failed, &detail),
            );
            return;
        }
        if operation == Some("dock-drop-stdin") {
            if let Some(kind) = paths
                .first()
                .and_then(|kind| kind.to_str())
                .filter(|_| paths.len() == 1)
            {
                dock_drop::run(app, target, kind);
            }
            return;
        }
        if let Some(operation @ ("paste-gnome-stdin" | "paste-uri-stdin" | "move-uri-stdin")) =
            operation
        {
            let gnome = operation == "paste-gnome-stdin";
            let force_move = operation == "move-uri-stdin";
            let hold = app.hold();
            let app = app.clone();
            glib::MainContext::default().spawn_local(async move {
                let _hold = hold;
                let result = gio::spawn_blocking(move || {
                    let data = read_input(
                        std::io::stdin().lock(),
                        file_actions::MAX_CLIPBOARD_BYTES,
                        std::time::Duration::from_secs(10),
                    )?;
                    let (files, cut) =
                        file_actions::read_payload(&data, gnome).map_err(std::io::Error::other)?;
                    Ok::<_, std::io::Error>((files, cut || force_move))
                })
                .await;
                match result {
                    Ok(Ok((files, cut))) => file_actions::paste(&app, None, target, files, cut),
                    Ok(Err(error)) => browser::present_error(
                        &app,
                        None,
                        "Не удалось получить файлы из буфера обмена",
                        &glib::Error::new(gio::IOErrorEnum::Failed, &error.to_string()),
                    ),
                    Err(_) => browser::present_error(
                        &app,
                        None,
                        "Файловая операция прервана",
                        &glib::Error::new(
                            gio::IOErrorEnum::Failed,
                            "Не удалось прочитать список файлов",
                        ),
                    ),
                }
            });
            return;
        }
        let selection = match operation {
            Some("empty-trash") => {
                if target.equal(&trash::root()) && paths.is_empty() {
                    trash::confirm_empty(app, None, || {});
                }
                return;
            }
            Some("trash") => {
                let files = paths
                    .iter()
                    .map(gio::File::for_path)
                    .filter_map(|file| {
                        let parent = file.parent()?;
                        if !parent.equal(&target) {
                            return None;
                        }
                        let name = file.basename()?.to_string_lossy().into_owned();
                        Some((file, name))
                    })
                    .collect();
                browser::confirm_trash(app, None, files, || {});
                return;
            }
            Some("show") => {
                let files = paths
                    .iter()
                    .map(gio::File::for_path)
                    .map(|file| file.uri())
                    .collect();
                Some(files)
            }
            _ => None,
        };
        let layout = theme::layout(theme_path.as_deref());
        browser::Browser::open(
            app,
            home,
            target,
            layout,
            theme_path,
            theme_monitor,
            selection,
        );
    });
    application.run_with_args(&["uwu-files"])
}

fn read_input(
    mut reader: impl std::io::Read + std::os::fd::AsFd,
    limit: usize,
    timeout: std::time::Duration,
) -> std::io::Result<Vec<u8>> {
    use rustix::{
        event::{PollFd, PollFlags, Timespec, poll},
        fs::{OFlags, fcntl_getfl, fcntl_setfl},
    };
    use std::{io, time::Instant};
    let original = fcntl_getfl(&reader)?;
    fcntl_setfl(&reader, original | OFlags::NONBLOCK)?;
    let result = (|| {
        let deadline = Instant::now() + timeout;
        let mut data = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Истекло время получения списка файлов",
                ));
            }
            match reader.read(&mut chunk) {
                Ok(0) => return Ok(data),
                Ok(count) if count <= limit.saturating_sub(data.len()) => {
                    data.extend_from_slice(&chunk[..count])
                }
                Ok(_) => return Err(io::Error::other("Слишком большой список файлов")),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    let mut fds = [PollFd::new(&reader, PollFlags::IN)];
                    let timeout = Timespec {
                        tv_sec: left.as_secs() as _,
                        tv_nsec: left.subsec_nanos() as _,
                    };
                    match poll(&mut fds, Some(&timeout)) {
                        Ok(0) => return Err(io::ErrorKind::TimedOut.into()),
                        Ok(_) => {}
                        Err(error) if error == rustix::io::Errno::INTR => continue,
                        Err(error) => return Err(error.into()),
                    }
                }
                Err(error) => return Err(error),
            }
        }
    })();
    let _ = fcntl_setfl(&reader, original);
    result
}

#[cfg(test)]
mod input_tests {
    use super::*;
    use std::{io::Write, os::unix::net::UnixStream, time::Duration};
    #[test]
    fn incomplete_payload_has_total_deadline() {
        let (reader, mut writer) = UnixStream::pair().unwrap();
        writer.write_all(b"file:///tmp/test").unwrap();
        assert_eq!(
            read_input(reader, 100, Duration::from_millis(20))
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::TimedOut
        );
    }
    #[test]
    fn input_is_bounded() {
        let (reader, mut writer) = UnixStream::pair().unwrap();
        writer.write_all(b"12345").unwrap();
        drop(writer);
        assert!(read_input(reader, 4, Duration::from_secs(1)).is_err());
    }
}
