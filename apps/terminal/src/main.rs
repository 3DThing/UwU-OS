mod color_picker;
mod config;
mod dialogs;
mod serial;
mod vte;

use std::{
    cell::{Cell, RefCell},
    ffi::OsString,
    path::Path,
    rc::Rc,
};

use gtk::{
    gdk,
    glib::{self, clone},
    prelude::*,
};

use config::{Settings, Theme};
use dialogs::Profile;
use vte::Terminal;

const APP_ID: &str = "org.uwuos.Terminal";

fn main() -> glib::ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if let Some((mode, args)) = args.split_first()
        && mode == "--uart-worker"
    {
        return match serial::run(args) {
            Ok(()) => glib::ExitCode::SUCCESS,
            Err(error) => {
                eprint!("UART: {error}\r\n");
                glib::ExitCode::FAILURE
            }
        };
    }
    glib::set_prgname(Some(APP_ID));
    let app = gtk::Application::new(Some(APP_ID), gio::ApplicationFlags::NON_UNIQUE);
    let (directory, command) = match launch_args(&args) {
        Ok(value) => value,
        Err(error) => {
            eprintln!(
                "{error}\nUsage: uwu-terminal [--working-directory DIR] [-e COMMAND [ARGS...]]"
            );
            return glib::ExitCode::FAILURE;
        }
    };
    if !directory.is_dir() {
        eprintln!("Invalid working directory: {}", directory.display());
        return glib::ExitCode::FAILURE;
    }
    app.connect_activate(move |app| Window::open(app, directory.clone(), command.clone()));
    app.run_with_args(&["uwu-terminal"])
}

// Preserve argv exactly: no shell expansion or concatenation of arguments.
fn launch_args(
    args: &[OsString],
) -> Result<(std::path::PathBuf, Option<Vec<OsString>>), &'static str> {
    let mut directory = None;
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        if arg == "--working-directory" || arg == "--dir" {
            index += 1;
            directory = Some(std::path::PathBuf::from(
                args.get(index).ok_or("Missing directory")?,
            ));
        } else if let Some(path) = arg.to_str().and_then(|arg| {
            arg.strip_prefix("--working-directory=")
                .or_else(|| arg.strip_prefix("--dir="))
        }) {
            directory = Some(path.into());
        } else if arg == "-e" || arg == "--execute" || arg == "--" {
            let command = args
                .get(index + 1..)
                .filter(|args| !args.is_empty())
                .ok_or("Missing command")?;
            return Ok((
                directory.unwrap_or_else(|| {
                    std::env::current_dir().unwrap_or_else(|_| glib::home_dir())
                }),
                Some(command.to_vec()),
            ));
        } else {
            return Err("Unknown terminal option");
        }
        index += 1;
    }
    Ok((
        directory.unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| glib::home_dir())),
        None,
    ))
}

#[cfg(test)]
mod launch_tests {
    use super::*;
    #[test]
    fn command_arguments_are_not_reinterpreted() {
        let args = [
            "--working-directory",
            "/tmp",
            "-e",
            "printf",
            "%s",
            "a b; c",
            "--flag",
        ]
        .map(OsString::from);
        let (dir, command) = launch_args(&args).unwrap();
        assert_eq!(dir, Path::new("/tmp"));
        assert_eq!(command.unwrap(), args[3..]);
        assert!(launch_args(&[OsString::from("-e")]).is_err());
    }
}

struct Tab {
    id: u64,
    page: gtk::Box,
    tab: gtk::Box,
    terminal: Terminal,
    cancellation: gio::Cancellable,
    status: String,
    detail: String,
}

struct Window {
    window: gtk::ApplicationWindow,
    stack: gtk::Stack,
    terminal_background: gtk::CssProvider,
    tab_bar: gtk::Box,
    tab_scroll: gtk::ScrolledWindow,
    settings_icon: gtk::Image,
    status: gtk::Label,
    status_detail: gtk::Label,
    tabs: RefCell<Vec<Tab>>,
    next_id: Cell<u64>,
    settings: RefCell<Settings>,
    theme: RefCell<Theme>,
    provider: RefCell<gtk::CssProvider>,
    screen: gdk::Screen,
    directory: std::path::PathBuf,
}

impl Window {
    fn open(app: &gtk::Application, directory: std::path::PathBuf, command: Option<Vec<OsString>>) {
        let theme_path = uwu_preferences::active_theme_path();
        let theme_dir = theme_path.as_deref().and_then(Path::parent);
        let (theme, provider) = Theme::load(theme_path.as_deref()).unwrap_or_else(|error| {
            eprintln!("Оформление Мурмура: {error}");
            Theme::load(None).expect("valid bundled terminal theme")
        });
        let window = gtk::ApplicationWindow::new(app);
        window.set_icon_name(Some("utilities-terminal"));
        window.style_context().add_class("murmur");

        let screen = WidgetExt::screen(&window).expect("GTK display");
        let monitor = gdk::Display::default()
            .and_then(|display| display.primary_monitor().or_else(|| display.monitor(0)));
        let (width, height) = monitor.map_or((theme.width, theme.height), |monitor| {
            let area = monitor.workarea();
            (
                theme
                    .width
                    .min((area.width() - theme.horizontal_reserve).max(320)),
                theme
                    .height
                    .min((area.height() - theme.vertical_reserve).max(200)),
            )
        });
        gtk::StyleContext::add_provider_for_screen(
            &screen,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_USER + 2,
        );

        let header = gtk::HeaderBar::builder()
            .has_subtitle(false)
            .spacing(7)
            .build();
        header.set_custom_title(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));
        window.set_titlebar(Some(&header));
        window.set_title("Мурмур");
        add_window_controls(&header, &window);
        let tab_bar = gtk::Box::new(gtk::Orientation::Horizontal, 7);
        tab_bar.set_valign(gtk::Align::Center);
        let tab_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::External)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_width(true)
            .max_content_width(theme.tab_strip_width)
            .build();
        tab_scroll.add(&tab_bar);
        tab_scroll.set_valign(gtk::Align::Center);
        header.pack_start(&tab_scroll);
        let add = tool_button("+", "Локальная вкладка");
        let connections = gtk::Button::with_label("Подключения ⌄");
        connections.style_context().add_class("murmur-connections");
        let preferences = tool_button("", "Настройки терминала");
        let gear = gtk::Image::new();
        match Theme::settings_icon(theme_dir) {
            Ok(icon) => gear.set_from_pixbuf(Some(&icon)),
            Err(error) => {
                eprintln!("Значок настроек Мурмура: {error}");
                if let Ok(icon) = Theme::settings_icon(None) {
                    gear.set_from_pixbuf(Some(&icon));
                }
            }
        }
        preferences.set_image(Some(&gear));
        preferences.set_always_show_image(true);
        for button in [&add, &connections, &preferences] {
            button.set_valign(gtk::Align::Center);
            header.pack_start(button);
        }

        header.show_all();
        let (_, header_height) = header.preferred_height();
        window.set_default_size(width, (height - header_height).max(1));

        let stack = gtk::Stack::new();
        let terminal_background = gtk::CssProvider::new();
        stack
            .style_context()
            .add_provider(&terminal_background, gtk::STYLE_PROVIDER_PRIORITY_USER + 2);
        stack.set_hhomogeneous(false);
        stack.set_vhomogeneous(false);
        let status_bar = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        status_bar.style_context().add_class("murmur-status");
        let status = gtk::Label::new(None);
        status.set_xalign(0.0);
        status.set_ellipsize(gtk::pango::EllipsizeMode::End);
        status_bar.pack_start(&status, true, true, 0);
        let status_detail = gtk::Label::new(None);
        status_detail.style_context().add_class("murmur-detail");
        status_bar.pack_end(&status_detail, false, false, 0);
        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        body.pack_start(&stack, true, true, 0);
        body.pack_end(&status_bar, false, false, 0);
        window.add(&body);

        let this = Rc::new(Self {
            window,
            stack,
            terminal_background,
            tab_bar,
            tab_scroll,
            settings_icon: gear,
            status,
            status_detail,
            tabs: RefCell::new(Vec::new()),
            next_id: Cell::new(0),
            settings: RefCell::new(config::load("settings.json")),
            theme: RefCell::new(theme),
            provider: RefCell::new(provider),
            screen,
            directory,
        });
        let weak = Rc::downgrade(&this);
        let monitor = uwu_gtk_shortcuts::appearance::Watch::new(move |path| {
            if let Some(this) = weak.upgrade() {
                this.reload_theme(path);
            }
        });
        let owner = RefCell::new(Some(this.clone()));
        this.window.connect_destroy(move |_| {
            let _keep_monitor = &monitor;
            if let Some(this) = owner.borrow_mut().take() {
                for tab in this.tabs.borrow().iter() {
                    tab.cancellation.cancel();
                }
                gtk::StyleContext::remove_provider_for_screen(
                    &this.screen,
                    &*this.provider.borrow(),
                );
            }
        });

        add.connect_clicked(clone!(@weak this => move |_| this.local()));
        connections.connect_clicked(clone!(@weak this => move |button| this.connections(button)));
        preferences.connect_clicked(clone!(@weak this => move |_| this.preferences()));
        let shortcuts = uwu_gtk_shortcuts::Shortcuts::shared();
        this.window.connect_key_press_event(clone!(@weak this => @default-return glib::Propagation::Proceed, move |window, event| {
            use uwu_preferences::shortcuts::Command as C;
            match shortcuts.command(window, event, uwu_gtk_shortcuts::Scope::Terminal) {
                Some(direction @ (C::TerminalNext | C::TerminalPrevious)) => {
                    let tabs = this.tabs.borrow();
                    if let Some(index) = tabs.iter().position(|tab| Some(tab.id) == this.current_id()) {
                        let step = if direction == C::TerminalNext { 1 } else { tabs.len() - 1 };
                        let id = tabs[(index + step) % tabs.len()].id;
                        drop(tabs);
                        this.select(id);
                    }
                }
                Some(C::TerminalWindow) => Window::open(&window.application().unwrap(), this.directory.clone(), None),
                Some(C::TerminalQuit) => window.close(),
                Some(C::TerminalSettings) => this.preferences(),
                Some(C::TerminalNewTab) => this.local(),
                Some(C::TerminalCloseTab) => { if let Some(id) = this.current_id() { this.close_tab(id); } },
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        }));
        this.window.show_all();
        if let Some(command) = command {
            let (id, terminal, _) =
                this.add_tab("Локальный", &command[0].to_string_lossy(), "murmur-local");
            this.spawn(id, &terminal, &command, false);
        } else {
            this.local();
        }
    }

    fn reload_theme(&self, path: Option<&Path>) {
        match Theme::load(path).and_then(|(theme, provider)| {
            Ok((
                theme,
                provider,
                Theme::settings_icon(path.and_then(Path::parent))?,
            ))
        }) {
            Ok((theme, provider, icon)) => {
                self.settings_icon.set_from_pixbuf(Some(&icon));
                gtk::StyleContext::add_provider_for_screen(
                    &self.screen,
                    &provider,
                    gtk::STYLE_PROVIDER_PRIORITY_USER + 2,
                );
                gtk::StyleContext::remove_provider_for_screen(
                    &self.screen,
                    &self.provider.replace(provider),
                );
                self.tab_scroll.set_max_content_width(theme.tab_strip_width);
                self.theme.replace(theme);
                self.update_appearance();
            }
            Err(error) => eprintln!("Оформление Мурмура: {error}"),
        }
    }

    fn update_appearance(&self) {
        let theme = self.theme.borrow();
        let settings = self.settings.borrow();
        let colors = settings.colors(&theme);
        // Keep the space around the UART input the same color as the VTE canvas.
        let css = format!("stack {{ background-color: {}; }}", colors[1]);
        self.terminal_background
            .load_from_data(css.as_bytes())
            .expect("valid CSS from GDK color");
        for tab in self.tabs.borrow().iter() {
            tab.terminal.set_blink(theme.cursor_blink);
            tab.terminal.appearance(
                settings.font(&theme),
                settings.history.min(1_000_000),
                settings.cursor.clamp(0, 2),
                &colors,
            );
        }
    }

    fn add_tab(
        self: &Rc<Self>,
        title: &str,
        status: &str,
        kind: &str,
    ) -> (u64, Terminal, gtk::Box) {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        let terminal = Terminal::new();
        let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .build();
        scroll.add(terminal.widget());
        page.pack_start(&scroll, true, true, 0);

        let button = gtk::Button::new();
        let label = gtk::Label::new(Some(title));
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.set_max_width_chars(17);
        button.add(&label);
        button.set_tooltip_text(Some(title));
        let tab = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        tab.style_context().add_class("murmur-tab");
        tab.set_valign(gtk::Align::Center);
        tab.style_context().add_class(kind);
        button.set_valign(gtk::Align::Center);

        let close = tool_button("×", "Закрыть вкладку");
        close.style_context().add_class("murmur-tab-close");
        close.set_valign(gtk::Align::Center);
        close.connect_clicked(clone!(@weak self as this => move |_| this.close_tab(id)));
        tab.pack_start(&button, true, true, 0);
        tab.pack_end(&close, false, false, 0);
        close.set_no_show_all(kind == "murmur-local");
        if kind == "murmur-local" {
            label.set_xalign(0.0);
        }
        button.connect_clicked(clone!(@weak self as this => move |_| this.select(id)));
        button.connect_button_press_event(clone!(@weak self as this => @default-return glib::Propagation::Proceed, move |_, event| {
            if event.button() == 2 {
                this.close_tab(id);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }));
        self.tab_bar.add(&tab);
        self.stack.add_named(&page, &id.to_string());
        self.tabs.borrow_mut().push(Tab {
            id,
            page: page.clone(),
            tab: tab.clone(),
            terminal: terminal.clone(),
            cancellation: gio::Cancellable::new(),
            status: status.into(),
            detail: String::new(),
        });
        page.show_all();
        tab.show_all();
        self.update_appearance();
        self.select(id);
        (id, terminal, page)
    }

    fn current_id(&self) -> Option<u64> {
        self.stack.visible_child_name()?.parse().ok()
    }

    fn select(&self, id: u64) {
        let tabs = self.tabs.borrow();
        for tab in tabs.iter() {
            let style = tab.tab.style_context();
            if id == tab.id {
                style.add_class("murmur-active");
            } else {
                style.remove_class("murmur-active");
            }
            if id == tab.id {
                self.stack.set_visible_child(&tab.page);
                self.status.set_text(&tab.status);
                self.status_detail.set_text(&tab.detail);
                tab.terminal.widget().grab_focus();
                let allocation = tab.tab.allocation();
                self.tab_scroll.hadjustment().clamp_page(
                    f64::from(allocation.x()),
                    f64::from(allocation.x() + allocation.width()),
                );
            }
        }
    }

    fn close_tab(&self, id: u64) {
        let (tab, next) = {
            let mut tabs = self.tabs.borrow_mut();
            let Some(index) = tabs.iter().position(|tab| tab.id == id) else {
                return;
            };
            let tab = tabs.remove(index);
            let next = if self.current_id() == Some(id) {
                tabs.get(index.min(tabs.len().saturating_sub(1)))
                    .map(|tab| tab.id)
            } else {
                self.current_id()
            };
            (tab, next)
        };
        tab.cancellation.cancel();
        self.stack.remove(&tab.page);
        self.tab_bar.remove(&tab.tab);
        if let Some(next) = next {
            self.select(next);
        } else {
            self.window.close();
        }
    }

    fn set_status(&self, id: u64, status: &str) {
        if let Some(tab) = self.tabs.borrow_mut().iter_mut().find(|tab| tab.id == id) {
            tab.detail = status.into();
            if self.current_id() == Some(id) {
                self.status_detail.set_text(status);
            }
        }
    }

    fn spawn(
        self: &Rc<Self>,
        id: u64,
        terminal: &Terminal,
        command: &[OsString],
        close_on_success: bool,
    ) {
        terminal.widget().connect_local(
            "child-exited",
            false,
            clone!(@weak self as this => @default-return None, move |values| {
                let status = values[1].get::<i32>().unwrap_or(-1);
                if status == 0 && close_on_success { this.close_tab(id); }
                else {
                    let message = if libc::WIFEXITED(status) {
                        format!("Сеанс завершён · код {}", libc::WEXITSTATUS(status))
                    } else { "Сеанс завершён".into() };
                    this.set_status(id, &message);
                }
                None
            }),
        );
        let cancel = self
            .tabs
            .borrow()
            .iter()
            .find(|tab| tab.id == id)
            .expect("new tab")
            .cancellation
            .clone();
        let widget = terminal.widget().downgrade();
        let terminal = terminal.clone();
        terminal.clone().spawn(command, &self.directory, &cancel, clone!(@weak self as this => move |result| {
            if let Err(error) = result && widget.upgrade().is_some() && this.tabs.borrow().iter().any(|tab| tab.id == id) {
                terminal.feed(format!("Ошибка запуска: {error}\r\n").as_bytes());
                this.set_status(id, "Ошибка запуска");
            }
        }));
    }

    fn local(self: &Rc<Self>) {
        let shell = std::env::var_os("SHELL")
            .filter(|shell| !shell.is_empty())
            .unwrap_or_else(|| "/bin/sh".into());
        let (id, terminal, _) = self.add_tab(
            "Локальный",
            &format!("Локальный · {}", shell.to_string_lossy()),
            "murmur-local",
        );
        self.spawn(id, &terminal, &[shell, "-i".into()], true);
    }

    fn preferences(self: &Rc<Self>) {
        let this = self.clone();
        glib::MainContext::default().spawn_local(async move { this.edit_settings().await });
    }

    async fn edit_settings(&self) {
        let current = config::load("settings.json");
        let settings = {
            let theme = self.theme.borrow();
            theme.clone()
        };
        if let Some(settings) = dialogs::settings(&self.window, &current, &settings).await {
            match config::update("settings.json", |stored: &mut Settings| {
                if *stored != current {
                    return Err(std::io::Error::other(
                        "Настройки изменились в другом окне. Откройте диалог повторно.",
                    ));
                }
                *stored = settings.clone();
                Ok(())
            }) {
                Ok(()) => {
                    self.settings.replace(settings);
                    self.update_appearance();
                }
                Err(error) => dialogs::error(&self.window, &error.to_string()),
            }
        }
    }

    fn connections(self: &Rc<Self>, anchor: &gtk::Button) {
        let popover = gtk::Popover::new(Some(anchor));
        popover.style_context().add_class("murmur-menu");
        let menu = gtk::Box::new(gtk::Orientation::Vertical, 7);
        menu.style_context().add_class("murmur-menu-body");
        let title = gtk::Label::new(Some("Подключения"));
        title.set_xalign(0.0);
        title.style_context().add_class("murmur-menu-title");
        menu.add(&title);
        popover.add(&menu);
        let profiles: Vec<Profile> = config::load("profiles.json");
        if !profiles.is_empty() {
            let heading = gtk::Label::new(Some("Сохранённые SSH-профили"));
            heading.set_xalign(0.0);
            heading.style_context().add_class("murmur-menu-caption");
            menu.add(&heading);
            let list = gtk::Box::new(gtk::Orientation::Vertical, 6);
            let scroll = gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .propagate_natural_height(true)
                .max_content_height(220)
                .build();
            scroll.add(&list);
            menu.add(&scroll);
            for profile in profiles {
                let button = gtk::Button::new();
                button.style_context().add_class("murmur-profile");
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                let identity = gtk::Box::new(gtk::Orientation::Vertical, 0);
                for (text, class) in [
                    (&profile.name[..], "murmur-profile-name"),
                    (&profile.endpoint(), "murmur-detail"),
                ] {
                    let label = gtk::Label::new(Some(text));
                    label.set_xalign(0.0);
                    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
                    identity.add(&label);
                    label.style_context().add_class(class);
                }
                let method = gtk::Label::new(Some(profile.method()));
                method.style_context().add_class("murmur-detail");
                row.pack_start(&identity, true, true, 0);
                row.pack_end(&method, false, false, 0);
                button.add(&row);
                button.connect_clicked(clone!(@weak self as this, @weak popover => move |_| {
                    popover.popdown();
                    this.ssh(&profile);
                }));
                list.add(&button);
            }
        }
        let add = gtk::Button::with_label("+ SSH-профиль");
        add.connect_clicked(clone!(@weak self as this, @weak popover => move |_| {
            popover.popdown();
            glib::MainContext::default().spawn_local(async move {
            if let Some(profile) = dialogs::edit_profile(&this.window, None).await {
                this.update_profiles(|profiles| {
                    profiles.push(profile);
                    Ok(())
                });
            }
            });
        }));
        let uart = gtk::Button::with_label("Serial · UART");
        uart.connect_clicked(clone!(@weak self as this, @weak popover => move |_| {
            popover.popdown();
            glib::MainContext::default().spawn_local(async move { this.uart().await });
        }));
        let edit = gtk::Button::with_label("Редактировать профили");
        edit.connect_clicked(clone!(@weak self as this, @weak popover => move |_| {
            popover.popdown();
            glib::MainContext::default().spawn_local(async move { this.edit_profiles().await });
        }));
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        actions.set_homogeneous(true);
        actions.add(&add);
        actions.add(&uart);
        menu.add(&actions);
        menu.add(&edit);
        popover.connect_closed(|popover| unsafe { popover.destroy() });
        menu.show_all();
        popover.popup();
    }

    fn update_profiles(&self, edit: impl FnOnce(&mut Vec<Profile>) -> std::io::Result<()>) {
        if let Err(error) = config::update("profiles.json", edit) {
            dialogs::error(&self.window, &error.to_string());
        }
    }

    async fn edit_profiles(&self) {
        let profiles: Vec<Profile> = config::load("profiles.json");
        let (dialog, body) = dialogs::dialog(&self.window, "SSH-профили", "Изменить");
        dialog.add_button("Удалить", gtk::ResponseType::Reject);
        let select = dialogs::options(
            profiles
                .iter()
                .map(|profile| format!("{} · {}", profile.name, profile.endpoint())),
        );
        select.set_sensitive(!profiles.is_empty());
        for response in [gtk::ResponseType::Accept, gtk::ResponseType::Reject] {
            dialog.set_response_sensitive(response, !profiles.is_empty());
        }
        body.add(&select);
        body.show_all();
        let response = dialog.run_future().await;
        let selected = select.active().map(|index| index as usize);
        unsafe { dialog.destroy() };
        let Some(profile) = selected.and_then(|index| profiles.get(index)) else {
            return;
        };
        let replacement = match response {
            gtk::ResponseType::Accept => {
                let Some(profile) = dialogs::edit_profile(&self.window, Some(profile)).await else {
                    return;
                };
                Some(profile)
            }
            gtk::ResponseType::Reject => None,
            _ => return,
        };
        self.update_profiles(|profiles| {
            let index = profiles
                .iter()
                .position(|current| current == profile)
                .ok_or_else(|| std::io::Error::other("Профиль изменён в другом окне"))?;
            if let Some(profile) = replacement {
                profiles[index] = profile;
            } else {
                profiles.remove(index);
            }
            Ok(())
        });
    }

    fn ssh(self: &Rc<Self>, profile: &Profile) {
        let Some(command) = profile.command(self.settings.borrow().ssh_accept_new) else {
            dialogs::error(&self.window, "Некорректный профиль SSH");
            return;
        };
        let (id, terminal, _) = self.add_tab(
            &format!("{} · SSH", profile.name),
            &format!("SSH · {}", profile.endpoint()),
            "murmur-ssh",
        );
        self.set_status(id, profile.method());
        self.spawn(id, &terminal, &command, false);
    }

    async fn uart(self: &Rc<Self>) {
        let (dialog, body) = dialogs::dialog(&self.window, "Serial · UART", "Подключить");
        let ports = serialport::available_ports().unwrap_or_default();
        let port = gtk::ComboBoxText::with_entry();
        for info in &ports {
            port.append_text(&info.port_name);
        }
        if !ports.is_empty() {
            port.set_active(Some(0));
        }
        let baud = gtk::SpinButton::with_range(1.0, 4_000_000.0, 1.0);
        baud.set_value(self.settings.borrow().uart_baud.into());
        let bits = dialogs::options(serial::BITS.map(|(label, _)| label));
        let parity = dialogs::options(serial::PARITY.map(|(label, _)| label));
        let stop = dialogs::options(serial::STOP.map(|(label, _)| label));
        let flow = dialogs::options(serial::FLOW.map(|(label, _)| label));
        for (name, widget) in [
            ("Порт", port.upcast_ref::<gtk::Widget>()),
            ("Скорость, бод", baud.upcast_ref()),
            ("Биты данных", bits.upcast_ref()),
            ("Чётность", parity.upcast_ref()),
            ("Стоп-биты", stop.upcast_ref()),
            ("Управление потоком", flow.upcast_ref()),
        ] {
            dialogs::field(&body, name, widget);
        }
        body.show_all();
        let port = loop {
            if dialog.run_future().await != gtk::ResponseType::Accept {
                break None;
            }
            if let Some(port) = port.active_text().filter(|name| !name.trim().is_empty()) {
                break Some(port.trim().to_owned());
            }
            dialogs::error(&dialog, "Укажите путь к последовательному порту.");
        };
        let baud = baud.value_as_int();
        let indices = [bits, parity, stop, flow].map(|combo| combo.active().unwrap_or(0));
        unsafe { dialog.destroy() };
        let Some(port) = port else {
            return;
        };
        let executable = match std::env::current_exe() {
            Ok(path) => path,
            Err(error) => {
                dialogs::error(&self.window, &error.to_string());
                return;
            }
        };
        let timestamps = if self.settings.borrow().uart_timestamps {
            "1"
        } else {
            "0"
        };
        let args: Vec<_> = [
            executable.into_os_string(),
            "--uart-worker".into(),
            port.clone().into(),
            baud.to_string().into(),
        ]
        .into_iter()
        .chain(indices.map(|i| i.to_string().into()))
        .chain([timestamps.into()])
        .collect();
        let (id, terminal, page) =
            self.add_tab("Serial · UART", &format!("UART · {port}"), "murmur-uart");
        self.set_status(
            id,
            &format!(
                "{baud} бод · {}{}{}",
                serial::BITS[indices[0] as usize].0,
                ["N", "E", "O"][indices[1] as usize],
                serial::STOP[indices[2] as usize].0
            ),
        );
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        bar.style_context().add_class("murmur-serial");
        let speed = baud.to_string();
        for (name, value) in [
            ("Порт", port.as_str()),
            ("Скорость, бод", &speed),
            ("Биты данных", serial::BITS[indices[0] as usize].0),
            ("Чётность", serial::PARITY[indices[1] as usize].0),
            ("Стоп-биты", serial::STOP[indices[2] as usize].0),
            ("Управление потоком", serial::FLOW[indices[3] as usize].0),
        ] {
            let field = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let caption = gtk::Label::new(Some(name));
            caption.set_xalign(0.0);
            caption.set_ellipsize(gtk::pango::EllipsizeMode::End);
            let value = gtk::Label::new(Some(value));
            value.set_xalign(0.0);
            value.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            value.style_context().add_class("murmur-serial-value");
            field.add(&caption);
            field.add(&value);
            bar.pack_start(&field, true, true, 0);
        }
        let disconnect = gtk::Button::with_label("Отключить");
        disconnect.style_context().add_class("murmur-primary");
        disconnect
            .style_context()
            .add_class("murmur-serial-disconnect");
        disconnect.set_valign(gtk::Align::End);
        disconnect.connect_clicked(clone!(@weak self as this => move |_| this.close_tab(id)));
        bar.pack_end(&disconnect, false, false, 0);
        page.pack_start(&bar, false, false, 0);
        page.reorder_child(&bar, 0);

        let sender = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        sender.style_context().add_class("murmur-serial-send");
        let input = gtk::Entry::new();
        input.set_placeholder_text(Some("Отправить данные…"));
        sender.pack_start(&input, true, true, 0);
        let format = dialogs::options(["Текст", "HEX"]);
        let eol = dialogs::options(["CR+LF", "LF", "CR", "Без окончания"]);
        let send = gtk::Button::with_label("Отправить");
        send.style_context().add_class("murmur-primary");
        for widget in [
            format.upcast_ref::<gtk::Widget>(),
            eol.upcast_ref(),
            send.upcast_ref(),
        ] {
            sender.pack_start(widget, false, false, 0);
        }
        send.connect_clicked(clone!(@weak self as this, @weak input, @weak format, @weak eol, @strong terminal => move |_| {
            let text = input.text();
            let mut bytes = if format.active() == Some(1) {
                let hex: Vec<_> = text.bytes().filter(|byte| !byte.is_ascii_whitespace()).collect();
                let parsed = hex.chunks(2).map(|pair| {
                    let pair = std::str::from_utf8(pair).ok()?;
                    (pair.len() == 2 && pair.bytes().all(|byte| byte.is_ascii_hexdigit()))
                        .then(|| u8::from_str_radix(pair, 16).ok()).flatten()
                }).collect::<Option<Vec<_>>>();
                let Some(bytes) = parsed else { dialogs::error(&this.window, "Введите пары шестнадцатеричных цифр."); return; };
                bytes
            } else { text.as_bytes().to_vec() };
            bytes.extend_from_slice([b"\r\n".as_slice(), b"\n", b"\r", b""][eol.active().unwrap_or(0) as usize]);
            terminal.send(&bytes);
            input.set_text("");
        }));
        input.connect_activate(clone!(@weak send => move |_| send.clicked()));
        page.pack_end(&sender, false, false, 0);
        terminal.widget().connect_local(
            "child-exited",
            false,
            clone!(@weak sender => @default-return None, move |_| {
                sender.set_sensitive(false);
                None
            }),
        );
        page.show_all();
        self.spawn(id, &terminal, &args, false);
    }
}

#[derive(Clone, Copy)]
enum WindowControl {
    Minimize,
    Maximize,
    Close,
}

fn window_control(
    window: &gtk::ApplicationWindow,
    control: WindowControl,
    title: &str,
) -> (gtk::Button, gtk::DrawingArea) {
    let button = tool_button("", title);
    button.style_context().add_class("murmur-window-control");
    let icon = gtk::DrawingArea::new();
    icon.set_size_request(16, 16);
    icon.connect_draw(clone!(@weak window, @weak button => @default-return glib::Propagation::Proceed, move |icon, cr| {
        use gtk::cairo::{LineCap, LineJoin};

        let color = button.style_context().color(button.state_flags());
        let _ = cr.save();
        cr.translate(f64::from(icon.allocated_width()) / 2.0, f64::from(icon.allocated_height()) / 2.0);
        gdk::prelude::GdkContextExt::set_source_rgba(cr, &color);
        cr.set_line_width(1.7);
        cr.set_line_cap(LineCap::Round);
        cr.set_line_join(LineJoin::Round);
        match control {
            WindowControl::Minimize => {
                cr.move_to(-6.0, 0.0);
                cr.line_to(6.0, 0.0);
            }
            WindowControl::Maximize if window.is_maximized() => {
                cr.rectangle(-5.0, -2.0, 7.0, 7.0);
                cr.move_to(-2.0, -2.0);
                cr.line_to(-2.0, -5.0);
                cr.line_to(5.0, -5.0);
                cr.line_to(5.0, 2.0);
                cr.line_to(2.0, 2.0);
            }
            WindowControl::Maximize => cr.rectangle(-5.0, -5.0, 10.0, 10.0),
            WindowControl::Close => {
                cr.move_to(-4.0, -5.0);
                cr.line_to(6.0, 5.0);
                cr.move_to(6.0, -5.0);
                cr.line_to(-4.0, 5.0);
            }
        }
        let _ = cr.stroke();
        let _ = cr.restore();
        glib::Propagation::Proceed
    }));
    button.add(&icon);
    (button, icon)
}

fn add_window_controls(header: &gtk::HeaderBar, window: &gtk::ApplicationWindow) {
    let controls = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    controls.set_valign(gtk::Align::Center);
    controls.style_context().add_class("murmur-window-controls");

    let (minimize, _) = window_control(window, WindowControl::Minimize, "Свернуть");
    minimize.connect_clicked(clone!(@weak window => move |_| window.iconify()));
    let (maximize, icon) = window_control(window, WindowControl::Maximize, "Развернуть");
    maximize.connect_clicked(clone!(@weak window => move |_| {
        if window.is_maximized() {
            window.unmaximize();
        } else {
            window.maximize();
        }
    }));
    window.connect_is_maximized_notify(clone!(@weak icon, @weak maximize => move |window| {
        let title = if window.is_maximized() { "Восстановить" } else { "Развернуть" };
        icon.queue_draw();
        maximize.set_tooltip_text(Some(title));
        if let Some(accessible) = maximize.accessible() {
            accessible.set_name(title);
        }
    }));
    let (close, _) = window_control(window, WindowControl::Close, "Закрыть");
    close.style_context().add_class("murmur-window-close");
    close.connect_clicked(clone!(@weak window => move |_| window.close()));
    for button in [minimize, maximize, close] {
        controls.add(&button);
    }
    header.pack_end(&controls);
}

fn tool_button(label: &str, title: &str) -> gtk::Button {
    let button = if label.is_empty() {
        gtk::Button::new()
    } else {
        gtk::Button::with_label(label)
    };
    button.style_context().add_class("murmur-round");
    button.set_tooltip_text(Some(title));
    if let Some(accessible) = button.accessible() {
        accessible.set_name(title);
    }
    button
}
