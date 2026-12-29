mod actions;
mod clean;
mod collect;
mod columns;
mod design;
mod dialogs;
mod groups;
mod manage;
mod meters;
mod pages;
mod resources;
mod services;
mod task_view;
mod tasks;
mod window_action;
mod worker;
use collect::Key;
use gtk::{
    Orientation::{Horizontal, Vertical},
    glib,
    glib::translate::IntoGlib,
    prelude::*,
};
use std::{cell::RefCell, collections::VecDeque, rc::Rc, time::Instant};
fn main() {
    window_action::init();
    let app = gtk::Application::new(
        Some("org.uwuos.SystemMonitor"),
        if window_action::visibility().is_some() {
            gtk::gio::ApplicationFlags::NON_UNIQUE
        } else {
            Default::default()
        },
    );
    app.connect_activate(|app| {
        if let Some(w) = app.active_window() {
            w.present()
        } else {
            build(app)
        }
    });
    app.run();
}
fn label(text: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_xalign(0.);
    l
}
fn scroll(w: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    let s = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    s.set_overlay_scrolling(false);
    s.add(w);
    s
}
fn pct(v: Option<f64>) -> String {
    v.map(|n| format!("{n:.1}%")).unwrap_or_else(|| "—".into())
}
fn memory(bytes: u64) -> String {
    if bytes >= 1 << 30 {
        format!("{:.2} ГиБ", bytes as f64 / 1073741824.)
    } else {
        format!("{:.1} МиБ", bytes as f64 / 1048576.)
    }
}
mod chart;
mod telemetry;
use chart::chart;
use telemetry::{Resource, Unit};
type History = Rc<RefCell<VecDeque<(Instant, [Option<f64>; 5], Unit)>>>;
fn selected(view: &gtk::TreeView) -> Option<(Key, String)> {
    let (m, it) = view.selection().selected()?;
    use tasks::Column::*;
    Some(((Pid.get(&m, &it), Start.get(&m, &it)), Name.get(&m, &it)))
}
fn build(app: &gtk::Application) {
    let win = gtk::ApplicationWindow::new(app);
    win.set_title("Системный монитор");
    win.set_default_size(900, 590);
    win.set_icon_name(Some("utilities-system-monitor"));
    let path = uwu_gtk_chrome::theme::active_path();
    let metrics = uwu_gtk_chrome::theme::layout(path.as_deref());
    let watch = uwu_gtk_chrome::theme::install(path);
    win.connect_destroy(move |_| {
        let _ = &watch;
    });
    let header = uwu_gtk_chrome::header(&win);
    win.set_titlebar(Some(&header));
    let css = gtk::CssProvider::new();
    css.load_from_data(include_bytes!("style.css")).unwrap();
    // modules/gtk-theme installs the session palette at USER + 1.
    // Keep its named colours, but let monitor-specific selectors win.
    gtk::StyleContext::add_provider_for_screen(
        &gtk::gdk::Screen::default().unwrap(),
        &css,
        gtk::STYLE_PROVIDER_PRIORITY_USER + 3,
    );
    win.style_context().add_class("monitor-window");
    let root = gtk::Box::new(Vertical, 12);
    root.set_border_width(18);
    root.style_context().add_class("monitor");
    let layout = gtk::Paned::new(Horizontal);
    layout.style_context().add_class("files-sidebar-split");
    win.add(&layout);
    let stack = gtk::Stack::new();
    stack.set_homogeneous(false);
    let switch = design::navigation(&stack, &layout, &metrics);
    layout.pack1(&switch, false, false);
    layout.pack2(&root, true, false);
    layout.set_position(194);
    let title = label("Задачи");

    title.style_context().add_class("page-title");
    header.pack_start(&title);
    stack.connect_visible_child_notify(move |s| {
        if let Some(c) = s.visible_child()
            && let Some(text) = s.child_property::<Option<String>>(&c, "title")
        {
            title.set_text(&text)
        }
    });
    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some("Найти приложение"));
    search.style_context().add_class("files-search");
    search.set_width_chars(9);
    search.set_hexpand(true);
    search.set_valign(gtk::Align::Center);

    let (events, rx, images) = worker::start();
    let icons = AppIcons::default();
    let map = icons.clone();
    glib::MainContext::default().spawn_local(async move {
        while let Ok(items) = images.recv().await {
            *map.borrow_mut() = items
                .into_iter()
                .filter_map(|(name, s)| Some((name, gtk::gio::Icon::for_string(&s).ok()?)))
                .collect();
        }
    });
    let monitor = gtk::gio::AppInfoMonitor::get();
    let sender = events.clone();
    let handler = monitor.connect_changed(move |_| {
        let _ = sender.send(worker::Event::Catalog);
    });
    let tasks = task_view::attach(&win, &stack, &search, icons.clone(), events.clone());
    let update = resources::attach(&root, &stack);
    let mut report = pages::history_page(&stack, icons);
    let mut users = pages::attach(&stack);
    let startup = manage::attach(&stack);
    let services = services::attach(&stack);
    clean::attach(&stack, tasks.memory);
    let status = label("");
    status.set_no_show_all(true);
    status.set_line_wrap(true);
    status.set_max_width_chars(72);
    root.pack_start(&status, false, false, 0);
    root.pack_start(&stack, true, true, 0);
    win.connect_key_press_event(glib::clone!(@weak stack, @weak search => @default-return glib::Propagation::Proceed, move |_, e| {
        if e.state().contains(gtk::gdk::ModifierType::CONTROL_MASK) {
            match e.keyval().to_unicode() {
                Some('f' | 'F' | 'а' | 'А') => {
                    let field = match stack.visible_child_name().as_deref() {
                        Some("startup") => &startup,
                        Some("services") => &services,
                        Some("tasks") => &search,
                        _ => return glib::Propagation::Proceed,
                    };
                    field.grab_focus();
                    field.select_region(0, -1);
                    return glib::Propagation::Stop;
                }
                Some(k @ '1'..='7') => {
                    stack.set_visible_child_name(
                        [
                            "tasks",
                            "resources",
                            "history",
                            "users",
                            "startup",
                            "services",
                            "clean",
                        ][k as usize - '1' as usize],
                    );
                    return glib::Propagation::Stop;
                }
                _ => {}
            }
        }
        glib::Propagation::Proceed
    }));
    let stale = Rc::new(std::cell::Cell::new(Instant::now()));
    let timer = Rc::new(RefCell::new(None::<glib::SourceId>));
    let watch = glib::clone!(@weak status, @strong stale, @strong timer => move |pause: bool| {
        if let Some(id) = timer.borrow_mut().take() {
            id.remove()
        }
        if pause {
            return;
        }
        let tick = glib::clone!(@weak status, @strong stale => @default-return glib::ControlFlow::Break, move || {
            let seconds = stale.get().elapsed().as_secs();
            if seconds >= 3 {
                status.set_text(&format!(
                    "Данные не обновлялись {seconds} с · ожидаем новый снимок"
                ));
                status.show()
            }
            glib::ControlFlow::Continue
        });
        timer.replace(Some(glib::timeout_add_seconds_local(1, tick)));
    });
    watch(false);
    if let Some(rx) = window_action::visibility() {
        let sender = events.clone();
        let watch = watch.clone();
        glib::MainContext::default().spawn_local(async move {
            while let Ok(paused) = rx.recv().await {
                watch(paused);
                if sender.send(worker::Event::Pause(paused)).is_err() {
                    break;
                }
            }
        });
    }
    let sender = events.clone();
    win.connect_window_state_event(move |_, e| {
        if e.changed_mask().contains(gtk::gdk::WindowState::ICONIFIED) {
            watch(
                e.new_window_state()
                    .contains(gtk::gdk::WindowState::ICONIFIED),
            );
        }
        if e.changed_mask().contains(gtk::gdk::WindowState::ICONIFIED) {
            let _ = sender.send(worker::Event::Pause(
                e.new_window_state()
                    .contains(gtk::gdk::WindowState::ICONIFIED),
            ));
        }
        glib::Propagation::Proceed
    });
    let handler = RefCell::new(Some(handler));
    win.connect_destroy(move |_| {
        if let Some(source) = timer.borrow_mut().take() {
            source.remove()
        }
        if let Some(id) = handler.take() {
            monitor.disconnect(id)
        }
        let _ = events.send(worker::Event::Stop);
    });
    header.show_all();
    win.show_all();
    search.grab_focus();
    glib::MainContext::default().spawn_local(async move {
        let mut last: Option<Instant> = None;
        while let Ok(result) = rx.recv().await {
            let mut frame = match result {
                Err(e) => {
                    stale.set(Instant::now());
                    status.show();
                    status.set_text(&format!(
                        "{} · {e}",
                        last.map_or("Нет данных".into(), |t| format!(
                            "Данные не обновлялись {} с",
                            t.elapsed().as_secs()
                        ))
                    ));
                    continue;
                }
                Ok(f) => f,
            };
            stale.set(frame.time);
            last = Some(frame.time);
            status.hide();
            update(&frame);
            if let Some(rows) = frame.report.take() {
                report.update(rows)
            }
            if let Some(rows) = frame.users.take() {
                users.update(rows)
            }
            if frame.tasks_visible && stack.visible_child_name().as_deref() == Some("tasks") {
                (tasks.update)(frame.snapshot.tasks, frame.groups)
            }
        }
    });
}
type AppIcons = Rc<RefCell<std::collections::HashMap<String, gtk::gio::Icon>>>;
fn add_app_icon(col: &gtk::TreeViewColumn, icons: AppIcons, field: i32) {
    let icon = gtk::CellRendererPixbuf::new();
    icon.set_property("stock-size", gtk::IconSize::LargeToolbar.into_glib() as u32);
    icon.set_padding(6, 0);
    gtk::prelude::TreeViewColumnExt::pack_start(col, &icon, false);
    gtk::prelude::TreeViewColumnExt::set_cell_data_func(
        col,
        &icon,
        Some(Box::new(move |_, c, m, it| {
            if let Ok(name) = m.value(it, field).get::<String>() {
                if let Some(icon) = icons.borrow().get(&name) {
                    c.set_property("gicon", icon);
                } else {
                    c.set_property("icon-name", design::icon(&name));
                }
            }
        })),
    );
}
