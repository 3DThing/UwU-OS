use crate::{label, scroll};
use gtk::{ResponseType, prelude::*};
pub fn window(w: &impl IsA<gtk::Widget>) -> Option<gtk::Window> {
    w.toplevel()?.downcast().ok()
}
pub(crate) fn confirm(w: &impl IsA<gtk::Widget>, msg: &str, action: &str) -> bool {
    message(w, msg, "", Some(action))
}
pub fn style(dialog: &gtk::Dialog, title: &str) {
    uwu_gtk_chrome::style_dialog(dialog, title);
    let heading = label(title);
    heading.set_line_wrap(true);
    heading.set_max_width_chars(48);
    heading.set_line_wrap_mode(gtk::pango::WrapMode::WordChar);
    heading.style_context().add_class("files-dialog-title");
    dialog.content_area().add(&heading);
    dialog.set_default_response(ResponseType::Cancel);
}
pub fn message(w: &impl IsA<gtk::Widget>, title: &str, text: &str, action: Option<&str>) -> bool {
    let dialog = gtk::Dialog::with_buttons(
        Some(title),
        window(w).as_ref(),
        gtk::DialogFlags::DESTROY_WITH_PARENT,
        &[],
    );
    dialog.add_button(
        if action.is_some() {
            "Отмена"
        } else {
            "Закрыть"
        },
        ResponseType::Cancel,
    );
    if let Some(action) = action {
        let accept = dialog.add_button(action, ResponseType::Accept);
        if [
            "Удалить",
            "Завершить",
            "Остановить",
            "Перезапустить",
            "Очистить",
        ]
        .iter()
        .any(|prefix| action.starts_with(prefix))
        {
            accept.style_context().add_class("monitor-danger");
        }
    }
    style(&dialog, title);
    if !text.is_empty() {
        let body = label(text);
        body.set_max_width_chars(54);
        body.set_line_wrap(true);
        body.set_line_wrap_mode(gtk::pango::WrapMode::WordChar);
        body.set_selectable(true);
        if text.lines().count() > 9 {
            let view = scroll(&body);
            view.set_min_content_width(370);
            view.set_min_content_height(240);
            dialog.content_area().add(&view);
        } else {
            dialog.content_area().add(&body);
        }
    }
    dialog.show_all();
    if action.is_none() {
        dialog.connect_response(|d, _| d.close());
        return false;
    }
    let ok = response(&dialog) == ResponseType::Accept;
    dialog.close();
    ok
}

/// Synchronous callers still dispatch events to every window. gtk_dialog_run
/// would install a modal grab even for windows created without MODAL.
pub(super) fn response(dialog: &gtk::Dialog) -> ResponseType {
    let events = gtk::glib::MainLoop::new(None, false);
    let result = std::rc::Rc::new(std::cell::Cell::new(ResponseType::Cancel));
    let answer = dialog.connect_response(
        gtk::glib::clone!(@strong result,@strong events=>move|_,r|{result.set(r);events.quit();}),
    );
    let closed = dialog.connect_hide(gtk::glib::clone!(@strong events=>move |_|events.quit()));
    dialog.show_all();
    events.run();
    if dialog.is_visible() {
        dialog.disconnect(answer);
        dialog.disconnect(closed);
    }
    result.get()
}
