use gtk::glib;
use gtk::{
    Orientation::{Horizontal, Vertical},
    prelude::*,
};

pub fn navigation(
    stack: &gtk::Stack,
    split: &gtk::Paned,
    metrics: &uwu_gtk_chrome::theme::Layout,
) -> gtk::Box {
    let bar = gtk::Box::new(Vertical, 0);
    bar.style_context().add_class("files-sidebar");
    let mut captions = Vec::new();
    let section = super::label("ОБЗОР");
    section.set_ellipsize(gtk::pango::EllipsizeMode::End);
    section.style_context().add_class("files-section");
    bar.add(&section);
    captions.push(section);
    for (id, name, icon) in [
        ("tasks", "Задачи", "view-list-symbolic"),
        (
            "resources",
            "Нагрузка",
            "power-profile-performance-symbolic",
        ),
        ("history", "История", "document-open-recent-symbolic"),
        ("users", "Пользователи", "system-users-symbolic"),
        ("startup", "Автозапуск", "system-run-symbolic"),
        ("services", "Службы", "preferences-system-symbolic"),
        ("clean", "Очистка", "edit-clear-all-symbolic"),
    ] {
        let button = gtk::Button::new();
        if id == "startup" {
            let section = super::label("СИСТЕМА");
            section.set_ellipsize(gtk::pango::EllipsizeMode::End);
            section.style_context().add_class("files-section");
            section.style_context().add_class("files-devices");
            bar.add(&section);
            captions.push(section);
        }
        let row = gtk::Box::new(Horizontal, metrics.sidebar_icon_gap);
        let image = gtk::Image::from_icon_name(Some(icon), gtk::IconSize::Button);
        image.set_pixel_size(metrics.sidebar_icon_size);
        row.add(&image);
        let caption = super::label(name);
        caption.set_ellipsize(gtk::pango::EllipsizeMode::End);
        row.pack_start(&caption, true, true, 0);
        captions.push(caption);
        button.add(&row);
        button.set_tooltip_text(Some(name));
        accessible(&button, name);
        let weak = stack.downgrade();
        button.connect_clicked(move |_| {
            if let Some(s) = weak.upgrade() {
                s.set_visible_child_name(id)
            }
        });
        let weak = button.downgrade();
        stack.connect_visible_child_name_notify(move |s| {
            if let Some(b) = weak.upgrade() {
                if s.visible_child_name().as_deref() == Some(id) {
                    b.style_context().add_class("active")
                } else {
                    b.style_context().remove_class("active")
                }
            }
        });
        if id == "tasks" {
            button.style_context().add_class("active")
        }
        bar.pack_start(&button, false, false, 0);
    }
    let toggle = gtk::Button::with_label("«");
    toggle.set_tooltip_text(Some("Свернуть или раскрыть панель"));
    accessible(&toggle, "Свернуть или раскрыть панель");
    toggle.connect_clicked(
        glib::clone!(@weak split=>move |_|split.set_position(if split.position()<=84{194}else{64})),
    );
    bar.pack_end(&toggle, false, false, 4);
    let weak = bar.downgrade();
    split.connect_position_notify(move |pane| {
        let Some(bar) = weak.upgrade() else { return };
        let compact = pane.position() <= 84;
        toggle.set_label(if compact { "»" } else { "«" });
        let style = bar.style_context();
        if compact == style.has_class("compact") {
            return;
        }
        if compact {
            style.add_class("compact")
        } else {
            style.remove_class("compact")
        }
        for label in &captions {
            label.set_visible(!compact);
        }
    });
    bar
}
pub fn icon(name: &str) -> &'static str {
    match name {
        "Firefox" | "firefox" | "firefox-bin" => "firefox",
        "Chromium" | "Google Chrome" | "chromium" | "chrome" => "web-browser",
        "Лапка" | "uwu-files" | "nautilus" | "thunar" => "folder",
        "Настройки" | "uwu-settings" => "preferences-system",
        "Мурмур" | "Терминал" | "uwu-terminal" | "bash" | "zsh" | "fish" => {
            "utilities-terminal"
        }
        "Системный монитор" | "uwu-system-moni" => "utilities-system-monitor",
        "Просмотр изображений" | "uwu-viewer" => "image-x-generic",
        "systemd" | "uwu-session" => "applications-system",
        _ => "applications-system-symbolic",
    }
}

#[derive(Clone)]
pub struct Choice {
    pub button: gtk::MenuButton,
    list: gtk::ListBox,
}
impl Choice {
    pub fn new<'a>(options: impl IntoIterator<Item = &'a str>) -> Self {
        let button = gtk::MenuButton::new();
        button.style_context().add_class("monitor-choice");
        let content = gtk::Box::new(Horizontal, 10);
        let title = super::label("");
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        title.set_max_width_chars(32);
        content.pack_start(&title, true, true, 0);
        content.add(&gtk::Image::from_icon_name(
            Some("pan-down-symbolic"),
            gtk::IconSize::Menu,
        ));
        button.add(&content);
        let pop = gtk::Popover::new(Some(&button));
        pop.style_context().add_class("monitor-options");
        let list = gtk::ListBox::new();
        list.set_selection_mode(gtk::SelectionMode::Browse);
        for (i, text) in options.into_iter().enumerate() {
            if i == 0 {
                title.set_text(text)
            }
            let item = super::label(text);
            if text.chars().count() > 38 {
                item.set_ellipsize(gtk::pango::EllipsizeMode::End);
                item.set_width_chars(38);
                item.set_tooltip_text(Some(text));
            }
            list.add(&item);
        }
        let view = super::scroll(&list);
        view.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        view.set_propagate_natural_width(true);
        view.set_propagate_natural_height(true);
        view.set_max_content_height(280);
        view.set_border_width(6);
        pop.add(&view);
        view.show_all();
        button.set_popover(Some(&pop));
        let first = list.row_at_index(0);
        button.set_sensitive(first.is_some());
        list.connect_row_selected(move |_, row| {
            if let Some(item) = row
                .and_then(|r| r.child())
                .and_then(|w| w.downcast::<gtk::Label>().ok())
            {
                title.set_text(&item.text())
            }
        });
        list.select_row(first.as_ref());
        list.connect_row_activated(gtk::glib::clone!(@weak pop=>move|_,_|pop.popdown()));
        Self { button, list }
    }
    pub fn active(&self) -> Option<u32> {
        self.list.selected_row().map(|r| r.index() as u32)
    }
    pub fn connect_changed(&self, f: impl Fn(&gtk::ListBox) + 'static) {
        self.list.connect_row_selected(move |l, _| f(l));
    }
}

pub fn accessible(w: &impl IsA<gtk::Widget>, name: &str) {
    if let Some(obj) = w.accessible() {
        obj.set_property("accessible-name", name);
    }
}
