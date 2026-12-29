//! Destructive operations are deliberately restricted to the GIO trash
//! namespace. Never resolve a trash item's original path or follow symlinks.
use gio::prelude::*;
use gtk::{glib, prelude::*};

pub(crate) fn root() -> gio::File {
    gio::File::for_uri("trash:///")
}

pub(crate) fn contains(file: &gio::File) -> bool {
    file.uri_scheme().as_deref() == Some("trash")
        && !file.equal(&root())
        && file.has_prefix(&root())
}

fn invalid() -> glib::Error {
    glib::Error::new(
        gio::IOErrorEnum::InvalidArgument,
        "Удаление разрешено только для объектов корзины",
    )
}

enum Selection {
    All,
    Items(Vec<gio::File>),
}

fn children(file: &gio::File) -> Result<Vec<gio::File>, glib::Error> {
    let enumerator = file.enumerate_children(
        "standard::name",
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        gio::Cancellable::NONE,
    )?;
    let mut files = Vec::new();
    while let Some(info) = enumerator.next_file(gio::Cancellable::NONE)? {
        let child = enumerator.child(&info);
        if !contains(&child) {
            return Err(invalid());
        }
        files.push(child);
    }
    Ok(files)
}

fn delete_item(file: gio::File) -> Result<(), glib::Error> {
    // GVfs can delete a trashed directory as one operation. For backends
    // returning NOT_EMPTY, walk it in postorder without following symlinks.
    let mut pending = vec![(file, false)];
    while let Some((file, finalizing)) = pending.pop() {
        if !contains(&file) {
            return Err(invalid());
        }
        match file.delete(gio::Cancellable::NONE) {
            Ok(()) => (),
            Err(error) if error.matches(gio::IOErrorEnum::NotFound) => (),
            Err(error)
                if !finalizing
                    && error.matches(gio::IOErrorEnum::NotEmpty)
                    && file.query_file_type(
                        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                        gio::Cancellable::NONE,
                    ) == gio::FileType::Directory =>
            {
                let entries = children(&file)?;
                pending.push((file, true));
                pending.extend(entries.into_iter().map(|child| (child, false)));
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn execute(selection: Selection) -> Result<(), glib::Error> {
    let files = match selection {
        Selection::All => children(&root())?,
        Selection::Items(files) => files,
    };
    // Validate the entire selection before performing any deletion.
    if files.iter().any(|file| !contains(file)) {
        return Err(invalid());
    }
    let mut first_error = None;
    for file in files {
        if let Err(error) = delete_item(file) {
            first_error.get_or_insert(error);
        }
    }
    first_error.map_or(Ok(()), Err)
}

pub(crate) fn confirm_empty(
    app: &gtk::Application,
    parent: Option<&gtk::Window>,
    changed: impl Fn() + 'static,
) {
    confirm(
        app,
        parent,
        "Очистить корзину?",
        "Очистить корзину",
        Selection::All,
        changed,
    );
}

pub(crate) fn confirm_items(
    app: &gtk::Application,
    parent: Option<&gtk::Window>,
    files: Vec<(gio::File, String)>,
    changed: impl Fn() + 'static,
) {
    if files.is_empty() || files.iter().any(|(file, _)| !contains(file)) {
        return;
    }
    let message = match files.as_slice() {
        [(_, name)] => format!("Удалить «{name}» безвозвратно?"),
        _ => format!("Удалить выбранные объекты безвозвратно ({})?", files.len()),
    };
    confirm(
        app,
        parent,
        &message,
        "Удалить безвозвратно",
        Selection::Items(files.into_iter().map(|(file, _)| file).collect()),
        changed,
    );
}

fn confirm(
    app: &gtk::Application,
    parent: Option<&gtk::Window>,
    message: &str,
    action: &str,
    selection: Selection,
    changed: impl Fn() + 'static,
) {
    let dialog = gtk::MessageDialog::new(
        parent,
        gtk::DialogFlags::DESTROY_WITH_PARENT,
        gtk::MessageType::Warning,
        gtk::ButtonsType::None,
        message,
    );
    app.add_window(&dialog);
    dialog.set_secondary_text(Some(
        "Восстановить удалённые объекты из корзины будет невозможно.",
    ));
    dialog.add_button("Отмена", gtk::ResponseType::Cancel);
    dialog.add_button(action, gtk::ResponseType::Accept);
    crate::browser::style_dialog(dialog.upcast_ref(), action);
    if matches!(&selection, Selection::Items(_)) {
        crate::browser::focus_delete_confirmation(dialog.upcast_ref());
    } else {
        dialog.set_default_response(gtk::ResponseType::Cancel);
    }
    let parent = parent.map(gtk::Window::downgrade);
    let pending = std::cell::RefCell::new(Some((selection, changed)));
    let app = app.clone();
    dialog.connect_response(move |dialog, response| {
        let operation = pending.borrow_mut().take();
        let hold = (response == gtk::ResponseType::Accept).then(|| app.hold());
        dialog.close();
        if let (Some(hold), Some((selection, changed))) = (hold, operation) {
            let app = app.clone();
            let parent = parent.clone();
            glib::MainContext::default().spawn_local(async move {
                let _hold = hold;
                let result = gio::spawn_blocking(move || execute(selection)).await;
                changed();
                if let Err(error) = result.unwrap_or_else(|_| {
                    Err(glib::Error::new(
                        gio::IOErrorEnum::Failed,
                        "Операция удаления прервана",
                    ))
                }) {
                    crate::browser::present_error(
                        &app,
                        parent.and_then(|w| w.upgrade()).as_ref(),
                        "Не удалось удалить все объекты корзины",
                        &error,
                    );
                }
            });
        }
    });
    dialog.show();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_root_and_non_trash_paths_before_deletion() {
        assert!(!contains(&root()));
        assert!(!contains(&gio::File::for_path("/tmp/uwu-delete-test")));
        assert!(!contains(&gio::File::for_uri(
            "file:///tmp/uwu-delete-test"
        )));
        let result = execute(Selection::Items(vec![root()]));
        assert!(
            result
                .unwrap_err()
                .matches(gio::IOErrorEnum::InvalidArgument)
        );
        let result = execute(Selection::Items(vec![gio::File::for_path(
            "/tmp/uwu-delete-test",
        )]));
        assert!(
            result
                .unwrap_err()
                .matches(gio::IOErrorEnum::InvalidArgument)
        );
    }
}
