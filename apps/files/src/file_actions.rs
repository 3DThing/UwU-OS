use std::{io::Write, path::Path, process::Command};

use gtk::{glib, prelude::*};

use uwu_file_names::selection::Clipboard;
pub use uwu_file_names::selection::{COPIED_FILES, MAX_CLIPBOARD_BYTES, URI_LIST};

#[derive(Clone, Copy)]
pub enum Action {
    OpenWith,
    Move,
    Archive,
    Send,
    Favorite,
    Properties,
}

impl Action {
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "open-with" => Self::OpenWith,
            "move" => Self::Move,
            "archive" => Self::Archive,
            "send" => Self::Send,
            "favorite" => Self::Favorite,
            "properties" => Self::Properties,
            _ => return None,
        })
    }
}

fn error(message: impl std::fmt::Display) -> glib::Error {
    glib::Error::new(gio::IOErrorEnum::Failed, &message.to_string())
}

pub fn clipboard_payload(files: &[gio::File], cut: bool) -> Result<Clipboard, glib::Error> {
    Clipboard::new(files.iter().map(|file| file.uri()), cut)
}

pub fn read_payload(bytes: &[u8], gnome: bool) -> Result<(Vec<gio::File>, bool), glib::Error> {
    if bytes.len() > MAX_CLIPBOARD_BYTES {
        return Err(error("Слишком большой список файлов"));
    }
    let mut lines = std::str::from_utf8(bytes)
        .map_err(error)?
        .trim_end_matches('\0')
        .lines();
    let cut = if gnome {
        match lines.next() {
            Some("cut") => true,
            Some("copy") => false,
            _ => return Err(error("Некорректный формат списка файлов")),
        }
    } else {
        false
    };
    let files = lines
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            if glib::uri_parse_scheme(line).is_none() {
                return Err(error("Некорректный URI в списке файлов"));
            }
            Ok(gio::File::for_uri(line))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((files, cut))
}

fn worker<T: Send + 'static>(
    app: &gtk::Application,
    parent: Option<&gtk::Window>,
    title: &'static str,
    task: impl FnOnce() -> Result<T, glib::Error> + Send + 'static,
    done: impl FnOnce(T) + 'static,
) {
    let hold = app.hold();
    let app = app.clone();
    let parent = parent.map(gtk::Window::downgrade);
    glib::MainContext::default().spawn_local(async move {
        let _hold = hold;
        match gio::spawn_blocking(task).await {
            Ok(Ok(value)) => done(value),
            Ok(Err(problem)) => crate::browser::present_error(
                &app,
                parent.and_then(|w| w.upgrade()).as_ref(),
                title,
                &problem,
            ),
            Err(_) => crate::browser::present_error(
                &app,
                parent.and_then(|w| w.upgrade()).as_ref(),
                title,
                &error("Файловая операция прервана"),
            ),
        }
    });
}

pub fn transfer_worker(
    app: &gtk::Application,
    parent: Option<&gtk::Window>,
    directory: gio::File,
    files: Vec<gio::File>,
    cut: bool,
    done: impl FnOnce(bool) + 'static,
) {
    let title = if cut {
        "Перемещение файлов"
    } else {
        "Копирование файлов"
    };
    let count = files.len();
    operation_worker(
        app,
        parent,
        title,
        Some(count),
        move |cancel, completed| {
            uwu_file_operations::transfer_cancellable(&files, &directory, cut, &cancel, |n, _| {
                completed.store(n, std::sync::atomic::Ordering::Relaxed);
            })
            .into_result()
        },
        done,
    );
}

fn operation_worker(
    app: &gtk::Application,
    parent: Option<&gtk::Window>,
    title: &str,
    count: Option<usize>,
    task: impl FnOnce(
        gio::Cancellable,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) -> Result<(), glib::Error>
    + Send
    + 'static,
    done: impl FnOnce(bool) + 'static,
) {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let dialog = gtk::Dialog::with_buttons(
        Some(title),
        parent,
        gtk::DialogFlags::empty(),
        &[("Отмена", gtk::ResponseType::Cancel)],
    );
    app.add_window(&dialog);
    crate::browser::style_dialog(&dialog, title);
    let progress = gtk::ProgressBar::new();
    progress.set_show_text(true);
    progress.set_text(Some("Подготовка…"));
    dialog.content_area().add(&progress);
    let cancel = gio::Cancellable::new();
    let cancel_button = cancel.clone();
    dialog.connect_response(move |dialog, _| {
        cancel_button.cancel();
        dialog.set_response_sensitive(gtk::ResponseType::Cancel, false);
    });
    let cancel_close = cancel.clone();
    dialog.connect_delete_event(move |_, _| {
        cancel_close.cancel();
        glib::Propagation::Stop
    });
    let completed = Arc::new(AtomicUsize::new(0));
    let observed = completed.clone();
    let progress_tick = progress.clone();
    let timer = glib::timeout_add_local(std::time::Duration::from_millis(100), move || {
        let n = observed.load(Ordering::Relaxed);
        if let Some(count) = count {
            progress_tick.set_fraction(n as f64 / count.max(1) as f64);
            progress_tick.set_text(Some(&format!("Обработано {n} / {count}")));
        } else {
            progress_tick.pulse();
            progress_tick.set_text(Some("Выполняется…"));
        }
        glib::ControlFlow::Continue
    });
    let hold = app.hold();
    let app = app.clone();
    let parent = parent.map(gtk::Window::downgrade);
    dialog.show_all();
    glib::MainContext::default().spawn_local(async move {
        let _hold = hold;
        let result = gio::spawn_blocking(move || task(cancel, completed)).await;
        timer.remove();
        dialog.hide();
        app.remove_window(&dialog);
        let result = result.unwrap_or_else(|_| Err(error("Файловая операция прервана")));
        let success = result.is_ok();
        if let Err(problem) = result
            && !problem.matches(gio::IOErrorEnum::Cancelled)
        {
            crate::browser::present_error(
                &app,
                parent.and_then(|w| w.upgrade()).as_ref(),
                "Не удалось завершить файловую операцию",
                &problem,
            );
        }
        done(success);
    });
}

pub fn paste(
    app: &gtk::Application,
    parent: Option<&gtk::Window>,
    directory: gio::File,
    files: Vec<gio::File>,
    cut: bool,
) {
    if !files.is_empty() {
        transfer_worker(app, parent, directory, files, cut, |_| {});
    }
}

pub fn run(
    app: &gtk::Application,
    parent: Option<&gtk::Window>,
    directory: gio::File,
    files: Vec<gio::File>,
    action: Action,
) {
    if files.is_empty() {
        return;
    }
    match action {
        Action::OpenWith => {
            let [file] = files.as_slice() else { return };
            open_with(app, parent, file);
        }
        Action::Move => {
            let dialog = gtk::FileChooserDialog::new(
                Some("Переместить в папку"),
                parent,
                gtk::FileChooserAction::SelectFolder,
            );
            dialog.add_buttons(&[
                ("Отмена", gtk::ResponseType::Cancel),
                ("Переместить", gtk::ResponseType::Accept),
            ]);
            dialog.set_keep_above(true);
            let _ = dialog.set_current_folder_file(&directory);
            app.add_window(&dialog);
            let app = app.clone();
            let parent = parent.map(gtk::Window::downgrade);
            dialog.connect_response(move |dialog, response| {
                if response == gtk::ResponseType::Accept
                    && let Some(target) = dialog.file()
                {
                    let files = files.clone();
                    transfer_worker(
                        &app,
                        parent.as_ref().and_then(|w| w.upgrade()).as_ref(),
                        target,
                        files,
                        true,
                        |_| {},
                    );
                }
                dialog.close();
            });
            dialog.show();
        }
        Action::Archive => operation_worker(
            app,
            parent,
            "Создание архива",
            None,
            move |cancel, _| archive(&directory, &files, &cancel),
            |_| {},
        ),
        Action::Send => {
            let dialog = gtk::Dialog::with_buttons(
                Some("Отправить файлы"),
                parent,
                gtk::DialogFlags::DESTROY_WITH_PARENT,
                &[
                    ("Отмена", gtk::ResponseType::Cancel),
                    ("Открыть черновик письма", gtk::ResponseType::Accept),
                ],
            );
            app.add_window(&dialog);
            crate::browser::style_dialog(&dialog, "Отправить файлы");
            dialog.content_area().add(&gtk::Label::new(Some(
                "Прикрепить выбранные файлы к письму",
            )));
            let app = app.clone();
            let parent = parent.map(gtk::Window::downgrade);
            dialog.connect_response(move |dialog, response| {
                if response == gtk::ResponseType::Accept {
                    let files = files.clone();
                    worker(&app, parent.as_ref().and_then(|w| w.upgrade()).as_ref(), "Не удалось открыть почту",
                        move || {
                            let mut command = Command::new("xdg-email");
                            for file in files {
                                let path = file.path().filter(|path| path.is_file()).ok_or_else(|| error("Для отправки нужны локальные файлы. Папку можно сначала упаковать в архив."))?;
                                command.arg("--attach").arg(path);
                            }
                            let status = command.status().map_err(error)?;
                            if status.success() { Ok(()) } else { Err(error(status)) }
                        }, |_| {});
                }
                dialog.close();
            });
            dialog.show_all();
        }
        Action::Favorite => worker(
            app,
            parent,
            "Не удалось добавить в избранное",
            move || favorite(&files),
            |_| {},
        ),
        Action::Properties => {
            let application = app.clone();
            let parent_window = parent.map(gtk::Window::downgrade);
            worker(
                app,
                parent,
                "Не удалось прочитать свойства",
                move || properties(&files),
                move |rows| {
                    let parent = parent_window.and_then(|w| w.upgrade());
                    let dialog = gtk::Dialog::with_buttons(
                        Some("Свойства"),
                        parent.as_ref(),
                        gtk::DialogFlags::DESTROY_WITH_PARENT,
                        &[("Закрыть", gtk::ResponseType::Close)],
                    );
                    application.add_window(&dialog);
                    crate::browser::style_dialog(&dialog, "Свойства");
                    dialog.set_default_size(440, -1);
                    let heading = gtk::Label::new(Some("Свойства"));
                    heading.style_context().add_class("files-dialog-title");
                    dialog.content_area().add(&heading);
                    let grid = gtk::Grid::builder()
                        .row_spacing(10)
                        .column_spacing(16)
                        .build();
                    for (index, (key, value)) in rows.into_iter().enumerate() {
                        let label = gtk::Label::new(Some(key));
                        label.set_xalign(0.0);
                        let value = gtk::Label::builder()
                            .label(&value)
                            .selectable(true)
                            .wrap(true)
                            .max_width_chars(38)
                            .xalign(0.0)
                            .build();
                        grid.attach(&label, 0, index as i32, 1, 1);
                        grid.attach(&value, 1, index as i32, 1, 1);
                    }
                    dialog.content_area().add(&grid);
                    dialog.connect_response(|dialog, _| dialog.close());
                    dialog.show_all();
                },
            );
        }
    }
}

fn open_with(app: &gtk::Application, parent: Option<&gtk::Window>, file: &gio::File) {
    let file = file.clone();
    let query = file.clone();
    let app_copy = app.clone();
    let parent_window = parent.map(gtk::Window::downgrade);
    worker(
        app,
        parent,
        "Не удалось определить тип файла",
        move || {
            query
                .query_info(
                    "standard::content-type",
                    gio::FileQueryInfoFlags::NONE,
                    gio::Cancellable::NONE,
                )
                .map(|info| {
                    info.content_type()
                        .unwrap_or_else(|| "application/octet-stream".into())
                })
        },
        move |content_type| {
            let parent = parent_window.and_then(|w| w.upgrade());
            let title = "Открыть с помощью";
            let dialog = gtk::Dialog::with_buttons(
                Some(title),
                parent.as_ref(),
                gtk::DialogFlags::DESTROY_WITH_PARENT,
                &[
                    ("Отмена", gtk::ResponseType::Cancel),
                    ("Открыть", gtk::ResponseType::Accept),
                ],
            );
            app_copy.add_window(&dialog);
            crate::browser::style_dialog(&dialog, title);
            dialog.set_default_size(460, 452);
            let heading = gtk::Label::new(Some(title));
            heading.style_context().add_class("files-dialog-title");
            let filename = file.basename().unwrap_or_default();
            let name = gtk::Label::new(Some(&filename.to_string_lossy()));
            name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            let chooser = gtk::AppChooserWidget::new(&content_type);
            chooser.set_show_default(true);
            chooser.set_show_fallback(true);
            chooser.set_default_text("Для этого типа файла нет рекомендуемых приложений");
            let other = gtk::CheckButton::with_label("Показать другие приложения");
            other.connect_toggled(glib::clone!(@weak chooser => move |other| {
                chooser.set_show_other(other.is_active());
            }));
            let default = gtk::CheckButton::with_label("Всегда открывать файлы этого типа");
            let content = dialog.content_area();
            content.pack_start(&heading, false, false, 0);
            content.pack_start(&name, false, false, 0);
            content.pack_start(&chooser, true, true, 0);
            content.pack_start(&other, false, false, 0);
            content.pack_start(&default, false, false, 0);
            dialog.set_response_sensitive(gtk::ResponseType::Accept, chooser.app_info().is_some());
            dialog.set_default_response(gtk::ResponseType::Cancel);
            chooser.connect_application_selected(glib::clone!(@weak dialog => move |_, _| {
                dialog.set_response_sensitive(gtk::ResponseType::Accept, true);
            }));
            chooser.connect_application_activated(glib::clone!(@weak dialog => move |_, _| {
                dialog.response(gtk::ResponseType::Accept);
            }));
            dialog.connect_response(move |dialog, response| {
                if response == gtk::ResponseType::Accept
                    && let Some(info) = chooser.app_info()
                {
                    let result = info
                        .launch(std::slice::from_ref(&file), gio::AppLaunchContext::NONE)
                        .and_then(|()| {
                            if default.is_active() {
                                info.set_as_default_for_type(&content_type)
                            } else {
                                Ok(())
                            }
                        });
                    if let Err(problem) = result {
                        crate::browser::present_error(
                            &app_copy,
                            dialog.transient_for().as_ref(),
                            "Не удалось открыть файл",
                            &problem,
                        );
                    }
                }
                dialog.close();
            });
            dialog.show_all();
        },
    );
}

fn archive(
    directory: &gio::File,
    files: &[gio::File],
    cancel: &gio::Cancellable,
) -> Result<(), glib::Error> {
    use std::{io::Read, os::unix::process::CommandExt, process::Stdio, thread, time::Duration};
    cancel.set_error_if_cancelled()?;
    let root = directory
        .path()
        .ok_or_else(|| error("Для архива нужна локальная папка"))?;
    let names = files
        .iter()
        .map(|file| {
            if !file.parent().is_some_and(|parent| parent.equal(directory)) {
                return Err(error("Файлы должны находиться в одной папке"));
            }
            file.basename().ok_or_else(|| error("Нет имени файла"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut temp = tempfile::NamedTempFile::new_in(&root).map_err(error)?;
    let mut child = Command::new("tar")
        .arg("-czf")
        .arg(temp.path())
        .arg("-C")
        .arg(&root)
        .arg("--")
        .args(&names)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(error)?;
    let mut stderr = child.stderr.take().expect("piped tar stderr");
    let diagnostics = thread::spawn(move || {
        let mut tail = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match stderr.read(&mut chunk) {
                Ok(0) => break,
                Ok(count) => {
                    tail.extend_from_slice(&chunk[..count]);
                    let excess = tail.len().saturating_sub(8192);
                    tail.drain(..excess);
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        tail
    });
    let status = loop {
        if let Err(problem) = cancel.set_error_if_cancelled() {
            // tar can spawn gzip; terminate only this newly created process group.
            if let Ok(pid) = i32::try_from(child.id()) {
                unsafe {
                    libc::kill(-pid, libc::SIGKILL);
                }
            }
            let _ = child.kill();
            let _ = child.wait();
            let _ = diagnostics.join();
            return Err(problem);
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => thread::sleep(Duration::from_millis(50)),
            Err(problem) => {
                if let Ok(pid) = i32::try_from(child.id()) {
                    unsafe {
                        libc::kill(-pid, libc::SIGKILL);
                    }
                }
                let _ = child.kill();
                let _ = child.wait();
                let _ = diagnostics.join();
                return Err(error(problem));
            }
        }
    };
    let diagnostics = diagnostics.join().unwrap_or_default();
    if !status.success() {
        return Err(error(format!(
            "{status}: {}",
            String::from_utf8_lossy(&diagnostics)
        )));
    }
    cancel.set_error_if_cancelled()?;
    temp.as_file().sync_all().map_err(error)?;
    let stem = if names.len() == 1 {
        Path::new(&names[0])
            .file_stem()
            .unwrap_or(names[0].as_os_str())
            .to_string_lossy()
    } else {
        "Архив".into()
    };
    for index in 1.. {
        let name = if index == 1 {
            format!("{stem}.tar.gz")
        } else {
            format!("{stem} ({index}).tar.gz")
        };
        match temp.persist_noclobber(root.join(name)) {
            Ok(_) => return Ok(()),
            Err(problem) if problem.error.kind() == std::io::ErrorKind::AlreadyExists => {
                temp = problem.file;
            }
            Err(problem) => return Err(error(problem.error)),
        }
    }
    unreachable!()
}

pub fn bookmarks() -> std::path::PathBuf {
    glib::user_config_dir().join("gtk-3.0/bookmarks")
}

fn add_bookmarks(content: &mut String, files: &[gio::File]) {
    for file in files {
        let uri = file.uri();
        if !content
            .lines()
            .any(|line| bookmark_uri(line) == uri.as_str())
        {
            if !content.is_empty() && !content.ends_with('\n') {
                content.push('\n');
            }
            content.push_str(&uri);
            content.push('\n');
        }
    }
}

fn favorite(files: &[gio::File]) -> Result<(), glib::Error> {
    edit_bookmarks(false, |content| {
        add_bookmarks(content, files);
        Ok(())
    })
}

pub fn remove_favorite(file: &gio::File) -> Result<(), glib::Error> {
    let uri = file.uri();
    edit_bookmarks(false, |content| {
        *content = content
            .lines()
            .filter(|line| bookmark_uri(line) != uri.as_str())
            .map(|line| format!("{line}\n"))
            .collect();
        Ok(())
    })
}

pub fn initialize_favorites(files: &[gio::File]) -> Result<(), glib::Error> {
    edit_bookmarks(true, |content| {
        add_bookmarks(content, files);
        Ok(())
    })
}

fn bookmark_uri(line: &str) -> &str {
    line.split_once(' ').map_or(line, |(uri, _)| uri)
}

/// Move a bookmark by URI under the same lock as add/remove. Labels and other
/// applications' bookmarks are preserved; never move the actual file.
fn reorder_bookmarks(content: &str, from: &str, to: &str, after: bool) -> Option<String> {
    if from == to {
        return Some(content.to_owned());
    }
    let mut lines: Vec<_> = content.lines().collect();
    let source = lines.iter().position(|line| bookmark_uri(line) == from)?;
    let line = lines.remove(source);
    let target = lines.iter().position(|line| bookmark_uri(line) == to)?;
    lines.insert(target + usize::from(after), line);
    let mut result = lines.join("\n");
    if content.ends_with('\n') {
        result.push('\n');
    }
    Some(result)
}

pub fn reorder_favorite(from: &str, to: &str, after: bool) -> Result<(), glib::Error> {
    edit_bookmarks(false, |content| {
        *content = reorder_bookmarks(content, from, to, after)
            .ok_or_else(|| error("Избранное изменилось. Повторите перетаскивание."))?;
        Ok(())
    })
}

fn edit_bookmarks(
    initialize: bool,
    update: impl FnOnce(&mut String) -> Result<(), glib::Error>,
) -> Result<(), glib::Error> {
    let path = bookmarks();
    let directory = path.parent().unwrap();
    std::fs::create_dir_all(directory).map_err(error)?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(directory.join("uwu-bookmarks.lock"))
        .map_err(error)?;
    lock.lock().map_err(error)?;
    let marker = directory.join("uwu-bookmarks-initialized");
    if initialize && marker.exists() {
        return Ok(());
    }
    let mut content = match std::fs::read_to_string(&path) {
        Ok(content) => content,
        Err(problem) if problem.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(problem) => return Err(error(problem)),
    };
    let original = content.clone();
    update(&mut content)?;
    if content != original || !path.exists() {
        let mut temp = tempfile::NamedTempFile::new_in(directory).map_err(error)?;
        temp.write_all(content.as_bytes()).map_err(error)?;
        temp.persist(&path).map_err(error)?;
    }
    if initialize {
        std::fs::write(marker, b"1\n").map_err(error)?;
    }
    Ok(())
}

#[cfg(test)]
mod bookmark_order_tests {
    use super::*;
    #[test]
    fn reorder_preserves_labels_and_untouched_lines() {
        let original = "file:///a First folder\nfile:///b\nfile:///c Third folder\n";
        let moved = reorder_bookmarks(original, "file:///c", "file:///a", false).unwrap();
        assert_eq!(
            moved,
            "file:///c Third folder\nfile:///a First folder\nfile:///b\n"
        );
        assert_eq!(
            reorder_bookmarks(&moved, "file:///c", "file:///b", true).as_deref(),
            Some(original)
        );
        assert!(reorder_bookmarks(original, "file:///a", "file:///missing", false).is_none());
    }
}

fn format_date(seconds: u64) -> Option<String> {
    glib::DateTime::from_unix_local(seconds.try_into().ok()?)
        .ok()?
        .format("%d.%m.%Y %H:%M")
        .ok()
        .map(Into::into)
}

fn directory_size(file: &gio::File) -> Result<u64, glib::Error> {
    let mut total = 0u64;
    let mut pending = vec![file.clone()];
    while let Some(directory) = pending.pop() {
        let entries = directory.enumerate_children(
            "standard::name,standard::type,standard::size",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            gio::Cancellable::NONE,
        )?;
        while let Some(info) = entries.next_file(gio::Cancellable::NONE)? {
            if info.file_type() == gio::FileType::Directory {
                pending.push(directory.child(info.name()));
            } else {
                total = total.saturating_add(info.size().max(0) as u64);
            }
        }
    }
    Ok(total)
}

fn properties(files: &[gio::File]) -> Result<Vec<(&'static str, String)>, glib::Error> {
    use std::collections::BTreeSet;

    let mut total = 0u64;
    let mut types = BTreeSet::new();
    let mut permissions = BTreeSet::new();
    let mut modified = Vec::new();
    let mut names = Vec::new();
    let mut rows = Vec::new();
    for file in files {
        let info = file.query_info(
            "standard::display-name,standard::type,standard::size,standard::content-type,time::created,time::modified,owner::user,unix::mode",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            gio::Cancellable::NONE,
        )?;
        let size = if info.file_type() == gio::FileType::Directory {
            directory_size(file)?
        } else {
            info.size().max(0) as u64
        };
        total = total.saturating_add(size);
        let kind = info
            .content_type()
            .map(|kind| gio::content_type_get_description(&kind));
        let mode = info
            .has_attribute("unix::mode")
            .then(|| info.attribute_uint32("unix::mode") & 0o7777);
        let changed = info
            .has_attribute("time::modified")
            .then(|| info.attribute_uint64("time::modified"));
        if files.len() == 1 {
            rows.push(("Имя", info.display_name().into()));
            if let Some(kind) = kind {
                rows.push(("Тип", kind.into()));
            }
            if let Some(parent) = file.parent() {
                rows.push(("Расположение", parent.parse_name().into()));
            }
            rows.push((
                "Размер",
                format!("{} ({size} байт)", glib::format_size(size)),
            ));
            if info.has_attribute("time::created")
                && let Some(time) = format_date(info.attribute_uint64("time::created"))
            {
                rows.push(("Создан", time));
            }
            if let Some(time) = changed.and_then(format_date) {
                rows.push(("Изменён", time));
            }
            if let Some(owner) = info.attribute_string("owner::user") {
                rows.push(("Владелец", owner.into()));
            }
            if let Some(mode) = mode {
                for (title, offset) in [
                    ("Права владельца", 6),
                    ("Права группы", 3),
                    ("Права остальных", 0),
                ] {
                    let access = match (mode >> offset) & 7 {
                        0 => "Нет доступа",
                        1 => "Выполнение",
                        2 => "Только запись",
                        3 => "Запись и выполнение",
                        4 => "Только чтение",
                        5 => "Чтение и выполнение",
                        6 => "Чтение и запись",
                        _ => "Чтение, запись и выполнение",
                    };
                    rows.push((title, access.into()));
                }
            }
        } else {
            if names.len() < 4 {
                names.push(info.display_name().to_string());
            }
            if let Some(kind) = kind {
                types.insert(kind.to_string());
            }
            if let Some(time) = changed {
                modified.push(time);
            }
            permissions.insert(mode);
        }
    }
    if files.len() > 1 {
        let mut names = names.join(", ");
        if files.len() > 4 {
            names.push_str(&format!(" и ещё {}", files.len() - 4));
        }
        rows.push(("Файлы", names));
        rows.push(("Количество", files.len().to_string()));
        rows.push(("Общий размер", glib::format_size(total).into()));
        if !types.is_empty() {
            rows.push(("Типы", types.into_iter().collect::<Vec<_>>().join(" · ")));
        }
        if let Some(start) = modified.iter().min().copied().and_then(format_date)
            && let Some(end) = modified.iter().max().copied().and_then(format_date)
        {
            rows.push((
                "Изменены",
                if start == end {
                    start
                } else {
                    format!("{start} — {end}")
                },
            ));
        }
        if permissions.len() > 1 {
            rows.push(("Права доступа", "Различаются".into()));
        } else if let Some(Some(mode)) = permissions.first() {
            rows.push(("Права доступа", format!("{mode:04o}")));
        }
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_clipboard_is_an_error() {
        assert!(read_payload(&[0xff], false).is_err());
        assert!(read_payload(b"bad-header\nfile:///tmp/test", true).is_err());
        assert!(read_payload(b"not a URI", false).is_err());
    }

    #[test]
    fn clipboard_preserves_file_uris_and_cut_flag() {
        let files = [gio::File::for_path("/tmp/файл с пробелами.txt")];
        let payload = clipboard_payload(&files, true).unwrap();
        let (decoded, cut) = read_payload(payload.bytes(COPIED_FILES), true).unwrap();
        assert!(cut);
        assert!(decoded[0].equal(&files[0]));
        let (decoded, cut) = read_payload(payload.bytes(URI_LIST), false).unwrap();
        assert!(!cut);
        assert!(decoded[0].equal(&files[0]));
    }
}
