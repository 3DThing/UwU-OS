use crate::{App, Model, design::Id};
use gtk::prelude::*;
use std::rc::Rc;
use uwu_preferences::{
    Preferences,
    power::{DEFAULT_LIMIT, MINIMUM, Mode, cpu_target},
};

pub const PAGE: Id = 5397;
const TABS: Id = 5688;

struct CpuRange {
    min: u64,
    max: u64,
    steps: Vec<u64>,
}
impl CpuRange {
    fn target(&self, value: u8) -> u64 {
        let target = uwu_preferences::power::saver_target(self.min, self.max, value);
        self.steps
            .iter()
            .copied()
            .filter(|v| *v <= target)
            .max()
            .unwrap_or(target)
    }
}

pub struct Panel {
    host: gtk::ScrolledWindow,
    buttons: [gtk::Button; 3],
    marks: [gtk::Label; 3],
    percent: gtk::Switch,
    cores: gtk::ComboBoxText,
    saved_cores: std::cell::Cell<Option<std::num::NonZeroU32>>,
    limit: gtk::ComboBoxText,
    saved: std::cell::Cell<Option<u8>>,
    preview: gtk::Label,
    ranges: std::cell::RefCell<Vec<CpuRange>>,
    apply: gtk::Button,
    status: gtk::Label,
    syncing: std::cell::Cell<bool>,
}

fn label(text: &str, class: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_xalign(0.);
    l.set_line_wrap(true);
    l.set_max_width_chars(32);
    l.style_context().add_class(class);
    l
}

impl Panel {
    pub fn new(overlay: &gtk::Overlay) -> Self {
        let host = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
        host.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        host.set_no_show_all(true);
        host.style_context().add_class("shortcut-panel");
        host.style_context().add_class("power");
        host.set_margin_bottom(10);
        let body = gtk::Box::new(gtk::Orientation::Vertical, 9);
        body.set_margin_end(9);
        let status = label("", "hint");
        status.set_margin_start(10);
        body.pack_start(&status, false, false, 0);
        let marks = Mode::ALL.map(|_| gtk::Label::new(None));
        let cores = gtk::ComboBoxText::new();
        let limit = gtk::ComboBoxText::new();
        let preview = label("", "hint");
        let apply = gtk::Button::with_label("Применить");
        let buttons = std::array::from_fn(|i| {
            let mode = Mode::ALL[i];
            let (icon, description) = match mode {
                Mode::PowerSaver => (
                    "battery-low-symbolic",
                    "Частота CPU ограничена, турбо отключено. Экран тусклее, подсветка клавиатуры и эффекты отключены. Wi-Fi и Bluetooth остаются доступны.",
                ),
                Mode::Balanced => (
                    "preferences-system-symbolic",
                    "Частота CPU меняется по нагрузке без турбо. Анимации, прозрачность панелей и предпросмотр в доке работают по вашим настройкам.",
                ),
                Mode::Performance => (
                    "utilities-system-monitor-symbolic",
                    "CPU может использовать весь диапазон частот и турбо. Без анимаций, прозрачности панелей и предпросмотра в доке. Расход заряда выше.",
                ),
            };
            let b = gtk::Button::new();
            b.style_context().add_class("mode");
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            let image = gtk::Image::from_icon_name(Some(icon), gtk::IconSize::LargeToolbar);
            row.pack_start(&image, false, false, 0);
            let copy = gtk::Box::new(gtk::Orientation::Vertical, 4);
            copy.add(&label(mode.title(), "heading"));
            copy.add(&label(description, "hint"));
            row.pack_start(&copy, true, true, 0);
            marks[i].style_context().add_class("mark");
            row.pack_end(&marks[i], false, false, 0);
            b.add(&row);
            body.pack_start(&b, false, false, 0);
            if mode == Mode::PowerSaver {
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                row.style_context().add_class("shortcut-row");
                let copy = gtk::Box::new(gtk::Orientation::Vertical, 3);
                copy.pack_start(&label("Предел частоты CPU", ""), false, false, 0);
                copy.pack_start(&preview, false, false, 0);
                row.pack_start(&copy, true, true, 0);
                row.pack_end(&limit, false, false, 0);
                body.pack_start(&row, false, false, 0);
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                row.style_context().add_class("shortcut-row");
                row.pack_start(&label("Активные ядра CPU", ""), true, true, 0);
                for w in [cores.upcast_ref::<gtk::Widget>(), apply.upcast_ref()] {
                    w.set_valign(gtk::Align::Center);
                    row.pack_start(w, false, false, 0);
                }
                body.pack_start(&row, false, false, 0);
            }
            b
        });
        let percent = gtk::Switch::new();
        percent.style_context().add_class("uwu-notification-switch");
        percent.set_valign(gtk::Align::Center);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        line.style_context().add_class("shortcut-row");
        line.pack_start(&label("Процент рядом с батареей", ""), true, true, 0);
        line.pack_end(&percent, false, false, 0);
        body.pack_start(&line, false, false, 0);
        host.add(&body);
        body.show_all();
        overlay.add_overlay(&host);
        Self {
            host,
            buttons,
            marks,
            percent,
            cores,
            saved_cores: Default::default(),
            limit,
            preview,
            ranges: Default::default(),
            apply,
            saved: Default::default(),
            status,
            syncing: Default::default(),
        }
    }
    pub fn connect(&self, app: &Rc<App>) {
        for (button, mode) in self.buttons.iter().zip(Mode::ALL) {
            let weak = Rc::downgrade(app);
            button.connect_clicked(move |_| {
                if let Some(app) = weak.upgrade() {
                    app.write(
                        Some(PAGE as usize),
                        move |p| {
                            p.power_mode = mode;
                            Ok(())
                        },
                        |_| {},
                    );
                }
            });
        }
        let weak = Rc::downgrade(app);
        self.cores.connect_changed(move |_| {
            if let Some(app) = weak.upgrade() {
                app.power.update_preview();
            }
        });
        let weak = Rc::downgrade(app);
        self.limit.connect_changed(move |_| {
            if let Some(app) = weak.upgrade() {
                app.power.update_preview();
            }
        });
        let weak = Rc::downgrade(app);
        self.limit.connect_map(move |_| {
            if let Some(app) = weak.upgrade() {
                app.power.load_limits();
            }
        });
        let weak = Rc::downgrade(app);
        self.apply.connect_clicked(move |_| {
            if let Some(app) = weak.upgrade() {
                let value = app.power.selected();
                let cores = app.power.selected_cores();
                app.write(
                    None,
                    move |p| {
                        p.saver_cpu_cores = cores;
                        p.saver_cpu_percent = Some(value);
                        Ok(())
                    },
                    |_| {},
                );
            }
        });
        let weak = Rc::downgrade(app);
        self.percent.connect_state_set(move |_, value| {
            if let Some(app) = weak.upgrade()
                && !app.power.syncing.get()
            {
                app.write(
                    Some(TABS as usize),
                    move |p| {
                        p.panels.battery_percent = value;
                        Ok(())
                    },
                    |_| {},
                );
            }
            gtk::glib::Propagation::Proceed
        });
        if let Some(path) = std::env::var_os("UWU_POWER_STATUS").map(std::path::PathBuf::from)
            && let Some(parent) = path.parent()
            && let Ok(monitor) = gio::File::for_path(parent)
                .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
        {
            let weak = Rc::downgrade(app);
            monitor.connect_changed(move |_, file, other, _| {
                let relevant = |f: &gio::File| f.path().as_ref() == Some(&path);
                if (relevant(file) || other.is_some_and(relevant))
                    && let Some(app) = weak.upgrade()
                {
                    app.power.sync(&Preferences::load().unwrap_or_default());
                }
            });
            app.window.connect_destroy(move |_| {
                monitor.cancel();
            });
        }
        self.sync(&Preferences::load().unwrap_or_default());
    }
    fn selected(&self) -> u8 {
        self.limit
            .active_id()
            .and_then(|id| id.parse().ok())
            .or(self.saved.get())
            .unwrap_or(DEFAULT_LIMIT)
    }
    fn selected_cores(&self) -> Option<std::num::NonZeroU32> {
        self.cores
            .active_id()
            .map(|id| id.parse().ok())
            .unwrap_or(self.saved_cores.get())
    }
    fn populate_cores(&self, selected: Option<std::num::NonZeroU32>) {
        use uwu_preferences::power::{CORE_COUNT, online_cores};
        let count =
            online_cores(std::path::Path::new("/sys/devices/system/cpu")).map_or(0, |g| g.len());
        let total = std::fs::read_to_string(CORE_COUNT)
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .unwrap_or(0)
            .max(count);
        self.cores.remove_all();
        self.cores.append(Some("all"), "Все");
        for n in 1..total {
            self.cores
                .append(Some(&n.to_string()), &format!("{n} из {total}"));
        }
        let id = selected.map_or_else(|| "all".into(), |n| n.to_string());
        if !self.cores.set_active_id(Some(&id)) {
            self.cores.set_active_id(Some("all"));
        }
        self.cores.set_sensitive(total > 1 || selected.is_some());
        self.update_preview();
    }
    fn load_limits(&self) {
        self.populate_cores(self.selected_cores());
        let selected = self.selected();
        let ranges = std::fs::read_dir("/sys/devices/system/cpu/cpufreq")
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("policy"))
            .filter_map(|e| {
                let p = e.path();
                let (min, max) = cpu_target(&p, Mode::PowerSaver, 100)?;
                let steps = std::fs::read_to_string(p.join("scaling_available_frequencies"))
                    .unwrap_or_default()
                    .split_whitespace()
                    .filter_map(|s| s.parse().ok())
                    .filter(|v| *v >= min && *v <= max)
                    .collect();
                Some(CpuRange { min, max, steps })
            })
            .collect::<Vec<_>>();
        self.ranges.replace(ranges);
        self.populate(selected);
    }
    fn populate(&self, selected: u8) {
        self.limit.remove_all();
        let ranges = self.ranges.borrow();
        for value in (MINIMUM..=100).step_by(10) {
            if !ranges.is_empty()
                && ![MINIMUM, DEFAULT_LIMIT, 100, selected].contains(&value)
                && ranges.iter().all(|r| r.target(value) == r.min)
            {
                continue;
            }
            let title = if value == MINIMUM {
                "Минимум".into()
            } else {
                format!("{value}%")
            };
            self.limit.append(Some(&value.to_string()), &title);
        }
        self.limit.set_active_id(Some(&selected.to_string()));
        self.update_preview();
    }
    fn update_preview(&self) {
        let value = self.selected();
        self.apply.set_sensitive(
            self.saved.get() != Some(value) || self.selected_cores() != self.saved_cores.get(),
        );
        let ranges = self.ranges.borrow();
        let minimum = ranges.iter().all(|r| r.target(value) == r.min);
        let limits = ranges.iter().map(|r| r.target(value) / 1000);
        let range = limits.fold(None, |r: Option<(u64, u64)>, n| {
            Some(r.map_or((n, n), |(a, b)| (a.min(n), b.max(n))))
        });
        self.preview.set_text(&match range {
            Some((a, b)) if a == b => {
                if minimum {
                    format!("{a} МГц · минимум")
                } else {
                    format!("≈ {a} МГц")
                }
            }
            Some((a, b)) => format!("По ядрам ≈ {a}–{b} МГц"),
            None => "Нет данных о частоте".into(),
        });
    }
    pub fn sync(&self, p: &Preferences) {
        for (i, mode) in Mode::ALL.into_iter().enumerate() {
            let style = self.buttons[i].style_context();
            if p.power_mode == mode {
                style.add_class("chosen");
                self.marks[i].set_text("✓");
            } else {
                style.remove_class("chosen");
                self.marks[i].set_text("○");
            }
        }
        let value = p.saver_limit();
        if self.saved.get().is_none() || self.saved_cores.get() != p.saver_cpu_cores {
            self.saved_cores.set(p.saver_cpu_cores);
            self.populate_cores(p.saver_cpu_cores);
        }
        if self.saved.replace(Some(value)) != Some(value) {
            self.populate(value);
            self.update_preview();
        }
        self.syncing.set(true);
        self.percent.set_state(p.panels.battery_percent);
        self.syncing.set(false);
        let status = std::env::var_os("UWU_POWER_STATUS")
            .and_then(|path| std::fs::read_to_string(path).ok());
        self.status
            .set_text(match status.as_deref().and_then(|s| s.split_once('\n')) {
                Some((name, report)) if name == p.power_mode.id() => report.trim(),
                Some(_) => "Ожидание применения профиля…",
                None => "Нет данных от сеанса UwU OS. Аппаратные изменения не подтверждены.",
            });
    }
    pub fn focused(&self, w: &gtk::ApplicationWindow) -> bool {
        self.host.is_mapped()
            && w.focused_widget()
                .is_some_and(|v| v.is_ancestor(&self.host))
    }
    pub fn place(&self, m: &Model) {
        let visible = m.frame == PAGE && m.overlay.is_none();
        if visible {
            let r = m.design.rect(&m.state, &m.design.nodes[&TABS]);
            self.host.set_margin_start(r.x.round() as i32);
            self.host
                .set_margin_end((m.view.w - r.x - r.w).max(0.).round() as i32);
            self.host.set_margin_top((r.y + r.h + 10.).round() as i32);
        }
        self.host.set_visible(visible);
    }
}

#[test]
#[ignore = "requires GTK display"]
fn preview_power() {
    gtk::init().unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Design/PinkPie");
    let mut m = Model::load(&root).unwrap();
    m.frame = PAGE;
    let overlay = gtk::Overlay::new();
    let canvas = gtk::DrawingArea::new();
    overlay.add(&canvas);
    let window = gtk::OffscreenWindow::new();
    window.add(&overlay);
    let styles = crate::hotkeys::Panel::new(&overlay);
    let panel = Panel::new(&overlay);
    for width in [680, 1000] {
        canvas.set_size_request(width, 660);
        m.rebuild(
            crate::design::Rect {
                x: 0.,
                y: 0.,
                w: width.into(),
                h: 660.,
            },
            width.into(),
            660.,
        );
        panel.place(&m);
        window.show_all();
        for name in [
            "theme",
            "Themes/ShadowPink",
            "Themes/DarkOcean",
            "Themes/BlueSea",
        ] {
            styles.theme(&uwu_preferences::read_theme(&root.join(format!("{name}.json"))).unwrap());
            for mode in Mode::ALL {
                panel.sync(&Preferences {
                    power_mode: mode,
                    ..Default::default()
                });
                while gtk::events_pending() {
                    gtk::main_iteration_do(false);
                }
                assert!(panel.host.is_mapped());
                assert_eq!(panel.selected(), 60);
                panel.load_limits();
                panel.limit.set_active_id(Some("0"));
                panel.update_preview();
                assert!(!panel.preview.text().is_empty());
                assert!(panel.apply.is_sensitive());
                panel.limit.set_active_id(Some("60"));
                panel.update_preview();
                assert!(!panel.apply.is_sensitive());
                if panel.cores.set_active_id(Some("1")) {
                    panel.update_preview();
                    assert!(panel.apply.is_sensitive());
                    assert!(panel.cores.set_active_id(Some("all")));
                    panel.update_preview();
                    assert!(!panel.apply.is_sensitive());
                }
                assert_eq!(
                    panel
                        .buttons
                        .iter()
                        .filter(|b| b.style_context().has_class("chosen"))
                        .count(),
                    1
                );
                assert!(panel.buttons.iter().all(|b| b.allocated_width() >= 300));
            }
        }
    }
}
