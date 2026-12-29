use super::{
    details::{note, row},
    *,
};
use uwu_preferences::Preferences;

fn selection(
    body: &gtk::Box,
    title: &str,
    values: &[u16],
    active: u16,
    unit: &str,
) -> gtk::ComboBoxText {
    let c = gtk::ComboBoxText::new();
    for &v in values {
        let text = if v == 0 {
            "Отключено".to_owned()
        } else {
            format!("{v} {unit}")
        };
        c.append(Some(&v.to_string()), &text);
    }
    c.set_active_id(Some(&active.to_string()));
    row(body, title, &c);
    c
}
fn value(c: &gtk::ComboBoxText) -> u16 {
    c.active_id()
        .and_then(|v| v.parse().ok())
        .unwrap_or_default()
}

pub fn show(app: &Rc<App>, body: &gtk::Box, frame: Id) {
    let weak = Rc::downgrade(app);
    if frame != 5494 {
        let refresh = gtk::Button::with_label("Обновить");
        refresh.connect_clicked(glib::clone!(@strong weak=>move |_|if let Some(app)=weak.upgrade(){app.details.switch(&app,frame)}));
        row(
            body,
            if frame == 5591 {
                "Состояние батареи"
            } else {
                "Нагрузка приложений"
            },
            &refresh,
        );
        let info = note(body, "Получаем данные…").downgrade();
        glib::MainContext::default().spawn_local(async move {
            let text = gio::spawn_blocking(move || {
                if frame == 5591 {
                    battery()
                } else {
                    processes()
                }
            })
            .await;
            if let Some(info) = info.upgrade() {
                info.set_text(text.as_deref().unwrap_or("Не удалось получить данные"))
            }
        });
    }
    if frame == 5865 {
        note(
            body,
            "Показана доля процессорного времени за секунду по группам процессов. Точные данные об энергопотреблении каждого приложения недоступны.",
        );
        return;
    }
    let policy = Preferences::load()
        .unwrap_or_default()
        .idle
        .unwrap_or_default();
    let save = gtk::Button::with_label("Применить");
    let status = note(body, "Параметры действуют в основной сессии UwU OS.");
    if frame == 5494 {
        let minutes = [0, 1, 3, 5, 10, 15, 30, 60, 120];
        let controls = [0, 1].map(|i| {
            note(
                body,
                if i == 0 {
                    "От сети"
                } else {
                    "От батареи"
                },
            );
            let lock = selection(
                body,
                "Блокировать экран через",
                &minutes,
                policy.lock_minutes[i],
                "мин",
            );
            let sleep = selection(
                body,
                "Переходить в сон через",
                &minutes,
                policy.suspend_minutes[i],
                "мин",
            );
            (lock, sleep)
        });
        note(
            body,
            "Время считается с последнего ввода. Проверка выполняется раз в минуту. Сон приостанавливает сетевые подключения.",
        );
        save.connect_clicked(move |_| {
            if let Some(app) = weak.upgrade() {
                let lock = controls.each_ref().map(|(c, _)| value(c));
                let sleep = controls.each_ref().map(|(_, c)| value(c));
                let status = status.clone();
                app.write(
                    Some(5494),
                    move |p| {
                        let v = p.idle.get_or_insert_default();
                        v.lock_minutes = lock;
                        v.suspend_minutes = sleep;
                        Ok(())
                    },
                    move |_| status.set_text("Таймеры сохранены"),
                );
            }
        });
    } else {
        let warning = selection(
            body,
            "Предупреждать при разряде до",
            &[0, 10, 15, 20, 25],
            policy.warning_percent.into(),
            "%",
        );
        let critical = gtk::Switch::new();
        critical.set_active(policy.suspend_critical);
        row(body, "Переходить в сон при разряде до 5 %", &critical);
        save.connect_clicked(move |_| {
            if let Some(app) = weak.upgrade() {
                let level = value(&warning) as u8;
                let suspend = critical.is_active();
                let status = status.clone();
                app.write(
                    Some(5591),
                    move |p| {
                        let v = p.idle.get_or_insert_default();
                        v.warning_percent = level;
                        v.suspend_critical = suspend;
                        Ok(())
                    },
                    move |_| status.set_text("Параметры батареи сохранены"),
                );
            }
        });
        let usage = gtk::Button::with_label("Нагрузка приложений");
        let weak = Rc::downgrade(app);
        usage.connect_clicked(move |_| {
            if let Some(app) = weak.upgrade() {
                app.navigate(5865)
            }
        });
        body.pack_start(&usage, false, false, 0);
    }
    body.pack_start(&save, false, false, 0);
}
fn battery() -> String {
    let mut lines = Vec::new();
    for path in std::fs::read_dir("/sys/class/power_supply")
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
    {
        let read = |field: &str| {
            std::fs::read_to_string(path.join(field))
                .unwrap_or_default()
                .trim()
                .to_owned()
        };
        if read("type") != "Battery" || read("present") == "0" {
            continue;
        }
        let state = match read("status").as_str() {
            "Charging" => "Заряжается",
            "Discharging" => "Разряжается",
            "Full" => "Заряжена",
            "Not charging" => "Не заряжается",
            _ => "Состояние неизвестно",
        };
        let number = |field| read(field).parse::<f64>().ok();
        let mut line = format!("{} · {state}", read("model_name"));
        if let Some(cap) = number("capacity") {
            line += &format!(" · {cap} %");
        }
        if let Some(rate) = number("power_now")
            .or_else(|| Some(number("current_now")? * number("voltage_now")? / 1e6))
        {
            line += &format!(" · {:.1} Вт", rate / 1e6);
        }
        if let (Some(full), Some(design)) = (
            number("energy_full").or_else(|| number("charge_full")),
            number("energy_full_design").or_else(|| number("charge_full_design")),
        ) && design > 0.
        {
            line += &format!(" · ёмкость {:.0} % от паспортной", 100. * full / design);
        }
        lines.push(line);
    }
    if lines.is_empty() {
        "Батарея не обнаружена".into()
    } else {
        lines.join("\n")
    }
}
fn processes() -> String {
    use std::{collections::HashMap, fs, time::Instant};
    fn snapshot() -> HashMap<(String, u64), (String, u64)> {
        fs::read_dir("/proc")
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let pid = entry.file_name().into_string().ok()?;
                pid.parse::<u32>().ok()?;
                let stat = fs::read_to_string(entry.path().join("stat")).ok()?;
                let (prefix, fields) = stat.rsplit_once(") ")?;
                let name = prefix.split_once('(')?.1.replace(['\n', '\r'], " ");
                let get = |idx| fields.split_whitespace().nth(idx)?.parse::<u64>().ok();
                Some(((pid, get(19)?), (name, get(11)? + get(12)?)))
            })
            .collect()
    }
    let ticks = std::process::Command::new("getconf")
        .arg("CLK_TCK")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok()?.trim().parse::<f64>().ok());
    let Some(ticks) = ticks.filter(|t| *t > 0.) else {
        return "Частота системного таймера недоступна".into();
    };
    let begin = Instant::now();
    let before = snapshot();
    std::thread::sleep(Duration::from_secs(1));
    let mut totals = HashMap::new();
    for (id, (name, cpu)) in snapshot() {
        if let Some((_, old)) = before.get(&id)
            && cpu > *old
        {
            *totals.entry(name).or_insert(0u64) += cpu - old;
        }
    }
    let elapsed = begin.elapsed().as_secs_f64();
    let mut rows: Vec<_> = totals.into_iter().collect();
    rows.sort_by_key(|(_, t)| std::cmp::Reverse(*t));
    if rows.is_empty() {
        return "Активных процессов за интервал не обнаружено".into();
    }
    rows.iter()
        .take(12)
        .map(|(name, t)| {
            format!(
                "{name}  ·  {:.1} % ядра",
                100. * *t as f64 / ticks / elapsed
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}
