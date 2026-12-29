use super::{History, Resource, Unit};
use gtk::{cairo, glib, prelude::*};
use std::time::Duration;
pub fn chart(history: History, resource: Resource, height: i32) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_size_request(54, height);
    let cursor = std::rc::Rc::new(std::cell::Cell::new(None::<i32>));
    if height > 100 {
        area.set_can_focus(true);
        area.add_events(
            gtk::gdk::EventMask::POINTER_MOTION_MASK | gtk::gdk::EventMask::LEAVE_NOTIFY_MASK,
        );
        area.connect_motion_notify_event(glib::clone!(@strong cursor => move |a, e| {
            let width = (a.allocated_width() - 86).max(1) as f64;
            let t = ((1. - (e.position().0 - 82.) / width) * 60.)
                .round()
                .clamp(0., 60.) as i32;
            if cursor.replace(Some(t)) != Some(t) {
                a.queue_draw()
            }
            glib::Propagation::Proceed
        }));
        area.connect_leave_notify_event(glib::clone!(@strong cursor => move |a, _| {
            cursor.set(None);
            a.queue_draw();
            glib::Propagation::Proceed
        }));
        area.connect_key_press_event(glib::clone!(@strong cursor => move |a, e| {
            use gtk::gdk::keys::constants as key;
            let t = cursor.get().unwrap_or(0);
            match e.keyval() {
                key::Left => cursor.set(Some((t + 1).min(60))),
                key::Right => cursor.set(Some((t - 1).max(0))),
                key::Escape => cursor.set(None),
                _ => return glib::Propagation::Proceed,
            }
            a.queue_draw();
            glib::Propagation::Stop
        }));
    }
    area.connect_draw(move |a, c| {
        let history = history.borrow();
        let Some((now, _, gpu)) = history.back() else {
            return glib::Propagation::Proceed;
        };
        let unit = resource.unit(*gpu);
        let i = resource as usize;
        let max = if unit == Unit::Percent {
            100.
        } else {
            let peak = history
                .iter()
                .filter_map(|(_, v, _)| v[i])
                .fold(4., f64::max);
            2f64.powf(peak.log2().ceil())
        };
        let big = height > 100;
        let left = if big { 82. } else { 3. };
        let w = (a.allocated_width() as f64 - left - 4.).max(1.);
        let top = if big { 10. } else { 4. };
        let h = (a.allocated_height() as f64 - 2. * top).max(1.);
        let style = a.style_context();
        let ink = style.color(style.state());
        let role = [
            "files_chart_cpu",
            "files_chart_ram",
            "files_chart_disk",
            "files_chart_network",
            "files_chart_gpu",
        ][i];
        let color = style.lookup_color(role).unwrap_or(ink);
        let (r, g, b) = (color.red(), color.green(), color.blue());
        if big {
            c.set_font_size(11.);
            c.set_line_width(1.);
            for j in 0..=4 {
                let y = top + h * j as f64 / 4.;
                c.set_source_rgba(ink.red(), ink.green(), ink.blue(), 0.72);
                c.move_to(0., y + 4.);
                let n = max * (4 - j) as f64 / 4.;
                let _ = c.show_text(&if unit == Unit::Percent {
                    format!("{n:.0}%")
                } else {
                    unit.format(Some(n))
                });
                c.move_to(left, y);
                c.line_to(left + w, y);
                c.set_source_rgba(ink.red(), ink.green(), ink.blue(), 0.11);
                let _ = c.stroke();
            }
            for j in 0..=6 {
                let x = left + w * j as f64 / 6.;
                c.move_to(x, top);
                c.line_to(x, top + h);
            }
            let _ = c.stroke();
        }
        let gradient = cairo::LinearGradient::new(0., top, 0., top + h);
        gradient.add_color_stop_rgba(0., r, g, b, 0.36);
        gradient.add_color_stop_rgba(1., r, g, b, 0.035);
        c.set_line_width(if big { 2.5 } else { 1.8 });
        c.set_line_cap(cairo::LineCap::Round);
        let mut samples = history.iter().peekable();
        while let Some((time, values, _)) = samples.next() {
            let Some(value) = values[i] else { continue };
            let point = |t: std::time::Instant, v: f64| {
                (
                    left + w * (1. - (*now - t).as_secs_f64() / 60.),
                    top + h * (1. - v / max),
                )
            };
            let (mut x, mut y) = point(*time, value);
            let start = x;
            let mut last = *time;
            c.move_to(x, y);
            while let Some((t, next, _)) = samples.peek()
                && *t - last < Duration::from_secs(3)
                && let Some(n) = next[i]
            {
                let (xx, yy) = point(*t, n);
                let mid = (x + xx) / 2.;
                c.curve_to(mid, y, mid, yy, xx, yy);
                (x, y) = (xx, yy);
                last = *t;
                samples.next();
            }
            c.set_source_rgb(r, g, b);
            let _ = c.stroke_preserve();
            c.line_to(x, top + h);
            c.line_to(start, top + h);
            c.close_path();
            let _ = c.set_source(&gradient);
            let _ = c.fill();
            c.set_source_rgb(r, g, b);
            c.arc(x, y, if big { 3.6 } else { 2.3 }, 0., std::f64::consts::TAU);
            let _ = c.fill();
        }
        if big && let Some(seconds) = cursor.get() {
            let x = left + w * (1. - seconds as f64 / 60.);
            let value = history
                .iter()
                .find(|(t, _, _)| ((*now - *t).as_secs_f64() - seconds as f64).abs() < 0.55)
                .and_then(|v| v.1[i]);
            let text = format!("{seconds} с назад · {}", unit.format(value));
            crate::design::accessible(a, &text);
            c.set_source_rgb(ink.red(), ink.green(), ink.blue());
            c.set_line_width(1.);
            c.move_to(x, top);
            c.line_to(x, top + h);
            let _ = c.stroke();
            c.set_font_size(13.);
            let dx = if x > left + w / 2. { x - 195. } else { x + 6. };
            let bg = style.lookup_color("files_surface").unwrap_or(ink);
            c.set_source_rgba(bg.red(), bg.green(), bg.blue(), 0.94);
            c.rectangle(dx, top, 190., 26.);
            let _ = c.fill();
            c.set_source_rgb(ink.red(), ink.green(), ink.blue());
            c.move_to(dx + 6., top + 17.);
            let _ = c.show_text(&text);
        }
        glib::Propagation::Proceed
    });
    area
}
