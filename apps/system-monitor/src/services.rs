use crate::{label, manage::confirm, scroll};
use gtk::{
    Orientation::{Horizontal, Vertical},
    glib,
    prelude::*,
};
use std::{collections::BTreeMap, process::Command, rc::Rc};
#[derive(Default, Debug)]
struct Unit {
    active: String,
    auto: String,
    load: String,
    aliases: String,
}
type Units = BTreeMap<String, Unit>;
fn run(system: bool, verb: &str, names: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("/usr/bin/timeout");
    cmd.env("LC_ALL", "C").env("SYSTEMD_COLORS", "0").args([
        "--kill-after=3",
        "45",
        "/usr/bin/systemctl",
        if system { "--system" } else { "--user" },
        "--no-pager",
        "--no-legend",
        "--plain",
        "--full",
        verb,
    ]);
    if !names.is_empty() {
        if verb == "show" {
            cmd.arg("--property=Id,Names,LoadState,ActiveState,UnitFileState,CanStart,CanStop,CanRestart,RefuseManualStart,RefuseManualStop");
        }
        cmd.arg("--");
        for name in names {
            if !name.ends_with(".service") || name.contains(['*', '?', '[', '/']) {
                return Err("Некорректное имя службы".into());
            }
            cmd.arg(name);
        }
    } else {
        cmd.args(["--type=service", "--no-ask-password"]);
        if verb == "list-units" {
            cmd.arg("--all");
        }
    }
    let out = cmd.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else if matches!(out.status.code(), Some(124 | 137)) {
        Err("Время ожидания истекло. Результат пока неизвестен.".into())
    } else if out.stderr.is_empty() {
        Err(format!(
            "systemctl завершился с кодом {}. Обновите список.",
            out.status
        ))
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}
fn parse(units: &str, files: &str) -> Units {
    let mut data = Units::new();
    for line in files.lines() {
        let mut f = line.split_whitespace();
        if let (Some(name), Some(state)) = (f.next(), f.next())
            && name.ends_with(".service")
            && !name.ends_with("@.service")
            && state != "alias"
        {
            data.insert(
                name.into(),
                Unit {
                    auto: state.into(),
                    ..Default::default()
                },
            );
        }
    }
    for line in units.lines() {
        let mut f = line.split_whitespace();
        if let (Some(name), Some(load), Some(active)) = (f.next(), f.next(), f.next())
            && name.ends_with(".service")
        {
            let u = data.entry(name.into()).or_default();
            u.load = load.into();
            u.active = active.into();
        }
    }
    data
}
fn translate(state: &str) -> &str {
    match state {
        "active" => "Активна",
        "inactive" => "Остановлена",
        "failed" => "Ошибка",
        "activating" => "Запускается",
        "deactivating" => "Останавливается",
        "enabled" => "Включён",
        "disabled" => "Выключен",
        "static" => "По зависимости",
        "masked" => "Заблокирована",
        "reloading" => "Перезагрузка",
        "refreshing" => "Обновление",
        "maintenance" => "Обслуживание",
        "activating-auto-restart" => "Перезапуск",
        "enabled-runtime" => "До перезагрузки",
        "masked-runtime" => "Временно заблокирована",
        "linked" | "linked-runtime" => "Подключена",
        "generated" => "Создана автоматически",
        "transient" => "Временная",
        "indirect" => "Косвенный",
        "bad" => "Ошибка файла",
        "not-found" => "Не найдена",
        "error" => "Ошибка загрузки",
        "bad-setting" => "Ошибка настройки",
        "merged" => "Объединена",
        "" => "Неизвестно",
        s => s,
    }
}

fn property<'a>(s: &'a str, key: &str) -> &'a str {
    s.lines()
        .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
        .unwrap_or("")
}
fn list(system: bool) -> Result<Units, String> {
    let files = run(system, "list-unit-files", &[])?;
    let units = run(system, "list-units", &[])?;
    let mut data = parse(&units, &files);
    let aliases = files
        .lines()
        .filter_map(|line| {
            let mut f = line.split_whitespace();
            let id = f.next()?;
            (f.next()? == "alias" && id.ends_with(".service") && !id.ends_with("@.service"))
                .then_some(id)
        })
        .collect::<Vec<_>>();
    for chunk in aliases.chunks(64) {
        // A dangling alias must not hide all healthy services.
        let Ok(properties) = run(system, "show", chunk) else {
            continue;
        };
        for group in properties.split("\n\n") {
            let id = property(group, "Id");
            if id.is_empty() {
                continue;
            }
            let names = property(group, "Names");
            for name in names.split_whitespace().filter(|n| *n != id) {
                data.remove(name);
            }
            let row = data.entry(id.into()).or_default();
            row.aliases = names.into();
            row.load = property(group, "LoadState").into();
            row.active = property(group, "ActiveState").into();
        }
    }
    Ok(data)
}
fn allowed(info: &str, verb: &str) -> bool {
    let get = |key| property(info, key);
    let active = get("ActiveState");
    let auto = get("UnitFileState");
    let start = get("LoadState") == "loaded"
        && get("CanStart") == "yes"
        && get("RefuseManualStart") != "yes";
    let stop = get("CanStop") == "yes" && get("RefuseManualStop") != "yes";
    match verb {
        "start" => start && matches!(active, "inactive" | "failed"),
        "stop" => stop && matches!(active, "active" | "activating" | "reloading"),
        "restart" => start && stop && get("CanRestart") == "yes" && active == "active",
        "enable" => auto == "disabled" && get("LoadState") == "loaded",
        "disable" => auto == "enabled",
        _ => false,
    }
}
struct Panel {
    page: gtk::Box,
    system: crate::design::Choice,
    store: gtk::ListStore,
    view: gtk::TreeView,
    status: gtk::Label,
    actions: gtk::Box,
    search: gtk::SearchEntry,
    data: std::cell::RefCell<Units>,
    generation: std::cell::Cell<u64>,
    buttons: Vec<(&'static str, gtk::Button)>,
    hint: gtk::Label,
}
impl Panel {
    fn selected(&self) -> Option<String> {
        let (m, it) = self.view.selection().selected()?;
        m.value(&it, 0).get().ok()
    }
    fn render(&self) {
        let selected = self.selected();
        let query = self.search.text().trim().to_lowercase();
        self.store.clear();
        for (name, row) in self.data.borrow().iter() {
            if !name.to_lowercase().contains(&query) && !row.aliases.to_lowercase().contains(&query)
            {
                continue;
            }
            let state = if matches!(row.load.as_str(), "loaded" | "") {
                &row.active
            } else {
                &row.load
            };
            let it = self.store.insert_with_values(
                None,
                &[
                    (0, name),
                    (1, &translate(state)),
                    (2, &translate(&row.auto)),
                ],
            );
            if selected.as_ref() == Some(name) {
                self.view.selection().select_iter(&it)
            }
        }
        if self.store.iter_n_children(None) == 0 {
            self.hint.set_text("Службы не найдены")
        }
    }
    fn capabilities(self: &Rc<Self>) {
        self.actions.set_sensitive(false);
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        self.hint.set_text("Выберите службу");
        let Some(name) = self.selected() else { return };
        let system = self.system.active() == Some(1);
        let p = self.clone();
        glib::MainContext::default().spawn_local(async move {
            glib::timeout_future(std::time::Duration::from_millis(150)).await;
            if generation != p.generation.get() {
                return;
            }
            let (tx, rx) = async_channel::bounded(1);
            std::thread::spawn(move || {
                let _ = tx.send_blocking(run(system, "show", &[&name]));
            });
            let result = rx.recv().await;
            if generation != p.generation.get() {
                return;
            }
            match result {
                Ok(Ok(info)) => {
                    if let Some((_, it)) = p.view.selection().selected() {
                        let active = translate(property(&info, "ActiveState"));
                        p.store.set(&it, &[(1, &active)]);
                    }
                    let mut available = false;
                    for (verb, b) in &p.buttons {
                        let ok = allowed(&info, verb);
                        b.set_sensitive(ok);
                        available |= ok;
                    }
                    let state = translate(property(&info, "ActiveState"));
                    p.hint.set_text(&format!(
                        "{} · {state}{}",
                        property(&info, "Names"),
                        if available {
                            ""
                        } else {
                            " · Нет доступных команд"
                        }
                    ));
                    p.actions.set_sensitive(available);
                }
                Ok(Err(e)) => p.hint.set_text(&e),
                _ => p.hint.set_text("Не удалось получить свойства"),
            }
        });
    }
    fn refresh(self: &Rc<Self>, op: Option<(&'static str, String)>) {
        if !self.page.is_sensitive() {
            return;
        }
        let system = self.system.active() == Some(1);
        self.page.set_sensitive(false);
        self.status.set_text("Обновление…");
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let mut message = String::new();
            if let Some((verb, name)) = op {
                // systemctl waits for the systemd job unless --no-block is used.
                message = run(system, "show", &[&name])
                    .and_then(|info| {
                        if property(&info, "Id") != name || !allowed(&info, verb) {
                            return Err("Состояние службы изменилось. Повторите выбор.".into());
                        }
                        run(system, verb, &[&name])
                    })
                    .map_or_else(|e| e, |_| format!("{name} · команда выполнена"));
            }
            let _ = tx.send_blocking((message, list(system)));
        });
        let p = self.clone();
        glib::MainContext::default().spawn_local(async move {
            match rx.recv().await {
                Ok((msg, Ok(data))) => {
                    p.data.replace(data);
                    p.render();
                    p.status.set_text(&msg);
                }
                Ok((msg, Err(e))) => {
                    p.status.set_text(&format!(
                        "{msg} Обновление не удалось · {e}. Данные могут устареть."
                    ));
                }
                Err(e) => p.status.set_text(&e.to_string()),
            }
            p.page.set_sensitive(true);
        });
    }
}
pub fn attach(stack: &gtk::Stack) -> gtk::SearchEntry {
    let page = gtk::Box::new(Vertical, 8);
    let top = gtk::Box::new(Horizontal, 8);
    let system = crate::design::Choice::new(["Мои службы", "Системные службы"]);
    top.add(&system.button);
    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some("Служба или псевдоним"));
    search.set_width_chars(10);
    top.pack_start(&search, true, true, 0);
    let refresh = gtk::Button::with_label("Обновить");
    top.pack_end(&refresh, false, false, 0);
    page.add(&top);
    let store = gtk::ListStore::new(&[String::static_type(); 3]);
    let view = gtk::TreeView::with_model(&store);
    for (i, title) in ["Служба", "Состояние", "Автозапуск"]
        .into_iter()
        .enumerate()
    {
        let col = gtk::TreeViewColumn::new();
        col.set_title(title);
        col.set_expand(i == 0);
        col.set_sort_column_id(i as i32);
        let cell = gtk::CellRendererText::new();
        cell.set_padding(10, 8);
        gtk::prelude::TreeViewColumnExt::pack_start(&col, &cell, true);
        gtk::prelude::TreeViewColumnExt::add_attribute(&col, &cell, "text", i as i32);
        view.append_column(&col);
    }
    view.set_search_column(0);
    page.pack_start(&scroll(&view), true, true, 0);
    let status = label("");
    status.set_line_wrap(true);
    status.set_max_width_chars(75);
    status.set_selectable(true);
    page.add(&status);
    let actions = gtk::Box::new(Horizontal, 6);
    actions.style_context().add_class("foot");
    actions.set_sensitive(false);
    let hint = label("Выберите службу");
    hint.set_ellipsize(gtk::pango::EllipsizeMode::End);
    page.add(&hint);
    page.add(&actions);
    let menu = gtk::MenuButton::new();
    menu.set_label("Действия ▾");
    let pop = gtk::Popover::new(Some(&menu));
    let options = gtk::Box::new(Vertical, 4);
    options.set_border_width(8);
    pop.add(&options);
    menu.set_popover(Some(&pop));
    actions.add(&menu);
    let buttons = [
        ("start", "Запустить"),
        ("stop", "Остановить"),
        ("restart", "Перезапустить"),
        ("enable", "В автозапуск"),
        ("disable", "Из автозапуска"),
    ]
    .into_iter()
    .map(|(verb, title)| {
        let b = gtk::Button::with_label(title);
        options.add(&b);
        (verb, b)
    })
    .collect();
    options.show_all();
    stack.add_titled(&page, "services", "Службы");
    let p = Rc::new(Panel {
        page,
        system,
        store,
        view,
        status,
        actions,
        search: search.clone(),
        data: Default::default(),
        generation: Default::default(),
        buttons,
        hint,
    });
    p.view
        .selection()
        .connect_changed(glib::clone!(@weak p=>move |_|p.capabilities()));
    search.connect_search_changed(glib::clone!(@weak p=>move |_|p.render()));
    for &(verb, ref button) in &p.buttons {
        let title = button.label().unwrap().to_string();
        button.connect_clicked(glib::clone!(@weak p => move |b| {
            let Some((m, it)) = p.view.selection().selected() else {
                return;
            };
            let Ok(name) = m.value(&it, 0).get::<String>() else {
                return;
            };
            let scope = if p.system.active() == Some(1) {
                "Системная служба"
            } else {
                "Служба пользователя"
            };
            let note = match verb {
                "enable" | "disable" => "Текущее состояние службы не изменится.",
                "stop" | "restart" => {
                    "Возможно завершение сеанса, потеря сети и несохранённых данных."
                }
                _ => "",
            };
            let system = p.system.active();
            if confirm(b, &format!("{scope} «{name}»\n{title}?\n{note}"), &title)
                && p.system.active() == system
                && p.selected().as_ref() == Some(&name)
            {
                p.refresh(Some((verb, name)))
            }
        }));
    }
    p.system.connect_changed(glib::clone!(@weak p => move |_| {
        p.data.borrow_mut().clear();
        p.store.clear();
        p.refresh(None)
    }));
    refresh.connect_clicked(glib::clone!(@weak p =>move |_|p.refresh(None)));
    stack.connect_visible_child_name_notify(move |s| {
        if s.visible_child_name().as_deref() == Some("services") {
            p.refresh(None)
        }
    });
    search
}
#[test]
fn joins_running_and_unloaded_services() {
    let data = parse(
        "a.service loaded active running A\nb.service loaded failed failed B",
        "a.service enabled enabled\nc.service disabled disabled",
    );
    assert_eq!(data["a.service"].active, "active");
    assert_eq!(data["a.service"].auto, "enabled");
    assert_eq!(data["b.service"].active, "failed");
    assert_eq!(data["c.service"].active, "");
}
