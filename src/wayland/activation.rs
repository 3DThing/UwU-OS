//! User-initiated launches only. Opening a document or restoring a saved
//! session must still deliver all of its arguments to the application.
use super::Session;
use crate::system::launch::*;
use gio::{DesktopAppInfo, prelude::*};

#[derive(Debug, PartialEq)]
enum Launch {
    Restore,
    Start,
    NewWindow,
}

fn policy(id: &str, desktop: Option<&DesktopAppInfo>) -> Launch {
    match id {
        SETTINGS_APP_ID | MONITOR_APP_ID => return Launch::Restore,
        FILES_APP_ID | TERMINAL_APP_ID | VIEWER_APP_ID => return Launch::Start,
        _ => {}
    }
    let Some(app) = desktop else {
        return Launch::Start;
    };
    if new_window_action(app).is_some() {
        return Launch::NewWindow;
    }
    for key in ["SingleMainWindow", "X-GNOME-SingleWindow"] {
        if app.has_key(key) {
            return if app.boolean(key) {
                Launch::Restore
            } else {
                Launch::Start
            };
        }
    }
    // Older launchers often omit SingleMainWindow. Preserve separate
    // windows for browsers, terminals and file/document handlers.
    if app.categories().is_some_and(|categories| {
        categories.split(';').any(|c| {
            matches!(
                c,
                "FileManager" | "TerminalEmulator" | "WebBrowser" | "TextEditor" | "IDE"
            )
        })
    }) {
        return Launch::Start;
    }
    if app.supports_files() || app.supports_uris() {
        return Launch::Start;
    }
    Launch::Restore
}

impl Session {
    fn application_window(&self, id: &str, desktop: Option<&DesktopAppInfo>) -> Option<u64> {
        let class = desktop.and_then(DesktopAppInfo::startup_wm_class);
        let executable = desktop.map(|app| app.executable());
        let alias = executable
            .as_ref()
            .and_then(|path| path.file_name()?.to_str())
            .filter(|s| {
                id.rsplit('.')
                    .next()
                    .is_some_and(|name| name.eq_ignore_ascii_case(s))
            });
        self.dock_windows
            .iter()
            .filter_map(|entry| {
                let app = entry.application.as_deref()?;
                let matches = id.eq_ignore_ascii_case(app)
                    || class.as_ref().is_some_and(|c| c.eq_ignore_ascii_case(app))
                    || alias.is_some_and(|c| c.eq_ignore_ascii_case(app))
                    || (id == MONITOR_APP_ID && app == MONITOR_PROGRAM);
                if !matches {
                    return None;
                }
                let w = &entry.window;
                if w.bbox().is_empty()
                    || w.toplevel().is_some_and(|t| t.parent().is_some())
                    || w.x11_surface()
                        .is_some_and(|x| x.is_override_redirect() || x.is_transient_for().is_some())
                {
                    return None;
                }
                Some((entry.workspace == self.workspace, entry.id))
            })
            .max()
            .map(|(_, id)| id)
    }

    pub(crate) fn restore_application(
        &mut self,
        id: &str,
        desktop: Option<&DesktopAppInfo>,
    ) -> bool {
        if let Some(id) = self.application_window(id, desktop) {
            self.show_dock_window(id);
            return true;
        }
        false
    }

    /// True if focus has already been assigned. Menu dismissal must not
    /// overwrite it with an unrelated always-on-top dialog.
    pub(crate) fn open_application(&mut self, id: &str) -> bool {
        let desktop = match id {
            SETTINGS_APP_ID | MONITOR_APP_ID | FILES_APP_ID | TERMINAL_APP_ID | VIEWER_APP_ID => {
                None
            }
            _ => DesktopAppInfo::new(&format!("{id}.desktop")),
        };
        match policy(id, desktop.as_ref()) {
            Launch::Restore if self.restore_application(id, desktop.as_ref()) => return true,
            Launch::NewWindow
                if self.application_window(id, desktop.as_ref()).is_some()
                    && let Ok(exe) = std::env::current_exe() =>
            {
                // GIO needs the child session's bus, display, and theme, including in nested sessions.
                self.launcher.launch(
                    &self.socket,
                    exe.as_os_str(),
                    &["--new-window".into(), id.into()],
                );
                return false;
            }
            _ => {}
        }
        self.launcher.launch_desktop(&self.socket, id);
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeat_launch_policy() {
        for id in [SETTINGS_APP_ID, MONITOR_APP_ID] {
            assert_eq!(policy(id, None), Launch::Restore);
        }
        for id in [FILES_APP_ID, TERMINAL_APP_ID, VIEWER_APP_ID] {
            assert_eq!(policy(id, None), Launch::Start);
        }
        for (extra, expected) in [
            ("SingleMainWindow=true", Launch::Restore),
            ("SingleMainWindow=false", Launch::Start),
            ("Categories=TerminalEmulator;", Launch::Start),
            ("Categories=Settings;", Launch::Restore),
            (
                "Actions=new-window;\n[Desktop Action new-window]\nName=New window\nExec=/bin/true --new",
                Launch::NewWindow,
            ),
        ] {
            let keys = gio::glib::KeyFile::new();
            keys.load_from_data(
                &format!(
                    "[Desktop Entry]\nType=Application\nName=Example\nExec=/bin/true\n{extra}\n"
                ),
                gio::glib::KeyFileFlags::NONE,
            )
            .unwrap();
            let desktop = DesktopAppInfo::from_keyfile(&keys).unwrap();
            assert_eq!(policy("example", Some(&desktop)), expected);
        }
    }
}

#[test]
#[ignore = "needs isolated XDG directories, mock system bus and nmcli, UwU applications in PATH"]
fn repeat_launch_wayland() {
    use smithay::{
        output::{Mode, Output, PhysicalProperties, Subpixel},
        reexports::{calloop::EventLoop, wayland_server::Display},
    };
    use std::time::{Duration, Instant};
    assert_eq!(std::env::var("UWU_MOCK_NETWORK").as_deref(), Ok("1"));
    assert_eq!(
        std::env::var("DBUS_SYSTEM_BUS_ADDRESS").unwrap(),
        std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap()
    );
    let mut events = EventLoop::try_new().unwrap();
    let mut state = Session::new(&events, Display::new().unwrap(), vec![], false).unwrap();
    let output = Output::new(
        "Test".into(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "Test".into(),
            model: "Virtual".into(),
        },
    );
    let _global = output.create_global::<Session>(&state.display);
    let mode = Mode {
        size: (1280, 800).into(),
        refresh: 60000,
    };
    output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
    output.set_preferred(mode);
    state.space.map_output(&output, (0, 0));
    state.update_work_area((1280, 800).into(), 0, 0);
    state.launcher.finish_x11_startup_on_timeout();
    state.launcher.portals_ready();
    let mut launch = |state: &mut Session, id: &str, count: usize| {
        assert!(!state.open_application(id));
        let start = Instant::now();
        loop {
            state.display.flush_clients().unwrap();
            events.dispatch(Duration::from_millis(10), state).unwrap();
            if state
                .dock_windows
                .iter()
                .filter(|w| w.application.as_deref() == Some(id) && !w.window.bbox().is_empty())
                .count()
                == count
            {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "waiting for {id}, got {:?}",
                state
                    .dock_windows
                    .iter()
                    .map(|w| w.application.as_deref())
                    .collect::<Vec<_>>()
            );
        }
    };
    launch(&mut state, SETTINGS_APP_ID, 1);
    let id = state.application_window(SETTINGS_APP_ID, None).unwrap();
    state.minimize_dock_window(id);
    assert!(
        state
            .dock_windows
            .iter()
            .any(|e| e.id == id && e.minimized_at.is_some())
    );
    launch(&mut state, FILES_APP_ID, 1);
    state.shell.open = true;
    state.focus(None);
    assert!(state.open_application(SETTINGS_APP_ID));
    assert!(!state.shell.open);
    assert_eq!(state.front_window_id(), Some(id));
    assert!(state.shell.dock.is_active(id));
    launch(&mut state, FILES_APP_ID, 2);
    assert_ne!(state.front_window_id(), Some(id));
    assert!(state.open_application(SETTINGS_APP_ID));
    assert_eq!(state.front_window_id(), Some(id));
    for e in &state.dock_windows {
        state.close_dock_window(e.id);
    }
    state.display.flush_clients().unwrap();
    if let Some(bin) = std::env::var_os("UWU_SETTINGS_TEST_BIN") {
        use smithay::{
            backend::input::ButtonState,
            input::pointer::{ButtonEvent, MotionEvent},
            utils::SERIAL_COUNTER,
        };
        let mut command = std::process::Command::new(bin);
        state
            .launcher
            .configure_application(&mut command, &state.socket);
        let mut child = command
            .env("GDK_BACKEND", "wayland")
            .args(["--ignored", "avatar_drop_receiver", "--nocapture"])
            .spawn()
            .unwrap();
        let start = Instant::now();
        let mut pump = |state: &mut Session| {
            for w in state.space.elements() {
                w.send_frame(&output, start.elapsed(), Some(Duration::ZERO), |_, _| {
                    Some(output.clone())
                });
            }
            state.display.flush_clients().unwrap();
            events.dispatch(Duration::from_millis(10), state).unwrap();
            assert!(start.elapsed() < Duration::from_secs(12));
        };
        let location = loop {
            pump(&mut state);
            if let Some(window) = state.front_window()
                && window.geometry().size.w == 520
            {
                break (state.space.element_location(&window).unwrap()
                    + smithay::utils::Point::from((48, 48)))
                .to_f64();
            }
        };
        let file = crate::system::desktop::Entry {
            path: std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("Design/PinkPie/WallPaper/pinkpie-nya-cel-centered.png"),
            directory: false,
        };
        let motion = |time| MotionEvent {
            location,
            serial: SERIAL_COUNTER.next_serial(),
            time,
        };
        state.shell.dock.set_desktop_entries(vec![file.clone()]);
        assert!(state.start_desktop_file_drag(&file, &motion(1)));
        let pointer = state.seat.get_pointer().unwrap();
        for t in 2..32 {
            let focus = state.surface_under(location);
            pointer.motion(&mut state, focus, &motion(t));
            pointer.frame(&mut state);
            pump(&mut state);
        }
        pointer.button(
            &mut state,
            &ButtonEvent {
                button: 0x110,
                state: ButtonState::Released,
                serial: SERIAL_COUNTER.next_serial(),
                time: 32,
            },
        );
        pointer.frame(&mut state);
        loop {
            pump(&mut state);
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
        }
    }
}
