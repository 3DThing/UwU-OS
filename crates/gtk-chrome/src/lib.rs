use gtk::{
    gdk,
    glib::{self, clone},
    prelude::*,
};
pub mod theme;
pub fn header(window: &gtk::ApplicationWindow) -> gtk::HeaderBar {
    window.style_context().add_class("files-window");
    window.connect_window_state_event(|window, event| {
        let style = window.style_context();
        if event
            .new_window_state()
            .intersects(gdk::WindowState::MAXIMIZED | gdk::WindowState::FULLSCREEN)
        {
            style.add_class("files-window-expanded");
        } else {
            style.remove_class("files-window-expanded");
        }
        glib::Propagation::Proceed
    });

    let header = gtk::HeaderBar::new();
    header.style_context().add_class("files-main-header");
    header.set_has_subtitle(false);
    header.set_spacing(7);
    add_window_controls(&header, window);
    header
}

#[derive(Clone, Copy)]
enum WindowControl {
    Close,
    Maximize,
    Minimize,
}

fn add_window_controls(header: &gtk::HeaderBar, window: &gtk::ApplicationWindow) {
    use WindowControl::{Close, Maximize, Minimize};

    for (control, title) in [
        (Close, "Закрыть"),
        (Maximize, "Развернуть"),
        (Minimize, "Свернуть"),
    ] {
        let button = gtk::Button::new();
        button.style_context().add_class("titlebutton");
        button.set_valign(gtk::Align::Center);
        button.set_tooltip_text(Some(title));
        if let Some(accessible) = button.accessible() {
            accessible.set_name(title);
        }
        if matches!(control, Close) {
            button.style_context().add_class("close");
        }
        let glyph = gtk::DrawingArea::new();
        glyph.style_context().add_class("files-title-glyph");
        glyph.set_size_request(16, 16);
        glyph.set_halign(gtk::Align::Center);
        glyph.set_valign(gtk::Align::Center);
        glyph.connect_draw(
            clone!(@weak window => @default-return glib::Propagation::Proceed, move |glyph, cr| {
                let style = glyph.style_context();
                let color = style.color(style.state());
                cr.set_source_rgba(color.red(), color.green(), color.blue(), color.alpha());
                cr.set_line_width(1.8);
                cr.set_line_cap(gtk::cairo::LineCap::Round);
                cr.set_line_join(gtk::cairo::LineJoin::Round);
                match control {
                    Close => {
                        cr.move_to(3.5, 3.5);
                        cr.line_to(12.5, 12.5);
                        cr.move_to(12.5, 3.5);
                        cr.line_to(3.5, 12.5);
                    }
                    Maximize if window.is_maximized() => {
                        cr.rectangle(2.5, 5.5, 8.0, 8.0);
                        cr.move_to(5.5, 5.5);
                        cr.line_to(5.5, 2.5);
                        cr.line_to(13.5, 2.5);
                        cr.line_to(13.5, 10.5);
                        cr.line_to(10.5, 10.5);
                    }
                    Maximize => cr.rectangle(3.0, 3.0, 10.0, 10.0),
                    Minimize => {
                        cr.move_to(2.5, 8.5);
                        cr.line_to(13.5, 8.5);
                    }
                }
                let _ = cr.stroke();
                glib::Propagation::Proceed
            }),
        );
        if matches!(control, Maximize) {
            window.connect_is_maximized_notify(clone!(@weak glyph, @weak button => move |window| {
                let title = if window.is_maximized() { "Восстановить" } else { "Развернуть" };
                button.set_tooltip_text(Some(title));
                if let Some(accessible) = button.accessible() {
                    accessible.set_name(title);
                }
                glyph.queue_draw();
            }));
        }
        button.add(&glyph);
        button.connect_clicked(clone!(@weak window => move |_| match control {
            Close => window.close(),
            Maximize if window.is_maximized() => window.unmaximize(),
            Maximize => window.maximize(),
            Minimize => window.iconify(),
        }));
        header.pack_end(&button);
    }
}

pub fn style_dialog(dialog: &gtk::Dialog, title: &str) {
    dialog.set_keep_above(true);
    dialog.connect_key_press_event(|dialog, event| {
        if event.keyval() == gdk::keys::constants::Escape {
            dialog.response(gtk::ResponseType::Cancel);
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    let style = dialog.style_context();
    style.add_class("files-window");
    style.add_class("files-dialog");
    dialog.set_title(title);
    dialog.set_decorated(false);
    dialog.set_resizable(false);
    if let Some(visual) =
        gtk::prelude::WidgetExt::screen(dialog).and_then(|screen| screen.rgba_visual())
    {
        dialog.set_visual(Some(&visual));
        style.add_class("files-dialog-rounded");
    }
    let content = dialog.content_area();
    content.style_context().add_class("files-dialog-card");
    content.set_spacing(8);
}
