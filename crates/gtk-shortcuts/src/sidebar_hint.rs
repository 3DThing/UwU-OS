//! Non-modal, theme-native caption for an icon-only navigation row.
use gtk::{gdk, prelude::*};

pub struct SidebarHint {
    popover: gtk::Popover,
    label: gtk::Label,
}

impl SidebarHint {
    pub fn new(anchor: &impl IsA<gtk::Widget>) -> Self {
        let popover = gtk::Popover::new(Some(anchor));
        popover.set_position(gtk::PositionType::Right);
        popover.set_modal(false);
        popover.set_can_focus(false);
        popover.set_no_show_all(true);
        popover.style_context().add_class("uwu-sidebar-hint");
        let label = gtk::Label::new(None);
        label.set_margin_start(10);
        label.set_margin_end(10);
        label.set_margin_top(6);
        label.set_margin_bottom(6);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.set_max_width_chars(40);
        popover.add(&label);
        label.show();
        Self { popover, label }
    }

    pub fn show(&self, rect: gdk::Rectangle, text: &str) {
        self.label.set_text(text);
        self.popover.set_pointing_to(&rect);
        self.popover.popup();
    }

    pub fn hide(&self) {
        if self.popover.is_visible() {
            self.popover.popdown();
        }
    }
}
