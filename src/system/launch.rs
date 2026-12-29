use std::{
    collections::HashMap,
    ffi::{OsStr, OsString},
    os::fd::OwnedFd,
    path::{Path, PathBuf},
    process::{Child, Command},
};

use rustix::process::{Pid, PidfdFlags, pidfd_open};
use smithay::reexports::calloop::{EventLoop, Interest, Mode, PostAction, generic::Generic};

use crate::wayland::Session;

pub use super::applications::desktop_entry;

pub const FILES_APP_ID: &str = "org.uwuos.Files";
pub const FILES_PROGRAM: &str = "uwu-files";
pub const MONITOR_APP_ID: &str = "org.uwuos.SystemMonitor";
pub const MONITOR_PROGRAM: &str = "uwu-system-monitor";
pub const TERMINAL_APP_ID: &str = "org.uwuos.Terminal";
pub const TERMINAL_PROGRAM: &str = "uwu-terminal";
pub const VIEWER_APP_ID: &str = "org.uwuos.Viewer";
pub const SETTINGS_APP_ID: &str = "org.uwuos.Settings";
pub const SETTINGS_PROGRAM: &str = "uwu-settings";

pub(crate) fn new_window_action(app: &gio::DesktopAppInfo) -> Option<String> {
    app.list_actions()
        .into_iter()
        .find(|action| {
            matches!(
                action.to_ascii_lowercase().as_str(),
                "new-window" | "new-empty-window" | "newwindow"
            )
        })
        .map(Into::into)
}

pub struct Launcher {
    pub(crate) displays: Option<PathBuf>,
    monitor_channel: Box<dyn Fn() -> Option<OwnedFd>>,
    register_exit: Box<dyn Fn(OwnedFd, u32) -> bool>,
    children: HashMap<u32, Child>,
    bus: Option<String>,
    x11_display: Option<String>,
    pending_portals: Option<Vec<(Command, PathBuf)>>,
    pending_x11_startup: Option<Vec<(Command, PathBuf)>>,
    live_theme: Option<PathBuf>,
    live_design: Option<PathBuf>,
    locale: uwu_preferences::LocalePreferences,
    cursor_theme: Option<PathBuf>,
    gtk_theme: Option<super::gtk_theme::GtkTheme>,
    happ: Option<super::happ::Happ>,
    file_manager: Option<super::file_manager::FileManager>,
}

impl Launcher {
    pub fn new(event_loop: &EventLoop<'static, Session>) -> Self {
        let handle = event_loop.handle().downgrade();
        let register_exit = Box::new(move |fd, id| {
            handle.upgrade().is_some_and(|handle| {
                handle
                    .insert_source(
                        Generic::new(fd, Interest::READ, Mode::Level),
                        move |_, _, state| {
                            if let Some(mut child) = state.launcher.children.remove(&id)
                                && let Err(error) = child.wait()
                            {
                                tracing::warn!(id, %error, "Unable to reap application");
                            }
                            Ok(PostAction::Remove)
                        },
                    )
                    .is_ok()
            })
        });
        let file_manager = super::file_manager::FileManager::register()
            .inspect_err(|error| tracing::warn!(%error, "Unable to register UwU file manager"))
            .ok();
        Self {
            displays: None,
            monitor_channel: {
                let weak = event_loop.handle().downgrade();
                Box::new(move || crate::wayland::monitor::connect(&weak.upgrade()?))
            },
            register_exit,
            children: HashMap::new(),
            bus: None,
            x11_display: None,
            pending_portals: Some(Vec::new()),
            pending_x11_startup: None,
            live_theme: None,
            live_design: None,
            cursor_theme: uwu_preferences::Preferences::load()
                .ok()
                .and_then(|prefs| prefs.cursor_theme),
            locale: uwu_preferences::Preferences::load()
                .map(|config| config.locale)
                .unwrap_or_default(),
            gtk_theme: super::gtk_theme::GtkTheme::new()
                .inspect_err(|error| tracing::warn!(%error, "Unable to create GTK theme directory"))
                .ok(),
            happ: super::happ::Happ::register()
                .inspect_err(|error| tracing::warn!(%error, "Unable to register HAPP for Wayland"))
                .ok()
                .flatten(),
            file_manager,
        }
    }

    pub fn configure_application(&self, command: &mut Command, socket: &Path) {
        command.env_remove("UWU_DISPLAY_CONTROL");
        if let Some(dir) = &self.displays {
            command.env("UWU_DISPLAY_CONTROL", dir);
        }
        command
            .env("XDG_CURRENT_DESKTOP", "Paw:UwU")
            .env("XDG_SESSION_DESKTOP", "paw")
            .env("XDG_SESSION_TYPE", "wayland")
            .env("GTK_USE_PORTAL", "1")
            .env(
                "TERMINAL",
                std::env::current_exe()
                    .ok()
                    .map(|path| path.with_file_name(TERMINAL_PROGRAM))
                    .filter(|path| path.is_file())
                    .unwrap_or_else(|| PathBuf::from(TERMINAL_PROGRAM)),
            )
            .env("WAYLAND_DISPLAY", socket)
            .env_remove("WAYLAND_SOCKET")
            .env_remove("DISPLAY")
            .env_remove("XAUTHORITY");
        if let Some(display) = &self.x11_display {
            command.env("DISPLAY", display);
        }
        if let Some(bus) = &self.bus {
            command.env("DBUS_SESSION_BUS_ADDRESS", bus);
        }
        self.locale.apply(command);
        let name = self
            .cursor_theme
            .as_ref()
            .and_then(|path| path.file_name())
            .unwrap_or_else(|| OsStr::new(uwu_preferences::cursors::BUILTIN));
        command.env("XCURSOR_THEME", name);
        let mut paths: Vec<PathBuf> = uwu_preferences::cursors::directory().into_iter().collect();
        paths.extend(
            self.cursor_theme
                .as_ref()
                .and_then(|path| path.parent())
                .map(Path::to_path_buf),
        );
        if let Some(existing) = std::env::var_os("XCURSOR_PATH") {
            paths.extend(std::env::split_paths(&existing));
        }
        if let Some(home) = std::env::var_os("HOME") {
            paths.push(PathBuf::from(home).join(".icons"));
        }
        paths.extend([
            PathBuf::from("/usr/share/icons"),
            PathBuf::from("/usr/share/pixmaps"),
        ]);
        if let Ok(paths) = std::env::join_paths(paths) {
            command.env("XCURSOR_PATH", paths);
        }
        command.env("XCURSOR_SIZE", "32");
        if let Some(file_manager) = &self.file_manager {
            file_manager.apply(command);
        }
        if let Ok(executable) = std::env::current_exe() {
            let askpass = executable.with_file_name("uwu-sudo-askpass");
            let wrappers = executable.with_file_name("bin");
            if askpass.is_file() {
                command.env("SUDO_ASKPASS", askpass);
                let path = command
                    .get_envs()
                    .find(|(key, _)| *key == "PATH")
                    .and_then(|(_, value)| value.map(OsStr::to_owned))
                    .or_else(|| std::env::var_os("PATH"))
                    .unwrap_or_default();
                if wrappers.join("sudo").is_file()
                    && let Ok(path) = std::env::join_paths(
                        std::iter::once(wrappers).chain(std::env::split_paths(&path)),
                    )
                {
                    command.env("PATH", path);
                }
            }
        }
        if let Some(happ) = &self.happ {
            happ.apply(command);
        }
        if let Some(gtk_theme) = &self.gtk_theme {
            gtk_theme.apply(command);
        }
        // Stable fallback, distinct from the user-selected theme passed at spawn.
        let base = self
            .live_design
            .as_ref()
            .map(|dir| dir.join("theme.json").into_os_string())
            .or_else(|| std::env::var_os("UWU_THEME"))
            .unwrap_or_default();
        command.env("UWU_BASE_THEME", base);
        if std::env::var_os("QT_QPA_PLATFORM").is_none_or(|platform| platform == "xcb") {
            command.env("QT_QPA_PLATFORM", "wayland");
        }
    }

    /// Publish only this session's display and theme variables to activated
    /// services. Never update the host systemd environment for a nested bus.
    pub fn configure_portal_activation(
        &self,
        socket: &Path,
        shared_bus: bool,
    ) -> impl FnOnce() + Send + use<> {
        let mut command = Command::new("dbus-update-activation-environment");
        self.configure_application(&mut command, socket);
        command.env("GDK_BACKEND", "wayland");
        if shared_bus {
            command.arg("--systemd");
        }
        if self.gtk_theme.is_some() {
            command.args(["GTK_DATA_PREFIX", "GTK_THEME", "UWU_POWER_STATUS"]);
            if command.get_envs().any(|(key, _)| key == "UWU_GTK_CSS") {
                command.args(["GTK_MODULES", "UWU_GTK_CSS"]);
            }
        }
        command.args([
            "WAYLAND_DISPLAY",
            "XDG_CURRENT_DESKTOP",
            "XDG_SESSION_DESKTOP",
            "XDG_SESSION_TYPE",
            "GDK_BACKEND",
            "GTK_USE_PORTAL",
            "UWU_BASE_THEME",
            "XCURSOR_THEME",
            "XCURSOR_SIZE",
        ]);
        let socket = socket.to_owned();
        let bus = self.bus.clone();
        move || match super::command::output(&mut command, std::time::Duration::from_secs(3))
            .map(|out| out.status)
        {
            Ok(status) if status.success() => {
                if shared_bus {
                    Self::refresh_stale_portal(&socket, bus.as_deref());
                }
            }
            Ok(status) => tracing::warn!(%status, "Portal activation environment unavailable"),
            Err(error) => tracing::warn!(%error, "Portal activation environment unavailable"),
        }
    }
    pub fn portals_ready(&mut self) {
        for (command, socket) in self.pending_portals.take().unwrap_or_default() {
            self.spawn(command, &socket, &[]);
        }
    }

    /// The frontend reads the desktop configuration once, at process startup.
    /// Importing new environment variables does not reconfigure a running process.
    /// Only touch a stale frontend on the native user bus, not the host of a
    /// nested UwU session. Leave an inactive or correctly configured service alone.
    fn refresh_stale_portal(socket: &Path, bus: Option<&str>) {
        use std::os::unix::ffi::OsStrExt;
        const SERVICE: &str = "xdg-desktop-portal.service";
        let mut command = Command::new("systemctl");
        if let Some(bus) = bus {
            command.env("DBUS_SESSION_BUS_ADDRESS", bus);
        }
        let output = match super::command::output(
            command.args(["--user", "show", "--property=MainPID", "--value", SERVICE]),
            std::time::Duration::from_secs(2),
        ) {
            Ok(output) if output.status.success() => output,
            _ => {
                tracing::warn!("Unable to inspect portal frontend");
                return;
            }
        };
        let Some(pid) = std::str::from_utf8(&output.stdout)
            .ok()
            .and_then(|value| value.trim().parse::<u32>().ok())
            .filter(|pid| *pid != 0)
        else {
            return;
        };
        let environment = match std::fs::read(format!("/proc/{pid}/environ")) {
            Ok(environment) => environment,
            Err(error) => {
                tracing::warn!(%error, "Unable to inspect portal frontend environment");
                return;
            }
        };
        let value = |key: &[u8]| {
            environment
                .split(|byte| *byte == 0)
                .find_map(|entry| entry.strip_prefix(key))
        };
        if value(b"XDG_CURRENT_DESKTOP=") == Some(b"Paw:UwU".as_slice())
            && value(b"WAYLAND_DISPLAY=") == Some(socket.as_os_str().as_bytes())
        {
            return;
        }
        tracing::info!(
            pid,
            "Stopping stale portal frontend; it will be activated with UwU environment"
        );
        // Stop rather than synchronously start: a newly activated GTK backend
        // needs the compositor's Wayland dispatch loop, which runs independently.
        let mut command = Command::new("systemctl");
        if let Some(bus) = bus {
            command.env("DBUS_SESSION_BUS_ADDRESS", bus);
        }
        match super::command::output(
            command.args(["--user", "stop", SERVICE]),
            std::time::Duration::from_secs(3),
        )
        .map(|out| out.status)
        {
            Ok(status) if status.success() => {}
            Ok(status) => tracing::warn!(%status, "Unable to stop stale portal frontend"),
            Err(error) => tracing::warn!(%error, "Unable to stop stale portal frontend"),
        }
    }

    pub fn wait_for_x11(&mut self) {
        self.pending_x11_startup = Some(Vec::new());
    }

    pub fn set_x11_display(&mut self, display: Option<u32>) {
        self.x11_display = display.map(|number| format!(":{number}"));
        if let Some(commands) = self.pending_x11_startup.take() {
            for (command, socket) in commands {
                self.spawn(command, &socket, &[]);
            }
        }
    }

    pub fn finish_x11_startup_on_timeout(&mut self) {
        if self.pending_x11_startup.is_some() {
            tracing::warn!(
                "Xwayland startup timed out; launching pending applications without X11"
            );
            self.set_x11_display(None);
        }
    }

    pub fn set_bus(&mut self, bus: Option<String>) {
        self.bus = bus;
    }

    pub fn set_cursor_theme(&mut self, path: Option<PathBuf>) {
        self.cursor_theme = path;
        let name = self
            .cursor_theme
            .as_ref()
            .and_then(|path| path.file_name())
            .and_then(|name| name.to_str())
            .unwrap_or(uwu_preferences::cursors::BUILTIN);
        if let Some(theme) = &self.gtk_theme
            && let Err(error) = theme.update_cursor(name)
        {
            tracing::warn!(%error, "GTK cursor settings failed");
        }
    }

    pub fn publish_power(&self, mode: uwu_preferences::power::Mode, report: &str) {
        if let Some(theme) = &self.gtk_theme
            && let Err(error) = theme.publish("power.status", &format!("{}\n{report}", mode.id()))
        {
            tracing::warn!(%error,"Failed to publish power status");
        }
    }
    pub fn set_application_theme(&mut self, theme: &uwu_preferences::Theme) {
        if let Some(gtk_theme) = &mut self.gtk_theme
            && let Err(error) = gtk_theme.update(theme)
        {
            tracing::warn!(%error, "Unable to publish GTK theme");
        }
    }

    pub fn set_locale(&mut self, locale: uwu_preferences::LocalePreferences) {
        self.locale = locale;
    }

    pub fn set_live_design(&mut self, directory: PathBuf) {
        self.live_design = Some(directory);
    }

    pub fn set_live_theme(&mut self, path: Option<PathBuf>) {
        self.live_theme = path;
    }

    pub fn launch_files(&mut self, socket: &Path, target: Option<&OsStr>) {
        let args: Vec<OsString> = target.into_iter().map(OsStr::to_owned).collect();
        self.launch_builtin(socket, FILES_PROGRAM, &args);
    }

    pub fn removable_volume(&mut self, socket: &Path, key: &uwu_volumes::Key, eject: bool) {
        let Ok(key) = serde_json::to_string(key) else {
            return;
        };
        let args = [
            ".".into(),
            "--selection".into(),
            if eject {
                "volume-eject".into()
            } else {
                "volume-open".into()
            },
            key.into(),
        ];
        self.launch_builtin(socket, FILES_PROGRAM, &args);
    }

    pub fn launch_file_selection(
        &mut self,
        socket: &Path,
        directory: &Path,
        files: &[super::desktop::Entry],
        operation: &str,
    ) {
        let mut args = vec![
            directory.as_os_str().to_owned(),
            "--selection".into(),
            operation.into(),
        ];
        args.extend(files.iter().map(|file| file.path.as_os_str().to_owned()));
        self.launch_builtin(socket, FILES_PROGRAM, &args);
    }

    pub fn launch_clipboard_paste(
        &mut self,
        socket: &Path,
        directory: &Path,
        input: std::os::fd::OwnedFd,
        gnome: bool,
    ) {
        let operation = if gnome {
            "paste-gnome-stdin"
        } else {
            "paste-uri-stdin"
        };
        let args = [
            directory.as_os_str().to_owned(),
            "--selection".into(),
            operation.into(),
        ];
        self.launch_builtin_at(socket, FILES_PROGRAM, &args, None, Some(input));
    }

    pub fn launch_uri_move(
        &mut self,
        socket: &Path,
        directory: &Path,
        input: std::os::fd::OwnedFd,
    ) {
        let args = [
            directory.as_os_str().to_owned(),
            "--selection".into(),
            "move-uri-stdin".into(),
        ];
        self.launch_builtin_at(socket, FILES_PROGRAM, &args, None, Some(input));
    }

    pub fn launch_uri_dock_drop(
        &mut self,
        socket: &Path,
        target: crate::shell::dock::FileDropTarget,
        input: OwnedFd,
    ) {
        use crate::shell::dock::FileDropTarget;
        let home = gio::glib::home_dir();
        let (destination, kind) = match target {
            FileDropTarget::Trash => (home, "trash"),
            FileDropTarget::Terminal => (home, "terminal"),
            FileDropTarget::Files => (home, "files"),
            FileDropTarget::Folder(path) => {
                self.launch_uri_move(socket, &path, input);
                return;
            }
            FileDropTarget::Application(id) => {
                let Some(entry) = self.application_entry(&id) else {
                    self.launch_builtin(
                        socket,
                        FILES_PROGRAM,
                        &[
                            home.into_os_string(),
                            "--selection".into(),
                            "report-error".into(),
                            "Не найдена запись приложения для открытия файлов".into(),
                        ],
                    );
                    return;
                };
                (entry, "application")
            }
        };
        let args = [
            destination.into_os_string(),
            "--selection".into(),
            "dock-drop-stdin".into(),
            kind.into(),
        ];
        self.launch_builtin_at(socket, FILES_PROGRAM, &args, None, Some(input));
    }

    pub fn launch_builtin(&mut self, socket: &Path, name: &str, args: &[OsString]) {
        if name == TERMINAL_PROGRAM && args.is_empty() {
            let home = gio::glib::home_dir();
            self.launch_terminal(socket, &home);
        } else {
            self.launch_builtin_at(socket, name, args, None, None);
        }
    }

    pub fn launch_terminal(&mut self, socket: &Path, directory: &Path) {
        self.launch_builtin_at(
            socket,
            TERMINAL_PROGRAM,
            &["--working-directory".into(), directory.as_os_str().into()],
            Some(directory),
            None,
        );
    }

    fn launch_builtin_at(
        &mut self,
        socket: &Path,
        name: &str,
        args: &[OsString],
        directory: Option<&Path>,
        input: Option<std::os::fd::OwnedFd>,
    ) {
        let sibling = std::env::current_exe()
            .ok()
            .map(|path| path.with_file_name(name));
        let program = sibling
            .as_deref()
            .filter(|path| path.is_file())
            .map_or_else(|| OsStr::new(name), Path::as_os_str);
        let mut command = Command::new(program);
        command.env("GDK_BACKEND", "wayland");
        if let Some(directory) = directory {
            command.current_dir(directory);
        }
        if name == MONITOR_PROGRAM
            && let Some(channel) = (self.monitor_channel)()
        {
            command
                .env("UWU_MONITOR_CHANNEL", "2")
                .stdin(std::process::Stdio::from(channel));
        } else if let Some(input) = input {
            command.stdin(std::process::Stdio::from(input));
        }
        self.spawn(command, socket, args);
    }

    pub fn launch_desktop(&mut self, socket: &Path, id: &str) {
        if id == FILES_APP_ID {
            self.launch_files(socket, None);
        } else if id == MONITOR_APP_ID {
            self.launch_builtin(socket, MONITOR_PROGRAM, &[]);
        } else if id == TERMINAL_APP_ID {
            self.launch_builtin(socket, TERMINAL_PROGRAM, &[]);
        } else if id == VIEWER_APP_ID {
            self.launch_builtin(socket, "uwu-viewer", &[]);
        } else if id == SETTINGS_APP_ID {
            self.launch_builtin(socket, SETTINGS_PROGRAM, &[]);
        } else if id == uwu_screenshot::DESKTOP_ID {
            self.launch_builtin(socket, "uwu-screenshot", &[]);
        } else if let Some(entry) = self.application_entry(id) {
            self.launch(
                socket,
                OsStr::new("gio"),
                &["launch".into(), entry.into_os_string()],
            );
        } else {
            tracing::warn!(id, "Desktop entry unavailable");
        }
    }

    fn application_entry(&self, id: &str) -> Option<PathBuf> {
        if id == "Happ"
            && let Some(happ) = &self.happ
        {
            return Some(happ.desktop_entry());
        }
        desktop_entry(id)
    }

    pub fn open_entry(&mut self, socket: &Path, entry: &super::desktop::Entry) {
        use std::os::unix::fs::PermissionsExt;

        let path = &entry.path;
        if entry.directory {
            self.launch_files(socket, Some(path.as_os_str()));
            return;
        }

        let executable_launcher = path.extension() == Some(OsStr::new("desktop"))
            && path.metadata().is_ok_and(|metadata| {
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            });
        let action = if executable_launcher {
            "launch"
        } else {
            "open"
        };
        self.launch(socket, OsStr::new("gio"), &[action.into(), path.into()]);
    }

    pub fn launch(&mut self, socket: &Path, program: &OsStr, args: &[OsString]) {
        self.spawn(Command::new(program), socket, args);
    }

    fn spawn(&mut self, mut command: Command, socket: &Path, args: &[OsString]) {
        command.args(args);
        if let Some(pending) = self
            .pending_portals
            .as_mut()
            .or(self.pending_x11_startup.as_mut())
        {
            pending.push((command, socket.to_owned()));
            return;
        }
        self.configure_application(&mut command, socket);
        if let Some(path) = &self.live_theme {
            command.env("UWU_THEME", path);
        } else if let Some(directory) = &self.live_design {
            command.env("UWU_THEME", directory.join("theme.json"));
        }
        if let Some(directory) = &self.live_design {
            command.env("UWU_SETTINGS_DESIGN", directory);
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                tracing::warn!(program = ?command.get_program(), %error, "Application launch failed");
                return;
            }
        };
        let id = child.id();
        if let Some(pid) = i32::try_from(id).ok().and_then(Pid::from_raw)
            && let Ok(fd) = pidfd_open(pid, PidfdFlags::empty())
            && (self.register_exit)(fd, id)
        {
            self.children.insert(id, child);
            return;
        }

        // Older kernels and restricted Linux environments can reject pidfd_open.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}
