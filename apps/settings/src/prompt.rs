//! Shared non-modal card for Settings. GTK supplies the native surface and input.
use gtk::{ResponseType, gdk, glib, prelude::*};
use std::{cell::RefCell, rc::Rc};

pub struct Prompt {
    pub window: gtk::Window,
    pub body: gtk::Box,
    actions: gtk::Box,
    css: gtk::CssProvider,
    buttons: RefCell<Vec<(gtk::Button, ResponseType)>>,
}
impl Prompt {
    pub fn new(parent: &gtk::ApplicationWindow, title: &str) -> Self {
        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        window.set_title(title);
        window.set_transient_for(Some(parent));
        window.set_keep_above(true);
        window.set_destroy_with_parent(true);
        window.set_decorated(false);
        window.set_resizable(false);
        window.set_position(gtk::WindowPosition::CenterOnParent);
        window.set_type_hint(gdk::WindowTypeHint::Dialog);
        if let Some(visual) = WidgetExt::screen(&window).and_then(|s| s.rgba_visual()) {
            window.set_visual(Some(&visual));
        }
        let card = gtk::Box::new(gtk::Orientation::Vertical, 14);
        let heading = gtk::Label::new(Some(title));
        heading.set_line_wrap(true);
        heading.set_line_wrap_mode(gtk::pango::WrapMode::WordChar);
        heading.set_max_width_chars(44);
        heading.set_xalign(0.);
        let body = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        actions.set_halign(gtk::Align::End);
        card.pack_start(&heading, false, false, 0);
        card.pack_start(&body, true, true, 0);
        card.pack_start(&actions, false, false, 0);
        window.add(&card);
        let theme =
            uwu_preferences::Theme::active().unwrap_or_else(|_| uwu_preferences::Theme::builtin());
        let [
            surface,
            ink,
            accent,
            _,
            _,
            row,
            text,
            _,
            border,
            hover,
            _,
            _,
        ] = theme
            .ui_roles()
            .map(|[r, g, b]| format!("#{r:02x}{g:02x}{b:02x}"));
        let css = gtk::CssProvider::new();
        css.load_from_data(format!("
 window.uwu-prompt {{background:transparent;box-shadow:none;border:0;}}
 .prompt-card {{background:{surface};color:{ink};padding:22px;border:1px solid {border};border-radius:20px;}}
 .prompt-heading {{font-size:1.24em;font-weight:700;color:{ink};}}
 .prompt-detail {{color:{ink};}}
 .prompt-action {{background:{row};color:{text};border:2px solid transparent;border-radius:14px;padding:7px 12px;box-shadow:none;outline:none;}}
 .prompt-action:hover, .prompt-action:active {{background:{hover};}}
 .prompt-action:focus {{border-color:{accent};}}
 ").as_bytes()).expect("prompt CSS");
        for (widget, class) in [
            (window.upcast_ref::<gtk::Widget>(), "uwu-prompt"),
            (card.upcast_ref(), "prompt-card"),
            (heading.upcast_ref(), "prompt-heading"),
        ] {
            widget.style_context().add_class(class);
            widget
                .style_context()
                .add_provider(&css, gtk::STYLE_PROVIDER_PRIORITY_USER + 1);
        }
        window.connect_key_press_event(|w, e| {
            if e.keyval() == gdk::keys::constants::Escape {
                w.close();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });

        Self {
            window,
            body,
            actions,
            buttons: RefCell::new(Vec::new()),
            css,
        }
    }
    pub fn set_secondary_text(&self, value: Option<&str>) {
        let label = gtk::Label::new(value);
        label.set_xalign(0.);
        label.set_line_wrap(true);
        label.set_line_wrap_mode(gtk::pango::WrapMode::WordChar);
        label.set_max_width_chars(52);
        label.style_context().add_class("prompt-detail");
        label
            .style_context()
            .add_provider(&self.css, gtk::STYLE_PROVIDER_PRIORITY_USER + 1);
        self.body.pack_start(&label, false, false, 0);
    }
    pub fn add_button(&self, label: &str, response: ResponseType) {
        let button = gtk::Button::with_label(label);
        button.style_context().add_class("prompt-action");
        button
            .style_context()
            .add_provider(&self.css, gtk::STYLE_PROVIDER_PRIORITY_USER + 1);
        self.actions.pack_start(&button, false, false, 0);
        if response == ResponseType::Cancel {
            button.grab_focus();
        }
        self.buttons.borrow_mut().push((button, response));
    }
    pub fn connect_response(&self, handler: impl Fn(&gtk::Window, ResponseType) + 'static) {
        let handler = Rc::new(handler);
        for (button, response) in self.buttons.borrow().iter() {
            let handler = handler.clone();
            let weak = self.window.downgrade();
            let response = *response;
            button.connect_clicked(move |_| {
                if let Some(window) = weak.upgrade() {
                    handler(&window, response)
                }
            });
        }
    }
    pub fn show_all(&self) {
        self.window.show_all();
    }
}

#[test]
#[ignore = "requires GTK display"]
fn prompt_focus_and_action() {
    gtk::init().unwrap();
    let app = gtk::Application::new(None, gtk::gio::ApplicationFlags::NON_UNIQUE);
    app.register(gtk::gio::Cancellable::NONE).unwrap();
    let parent = gtk::ApplicationWindow::new(&app);
    let dialog = Prompt::new(&parent, "Удалить тему?");
    dialog.set_secondary_text(Some("Ресурсы темы будут удалены."));
    dialog.add_button("Отмена", ResponseType::Cancel);
    dialog.add_button("Удалить", ResponseType::Yes);
    let result = Rc::new(std::cell::Cell::new(ResponseType::None));
    let output = result.clone();
    dialog.connect_response(move |_, r| output.set(r));
    assert_eq!(
        dialog.window.focused_widget(),
        Some(dialog.buttons.borrow()[0].0.clone().upcast())
    );
    assert!(!dialog.window.is_decorated());
    assert!(!dialog.window.is_modal());
    dialog.buttons.borrow()[1].0.emit_clicked();
    assert_eq!(result.get(), ResponseType::Yes);
    dialog.window.close();
}
