use std::{cell::Cell, collections::HashSet, path::PathBuf, rc::Rc};
use uwu_preferences::LayoutShortcutPreset;

use crate::{
    shell::{
        Action,
        dock::{self, App},
        panel::PanelLayout,
        tray::{Effect, Item},
    },
    system::indicators::Click,
    wayland::Session,
};
use smithay::{
    backend::input::{
        AbsolutePositionEvent, Axis, ButtonState, Event, InputBackend, InputEvent, KeyState,
        KeyboardKeyEvent, Keycode, PointerAxisEvent, PointerButtonEvent, PointerMotionEvent,
    },
    input::{
        keyboard::{FilterResult, Keysym, ModifiersState},
        pointer::{AxisFrame, ButtonEvent, MotionEvent},
    },
    output::Output,
    utils::{Logical, Point, SERIAL_COUNTER, Size},
};

fn shell_hit(
    state: &Session,
    layout: &PanelLayout,
    position: Point<f64, Logical>,
    size: Size<i32, Logical>,
) -> Option<crate::shell::Action> {
    (state.shell_visible() && !state.shell.dock.context_contains(size, position))
        .then(|| state.shell.hit(layout, position, size))
        .flatten()
}

fn is_desktop_file_target(
    state: &Session,
    layout: &PanelLayout,
    size: Size<i32, Logical>,
    position: Point<f64, Logical>,
) -> bool {
    shell_hit(state, layout, position, size).is_none()
        && state.shell.dock.hit(size, position, false).is_none()
        && state.window_under(position).is_none()
}

fn dock_file_target(
    state: &Session,
    size: Size<i32, Logical>,
    position: Point<f64, Logical>,
) -> Option<dock::FileDropTarget> {
    (state.shell_visible()
        && !state.shell.open
        && state.shell.tray.open.is_none()
        && !state.shell.screenshot.open)
        .then(|| state.shell.dock.file_drop_target(size, position))
        .flatten()
}

fn effect(state: &mut Session, result: Effect) {
    match result {
        Effect::None => {}
        Effect::Layout(layout) => {
            state.change_layout(Some(layout));
            state.close_tray();
        }
        Effect::AppMenu(id, entry, submenu) => {
            if submenu {
                state.indicator_click(id, Click::Submenu(entry), 0, 0);
            } else {
                state.indicator_click(id, Click::Select(entry), 0, 0);
                state.close_tray();
            }
        }
        Effect::NetworkEditor => {
            state.launcher.launch(
                &state.socket,
                std::ffi::OsStr::new("nm-connection-editor"),
                &[],
            );
            state.close_tray();
        }
        Effect::System(operation) => state.tray_operation(operation),
    }
}

fn dispatch_action(
    state: &mut Session,
    action: Action,
    layout: &PanelLayout,
    size: Size<i32, Logical>,
    position: Option<Point<f64, Logical>>,
) {
    let popup = || layout.tray_rect();
    let took_focus = state.shell.open || state.shell.tray.open.is_some();
    match action {
        Action::System(command) => {
            use uwu_preferences::shortcuts::Command as C;
            let mapped = match command {
                C::Capture => Some(Action::Screenshot),
                C::Lock => Some(Action::LockSession),
                C::WindowMenu => {
                    if let Some(id) = state.front_window_id() {
                        state.shell.dock.open_window_menu(id, size);
                        state.dirty = true;
                    }
                    return;
                }
                C::Sleep => {
                    dispatch_action(
                        state,
                        Action::System(C::SessionMenu),
                        layout,
                        size,
                        position,
                    );
                    state
                        .shell
                        .menu
                        .choose_power(crate::system::session_power::PowerAction::Suspend);
                    return;
                }
                C::Devices => Some(Action::TrayToggle(Item::Bluetooth)),
                C::Catalog | C::FindApps | C::SessionMenu => {
                    state.close_tray();
                    state.shell.open = true;
                    state.shell.menu.reset();
                    state.shell.menu.open_catalog();
                    Some(if command == C::SessionMenu {
                        Action::MenuSession
                    } else {
                        Action::MenuSearch
                    })
                }
                c if c.dock_index().or(c.launch_index()).is_some() => {
                    let index = c.dock_index().or(c.launch_index()).unwrap();
                    if let Some(app) = state.shell.dock.pinned_app(index) {
                        if let Some(id) = state
                            .shell
                            .dock
                            .preferred(&app)
                            .filter(|_| c.dock_index().is_some())
                        {
                            state.show_dock_window(id);
                        } else {
                            launch_dock_app(state, app);
                        }
                    }
                    return;
                }
                C::Menu => Some(Action::Toggle),
                C::Minimize => Some(Action::WindowMinimize),
                C::Maximize => Some(Action::WindowMaximize),
                C::Fullscreen => Some(Action::WindowFullscreen),
                C::Rename => Some(Action::DesktopFiles(dock::DesktopFileAction::Rename)),
                C::Trash => Some(Action::DesktopFiles(dock::DesktopFileAction::Trash)),
                C::Properties => Some(Action::DesktopFiles(dock::DesktopFileAction::Properties)),
                C::Copy => Some(Action::DesktopCopy(false)),
                C::Cut => Some(Action::DesktopCopy(true)),
                C::Paste => Some(Action::DesktopPaste),
                C::SelectAll => {
                    // This command is desktop-scoped; the keyboard handler
                    // never routes a focused application's Ctrl+A here.
                    state.dirty |= state.shell.dock.select_desktop_page(size);
                    return;
                }
                C::ContextMenu => Some(Action::DesktopMenu),
                C::Tray => Some(Action::TrayToggle(
                    state.shell.tray.open.unwrap_or(Item::Calendar),
                )),
                _ => None,
            };
            if let Some(mapped) = mapped {
                dispatch_action(state, mapped, layout, size, position);
            } else {
                state.system_shortcut(command);
            }
        }
        Action::Indicator(id) => {
            state.close_tray();
            state.shell.open = false;
            if let Some(position) = position {
                state.indicator_click(id, Click::Activate, position.x as i32, position.y as i32);
            }
        }
        Action::IndicatorPage => {
            state.shell.indicators.advance(layout, size.w, 1);
            state.close_tray();
        }
        Action::TrayToggle(item) => {
            state.shell.open = false;
            state.toggle_tray(item);
        }
        Action::TrayClose => state.close_tray(),
        Action::TrayMonth(delta) => state.shell.tray.month_by(delta),
        Action::TrayRow(index) => {
            let volume = position.and_then(|position| {
                let rect = state.shell.tray.rect(popup()?, size);
                state.shell.tray.slider_value(
                    index,
                    position.x - f64::from(rect.loc.x),
                    rect.size.w,
                )
            });
            let result = state.shell.tray.activate(index, volume);
            effect(state, result);
        }
        Action::TrayFocus(delta) | Action::TrayScroll(delta) => {
            if let Some(bar) = popup() {
                let tray = &mut state.shell.tray;
                let available = tray.available(tray.rect(bar, size));
                if matches!(action, Action::TrayFocus(_)) {
                    tray.move_focus(delta, available);
                } else {
                    tray.scroll(delta, available);
                }
            }
        }
        Action::TrayPassword(character) => state.shell.tray.password_key(character),
        Action::TrayCancel => state.shell.tray.cancel_password(),
        Action::TraySubmit => {
            let result = state.shell.tray.submit();
            effect(state, result);
        }
        Action::TrayFan(delta) => {
            let result = state.shell.tray.adjust_fan(delta);
            effect(state, result);
        }
        Action::TrayVolume(delta) => {
            let result = state.shell.tray.set_volume(delta);
            effect(state, result);
        }
        Action::LayoutCycle => state.change_layout(None),
        Action::Ignore => return,
        Action::DockDismiss => {}
        Action::DesktopName(dock::NameKey::Copy | dock::NameKey::Cut) => {
            if let Some(text) = state.shell.dock.desktop.selected_name_text() {
                state.copy_name_text(text);
                if action == Action::DesktopName(dock::NameKey::Cut) {
                    state
                        .shell
                        .dock
                        .name_key(dock::NameKey::Delete(true, false), size);
                }
            }
        }
        Action::DesktopName(dock::NameKey::Paste) => state.paste_name_text(),
        Action::DesktopName(key) => state.shell.dock.name_key(key, size),
        Action::DesktopMenu => {
            state
                .shell
                .dock
                .open_keyboard_context(size, position.unwrap_or((16., 48.).into()));
        }
        Action::ContextStep(step) => state.shell.dock.focus_context(step),
        Action::ContextDirection(open) => state.shell.dock.context_direction(open),
        Action::ContextActivate => {
            state.shell.dock.focus_context_default();
            let position = state.shell.dock.context_position().or(position);
            if let Some(row) = state.shell.dock.focused_context()
                && let Some(command) = state.shell.dock.context_command(row)
            {
                dock_command(state, command, layout, size, position.unwrap_or_default());
            }
        }
        Action::DesktopCopy(cut) => {
            let files = state.shell.dock.selected_desktop_files();
            if !files.is_empty() {
                state.copy_desktop_files(&files, cut);
            }
        }
        Action::DesktopPaste => {
            let selected = state.shell.dock.selected_desktop_files();
            let folder = selected
                .first()
                .filter(|file| selected.len() == 1 && file.directory)
                .map(|file| file.path.clone());
            state.paste_desktop_files(folder);
        }
        Action::DesktopFiles(operation) => {
            let files = state.shell.dock.selected_desktop_files();
            if !files.is_empty()
                && (operation != dock::DesktopFileAction::Rename || files.len() == 1)
            {
                dock_command(
                    state,
                    dock::Command::DesktopFiles(files, operation),
                    layout,
                    size,
                    position.unwrap_or_default(),
                );
            }
        }
        Action::WindowMinimize => state.window_shortcut(None),
        Action::WindowMaximize => {
            state.window_shortcut(Some(crate::wayland::windows::Mode::Maximized))
        }
        Action::WindowFullscreen => {
            state.window_shortcut(Some(crate::wayland::windows::Mode::Fullscreen))
        }
        Action::MenuCategories
        | Action::MenuBrowse
        | Action::MenuCategory(_)
        | Action::MenuSession
        | Action::PowerCancel => {
            use crate::shell::MenuView as View;
            let menu = &mut state.shell.menu;
            menu.view = match action {
                Action::MenuCategory(category) => View::Applications(category),
                Action::MenuSession | Action::PowerCancel => View::Session,
                _ => View::Categories,
            };
            menu.query.clear();
            menu.refresh();
            menu.focused = Some(menu.back());
        }
        Action::LockSession => {
            state.begin_native_lock();
        }
        Action::PowerChoose(action) => state.shell.menu.choose_power(action),
        Action::PowerConfirm(action) => crate::system::session_power::execute(state, action),
        Action::MenuPage(step) => {
            state.shell.menu.page(step);
        }
        Action::MenuSearch => state.shell.menu.focused = Some(Action::MenuSearch),
        Action::MenuTab(reverse) => state.shell.menu.tab(reverse),
        Action::MenuNavigate(dx, dy) => state.shell.menu.navigate(dx, dy),
        Action::MenuReset | Action::MenuHome => {
            state.shell.menu.reset();
            state.shell.menu.refresh();
            state.shell.menu.focused = Some(Action::MenuSearch);
        }
        Action::MenuClear | Action::MenuBack => {
            let menu = &mut state.shell.menu;
            menu.query.clear();
            menu.refresh();
            menu.focused = Some(Action::MenuSearch);
        }
        Action::MenuType(character) => {
            if !state.shell.menu.session_screen() && state.shell.menu.query.chars().count() < 64 {
                state.shell.menu.query.push(character);
                state.shell.menu.refresh();
                state.shell.menu.focused = Some(Action::MenuSearch);
            }
        }
        Action::MenuBackspace => {
            let menu = &mut state.shell.menu;
            if menu.query.pop().is_some() {
                menu.refresh();
                menu.focused = Some(Action::MenuSearch);
            }
        }
        Action::Toggle => {
            state.close_tray();
            state.shell.open = !state.shell.open;
            state.shell.menu.reset();
            if state.shell.open {
                state.shell.menu.open_catalog();
                state.shell.menu.focused = Some(Action::MenuSearch);
            }
        }
        Action::Close => state.shell.open = false,
        Action::Launch
            if state.shell.menu.query.is_empty()
                && state.shell.menu.view == crate::shell::MenuView::Home
                && state.shell.has_launch_command() =>
        {
            state.shell.launch(&mut state.launcher, &state.socket, None);
            state.shell.open = false;
        }
        Action::Screenshot => state.open_screenshot_preserving_context(),
        Action::Launch | Action::LaunchApp(_) | Action::LaunchPin(_) => {
            let app = match action {
                Action::LaunchApp(index) | Action::LaunchPin(index) => Some(index),
                _ => state.shell.menu.entries().next().map(|(index, _)| index),
            };
            if let Some(app) = app.and_then(|index| state.shell.menu.application(index)) {
                if app.id == uwu_screenshot::DESKTOP_ID {
                    state.open_screenshot();
                } else {
                    let id = app.id.clone();
                    if state.open_application(&id) {
                        return;
                    }
                }
                state.shell.open = false;
            }
        }
    }
    state.dirty = true;
    let takes_focus = state.shell.open || state.shell.tray.open.is_some();
    if took_focus != takes_focus {
        if takes_focus {
            state.shell.dock.reset_pointer();
        }
        let focus = (!takes_focus).then(|| state.front_window()).flatten();
        state.focus(focus);
    }
}

fn launch_dock_app(state: &mut Session, app: App) {
    if let Some(
        id @ (crate::system::launch::SETTINGS_APP_ID | crate::system::launch::MONITOR_APP_ID),
    ) = app.session_id()
        && state.restore_application(id, None)
    {
        return;
    }
    state.dirty |= state.shell.dock.begin_launch_bounce(&app);
    match app {
        App::Builtin(index) => state
            .shell
            .launch(&mut state.launcher, &state.socket, Some(index)),
        App::Desktop(id) if id == uwu_screenshot::DESKTOP_ID => state.open_screenshot(),
        App::Desktop(id) => {
            state.open_application(&id);
        }
        App::File(entry) => state.launcher.open_entry(&state.socket, &entry),
        App::Volume(volume) => state
            .launcher
            .removable_volume(&state.socket, &volume.key, false),
    }
}

fn dock_action(
    state: &mut Session,
    hit: dock::Hit,
    layout: &PanelLayout,
    size: Size<i32, Logical>,
    position: Point<f64, Logical>,
) {
    use dock::{Hit, Item};
    match hit {
        Hit::Item(Item::Menu) => {
            dispatch_action(state, Action::Toggle, layout, size, Some(position))
        }
        Hit::Item(Item::Window(id)) | Hit::Preview(id) => {
            let minimize = matches!(hit, Hit::Item(_))
                && state.shell.dock.behavior().click_minimizes
                && state.shell.dock.is_active(id);
            state.shell.dock.reset_pointer();
            if minimize {
                state.minimize_dock_window(id);
            } else {
                state.show_dock_window(id);
            }
        }
        Hit::Item(item @ (Item::Pin(_) | Item::Group(_))) => {
            if state.shell.open {
                dispatch_action(state, Action::Close, layout, size, Some(position));
            }
            let app = match &item {
                Item::Pin(app) | Item::Group(app) => app,
                _ => unreachable!(),
            };
            if state.shell.dock.behavior().group_click_preview
                && state.shell.dock.window_count(app) > 1
                && state.shell.dock.open_group(item.clone(), size)
            {
                state.dirty = true;
                return;
            }
            if let Some(id) = state.shell.dock.preferred(app) {
                let minimize =
                    state.shell.dock.behavior().click_minimizes && state.shell.dock.is_active(id);
                state.shell.dock.reset_pointer();
                if minimize {
                    state.minimize_dock_window(id);
                } else {
                    state.show_dock_window(id);
                }
            } else {
                launch_dock_app(state, app.clone());
            }
        }
        Hit::Item(Item::Trash) => {
            if state.shell.open {
                dispatch_action(state, Action::Close, layout, size, Some(position));
            }
            state
                .launcher
                .launch_files(&state.socket, Some("trash:///".as_ref()));
        }
        Hit::Desktop(_) => {}
        Hit::PreviewClose(id) => state.close_dock_window(id),
        Hit::Context(row) => {
            let position = state.shell.dock.context_position().unwrap_or(position);
            if let Some(command) = state.shell.dock.context_command(row) {
                dock_command(state, command, layout, size, position);
            }
        }
        Hit::Body => {}
    }
    state.dirty = true;
}

fn dock_command(
    state: &mut Session,
    command: dock::Command,
    layout: &PanelLayout,
    size: Size<i32, Logical>,
    position: Point<f64, Logical>,
) {
    use dock::Command;
    match command {
        Command::NewWindow(app) => launch_dock_app(state, app),
        Command::Trash => state
            .launcher
            .launch_files(&state.socket, Some("trash:///".as_ref())),
        Command::EmptyTrash => state.launcher.launch_builtin(
            &state.socket,
            crate::system::launch::FILES_PROGRAM,
            &[
                "trash:///".into(),
                "--selection".into(),
                "empty-trash".into(),
            ],
        ),
        Command::Menu => dispatch_action(state, Action::Toggle, layout, size, Some(position)),
        Command::MinimizeWindows(item) => {
            for id in state.shell.dock.window_ids(&item) {
                state.minimize_dock_window(id);
            }
        }
        Command::CloseWindows(item, _) => {
            for id in state.shell.dock.window_ids(&item) {
                state.close_dock_window(id);
            }
        }
        Command::OpenDesktop(app) => launch_dock_app(state, app),
        Command::EjectVolume(key) => state.launcher.removable_volume(&state.socket, &key, true),
        command @ (Command::CreateDesktopFolder
        | Command::CreateDesktopDocument
        | Command::CreateDesktopFile) => {
            if let Some(directory) = crate::system::desktop::directory() {
                use uwu_file_names::Kind;
                let kind = match command {
                    Command::CreateDesktopFolder => Kind::Folder,
                    Command::CreateDesktopDocument => Kind::Document,
                    _ => Kind::File,
                };
                match kind.reserve(&gio::File::for_path(&directory)) {
                    Ok((_, name)) => {
                        let entry = crate::system::desktop::Entry {
                            path: directory.join(name),
                            directory: kind == Kind::Folder,
                        };
                        state.focus(None);
                        state
                            .shell
                            .dock
                            .edit_desktop_name(entry, Some(kind), position);
                    }
                    Err(error) => state
                        .shell
                        .dock
                        .desktop
                        .show_name_error(position.to_i32_round(), &error),
                }
            }
        }
        Command::CopyDesktop(files) => state.copy_desktop_files(&files, false),
        Command::CutDesktop(files) => state.copy_desktop_files(&files, true),
        Command::PasteDesktop(directory) => state.paste_desktop_files(directory),
        Command::OpenTerminal(directory) => {
            let directory = directory.unwrap_or_else(|| {
                crate::system::desktop::directory().unwrap_or_else(|| PathBuf::from("/"))
            });
            state.launcher.launch_terminal(&state.socket, &directory);
        }
        Command::DesktopSettings => {
            state.restore_application(crate::system::launch::SETTINGS_APP_ID, None);
            state.launcher.launch_builtin(
                &state.socket,
                crate::system::launch::SETTINGS_PROGRAM,
                &["--desktop".into()],
            );
        }
        Command::DesktopFiles(files, dock::DesktopFileAction::Rename) => {
            if let [entry] = files.as_slice() {
                state.focus(None);
                state
                    .shell
                    .dock
                    .edit_desktop_name(entry.clone(), None, position);
            }
        }
        Command::DesktopFiles(files, operation) => {
            if let Some(directory) = crate::system::desktop::directory() {
                let operation = match operation {
                    dock::DesktopFileAction::OpenWith => "open-with",
                    dock::DesktopFileAction::Move => "move",
                    dock::DesktopFileAction::Archive => "archive",
                    dock::DesktopFileAction::Send => "send",
                    dock::DesktopFileAction::Favorite => "favorite",
                    dock::DesktopFileAction::Properties => "properties",
                    dock::DesktopFileAction::Rename => unreachable!(),
                    dock::DesktopFileAction::Trash => "trash",
                };
                state
                    .launcher
                    .launch_file_selection(&state.socket, &directory, &files, operation);
            }
        }
        Command::Pin(_) | Command::Remove(_) | Command::Separator | Command::CreateMenu => {}
    }
}

fn modifier_layout_binding(symbol: Keysym, command: uwu_preferences::shortcuts::Command) -> bool {
    use uwu_preferences::shortcuts::Command::{NextLayout, PreviousLayout};
    matches!(command, NextLayout | PreviousLayout) && symbol.is_modifier_key()
}

fn global_binding_allowed(
    command: uwu_preferences::shortcuts::Command,
    editing_name: bool,
) -> bool {
    use uwu_preferences::shortcuts::Command::{NextLayout, PreviousLayout};
    command.global() && (!editing_name || matches!(command, NextLayout | PreviousLayout))
}

fn completes_layout_chord(
    preset: Option<LayoutShortcutPreset>,
    symbol: Keysym,
    modifiers: &ModifiersState,
) -> bool {
    if !modifiers.shift || modifiers.logo {
        return false;
    }
    let shift = matches!(symbol, Keysym::Shift_L | Keysym::Shift_R);
    match preset {
        Some(LayoutShortcutPreset::AltShift) => {
            modifiers.alt
                && !modifiers.ctrl
                && (shift || matches!(symbol, Keysym::Alt_L | Keysym::Alt_R))
        }
        Some(LayoutShortcutPreset::CtrlShift) => {
            modifiers.ctrl
                && !modifiers.alt
                && (shift || matches!(symbol, Keysym::Control_L | Keysym::Control_R))
        }
        _ => false,
    }
}

#[derive(Default)]
struct LayoutChord {
    pressed_keys: HashSet<Keycode>,
    pending: Option<LayoutShortcutPreset>,
}

impl LayoutChord {
    fn clear(&mut self) {
        self.pressed_keys.clear();
        self.pending = None;
    }

    fn update(
        &mut self,
        key: Keycode,
        pressed: bool,
        preset: Option<LayoutShortcutPreset>,
        completes_chord: bool,
    ) -> bool {
        if pressed {
            if self.pressed_keys.insert(key) {
                self.pending = preset.filter(|_| completes_chord && self.pressed_keys.len() == 2);
            }
            false
        } else {
            self.pressed_keys.remove(&key)
                && self
                    .pending
                    .take()
                    .is_some_and(|pending| Some(pending) == preset)
        }
    }
}

fn name_key_for_symbol(
    symbol: Keysym,
    latin: Keysym,
    modifiers: &smithay::input::keyboard::ModifiersState,
) -> Option<dock::NameKey> {
    use dock::{NameKey as K, NameMovement as M};
    let extra = modifiers.iso_level3_shift || modifiers.iso_level5_shift;
    let ctrl = modifiers.ctrl && !modifiers.alt && !modifiers.logo && !extra;
    let shift = modifiers.shift;
    if modifiers.logo || (modifiers.alt && !extra) {
        return None;
    }
    let key = match symbol {
        Keysym::Return | Keysym::KP_Enter => K::Accept,
        Keysym::Escape => K::Cancel,
        Keysym::Left | Keysym::KP_Left => K::Move(if ctrl { M::WordLeft } else { M::Left }, shift),
        Keysym::Right | Keysym::KP_Right => {
            K::Move(if ctrl { M::WordRight } else { M::Right }, shift)
        }
        Keysym::Up | Keysym::KP_Up => K::Move(M::Up, shift),
        Keysym::Down | Keysym::KP_Down => K::Move(M::Down, shift),
        Keysym::Home | Keysym::KP_Home => K::Move(M::Start, shift),
        Keysym::End | Keysym::KP_End => K::Move(M::End, shift),
        Keysym::BackSpace => K::Delete(true, ctrl),
        Keysym::Delete | Keysym::KP_Delete if shift && !ctrl => K::Cut,
        Keysym::Delete | Keysym::KP_Delete => K::Delete(false, ctrl),
        Keysym::Insert | Keysym::KP_Insert if shift => K::Paste,
        Keysym::Insert | Keysym::KP_Insert if ctrl => K::Copy,
        _ if ctrl => match latin {
            Keysym::a | Keysym::A => K::SelectAll,
            Keysym::c | Keysym::C => K::Copy,
            Keysym::x | Keysym::X => K::Cut,
            Keysym::v | Keysym::V => K::Paste,
            _ => return None,
        },
        _ if !modifiers.ctrl => K::Insert(symbol.key_char().filter(|ch| !ch.is_control())?),
        _ => return None,
    };
    Some(key)
}

#[derive(Default)]
struct KeyRepeat {
    active: Option<ActiveKeyRepeat>,
}

struct ActiveKeyRepeat {
    key: Keycode,
    alive: Rc<Cell<bool>>,
    handle: smithay::reexports::calloop::LoopHandle<'static, Session>,
    token: smithay::reexports::calloop::RegistrationToken,
}

impl KeyRepeat {
    fn cancel(&mut self) {
        if let Some(active) = self.active.take()
            && active.alive.replace(false)
        {
            active.handle.remove(active.token);
        }
    }

    fn is_key(&self, key: Keycode) -> bool {
        self.active.as_ref().is_some_and(|active| active.key == key)
    }

    fn start_level(
        &mut self,
        state: &mut Session,
        key: Keycode,
        command: uwu_preferences::shortcuts::Command,
    ) {
        use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
        self.cancel();
        let (delay, interval) = state.key_repeat_timing();
        if interval.is_zero() {
            return;
        }
        let interval = interval.max(std::time::Duration::from_millis(65));
        let active = Rc::new(Cell::new(true));
        let alive = active.clone();
        let handle = state.loop_handle();
        if let Ok(token) = handle.insert_source(Timer::from_duration(delay), move |_, _, state| {
            if !alive.get() || state.lock.locked() || state.sleep.quiescing() {
                alive.set(false);
                return TimeoutAction::Drop;
            }
            if !state.levels.repeat(command) {
                alive.set(false);
                return TimeoutAction::Drop;
            }
            TimeoutAction::ToDuration(interval)
        }) {
            self.active = Some(ActiveKeyRepeat {
                key,
                alive: active,
                handle,
                token,
            });
        }
    }

    fn start(&mut self, state: &mut Session, output: &Output, key: Keycode) {
        use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
        self.cancel();
        let Some(id) = state.shell.dock.desktop.name_editor_id() else {
            return;
        };
        let (delay, interval) = state.key_repeat_timing();
        if interval.is_zero() {
            return;
        }
        let Some(keyboard) = state.seat.get_keyboard() else {
            return;
        };
        let repeats = keyboard.with_xkb_state(state, |context| {
            let xkb = context.xkb().lock().unwrap();
            // Do not schedule repeat for keys disabled by the active XKB map.
            unsafe { xkb.keymap().key_repeats(key) }
        });
        if !repeats {
            return;
        }
        let active = Rc::new(Cell::new(true));
        let alive = active.clone();
        let output = output.clone();
        let handle = state.loop_handle();
        if let Ok(token) = handle.insert_source(Timer::from_duration(delay), move |_, _, state| {
            let stop = || {
                alive.set(false);
                TimeoutAction::Drop
            };
            if !alive.get()
                || state.lock.locked()
                || state.sleep.quiescing()
                || state.shell.dock.desktop.name_editor_id() != Some(id)
                || state.shell.open
                || state.shell.tray.open.is_some()
            {
                return stop();
            }
            let Some(keyboard) = state.seat.get_keyboard() else {
                return stop();
            };
            if keyboard.current_focus().is_some() || keyboard.is_grabbed() {
                return stop();
            }
            let Some(size) = state.space.output_geometry(&output).map(|rect| rect.size) else {
                return stop();
            };
            let modifiers = keyboard.modifier_state();
            let symbol = keyboard.with_xkb_state(state, |context| {
                let xkb = context.xkb().lock().unwrap();
                // The XKB state is used only while its owning guard is held.
                unsafe { xkb.state().key_get_one_sym(key) }
            });
            if let Some(command) =
                name_key_for_symbol(symbol, symbol, &modifiers).filter(|key| key.repeatable())
            {
                let before = state.shell.dock.desktop.name_editor_stamp();
                state.shell.dock.name_key(command, size);
                state.dirty |= before != state.shell.dock.desktop.name_editor_stamp();
            }
            TimeoutAction::ToDuration(interval)
        }) {
            self.active = Some(ActiveKeyRepeat {
                key,
                alive: active,
                handle,
                token,
            });
        }
    }
}

#[derive(Default)]
pub(super) struct Captures {
    button_captured: bool,
    dock_pressed: Option<dock::Hit>,
    dock_secondary: bool,
    indicator_button: Option<(u32, u64)>,
    name_button_captured: bool,
    name_click: Option<(u64, Point<f64, Logical>, u32)>,
    key_repeat: KeyRepeat,
    pending_super: Option<Keycode>,
    captured_keys: HashSet<Keycode>,
    screenshot_buttons: HashSet<u32>,
    notification_buttons: HashSet<u32>,
    notification_pressed: Option<crate::system::notifications::Hit>,
    layout_chord: LayoutChord,
}

impl Captures {
    pub fn clear_pointer(&mut self) {
        self.button_captured = false;
        self.dock_pressed = None;
        self.dock_secondary = false;
        self.indicator_button = None;
        self.name_button_captured = false;
        self.name_click = None;
        self.key_repeat.cancel();
        self.screenshot_buttons.clear();
        self.notification_buttons.clear();
        self.notification_pressed = None;
    }

    pub fn clear_layout_chord(&mut self) {
        self.key_repeat.cancel();
        self.layout_chord.clear();
        self.pending_super = None;
    }
}

fn clamp_to_outputs(state: &Session, target: Point<f64, Logical>) -> Point<f64, Logical> {
    let mut nearest = target;
    let mut best = f64::INFINITY;
    for output in state.space.outputs() {
        let Some(rect) = state.space.output_geometry(output) else {
            continue;
        };
        if rect.size.is_empty() {
            continue;
        }
        let x = target.x.clamp(
            f64::from(rect.loc.x),
            f64::from(rect.loc.x + rect.size.w - 1),
        );
        let y = target.y.clamp(
            f64::from(rect.loc.y),
            f64::from(rect.loc.y + rect.size.h - 1),
        );
        if x == target.x && y == target.y {
            return target;
        }
        let distance = (x - target.x).powi(2) + (y - target.y).powi(2);
        if distance < best {
            nearest = (x, y).into();
            best = distance;
        }
    }
    nearest
}

fn switch_vt(state: &mut Session, symbol: Keysym) -> bool {
    let first = Keysym::XF86_Switch_VT_1.raw();
    let last = Keysym::XF86_Switch_VT_12.raw();
    if (first..=last).contains(&symbol.raw())
        && let Some(switch) = &mut state.switch_vt
    {
        switch((symbol.raw() - first + 1) as i32);
        return true;
    }
    false
}

/// Keep VT switching available while a native display is not ready. Never
/// forward keys to a client when the normal output/input route is absent.
pub(super) fn vt_only<B: InputBackend>(state: &mut Session, event: InputEvent<B>) {
    let InputEvent::Keyboard { event } = event else {
        return;
    };
    let Some(keyboard) = state.seat.get_keyboard() else {
        return;
    };
    let pressed = event.state() == KeyState::Pressed;
    keyboard.input(
        state,
        event.key_code(),
        event.state(),
        SERIAL_COUNTER.next_serial(),
        event.time_msec(),
        |state, _, handle| {
            if pressed {
                switch_vt(state, handle.modified_sym());
            }
            FilterResult::Intercept(())
        },
    );
}

// No normal shell/client input is routed while locked.
fn locked_input<B: InputBackend>(
    state: &mut Session,
    output: &Output,
    event: InputEvent<B>,
    captures: &mut Captures,
) {
    state.maintain_lock();
    let serial = SERIAL_COUNTER.next_serial();
    match event {
        InputEvent::Keyboard { event } => {
            let Some(keyboard) = state.seat.get_keyboard() else {
                return;
            };
            let pressed = event.state() == KeyState::Pressed;
            let key = event.key_code();
            if pressed {
                captures.captured_keys.insert(key);
            } else {
                captures.captured_keys.remove(&key);
            }
            let mut action = None;
            // Smithay TRACE includes the actual keysym; suppress this dispatch even
            // if RUST_LOG explicitly enables tracing for keyboard input.
            let mut switch_on_release = false;
            tracing::dispatcher::with_default(&tracing::Dispatch::none(), || {
                keyboard.input(
                    state,
                    key,
                    event.state(),
                    serial,
                    event.time_msec(),
                    |state, modifiers, handle| {
                        let symbol = handle.modified_sym();
                        let extra = modifiers.iso_level3_shift || modifiers.iso_level5_shift;
                        switch_on_release = captures.layout_chord.update(
                            key,
                            pressed,
                            state.layout_shortcut_preset,
                            pressed
                                && !extra
                                && completes_layout_chord(
                                    state.layout_shortcut_preset,
                                    symbol,
                                    modifiers,
                                ),
                        );
                        if pressed && !switch_vt(state, symbol) && state.lock.protected() {
                            action = match symbol {
                                Keysym::Return | Keysym::KP_Enter => Some((0, None)),
                                Keysym::Escape => Some((1, None)),
                                Keysym::BackSpace => Some((2, None)),
                                Keysym::Tab | Keysym::ISO_Left_Tab
                                    if !modifiers.ctrl && !modifiers.alt && !modifiers.logo =>
                                {
                                    Some((5, None))
                                }
                                Keysym::space
                                    if modifiers.logo && !modifiers.ctrl && !modifiers.alt =>
                                {
                                    Some((3, None))
                                }
                                Keysym::space
                                    if state.lock_view.focus
                                        == crate::shell::session_lock::Focus::Unlock
                                        && !modifiers.ctrl
                                        && !modifiers.alt
                                        && !modifiers.logo =>
                                {
                                    Some((0, None))
                                }
                                _ if !modifiers.ctrl
                                    && !modifiers.logo
                                    && (!modifiers.alt || extra) =>
                                {
                                    symbol
                                        .key_char()
                                        .filter(|ch| !ch.is_control())
                                        .map(|ch| (4, Some(ch)))
                                }
                                _ => None,
                            };
                        }
                        FilterResult::Intercept(())
                    },
                );
            });
            if switch_on_release {
                state.change_layout(None);
                state.lock_focus_password();
            }
            match action {
                Some((0, _)) => state.submit_lock_auth(),
                Some((1, _)) => state.lock_edit(None, true),
                Some((2, _)) => state.lock_edit(None, false),
                Some((3, _)) => {
                    state.change_layout(None);
                    state.lock_focus_password();
                }
                Some((4, ch)) => state.lock_edit(ch, false),
                Some((5, _)) => state.lock_tab(),
                _ => {}
            }
            state.sync_layout();
            state.sync_lock_caps();
        }
        event @ (InputEvent::PointerMotionAbsolute { .. } | InputEvent::PointerMotion { .. }) => {
            let Some(pointer) = state.seat.get_pointer() else {
                return;
            };
            let Some(geometry) = state.space.output_geometry(output) else {
                return;
            };
            let (target, time) = match event {
                InputEvent::PointerMotionAbsolute { event } => (
                    event.position_transformed(geometry.size) + geometry.loc.to_f64(),
                    event.time_msec(),
                ),
                InputEvent::PointerMotion { event } => (
                    pointer.current_location() + event.delta(),
                    event.time_msec(),
                ),
                _ => unreachable!(),
            };
            let position = clamp_to_outputs(state, target);
            if position != pointer.current_location() {
                state.invalidate_cursor_motion(pointer.current_location(), position);
                pointer.motion(
                    state,
                    None,
                    &MotionEvent {
                        location: position,
                        serial,
                        time,
                    },
                );
                pointer.frame(state);
            }
        }
        InputEvent::PointerButton { event } if event.button_code() == 0x110 => {
            let Some(pointer) = state.seat.get_pointer() else {
                return;
            };
            let pos = pointer.current_location();
            use crate::shell::session_lock as ui;
            let (mut button, mut field, mut layout) = (false, false, false);
            for rect in state
                .space
                .outputs()
                .filter_map(|out| state.space.output_geometry(out))
            {
                let p = pos - rect.loc.to_f64();
                button |= ui::unlock_hit(rect.size.w, rect.size.h, p.x, p.y);
                field |= ui::password_hit(rect.size.w, rect.size.h, p.x, p.y);
                layout |= ui::layout_hit(rect.size.w, rect.size.h, p.x, p.y);
            }
            if event.state() == ButtonState::Pressed {
                let protected = state.lock.protected();
                let down = protected && button && state.lock_view.button_enabled();
                let layout_down = protected && layout;
                if state.native_lock.button_down != down
                    || state.native_lock.layout_down != layout_down
                {
                    state.native_lock.button_down = down;
                    state.native_lock.layout_down = layout_down;
                    state.dirty = true;
                }
                if protected && field {
                    state.lock_focus_password();
                }
            } else {
                let down = std::mem::take(&mut state.native_lock.button_down);
                let layout_down = std::mem::take(&mut state.native_lock.layout_down);
                if down || layout_down {
                    state.dirty = true;
                }
                if state.lock.protected() {
                    if down && button && state.lock_view.button_enabled() {
                        state.submit_lock_auth();
                    } else if layout_down && layout {
                        state.change_layout(None);
                        state.lock_focus_password();
                    }
                }
            }
        }
        _ => {}
    }
}

pub(super) fn input<B: InputBackend>(
    state: &mut Session,
    output: &Output,
    layout: &PanelLayout,
    event: InputEvent<B>,
    captures: &mut Captures,
) {
    state.idle.activity();
    if state.lock.locked() {
        captures.pending_super = None;
        captures.key_repeat.cancel();
        locked_input(state, output, event, captures);
        return;
    }
    let Captures {
        button_captured,
        dock_pressed,
        dock_secondary,
        indicator_button,
        name_button_captured,
        name_click,
        key_repeat,
        pending_super,
        captured_keys,
        screenshot_buttons,
        notification_buttons,
        notification_pressed,
        layout_chord,
    } = captures;
    let pointer = state.seat.get_pointer().expect("session pointer");
    let serial = SERIAL_COUNTER.next_serial();
    let size = state
        .space
        .output_geometry(output)
        .map_or_else(Default::default, |rect| rect.size);
    match event {
        InputEvent::Keyboard { event } => {
            let mut toggle_menu = false;
            let mut layout_command = None;
            let open = state.shell.open;
            let keyboard = state.seat.get_keyboard().expect("session keyboard");
            let key = event.key_code();
            let pressed = event.state() == KeyState::Pressed;
            if (pressed && !key_repeat.is_key(key)) || (!pressed && key_repeat.is_key(key)) {
                key_repeat.cancel();
            }
            let mut switch_on_release = false;
            let result = keyboard.input(
                state,
                key,
                event.state(),
                serial,
                event.time_msec(),
                |state, modifiers, handle| {
                    let symbol = handle.modified_sym();
                    if pressed && switch_vt(state, symbol) {
                        captured_keys.insert(key);
                        return FilterResult::Intercept(None);
                    }
                    let inhibited = keyboard.current_focus().and_then(|surface| state.seat.keyboard_shortcuts_inhibitor_for_surface(surface.surface())).is_some_and(|inhibitor| inhibitor.is_active());
                    if pressed || inhibited { *pending_super = None; }
                    if !pressed && *pending_super == Some(key) {
                        *pending_super = None;
                        toggle_menu = true;
                    }
                    let extra_level = modifiers.iso_level3_shift || modifiers.iso_level5_shift;
                    let active = uwu_preferences::Modifiers {
                        shift: modifiers.shift, ctrl: modifiers.ctrl,
                        alt: modifiers.alt, logo: modifiers.logo,
                    };
                    let shortcut_symbol = if pressed {
                        handle.raw_latin_sym_or_raw_current_sym().unwrap_or(symbol)
                    } else {
                        symbol
                    };
                    let binding = if pressed { state.system_binding(shortcut_symbol, active) } else { None };
                    if pressed && !extra_level && !inhibited && binding == Some(uwu_preferences::shortcuts::Command::Lock) && state.sleep.native_backend {
                        captured_keys.insert(key);
                        return FilterResult::Intercept(Some(Action::LockSession));
                    }
                    if pressed && !extra_level && !inhibited
                        && (binding == Some(uwu_preferences::shortcuts::Command::Capture) || (!state.excluded_commands.contains(&uwu_preferences::shortcuts::Command::Capture) && state.matches_screenshot_shortcut(key.raw(), shortcut_symbol.raw(), active)))
                    {
                        layout_chord.clear();
                        let first_press = captured_keys.insert(key);
                        return FilterResult::Intercept(first_press.then_some(Action::Screenshot));
                    }
                    // Overlay navigation must also work while the client menu
                    // keeps its grab. Never forward a captured key release.
                    if pressed && !captured_keys.contains(&key)
                        && state.shell.screenshot.key(symbol, modifiers.shift, binding.filter(|_| !extra_level), size)
                    {
                        if !state.shell.screenshot.open {
                            state.restore_screenshot_focus();
                        }
                        layout_chord.clear();
                        captured_keys.insert(key);
                        state.dirty = true;
                        return FilterResult::Intercept(None);
                    }
                    use smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitorSeat;
                    if state.popup_grab_active() || inhibited {
                        layout_chord.clear();
                        return if !pressed && captured_keys.remove(&key) {
                            FilterResult::Intercept(None)
                        } else {
                            FilterResult::Forward
                        };
                    }
                    let held_before = layout_chord.pressed_keys.len();
                    switch_on_release = layout_chord.update(
                        key,
                        pressed,
                        state.layout_shortcut_preset,
                        pressed && !extra_level && completes_layout_chord(state.layout_shortcut_preset, symbol, modifiers),
                    );
                    if !pressed {
                        return if captured_keys.remove(&key) {
                            FilterResult::Intercept(None)
                        } else {
                            FilterResult::Forward
                        };
                    }
                    if state.keyboard_move(symbol, modifiers.shift) {
                        captured_keys.insert(key);
                        return FilterResult::Intercept(None);
                    }
                    if captured_keys.contains(&key) && !state.shell.dock.desktop.editing_name() {
                        return FilterResult::Intercept(None);
                    }
                    if matches!(symbol, Keysym::Super_L | Keysym::Super_R) && !active.ctrl && !active.shift && !active.alt && !extra_level {
                        if state.system_binding(Keysym::Super_L, Default::default()) == Some(uwu_preferences::shortcuts::Command::Menu) {
                            *pending_super = Some(key);
                        }
                        return FilterResult::Forward;
                    }
                    if !extra_level
                        && let Some(command) = binding
                            .filter(|command| global_binding_allowed(*command, state.shell.dock.desktop.editing_name()))
                        {
                            // Changing the XKB group publishes held modifiers to the client.
                            // Forward both edges so the client also sees them clear.
                            if modifier_layout_binding(shortcut_symbol, command) {
                                if layout_chord.pressed_keys.len() > held_before {
                                    layout_command = Some(command);
                                }
                                return FilterResult::Forward;
                            }
                            let first_press = captured_keys.insert(key);
                            return FilterResult::Intercept(first_press.then_some(Action::System(command)));
                        }
                    let tray = &state.shell.tray;
                    let desktop = keyboard.current_focus().is_none()
                        && !open
                        && tray.open.is_none()
                        && !pointer.is_grabbed();
                    let ctrl = modifiers.ctrl && !modifiers.alt && !modifiers.logo && !extra_level;
                    let clipboard_symbol = if ctrl { shortcut_symbol } else { symbol };
                    if state.shell.dock.desktop.dismiss_name_error() {
                        state.dirty = true;
                    }
                    let copy_or_paste = ctrl && matches!(clipboard_symbol, Keysym::c | Keysym::v);
                    if copy_or_paste && (!desktop || (modifiers.shift && !state.shell.dock.desktop.editing_name())) {
                        return FilterResult::Forward;
                    }
                    let switch_by_key = !extra_level
                        && (state.layout_shortcut.as_ref().is_some_and(|shortcut| {
                            shortcut
                                .symbol
                                .as_ref()
                                .map_or(u32::from(shortcut.keycode) == key.raw(), |name| {
                                    smithay::input::keyboard::xkb::keysym_get_name(shortcut_symbol).eq_ignore_ascii_case(name)
                                })
                                && shortcut.modifiers
                                    == (uwu_preferences::Modifiers {
                                        shift: modifiers.shift,
                                        ctrl: modifiers.ctrl,
                                        alt: modifiers.alt,
                                        logo: modifiers.logo,
                                    })
                        }) || (state.layout_shortcut_preset == Some(LayoutShortcutPreset::SuperSpace)
                            && symbol == Keysym::space
                            && modifiers.logo
                            && !modifiers.shift
                            && !modifiers.ctrl
                            && !modifiers.alt));
                    if !copy_or_paste && switch_by_key {
                        let first_press = captured_keys.insert(key);
                        return FilterResult::Intercept(first_press.then_some(Action::LayoutCycle));
                    }
                    if desktop && state.shell.dock.desktop.editing_name() {
                        if captured_keys.contains(&key) { return FilterResult::Intercept(None); }
                        if let Some(command) = name_key_for_symbol(symbol, clipboard_symbol, modifiers) {
                            captured_keys.insert(key);
                            return FilterResult::Intercept(Some(Action::DesktopName(command)));
                        }
                        return FilterResult::Forward;
                    }
                    if desktop
                        && let Some(command) = binding
                            .filter(|command| command.desktop())
                    {
                        captured_keys.insert(key);
                        return FilterResult::Intercept(Some(Action::System(command)));
                    }
                    let context = state.shell.dock.context_open() && !open && tray.open.is_none();
                    let plain = !modifiers.ctrl && !modifiers.alt && !modifiers.logo;
                    let action = match symbol {
                        Keysym::Up if context => Action::ContextStep(-1),
                        Keysym::Down if context => Action::ContextStep(1),
                        Keysym::Tab | Keysym::ISO_Left_Tab if context => {
                            Action::ContextStep(if modifiers.shift { -1 } else { 1 })
                        }
                        Keysym::Left if context => Action::ContextDirection(false),
                        Keysym::Right if context => Action::ContextDirection(true),
                        Keysym::Return | Keysym::space if context && plain => {
                            Action::ContextActivate
                        }
                        Keysym::Escape if tray.password_open() => Action::TrayCancel,
                        Keysym::Escape if tray.open.is_some() => Action::TrayClose,
                        Keysym::Return if tray.password_open() && tray.focused.is_none() => {
                            Action::TraySubmit
                        }
                        Keysym::BackSpace if tray.password_open() => Action::TrayPassword(None),
                        Keysym::Tab | Keysym::ISO_Left_Tab if tray.open.is_some() => {
                            Action::TrayFocus(if modifiers.shift { -1 } else { 1 })
                        }
                        Keysym::Up if tray.open.is_some() => Action::TrayFocus(-1),
                        Keysym::Down if tray.open.is_some() => Action::TrayFocus(1),
                        Keysym::Left | Keysym::Right if modifiers.ctrl && tray.open.is_some() => {
                            layout.adjacent_item(tray.open, symbol == Keysym::Left)
                                .map_or(Action::TrayClose, Action::TrayToggle)
                        }
                        Keysym::Left if tray.open == Some(Item::Cooling) => Action::TrayFan(-5),
                        Keysym::Right if tray.open == Some(Item::Cooling) => Action::TrayFan(5),
                        Keysym::Left if tray.open == Some(Item::Calendar) => Action::TrayMonth(-1),
                        Keysym::Right if tray.open == Some(Item::Calendar) => Action::TrayMonth(1),
                        Keysym::Left if tray.open == Some(Item::Sound) => Action::TrayVolume(-5),
                        Keysym::Right if tray.open == Some(Item::Sound) => Action::TrayVolume(5),
                        Keysym::Return | Keysym::space
                            if tray.focused.is_some()
                                && (!tray.password_open() || symbol == Keysym::Return) =>
                        {
                            Action::TrayRow(tray.focused.unwrap())
                        }
                        symbol
                            if tray.password_open()
                                && !modifiers.ctrl
                                && !modifiers.alt
                                && !modifiers.logo =>
                        {
                            match symbol
                                .key_char()
                                .filter(|character| !character.is_control())
                            {
                                Some(character) => Action::TrayPassword(Some(character)),
                                None => return FilterResult::Forward,
                            }
                        }
                        Keysym::Escape if state.desktop_drag_icon().is_some() => {
                            pointer.motion(
                                state,
                                None,
                                &MotionEvent {
                                    location: pointer.current_location(),
                                    serial,
                                    time: event.time_msec(),
                                },
                            );
                            pointer.button(
                                state,
                                &ButtonEvent {
                                    button: 0x110,
                                    state: ButtonState::Released,
                                    serial,
                                    time: event.time_msec(),
                                },
                            );
                            pointer.frame(state);
                            state.shell.dock.cancel_drag();
                            *dock_pressed = None;
                            *button_captured = true;
                            Action::DockDismiss
                        }
                        Keysym::Escape if state.shell.dock.finish_desktop_band(true) => {
                            Action::DockDismiss
                        }
                        Keysym::Escape if state.shell.dock.cancel_drag() => {
                            *dock_pressed = None;
                            state.shell.menu.pressed = None;
                            Action::DockDismiss
                        }
                        Keysym::Escape if state.shell.dock.close_context() => Action::DockDismiss,
                        Keysym::Escape
                            if open
                                && matches!(
                                    state.shell.menu.view,
                                    crate::shell::MenuView::Power(_)
                                ) =>
                        {
                            Action::PowerCancel
                        }
                        Keysym::Escape if open && (!state.shell.menu.query.is_empty() || state.shell.menu.view != crate::shell::MenuView::Home) => state.shell.menu.back(),
                        Keysym::Up if open => Action::MenuNavigate(0, -1),
                        Keysym::Down if open => Action::MenuNavigate(0, 1),
                        Keysym::Left if open => Action::MenuNavigate(-1, 0),
                        Keysym::Right if open => Action::MenuNavigate(1, 0),
                        Keysym::Escape if open => Action::Close,
                        Keysym::Page_Up if open => Action::MenuPage(-1),
                        Keysym::Page_Down if open => Action::MenuPage(1),
                        Keysym::Tab | Keysym::ISO_Left_Tab if open => {
                            Action::MenuTab(modifiers.shift)
                        }
                        Keysym::Return if open => state
                            .shell
                            .menu
                            .focused
                            .filter(|action| *action != Action::MenuSearch)
                            .unwrap_or(Action::Launch),
                        Keysym::space
                            if open && state.shell.menu.focused == Some(Action::Toggle) =>
                        {
                            Action::Toggle
                        }
                        Keysym::BackSpace if open => Action::MenuBackspace,
                        symbol if open && !modifiers.ctrl && !modifiers.alt && !modifiers.logo => {
                            match symbol
                                .key_char()
                                .filter(|character| !character.is_control())
                            {
                                Some(character) => Action::MenuType(character),
                                None => return FilterResult::Forward,
                            }
                        }
                        Keysym::Escape
                            if keyboard.current_focus().is_none()
                                && state.shell.dock.clear_desktop_selection() =>
                        {
                            Action::DockDismiss
                        }
                        _ => return FilterResult::Forward,
                    };
                    captured_keys.insert(key);
                    FilterResult::Intercept(Some(action))
                },
            );
            if toggle_menu {
                dispatch_action(state, Action::Toggle, layout, size, None);
            }
            if let Some(command) = layout_command {
                state.system_shortcut(command);
            } else if pressed && result.is_none() {
                state.record_popup_input(serial, keyboard.current_focus().map(Into::into));
            }
            if switch_on_release {
                state.change_layout(None);
            }
            if let Some(Some(command)) = result {
                if let Action::System(action) = command
                    && crate::system::levels::repeatable(action)
                {
                    key_repeat.start_level(state, key, action);
                }
                if let Action::DesktopName(name_key) = command {
                    if name_key.repeatable() {
                        key_repeat.start(state, output, key);
                    } else {
                        key_repeat.cancel();
                    }
                }
                dispatch_action(
                    state,
                    command,
                    layout,
                    size,
                    Some(pointer.current_location()),
                );
            }
            state.dirty |= state
                .shell
                .dock
                .set_drag_grid_snap(size, keyboard.modifier_state().shift);
            state.sync_layout();
        }
        event @ (InputEvent::PointerMotionAbsolute { .. } | InputEvent::PointerMotion { .. }) => {
            let Some(geometry) = state.space.output_geometry(output) else {
                return;
            };
            let (position, time) = match event {
                InputEvent::PointerMotionAbsolute { event } => (
                    event.position_transformed(geometry.size) + geometry.loc.to_f64(),
                    event.time_msec(),
                ),
                InputEvent::PointerMotion { event } => {
                    let target = pointer.current_location() + event.delta();
                    (clamp_to_outputs(state, target), event.time_msec())
                }
                _ => unreachable!(),
            };
            state.invalidate_cursor_motion(pointer.current_location(), position);
            if *name_button_captured {
                state.dirty |= state
                    .shell
                    .dock
                    .desktop
                    .drag_name_editor(geometry.size, position);
                pointer.motion(
                    state,
                    None,
                    &MotionEvent {
                        location: position,
                        serial,
                        time,
                    },
                );
                pointer.frame(state);
                return;
            }
            if let Some(primary) = state
                .space
                .outputs()
                .next()
                .and_then(|output| state.space.output_geometry(output))
            {
                let local = position - primary.loc.to_f64();
                if state
                    .shell
                    .update_panel_visibility(layout, primary.size, Some(local))
                {
                    state.dirty = true;
                }
            }
            let popup_focus = (!state.shell.dock.context_contains(geometry.size, position)
                || state.popup_grab_active())
            .then(|| state.popup_surface_under(position))
            .flatten();
            let editor_hit = state
                .shell
                .dock
                .desktop
                .name_editor_hit(geometry.size, position)
                && state.shell_visible();
            let notice_hit = (popup_focus.is_none()
                && !editor_hit
                && !state.shell.dock.context_contains(geometry.size, position)
                && !pointer.is_grabbed()
                && !*button_captured
                && !state.popup_grab_active()
                && !state.shell.screenshot.open
                && !state.window_interaction_active()
                && !state.shell.dock.dragging()
                && !state.shell.dock.desktop_band_active())
            .then(|| state.shell.notification_view.hit(geometry, position))
            .flatten();
            if let Some(center) = &state.notifications {
                center.hover(notice_hit);
            }
            if notice_hit.is_some() {
                pointer.motion(
                    state,
                    None,
                    &MotionEvent {
                        location: position,
                        serial,
                        time,
                    },
                );
                pointer.frame(state);
                return;
            }
            let shot_pos = position.to_i32_round();
            if state.shell.screenshot.open {
                state.dirty |= state.shell.screenshot.motion(shot_pos, geometry.size);
                if state
                    .shell
                    .screenshot
                    .blocks_pointer(shot_pos, geometry.size)
                {
                    pointer.motion(
                        state,
                        None,
                        &MotionEvent {
                            location: position,
                            serial,
                            time,
                        },
                    );
                    pointer.frame(state);
                    return;
                }
            }
            if state.popup_grab_active() || (!pointer.is_grabbed() && popup_focus.is_some()) {
                let focus = popup_focus.or_else(|| {
                    shell_hit(state, layout, position, geometry.size)
                        .is_none()
                        .then(|| state.surface_under(position))
                        .flatten()
                });
                state.dirty |= state
                    .shell
                    .dock
                    .suspend_pointer_over_overlay(geometry.size, position);
                pointer.motion(
                    state,
                    focus,
                    &MotionEvent {
                        location: position,
                        serial,
                        time,
                    },
                );
                pointer.frame(state);
                return;
            }
            if editor_hit
                && !state.shell.dock.context_contains(geometry.size, position)
                && !pointer.is_grabbed()
            {
                state.dirty |= state
                    .shell
                    .dock
                    .suspend_pointer_over_overlay(geometry.size, position);
                pointer.motion(
                    state,
                    None,
                    &MotionEvent {
                        location: position,
                        serial,
                        time,
                    },
                );
                pointer.frame(state);
                return;
            }
            state.dirty |= position != pointer.current_location()
                && (state.client_drag_icon().is_some() || state.desktop_drag_icon().is_some());
            if state.desktop_file_drop_pending() || state.window_motion(position) {
                pointer.motion(
                    state,
                    None,
                    &MotionEvent {
                        location: position,
                        serial,
                        time,
                    },
                );
                pointer.frame(state);
                return;
            }
            if state.shell.dock.desktop_band_active() {
                state.dirty |= state
                    .shell
                    .dock
                    .update_desktop_band(geometry.size, position);
                pointer.motion(
                    state,
                    None,
                    &MotionEvent {
                        location: position,
                        serial,
                        time,
                    },
                );
                pointer.frame(state);
                return;
            }
            let hit = (!pointer.is_grabbed())
                .then(|| shell_hit(state, layout, position, geometry.size))
                .flatten();
            if let Some(Action::TrayRow(index)) = state.shell.menu.pressed
                && state.shell.tray.open == Some(Item::Cooling)
                && let Some(bar) = layout.tray_rect()
            {
                let rect = state.shell.tray.rect(bar, geometry.size);
                state.dirty |= state.shell.tray.preview_fan(
                    index,
                    position.x - f64::from(rect.loc.x),
                    rect.size.w,
                );
            }
            let file_drag = state.has_incoming_file_drag() || state.desktop_drag_icon().is_some();
            let dock_enabled = state.shell_visible()
                && (!pointer.is_grabbed() || file_drag)
                && state.shell.tray.open.is_none()
                && matches!(hit, None | Some(Action::Close));
            let allow_preview = !state.shell.open && !file_drag;
            let surface = if matches!(hit, None | Some(Action::Close)) {
                state.surface_under(position)
            } else {
                None
            };
            let outgoing = state.desktop_drag_icon().is_some();
            let desktop = surface.is_none()
                && (dock_enabled
                    || (outgoing
                        && is_desktop_file_target(state, layout, geometry.size, position)));
            let (on_dock, dock_changed) = state.shell.dock.motion(
                geometry.size,
                position,
                dock_enabled,
                allow_preview,
                desktop,
            );
            state.dirty |= dock_changed;
            // Keep the grab and the original drop target. Hover never launches or minimizes.
            if on_dock
                && !state.shell.open
                && (file_drag
                    || (state.shell.dock.dragging()
                        && matches!(
                            dock_pressed.as_ref(),
                            Some(dock::Hit::Desktop(App::File(_)))
                        )))
                && let Some(id) = state.shell.dock.hovered_window()
                && !state.shell.dock.is_active(id)
            {
                state.show_dock_window(id);
            }
            let motion = MotionEvent {
                location: position,
                serial,
                time,
            };
            if surface.is_some()
                && hit.is_none()
                && !on_dock
                && !outgoing
                && state.shell.dock.dragging()
                && let Some(dock::Hit::Desktop(App::File(file))) = dock_pressed.as_ref()
                && state.start_desktop_file_drag(file, &motion)
            {
                *button_captured = false;
                state.dirty = true;
            }
            let hovered = hit.filter(|action| {
                !matches!(action, Action::Ignore | Action::Close | Action::TrayClose)
            });
            if state.shell.dock.dragging() {
                state.shell.menu.pressed = None;
            }
            if state.shell.menu.hovered != hovered {
                state.shell.menu.hovered = hovered;
                state.dirty = true;
            }
            let focus = if hit.is_some()
                || on_dock
                || (state.shell.dock.dragging() && !pointer.is_grabbed())
            {
                None
            } else {
                surface
            };
            let dock_target = state
                .has_incoming_file_drag()
                .then(|| dock_file_target(state, geometry.size, position))
                .flatten();
            let desktop_target = state.has_incoming_file_drag()
                && focus.is_none()
                && dock_target.is_none()
                && is_desktop_file_target(state, layout, geometry.size, position);
            pointer.motion(
                state,
                if dock_target.is_some() { None } else { focus },
                &motion,
            );
            state.update_file_target(desktop_target, dock_target.as_ref());
            pointer.frame(state);
        }
        InputEvent::PointerButton { event } => {
            *pending_super = None;
            if event.state() == ButtonState::Released
                && notification_buttons.remove(&event.button_code())
            {
                if event.button_code() == 0x110 {
                    let armed = notification_pressed.take();
                    let hit = state.space.output_geometry(output).and_then(|viewport| {
                        state
                            .shell
                            .notification_view
                            .hit(viewport, pointer.current_location())
                    });
                    if let Some(hit) = armed.filter(|armed| Some(*armed) == hit)
                        && !state.shell.screenshot.open
                        && !state.popup_grab_active()
                        && let Some(center) = &state.notifications
                    {
                        use crate::system::notifications::InternalAction;
                        match center.activate(hit) {
                            Some(InternalAction::Open(path)) => state.launcher.launch(
                                &state.socket,
                                "xdg-open".as_ref(),
                                &[path.into()],
                            ),
                            Some(InternalAction::Folder(path)) => {
                                if let Some(parent) = path.parent() {
                                    state.launcher.launch_builtin(
                                        &state.socket,
                                        crate::system::launch::FILES_PROGRAM,
                                        &[
                                            parent.as_os_str().to_owned(),
                                            "--selection".into(),
                                            "show".into(),
                                            path.into(),
                                        ],
                                    );
                                }
                            }
                            None => {}
                        }
                    }
                }
                return;
            }
            let pressed = event.state() == ButtonState::Pressed;
            let left_button = event.button_code() == 0x110;
            let position = pointer.current_location();
            if state.shell.dock.dragging() {
                let shift = state
                    .seat
                    .get_keyboard()
                    .is_some_and(|keyboard| keyboard.modifier_state().shift);
                state.dirty |= state.shell.dock.set_drag_grid_snap(size, shift);
            }
            let shot_pos = position.to_i32_round();
            let shot = &mut state.shell.screenshot;
            if (pressed && shot.blocks_pointer(shot_pos, size))
                || (!pressed && screenshot_buttons.remove(&event.button_code()))
            {
                if pressed {
                    screenshot_buttons.insert(event.button_code());
                }
                if left_button && shot.open {
                    shot.click(shot_pos, size, pressed);
                    if !shot.open {
                        state.restore_screenshot_focus();
                    }
                    state.dirty = true;
                }
                return;
            }
            let popup_focus = (!state.shell.dock.context_contains(size, position)
                || state.popup_grab_active())
            .then(|| state.popup_surface_under(position))
            .flatten();
            if state.popup_grab_active() || (!pointer.is_grabbed() && popup_focus.is_some()) {
                if popup_focus.is_some() {
                    pointer.motion(
                        state,
                        popup_focus,
                        &MotionEvent {
                            location: position,
                            serial,
                            time: event.time_msec(),
                        },
                    );
                }
                if event.state() == ButtonState::Pressed {
                    state.record_popup_input(serial, pointer.current_focus());
                }
                pointer.button(
                    state,
                    &ButtonEvent {
                        button: event.button_code(),
                        state: event.state(),
                        serial,
                        time: event.time_msec(),
                    },
                );
                pointer.frame(state);
                state.dirty = true;
                return;
            }
            if state.desktop_file_drop_pending() {
                return;
            }
            if pressed
                && !pointer.is_grabbed()
                && !*button_captured
                && !state.shell.dock.context_contains(size, position)
                && !state.shell.dock.desktop.name_editor_hit(size, position)
                && !state.shell.screenshot.open
                && !state.window_interaction_active()
                && !state.shell.dock.dragging()
                && !state.shell.dock.desktop_band_active()
                && let Some(hit) = state
                    .space
                    .output_geometry(output)
                    .and_then(|viewport| state.shell.notification_view.hit(viewport, position))
            {
                notification_buttons.insert(event.button_code());
                if left_button {
                    *notification_pressed = Some(hit);
                }
                pointer.motion(
                    state,
                    None,
                    &MotionEvent {
                        location: position,
                        serial,
                        time: event.time_msec(),
                    },
                );
                pointer.frame(state);
                return;
            }
            if left_button && !pressed && std::mem::take(name_button_captured) {
                return;
            }
            if pressed {
                state.dirty |= state.shell.dock.desktop.dismiss_name_error();
                if left_button
                    && state.shell.dock.desktop.editing_name()
                    && state.shell_visible()
                    && !state.shell.dock.context_contains(size, position)
                    && state.shell.dock.desktop.click_name_editor(
                        size,
                        position,
                        state
                            .seat
                            .get_keyboard()
                            .is_some_and(|keyboard| keyboard.modifier_state().shift),
                    )
                {
                    key_repeat.cancel();
                    if let Some(id) = state.shell.dock.desktop.name_editor_id() {
                        let double = name_click.take().is_some_and(|(previous, point, time)| {
                            previous == id
                                && event.time_msec().wrapping_sub(time) <= 400
                                && (position.x - point.x).abs() <= 5.
                                && (position.y - point.y).abs() <= 5.
                        });
                        if double {
                            state.shell.dock.desktop.select_name_word();
                        } else {
                            *name_click = Some((id, position, event.time_msec()));
                        }
                    }
                    *name_button_captured = true;
                    state.dirty = true;
                    return;
                }
                if state.shell.dock.desktop.editing_name() {
                    *name_click = None;
                    key_repeat.cancel();
                    state.shell.dock.name_key(dock::NameKey::Accept, size);
                    state.dirty = true;
                }
            }
            if left_button && !pressed && state.x11_titlebar_release(position) {
                return;
            }
            if let Some(forward) = state.window_button(event.button_code(), !pressed) {
                if forward {
                    pointer.button(
                        state,
                        &ButtonEvent {
                            button: event.button_code(),
                            state: event.state(),
                            serial,
                            time: event.time_msec(),
                        },
                    );
                    pointer.frame(state);
                }
                return;
            }
            if state.shell.dock.desktop_band_active() {
                if left_button && !pressed {
                    state.shell.dock.update_desktop_band(size, position);
                    state.dirty |= state.shell.dock.finish_desktop_band(false);
                    *button_captured = false;
                }
                return;
            }
            if left_button && !pressed && state.desktop_drag_icon().is_some() {
                let source = dock_pressed.take();
                if let Some(target) = dock_file_target(state, size, position) {
                    state.drop_outgoing_on_dock(target);
                    state.shell.dock.cancel_drag();
                } else if is_desktop_file_target(state, layout, size, position) {
                    state.shell.dock.motion(size, position, false, false, true);
                    if let Some(dock::Hit::Desktop(App::File(source))) = source
                        && let Some(folder) = state.shell.dock.desktop_folder_at(size, position)
                        && !state.shell.dock.desktop_group_contains_folder(&folder)
                    {
                        state.move_desktop_selection(&source, folder);
                        state.shell.dock.cancel_drag();
                    } else {
                        state.shell.dock.finish_drag();
                    }
                } else {
                    state.shell.dock.cancel_drag();
                }
                pointer.button(
                    state,
                    &ButtonEvent {
                        button: event.button_code(),
                        state: event.state(),
                        serial,
                        time: event.time_msec(),
                    },
                );
                pointer.frame(state);
                state.dirty = true;
                return;
            }
            let hit = shell_hit(state, layout, position, size);
            if left_button
                && !pressed
                && state.has_incoming_file_drag()
                && let Some(target) = dock_file_target(state, size, position)
                && state.receive_dock_file_drop(
                    ButtonEvent {
                        button: event.button_code(),
                        state: event.state(),
                        serial,
                        time: event.time_msec(),
                    },
                    target,
                )
            {
                return;
            }
            if left_button
                && !pressed
                && state.has_incoming_file_drag()
                && is_desktop_file_target(state, layout, size, position)
                && state.receive_desktop_file_drop(
                    ButtonEvent {
                        button: event.button_code(),
                        state: event.state(),
                        serial,
                        time: event.time_msec(),
                    },
                    state.shell.dock.desktop_folder_at(size, position),
                )
            {
                return;
            }
            let mut dock_hit = (!pointer.is_grabbed()
                && state.shell.tray.open.is_none()
                && matches!(hit, None | Some(Action::Close)))
            .then(|| state.shell.dock.hit(size, position, !state.shell.open))
            .flatten();
            let over_desktop = !pointer.is_grabbed()
                && matches!(hit, None | Some(Action::Close))
                && state.window_under(position).is_none();
            if dock_hit.is_none() && over_desktop && !state.shell.open {
                dock_hit = state.shell.dock.desktop_hit(size, position);
            }
            if pressed
                && left_button
                && (!over_desktop || hit.is_some() || dock_hit.is_some())
                && !matches!(
                    &dock_hit,
                    Some(dock::Hit::Desktop(_) | dock::Hit::Context(_))
                )
            {
                state.dirty |= state.shell.dock.clear_desktop_selection();
            }
            let button = event.button_code();
            if !left_button && state.shell.dock.dragging() {
                return;
            }
            if !pressed && button == 0x111 && std::mem::take(dock_secondary) {
                return;
            }
            if pressed
                && button == 0x111
                && let Some(dock::Hit::Desktop(app)) = dock_hit.as_ref()
            {
                state.focus(None);
                state.shell.dock.open_desktop_context(app.clone(), position);
                *dock_secondary = true;
                state.dirty = true;
                return;
            }
            if pressed
                && button == 0x111
                && let Some(dock::Hit::Item(item)) = dock_hit.as_ref()
            {
                if state.shell.open {
                    dispatch_action(state, Action::Close, layout, size, Some(position));
                }
                state.shell.dock.open_context(item.clone(), size);
                *dock_secondary = true;
                state.dirty = true;
                return;
            }
            if pressed
                && button == 0x111
                && over_desktop
                && hit.is_none()
                && dock_hit.is_none()
                && !state.shell.open
                && state.shell.tray.open.is_none()
            {
                state.focus(None);
                state.shell.dock.open_desktop_background_context(position);
                *dock_secondary = true;
                state.dirty = true;
                return;
            }
            if pressed && !state.shell.dock.context_contains(size, position) {
                state.dirty |= state.shell.dock.close_context();
            }
            if !left_button {
                if !pressed && indicator_button.is_some_and(|(previous, _)| previous == button) {
                    let (_, id) = indicator_button.take().unwrap();
                    if hit == Some(Action::Indicator(id)) {
                        let click = if button == 0x111 {
                            Click::Menu
                        } else {
                            Click::Secondary
                        };
                        state.indicator_click(id, click, position.x as i32, position.y as i32);
                    }
                    return;
                }
                if pressed
                    && !pointer.is_grabbed()
                    && matches!(button, 0x111 | 0x112)
                    && let Some(Action::Indicator(id)) = hit
                {
                    *indicator_button = Some((button, id));
                    return;
                }
            }
            if pressed && !matches!(hit, Some(Action::Indicator(_) | Action::TrayRow(_))) {
                state.cancel_indicator_request();
            }
            if left_button && !pressed && std::mem::take(button_captured) {
                let armed = state.shell.menu.pressed.take();
                state.shell.tray.end_preview();
                let dock_armed = dock_pressed.take();
                state.dirty = true;
                let dock_enabled = state.shell_visible()
                    && !pointer.is_grabbed()
                    && state.shell.tray.open.is_none()
                    && matches!(hit, None | Some(Action::Close));
                state.shell.dock.motion(
                    size,
                    position,
                    dock_enabled,
                    !state.shell.open,
                    over_desktop,
                );
                if state.shell.dock.dragging()
                    && let Some(dock::Hit::Desktop(App::File(source))) = dock_armed.as_ref()
                    && let Some(target) = dock_file_target(state, size, position)
                {
                    state.drop_desktop_on_dock(source, target);
                    state.shell.dock.cancel_drag();
                } else if state.shell.dock.dragging()
                    && let Some(dock::Hit::Desktop(App::File(source))) = dock_armed.as_ref()
                    && let Some(dock::Hit::Desktop(App::File(folder))) = dock_hit.as_ref()
                    && folder.directory
                    && !state.shell.dock.desktop_group_contains_folder(&folder.path)
                {
                    state.move_desktop_selection(source, folder.path.clone());
                    state.shell.dock.cancel_drag();
                } else if state.shell.dock.finish_drag() {
                    if state.shell.open && (dock_hit.is_some() || over_desktop) {
                        dispatch_action(state, Action::Close, layout, size, Some(position));
                    }
                } else if let Some(target) =
                    dock_armed.filter(|target| dock_hit.as_ref() == Some(target))
                {
                    if let dock::Hit::Desktop(app) = &target {
                        let modifiers = state
                            .seat
                            .get_keyboard()
                            .expect("session keyboard")
                            .modifier_state();
                        if state.shell.dock.click_desktop(
                            size,
                            app,
                            position,
                            event.time_msec(),
                            modifiers.ctrl,
                            modifiers.shift,
                        ) {
                            launch_dock_app(state, app.clone());
                        }
                    } else {
                        dock_action(state, target, layout, size, position);
                    }
                } else if let Some(command) = armed.filter(|command| hit == Some(*command)) {
                    dispatch_action(state, command, layout, size, Some(position));
                }
                state.shell.menu.hovered =
                    shell_hit(state, layout, position, size).filter(|action| {
                        !matches!(action, Action::Ignore | Action::Close | Action::TrayClose)
                    });
                return;
            }
            if let Some(target) = dock_hit {
                if pressed && left_button {
                    *button_captured = true;
                    if matches!(target, dock::Hit::Desktop(_)) {
                        state.focus(None);
                    }
                    let modifiers = state
                        .seat
                        .get_keyboard()
                        .expect("session keyboard")
                        .modifier_state();
                    if !matches!(target, dock::Hit::Desktop(_))
                        || (!modifiers.ctrl && !modifiers.shift)
                    {
                        state
                            .shell
                            .dock
                            .start_drag(Some(&target), None, position, size);
                    }
                    *dock_pressed = Some(target);
                    state.dirty = true;
                } else if pressed && button == 0x112 {
                    if state.shell.dock.behavior().middle_click_new_window {
                        if let dock::Hit::Item(dock::Item::Pin(app) | dock::Item::Group(app)) =
                            target
                        {
                            state.shell.dock.reset_pointer();
                            launch_dock_app(state, app);
                        }
                    } else if let Some(id) = state.shell.dock.minimize_target(&target) {
                        state.shell.dock.reset_pointer();
                        state.minimize_dock_window(id);
                    }
                }
                return;
            }
            if !pointer.is_grabbed()
                && let Some(command) = hit
            {
                if left_button && pressed {
                    *button_captured = true;
                    if let Action::LaunchApp(index) | Action::LaunchPin(index) = command {
                        let app = state
                            .shell
                            .menu
                            .application(index)
                            .and_then(|app| App::from_id(&app.id));
                        state.shell.dock.start_drag(None, app, position, size);
                    }
                    state.shell.menu.focused = None;
                    state.shell.menu.pressed = Some(command);
                    state.shell.menu.hovered = Some(command);
                    state.dirty = true;
                }
                return;
            }
            if pressed
                && left_button
                && !pointer.is_grabbed()
                && state.x11_titlebar_press(position, button)
            {
                return;
            }
            if pressed
                && !pointer.is_grabbed()
                && state
                    .seat
                    .get_keyboard()
                    .is_some_and(|keyboard| keyboard.modifier_state().logo)
                && state.alt_window_interaction(position, button)
            {
                return;
            }
            if pressed
                && left_button
                && !pointer.is_grabbed()
                && state.edge_window_resize(position, button)
            {
                return;
            }
            if pressed && left_button && over_desktop {
                let modifiers = state
                    .seat
                    .get_keyboard()
                    .expect("session keyboard")
                    .modifier_state();
                state.focus(None);
                state
                    .shell
                    .dock
                    .begin_desktop_band(position, modifiers.ctrl || modifiers.shift);
                *button_captured = true;
                state.dirty = true;
                return;
            }
            if pressed && !pointer.is_grabbed() {
                let window = state
                    .window_under(pointer.current_location())
                    .map(|(window, _)| window.clone());
                state.focus(window);
            }
            if pressed {
                state.record_popup_input(serial, pointer.current_focus());
            }
            pointer.button(
                state,
                &ButtonEvent {
                    button: event.button_code(),
                    state: event.state(),
                    serial,
                    time: event.time_msec(),
                },
            );
            pointer.frame(state);
        }
        InputEvent::PointerAxis { event } => {
            let position = pointer.current_location();
            let popup_focus = (!state.shell.dock.context_contains(size, position)
                || state.popup_grab_active())
            .then(|| state.popup_surface_under(position))
            .flatten();
            let popup = state.popup_grab_active() || popup_focus.is_some();
            if state.shell.dock.context_contains(size, position) && !popup {
                return;
            }
            if !popup
                && !pointer.is_grabbed()
                && state
                    .space
                    .output_geometry(output)
                    .and_then(|viewport| {
                        state
                            .shell
                            .notification_view
                            .hit(viewport, pointer.current_location())
                    })
                    .is_some()
            {
                return;
            }
            if state
                .shell
                .screenshot
                .blocks_pointer(pointer.current_location().to_i32_round(), size)
            {
                return;
            }
            if state.window_interaction_active() || state.shell.dock.desktop_band_active() {
                return;
            }
            if !popup
                && !pointer.is_grabbed()
                && state.shell.tray.open.is_none()
                && matches!(
                    shell_hit(state, layout, position, size),
                    None | Some(Action::Close)
                )
                && state
                    .shell
                    .dock
                    .hit(size, position, !state.shell.open)
                    .is_some()
            {
                let delta = [Axis::Vertical, Axis::Horizontal]
                    .into_iter()
                    .find_map(|axis| {
                        event
                            .amount_v120(axis)
                            .or_else(|| event.amount(axis))
                            .filter(|amount| *amount != 0.)
                    });
                if let Some(delta) = delta {
                    state
                        .shell
                        .dock
                        .scroll(size, position, delta.signum() as isize);
                    state
                        .shell
                        .dock
                        .motion(size, position, true, !state.shell.open, false);
                    state.dirty = true;
                }
                return;
            }
            if !popup
                && !pointer.is_grabbed()
                && !state.shell.open
                && shell_hit(state, layout, position, size).is_none()
                && state.window_under(position).is_none()
                && let Some(delta) = event
                    .amount_v120(Axis::Vertical)
                    .or_else(|| event.amount(Axis::Vertical))
                    .filter(|amount| *amount != 0.)
            {
                state.dirty |= state
                    .shell
                    .dock
                    .scroll_desktop(size, delta.signum() as isize);
                return;
            }
            if !popup
                && !pointer.is_grabbed()
                && let Some(hit) = shell_hit(state, layout, position, size)
            {
                if let Action::Indicator(id) = hit {
                    for (axis, orientation) in [
                        (Axis::Vertical, "vertical"),
                        (Axis::Horizontal, "horizontal"),
                    ] {
                        let delta = event
                            .amount_v120(axis)
                            .or_else(|| event.amount(axis))
                            .unwrap_or_default()
                            .round() as i32;
                        if delta != 0 {
                            state.indicator_click(id, Click::Scroll(-delta, orientation), 0, 0);
                        }
                    }
                    return;
                }
                let delta = event
                    .amount_v120(Axis::Vertical)
                    .map(|amount| amount / 120.0)
                    .or_else(|| event.amount(Axis::Vertical).map(|amount| amount.signum()))
                    .unwrap_or_default();
                if delta != 0.0 {
                    let step = delta.signum() as i32;
                    if state.shell.open
                        && layout
                            .menu_rect(size, state.shell.menu.size())
                            .to_f64()
                            .contains(position)
                    {
                        state.dirty |= state.shell.menu.page(step);
                        return;
                    }
                    if hit == Action::IndicatorPage {
                        state.shell.indicators.advance(layout, size.w, step);
                        state.dirty = true;
                        return;
                    }
                    let command = match hit {
                        Action::TrayToggle(Item::Sound) => Some(Action::TrayVolume(-5 * step)),
                        _ if state.shell.tray.open == Some(Item::Calendar)
                            && hit != Action::TrayClose =>
                        {
                            Some(Action::TrayMonth(step))
                        }
                        Action::TrayRow(_) | Action::TrayScroll(_) => {
                            Some(Action::TrayScroll(step))
                        }
                        Action::Ignore if state.shell.tray.open.is_some() => {
                            Some(Action::TrayScroll(step))
                        }
                        _ => None,
                    };
                    if let Some(command) = command {
                        dispatch_action(state, command, layout, size, Some(position));
                        return;
                    }
                }
                if state.shell.tray.open.is_some() || matches!(hit, Action::TrayToggle(_)) {
                    return;
                }
            }
            let mut frame = AxisFrame::new(event.time_msec()).source(event.source());
            for axis in [Axis::Horizontal, Axis::Vertical] {
                let steps = event.amount_v120(axis).filter(|amount| *amount != 0.0);
                if let Some(amount) = event
                    .amount(axis)
                    .or_else(|| steps.map(|amount| amount * 15.0 / 120.0))
                {
                    frame = frame.value(axis, amount);
                }
                if let Some(amount) = steps {
                    frame = frame.v120(axis, amount as i32);
                }
            }
            pointer.axis(state, frame);
            pointer.frame(state);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::{Keycode, LayoutChord, LayoutShortcutPreset as Preset};

    #[test]
    fn layout_bindings_forward_modifiers_only() {
        use super::{Keysym, modifier_layout_binding};
        use uwu_preferences::shortcuts::Command::{NextLayout, PreviousLayout};
        assert!(modifier_layout_binding(Keysym::Alt_L, NextLayout));
        assert!(modifier_layout_binding(Keysym::Shift_R, PreviousLayout));
        assert!(!modifier_layout_binding(Keysym::z, PreviousLayout));
        assert!(!modifier_layout_binding(Keysym::space, NextLayout));
    }

    #[test]
    fn desktop_name_keys_use_standard_navigation_and_repeat() {
        use super::{Keysym, name_key_for_symbol};
        use crate::shell::dock::{NameKey as K, NameMovement as M};
        use smithay::input::keyboard::ModifiersState;
        let plain = ModifiersState::default();
        let shift = ModifiersState {
            shift: true,
            ..Default::default()
        };
        let ctrl = ModifiersState {
            ctrl: true,
            ..Default::default()
        };
        assert_eq!(
            name_key_for_symbol(Keysym::Left, Keysym::Left, &plain),
            Some(K::Move(M::Left, false))
        );
        assert_eq!(
            name_key_for_symbol(Keysym::Right, Keysym::Right, &shift),
            Some(K::Move(M::Right, true))
        );
        assert_eq!(
            name_key_for_symbol(Keysym::Left, Keysym::Left, &ctrl),
            Some(K::Move(M::WordLeft, false))
        );
        assert_eq!(
            name_key_for_symbol(Keysym::BackSpace, Keysym::BackSpace, &ctrl),
            Some(K::Delete(true, true))
        );
        assert_eq!(
            name_key_for_symbol(Keysym::Cyrillic_ve, Keysym::d, &ctrl),
            None
        );
        assert_eq!(
            name_key_for_symbol(Keysym::c, Keysym::c, &ctrl),
            Some(K::Copy)
        );
        assert!(K::Move(M::Left, false).repeatable());
        assert!(K::Insert('я').repeatable());
        assert!(K::Delete(true, false).repeatable());
        assert!(!K::Accept.repeatable());
        assert!(!K::Paste.repeatable());
    }

    #[test]
    fn layout_bindings_remain_global_during_desktop_rename() {
        use super::global_binding_allowed;
        use uwu_preferences::shortcuts::Command::{NextLayout, OpenFiles, PreviousLayout, Rename};
        for command in [NextLayout, PreviousLayout] {
            assert!(global_binding_allowed(command, true));
            assert!(global_binding_allowed(command, false));
        }
        assert!(!global_binding_allowed(OpenFiles, true));
        assert!(global_binding_allowed(OpenFiles, false));
        assert!(!global_binding_allowed(Rename, true));
    }

    #[test]
    fn layout_chord_switches_once_on_release_in_either_order() {
        let shift = Keycode::from(50u32);
        let alt = Keycode::from(64u32);
        let preset = Some(Preset::AltShift);
        for (first, second) in [(shift, alt), (alt, shift)] {
            let mut chord = LayoutChord::default();
            assert!(!chord.update(first, true, preset, false));
            assert!(!chord.update(second, true, preset, true));
            assert!(!chord.update(second, true, preset, true));
            assert!(chord.update(first, false, preset, false));
            assert!(!chord.update(second, false, preset, false));
        }
    }

    #[test]
    fn third_key_cancels_the_layout_chord_in_any_press_order() {
        let shift = Keycode::from(50u32);
        let control = Keycode::from(37u32);
        let trigger = Keycode::from(54u32);
        let preset = Some(Preset::CtrlShift);
        for order in [[shift, control, trigger], [trigger, shift, control]] {
            let mut chord = LayoutChord::default();
            let mut modifiers = 0;
            for key in order {
                if key != trigger {
                    modifiers += 1;
                }
                assert!(!chord.update(key, true, preset, modifiers == 2 && key != trigger));
            }
            for key in order {
                assert!(!chord.update(key, false, preset, false));
            }
        }
    }
}
