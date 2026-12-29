//! Shared horizontal sliders for numeric preferences.
use gtk::{glib::Propagation, prelude::*};
use uwu_preferences::MAX_NOTIFICATION_SECONDS;

pub fn new(min: f64, max: f64, step: f64) -> gtk::Scale {
    let scale = base(min, max, step);
    scale.set_digits(0);
    // GTK uses step_increment for keys but not for dragging the thumb.
    scale.connect_change_value(move |w, _, v| {
        w.set_value(min + ((v - min) / step).round() * step);
        Propagation::Stop
    });
    scale
}

fn base(min: f64, max: f64, step: f64) -> gtk::Scale {
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, min, max, step);
    scale.set_size_request(176, 48);
    scale.set_value_pos(gtk::PositionType::Top);
    scale.style_context().add_class("uwu-slider");
    scale
}

// Reserve half of the track for 0–60 seconds. Keep fractional slider
// positions on the logarithmic half so every stored second round-trips.
const MID: f64 = 60.;
fn ratio() -> f64 {
    (f64::from(MAX_NOTIFICATION_SECONDS) / MID).ln()
}
pub fn position(seconds: u32) -> f64 {
    let s = f64::from(seconds);
    if s <= MID {
        s
    } else {
        MID + MID * (s / MID).ln() / ratio()
    }
}
pub fn seconds(pos: f64) -> u32 {
    let s = if pos <= MID {
        pos
    } else {
        MID * ((pos - MID) * ratio() / MID).exp()
    };
    (s.round() as u32).min(MAX_NOTIFICATION_SECONDS)
}
pub fn timeout() -> gtk::Scale {
    let scale = base(0., 2. * MID, 1.);
    scale.set_digits(9);
    scale.connect_format_value(|_, pos| format!("{} с", seconds(pos)));
    scale.connect_change_value(|w, kind, pos| {
        use gtk::ScrollType::*;
        let current = seconds(w.value());
        let next = match kind {
            StepBackward | StepLeft | StepDown => current.saturating_sub(1),
            StepForward | StepRight | StepUp => (current + 1).min(MAX_NOTIFICATION_SECONDS),
            _ => seconds(pos),
        };
        w.set_value(position(next));
        Propagation::Stop
    });
    scale
}

#[test]
fn timeout_round_trip() {
    for s in 0..=MAX_NOTIFICATION_SECONDS {
        assert_eq!(seconds(position(s)), s);
    }
}

// Preview each motion locally, then persist once on release. Keyboard and
// scroll-wheel changes commit immediately. Ignore preference reloads mid-drag.
pub fn sync(w: &gtk::Scale, value: f64) {
    if !w.style_context().has_class("adjusting") && w.value() != value {
        w.set_value(value);
    }
}
pub fn connect(w: &gtk::Scale, save: impl Fn(&gtk::Scale) + 'static) -> gtk::glib::SignalHandlerId {
    use gtk::gdk::EventType::*;
    use std::{cell::Cell, rc::Rc};
    let start = Rc::new(Cell::new(None));
    let drag = start.clone();
    w.connect_event(move |w, event| {
        if matches!(event.event_type(), ButtonPress | TouchBegin) {
            drag.set(Some(w.value()));
            w.style_context().add_class("adjusting");
        }
        Propagation::Proceed
    });
    let save = Rc::new(save);
    let finish = save.clone();
    let drag = start.clone();
    w.connect_event_after(move |w, event| {
        if matches!(
            event.event_type(),
            ButtonRelease | TouchEnd | TouchCancel | GrabBroken
        ) && let Some(old) = drag.take()
        {
            w.style_context().remove_class("adjusting");
            if old != w.value() {
                finish(w);
            }
        }
    });
    w.connect_value_changed(move |w| {
        if start.get().is_none() {
            save(w)
        }
    })
}

#[test]
#[ignore = "requires GTK display"]
fn slider_interactions() {
    use gtk::{
        ScrollType,
        gdk::{Event, EventType},
    };
    use std::{cell::Cell, rc::Rc};
    gtk::init().unwrap();
    let w = new(0., 2000., 50.);
    let count = Rc::new(Cell::new(0));
    let calls = count.clone();
    connect(&w, move |_| calls.set(calls.get() + 1));
    w.emit_by_name::<bool>("event", &[&Event::new(EventType::ButtonPress)]);
    for pos in [42., 86., 132.] {
        w.emit_by_name::<bool>("change-value", &[&ScrollType::Jump, &pos]);
    }
    sync(&w, 0.);
    assert_eq!(w.value(), 150.);
    assert_eq!(count.get(), 0);
    w.emit_by_name::<()>("event-after", &[&Event::new(EventType::ButtonRelease)]);
    assert_eq!(count.get(), 1);
    let time = timeout();
    for s in [0, 5, 60, 61, 3600, 86399] {
        sync(&time, position(s));
        time.emit_by_name::<bool>(
            "change-value",
            &[&ScrollType::StepForward, &(time.value() + 1.)],
        );
        assert_eq!(seconds(time.value()), s + 1);
    }
}
