use crate::{App, Model, design::Id};
use gtk::{gdk, glib, prelude::*};
use std::{
    cell::RefCell,
    io,
    rc::{Rc, Weak},
};
use uwu_preferences::{
    Keyboard, LayoutShortcutPreset as Preset, Modifiers, Preferences,
    shortcuts::{self, Binding, Command as C},
};

fn binding(command: C, symbol: &str, modifiers: Modifiers) -> Binding {
    Binding {
        command,
        symbol: symbol.into(),
        modifiers,
    }
}

fn defaults() -> Vec<Binding> {
    let mut list = shortcuts::defaults();
    list.push(binding(
        C::Capture,
        "s",
        Modifiers {
            logo: true,
            shift: true,
            ..Default::default()
        },
    ));
    list.push(binding(
        C::NextLayout,
        "space",
        Modifiers {
            logo: true,
            ..Default::default()
        },
    ));
    list
}

// Convert the old dedicated slots into editable rows without writing on page open.
fn registry(mut kb: Keyboard, lookup: impl Fn(u16) -> Option<String>) -> io::Result<Keyboard> {
    if kb.explicit_bindings {
        return Ok(kb);
    }
    kb.apply_default_layout_shortcut();
    let capture = kb.screenshot_shortcut();
    let mut add = |cmd, key: uwu_preferences::Shortcut| -> io::Result<()> {
        let symbol = key
            .symbol
            .or_else(|| lookup(key.keycode))
            .ok_or_else(|| io::Error::other("Не удалось определить клавишу старого профиля"))?;
        kb.bindings.push(binding(cmd, &symbol, key.modifiers));
        Ok(())
    };
    add(C::Capture, capture)?;
    kb.screenshot_shortcut = None;
    if let Some(key) = kb.shortcut.take() {
        add(C::NextLayout, key)?;
    } else if kb.layout_shortcut_preset() == Some(Preset::SuperSpace) {
        kb.set_layout_shortcut(None, None);
        kb.bindings.push(binding(
            C::NextLayout,
            "space",
            Modifiers {
                logo: true,
                ..Default::default()
            },
        ));
    }
    kb.explicit_bindings = true;
    kb.validate()?;
    Ok(kb)
}

fn display_label(label: &str) -> String {
    label
        .split('+')
        .map(|key| match key {
            "XF86AudioLowerVolume" => "Громкость −",
            "XF86AudioRaiseVolume" => "Громкость +",
            "XF86AudioMicMute" => "Микрофон",
            "XF86AudioMute" => "Звук",
            "XF86AudioNext" => "Следующий трек",
            "XF86AudioPrev" => "Предыдущий трек",
            "XF86AudioPause" => "Пауза",
            "XF86AudioPlay" => "Пуск / пауза",
            "XF86AudioStop" => "Стоп",
            "XF86KbdBrightnessDown" => "Подсветка −",
            "XF86KbdBrightnessUp" => "Подсветка +",
            "XF86KbdLightOnOff" => "Подсветка",
            "XF86MonBrightnessDown" => "Яркость −",
            "XF86MonBrightnessUp" => "Яркость +",
            "XF86PowerOff" => "Питание",
            "XF86Search" => "Поиск",
            "XF86Sleep" => "Сон",
            "XF86Mail" => "Почта",
            "XF86Calculator" => "Калькулятор",
            "XF86TouchpadToggle" => "Тачпад",
            "XF86WLAN" => "Wi-Fi",
            "XF86WWW" => "Браузер",
            "Left" => "←",
            "Right" => "→",
            "Up" => "↑",
            "Down" => "↓",
            other => other.strip_prefix("XF86").unwrap_or(other),
        })
        .collect::<Vec<_>>()
        .join(" + ")
}

fn group(cmd: C) -> usize {
    use C::*;
    match cmd {
        Capture => 1,
        c if c.panel() => 1,
        NextLayout | PreviousLayout => 2,
        NextWindow | PreviousWindow | CloseWindow | RestoreWindow | HideOthers | WindowMenu
        | MoveWindow | ResizeWindow | Minimize | Maximize | Fullscreen | TileLeft | TileRight
        | TileTop | TileBottom | TileTopLeft | TileTopRight | TileBottomLeft | TileBottomRight
        | MonitorLeft | MonitorRight => 3,
        WorkspacePrev | WorkspaceNext | WorkspaceMovePrev | WorkspaceMoveNext | WorkspaceNew
        | WorkspaceClose | Workspace1 | Workspace2 | Workspace3 | Workspace4 | Workspace5
        | Workspace6 | Workspace7 | Workspace8 | Workspace9 => 4,
        c if c.dock_index().or(c.launch_index()).is_some() => 5,
        VolumeDown | VolumeUp | Mute | MicrophoneMute | PlayPause | Play | Pause | Stop | Next
        | Previous => 6,
        KeyboardLight
        | BrightnessDown
        | BrightnessUp
        | KeyboardBrightnessDown
        | KeyboardBrightnessUp => 7,
        c if c.desktop() => 8,
        c if c.files() => 9,
        c if c.terminal() => 10,
        c if c.viewer() => 11,
        _ => 0,
    }
}
const GROUPS: [&str; 12] = [
    "Системные",
    "Снимки и запись экрана",
    "Раскладки",
    "Окна",
    "Рабочие пространства",
    "Док",
    "Звук и мультимедиа",
    "Яркость и подсветка",
    "Общие действия",
    "Файловый менеджер",
    "Терминал",
    "UwU Viewer",
];

fn replace(
    kb: &mut Keyboard,
    cmd: C,
    old: Option<&Binding>,
    new: Vec<Binding>,
    reset: bool,
) -> Vec<&'static str> {
    let mut conflicts = vec![];
    kb.bindings.retain(|b| {
        if old == Some(b) || (reset && b.command == cmd) {
            return false;
        }
        let taken = new.iter().any(|n| {
            n.command.conflicts(b.command)
                && n.modifiers == b.modifiers
                && shortcuts::canonical_name(&n.symbol)
                    .eq_ignore_ascii_case(shortcuts::canonical_name(&b.symbol))
        });
        if taken && b.command != cmd && !conflicts.contains(&b.command.label()) {
            conflicts.push(b.command.label());
        }
        !taken
    });
    kb.bindings.extend(new);
    conflicts
}

struct Recording {
    button: gtk::Button,
    seat: gdk::Seat,
    original: String,
    cmd: C,
    old: Option<Binding>,
    held: Vec<u16>,
    key: Option<Binding>,
    delete: bool,
    layout_option: Option<&'static str>,
}
impl Drop for Recording {
    fn drop(&mut self) {
        self.seat.ungrab();
        self.button.style_context().remove_class("suggested-action");
        self.button.set_label(&self.original);
    }
}

struct Editor {
    app: Weak<App>,
    list: gtk::Box,
    search: gtk::SearchEntry,
    status: gtk::Label,
    defaults: Vec<Binding>,
    profile: RefCell<Keyboard>,
    recording: RefCell<Option<Recording>>,
}

fn read(app: &App) -> io::Result<Keyboard> {
    let kb = Preferences::load()?
        .keyboard
        .unwrap_or_else(|| app.keyboard_defaults());
    normalize(app, kb)
}
fn normalize(app: &App, kb: Keyboard) -> io::Result<Keyboard> {
    registry(kb, |code| {
        let map = gdk::Keymap::for_display(&app.window.display())?;
        let (key, _, _, _) =
            map.translate_keyboard_state(code.into(), gdk::ModifierType::empty(), 0)?;
        Some(shortcuts::symbol_name(key))
    })
}

pub const PAGE: Id = 6210;
const HINT: &str = "Нажмите на сочетание, чтобы изменить его. Кнопка «+» добавит ещё одно.";

pub struct Panel {
    host: gtk::Box,
    css: gtk::CssProvider,
    search: glib::WeakRef<gtk::SearchEntry>,
}

impl Panel {
    pub fn new(overlay: &gtk::Overlay) -> Self {
        let host = gtk::Box::new(gtk::Orientation::Vertical, 0);
        host.set_no_show_all(true);
        host.style_context().add_class("shortcut-panel");
        host.set_margin_bottom(16);
        overlay.add_overlay(&host);
        let css = gtk::CssProvider::new();
        if let Some(screen) = gtk::prelude::WidgetExt::screen(overlay) {
            gtk::StyleContext::add_provider_for_screen(
                &screen,
                &css,
                gtk::STYLE_PROVIDER_PRIORITY_USER + 3,
            );
        }
        let panel = Self {
            host,
            css,
            search: glib::WeakRef::new(),
        };
        panel.theme(
            &uwu_preferences::Theme::active().unwrap_or_else(|_| uwu_preferences::Theme::builtin()),
        );
        panel
    }

    pub fn theme(&self, theme: &uwu_preferences::Theme) {
        let rgb = |[r, g, b]: [u8; 3]| format!("#{r:02x}{g:02x}{b:02x}");
        let mut style = concat!(
            include_str!("hotkeys.css"),
            "\n",
            include_str!("accounts/view.css")
        )
        .replace("DANGER", &rgb(theme.lock_palette().error_color()))
        .replace("SURFACE", &rgb(theme.surface))
        .replace("INK", &rgb(theme.on_surface))
        .replace("ACCENT", &rgb(theme.accent))
        .replace("CONTRAST", &rgb(theme._on_accent));
        style.push_str(&theme.controls_css());
        if let Err(e) = self.css.load_from_data(style.as_bytes()) {
            eprintln!("Shortcut styles: {e}");
        }
    }

    pub fn switch(&self, app: &Rc<App>, dest: Id) {
        for child in self.host.children() {
            self.host.remove(&child);
        }
        if dest == PAGE {
            let body = gtk::Box::new(gtk::Orientation::Vertical, 8);
            self.host.pack_start(&body, true, true, 0);
            open(app, &body);
        }
    }

    pub fn place(&self, model: &Model) {
        let visible = model.frame == PAGE && model.overlay.is_none();
        if visible {
            let tabs = model.design.rect(&model.state, &model.design.nodes[&6424]);
            self.host.set_margin_start(tabs.x.round() as i32);
            self.host
                .set_margin_end((model.view.w - tabs.x - tabs.w).max(0.).round() as i32);
            self.host
                .set_margin_top((tabs.y + tabs.h).round() as i32 + 12);
        }
        self.host.set_visible(visible);
    }

    pub fn handles(&self, window: &gtk::ApplicationWindow, event: &gdk::EventKey) -> bool {
        if !self.host.is_mapped() {
            return false;
        }
        if matches!(
            event.keyval(),
            gdk::keys::constants::f | gdk::keys::constants::F
        ) && event.state().contains(gdk::ModifierType::CONTROL_MASK)
        {
            if let Some(search) = self.search.upgrade() {
                search.grab_focus();
                search.select_region(0, -1);
            }
            return true;
        }
        window
            .focused_widget()
            .is_some_and(|w| w.is_ancestor(&self.host))
    }
}

fn open(app: &Rc<App>, body: &gtk::Box) {
    let profile = match read(app) {
        Ok(k) => k,
        Err(e) => return app.message(&e.to_string(), true),
    };

    let search = gtk::SearchEntry::new();
    app.hotkeys.search.set(Some(&search));
    search.set_placeholder_text(Some("Поиск по действию или сочетанию"));
    body.pack_start(&search, false, false, 0);
    let status = gtk::Label::new(Some(HINT));
    status.style_context().add_class("hint");
    status.set_xalign(0.);
    status.set_line_wrap(true);
    status.set_max_width_chars(40);
    body.pack_start(&status, false, false, 0);
    let scroll = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    let list = gtk::Box::new(gtk::Orientation::Vertical, 6);
    list.set_margin_end(10);
    scroll.add(&list);
    body.pack_start(&scroll, true, true, 0);
    let tools = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let model = gtk::Button::with_label("Модель");
    let exceptions = gtk::Button::with_label("Исключения");
    tools.pack_start(&exceptions, false, false, 0);
    let reset = gtk::Button::with_label("Сбросить всё");
    tools.pack_start(&model, false, false, 0);
    tools.pack_end(&reset, false, false, 0);
    body.pack_end(&tools, false, false, 0);
    let editor = Rc::new(Editor {
        app: Rc::downgrade(app),
        list,
        search: search.clone(),
        status,
        defaults: defaults(),
        profile: RefCell::new(profile),
        recording: RefCell::new(None),
    });
    let weak = Rc::downgrade(&editor);
    exceptions.connect_clicked(move |_| {
        if let Some(e) = weak.upgrade() {
            e.exceptions()
        }
    });
    let weak = Rc::downgrade(&editor);
    model.set_tooltip_text(Some("Модель клавиатуры"));
    model.connect_clicked(move |_| {
        if let Some(app) = weak.upgrade().and_then(|e| e.app.upgrade()) {
            app.keyboard_model()
        }
    });
    let weak = Rc::downgrade(&editor);
    reset.connect_clicked(move |_| {
        if let Some(e) = weak.upgrade() {
            let Some(app) = e.app.upgrade() else { return };
            let dialog =
                crate::prompt::Prompt::new(&app.window, "Вернуть все стандартные сочетания?");
            dialog.add_button("Отмена", gtk::ResponseType::Cancel);
            dialog.set_secondary_text(Some(
                "Ваши назначения будут заменены. Исключения приложений сохранятся.",
            ));
            dialog.add_button("Сбросить всё", gtk::ResponseType::Accept);

            let weak = Rc::downgrade(&e);
            dialog.connect_response(move |d, r| {
                d.close();
                if r != gtk::ResponseType::Accept {
                    return;
                }
                let Some(e) = weak.upgrade() else { return };
                let mut kb = e.profile.borrow().clone();
                kb.bindings = e.defaults.clone();
                kb.set_layout_shortcut(None, None);
                e.save(kb);
            });
            dialog.show_all();
        }
    });
    let weak = Rc::downgrade(&editor);
    search.connect_search_changed(move |_| {
        if let Some(e) = weak.upgrade() {
            e.render()
        }
    });
    let weak = Rc::downgrade(&editor);
    let events = app.window.connect_event(move |_, ev| {
        if let Some(e) = weak.upgrade()
            && let Some(key) = ev.downcast_ref::<gdk::EventKey>()
        {
            if e.recording.borrow().is_none() {
                return glib::Propagation::Proceed;
            }
            e.key(key);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    let weak = Rc::downgrade(&editor);
    let focus = app.window.connect_focus_out_event(move |_, _| {
        if let Some(e) = weak.upgrade() {
            e.cancel();
        }
        glib::Propagation::Proceed
    });
    let clicks = gtk::GestureMultiPress::new(&app.window);
    clicks.set_button(0);
    clicks.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = Rc::downgrade(&editor);
    clicks.connect_pressed(move |_, _, _, _| {
        if let Some(e) = weak.upgrade() {
            e.cancel()
        }
    });
    let window = app.window.downgrade();
    let handlers = RefCell::new(Some((events, focus)));
    editor.render();
    let weak = Rc::downgrade(&editor);
    body.connect_unmap(move |_| {
        if let Some(e) = weak.upgrade() {
            e.cancel();
        }
    });
    body.connect_destroy(move |_| {
        editor.cancel();
        clicks.set_propagation_phase(gtk::PropagationPhase::None);
        if let Some(w) = window.upgrade()
            && let Some((a, b)) = handlers.take()
        {
            w.disconnect(a);
            w.disconnect(b);
        }
    });
    body.show_all();
}

impl Editor {
    fn exceptions(self: &Rc<Self>) {
        let Some(app) = self.app.upgrade() else {
            return;
        };
        let dialog = crate::prompt::Prompt::new(&app.window, "Исключения приложений");
        dialog.add_button("Готово", gtk::ResponseType::Close);
        dialog.window.set_default_size(520, 440);
        let body = &dialog.body;
        body.set_spacing(10);
        body.set_border_width(16);
        let input = gtk::Entry::new();
        input.set_placeholder_text(Some("Wayland app_id или X11 WM_CLASS"));
        body.pack_start(&input, false, false, 0);
        let action = gtk::ComboBoxText::new();
        let mut cmds = vec![];
        for b in &self.defaults {
            if b.command.global() && !cmds.contains(&b.command) {
                cmds.push(b.command);
                action.append_text(b.command.label());
            }
        }
        action.set_active(Some(0));
        body.pack_start(&action, false, false, 0);
        let add = gtk::Button::with_label("Отключить сочетания действия в приложении");
        body.pack_start(&add, false, false, 0);
        let scroll = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
        let rows = gtk::Box::new(gtk::Orientation::Vertical, 6);
        scroll.add(&rows);
        body.pack_start(&scroll, true, true, 0);
        self.exception_rows(&rows);
        let weak = Rc::downgrade(self);
        add.connect_clicked(move |_| {
            let Some(e) = weak.upgrade() else { return };
            let id = input.text().trim().to_owned();
            if id.is_empty() {
                input.grab_focus();
                return;
            }
            let Some(i) = action.active() else { return };
            let cmd = cmds[i as usize];
            let mut kb = e.profile.borrow().clone();
            let excluded = kb.exceptions.entry(id).or_default();
            if !excluded.contains(&cmd) {
                excluded.push(cmd);
                e.save(kb);
                e.exception_rows(&rows);
            }
        });
        dialog.connect_response(|d, _| d.close());
        dialog.show_all();
    }
    fn exception_rows(self: &Rc<Self>, rows: &gtk::Box) {
        for child in rows.children() {
            rows.remove(&child);
        }
        for (id, commands) in &self.profile.borrow().exceptions {
            for &cmd in commands {
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
                let name = gtk::Label::new(Some(&format!("{} · {}", id, cmd.label())));
                name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
                row.pack_start(&name, true, true, 0);
                let remove = gtk::Button::with_label("Убрать");
                row.pack_end(&remove, false, false, 0);
                let weak = Rc::downgrade(self);
                let list = rows.downgrade();
                let id = id.clone();
                remove.connect_clicked(move |_| {
                    let (Some(e), Some(list)) = (weak.upgrade(), list.upgrade()) else {
                        return;
                    };
                    let mut kb = e.profile.borrow().clone();
                    if let Some(values) = kb.exceptions.get_mut(&id) {
                        values.retain(|c| *c != cmd);
                        if values.is_empty() {
                            kb.exceptions.remove(&id);
                        }
                        e.save(kb);
                        e.exception_rows(&list);
                    }
                });
                rows.add(&row);
            }
        }
        rows.show_all();
    }
    fn cancel(&self) {
        if self.recording.take().is_some() {
            self.status.set_text(HINT);
        }
    }
    fn start(&self, b: &gtk::Button, cmd: C, old: Option<Binding>) {
        self.cancel();
        let Some(surface) = b.toplevel().and_then(|w| w.window()) else {
            return;
        };
        let Some(seat) = surface.display().default_seat() else {
            return;
        };
        if seat.grab(
            &surface,
            gdk::SeatCapabilities::KEYBOARD,
            false,
            None,
            None,
            None,
        ) != gdk::GrabStatus::Success
        {
            self.status
                .set_text("Не удалось захватить клавиатуру. Попробуйте ещё раз.");
            return;
        }
        let original = b.label().unwrap_or_default().to_string();
        b.style_context().add_class("suggested-action");
        b.set_label("Нажмите клавиши…");
        let remove = if old.is_some() {
            " · Backspace — удалить"
        } else {
            ""
        };
        self.status.set_text(&format!(
            "{} · Отпустите клавиши для сохранения · Esc — отмена{remove}",
            cmd.label()
        ));
        self.recording.replace(Some(Recording {
            button: b.clone(),
            seat,
            original,
            cmd,
            old,
            held: vec![],
            key: None,
            delete: false,
            layout_option: None,
        }));
    }
    fn key(self: &Rc<Self>, event: &gdk::EventKey) {
        use gdk::ModifierType as M;
        use gdk::keys::constants as K;
        let mut active = self.recording.borrow_mut();
        let Some(rec) = active.as_mut() else { return };
        let key = event.keyval();
        let code = event.hardware_keycode();
        if event.event_type() == gdk::EventType::KeyPress {
            if key == K::Escape {
                drop(active);
                self.cancel();
                return;
            }
            if rec.held.contains(&code) {
                return;
            }
            rec.held.push(code);
            let mask = event.state();
            let mods = Modifiers {
                ctrl: mask.contains(M::CONTROL_MASK) || matches!(key, K::Control_L | K::Control_R),
                alt: mask.contains(M::MOD1_MASK) || matches!(key, K::Alt_L | K::Alt_R),
                logo: mask.intersects(M::SUPER_MASK | M::MOD4_MASK)
                    || matches!(key, K::Super_L | K::Super_R),
                shift: mask.contains(M::SHIFT_MASK) || matches!(key, K::Shift_L | K::Shift_R),
            };
            if rec.delete {
                return;
            }
            if event.is_modifier() || matches!(key, K::Super_L | K::Super_R) {
                if rec.key.as_ref().is_some_and(|b| b.symbol != "Super_L") {
                    return;
                }
                if rec.cmd == C::NextLayout {
                    rec.layout_option = match (mods.shift, mods.ctrl, mods.alt, mods.logo) {
                        (true, true, false, false) => Some("grp:ctrl_shift_toggle"),
                        (true, false, true, false) => Some("grp:alt_shift_toggle"),
                        _ => None,
                    };
                }
                rec.key = (rec.cmd == C::Menu
                    && mods
                        == Modifiers {
                            logo: true,
                            ..Default::default()
                        })
                .then(|| binding(C::Menu, "Super_L", Modifiers::default()));
                rec.button
                    .set_label(&display_label(&binding(rec.cmd, "…", mods).label()));
                return;
            }
            if key == K::BackSpace && mods == Modifiers::default() {
                if rec.old.is_none() {
                    drop(active);
                    self.cancel();
                    return;
                }
                rec.delete = true;
                rec.button.set_label("Удалить");
                return;
            }
            rec.layout_option = None;
            let symbol = shortcuts::symbol_name(*uwu_gtk_shortcuts::base_symbol(
                &rec.button.display(),
                event,
            ));
            if mask.contains(M::MOD5_MASK)
                || !shortcuts::valid_symbol(&symbol)
                || (rec.cmd.global()
                    && !mods.ctrl
                    && !mods.alt
                    && !mods.logo
                    && key.to_unicode().is_some_and(|c| !c.is_control()))
            {
                drop(active);
                self.cancel();
                self.status.set_text(
                    "Для ввода текста нужна свободная клавиша. Добавьте Ctrl, Alt или Super.",
                );
                return;
            }
            let chosen = binding(rec.cmd, shortcuts::canonical_name(&symbol), mods);
            rec.button.set_label(&display_label(&chosen.label()));
            rec.key = Some(chosen);
        } else {
            rec.held.retain(|k| *k != code);
            if !rec.held.is_empty() {
                return;
            }
            let cmd = rec.cmd;
            let old = rec.old.clone();
            let delete = rec.delete;
            let option = rec.layout_option;
            let new = rec.key.take();
            drop(active);
            self.cancel();
            if !delete && let Some(option) = option {
                let mut kb = self.profile.borrow().clone();
                if let Some(old) = old {
                    kb.bindings.retain(|b| *b != old);
                }
                kb.set_layout_shortcut(Some(option), None);
                self.save(kb);
            } else if delete && old.is_some() {
                self.change(cmd, old, vec![], false)
            } else if !delete && let Some(b) = new {
                self.change(cmd, old, vec![b], false)
            }
        }
    }
    fn change(self: &Rc<Self>, cmd: C, old: Option<Binding>, new: Vec<Binding>, reset: bool) {
        let mut kb = self.profile.borrow().clone();
        if cmd == C::NextLayout && (reset || old.as_ref().is_some_and(|b| b.symbol.is_empty())) {
            kb.set_layout_shortcut(None, None);
        }
        let names = replace(&mut kb, cmd, old.as_ref(), new, reset);
        if names.is_empty() {
            self.save(kb);
            return;
        }
        let Some(app) = self.app.upgrade() else {
            return;
        };
        let dialog = crate::prompt::Prompt::new(&app.window, "Сочетание уже используется");
        dialog.add_button("Отмена", gtk::ResponseType::Cancel);
        dialog.set_secondary_text(Some(&format!(
            "Снять назначение с «{}» и передать его действию «{}»?",
            names.join("», «"),
            cmd.label()
        )));
        dialog.add_button("Переназначить", gtk::ResponseType::Accept);
        let weak = Rc::downgrade(self);
        dialog.connect_response(move |d, r| {
            d.close();
            if r == gtk::ResponseType::Accept
                && let Some(e) = weak.upgrade()
            {
                e.save(kb.clone());
            }
        });
        dialog.show_all();
    }
    fn save(self: &Rc<Self>, kb: Keyboard) {
        let Some(app) = self.app.upgrade() else {
            return;
        };
        let current = app.current_keyboard();
        if normalize(&app, current.clone()).ok().as_ref() != Some(&self.profile.borrow()) {
            self.status
                .set_text("Профиль изменился. Откройте страницу заново.");
            return;
        }
        let defaults = app.keyboard_defaults();
        let next = kb.clone();
        let panel = self.clone();
        app.write(
            None,
            move |p| {
                if p.keyboard.as_ref().unwrap_or(&defaults) != &current {
                    return Err(io::Error::other(
                        "Профиль изменился. Откройте страницу заново.",
                    ));
                }
                p.keyboard = Some(next);
                Ok(())
            },
            move |app| {
                panel.profile.replace(kb);
                panel.status.set_text("Сохранено");
                panel.render();
                app.refresh();
            },
        );
    }
    fn button(self: &Rc<Self>, row: &gtk::Box, cmd: C, old: Option<Binding>, label: &str) {
        let add = label == "+";
        let b = gtk::Button::with_label(&if add {
            "+".to_string()
        } else {
            display_label(label)
        });
        b.style_context()
            .add_class(if add { "utility" } else { "binding" });
        let action = if old.is_some() {
            "Изменить сочетание"
        } else {
            "Добавить сочетание"
        };
        b.set_tooltip_text(Some(&format!("{action} · {}", cmd.label())));
        b.set_valign(gtk::Align::Center);
        if !add {
            let icon =
                gtk::Image::from_icon_name(Some("document-edit-symbolic"), gtk::IconSize::Menu);
            icon.set_margin_start(6);
            b.set_image(Some(&icon));
            b.set_image_position(gtk::PositionType::Right);
            b.set_always_show_image(true);
        }
        let weak = Rc::downgrade(self);
        b.connect_clicked(move |b| {
            if let Some(e) = weak.upgrade() {
                e.start(b, cmd, old.clone())
            }
        });
        row.pack_start(&b, false, false, 0);
    }
    fn render(self: &Rc<Self>) {
        self.cancel();
        for child in self.list.children() {
            self.list.remove(&child);
        }
        let kb = self.profile.borrow();
        let norm = |s: &str| s.to_lowercase().replace(' ', "");
        let query = norm(&self.search.text());
        let mut seen = vec![];
        for (index, title) in GROUPS.iter().enumerate() {
            let mut first = true;
            for cmd in self
                .defaults
                .iter()
                .chain(&kb.bindings)
                .map(|b| b.command)
                .filter(|c| group(*c) == index)
            {
                if seen.contains(&cmd) {
                    continue;
                }
                seen.push(cmd);
                let keys = kb
                    .bindings
                    .iter()
                    .filter(|b| b.command == cmd)
                    .cloned()
                    .collect::<Vec<_>>();
                let factory = self
                    .defaults
                    .iter()
                    .filter(|b| b.command == cmd)
                    .cloned()
                    .collect::<Vec<_>>();
                let preset = if cmd == C::NextLayout {
                    kb.layout_shortcut_preset()
                } else {
                    None
                };
                if !norm(title).contains(&query)
                    && !norm(cmd.label()).contains(&query)
                    && !keys.iter().chain(&factory).any(|b| {
                        norm(&b.label()).contains(&query)
                            || norm(&display_label(&b.label())).contains(&query)
                    })
                {
                    continue;
                }
                if first {
                    let header = gtk::Label::new(Some(title));
                    header.set_xalign(0.);
                    header.set_margin_top(12);
                    header.style_context().add_class("heading");
                    self.list.add(&header);
                    first = false;
                }
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                row.style_context().add_class("shortcut-row");
                let name = gtk::Label::new(Some(cmd.label()));
                name.set_xalign(0.);
                name.set_line_wrap(true);
                name.set_line_wrap_mode(gtk::pango::WrapMode::WordChar);
                name.set_max_width_chars(32);
                name.set_tooltip_text(Some(cmd.label()));
                row.pack_start(&name, true, true, 0);
                let column = gtk::Box::new(gtk::Orientation::Vertical, 4);
                row.pack_start(&column, false, false, 0);
                for key in &keys {
                    self.button(&column, cmd, Some(key.clone()), &key.label());
                }
                if let Some(preset) = preset {
                    let label = match preset {
                        Preset::CtrlShift => "Ctrl+Shift",
                        Preset::AltShift => "Alt+Shift",
                        Preset::SuperSpace => "Super+Space",
                    };
                    self.button(
                        &column,
                        cmd,
                        Some(binding(cmd, "", Modifiers::default())),
                        label,
                    );
                } else if keys.is_empty() {
                    self.button(&column, cmd, None, "Назначить");
                }
                if !keys.is_empty() || preset.is_some() {
                    self.button(&row, cmd, None, "+");
                }
                if keys != factory || preset.is_some() {
                    let b = gtk::Button::from_icon_name(
                        Some("edit-undo-symbolic"),
                        gtk::IconSize::Menu,
                    );
                    b.set_valign(gtk::Align::Center);
                    b.style_context().add_class("utility");
                    b.set_tooltip_text(Some("Вернуть стандартные сочетания"));
                    let weak = Rc::downgrade(self);
                    b.connect_clicked(move |_| {
                        if let Some(e) = weak.upgrade() {
                            e.change(cmd, None, factory.clone(), true)
                        }
                    });
                    row.pack_start(&b, false, false, 0);
                }
                self.list.add(&row);
            }
        }
        if self.list.children().is_empty() {
            self.list.add(&gtk::Label::new(Some("Ничего не найдено")));
        }
        self.list.show_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires GTK display"]
    fn inline_recording_smoke() {
        gtk::init().unwrap();
        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        let editor = Rc::new(Editor {
            app: Weak::new(),
            list: gtk::Box::new(gtk::Orientation::Vertical, 6),
            search: gtk::SearchEntry::new(),
            status: gtk::Label::new(None),
            defaults: defaults(),
            profile: RefCell::new(profile()),
            recording: RefCell::new(None),
        });
        window.add(&editor.list);
        editor.search.set_text("Super + E");
        editor.render();
        window.show_all();
        let rows = editor.list.children();
        assert_eq!(rows.len(), 2);
        let row = rows[1].downcast_ref::<gtk::Box>().unwrap();
        let column = row.children()[1].clone().downcast::<gtk::Box>().unwrap();
        let button = column.children()[0]
            .clone()
            .downcast::<gtk::Button>()
            .unwrap();
        assert_eq!(button.label().as_deref(), Some("Super + E"));
        button.emit_clicked();
        assert_eq!(
            button.label().as_deref(),
            Some("Нажмите клавиши…"),
            "{}",
            editor.status.text()
        );
        editor.cancel();
        assert_eq!(button.label().as_deref(), Some("Super + E"));
        window.close();
    }

    fn profile() -> Keyboard {
        let mut kb = Keyboard::session_defaults();
        kb.set_layout_shortcut(Some(uwu_preferences::DEFAULT_LAYOUT_SHORTCUT), None);
        registry(kb, |_| None).unwrap()
    }
    #[test]
    fn both_capture_keys_and_layout_are_editable() {
        let mut kb = profile();
        assert_eq!(kb.bindings, defaults());
        let keys = kb
            .bindings
            .iter()
            .filter(|b| b.command == C::Capture)
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(keys.len(), 2);
        for key in keys {
            replace(&mut kb, C::Capture, Some(&key), vec![], false);
        }
        replace(&mut kb, C::NextLayout, None, vec![], true);
        kb.apply_default_layout_shortcut();
        assert!(kb.layout_shortcut_preset().is_none());
        assert!(kb.legacy_screenshot_shortcut().is_none());
        assert!(
            !kb.bindings
                .iter()
                .any(|binding| binding.command == C::Capture)
        );
        assert!(kb.validate().is_ok());
    }
    #[test]
    fn conflict_transfer_and_reset_keep_other_aliases() {
        let mut kb = profile();
        let old = kb
            .bindings
            .iter()
            .find(|b| b.command == C::OpenFiles)
            .unwrap()
            .clone();
        let mut new = kb
            .bindings
            .iter()
            .find(|b| b.command == C::Capture)
            .unwrap()
            .clone();
        new.command = C::OpenFiles;
        assert_eq!(
            replace(&mut kb, C::OpenFiles, Some(&old), vec![new], false),
            [C::Capture.label()]
        );
        assert_eq!(
            kb.bindings
                .iter()
                .filter(|b| b.command == C::Capture)
                .count(),
            1
        );
        assert!(kb.validate().is_ok());
        replace(&mut kb, C::OpenFiles, None, vec![old.clone()], true);
        assert!(kb.bindings.contains(&old));
        assert!(kb.validate().is_ok());
    }
    #[test]
    fn custom_layout_and_capture_survive_conversion() {
        let mut kb = Keyboard::session_defaults();
        let mut key = kb.screenshot_shortcut();
        key.symbol = None;
        key.keycode = 72;
        kb.set_layout_shortcut(None, Some(key));
        let kb = registry(kb, |code| (code == 72).then(|| "F6".into())).unwrap();
        assert!(
            kb.bindings
                .iter()
                .any(|b| b.command == C::NextLayout && b.symbol == "F6")
        );
        assert!(kb == registry(kb.clone(), |_| None).unwrap());
    }
}
