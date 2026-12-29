use super::*;
use tasks::Column::*;
pub struct View {
    pub update: Box<dyn Fn(Vec<collect::Task>, Vec<groups::Application>)>,
    pub memory: Box<dyn Fn()>,
}
pub fn attach(
    win: &gtk::ApplicationWindow,
    stack: &gtk::Stack,
    search: &gtk::SearchEntry,
    icons: AppIcons,
    events: std::sync::mpsc::Sender<worker::Event>,
) -> View {
    let page = gtk::Box::new(Vertical, 10);
    let filters = gtk::Box::new(Horizontal, 0);
    filters.style_context().add_class("files-modes");
    filters.set_halign(gtk::Align::Start);
    let apps = gtk::RadioButton::with_label("Приложения");
    let details = gtk::RadioButton::with_label_from_widget(&apps, "Процессы");
    for choice in [&apps, &details] {
        choice.set_mode(false);
        choice.style_context().add_class("filter");
        filters.add(choice);
    }
    let mine = gtk::CheckButton::with_label("Только мои");
    mine.set_no_show_all(true);
    let controls = gtk::Box::new(Horizontal, 8);
    controls.pack_start(&filters, false, false, 0);
    controls.pack_start(search, true, true, 0);
    controls.pack_start(&mine, false, false, 0);
    page.pack_start(&controls, false, false, 0);

    let store = tasks::store();
    let view = gtk::TreeView::with_model(&store);
    view.set_fixed_height_mode(true);
    let columns = columns(&view, &controls, &details, stack, events, icons);
    store.set_sort_column_id(
        gtk::SortColumn::Index(Rss as u32),
        gtk::SortType::Descending,
    );
    view.set_enable_search(false);
    let expanded = Rc::new(RefCell::new(std::collections::HashSet::<Key>::new()));
    for opening in [true, false] {
        let change = glib::clone!(@strong expanded => move |v: &gtk::TreeView, it: &gtk::TreeIter, _: &gtk::TreePath| {
            if let Some(m) = v.model() {
                let key = (Pid.get(&m, it), Start.get(&m, it));
                if opening {
                    expanded.borrow_mut().insert(key);
                } else {
                    expanded.borrow_mut().remove(&key);
                }
            }
        });
        if opening {
            view.connect_row_expanded(change);
        } else {
            view.connect_row_collapsed(change);
        }
    }
    let listing = gtk::Stack::new();
    listing.add_named(&scroll(&view), "rows");
    let empty = label("Собираем данные…");
    empty.set_halign(gtk::Align::Center);
    empty.style_context().add_class("hint");
    let blank = gtk::Box::new(Vertical, 10);
    blank.set_valign(gtk::Align::Center);

    blank.add(&empty);
    let reset = gtk::Button::with_label("Сбросить фильтры");
    reset.set_halign(gtk::Align::Center);
    reset.connect_clicked(
        glib::clone!(@weak search,@weak mine=>move |_|{search.set_text("");mine.set_active(false)}),
    );
    reset.set_no_show_all(true);
    blank.add(&reset);
    listing.add_named(&blank, "empty");
    blank.show_all();
    listing.set_visible_child_name("empty");
    let legend = label(
        "ЦП от всей системы · Сумма RSS повторно учитывает общие страницы.\n… замер   ≈ часть данных   ⋆ общий ресурс   — нет данных   ! ошибка",
    );
    legend.style_context().add_class("hint");
    legend.set_line_wrap(true);
    legend.set_max_width_chars(72);
    page.pack_start(&listing, true, true, 0);
    page.pack_start(&legend, false, false, 0);
    let count = label("");
    let state = Rc::new(RefCell::new(tasks::Tasks::default()));
    let previous_query = RefCell::new(None);
    let refresh = Rc::new(
        glib::clone!(@weak view, @weak details, @weak mine, @weak search, @weak listing, @weak empty, @weak reset, @weak count, @strong store, @strong state => move || {
            let detailed = details.is_active();
            let q = search.text().trim().to_lowercase();
            if !state.borrow().ready {
                return;
            }
            let restore = previous_query.borrow().as_ref() != Some(&(detailed, q.clone()));
            let saved = if restore {
                Some(expanded.borrow().clone())
            } else {
                None
            };
            let n = state
                .borrow_mut()
                .render(&store, detailed, mine.is_active(), &q);
            if let Some(mut keys) = saved {
                keys.retain(|key| state.borrow().task(*key).is_some());
                *expanded.borrow_mut() = keys.clone();
                if !detailed && !keys.is_empty() {
                    store.foreach(|m, path, it| {
                        if path.depth() == 1
                            && keys.contains(&(Pid.get(m, it), Start.get(m, it)))
                        {
                            view.expand_row(path, false);
                        }
                        false
                    });
                }
                previous_query.replace(Some((detailed, q.clone())));
            }
            listing.set_visible_child_name(if n == 0 { "empty" } else { "rows" });
            reset.set_visible(n==0&&(!q.is_empty()||detailed&&mine.is_active()));
            if n == 0 {
                empty.set_text(if !q.is_empty() {
                    "ฅ^•ﻌ•^ฅ   Совпадений нет. Измените запрос."
                } else if detailed { "Нет доступных процессов" } else {
                    "Приложений не найдено. Откройте «Процессы»."
                });
            }
            count.set_text(&format!(
                "{}   {n}",
                if detailed {
                    "Процессов"
                } else {
                    "Приложений"
                }
            ));
        }),
    );
    let configure = glib::clone!(@weak mine, @weak search => move |d: &gtk::RadioButton| {
        let detailed = d.is_active();
        mine.set_visible(detailed);
        search.set_placeholder_text(Some(if detailed {
            "Имя или PID"
        } else {
            "Найти приложение"
        }));
        columns(detailed);
    });
    configure(&details);
    let saved = RefCell::new(String::new());
    details.connect_toggled(glib::clone!(@weak search, @strong refresh => move |d| {
        let q = saved.replace(search.text().to_string());
        search.set_text(&q);
        configure(d);
        refresh();
    }));
    mine.connect_toggled(glib::clone!(@strong refresh => move |_| refresh()));
    search.connect_changed(glib::clone!(@strong refresh => move |_| refresh()));
    search.connect_stop_search(|q| q.set_text(""));
    let footer = gtk::Box::new(Horizontal, 8);
    footer.style_context().add_class("foot");
    let menu = gtk::MenuButton::new();
    menu.set_no_show_all(true);
    details.connect_toggled(glib::clone!(@weak menu => move |d|menu.set_visible(d.is_active())));
    menu.set_label("Ещё  ▾");
    let pop = gtk::Popover::new(Some(&menu));
    let options = gtk::Box::new(Vertical, 4);
    pop.add(&options);
    menu.set_popover(Some(&pop));
    let reason = label("");
    reason.set_ellipsize(gtk::pango::EllipsizeMode::End);
    reason.style_context().add_class("hint");
    page.add(&reason);
    let pages = gtk::Stack::new();
    pages.set_homogeneous(false);
    pages.add_named(&page, "list");
    let info = gtk::Box::new(Vertical, 12);
    let back = gtk::Button::with_label("←  Назад");
    back.set_halign(gtk::Align::Start);
    info.add(&back);
    let content = gtk::Box::new(Vertical, 12);
    info.pack_start(&scroll(&content), true, true, 0);
    pages.add_named(&info, "info");
    back.connect_clicked(glib::clone!(@weak pages, @weak view => move |_| {
        pages.set_visible_child_name("list");
        view.grab_focus();
    }));
    pages.connect_key_press_event(
        glib::clone!(@weak back => @default-return glib::Propagation::Proceed, move |s, e| {
            if s.visible_child_name().as_deref() == Some("info")
                && (e.keyval() == gtk::gdk::keys::constants::Escape
                    || e.state().contains(gtk::gdk::ModifierType::CONTROL_MASK)
                        && matches!(e.keyval().to_unicode(), Some('f' | 'а')))
            {
                back.emit_clicked();
                if e.keyval() == gtk::gdk::keys::constants::Escape {
                    return glib::Propagation::Stop;
                }
            }
            glib::Propagation::Proceed
        }),
    );
    let more = gtk::Button::with_label("Подробнее");
    more.style_context().add_class("primary");
    more.connect_clicked(
        glib::clone!(@weak view,@weak pages,@weak content,@weak back,@strong state=>move |_|show_details(&view,&pages,&content,&back,&state)),
    );
    view.connect_row_activated(
        glib::clone!(@weak pages,@weak content,@weak back,@strong state=>move |v,_,_|show_details(v,&pages,&content,&back,&state)),
    );
    count.set_ellipsize(gtk::pango::EllipsizeMode::End);
    count.style_context().add_class("hint");
    footer.pack_start(&count, true, true, 0);
    footer.add(&more);
    window_action::attach(&view, &footer);
    let mut commands = Vec::new();
    for (title, sig) in [
        ("Приостановить", libc::SIGSTOP),
        ("Продолжить", libc::SIGCONT),
        ("Завершить принудительно", libc::SIGKILL),
        ("Завершить задачу", libc::SIGTERM),
    ] {
        let b = gtk::Button::with_label(title);
        if sig == libc::SIGTERM {
            b.set_label("Завершить…");
            b.style_context().add_class("terminate");
        }
        commands.push((sig, b.clone()));
        let (w, v) = (win.downgrade(), view.clone());
        b.connect_clicked(move |button| {
            let b_label = button.label().unwrap_or_default();
            let (Some(w), Some((key, name))) = (w.upgrade(), selected(&v)) else {
                return;
            };
            let question = format!("{title} · {name} (PID {})?", key.0);
            let warning = if matches!(sig, libc::SIGKILL | libc::SIGTERM) {
                "Сигнал получит только указанный процесс. Это не закрытие окна. Несохранённые данные могут быть потеряны."
            } else {
                ""
            };
            let ok = manage::message(&w, &question, warning, Some(&b_label));
            if ok {
                let (tx, rx) = async_channel::bounded(1);
                std::thread::spawn(move || {
                    let _ = tx.send_blocking(actions::observe(key, sig));
                });
                glib::MainContext::default().spawn_local(async move {
                    if let Ok(result) = rx.recv().await && w.is_visible() {
                        let (title, body) = match result {
                            Ok(text) => ("Результат", text),
                            Err(e) => ("Не удалось выполнить действие", e),
                        };
                        manage::message(&w, title, &body, None);
                    }
                });
            }
        });
        if sig == libc::SIGTERM {
            options.show_all();
            footer.add(&menu);
            footer.add(&b)
        } else {
            let weak = pop.downgrade();
            b.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.popdown()
                }
            });
            options.add(&b);
        }
    }
    page.pack_start(&footer, false, false, 0);

    stack.add_titled(&pages, "tasks", "Задачи");
    let sync = Rc::new(glib::clone!(@weak view, @strong state => move || {
        let Ok(current) = state.try_borrow() else {
            return;
        };
        let process = selected(&view).and_then(|(key, _)| current.task(key));
        more.set_sensitive(process.is_some());
        let protection = process.and_then(actions::protected);
        reason.set_text(&match (protection, process) {
            (Some(s), _) => format!("Управление недоступно · {s}"),
            (_, Some(t)) => format!("Команды для PID {} · {}", t.key.0, t.name),
            _ => "Выберите строку для управления".into(),
        });
        for (sig, b) in &commands {
            let stopped = process.is_some_and(|p| matches!(p.state, 'T' | 't'));
            b.set_sensitive(process.is_some() && protection.is_none());
            if matches!(*sig, libc::SIGSTOP | libc::SIGCONT) {
                b.set_visible(stopped == (*sig == libc::SIGCONT))
            }
        }
    }));
    view.selection()
        .connect_changed(glib::clone!(@strong sync => move |_| {
            let sync = sync.clone();
            glib::idle_add_local_once(move || sync());
        }));
    sync();
    let held = Rc::new(std::cell::Cell::new(false));
    view.connect_button_press_event(
        glib::clone!(@strong held=>move|_,_|{held.set(true);glib::Propagation::Proceed}),
    );
    view.connect_button_release_event(
        glib::clone!(@strong held=>move|_,_|{held.set(false);glib::Propagation::Proceed}),
    );
    view.connect_unmap(glib::clone!(@strong held=>move |_|held.set(false)));
    view.connect_grab_broken_event(glib::clone!(@strong held => move |_, _| {
        held.set(false);
        glib::Propagation::Proceed
    }));
    let weak = stack.downgrade();
    let search = search.clone();
    View {
        update: Box::new(move |snapshot, apps| {
            if held.get() {
                return;
            }
            {
                let mut state = state.borrow_mut();
                state.snapshot = snapshot;
                state.apps = apps;
                state.ready = true;
            }
            refresh();
            sync();
        }),
        memory: Box::new(move || {
            if let Some(stack) = weak.upgrade() {
                stack.set_visible_child_name("tasks");
                pages.set_visible_child_name("list");
                apps.set_active(true);
                search.set_text("");
                store.set_sort_column_id(
                    gtk::SortColumn::Index(Rss as u32),
                    gtk::SortType::Descending,
                );
                view.grab_focus();
            }
        }),
    }
}
fn columns(
    view: &gtk::TreeView,
    controls: &gtk::Box,
    details: &gtk::RadioButton,
    stack: &gtk::Stack,
    events: std::sync::mpsc::Sender<worker::Event>,
    icons: AppIcons,
) -> impl Fn(bool) + use<> {
    let menu = gtk::MenuButton::new();
    menu.set_label("☷ ▾");
    menu.set_tooltip_text(Some("Столбцы"));
    design::accessible(&menu, "Столбцы");
    let pop = gtk::Popover::new(Some(&menu));
    let options = gtk::Box::new(Vertical, 8);
    options.set_border_width(12);
    options.add(&label("Столбцы"));
    pop.add(&options);
    menu.set_popover(Some(&pop));
    controls.pack_end(&menu, false, false, 0);
    let mut optional = Vec::new();
    for (id, title, width) in [
        (Name, "Название", 156),
        (Pid, "PID", 76),
        (Cpu, "ЦП", 84),
        (Rss, "ОЗУ", 116),
        (Status, "Статус", 142),
        (Disk, "Диск", 124),
        (Tcp, "TCP", 124),
        (Gpu, "ГП", 90),
        (Uid, "UID", 82),
    ] {
        let col = gtk::TreeViewColumn::new();
        col.set_title(title);
        col.set_sizing(gtk::TreeViewColumnSizing::Fixed);
        col.set_fixed_width(width);
        col.set_expand(id == Name);
        col.set_resizable(true);
        col.set_sort_column_id(id as i32);
        let cell = gtk::CellRendererText::new();
        cell.set_padding(8, 8);
        cell.set_ellipsize(gtk::pango::EllipsizeMode::End);
        if id == Name {
            add_app_icon(&col, icons.clone(), Icons as i32);
        }
        gtk::prelude::TreeViewColumnExt::pack_start(&col, &cell, true);
        if matches!(id, Cpu | Rss | Disk | Tcp | Gpu) {
            cell.set_xalign(1.);
            col.set_alignment(1.);
            gtk::prelude::TreeViewColumnExt::set_cell_data_func(
                &col,
                &cell,
                Some(Box::new(move |_, c, m, it| {
                    let text = if id == Rss {
                        memory(Rss.get(m, it))
                    } else {
                        let n: f64 = id.get(m, it);
                        let markers: String = Markers.get(m, it);
                        let mark = markers
                            .chars()
                            .nth(match id {
                                Cpu => 0,
                                Disk => 1,
                                Tcp => 2,
                                _ => 3,
                            })
                            .unwrap_or(' ');
                        let unit = if matches!(id, Disk | Tcp) {
                            Unit::Speed
                        } else {
                            Unit::Percent
                        };
                        if n < 0. {
                            mark.to_string()
                        } else {
                            format!("{mark}{}", unit.format(Some(n)))
                        }
                    };
                    c.set_property("text", text);
                })),
            );
        } else {
            gtk::prelude::TreeViewColumnExt::add_attribute(&col, &cell, "text", id as i32)
        }
        view.append_column(&col);
        if !matches!(id, Name | Cpu | Rss) {
            let check = gtk::CheckButton::with_label(title);
            options.add(&check);
            optional.push((id, col, check, std::cell::Cell::new([None::<bool>; 2])));
        }
    }
    let reset = gtk::Button::with_label("Подбирать по ширине");
    options.add(&reset);
    options.show_all();
    let optional = Rc::new(optional);
    let busy = Rc::new(std::cell::Cell::new(false));
    let preferences = events.clone();
    let last = std::cell::Cell::new(None);
    let apply = Rc::new(
        glib::clone!(@weak stack, @weak view, @strong optional, @strong busy => move |d: bool| {
            busy.set(true);
            let mut demand = meters::Demand::default();
            let width = view.allocated_width();
            for (id, col, check, pref) in optional.iter() {
                let allowed = d || !matches!(id, Status | Uid);
                let auto = match id {
                    Pid => d,
                    Status => d && width >= 650,
                    Disk => width >= if d { 790 } else { 570 },
                    Tcp => width >= if d { 915 } else { 700 },
                    Gpu => width >= if d { 1010 } else { 800 },
                    _ => false,
                };
                let show = allowed && pref.get()[d as usize].unwrap_or(auto);
                check.set_visible(allowed);
                check.set_active(show);
                col.set_visible(show);
                match id {
                    Disk => demand.disk = show,
                    Tcp => demand.tcp = show,
                    Gpu => demand.gpu = show,
                    _ => {}
                }
            }
            busy.set(false);
            let page = match stack.visible_child_name().as_deref() {
                Some("tasks") => worker::Page::Tasks(demand),
                Some("history") => worker::Page::History,
                Some("users") => worker::Page::Users,
                _ => worker::Page::Other,
            };
            if last.replace(Some(page)) != Some(page) {
                let _ = events.send(worker::Event::Select(page));
            }
        }),
    );
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let _ = tx.send_blocking(columns::load().map(|f| f.to_data().to_string()));
    });
    options.set_sensitive(false);
    let (errors, messages) = async_channel::bounded::<String>(1);
    glib::MainContext::default().spawn_local(glib::clone!(@weak view=>async move{
        while let Ok(message)=messages.recv().await{ dialogs::message(&view,"Ошибка настроек столбцов",&message,None); }
    }));
    glib::MainContext::default().spawn_local(glib::clone!(@weak optional,@weak details,@weak apply,@weak options,@strong errors=>async move{
        let data=match rx.recv().await{
            Ok(Ok(data))=>data,
            Ok(Err(e))=>{let _=errors.force_send(e.to_string());return;}
            Err(_)=>{let _=errors.force_send("Чтение настроек прервано".into());return;}
        };
        let file=glib::KeyFile::new();
        if let Err(e)=file.load_from_data(&data,glib::KeyFileFlags::NONE){let _=errors.force_send(e.to_string());return;}
        for (id,_,_,pref) in optional.iter(){pref.set(columns::values(&file,*id));}
        apply(details.is_active());
        options.set_sensitive(true);
    }));
    reset.connect_clicked(glib::clone!(@weak details, @weak optional, @weak apply, @strong preferences, @strong errors => move |_| {
        let mode = details.is_active();
        for (_, _, _, pref) in optional.iter() {
            let mut v = pref.get();
            v[mode as usize] = None;
            pref.set(v);
        }
        let _ = preferences.send(worker::Event::Columns(mode, None,errors.clone()));
        apply(mode);
    }));
    for (i, (_, _, check, _)) in optional.iter().enumerate() {
        check.connect_toggled(glib::clone!(@weak details, @weak optional, @weak apply, @strong busy, @strong preferences, @strong errors => move |b| {
            if busy.get() {
                return;
            }

            let d = details.is_active();
            let _ = preferences.send(worker::Event::Columns(
                d,
                Some((optional[i].0, b.is_active())),errors.clone(),
            ));
            let pref = &optional[i].3;
            let mut prefs = pref.get();
            prefs[d as usize] = Some(b.is_active());
            pref.set(prefs);
            apply(d);
        }));
    }
    let previous = std::cell::Cell::new(0);
    view.connect_size_allocate(glib::clone!(@weak details,@strong apply=>move|_,rect|if previous.replace(rect.width())!=rect.width(){apply(details.is_active())}));
    stack.connect_visible_child_name_notify(
        glib::clone!(@weak details,@strong apply=>move |_|apply(details.is_active())),
    );
    move |d| apply(d)
}
fn show_details(
    view: &gtk::TreeView,
    pages: &gtk::Stack,
    content: &gtk::Box,
    back: &gtk::Button,
    state: &RefCell<tasks::Tasks>,
) {
    let Some((m, it)) = view.selection().selected() else {
        return;
    };
    let Some((key, name)) = selected(view) else {
        return;
    };
    let current = state.borrow();
    let Some(p) = current.task(key) else { return };
    let mut keys = vec![key];
    let mut text = format!(
        "PID {} · UID {} · {}\nRSS процесса {}",
        key.0,
        p.uid,
        tasks::status(p.state),
        memory(p.rss)
    );
    if Count.get::<u32>(&m, &it) > 0
        && let Some(group) = current.apps.iter().find(|g| g.key == key)
    {
        keys = group
            .members
            .iter()
            .map(|&i| current.snapshot[i].key)
            .collect();
        text += &format!(
            "\nСумма RSS {} · общие страницы могут повторяться.\nИсточник · {}. Группа определена по {} и дереву родителей. Корневой PID {}. Раскройте строку для просмотра состава.",
            memory(group.rss),
            group.desktop_id.as_deref().unwrap_or("встроенный каталог"),
            if group.by_executable {
                format!("программе {}", p.executable.as_deref().unwrap_or(&p.name))
            } else {
                format!("имени {}", p.name)
            },
            key.0
        );
    }
    drop(current);
    text += "\n\nДиск · чтение и запись. TCP · открытые соединения, включая локальные. Короткие соединения могут пропадать. Общие счётчики делятся поровну. ГП · сумма времени движков DRM, возможны значения выше 100%.";
    for child in content.children() {
        content.remove(&child)
    }
    let title = label(&name);
    title.style_context().add_class("heading");
    title.set_line_wrap(true);
    content.add(&title);
    let body = label(&text);
    body.set_selectable(true);
    body.set_line_wrap(true);
    body.set_max_width_chars(62);
    content.add(&body);
    let pss_label = label("Вычисляем PSS…");
    content.add(&pss_label);
    content.show_all();
    pages.set_visible_child_name("info");
    back.grab_focus();
    let weak = pss_label.downgrade();
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let mut sum = 0;
        let mut count = 0;
        for k in &keys {
            if let Ok(data) = std::fs::read_to_string(format!("/proc/{}/smaps_rollup", k.0))
                && collect::read_task(k.0).is_some_and(|p| p.key == *k)
                && let Some(v) = data.lines().find_map(|s| {
                    s.strip_prefix("Pss:")?
                        .split_whitespace()
                        .next()?
                        .parse::<u64>()
                        .ok()
                })
            {
                sum += v * 1024;
                count += 1;
            }
        }
        let _ = tx.send_blocking(if count == 0 {
            "PSS недоступна".into()
        } else {
            format!("PSS {} · процессов {count}/{}", memory(sum), keys.len())
        });
    });
    glib::MainContext::default().spawn_local(async move {
        if let Ok(pss) = rx.recv().await
            && let Some(label) = weak.upgrade()
        {
            label.set_text(&pss);
        }
    });
}
