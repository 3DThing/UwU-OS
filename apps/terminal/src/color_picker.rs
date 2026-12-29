use std::{cell::Cell, rc::Rc};

use gtk::{cairo, gdk, glib, prelude::*};

pub fn hex_color(color: &gdk::RGBA) -> String {
    let byte = |channel: f64| (channel * 255.0).round() as u8;
    format!(
        "#{:02X}{:02X}{:02X}",
        byte(color.red()),
        byte(color.green()),
        byte(color.blue())
    )
}

fn rgb(hue: f64, saturation: f64, value: f64) -> gdk::RGBA {
    let (mut red, mut green, mut blue) = (0.0, 0.0, 0.0);
    unsafe {
        gtk::ffi::gtk_hsv_to_rgb(hue, saturation, value, &mut red, &mut green, &mut blue);
    }
    gdk::RGBA::new(red, green, blue, 1.0)
}

fn rounded_rect(cr: &cairo::Context, width: f64, height: f64, radius: f64) {
    use std::f64::consts::FRAC_PI_2;
    cr.new_sub_path();
    for (i, (x, y)) in [
        (width - radius, radius),
        (width - radius, height - radius),
        (radius, height - radius),
        (radius, radius),
    ]
    .into_iter()
    .enumerate()
    {
        cr.arc(
            x,
            y,
            radius,
            (i as f64 - 1.0) * FRAC_PI_2,
            i as f64 * FRAC_PI_2,
        );
    }
    cr.close_path();
}

pub fn sample(
    color: &Rc<Cell<gdk::RGBA>>,
    width: i32,
    height: i32,
    radius: f64,
) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_size_request(width, height);
    let color = color.clone();
    area.connect_draw(move |area, cr| {
        rounded_rect(
            cr,
            f64::from(area.allocated_width()),
            f64::from(area.allocated_height()),
            radius,
        );
        gdk::prelude::GdkContextExt::set_source_rgba(cr, &color.get());
        let _ = cr.fill();
        glib::Propagation::Proceed
    });
    area
}

#[derive(Clone, Copy)]
struct Hsv {
    hue: f64,
    saturation: f64,
    value: f64,
}

impl Hsv {
    fn from_color(color: gdk::RGBA, previous_hue: f64) -> Self {
        let (hue, saturation, value) = gtk::rgb_to_hsv(color.red(), color.green(), color.blue());
        Self {
            hue: if saturation == 0.0 { previous_hue } else { hue },
            saturation,
            value,
        }
    }

    fn color(self) -> gdk::RGBA {
        rgb(self.hue, self.saturation, self.value)
    }
}

fn gradient_control(state: &Rc<Cell<Hsv>>, hue_strip: bool) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_size_request(288, if hue_strip { 20 } else { 140 });
    let state = state.clone();
    area.connect_draw(move |area, cr| {
        let width = f64::from(area.allocated_width());
        let height = f64::from(area.allocated_height());
        let state = state.get();
        let _ = cr.save();
        if hue_strip {
            cr.translate(0.0, 3.0);
            rounded_rect(cr, width, height - 6.0, 7.0);
            let rainbow = cairo::LinearGradient::new(0.0, 0.0, width, 0.0);
            for step in 0..=6 {
                let position = f64::from(step) / 6.0;
                let color = rgb(position, 1.0, 1.0);
                rainbow.add_color_stop_rgb(position, color.red(), color.green(), color.blue());
            }
            let _ = cr.set_source(&rainbow);
            let _ = cr.fill();
        } else {
            rounded_rect(cr, width, height, 10.0);
            cr.clip();
            let saturation = cairo::LinearGradient::new(0.0, 0.0, width, 0.0);
            let hue = rgb(state.hue, 1.0, 1.0);
            saturation.add_color_stop_rgb(0.0, 1.0, 1.0, 1.0);
            saturation.add_color_stop_rgb(1.0, hue.red(), hue.green(), hue.blue());
            let _ = cr.set_source(&saturation);
            let _ = cr.paint();
            let brightness = cairo::LinearGradient::new(0.0, 0.0, 0.0, height);
            brightness.add_color_stop_rgba(0.0, 0.0, 0.0, 0.0, 0.0);
            brightness.add_color_stop_rgb(1.0, 0.0, 0.0, 0.0);
            let _ = cr.set_source(&brightness);
            let _ = cr.paint();
        }
        let _ = cr.restore();
        let (x, y, radius, color) = if hue_strip {
            (
                state.hue * width,
                height / 2.0,
                9.0,
                rgb(state.hue, 0.65, 0.68),
            )
        } else {
            (
                state.saturation * width,
                (1.0 - state.value) * height,
                7.0,
                state.color(),
            )
        };
        cr.arc(
            x.clamp(radius + 1.0, width - radius - 1.0),
            y.clamp(radius + 1.0, height - radius - 1.0),
            radius,
            0.0,
            std::f64::consts::TAU,
        );
        gdk::prelude::GdkContextExt::set_source_rgba(cr, &color);
        let _ = cr.fill_preserve();
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.set_line_width(2.0);
        let _ = cr.stroke();
        glib::Propagation::Proceed
    });
    area
}

fn pointer_control(
    area: &gtk::DrawingArea,
    update: impl Fn(f64, f64) + 'static,
) -> gtk::GestureDrag {
    let drag = gtk::GestureDrag::new(area);
    let update = Rc::new(update);
    let begin = update.clone();
    drag.connect_drag_begin(move |_, x, y| begin(x, y));
    drag.connect_drag_update(move |gesture, dx, dy| {
        if let Some((x, y)) = gesture.start_point() {
            update(x + dx, y + dy);
        }
    });
    drag
}

pub async fn choose(parent: &gtk::Dialog, title: &str, initial: gdk::RGBA) -> Option<gdk::RGBA> {
    let dialog = gtk::Dialog::builder()
        .title(title)
        .transient_for(parent)
        .modal(false)
        .destroy_with_parent(true)
        .decorated(false)
        .resizable(false)
        .build();
    let style = dialog.style_context();
    style.add_class("murmur-dialog");
    style.add_class("murmur-picker");
    if let Some(visual) = WidgetExt::screen(&dialog).and_then(|screen| screen.rgba_visual()) {
        dialog.set_visual(Some(&visual));
        style.add_class("murmur-picker-rounded");
    }
    let panel = gtk::Box::new(gtk::Orientation::Vertical, 0);
    panel.style_context().add_class("murmur-picker-surface");
    let surface = gtk::Fixed::new();
    surface.set_size_request(328, 388);
    panel.add(&surface);
    dialog.content_area().pack_start(&panel, true, true, 0);

    let heading = gtk::Label::new(Some(title));
    heading.set_xalign(0.0);
    heading.style_context().add_class("murmur-picker-heading");
    surface.put(&heading, 20, 16);

    let close = gtk::Button::with_label("×");
    close.style_context().add_class("murmur-picker-close");
    close.set_tooltip_text(Some("Закрыть"));
    close.connect_clicked(
        glib::clone!(@weak dialog => move |_| dialog.response(gtk::ResponseType::Cancel)),
    );
    surface.put(&close, 274, 10);

    let state = Rc::new(Cell::new(Hsv::from_color(initial, 0.0)));
    let color = Rc::new(Cell::new(initial));
    let saturation = gradient_control(&state, false);
    let hue = gradient_control(&state, true);
    surface.put(&saturation, 20, 58);
    surface.put(&hue, 20, 208);

    let entry = gtk::Entry::new();
    entry.set_width_chars(7);
    entry.set_max_length(7);
    entry.set_size_request(186, 38);
    entry.set_text(&hex_color(&initial));
    let hex = gtk::Label::new(Some("HEX"));
    hex.set_mnemonic_widget(Some(&entry));
    let sample_label = gtk::Label::new(Some("Образец"));
    for label in [&hex, &sample_label] {
        label.style_context().add_class("murmur-detail");
    }
    surface.put(&hex, 20, 244);
    surface.put(&sample_label, 224, 244);
    surface.put(&entry, 20, 265);
    let sample = sample(&color, 84, 38, 10.0);
    surface.put(&sample, 224, 265);

    let divider = gtk::Separator::new(gtk::Orientation::Horizontal);
    divider.set_size_request(288, 1);
    surface.put(&divider, 20, 324);
    let cancel = gtk::Button::with_label("Отмена");
    cancel.set_size_request(96, 36);
    cancel.connect_clicked(
        glib::clone!(@weak dialog => move |_| dialog.response(gtk::ResponseType::Cancel)),
    );
    let done = gtk::Button::with_label("Готово");
    done.set_size_request(96, 36);
    done.style_context().add_class("murmur-primary");
    done.connect_clicked(
        glib::clone!(@weak dialog => move |_| dialog.response(gtk::ResponseType::Accept)),
    );
    surface.put(&cancel, 20, 340);
    surface.put(&done, 212, 340);
    entry.connect_activate(glib::clone!(@weak done => move |_| {
        if done.is_sensitive() {
            done.emit_clicked();
        }
    }));

    let updating_entry = Rc::new(Cell::new(false));
    entry.connect_changed(glib::clone!(@strong state, @strong color, @strong updating_entry,
        @weak done, @weak saturation, @weak hue, @weak sample => move |entry| {
        if updating_entry.get() {
            return;
        }
        let text = entry.text();
        let color_text = text.strip_prefix('#').unwrap_or(text.as_str());
        let parsed = (color_text.len() == 6 && color_text.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .then(|| gdk::RGBA::parse(&format!("#{color_text}")).ok())
            .flatten();
        done.set_sensitive(parsed.is_some());
        if let Some(parsed) = parsed {
            entry.style_context().remove_class("error");
            color.set(parsed);
            state.set(Hsv::from_color(parsed, state.get().hue));
            saturation.queue_draw();
            hue.queue_draw();
            sample.queue_draw();
        } else {
            entry.style_context().add_class("error");
        }
    }));

    let gestures = [&saturation, &hue].into_iter().enumerate().map(|(index, area)| {
        pointer_control(area, glib::clone!(@strong state, @strong color, @strong updating_entry,
            @weak entry, @weak done, @weak area, @weak saturation, @weak hue, @weak sample => move |x, y| {
            let mut selected = state.get();
            let x = (x / f64::from(area.allocated_width())).clamp(0.0, 1.0);
            if index == 0 {
                selected.saturation = x;
                selected.value = 1.0 - (y / f64::from(area.allocated_height())).clamp(0.0, 1.0);
            } else {
                selected.hue = x;
            }
            state.set(selected);
            let selected_color = selected.color();
            color.set(selected_color);
            updating_entry.set(true);
            entry.set_text(&hex_color(&selected_color));
            updating_entry.set(false);
            entry.style_context().remove_class("error");
            done.set_sensitive(true);
            saturation.queue_draw();
            hue.queue_draw();
            sample.queue_draw();
        }))
    }).collect::<Vec<_>>();

    panel.show_all();
    let result = (dialog.run_future().await == gtk::ResponseType::Accept).then(|| color.get());
    drop(gestures);
    unsafe { dialog.destroy() };
    result
}
