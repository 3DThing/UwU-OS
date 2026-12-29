use super::*;
use std::{io, os::unix::net::UnixDatagram, time::Instant};
use uwu_preferences::display::{Mode, Output, Request};

struct Preview {
    socket: UnixDatagram,
    _path: tempfile::TempPath,
}
impl Drop for Preview {
    fn drop(&mut self) {
        let _ = self.socket.set_nonblocking(true);
        if let Ok(data) = serde_json::to_vec(&Request::Cancel) {
            let _ = self.socket.send(&data);
        }
    }
}
fn preview(dir: PathBuf, request: Request) -> io::Result<Preview> {
    let file = tempfile::NamedTempFile::new_in(&dir)?;
    let path = file.into_temp_path();
    std::fs::remove_file(&path)?;
    let socket = UnixDatagram::bind(&path)?;
    socket.set_write_timeout(Some(Duration::from_millis(200)))?;
    socket.set_read_timeout(Some(Duration::from_secs(4)))?;
    socket.connect(dir.join("control"))?;
    let guard = Preview {
        socket,
        _path: path,
    };
    guard.socket.send(&serde_json::to_vec(&request)?)?;
    let mut buffer = [0; 32];
    let len = guard.socket.recv(&mut buffer)?;
    if &buffer[..len] != b"presented" {
        return Err(io::Error::other("Предпросмотр недоступен"));
    }
    Ok(guard)
}
impl App {
    fn preview_output(
        self: &Rc<Self>,
        dir: PathBuf,
        output: String,
        mode: Mode,
        config: uwu_preferences::OutputPreferences,
        extended: bool,
    ) {
        if self.busy.replace(true) {
            return;
        }
        let app = self.clone();
        let name = output.clone();
        glib::MainContext::default().spawn_local(async move {
            let start = Instant::now();
            let request = if extended {
                Request::Configure(
                    name,
                    mode,
                    config.scale_percent.unwrap_or(100),
                    config.rotation,
                )
            } else {
                Request::Preview(name, mode)
            };
            let result = gio::spawn_blocking(move || preview(dir, request)).await;
            app.busy.set(false);
            let guard = match result {
                Ok(Ok(g)) => g,
                _ => {
                    app.message(
                        "Показ режима не подтверждён. Возвращаем прежние настройки.",
                        true,
                    );
                    return;
                }
            };
            use gtk::ResponseType as R;
            let dialog = gtk::MessageDialog::new(
                Some(&app.window),
                gtk::DialogFlags::DESTROY_WITH_PARENT,
                gtk::MessageType::Question,
                gtk::ButtonsType::None,
                &format!(
                    "{output} · {}\nСохранить режим? Через 9 секунд он будет отменён.",
                    mode.label()
                ),
            );
            dialog.add_buttons(&[("Вернуть", R::Cancel), ("Сохранить", R::Accept)]);
            dialog.set_default_response(R::Cancel);
            let weak = dialog.downgrade();
            let timer = glib::timeout_add_local_once(Duration::from_secs(9), move || {
                if let Some(d) = weak.upgrade() {
                    d.response(R::Cancel);
                }
            });
            let answer = dialog.run_future().await;
            dialog.hide();
            // No callbacks retain this dialog once the response future completes.
            unsafe {
                dialog.destroy();
            }
            if glib::MainContext::default()
                .find_source_by_id(&timer)
                .is_some()
            {
                timer.remove();
            }
            if answer == R::Accept && start.elapsed() < Duration::from_secs(14) {
                app.write(
                    None,
                    move |p| {
                        if start.elapsed() >= Duration::from_secs(14) {
                            return Err(io::Error::other("Время подтверждения истекло"));
                        }
                        p.outputs.insert(output, config);
                        Ok(())
                    },
                    move |app| {
                        drop(guard);
                        app.refresh();
                        if app.model.borrow().frame == 4654 {
                            app.details.switch(app, 4654);
                        }
                    },
                );
            }
        });
    }
}

use details::{note, row};
use uwu_preferences::{Preferences, Rotation};
fn combo(labels: &[&str], active: usize) -> gtk::ComboBoxText {
    let c = gtk::ComboBoxText::new();
    for label in labels {
        c.append_text(label);
    }
    c.set_active(Some(active as u32));
    c
}

pub fn outputs(app: &Rc<App>, body: &gtk::Box) {
    let Some(dir) = std::env::var_os("UWU_DISPLAY_CONTROL").map(PathBuf::from) else {
        return;
    };
    let catalog = std::fs::read(dir.join("outputs.json"))
        .and_then(|b| Ok(serde_json::from_slice::<Vec<Output>>(&b)?));
    let reload = gtk::Button::with_label("Обновить");
    let weak = Rc::downgrade(app);
    reload.connect_clicked(move |_| {
        if let Some(app) = weak.upgrade() {
            app.details.switch(&app, 4654)
        }
    });
    row(body, "Подключённые дисплеи", &reload);
    let list = match catalog {
        Ok(list) if !list.is_empty() => list,
        Ok(_) => {
            note(body, "Нет подключённых дисплеев");
            return;
        }
        Err(e) => {
            note(body, &format!("Не удалось получить видеорежимы — {e}"));
            return;
        }
    };
    for mut output in list {
        output.modes.sort_by_key(|m| (m.width, m.height, m.millihz));
        output.modes.dedup();
        let Some(active) = output.modes.iter().position(|m| *m == output.current) else {
            note(body, "Режим дисплея изменился. Обновите список.");
            continue;
        };
        let extended = output.settings.is_some();
        let current = output.settings.unwrap_or_default();
        let percent = current.scale_percent.unwrap_or(100);
        note(
            body,
            &format!(
                "{}  ·  {}  ·  {} %",
                output.name,
                output.current.label(),
                percent
            ),
        );
        let modes = gtk::ComboBoxText::new();
        for m in &output.modes {
            modes.append_text(&m.label());
        }
        modes.set_active(Some(active as u32));
        modes.set_sensitive(output.modes.len() > 1);
        row(body, "Разрешение и частота", &modes);
        if output.modes.len() == 1 {
            note(body, "Дисплей сообщает только один аппаратный режим.");
        }
        if !extended {
            note(
                body,
                "Для изменения масштаба и поворота запустите обновлённую сессию UwU.",
            );
        }
        let mut scales = vec![75, 90, 100, 110, 125, 150, 175, 200, percent];
        scales.sort_unstable();
        scales.dedup();
        let scale = gtk::ComboBoxText::new();
        for value in &scales {
            scale.append_text(&format!("{value} %"));
        }
        scale.set_active(scales.iter().position(|v| *v == percent).map(|i| i as u32));
        let rotations = [
            Rotation::Normal,
            Rotation::Left,
            Rotation::Right,
            Rotation::Inverted,
        ];
        let rotation = combo(
            &["Обычная", "Влево на 90°", "Вправо на 90°", "На 180°"],
            rotations
                .iter()
                .position(|v| *v == current.rotation)
                .unwrap(),
        );
        if extended {
            row(body, "Масштаб", &scale);
            row(body, "Ориентация", &rotation);
        }
        let apply = gtk::Button::with_label("Применить");
        apply.set_sensitive(false);
        for c in [&modes, &scale, &rotation] {
            let (m, s, r, a) = (
                modes.downgrade(),
                scale.downgrade(),
                rotation.downgrade(),
                apply.downgrade(),
            );
            let initial = (modes.active(), scale.active(), rotation.active());
            c.connect_changed(move |_| {
                if let (Some(m), Some(s), Some(r), Some(a)) =
                    (m.upgrade(), s.upgrade(), r.upgrade(), a.upgrade())
                {
                    a.set_sensitive((m.active(), s.active(), r.active()) != initial);
                }
            });
        }
        let weak = Rc::downgrade(app);
        let dir = dir.clone();
        apply.connect_clicked(move |_| {
            let Some(app) = weak.upgrade() else { return };
            let mode = output.modes[modes.active().unwrap_or_default() as usize];
            let mut config = if extended {
                current
            } else {
                Preferences::load()
                    .ok()
                    .and_then(|p| p.outputs.get(&output.name).copied())
                    .unwrap_or_default()
            };
            mode.apply(&mut config);
            if extended {
                config.scale_percent = Some(scales[scale.active().unwrap_or_default() as usize]);
                config.rotation = rotations[rotation.active().unwrap_or_default() as usize];
            }
            app.preview_output(dir.clone(), output.name.clone(), mode, config, extended);
        });
        row(body, "С автооткатом без подтверждения", &apply);
    }
}

pub fn night(app: &Rc<App>, body: &gtk::Box) {
    let prefs = Preferences::load().unwrap_or_default();
    let value = prefs.night_light.unwrap_or_default();
    let mode = combo(
        &["Выключен", "Постоянно", "По расписанию"],
        if prefs.night_light.is_none() {
            0
        } else if value.scheduled {
            2
        } else {
            1
        },
    );
    row(body, "Тёплый оттенок экрана", &mode);
    let strength = gtk::Scale::with_range(gtk::Orientation::Horizontal, 1., 40., 1.);
    strength.set_width_request(196);
    strength.set_value(value.strength.into());
    row(body, "Интенсивность, %", &strength);
    let hour = |v: u8| {
        let h = gtk::SpinButton::with_range(0., 23., 1.);
        h.set_value(v.into());
        h
    };
    let start = hour(value.start);
    let end = hour(value.end);
    row(body, "Начало, час", &start);
    row(body, "Окончание, час", &end);
    for h in [&start, &end] {
        h.set_sensitive(mode.active() == Some(2));
        let h = h.clone();
        mode.connect_changed(move |c| h.set_sensitive(c.active() == Some(2)));
    }
    let status = note(
        body,
        "Расписание использует местное время. Снимки экрана сохраняют исходные цвета.",
    );
    let apply = gtk::Button::with_label("Применить");
    let weak = Rc::downgrade(app);
    apply.connect_clicked(move |_| {
        let Some(app) = weak.upgrade() else { return };
        let value = uwu_preferences::display::NightLight {
            strength: strength.value() as u8,
            scheduled: mode.active() == Some(2),
            start: start.value_as_int() as u8,
            end: end.value_as_int() as u8,
        };
        if value.scheduled && value.start == value.end {
            status.set_text("Укажите разные часы начала и окончания");
            return;
        }
        let setting = (mode.active() != Some(0)).then_some(value);
        let status = status.clone();
        app.write(
            Some(4751),
            move |p| {
                p.night_light = setting;
                Ok(())
            },
            move |_| status.set_text("Настройки сохранены"),
        );
    });
    body.pack_start(&apply, false, false, 0);
}

#[test]
fn preview_requires_presented_and_cancels_on_drop() {
    let dir = tempfile::tempdir().unwrap();
    let socket = UnixDatagram::bind(dir.path().join("control")).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let server = std::thread::spawn(move || {
        let mut bytes = [0; 512];
        let (n, peer) = socket.recv_from(&mut bytes).unwrap();
        assert!(matches!(
            serde_json::from_slice(&bytes[..n]),
            Ok(Request::Configure(
                _,
                Mode { millihz: 59996, .. },
                125,
                Rotation::Left
            ))
        ));
        socket
            .send_to(b"presented", peer.as_pathname().unwrap())
            .unwrap();
        let n = socket.recv(&mut bytes).unwrap();
        assert!(matches!(
            serde_json::from_slice(&bytes[..n]),
            Ok(Request::Cancel)
        ));
    });
    let mode = Mode {
        width: 1440,
        height: 900,
        millihz: 59996,
    };
    drop(
        preview(
            dir.path().into(),
            Request::Configure("test".into(), mode, 125, Rotation::Left),
        )
        .unwrap(),
    );
    server.join().unwrap();
}
