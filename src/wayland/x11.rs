use std::{
    fs,
    os::{fd::OwnedFd, unix::fs::PermissionsExt},
    process::Stdio,
    time::{Duration, Instant},
};

use smithay::{
    delegate_xwayland_shell,
    desktop::Window,
    reexports::{
        calloop::{
            LoopHandle, RegistrationToken,
            timer::{TimeoutAction, Timer},
        },
        wayland_server::{DisplayHandle, protocol::wl_surface::WlSurface},
    },
    utils::{Logical, Point, Rectangle},
    wayland::{
        selection::{
            SelectionTarget,
            data_device::{
                clear_data_device_selection, current_data_device_selection_userdata,
                request_data_device_client_selection, set_data_device_selection,
            },
            primary_selection::{
                clear_primary_selection, current_primary_selection_userdata,
                request_primary_client_selection, set_primary_selection,
            },
        },
        xwayland_shell::{XWaylandShellHandler, XWaylandShellState},
    },
    xwayland::{
        X11Surface, X11Wm, XWayland, XWaylandEvent, XwmHandler,
        xwm::{Reorder, ResizeEdge, WmWindowProperty, XwmId},
    },
};

use super::{
    ManagedWindow, Session,
    windows::{Mode, Placement, x11_content_area},
};

pub(super) struct X11 {
    shell: XWaylandShellState,
    wm: Option<X11Wm>,
    server: Option<RegistrationToken>,
    retry_pending: bool,
    retry_count: u8,
    ready_since: Option<Instant>,
    selection_serial: u64,
    x_selection: [Option<u64>; 2],
    native_mimes: [Vec<String>; 2],
}

impl X11 {
    pub(super) fn new(display: &DisplayHandle, server: Option<RegistrationToken>) -> Self {
        Self {
            shell: XWaylandShellState::new::<Session>(display),
            wm: None,
            server,
            retry_pending: false,
            retry_count: 0,
            ready_since: None,
            selection_serial: 0,
            x_selection: [None, None],
            native_mimes: Default::default(),
        }
    }
}

// Smithay publishes its own default name on the EWMH support window.
// Use a separate connection so X11 round trips never block the Wayland loop.
fn publish_wm_name(display: u32) -> Result<(), Box<dyn std::error::Error>> {
    use smithay::reexports::x11rb::{
        connect,
        connection::Connection,
        protocol::xproto::{AtomEnum, ConnectionExt, PropMode},
        wrapper::ConnectionExt as _,
    };
    let (conn, screen) = connect(Some(&format!(":{display}")))?;
    let root = conn.setup().roots[screen].root;
    let check = conn.intern_atom(false, b"_NET_SUPPORTING_WM_CHECK")?;
    let name = conn.intern_atom(false, b"_NET_WM_NAME")?;
    let utf8 = conn.intern_atom(false, b"UTF8_STRING")?;
    let property = conn
        .get_property(false, root, check.reply()?.atom, AtomEnum::WINDOW, 0, 1)?
        .reply()?;
    let window = property
        .value32()
        .and_then(|mut ids| ids.next())
        .ok_or("Missing EWMH window")?;
    conn.change_property8(
        PropMode::REPLACE,
        window,
        name.reply()?.atom,
        utf8.reply()?.atom,
        b"Paw Desktop",
    )?
    .check()?;
    Ok(())
}

impl Session {
    pub(super) fn register_xwayland(
        display: &DisplayHandle,
        loop_handle: &LoopHandle<'static, Session>,
    ) -> Result<RegistrationToken, Box<dyn std::error::Error>> {
        let (server, client) = XWayland::spawn(
            display,
            None,
            std::iter::empty::<(&str, &str)>(),
            false,
            Stdio::null(),
            Stdio::inherit(),
            |_| {},
        )?;
        let socket = format!("/tmp/.X11-unix/X{}", server.display_number());
        // Keep the socket closed to X11 clients until the WM can intercept
        // MapRequest. There is deliberately no abstract socket.
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o000))?;
        let timeout = loop_handle
            .insert_source(
                Timer::from_duration(Duration::from_secs(10)),
                |_, _, state| {
                    // Cancel the old startup before scheduling another server.
                    // A late Ready event must never install a second XWM.
                    if state.x11.wm.is_none() {
                        if let Some(token) = state.x11.server.take() {
                            state.loop_handle.remove(token);
                        }
                        state.launcher.finish_x11_startup_on_timeout();
                        state.schedule_x11_restart();
                    }
                    TimeoutAction::Drop
                },
            )
            .map_err(|error| error.error)?;
        let registration = loop_handle
            .insert_source(server, move |event, _, state| {
                state.loop_handle.remove(timeout);
                if state.x11.retry_pending { return; }
                match event {
                    XWaylandEvent::Ready {
                        x11_socket,
                        display_number,
                    } => {
                        let result =
                            X11Wm::start_wm(state.loop_handle(), x11_socket, client.clone());
                        match result {
                            Ok(wm) => {
                                state.x11.wm = Some(wm);
                                match fs::set_permissions(
                                    &socket,
                                    fs::Permissions::from_mode(0o600),
                                ) {
                                    Ok(()) => {
                                        state.x11.ready_since = Some(Instant::now());
                                        std::thread::spawn(move || {
                                            if let Err(error) = publish_wm_name(display_number) {
                                                tracing::warn!(%error, "Cannot publish Paw Desktop WM name");
                                            }
                                        });
                                        state.x11_restore_native_selections();
                                        state.launcher.set_x11_display(Some(display_number));
                                        tracing::info!(
                                            display_number,
                                            "X11 application support ready"
                                        );
                                    }
                                    Err(error) => {
                                        state.launcher.set_x11_display(None);
                                        tracing::warn!(%error, "Cannot admit clients to Xwayland");
                                        // Closing the server transport causes the WM disconnect
                                        // callback; it owns removal and the retry budget.
                                        if let Some(token) = state.x11.server.take() { state.loop_handle.remove(token); }
                                    }
                                }
                            }
                            Err(error) => {
                                state.launcher.set_x11_display(None);
                                tracing::warn!(%error, "Unable to start the X11 window manager");
                                state.schedule_x11_restart();
                            }
                        }
                    }
                    XWaylandEvent::Error => {
                        state.launcher.set_x11_display(None);
                        tracing::warn!("Xwayland exited during startup");
                        state.schedule_x11_restart();
                    }
                }
            });
        match registration {
            Ok(token) => Ok(token),
            Err(error) => {
                loop_handle.remove(timeout);
                Err(error.error.into())
            }
        }
    }

    /// One-shot recovery timer; never poll a running server. Do not retry
    /// indefinitely when the binary or graphics environment is broken.
    fn schedule_x11_restart(&mut self) {
        if self.x11.retry_pending {
            return;
        }
        self.launcher.set_x11_display(None);
        if self
            .x11
            .ready_since
            .take()
            .is_some_and(|at| at.elapsed() >= Duration::from_secs(60))
        {
            self.x11.retry_count = 0;
        }
        let retry = self.x11.retry_count < 3;
        let delay = if retry {
            let delay = Duration::from_secs(1 << self.x11.retry_count);
            self.x11.retry_count += 1;
            delay
        } else {
            tracing::warn!("Xwayland restart budget exhausted; native Wayland remains available");
            Duration::ZERO
        };
        self.x11.retry_pending = true;
        if let Err(error) =
            self.loop_handle()
                .insert_source(Timer::from_duration(delay), move |_, _, state| {
                    state.x11.retry_pending = false;
                    if let Some(token) = state.x11.server.take() {
                        state.loop_handle.remove(token);
                    }
                    state.x11.wm.take();
                    if !retry {
                        return TimeoutAction::Drop;
                    }
                    match Self::register_xwayland(&state.display, &state.loop_handle()) {
                        Ok(token) => state.x11.server = Some(token),
                        Err(error) => {
                            tracing::warn!(%error, "Cannot restart Xwayland");
                            state.schedule_x11_restart();
                        }
                    }
                    TimeoutAction::Drop
                })
        {
            self.x11.retry_pending = false;
            tracing::warn!(%error, "Cannot schedule Xwayland restart");
        }
    }

    pub(super) fn x11_raise_window(&mut self, surface: &X11Surface) {
        if let Some(wm) = self.x11.wm.as_mut()
            && let Err(error) = wm.raise_window(surface)
        {
            tracing::debug!(%error, "Cannot synchronize X11 stacking");
        }
    }

    fn x11_has_keyboard_focus(&self, xwm: XwmId) -> bool {
        !self.lock.locked()
            && self.x11.wm.as_ref().is_some_and(|wm| wm.id() == xwm)
            && self
                .seat
                .get_keyboard()
                .and_then(|keyboard| keyboard.current_focus())
                .is_some_and(|focus| matches!(focus, super::KeyboardFocus::X11(_, _)))
    }

    /// Keep a native selection announcement across Xwayland restarts. A new
    /// native selection supersedes any previous X11 compositor provider.
    pub(super) fn x11_native_selection(&mut self, target: SelectionTarget, mimes: Vec<String>) {
        let index = selection_index(target);
        self.x11.x_selection[index] = None;
        self.x11.native_mimes[index] = bridge_mimes(mimes);
        if let Some(wm) = self.x11.wm.as_mut() {
            let mimes = &self.x11.native_mimes[index];
            if let Err(error) = wm.new_selection(target, (!mimes.is_empty()).then(|| mimes.clone()))
            {
                tracing::debug!(%error, "Cannot announce Wayland selection to X11");
            }
        }
    }

    fn x11_restore_native_selections(&mut self) {
        for target in [SelectionTarget::Clipboard, SelectionTarget::Primary] {
            let mimes = self.x11.native_mimes[selection_index(target)].clone();
            self.x11_native_selection(target, mimes);
        }
    }

    pub(super) fn x11_read_selection(
        &mut self,
        target: SelectionTarget,
        serial: u64,
        mime: String,
        fd: OwnedFd,
    ) {
        if self.lock.locked() || self.x11.x_selection[selection_index(target)] != Some(serial) {
            return;
        }
        let handle = self.loop_handle();
        if let Some(wm) = self.x11.wm.as_mut()
            && let Err(error) = wm.send_selection(target, mime, fd, handle)
        {
            tracing::debug!(%error, "Cannot read X11 selection");
        }
    }

    fn x11_clear_selection(&mut self, target: SelectionTarget) {
        let index = selection_index(target);
        if self.x11.x_selection[index].take().is_none() {
            return;
        }
        // Only clear a provider owned by X11, never a newer native selection.
        use super::text_clipboard::ClipboardData;
        let x_owned = match target {
            SelectionTarget::Clipboard => current_data_device_selection_userdata(&self.seat)
                .is_some_and(|data| matches!(&*data, ClipboardData::X11(_))),
            SelectionTarget::Primary => current_primary_selection_userdata(&self.seat)
                .is_some_and(|data| matches!(&*data, ClipboardData::X11(_))),
        };
        if !x_owned {
            return;
        }
        match target {
            SelectionTarget::Clipboard => {
                clear_data_device_selection(&self.display, &self.seat);
                self.text_clipboard.update(None, &[]);
                self.file_clipboard_mime = None;
                self.shell.dock.clipboard_available = false;
                self.dirty = true;
            }
            SelectionTarget::Primary => clear_primary_selection(&self.display, &self.seat),
        }
    }

    fn x11_entry(&self, surface: &X11Surface) -> Option<&ManagedWindow> {
        self.dock_windows
            .iter()
            .find(|entry| entry.window.x11_surface() == Some(surface))
    }

    fn map_x11(&mut self, surface: X11Surface) {
        if self.x11_entry(&surface).is_some() {
            return;
        }
        let override_redirect = surface.is_override_redirect();
        let geometry = surface.geometry();
        let window = Window::new_x11_window(surface.clone());
        let parent = surface.is_transient_for().and_then(|id| {
            self.space
                .elements()
                .find(|candidate| candidate.x11_surface().is_some_and(|x| x.window_id() == id))
        });
        let work = parent
            .and_then(|parent| self.output_for_window(parent))
            .map_or(self.work_area, |(_, work, _)| *work);
        let area = x11_content_area(&window, work);
        let center = parent
            .and_then(|parent| self.space.element_geometry(parent))
            .unwrap_or(area);
        let location = if override_redirect {
            geometry.loc
        } else {
            let centered = center.loc
                + Point::from((
                    (center.size.w - geometry.size.w) / 2,
                    (center.size.h - geometry.size.h) / 2,
                ));
            Point::from((
                centered.x.clamp(
                    area.loc.x,
                    area.loc.x + (area.size.w - geometry.size.w).max(0),
                ),
                centered.y.clamp(
                    area.loc.y,
                    area.loc.y + (area.size.h - geometry.size.h).max(0),
                ),
            ))
        };
        if !override_redirect {
            let _ = surface.configure(Rectangle::new(location, geometry.size));
        }
        self.space.map_element(window.clone(), location, false);
        let id = self.shell.dock.register();
        self.dock_windows.push(ManagedWindow {
            application: None,
            workspace: self.workspace,
            hidden: Default::default(),
            id,
            window: window.clone(),
            minimized_at: None,
            placement: Placement::default(),
            last_geometry: None,
        });
        if !override_redirect {
            self.update_x11_metadata(&surface);
            self.shell.dock.visible(id, !window.bbox().is_empty());
            if !window.bbox().is_empty() {
                self.focus(Some(window));
                self.restore_login_window(id);
            }
        }
        self.dirty = true;
    }

    fn set_x11_mode(&mut self, surface: &X11Surface, mode: Mode, enabled: bool) {
        if self.lock.locked() || surface.is_override_redirect() {
            return;
        }
        if let Some(window) = self.x11_entry(surface).map(|entry| entry.window.clone()) {
            self.set_window_mode_for(&window, mode, enabled, None);
        }
    }

    fn update_x11_metadata(&mut self, surface: &X11Surface) {
        let Some(entry) = self
            .dock_windows
            .iter_mut()
            .find(|e| e.window.x11_surface() == Some(surface))
        else {
            return;
        };
        let app = crate::shell::dock::App::from_id(&surface.class());
        let name = app.as_ref().and_then(crate::shell::dock::App::session_id);
        if entry.application.as_deref() != name {
            entry.application = name.map(Into::into);
        }
        self.shell.dock.metadata(entry.id, app, &surface.title());
        self.dirty = true;
    }

    fn unmap_x11(&mut self, surface: &X11Surface) {
        let Some(index) = self
            .dock_windows
            .iter()
            .position(|entry| entry.window.x11_surface() == Some(surface))
        else {
            return;
        };
        let window = self.dock_windows[index].window.clone();
        self.cancel_x11_interaction(&window);
        let entry = self.dock_windows.remove(index);
        self.space.unmap_elem(&entry.window);
        self.shell.dock.remove(entry.id);
        let focus = self.seat.get_keyboard().and_then(|keyboard| {
            keyboard
                .current_focus()
                .map(smithay::reexports::wayland_server::protocol::wl_surface::WlSurface::from)
        });
        if !surface.is_override_redirect() && (focus.is_none() || focus == surface.wl_surface()) {
            self.focus(self.front_window());
        }
        self.dirty = true;
    }
}

impl XWaylandShellHandler for Session {
    fn xwayland_shell_state(&mut self) -> &mut XWaylandShellState {
        &mut self.x11.shell
    }

    fn surface_associated(&mut self, _: XwmId, wl_surface: WlSurface, surface: X11Surface) {
        if surface.is_mapped() || surface.is_override_redirect() {
            self.map_x11(surface.clone());
        }
        if !surface.is_override_redirect() {
            let window = self.x11_entry(&surface).map(|entry| entry.window.clone());
            if window.is_some() && surface.wl_surface() == Some(wl_surface) {
                self.focus(window);
            }
        }
    }
}

impl XwmHandler for Session {
    fn xwm_state(&mut self, _: XwmId) -> &mut X11Wm {
        self.x11
            .wm
            .as_mut()
            .expect("active Xwayland window manager")
    }

    fn new_window(&mut self, _: XwmId, _: X11Surface) {}

    fn new_override_redirect_window(&mut self, _: XwmId, _: X11Surface) {}

    fn map_window_request(&mut self, _: XwmId, surface: X11Surface) {
        match surface.set_mapped(true) {
            Ok(()) => self.map_x11(surface),
            Err(error) => tracing::debug!(%error, "Unable to map X11 window"),
        }
    }

    fn mapped_override_redirect_window(&mut self, _: XwmId, surface: X11Surface) {
        self.map_x11(surface);
    }

    fn unmapped_window(&mut self, _: XwmId, surface: X11Surface) {
        self.unmap_x11(&surface);
    }

    fn destroyed_window(&mut self, _: XwmId, surface: X11Surface) {
        self.unmap_x11(&surface);
    }

    fn configure_request(
        &mut self,
        _: XwmId,
        surface: X11Surface,
        x: Option<i32>,
        y: Option<i32>,
        width: Option<u32>,
        height: Option<u32>,
        _: Option<Reorder>,
    ) {
        let entry = self.x11_entry(&surface);
        if let Some((entry, area)) =
            entry.and_then(|entry| self.window_clip(&entry.window).map(|area| (entry, area)))
        {
            let content = if surface.is_fullscreen() {
                area
            } else {
                x11_content_area(&entry.window, area)
            };
            let _ = surface.configure(content);
            return;
        }
        let mut geometry = surface.geometry();
        geometry.loc.x = x.unwrap_or(geometry.loc.x);
        geometry.loc.y = y.unwrap_or(geometry.loc.y);
        if let Some(entry) = entry {
            let area = self
                .output_for_window(&entry.window)
                .map_or(self.work_area, |(_, work, _)| *work);
            let content = x11_content_area(&entry.window, area);
            if content.loc.y != area.loc.y {
                geometry.loc.y = geometry.loc.y.max(content.loc.y);
            }
        }
        geometry.size.w = width.map_or(geometry.size.w, |width| {
            width.clamp(1, u16::MAX.into()) as i32
        });
        geometry.size.h = height.map_or(geometry.size.h, |height| {
            height.clamp(1, u16::MAX.into()) as i32
        });
        let _ = surface.configure(geometry);
    }

    fn configure_notify(
        &mut self,
        _: XwmId,
        surface: X11Surface,
        geometry: Rectangle<i32, Logical>,
        _: Option<u32>,
    ) {
        let Some(entry) = self.x11_entry(&surface) else {
            return;
        };
        let window = entry.window.clone();
        if entry.minimized_at.is_none()
            && self.space.element_location(&window) != Some(geometry.loc)
        {
            self.space.map_element(window, geometry.loc, false);
        }
        self.dirty = true;
    }

    fn property_notify(&mut self, _: XwmId, surface: X11Surface, property: WmWindowProperty) {
        if matches!(property, WmWindowProperty::Title | WmWindowProperty::Class) {
            self.update_x11_metadata(&surface);
        } else if matches!(
            property,
            WmWindowProperty::MotifHints | WmWindowProperty::WindowType
        ) {
            self.dirty = true;
        }
    }

    fn maximize_request(&mut self, _: XwmId, surface: X11Surface) {
        self.set_x11_mode(&surface, Mode::Maximized, true);
    }

    fn unmaximize_request(&mut self, _: XwmId, surface: X11Surface) {
        self.set_x11_mode(&surface, Mode::Maximized, false);
    }

    fn fullscreen_request(&mut self, _: XwmId, surface: X11Surface) {
        self.set_x11_mode(&surface, Mode::Fullscreen, true);
    }

    fn unfullscreen_request(&mut self, _: XwmId, surface: X11Surface) {
        self.set_x11_mode(&surface, Mode::Fullscreen, false);
    }

    fn minimize_request(&mut self, _: XwmId, surface: X11Surface) {
        if self.lock.locked() || surface.is_override_redirect() {
            return;
        }
        if let Some(id) = self.x11_entry(&surface).map(|entry| entry.id) {
            self.minimize_dock_window(id);
        }
    }

    fn unminimize_request(&mut self, _: XwmId, surface: X11Surface) {
        if self.lock.locked() || surface.is_override_redirect() {
            return;
        }
        if let Some(id) = self.x11_entry(&surface).map(|entry| entry.id) {
            self.show_dock_window(id);
        }
    }

    fn resize_request(&mut self, _: XwmId, surface: X11Surface, button: u32, edge: ResizeEdge) {
        self.x11_client_interaction(&surface, button, Some(edge));
    }

    fn move_request(&mut self, _: XwmId, surface: X11Surface, button: u32) {
        self.x11_client_interaction(&surface, button, None);
    }

    fn allow_selection_access(&mut self, xwm: XwmId, _: SelectionTarget) -> bool {
        self.x11_has_keyboard_focus(xwm)
    }

    fn send_selection(&mut self, xwm: XwmId, target: SelectionTarget, mime: String, fd: OwnedFd) {
        if !self.x11_has_keyboard_focus(xwm) {
            return;
        }
        use super::text_clipboard::ClipboardData;
        let native = match target {
            SelectionTarget::Clipboard => {
                current_data_device_selection_userdata(&self.seat).map(|data| (*data).clone())
            }
            SelectionTarget::Primary => {
                current_primary_selection_userdata(&self.seat).map(|data| (*data).clone())
            }
        };
        if let Some(data) = native {
            if !matches!(&data, ClipboardData::X11(_)) {
                data.write(&mime, fd);
            }
        } else {
            // Smithay forwards the fd directly to the owning Wayland client.
            let result = match target {
                SelectionTarget::Clipboard => {
                    request_data_device_client_selection(&self.seat, mime, fd)
                        .map_err(|error| error.to_string())
                }
                SelectionTarget::Primary => request_primary_client_selection(&self.seat, mime, fd)
                    .map_err(|error| error.to_string()),
            };
            if let Err(error) = result {
                tracing::debug!(%error, "Cannot read Wayland selection for X11");
            }
        }
    }

    fn new_selection(&mut self, xwm: XwmId, target: SelectionTarget, mimes: Vec<String>) {
        if !self.x11_has_keyboard_focus(xwm) {
            // A rejected owner change invalidates a previous X11 offer: its
            // generation must not read bytes from the new unfocused owner.
            if self.x11.wm.as_ref().is_some_and(|wm| wm.id() == xwm) {
                self.x11_clear_selection(target);
            }
            return;
        }
        let mimes = bridge_mimes(mimes);
        if mimes.is_empty() {
            self.x11_clear_selection(target);
            return;
        }
        let index = selection_index(target);
        self.x11.selection_serial = self.x11.selection_serial.wrapping_add(1);
        let serial = self.x11.selection_serial;
        self.x11.x_selection[index] = Some(serial);
        self.x11.native_mimes[index].clear();
        let data = super::text_clipboard::ClipboardData::X11(serial);
        match target {
            SelectionTarget::Clipboard => {
                self.screenshot_generation = self.screenshot_generation.wrapping_add(1);
                self.text_clipboard.update(None, &mimes);
                self.file_clipboard = None;
                self.file_clipboard_mime = [
                    super::file_clipboard::COPIED_FILES,
                    super::file_clipboard::URI_LIST,
                ]
                .into_iter()
                .find(|mime| mimes.iter().any(|kind| kind == mime));
                self.shell.dock.clipboard_available = self.file_clipboard_mime.is_some();
                set_data_device_selection(&self.display, &self.seat, mimes, data);
                self.dirty = true;
            }
            SelectionTarget::Primary => {
                set_primary_selection(&self.display, &self.seat, mimes, data)
            }
        }
    }

    fn cleared_selection(&mut self, xwm: XwmId, target: SelectionTarget) {
        if self.x11.wm.as_ref().is_some_and(|wm| wm.id() == xwm) {
            self.x11_clear_selection(target);
        }
    }

    fn disconnected(&mut self, xwm: XwmId) {
        if !self.x11.wm.as_ref().is_some_and(|wm| wm.id() == xwm) {
            return;
        }
        self.launcher.set_x11_display(None);
        self.x11_clear_selection(SelectionTarget::Clipboard);
        self.x11_clear_selection(SelectionTarget::Primary);
        let surfaces: Vec<_> = self
            .dock_windows
            .iter()
            .filter_map(|entry| entry.window.x11_surface().cloned())
            .collect();
        for surface in surfaces {
            self.unmap_x11(&surface);
        }
        self.schedule_x11_restart();
    }
}

delegate_xwayland_shell!(Session);

fn selection_index(target: SelectionTarget) -> usize {
    match target {
        SelectionTarget::Clipboard => 0,
        SelectionTarget::Primary => 1,
    }
}

// Bound metadata and reject pathological atom names. Keep common text,
// images and other valid MIME representations rather than forcing UTF-8.
fn bridge_mimes(mimes: Vec<String>) -> Vec<String> {
    let mut result = Vec::new();
    for mime in mimes {
        if mime.len() <= 255
            && !mime.is_empty()
            && !mime.chars().any(char::is_control)
            && !result.contains(&mime)
        {
            result.push(mime);
            if result.len() >= 128 {
                break;
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bridge_rejects_bad_metadata_and_preserves_binary_types() {
        assert_eq!(
            bridge_mimes(vec![
                "text/plain".into(),
                "image/png".into(),
                "text/plain".into(),
                "\0bad".into(),
                "x".repeat(256)
            ]),
            vec!["text/plain".to_owned(), "image/png".to_owned()]
        );
        assert_eq!(
            bridge_mimes((0..200).map(|i| format!("application/x-{i}")).collect()).len(),
            128
        );
    }
}
