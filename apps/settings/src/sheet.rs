use gtk::prelude::*;

pub struct Sheet {
    pub body: gtk::Box,
    pub save: gtk::Button,
}

pub fn close(widget: &impl IsA<gtk::Widget>) {
    if let Some(stack) = widget
        .ancestor(gtk::Stack::static_type())
        .and_then(|w| w.downcast::<gtk::Stack>().ok())
        && let Some(page) = stack.child_by_name("sheet")
        && widget.is_ancestor(&page)
    {
        stack.set_visible_child_name("settings");
        stack.remove(&page);
    }
}

impl Sheet {
    pub fn new(stack: &gtk::Stack, title: &str, action: Option<&str>) -> Self {
        if let Some(old) = stack.child_by_name("sheet") {
            stack.remove(&old);
        }
        let pane = gtk::Box::new(gtk::Orientation::Vertical, 18);
        pane.style_context().add_class("uwu-sheet");
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        let back = gtk::Button::with_label("‹  Назад");
        back.connect_clicked(close);
        bar.pack_start(&back, false, false, 0);
        let heading = gtk::Label::new(Some(title.strip_prefix("PinkPie · ").unwrap_or(title)));
        heading.set_ellipsize(gtk::pango::EllipsizeMode::End);
        heading.set_xalign(0.);
        heading.style_context().add_class("heading");
        bar.pack_start(&heading, true, true, 0);
        let save = gtk::Button::with_label(action.unwrap_or_default());
        if action.is_some() {
            save.style_context().add_class("suggested-action");
            bar.pack_end(&save, false, false, 0);
        }
        pane.pack_start(&bar, false, false, 0);
        let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
        body.set_margin_start(32);
        body.set_margin_end(32);
        pane.pack_start(&body, true, true, 0);
        stack.add_named(&pane, "sheet");
        pane.show_all();
        stack.set_visible_child(&pane);
        Self { body, save }
    }
}
