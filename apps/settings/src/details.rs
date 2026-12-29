//! Live controls replace the static sample cards below the page tabs.
use super::*;

pub struct Panel {
    host: gtk::ScrolledWindow,
    content: gtk::Box,
}

pub fn row(body: &gtk::Box, title: &str, widget: &impl IsA<gtk::Widget>) {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    line.style_context().add_class("shortcut-row");
    let label = gtk::Label::new(Some(title));
    label.set_xalign(0.);
    label.set_line_wrap(true);
    label.set_max_width_chars(32);
    line.pack_start(&label, true, true, 0);
    line.pack_end(widget, false, false, 0);
    body.pack_start(&line, false, false, 0);
}
pub fn note(body: &gtk::Box, text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.);
    label.set_line_wrap(true);
    label.set_max_width_chars(58);
    label.style_context().add_class("hint");
    body.pack_start(&label, false, false, 0);
    label
}
fn tabs(frame: Id) -> Option<Id> {
    match frame {
        4654 if std::env::var_os("UWU_DISPLAY_CONTROL").is_some() => Some(4848),
        4751 => Some(4854),
        6113 => Some(6485),
        5048 => Some(5379),
        5494 => Some(5696),
        5591 => Some(5704),
        5865 => Some(5913),
        6609 => Some(6803),
        6706 => Some(6809),
        _ => None,
    }
}
impl Panel {
    pub fn new(overlay: &gtk::Overlay) -> Self {
        let host = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
        host.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        host.set_no_show_all(true);
        host.style_context().add_class("shortcut-panel");
        host.set_margin_bottom(16);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 10);
        content.set_margin_end(10);
        host.add(&content);
        overlay.add_overlay(&host);
        Self { host, content }
    }
    pub fn switch(&self, app: &Rc<App>, frame: Id) {
        for child in self.content.children() {
            self.content.remove(&child);
        }
        if tabs(frame).is_none() {
            return;
        }
        self.content
            .set_margin_end(if matches!(frame, 6609 | 6706) { 0 } else { 10 });
        let body = gtk::Box::new(gtk::Orientation::Vertical, 10);
        self.content.pack_start(&body, false, false, 0);
        match frame {
            4654 => displays::outputs(app, &body),
            4751 => displays::night(app, &body),
            6113 => {
                let entry = gtk::Entry::new();
                entry.set_placeholder_text(Some("Введите текст для проверки клавиатуры"));
                note(&body, "Проверка ввода");
                body.pack_start(&entry, false, false, 0);
            }
            5048 => microphone(&body),
            5494 | 5591 | 5865 => crate::energy::show(app, &body, frame),
            6609 | 6706 => accounts::show(&body, frame == 6609),
            _ => return,
        }
        self.content.show_all();
        self.host.vadjustment().set_value(0.);
    }
    #[cfg(test)]
    pub fn preview(&self, body: &gtk::Box) {
        self.content.pack_start(body, false, false, 0);
        self.content.set_margin_end(0);
        self.content.show_all();
    }
    #[cfg(test)]
    pub fn viewport(&self) -> gtk::Adjustment {
        self.host.hadjustment()
    }
    #[cfg(test)]
    pub fn verify(&self, m: &Model) {
        if tabs(m.frame).is_some() {
            assert!(self.content.is_mapped(), "unmapped page {}", m.frame);
            assert!(
                self.content.allocated_width() > 200 && self.content.allocated_height() > 30,
                "empty page {}",
                m.frame
            );
            assert!(!self.content.children().is_empty());
            if m.frame == 4654 && std::env::var_os("UWU_MOCK_NETWORK").is_some() {
                let body = self.content.children()[0]
                    .clone()
                    .downcast::<gtk::Box>()
                    .unwrap();
                let widgets = body
                    .children()
                    .into_iter()
                    .filter_map(|line| line.downcast::<gtk::Box>().ok())
                    .flat_map(|line| line.children())
                    .collect::<Vec<_>>();
                let choices: Vec<_> = widgets
                    .iter()
                    .filter_map(|w| w.downcast_ref::<gtk::ComboBoxText>())
                    .collect();
                let apply = widgets
                    .iter()
                    .filter_map(|w| w.downcast_ref::<gtk::Button>())
                    .find(|b| b.label().as_deref() == Some("Применить"))
                    .unwrap();
                assert!(!apply.is_sensitive());
                for c in choices {
                    let initial = c.active();
                    c.set_active(Some(if initial == Some(0) { 1 } else { 0 }));
                    assert!(apply.is_sensitive());
                    c.set_active(initial);
                    assert!(!apply.is_sensitive());
                }
            }
        }
    }
    pub fn focused(&self, w: &gtk::ApplicationWindow) -> bool {
        self.host.is_mapped()
            && w.focused_widget()
                .is_some_and(|v| v.is_ancestor(&self.host))
    }
    pub fn place(&self, m: &Model) {
        let tab = tabs(m.frame).filter(|_| m.overlay.is_none());
        if let Some(id) = tab {
            let r = m.design.rect(&m.state, &m.design.nodes[&id]);
            self.host.set_margin_start(r.x.round() as i32);
            self.host
                .set_margin_end((m.view.w - r.x - r.w).max(0.).round() as i32);
            self.host.set_margin_top((r.y + r.h + 10.).round() as i32);
        }
        self.host.set_visible(tab.is_some());
    }
}

/// Input capture is explicit, bounded and never written to disk.
fn microphone(body: &gtk::Box) {
    let action = gtk::Button::with_label("Проверить микрофон");
    let level = gtk::ProgressBar::new();
    let status = note(body, "Проверка длится 3 секунды. Звук не сохраняется.");
    body.pack_start(&level, false, false, 0);
    body.pack_start(&action, false, false, 0);
    action.connect_clicked(move |b| {
        use std::ffi::OsStr;
        let argv = [
            "parec",
            "--raw",
            "--format=s16le",
            "--rate=16000",
            "--channels=1",
            "--latency-msec=50",
        ]
        .map(OsStr::new);
        let Ok(child) = gio::Subprocess::newv(&argv, gio::SubprocessFlags::STDOUT_PIPE) else {
            status.set_text("Не удалось запустить parec");
            return;
        };
        b.set_sensitive(false);
        status.set_text("Говорите в микрофон…");
        let (b, status, level) = (b.clone(), status.clone(), level.clone());
        let stop = b.connect_unmap(glib::clone!(@strong child=>move |_|child.force_exit()));
        let timer = glib::timeout_add_local_once(
            Duration::from_secs(3),
            glib::clone!(@strong child=>move ||child.force_exit()),
        );
        glib::MainContext::default().spawn_local(async move {
            let stream = child.stdout_pipe().unwrap();
            let mut heard = false;
            while let Ok(bytes) = stream
                .read_bytes_future(1600, glib::Priority::DEFAULT)
                .await
            {
                if bytes.is_empty() {
                    break;
                }
                heard = true;
                let (samples, _) = bytes.as_chunks::<2>();
                let peak = samples
                    .iter()
                    .map(|&sample| i16::from_le_bytes(sample).unsigned_abs())
                    .max()
                    .unwrap_or_default();
                level.set_fraction(f64::from(peak) / 32768.);
            }
            if glib::MainContext::default()
                .find_source_by_id(&timer)
                .is_some()
            {
                timer.remove();
            }
            child.force_exit();
            let _ = child.wait_future().await;
            b.disconnect(stop);
            b.set_sensitive(true);
            status.set_text(if heard {
                "Проверка завершена"
            } else {
                "Не удалось получить сигнал микрофона"
            });
        });
    });
}
