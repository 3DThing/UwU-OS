use crate::wayland::Session;
use std::process::Command;
use uwu_preferences::shortcuts::Command as Action;

// Both Num Lock states refer to the same physical keypad position.
fn canonical(symbol: smithay::input::keyboard::Keysym) -> u32 {
    use smithay::input::keyboard::Keysym as K;
    match symbol {
        K::KP_End => K::KP_1,
        K::KP_Down => K::KP_2,
        K::KP_Next => K::KP_3,
        K::KP_Left => K::KP_4,
        K::KP_Begin => K::KP_5,
        K::KP_Right => K::KP_6,
        K::KP_Home => K::KP_7,
        K::KP_Up => K::KP_8,
        K::KP_Prior => K::KP_9,
        _ if (K::A.raw()..=K::Z.raw()).contains(&symbol.raw()) => return symbol.raw() + 32,
        _ => symbol,
    }
    .raw()
}

impl Session {
    pub fn system_binding(
        &self,
        symbol: smithay::input::keyboard::Keysym,
        modifiers: uwu_preferences::Modifiers,
    ) -> Option<Action> {
        self.resolved_system_bindings
            .get(&(canonical(symbol), modifiers))
            .copied()
            .filter(|command| !self.excluded_commands.contains(command))
    }
    pub fn system_shortcut(&mut self, action: Action) {
        use Action::*;
        if self.workspace_command(action) {
            return;
        }
        match action {
            command
                if super::levels::repeatable(command)
                    || matches!(command, Mute | KeyboardLight) =>
            {
                self.levels.send(command)
            }
            Touchpad => self.pointers.toggle(),
            Wifi => {
                if let Some(on) = self.shell.tray.status.network.wifi {
                    self.tray_operation(crate::system::tray::Operation::Wifi(!on));
                }
            }
            Bluetooth => {
                let bt = &self.shell.tray.status.bluetooth;
                if let Some(path) = bt.adapter.clone() {
                    self.tray_operation(crate::system::tray::Operation::Radio(path, !bt.powered));
                }
            }
            DoNotDisturb => {
                gio::spawn_blocking(|| {
                    if let Err(error) = uwu_preferences::Preferences::edit(|prefs| {
                        prefs.notifications_disabled = !prefs.notifications_are_disabled();
                        Ok(())
                    }) {
                        tracing::warn!(%error, "Cannot change notification policy");
                    }
                });
            }
            SystemMonitor => {
                self.open_application(crate::system::launch::MONITOR_APP_ID);
            }
            OpenFiles => self.launcher.launch_files(&self.socket, None),
            OpenSettings => {
                self.open_application(crate::system::launch::SETTINGS_APP_ID);
            }
            OpenTerminal => self
                .launcher
                .launch_terminal(&self.socket, &gio::glib::home_dir()),
            Browser => {
                use gio::prelude::*;
                if let Some(id) =
                    gio::AppInfo::default_for_uri_scheme("https").and_then(|info| info.id())
                {
                    self.open_application(id.trim_end_matches(".desktop"));
                }
            }
            Mail => self
                .launcher
                .launch(&self.socket, "xdg-open".as_ref(), &["mailto:".into()]),
            Calculator => self
                .launcher
                .launch(&self.socket, "gnome-calculator".as_ref(), &[]),
            NextLayout => self.change_layout(None),
            PreviousLayout => {
                if let Some(keyboard) = self.seat.get_keyboard() {
                    keyboard.with_xkb_state(self, |mut context| context.cycle_prev_layout());
                    self.sync_layout();
                }
            }
            MoveWindow | ResizeWindow => self.begin_keyboard_move(action == ResizeWindow),
            TileLeft | TileRight | TileTop | TileBottom | TileTopLeft | TileTopRight
            | TileBottomLeft | TileBottomRight | MonitorLeft | MonitorRight => {
                self.place_window(action)
            }
            NextWindow | PreviousWindow | CloseWindow | RestoreWindow | ShowDesktop
            | HideOthers => self.window_command(action),
            Menu => {
                self.shell.open = !self.shell.open;
                self.dirty = true;
            }
            Minimize => self.window_shortcut(None),
            Maximize => self.window_shortcut(Some(crate::wayland::windows::Mode::Maximized)),
            Fullscreen => self.window_shortcut(Some(crate::wayland::windows::Mode::Fullscreen)),
            Tray => {
                self.toggle_tray(crate::shell::tray::Item::Calendar);
                self.dirty = true;
            }
            command if command.desktop() => {}
            _ => {
                let session_bus = self.application_bus().map(str::to_owned);
                gio::spawn_blocking(move || {
                    let (program, args): (&str, Vec<&str>) = match action {
                        MicrophoneMute => (
                            "pactl",
                            vec!["set-source-mute", "@DEFAULT_SOURCE@", "toggle"],
                        ),
                        PlayPause => ("playerctl", vec!["play-pause"]),
                        Play => ("playerctl", vec!["play"]),
                        Pause => ("playerctl", vec!["pause"]),
                        Stop => ("playerctl", vec!["stop"]),
                        Next => ("playerctl", vec!["next"]),
                        Previous => ("playerctl", vec!["previous"]),
                        _ => return,
                    };
                    let mut process = Command::new(program);
                    if let Some(bus) = session_bus {
                        process.env("DBUS_SESSION_BUS_ADDRESS", bus);
                    }
                    match process.args(args).output() {
                        Ok(result) if result.status.success() => {}
                        Ok(result) => {
                            tracing::warn!(?action, message = %String::from_utf8_lossy(&result.stderr), "System key failed")
                        }
                        Err(error) => tracing::warn!(?action, %error, "System key failed"),
                    }
                });
            }
        }
    }
}

pub type Index = std::collections::HashMap<(u32, uwu_preferences::Modifiers), Action>;

pub fn resolve(bindings: &[uwu_preferences::shortcuts::Binding]) -> Index {
    use smithay::input::keyboard::xkb;
    bindings
        .iter()
        .filter(|b| b.command.global() || b.command.desktop() || b.command.panel())
        .map(|b| {
            let key = xkb::keysym_from_name(&b.symbol, xkb::KEYSYM_NO_FLAGS);
            ((canonical(key), b.modifiers), b.command)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn default_bindings_resolve_to_real_xkb_symbols() {
        let keyboard = uwu_preferences::Keyboard::session_defaults();
        keyboard.validate().unwrap();
        let resolved = super::resolve(&keyboard.bindings);
        assert_eq!(
            resolved.len(),
            keyboard
                .bindings
                .iter()
                .filter(|b| !b.command.files() && !b.command.terminal() && !b.command.viewer())
                .count()
        );
        assert!(resolved.keys().all(|(symbol, _)| *symbol != 0));
        assert!(
            resolved
                .values()
                .all(|c| !c.terminal() && !c.files() && !c.viewer())
        );
    }
}
