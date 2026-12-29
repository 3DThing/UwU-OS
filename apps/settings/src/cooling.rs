use crate::{Model, design::Id, slider};
use gtk::{glib, prelude::*};
use std::{cell::Cell, rc::Rc, time::Duration};
use uwu_cooling::{Fan, Profile, TEMPS};

pub const PAGE: Id = 4_000_000_030;

pub struct Panel(gtk::ScrolledWindow, gtk::Switch, Cell<bool>);
impl Panel {
    pub fn new(overlay: &gtk::Overlay) -> Self {
        let host = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
        host.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        host.set_no_show_all(true);
        host.style_context().add_class("shortcut-panel");
        host.style_context().add_class("cooling");
        host.set_margin_bottom(12);
        overlay.add_overlay(&host);
        Self(host, gtk::Switch::new(), Cell::new(false))
    }
    pub fn connect(&self, app: &Rc<crate::App>) {
        self.sync(&uwu_preferences::Preferences::load().unwrap_or_default());
        let weak = Rc::downgrade(app);
        self.1.connect_state_set(move |_, value| {
            if let Some(app) = weak.upgrade()
                && !app.cooling.2.get()
            {
                app.write(
                    Some(PAGE as usize),
                    move |p| {
                        p.panels.cooling_icon = value;
                        Ok(())
                    },
                    |_| {},
                );
            }
            glib::Propagation::Proceed
        });
    }
    pub fn sync(&self, prefs: &uwu_preferences::Preferences) {
        self.2.set(true);
        self.1.set_state(prefs.panels.cooling_icon);
        self.2.set(false);
    }
    pub fn focused(&self, w: &gtk::ApplicationWindow) -> bool {
        self.0.is_mapped() && w.focused_widget().is_some_and(|v| v.is_ancestor(&self.0))
    }
    pub fn place(&self, m: &Model) {
        let visible = m.frame == PAGE && m.overlay.is_none();
        if visible {
            let title = m.config.window_layout[&PAGE].center[0];
            let r = m.design.rect(&m.state, &m.design.nodes[&title]);
            self.0.set_margin_start(r.x.round() as i32);
            self.0
                .set_margin_end((m.view.w - r.x - r.w).max(0.).round() as i32);
            self.0
                .set_margin_top((r.y + r.h + 10.).max(m.view.y + 60.).round() as i32);
        }
        self.0.set_visible(visible);
    }
    pub fn switch(&self, dest: Id) {
        if let Some(parent) = self.1.parent().and_then(|p| p.downcast::<gtk::Box>().ok()) {
            parent.remove(&self.1);
        }
        if let Some(child) = self.0.child() {
            self.0.remove(&child)
        }
        if dest != PAGE {
            return;
        }
        let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
        body.set_margin_end(8);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.style_context().add_class("shortcut-row");
        row.pack_start(&label("Значок охлаждения в трее", "heading"), true, true, 0);
        self.1.set_valign(gtk::Align::Center);
        row.pack_end(&self.1, false, false, 0);
        content.add(&row);
        content.add(&body);
        self.0.add(&content);
        content.show_all();
        self.0.vadjustment().set_value(0.);
        let status = label("Проверяем доступность охлаждения…", "hint");
        body.add(&status);
        body.show_all();
        let weak = body.downgrade();
        glib::MainContext::default().spawn_local(async move {
            loop {
                let fans = gio::spawn_blocking(uwu_cooling::detect)
                    .await
                    .unwrap_or_default();
                let Some(body) = weak.upgrade() else { return };
                for fan in fans {
                    card(&body, fan);
                }
                if body.children().len() > 1 {
                    body.remove(&status);
                    body.show_all();
                    return;
                }
                status.set_text(
                    "Контроллер или датчик временно недоступен. Управление появится автоматически.",
                );
                drop(body);
                glib::timeout_future(Duration::from_secs(3)).await;
                if weak.upgrade().is_none() {
                    return;
                }
            }
        });
    }
}
fn label(text: &str, class: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_xalign(0.);
    l.set_line_wrap(true);
    l.set_max_width_chars(38);
    l.style_context().add_class(class);
    l
}
fn mode(p: Profile) -> usize {
    match p {
        Profile::Standard => 0,
        Profile::Manual(_) => 1,
        Profile::Curve(_) => 2,
    }
}
const MODES: [&str; 3] = ["Стандартный", "Ручной", "По графику"];
fn card(body: &gtk::Box, fan: Fan) {
    let Ok(initial) = fan.current() else { return };
    let card = gtk::Box::new(gtk::Orientation::Vertical, 8);
    card.style_context().add_class("shortcut-row");
    body.pack_start(&card, false, false, 0);
    card.add(&label(&fan.label, "heading"));
    let live = label("Чтение датчиков…", "telemetry");
    live.set_line_wrap(false);
    card.add(&live);
    let modes = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    card.add(&modes);
    let buttons = MODES.map(gtk::Button::with_label);
    for b in &buttons {
        modes.pack_start(b, true, true, 0)
    }
    let manual = slider::new(fan.min.into(), fan.max.into(), 1.);
    manual.set_value(
        match initial {
            Profile::Manual(v) => v,
            _ => fan.defaults()[2],
        }
        .into(),
    );
    let unit = fan.unit();
    manual.connect_format_value(move |_, v| format!("{v:.0} {unit}"));
    manual.set_no_show_all(true);
    card.add(&manual);
    let saved = uwu_cooling::curves::Curves::load()
        .ok()
        .and_then(|curves| curves.preset(&fan));
    let curve = Rc::new(Cell::new(match initial {
        Profile::Curve(v) => v,
        _ => saved
            .filter(|p| fan.valid(Profile::Curve(*p)))
            .unwrap_or_else(|| fan.defaults()),
    }));
    let graph = graph(&fan, curve.clone());
    graph.show_all();
    graph.set_no_show_all(true);
    card.add(&graph);
    let hint = label("", "hint");
    card.add(&hint);
    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let message = label("", "hint");
    footer.pack_start(&message, true, true, 0);
    let apply = gtk::Button::with_label("Применить");
    apply.style_context().add_class("suggested-action");
    footer.pack_end(&apply, false, false, 0);
    card.add(&footer);
    let selected = Rc::new(Cell::new(mode(initial)));
    let group = buttons.each_ref().map(|b| b.downgrade());
    for (i, b) in buttons.iter().enumerate() {
        let (manual, graph, hint, group, selected) = (
            manual.clone(),
            graph.clone(),
            hint.clone(),
            group.clone(),
            selected.clone(),
        );
        let trip = fan.trip;
        let extra = if fan.is_smc()
            && std::path::Path::new("/usr/local/lib/cpu-cooling/controller.py").exists()
        {
            "Служба cpu-cooling временно уступит управление. "
        } else {
            ""
        };
        b.connect_clicked(move |_| {
            selected.set(i);
            for (j, w) in group.iter().enumerate() {
                if let Some(w) = w.upgrade() {
                    if i == j {
                        w.style_context().add_class("chosen")
                    } else {
                        w.style_context().remove_class("chosen")
                    }
                }
            }
            manual.set_visible(i == 1);
            graph.set_visible(i == 2);
            if i == 0 {
                hint.set_text(
                    "Управление системой или прошивкой. График останется в настройках, автозапуск отключится.",
                )
            } else {
                let duration = if i == 2 {
                    "График сохраняется для этого вентилятора и применяется после включения и сна."
                } else {
                    "Временно, до сна или перезагрузки. Сохранённый график не меняется."
                };
                hint.set_text(&format!(
                    "{extra}{duration} При {trip} °C включится штатный режим."
                ))
            }
        });
    }
    buttons[mode(initial)].emit_clicked();
    let id = fan.id.clone();
    let weak = card.downgrade();
    apply.connect_clicked(move |_| {
        let Some(card) = weak.upgrade() else { return };
        let profile = match selected.get() {
            0 => Profile::Standard,
            1 => Profile::Manual(manual.value().round() as u32),
            _ => Profile::Curve(curve.get()),
        };
        let (id, message) = (id.clone(), message.clone());
        card.set_sensitive(false);
        message.set_text("Подтвердите изменение…");
        glib::MainContext::default().spawn_local(async move {
            let result =
                gio::spawn_blocking(move || match uwu_cooling::apply_profile(&id, profile) {
                    Ok(()) if matches!(profile, Profile::Curve(_)) => "График сохранён и применён",
                    Ok(()) => "Применено",
                    Err(message) => message,
                })
                .await
                .unwrap_or("Операция прервана");
            message.set_text(result);
            card.set_sensitive(true);
        });
    });
    let weak = live.downgrade();
    glib::MainContext::default().spawn_local(async move {
        let mut fan = fan;
        while let Some(live) = weak.upgrade() {
            if live.is_mapped() {
                let Ok((f, text)) = gio::spawn_blocking(move || {
                    let text = match (fan.sample(), fan.current()) {
                        (Ok((temp, rpm)), Ok(p)) => {
                            format!("{temp} °C  ·  {rpm} об/мин  ·  {}", MODES[mode(p)])
                        }
                        _ => "Контроллер или датчик недоступен".into(),
                    };
                    (fan, text)
                })
                .await
                else {
                    break;
                };
                fan = f;
                if live.text() != text {
                    live.set_text(&text)
                }
            }
            drop(live);
            glib::timeout_future(Duration::from_secs(2)).await;
        }
    });
}

type Points = Rc<Cell<[u32; 6]>>;
fn graph(fan: &Fan, curve: Points) -> gtk::Box {
    let box_ = gtk::Box::new(gtk::Orientation::Vertical, 2);
    let area = gtk::DrawingArea::new();
    area.set_size_request(280, 160);
    area.style_context().add_class("chart");
    box_.add(&area);
    let (min, max) = (fan.min, fan.max);
    let index = Rc::new(Cell::new(2usize));
    let scale = slider::new(min.into(), max.into(), 1.);
    scale.set_value(curve.get()[2].into());
    box_.add(&scale);
    box_.add(&label(
        "Перетащите точку или настройте её ползунком.",
        "hint",
    ));
    let x = |i: usize, w: f64| 52. + (w - 78.) * f64::from(TEMPS[i] - 30) / 60.;
    let y = move |v: u32, h: f64| 16. + (h - 50.) * f64::from(max - v) / f64::from(max - min);
    let (points, active) = (curve.clone(), index.clone());
    area.connect_draw(move |area, cr| {
        let (w, h) = (
            area.allocated_width() as f64,
            area.allocated_height() as f64,
        );
        let style = area.style_context();
        let ink = style.color(gtk::StateFlags::NORMAL);
        let accent = style.color(gtk::StateFlags::SELECTED);
        let color =
            |c: &gtk::gdk::RGBA, a: f64| cr.set_source_rgba(c.red(), c.green(), c.blue(), a);
        cr.set_font_size(12.);
        cr.set_line_width(1.);
        for i in 0..=4 {
            let v = min + (max - min) * i / 4;
            color(&ink, 0.16);
            cr.move_to(52., y(v, h));
            cr.line_to(w - 26., y(v, h));
            let _ = cr.stroke();
            color(&ink, 0.85);
            cr.move_to(4., y(v, h) + 4.);
            let _ = cr.show_text(&v.to_string());
        }
        for (i, t) in TEMPS.iter().enumerate() {
            cr.move_to(x(i, w) - 10., h - 10.);
            let _ = cr.show_text(&format!("{t}°"));
        }
        cr.new_path();
        let values = points.get();
        for (i, v) in values.iter().enumerate() {
            cr.line_to(x(i, w), y(*v, h))
        }
        color(&accent, 1.);
        cr.set_line_width(3.);
        let _ = cr.stroke_preserve();
        cr.line_to(w - 26., h - 34.);
        cr.line_to(52., h - 34.);
        color(&accent, 0.14);
        let _ = cr.fill();
        for (i, v) in values.iter().enumerate() {
            let radius = if i == active.get() { 8. } else { 5. };
            cr.arc(x(i, w), y(*v, h), radius, 0., std::f64::consts::TAU);
            color(&accent, 1.);
            let _ = cr.fill_preserve();
            color(&ink, 0.75);
            cr.set_line_width(1.);
            let _ = cr.stroke();
        }
        glib::Propagation::Stop
    });
    let active = index.clone();
    let unit = fan.unit();
    scale.connect_format_value(move |_, v| {
        format!("{} °C   ·   {v:.0} {unit}", TEMPS[active.get()])
    });
    let weak = area.downgrade();
    let (points, active) = (curve.clone(), index.clone());
    scale.connect_value_changed(move |s| {
        let mut values = points.get();
        let i = active.get();
        let v = s.value().round() as u32;
        values[i] = v;
        for l in &mut values[..i] {
            *l = (*l).min(v)
        }
        for r in &mut values[i + 1..] {
            *r = (*r).max(v)
        }
        points.set(values);
        if let Some(a) = weak.upgrade() {
            a.queue_draw()
        }
    });
    use gtk::gdk::EventMask;
    area.add_events(
        EventMask::BUTTON_PRESS_MASK
            | EventMask::BUTTON1_MOTION_MASK
            | EventMask::BUTTON_RELEASE_MASK,
    );
    let drag = Rc::new(Cell::new(false));
    let (pressed, s) = (drag.clone(), scale.clone());
    area.connect_button_press_event(move |a, e| {
        if e.button() == 1 {
            let w = a.allocated_width() as f64;
            let i = (0..6)
                .min_by_key(|&i| (x(i, w) - e.position().0).abs() as i32)
                .unwrap();
            index.set(i);
            s.set_value(curve.get()[i].into());
            s.queue_draw();
            a.queue_draw();
            pressed.set(true);
        }
        glib::Propagation::Stop
    });
    let pressed = drag.clone();
    area.connect_motion_notify_event(move |a, e| {
        if pressed.get() {
            let ratio =
                ((e.position().1 - 16.) / (a.allocated_height() as f64 - 50.)).clamp(0., 1.);
            scale.set_value((max as f64 - ratio * (max - min) as f64).round());
        }
        glib::Propagation::Stop
    });
    area.connect_button_release_event(move |_, _| {
        drag.set(false);
        glib::Propagation::Stop
    });
    box_
}

#[test]
#[ignore = "requires GTK display and supported hardware"]
fn preview_cooling() {
    gtk::init().unwrap();
    let fan = uwu_cooling::detect().into_iter().next().unwrap();
    let window = gtk::OffscreenWindow::new();
    let overlay = gtk::Overlay::new();
    let styles = crate::hotkeys::Panel::new(&overlay);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.style_context().add_class("shortcut-panel");
    body.style_context().add_class("cooling");
    window.add(&body);
    card(&body, fan);
    window.show_all();
    let container = body.children()[0].clone().downcast::<gtk::Box>().unwrap();
    let row = container.children()[2]
        .clone()
        .downcast::<gtk::Box>()
        .unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Design/PinkPie");
    let page = gtk::OffscreenWindow::new();
    let panel = Panel::new(&overlay);
    let canvas = gtk::DrawingArea::new();
    canvas.set_size_request(680, 660);
    overlay.add(&canvas);
    page.add(&overlay);
    let mut m = Model::load(&root).unwrap();
    m.frame = PAGE;
    m.rebuild(
        crate::design::Rect {
            x: 0.,
            y: 0.,
            w: 680.,
            h: 660.,
        },
        680.,
        660.,
    );
    panel.switch(PAGE);
    panel.place(&m);
    page.show_all();
    for _ in 0..50 {
        while gtk::events_pending() {
            gtk::main_iteration_do(false);
        }
        if panel.0.child().is_some_and(|c| c.is_mapped()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(panel.0.child().unwrap().is_mapped());
    assert!(panel.0.allocated_width() >= 364);
    panel.switch(m.config.overview);
    assert!(panel.0.child().is_none());
    for name in [
        "theme",
        "Themes/ShadowPink",
        "Themes/DarkOcean",
        "Themes/BlueSea",
    ] {
        styles.theme(&uwu_preferences::read_theme(&root.join(format!("{name}.json"))).unwrap());
        for width in [364, 696] {
            window.set_size_request(width, -1);
            for (i, b) in row.children().iter().enumerate() {
                b.downcast_ref::<gtk::Button>().unwrap().emit_clicked();
                for _ in 0..5 {
                    while gtk::events_pending() {
                        gtk::main_iteration_do(false);
                    }
                    std::thread::sleep(Duration::from_millis(12));
                }
                assert_eq!(container.children()[3].is_visible(), i == 1);
                assert_eq!(container.children()[4].is_visible(), i == 2);
                assert_eq!(window.allocated_width(), width);
                assert!(
                    window.allocated_height() <= 610,
                    "{}",
                    window.allocated_height()
                );
                if let Some(dir) = std::env::var_os("UWU_PREVIEW_DIR") {
                    let path = format!("{}-{width}-{i}.png", name.split('/').next_back().unwrap());
                    window
                        .pixbuf()
                        .unwrap()
                        .savev(std::path::PathBuf::from(dir).join(path), "png", &[])
                        .unwrap();
                }
            }
        }
    }
}
