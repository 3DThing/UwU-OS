mod activation;
mod file_clipboard;
mod file_drag;
mod keyboard_focus;
pub(crate) mod monitor;
mod motion;
mod native_lock;
mod text_clipboard;
mod x11;
pub use keyboard_focus::KeyboardFocus;
pub mod windows;

use std::{
    collections::VecDeque,
    error::Error,
    ffi::OsString,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use smithay::{
    backend::{
        allocator::dmabuf::Dmabuf,
        renderer::utils::{on_commit_buffer_handler, with_renderer_surface_state},
    },
    delegate_compositor, delegate_data_device, delegate_dmabuf, delegate_output,
    delegate_primary_selection, delegate_seat, delegate_shm, delegate_xdg_shell,
    desktop::{
        PopupGrab, PopupKeyboardGrab, PopupKind, PopupManager, PopupPointerGrab,
        PopupUngrabStrategy, Space, Window, WindowSurfaceType, find_popup_root_surface,
        get_popup_toplevel_coords,
    },
    input::{
        Seat, SeatHandler, SeatState,
        keyboard::{Layout, XkbConfig},
        pointer::{CursorImageStatus, Focus, MotionEvent},
    },
    output::Output,
    reexports::{
        calloop::{EventLoop, Interest, LoopSignal, Mode, PostAction, generic::Generic},
        wayland_server::{
            Client, Display, DisplayHandle, Resource,
            backend::{ClientData, ClientId, DisconnectReason},
            protocol::{wl_buffer::WlBuffer, wl_seat::WlSeat, wl_surface::WlSurface},
        },
    },
    utils::{Logical, Point, Rectangle, SERIAL_COUNTER, Serial},
    wayland::seat::WaylandFocus,
    wayland::{
        buffer::BufferHandler,
        compositor::{
            CompositorClientState, CompositorHandler, CompositorState, SurfaceAttributes,
            get_children, get_parent, with_states,
        },
        dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier},
        output::OutputHandler,
        presentation::PresentationFeedbackCachedState,
        selection::{
            SelectionHandler,
            data_device::{DataDeviceHandler, DataDeviceState, set_data_device_focus},
            primary_selection::{
                PrimarySelectionHandler, PrimarySelectionState, set_primary_focus,
            },
        },
        shell::xdg::{
            Configure, PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler,
            XdgShellState, XdgToplevelSurfaceData,
        },
        shm::{ShmHandler, ShmState},
        socket::ListeningSocketSource,
    },
};

use crate::{
    shell::Shell,
    system::{
        indicators,
        tray::{Operation, TrayServices},
    },
};

pub(crate) mod sleep_windows;
mod workspaces;

struct StandaloneConfirmation;

struct ManagedWindow {
    application: Option<Box<str>>,
    workspace: usize,
    hidden: workspaces::Hidden,
    id: u64,
    window: Window,
    minimized_at: Option<Point<i32, Logical>>,
    placement: windows::Placement,
    last_geometry: Option<Rectangle<i32, Logical>>,
}

struct CaptureKey {
    keycode: u32,
    symbol: Option<u32>,
    modifiers: uwu_preferences::Modifiers,
}

impl CaptureKey {
    fn resolve(keyboard: &uwu_preferences::Keyboard) -> Option<Self> {
        let shortcut = keyboard.legacy_screenshot_shortcut()?;
        Some(Self {
            keycode: u32::from(shortcut.keycode),
            symbol: shortcut
                .symbol
                .as_deref()
                .map(|name| smithay::input::keyboard::xkb::keysym_from_name(name, 0).raw()),
            modifiers: shortcut.modifiers,
        })
    }
}

pub struct Session {
    pub(crate) saver_limit: u8,
    pub(crate) saver_cores: Option<std::num::NonZeroU32>,
    pub(crate) power_worker: Option<crate::system::power::Worker>,
    pub display: DisplayHandle,
    monitor_visibility: monitor::Subscribers,
    pub(crate) outputs_control: Option<crate::backend::drm::Control>,
    pub socket: PathBuf,
    pub stop: LoopSignal,
    pub fatal_error: Option<Box<dyn Error>>,
    pub started: Instant,
    pub dirty: bool,
    pub(crate) dirty_outputs: Vec<Output>,
    pub(crate) cursor_outputs: Vec<Output>,
    pub cursor_image: CursorImageStatus,
    pub cursor_timer: bool,
    pub(crate) motion: motion::Motion,
    pub(crate) levels: crate::system::levels::Controls,
    pub(crate) osd: crate::shell::osd::Overlay,
    pub(crate) panel_animation_timer: bool,
    pub(crate) dock_preview_timer: bool,
    pub(crate) cursor_extent: i32,
    pub(crate) cursor_changed: bool,
    pub(crate) visual: crate::system::preferences::VisualSettings,
    pub(crate) idle: crate::system::idle::Idle,
    pub night_light: Option<uwu_preferences::display::NightLight>,
    pub night_strength: u8,
    pub resize_nested: bool,
    pub refresh_output: bool,
    pub(crate) power_events:
        Option<smithay::reexports::calloop::channel::Sender<crate::system::session_power::Event>>,
    pub(crate) autostart: crate::system::autostart::Autostart,
    pub(crate) sleep: crate::system::session_power::SleepController,
    // Native DRM lock; never claim protection for a nested host window.
    pub(crate) lock: uwu_session_lock::Lock,
    pub(crate) lock_view: crate::shell::session_lock::View,
    pub(crate) native_lock: native_lock::NativeLock,
    pub(crate) native_seat_active: bool,
    pub layout_shortcut_preset: Option<uwu_preferences::LayoutShortcutPreset>,
    pub layout_shortcut: Option<uwu_preferences::Shortcut>,
    keyboard_defaults: uwu_preferences::Keyboard,
    applied_keyboard: uwu_preferences::Keyboard,
    workspace: usize,
    workspace_count: usize,
    login_windows: sleep_windows::LoginWindows,
    sleep_windows: Option<Vec<sleep_windows::SavedWindow>>,

    pub(crate) resolved_system_bindings: crate::system::shortcuts::Index,
    pub(crate) pointers: crate::backend::pointer::Devices,
    pub(crate) excluded_commands: Vec<uwu_preferences::shortcuts::Command>,
    capture_key: Option<CaptureKey>,
    pub(crate) switch_vt: Option<Box<dyn FnMut(i32)>>,
    pub request_redraw: Option<Redraw>,
    pub(crate) shutdown_backend: Option<Box<dyn FnOnce()>>,
    pub shell: Shell,
    tray_services: TrayServices,
    indicators: Option<indicators::Indicators>,
    pub(crate) notifications: Option<crate::system::notifications::Center>,
    application_bus: Option<crate::system::application_bus::ApplicationBus>,
    indicator_request: Option<u64>,
    pub launcher: crate::system::launch::Launcher,
    pub video_capture: Option<uwu_screenshot::video::Recording>,
    pub screenshot_generation: u64,
    pub space: Space<Window>,
    dock_windows: Vec<ManagedWindow>,
    work_area: Rectangle<i32, Logical>,
    fullscreen_area: Rectangle<i32, Logical>,
    output_areas: Vec<OutputArea>,
    interaction: Option<windows::Interaction>,
    pressed_x11_control: Option<(Window, windows::X11Control)>,
    pub seat: Seat<Self>,
    pub popups: PopupManager,
    popup_grab: Option<PopupGrab<Self>>,
    pub(crate) popup_overlay_active: bool,
    popup_input_serials: VecDeque<(Serial, WlSurface, Instant)>,
    compositor: CompositorState,
    xdg_shell: XdgShellState,
    xdg_foreign: smithay::wayland::xdg_foreign::XdgForeignState,
    x11: x11::X11,
    shm: ShmState,
    pub(crate) dmabuf_state: DmabufState,
    pub(crate) syncobj: Option<smithay::wayland::drm_syncobj::DrmSyncobjState>,
    loop_handle: smithay::reexports::calloop::LoopHandle<'static, Session>,
    pub(crate) dmabuf_import: Option<BufferImport>,
    seats: SeatState<Self>,
    shortcuts_inhibit: smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitState,
    data_device: DataDeviceState,
    primary_selection: PrimarySelectionState,
    text_clipboard: text_clipboard::TextClipboard,
    file_clipboard: Option<file_clipboard::FileClipboard>,
    file_clipboard_mime: Option<&'static str>,
    file_drag: file_drag::FileDrag,
}

// Conservative symmetric damage covers any hotspot of the loaded theme.
// Include a pixel for rounding fractional logical coordinates.
fn cursor_damage(point: Point<f64, Logical>, extent: i32) -> Rectangle<i32, Logical> {
    let point = point.to_i32_round::<i32>();
    let extent = extent.clamp(1, 512) + 1;
    Rectangle::new(
        (
            point.x.saturating_sub(extent),
            point.y.saturating_sub(extent),
        )
            .into(),
        (2 * extent + 1, 2 * extent + 1).into(),
    )
}

fn empty_surface_attributes(attrs: &SurfaceAttributes) -> bool {
    attrs.buffer.is_none()
        && attrs.buffer_delta.is_none()
        && attrs.damage.is_empty()
        && attrs.frame_callbacks.is_empty()
}

impl Session {
    // Global invalidation is reserved for shell/layout changes. Local changes
    // accumulate output handles until the main loop dispatches one redraw.
    pub(crate) fn invalidate_output(&mut self, output: Output) {
        if !self.dirty && !self.dirty_outputs.contains(&output) {
            self.dirty_outputs.push(output);
        }
    }

    fn invalidate_region(&mut self, region: Rectangle<i32, Logical>) {
        if self.dirty || region.is_empty() {
            return;
        }
        for output in self.space.outputs() {
            if self
                .space
                .output_geometry(output)
                .is_some_and(|geometry| geometry.overlaps(region))
                && !self.dirty_outputs.contains(output)
            {
                self.dirty_outputs.push(output.clone());
            }
        }
    }

    pub(crate) fn invalidate_primary(&mut self) {
        let output = self.space.outputs().next().cloned();
        if let Some(output) = output {
            self.invalidate_output(output);
        }
    }

    fn invalidate_cursor_at(&mut self, point: Point<f64, Logical>) {
        if self.dirty {
            return;
        }
        if matches!(self.cursor_image, CursorImageStatus::Surface(_))
            || self.client_drag_icon().is_some()
            || self.desktop_drag_icon().is_some()
        {
            // Client cursor/drag trees may extend arbitrarily beyond the hotspot.
            self.dirty = true;
            return;
        }
        let region = cursor_damage(point, self.cursor_extent);
        for output in self.space.outputs() {
            if self
                .space
                .output_geometry(output)
                .is_some_and(|geometry| geometry.overlaps(region))
                && !self.dirty_outputs.contains(output)
                && !self.cursor_outputs.contains(output)
            {
                self.cursor_outputs.push(output.clone());
            }
        }
    }

    pub(crate) fn invalidate_cursor(&mut self) {
        if let Some(pointer) = self.seat.get_pointer() {
            self.invalidate_cursor_at(pointer.current_location());
        }
    }

    pub(crate) fn effective_cursor_image(
        &self,
        position: Point<f64, Logical>,
    ) -> CursorImageStatus {
        if self.lock.locked() {
            use cursor_icon::CursorIcon;
            // Never use client-owned cursor surfaces on the protected scene.
            let icon = self
                .space
                .outputs()
                .filter_map(|out| self.space.output_geometry(out))
                .find_map(|rect| {
                    let p = position - rect.loc.to_f64();
                    if self.lock_view.status != crate::shell::session_lock::Status::Checking
                        && crate::shell::session_lock::password_hit(
                            rect.size.w,
                            rect.size.h,
                            p.x,
                            p.y,
                        )
                    {
                        Some(CursorIcon::Text)
                    } else if (self.lock_view.button_enabled()
                        && crate::shell::session_lock::unlock_hit(
                            rect.size.w,
                            rect.size.h,
                            p.x,
                            p.y,
                        ))
                        || crate::shell::session_lock::layout_hit(
                            rect.size.w,
                            rect.size.h,
                            p.x,
                            p.y,
                        )
                    {
                        Some(CursorIcon::Pointer)
                    } else {
                        None
                    }
                })
                .unwrap_or(CursorIcon::Default);
            return CursorImageStatus::Named(icon);
        }
        let overlay = self.shell.open
            || self.shell.tray.open.is_some()
            || self.shell.screenshot.blocks_pointer(
                position.to_i32_round(),
                self.space
                    .outputs()
                    .next()
                    .and_then(|output| self.space.output_geometry(output))
                    .map(|rect| rect.size)
                    .unwrap_or_default(),
            );
        let name_editor = !overlay
            && self.shell.dock.desktop.editing_name()
            && self.shell_visible()
            && self
                .space
                .outputs()
                .next()
                .and_then(|output| self.space.output_geometry(output))
                .is_some_and(|rect| {
                    self.shell
                        .dock
                        .desktop
                        .name_editor_hit(rect.size, position - rect.loc.to_f64())
                })
            && self.popup_surface_under(position).is_none();
        let icon = if overlay {
            Some(cursor_icon::CursorIcon::Default)
        } else if name_editor {
            Some(cursor_icon::CursorIcon::Text)
        } else {
            self.resize_cursor(position)
        };
        icon.map(CursorImageStatus::Named)
            .unwrap_or_else(|| self.cursor_image.clone())
    }

    pub(crate) fn invalidate_cursor_motion(
        &mut self,
        old: Point<f64, Logical>,
        new: Point<f64, Logical>,
    ) {
        if old == new || self.dirty {
            return;
        }
        // A hidden pointer can still become a visible resize/overlay cursor.
        // Skip motion only when neither position resolves to a visible image
        // and there is no moving drag icon. Input itself is still delivered.
        if matches!(self.cursor_image, CursorImageStatus::Hidden)
            && self.client_drag_icon().is_none()
            && self.desktop_drag_icon().is_none()
            && matches!(self.effective_cursor_image(old), CursorImageStatus::Hidden)
            && matches!(self.effective_cursor_image(new), CursorImageStatus::Hidden)
        {
            return;
        }
        tracing::debug!(target: "uwu_redraw", reason = "cursor_motion", "Redraw event");
        self.invalidate_cursor_at(old);
        self.invalidate_cursor_at(new);
    }

    pub fn new(
        event_loop: &EventLoop<'static, Self>,
        display: Display<Self>,
        command: Vec<OsString>,
        native: bool,
    ) -> Result<Self, Box<dyn Error>> {
        let handle = display.handle();
        let listener = ListeningSocketSource::new_auto()?;
        let socket = PathBuf::from(listener.socket_name());
        event_loop
            .handle()
            .insert_source(listener, |stream, _, state| {
                let client = ClientState {
                    compositor: CompositorClientState::default(),
                    clipboard: state.text_clipboard.client(),
                };
                if let Err(error) = state.display.insert_client(stream, Arc::new(client)) {
                    eprintln!("Unable to accept Wayland client: {error}");
                }
            })
            .map_err(|error| error.error)?;
        event_loop
            .handle()
            .insert_source(
                Generic::new(display, Interest::READ, Mode::Level),
                |_, display, state| {
                    // Dispatch borrows the display without moving it out of the registered source.
                    unsafe { display.get_mut() }.dispatch_clients(state)?;
                    Ok(PostAction::Continue)
                },
            )
            .map_err(|error| error.error)?;

        let mut seats = SeatState::new();
        smithay::wayland::cursor_shape::CursorShapeManagerState::new::<Self>(&handle);
        let mut seat = seats.new_wl_seat(&handle, "uwu-nested");
        let keyboard_defaults = uwu_preferences::Keyboard::session_defaults();
        let keyboard = seat.add_keyboard(
            XkbConfig {
                rules: &keyboard_defaults.rules,
                model: &keyboard_defaults.model,
                layout: &keyboard_defaults.layouts,
                variant: &keyboard_defaults.variants,
                options: Some(keyboard_defaults.xkb_options()),
            },
            keyboard_defaults.repeat_delay_ms as i32,
            keyboard_defaults.repeat_rate as i32,
        )?;
        let (tray_services, updates) = TrayServices::start();
        event_loop
            .handle()
            .insert_source(updates, |event, _, state| {
                let revision = state.shell.tray.revision;
                let smithay::reexports::calloop::channel::Event::Msg(update) = event else {
                    return;
                };
                if matches!(update, crate::system::tray::Update::PowerSourceChanged) {
                    if state.power_worker.is_some() {
                        state.refresh_power();
                    }
                    return;
                }
                if state.shell.tray.update(update) {
                    if revision != state.shell.tray.revision
                        && matches!(
                            state.shell.menu.pressed,
                            Some(crate::shell::Action::TrayRow(_))
                        )
                    {
                        state.shell.menu.pressed = None;
                    }
                    state.invalidate_primary();
                }
            })
            .map_err(|error| error.error)?;
        let mut launcher = crate::system::launch::Launcher::new(event_loop);
        let x11_server = match Self::register_xwayland(&handle, &event_loop.handle()) {
            Ok(token) => {
                launcher.wait_for_x11();
                Some(token)
            }
            Err(error) => {
                tracing::warn!(%error, "X11 applications are unavailable");
                None
            }
        };
        use crate::system::{application_bus::ApplicationBus, notifications::Center};
        // Native logins use the real session bus. Nested sessions (and concurrent
        // desktops that already own Notifications) must not steal the host's name.
        let native_services = if native {
            (|| -> Result<_, Box<dyn Error>> {
                let bus = ApplicationBus::native()?;
                let center = Center::attach(event_loop, bus.address())?;
                Ok((bus, center))
            })()
            .inspect_err(|error| {
                tracing::warn!(%error,
                "Cannot own Notifications on the user bus; isolating UwU applications")
            })
            .ok()
        } else {
            None
        };
        let (bus, center) = match native_services {
            Some(services) => services,
            None => {
                let bus = ApplicationBus::start(|command| {
                    launcher.configure_application(command, &socket);
                })?;
                let center = Center::attach(event_loop, bus.address())?;
                (bus, center)
            }
        };
        // Do not launch clients onto a bus without Paw registered: D-Bus would
        // otherwise auto-activate an incompatible installed notification daemon.
        let application_bus = Some(bus);
        let notifications = Some(center);
        let indicators = match application_bus
            .as_ref()
            .map(|bus| indicators::Indicators::start(bus.address()))
        {
            Some(Ok((service, events))) => {
                event_loop
                    .handle()
                    .insert_source(events, |event, _, state| {
                        use smithay::reexports::calloop::channel::Event;
                        match event {
                            Event::Msg(indicators::Update::Items(items)) => {
                                state.shell.indicators.replace(items);
                                state.shell.indicators.publish(&state.socket);
                                if let Some(crate::shell::tray::Item::Application(id)) =
                                    state.shell.tray.open
                                    && !state
                                        .shell
                                        .indicators
                                        .entries
                                        .iter()
                                        .any(|item| item.id == id)
                                {
                                    state.close_tray();
                                    state.focus(state.front_window());
                                }
                                state.dirty = true;
                            }
                            Event::Msg(indicators::Update::Menu {
                                id,
                                parent,
                                entries,
                            }) if state.indicator_request == Some(id) => {
                                if let Some(title) = state
                                    .shell
                                    .indicators
                                    .entries
                                    .iter()
                                    .find(|item| item.id == id)
                                    .map(|item| item.title.clone())
                                {
                                    if state.shell.tray.open
                                        != Some(crate::shell::tray::Item::Application(id))
                                        && let Some(operation) = state.shell.tray.close()
                                    {
                                        state.tray_services.cleanup(operation);
                                    }
                                    state.shell.open = false;
                                    state.shell.tray.app_menu(id, parent, title, entries);
                                    state.sync_tray_details();
                                    state.shell.menu.hovered = None;
                                    state.shell.menu.pressed = None;
                                    state.focus(None);
                                }
                            }
                            _ => {}
                        }
                    })
                    .map_err(|error| error.error)?;
                Some(service)
            }
            Some(Err(error)) => {
                tracing::warn!(%error, "Application indicators unavailable");
                None
            }
            None => None,
        };
        launcher.set_bus(application_bus.as_ref().map(|bus| bus.address().into()));
        seat.add_pointer();

        let shortcuts_inhibit =
            smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitState::new::<Self>(
                &handle,
            );
        let initial_layouts = keyboard_defaults.layouts.clone();
        let mut session = Self {
            cursor_image: CursorImageStatus::default_named(),
            cursor_timer: false,
            motion: Default::default(),
            levels: crate::system::levels::Controls::new(event_loop)?,
            osd: Default::default(),
            panel_animation_timer: false,
            dock_preview_timer: false,
            cursor_extent: 512,
            cursor_changed: false,
            compositor: CompositorState::new::<Self>(&handle),
            xdg_shell: XdgShellState::new::<Self>(&handle),
            xdg_foreign: smithay::wayland::xdg_foreign::XdgForeignState::new::<Self>(&handle),
            shm: ShmState::new::<Self>(&handle, vec![]),
            dmabuf_state: DmabufState::new(),
            syncobj: None,
            loop_handle: event_loop.handle(),
            dmabuf_import: None,
            data_device: DataDeviceState::new::<Self>(&handle),
            primary_selection: PrimarySelectionState::new::<Self>(&handle),
            text_clipboard: text_clipboard::TextClipboard::attach(event_loop)?,
            file_clipboard: None,
            file_clipboard_mime: None,
            file_drag: file_drag::FileDrag::attach(event_loop)?,
            display: handle.clone(),
            socket,
            stop: event_loop.get_signal(),
            started: Instant::now(),
            fatal_error: None,
            dirty: true,
            dirty_outputs: Vec::new(),
            cursor_outputs: Vec::new(),
            power_worker: None,
            saver_cores: None,
            saver_limit: uwu_preferences::power::DEFAULT_LIMIT,
            visual: Default::default(),
            idle: Default::default(),
            night_light: None,
            night_strength: 0,
            resize_nested: false,
            video_capture: None,
            screenshot_generation: 0,
            layout_shortcut_preset: keyboard_defaults.layout_shortcut_preset(),
            layout_shortcut: None,
            applied_keyboard: keyboard_defaults.clone(),
            pointers: Default::default(),
            excluded_commands: Vec::new(),
            capture_key: CaptureKey::resolve(&keyboard_defaults),
            workspace: 0,
            monitor_visibility: Default::default(),
            outputs_control: None,
            workspace_count: 1,
            login_windows: Default::default(),
            sleep_windows: None,

            resolved_system_bindings: crate::system::shortcuts::resolve(
                &keyboard_defaults.bindings,
            ),
            keyboard_defaults,
            switch_vt: None,
            request_redraw: None,
            shutdown_backend: None,
            refresh_output: false,
            power_events: None,
            autostart: Default::default(),
            sleep: Default::default(),
            lock: Default::default(),
            lock_view: Default::default(),
            native_lock: Default::default(),
            native_seat_active: false,
            shell: Shell::new(command),
            tray_services,
            indicators,
            notifications,
            application_bus,
            indicator_request: None,
            launcher,
            space: Space::default(),
            dock_windows: Vec::new(),
            x11: x11::X11::new(&handle, x11_server),
            fullscreen_area: Rectangle::default(),
            output_areas: Vec::new(),
            work_area: Rectangle::default(),
            interaction: None,
            pressed_x11_control: None,
            seat,
            shortcuts_inhibit,
            seats,
            popups: PopupManager::default(),
            popup_grab: None,
            popup_overlay_active: false,
            popup_input_serials: VecDeque::new(),
        };
        session.shell.indicators.publish(&session.socket);
        let codes: Vec<_> = initial_layouts.split(',').collect();
        session.sync_layout_list(&keyboard, &codes);
        if let Ok(preferences) = uwu_preferences::Preferences::load() {
            session.saver_cores = preferences.saver_cpu_cores;
            session.saver_limit = preferences.saver_limit();
            session.levels.set_power_mode(preferences.power_mode);
            session.pointers.update(preferences.pointer);
            session
                .shell
                .tray
                .power_settings(preferences.power_mode, preferences.panels.battery_percent);
            session.motion.configure(
                preferences
                    .power_mode
                    .window_duration(preferences.window_animation_ms),
            );
            if let Err(error) = session.apply_keyboard(preferences.keyboard) {
                tracing::warn!(%error, "Ignoring invalid keyboard preferences");
            }
        }
        Ok(session)
    }

    pub fn apply_keyboard(
        &mut self,
        config: Option<uwu_preferences::Keyboard>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let previous = &self.applied_keyboard;
        let config = match config {
            Some(mut config) => {
                config.apply_default_layout_shortcut();
                if config == *previous {
                    return Ok(());
                }
                config
            }
            None if previous == &self.keyboard_defaults => return Ok(()),
            None => self.keyboard_defaults.clone(),
        };
        let Some(keyboard) = self.seat.get_keyboard() else {
            return Ok(());
        };
        let keymap_changed = config.model != previous.model
            || config.rules != previous.rules
            || (
                config.layouts.as_str(),
                config.variants.as_str(),
                config.options.as_str(),
            ) != (
                previous.layouts.as_str(),
                previous.variants.as_str(),
                previous.options.as_str(),
            );
        let repeat_changed = (config.repeat_rate, config.repeat_delay_ms)
            != (previous.repeat_rate, previous.repeat_delay_ms);
        if keymap_changed {
            let active = keyboard.with_xkb_state(self, |context| {
                context.xkb().lock().unwrap().active_layout()
            });
            let next = self
                .applied_keyboard
                .layout_pairs()
                .nth(active.0 as usize)
                .and_then(|current| config.layout_pairs().position(|pair| pair == current));
            keyboard.set_xkb_config(
                self,
                XkbConfig {
                    rules: &config.rules,
                    model: &config.model,
                    layout: &config.layouts,
                    variant: &config.variants,
                    options: Some(config.xkb_options()),
                },
            )?;
            if let Some(next) = next {
                keyboard
                    .with_xkb_state(self, |mut context| context.set_layout(Layout(next as u32)));
            }
            self.sync_layout_list(&keyboard, &config.layouts.split(',').collect::<Vec<_>>());
        }
        if repeat_changed {
            keyboard.change_repeat_info(config.repeat_rate as i32, config.repeat_delay_ms as i32);
        }
        self.layout_shortcut_preset = config.layout_shortcut_preset();
        self.layout_shortcut.clone_from(&config.shortcut);
        if self.shell.dock.system_bindings != config.bindings {
            self.resolved_system_bindings = crate::system::shortcuts::resolve(&config.bindings);
            self.shell.dock.system_bindings.clone_from(&config.bindings);
            self.shell.dock.system_bindings_revision =
                self.shell.dock.system_bindings_revision.wrapping_add(1);
            self.dirty = true;
        }
        self.capture_key = CaptureKey::resolve(&config);
        self.applied_keyboard = config;
        self.refresh_exceptions(
            keyboard
                .current_focus()
                .as_ref()
                .map(KeyboardFocus::surface),
        );
        self.dirty |= keymap_changed;
        Ok(())
    }

    fn sync_layout_list(
        &mut self,
        keyboard: &smithay::input::keyboard::KeyboardHandle<Self>,
        codes: &[&str],
    ) {
        let (layouts, active) = keyboard.with_xkb_state(self, |context| {
            let state = context.xkb().lock().unwrap();
            let layouts = state
                .layouts()
                .map(|index| {
                    let name = state.layout_name(index).to_owned();
                    let code = match codes.get(index.0 as usize).copied() {
                        Some("us" | "gb") => "EN".into(),
                        Some(code) => code
                            .chars()
                            .filter(char::is_ascii_alphabetic)
                            .take(3)
                            .collect::<String>()
                            .to_uppercase(),
                        None => (index.0 + 1).to_string(),
                    };
                    (index, name, code)
                })
                .collect();
            (layouts, state.active_layout())
        });
        self.shell.tray.set_layouts(layouts, active);
    }

    pub fn change_layout(&mut self, layout: Option<Layout>) {
        if let Some(keyboard) = self.seat.get_keyboard() {
            keyboard.with_xkb_state(self, |mut context| {
                if let Some(layout) = layout {
                    context.set_layout(layout);
                } else {
                    context.cycle_next_layout();
                }
            });
            self.sync_layout();
        }
    }

    pub fn sync_layout(&mut self) {
        if let Some(keyboard) = self.seat.get_keyboard() {
            let layout = keyboard.with_xkb_state(self, |context| {
                context.xkb().lock().unwrap().active_layout()
            });
            self.dirty |= self.shell.tray.set_active_layout(layout);
        }
    }

    pub fn tray_operation(&mut self, operation: Operation) {
        let service = operation.service();
        if self.shell.tray.begin(service) && !self.tray_services.send(operation) {
            self.shell.tray.update(crate::system::tray::Update::Done(
                service,
                Err("Системная служба недоступна".into()),
            ));
        }
    }

    pub fn configure_portals(
        &self,
        event_loop: &EventLoop<Session>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let shared = self
            .application_bus
            .as_ref()
            .is_some_and(|bus| bus.is_native());
        use smithay::reexports::calloop::channel;
        let (done, source) = channel::channel::<()>();
        event_loop
            .handle()
            .insert_source(source, |_, _, state| state.launcher.portals_ready())
            .map_err(|e| e.error)?;
        let prepare = self
            .launcher
            .configure_portal_activation(&self.socket, shared);
        gio::spawn_blocking(move || {
            prepare();
            drop(done);
        });
        Ok(())
    }

    pub fn application_bus(&self) -> Option<&str> {
        self.application_bus.as_ref().map(|bus| bus.address())
    }

    pub fn indicator_click(&mut self, id: u64, action: indicators::Click, x: i32, y: i32) {
        if matches!(
            action,
            indicators::Click::Activate | indicators::Click::Menu | indicators::Click::Submenu(_)
        ) {
            self.indicator_request = Some(id);
        }
        if let Some(service) = &self.indicators {
            service.click(id, action, x, y);
        }
    }

    pub fn cancel_indicator_request(&mut self) {
        if self.indicator_request.take().is_some()
            && let Some(service) = &self.indicators
        {
            service.dismiss();
        }
    }

    fn sync_tray_details(&mut self) {
        let epoch = self.tray_services.set_details(
            self.shell
                .tray
                .open
                .and_then(crate::shell::tray::Item::service),
        );
        self.shell.tray.set_detail_epoch(epoch);
    }

    pub fn close_tray(&mut self) {
        self.cancel_indicator_request();
        let cleanup = self.shell.tray.close();
        self.sync_tray_details();
        if let Some(operation) = cleanup {
            self.tray_services.cleanup(operation);
        }
    }

    pub fn toggle_tray(&mut self, item: crate::shell::tray::Item) {
        self.cancel_indicator_request();
        let cleanup = self.shell.tray.toggle(item);
        self.sync_tray_details();
        if let Some(operation) = cleanup {
            self.tray_services.cleanup(operation);
        }
    }

    /// Only serials of actual input delivered to the requesting client can authorize a popup grab.
    pub(crate) fn record_popup_input(&mut self, serial: Serial, focus: Option<WlSurface>) {
        const MAX_SERIALS: usize = 64;
        const MAX_AGE: Duration = Duration::from_secs(5);
        if self.lock.locked() {
            return;
        }
        let Some(focus) = focus else { return };
        while self
            .popup_input_serials
            .front()
            .is_some_and(|(_, _, at)| at.elapsed() > MAX_AGE)
            || self.popup_input_serials.len() >= MAX_SERIALS
        {
            self.popup_input_serials.pop_front();
        }
        self.popup_input_serials
            .push_back((serial, focus, Instant::now()));
    }

    fn valid_popup_serial(&self, serial: Serial, root: &WlSurface) -> bool {
        !self.lock.locked()
            && self
                .popup_input_serials
                .iter()
                .rev()
                .any(|(input, surface, at)| {
                    *input == serial
                        && at.elapsed() <= Duration::from_secs(5)
                        && surface.id().same_client_as(&root.id())
                })
    }

    pub(crate) fn popup_grab_active(&self) -> bool {
        self.popup_grab.as_ref().is_some_and(|grab| {
            !grab.has_ended()
                && (self
                    .seat
                    .get_keyboard()
                    .is_some_and(|device| device.has_grab(grab.serial()))
                    || self
                        .seat
                        .get_pointer()
                        .is_some_and(|device| device.has_grab(grab.serial())))
        })
    }

    fn constrain_popup(&self, popup: &PopupSurface) {
        let kind = PopupKind::Xdg(popup.clone());
        let Ok(root) = find_popup_root_surface(&kind) else {
            return;
        };
        let Some(window) = self.space.elements().find(|window| {
            window
                .toplevel()
                .is_some_and(|top| top.wl_surface() == &root)
        }) else {
            return;
        };
        let Some(geometry) = self.space.element_geometry(window) else {
            return;
        };
        let mut target = self
            .output_for_window(window)
            .map(|(_, _, full)| *full)
            .unwrap_or(self.fullscreen_area);
        if target.size.is_empty() {
            return;
        }
        target.loc -= geometry.loc + get_popup_toplevel_coords(&kind);
        popup.with_pending_state(|state| {
            state.geometry = state.positioner.get_unconstrained_geometry(target);
        });
    }

    pub(crate) fn popup_surface_under(
        &self,
        position: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        if self.lock.locked() || (!self.popup_overlay_active && !self.popup_grab_active()) {
            return None;
        }
        self.space.elements().rev().find_map(|window| {
            let origin = self.space.element_location(window)? - window.geometry().loc;
            let kind = if window
                .x11_surface()
                .is_some_and(|surface| surface.is_override_redirect())
            {
                WindowSurfaceType::ALL
            } else if window.toplevel().is_some() {
                WindowSurfaceType::POPUP | WindowSurfaceType::SUBSURFACE
            } else {
                return None;
            };
            window
                .surface_under(position - origin.to_f64(), kind)
                .map(|(surface, location)| (surface, (location + origin).to_f64()))
        })
    }

    pub fn surface_under(
        &self,
        position: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        if self.lock.locked() {
            return None;
        }
        let (window, origin) = self.window_under(position)?;
        window
            .surface_under(position - origin.to_f64(), WindowSurfaceType::ALL)
            .map(|(surface, location)| (surface, (location + origin).to_f64()))
    }

    fn refresh_exceptions(&mut self, surface: Option<&WlSurface>) {
        self.excluded_commands.clear();
        let exceptions = &self.applied_keyboard.exceptions;
        if exceptions.is_empty() {
            return;
        }
        let Some(surface) = surface else { return };
        let app = with_states(surface, |states| {
            states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .and_then(|data| data.lock().ok()?.app_id.clone())
        })
        .or_else(|| {
            self.dock_windows
                .iter()
                .find(|e| e.window.wl_surface().as_deref() == Some(surface))?
                .window
                .x11_surface()
                .map(|x| x.class())
        });
        if let Some(commands) = app.and_then(|id| exceptions.get(&id)) {
            self.excluded_commands.extend_from_slice(commands);
        }
    }

    pub fn front_window_id(&self) -> Option<u64> {
        let front = self.front_window()?;
        self.dock_windows
            .iter()
            .find(|e| e.window == front)
            .map(|e| e.id)
    }

    pub fn window_command(&mut self, command: uwu_preferences::shortcuts::Command) {
        use uwu_preferences::shortcuts::Command::*;
        let visible: Vec<_> = self
            .space
            .elements()
            .filter(|w| {
                !w.bbox().is_empty() && !w.x11_surface().is_some_and(|x| x.is_override_redirect())
            })
            .filter_map(|w| {
                self.dock_windows
                    .iter()
                    .find(|e| &e.window == w)
                    .map(|e| e.id)
            })
            .collect();
        if command == ShowDesktop {
            let mut restore: Vec<_> = self
                .dock_windows
                .iter()
                .filter_map(|e| {
                    e.hidden
                        .desktop_order(e.workspace, self.workspace)
                        .map(|order| (order, e.id))
                })
                .collect();
            if !restore.is_empty() {
                restore.sort_unstable();
                for (_, id) in restore {
                    self.show_dock_window(id);
                }
                return;
            }
        }
        let Some(id) = visible
            .iter()
            .copied()
            .find(|&id| self.shell.dock.is_active(id))
            .or_else(|| visible.last().copied())
        else {
            return;
        };
        match command {
            NextWindow | PreviousWindow if visible.len() > 1 => {
                // Raising a window changes stacking order. Cycle by stable window id.
                let mut order = visible;
                order.sort_unstable();
                let index = order.binary_search(&id).unwrap();
                let step = if command == NextWindow {
                    1
                } else {
                    order.len() - 1
                };
                self.show_dock_window(order[(index + step) % order.len()]);
            }
            ShowDesktop | HideOthers => {
                for (order, &other) in visible.iter().enumerate() {
                    if command == HideOthers && other == id {
                        continue;
                    }
                    let reason = if command == ShowDesktop {
                        workspaces::Hidden::Desktop(order)
                    } else {
                        workspaces::Hidden::Manual
                    };
                    self.hide_window(other, reason);
                }
            }
            CloseWindow => self.close_dock_window(id),
            RestoreWindow => {
                let mode = self
                    .dock_windows
                    .iter()
                    .find(|e| e.id == id)
                    .unwrap()
                    .placement
                    .mode();
                self.window_shortcut((mode != windows::Mode::Normal).then_some(mode));
            }
            _ => {}
        }
    }

    fn command_window(&self) -> Option<Window> {
        self.dock_windows
            .iter()
            .find(|e| self.shell.dock.is_active(e.id))
            .map(|e| e.window.clone())
            .or_else(|| self.front_window())
    }

    pub fn front_window(&self) -> Option<Window> {
        self.space
            .elements()
            .rev()
            .find(|window| {
                !window.bbox().is_empty()
                    && !window
                        .x11_surface()
                        .is_some_and(|surface| surface.is_override_redirect())
            })
            .cloned()
    }

    pub fn dock_window(&self, id: u64) -> Option<&Window> {
        self.dock_windows
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| &entry.window)
    }

    pub fn close_dock_window(&self, id: u64) {
        let Some(window) = self.dock_window(id) else {
            return;
        };
        if let Some(toplevel) = window.toplevel() {
            toplevel.send_close();
        } else if let Some(surface) = window.x11_surface()
            && let Err(error) = surface.close()
        {
            tracing::debug!(%error, "Unable to close X11 window");
        }
    }

    // IDs increase on registration. Both backends append and use ordered removal.
    // The stacking order lives in Space, never in this registry.
    fn window_index(&self, id: u64) -> Option<usize> {
        self.dock_windows.binary_search_by_key(&id, |e| e.id).ok()
    }
    pub fn show_dock_window(&mut self, id: u64) {
        if let Some(entry) = self.dock_windows.iter().find(|e| e.id == id)
            && entry.workspace != self.workspace
        {
            self.switch_workspace(entry.workspace);
        }
        let Some(entry) = self.dock_windows.iter_mut().find(|entry| entry.id == id) else {
            return;
        };
        if entry.window.bbox().is_empty() {
            return;
        }
        let window = entry.window.clone();
        if let Some(position) = entry.minimized_at.take() {
            entry.hidden = Default::default();
            self.monitor_visibility
                .update(&self.display, &window, false);
            if let Some(surface) = window.x11_surface() {
                let _ = surface.set_suspended(false);
            }
            self.space.map_element(window.clone(), position, true);
            self.shell.dock.set_minimized(id, false);
        }
        self.shell.open = false;
        self.close_tray();
        self.focus(Some(window));
    }

    pub fn minimize_dock_window(&mut self, id: u64) {
        self.hide_window(id, workspaces::Hidden::Manual);
    }
    fn hide_window(&mut self, id: u64, reason: workspaces::Hidden) {
        let Some(entry) = self.dock_windows.iter_mut().find(|entry| entry.id == id) else {
            return;
        };
        if entry.window.bbox().is_empty() {
            return;
        }
        let Some(position) = self.space.element_location(&entry.window) else {
            return;
        };
        entry.hidden = reason;
        self.monitor_visibility
            .update(&self.display, &entry.window, true);
        entry.minimized_at = Some(position);
        if let Some(surface) = entry.window.x11_surface() {
            let _ = surface.set_suspended(true);
        }
        self.space.unmap_elem(&entry.window);
        self.shell.dock.set_minimized(id, true);
        let focused = self
            .seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus().map(WlSurface::from));
        if focused.is_some() && entry.window.wl_surface().as_deref() == focused.as_ref() {
            entry.window.set_activated(false);
            if let Some(top) = entry.window.toplevel() {
                top.send_pending_configure();
            }
            self.focus(self.front_window());
        }
        self.dirty = true;
    }

    fn update_dock_metadata(&mut self, surface: &ToplevelSurface) {
        let Some(entry) = self
            .dock_windows
            .iter_mut()
            .find(|entry| entry.window.toplevel() == Some(surface))
        else {
            return;
        };
        with_states(surface.wl_surface(), |states| {
            if let Some(data) = states.data_map.get::<XdgToplevelSurfaceData>() {
                let data = data.lock().unwrap();
                if data.app_id.as_deref() == Some("org.uwuos.Files.Confirmation") {
                    entry
                        .window
                        .user_data()
                        .insert_if_missing(|| StandaloneConfirmation);
                }
                let app = data
                    .app_id
                    .as_deref()
                    .and_then(crate::shell::dock::App::from_id);
                let name = app.as_ref().and_then(crate::shell::dock::App::session_id);
                if entry.application.as_deref() != name {
                    entry.application = name.map(Into::into);
                }
                self.shell
                    .dock
                    .metadata(entry.id, app, data.title.as_deref().unwrap_or_default());
            }
        });
        self.dirty = true;
    }

    /// Called by the native backend before the first lock-only frame.
    /// No normal input path may be used between the lock request and
    /// this transition. Do not synthesize a button release over a DnD
    /// target: Smithay's DnD unset hook can otherwise complete a move.
    pub(crate) fn isolate_lock_clients(&mut self) {
        if !self.lock.locked() || self.lock.isolated() {
            return;
        }
        self.pressed_x11_control = None;
        let serial = SERIAL_COUNTER.next_serial();
        let time = self.started.elapsed().as_millis() as u32;

        self.popup_input_serials.clear();
        if let Some(mut grab) = self.popup_grab.take() {
            let _ = grab.ungrab(PopupUngrabStrategy::All);
        }
        // Remove the drag target before unsetting, since Smithay DnD
        // cancellation invokes its drop handler. No active offer remains.
        if let Some(pointer) = self.seat.get_pointer() {
            let motion = MotionEvent {
                location: pointer.current_location(),
                serial,
                time,
            };
            pointer.motion(self, None, &motion);
            if pointer.is_grabbed() {
                pointer.unset_grab(self, serial, time);
            }
            pointer.motion(self, None, &motion);
            pointer.frame(self);
        }
        self.file_drag.cancel_for_lock();
        // Finish compositor move/resize bookkeeping without sending a
        // synthetic button release to a client or an old grab.
        self.finish_window_interaction();
        if let Some(keyboard) = self.seat.get_keyboard() {
            if keyboard.is_grabbed() {
                keyboard.unset_grab(self);
            }
            keyboard.set_focus(self, None, serial);
        }
        set_data_device_focus(&self.display, &self.seat, None);
        set_primary_focus(&self.display, &self.seat, None);
        self.text_clipboard.invalidate_pending();
        self.screenshot_generation = self.screenshot_generation.wrapping_add(1);
        if let Some(recording) = &mut self.video_capture {
            recording.stop();
            self.shell.screenshot.stop = true;
        }
        self.shell.screenshot.open = false;
        self.shell.screenshot.cancel_pointer();
        self.shell.notification_view = Default::default();
        if let Some(center) = &self.notifications {
            center.hover(None);
        }
        self.shell.open = false;
        self.shell.menu.hovered = None;
        self.shell.menu.pressed = None;
        self.close_tray();
        self.shell.dock.close_context();
        self.shell.dock.reset_pointer();
        self.focus(None);

        // These checks cover the currently supported keyboard/pointer
        // seat. Touch is not advertised by this compositor.
        let keyboard_clear = self
            .seat
            .get_keyboard()
            .is_some_and(|keyboard| !keyboard.is_grabbed() && keyboard.current_focus().is_none());
        let pointer_clear = self
            .seat
            .get_pointer()
            .is_some_and(|pointer| !pointer.is_grabbed() && pointer.current_focus().is_none());
        self.lock.set_isolated(keyboard_clear && pointer_clear);
        self.dirty = true;
    }

    pub(crate) fn key_repeat_timing(&self) -> (std::time::Duration, std::time::Duration) {
        let delay =
            std::time::Duration::from_millis(u64::from(self.applied_keyboard.repeat_delay_ms));
        let interval = if self.applied_keyboard.repeat_rate == 0 {
            std::time::Duration::ZERO
        } else {
            std::time::Duration::from_secs_f64(1. / f64::from(self.applied_keyboard.repeat_rate))
        };
        (delay, interval)
    }

    pub(crate) fn loop_handle(&self) -> smithay::reexports::calloop::LoopHandle<'static, Session> {
        self.loop_handle.clone()
    }

    pub fn open_screenshot(&mut self) {
        self.begin_screenshot(false);
    }

    pub(crate) fn open_screenshot_preserving_context(&mut self) {
        self.begin_screenshot(true);
    }

    fn begin_screenshot(&mut self, preserve_context: bool) {
        if self.sleep.quiescing() || self.lock.locked() {
            return;
        }
        if self.video_capture.is_some() && !self.shell.screenshot.open {
            return;
        }

        let menu_focused = self.shell.open || self.shell.tray.open.is_some();
        let focused = self
            .seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus().map(WlSurface::from));
        let target = focused
            .and_then(|mut surface| {
                while let Some(parent) = get_parent(&surface) {
                    surface = parent;
                }
                if let Some(popup) = self.popups.find_popup(&surface)
                    && let Ok(root) = smithay::desktop::find_popup_root_surface(&popup)
                {
                    surface = root;
                }
                self.space
                    .elements()
                    .find(|window| window.wl_surface().as_deref() == Some(&surface))
                    .cloned()
            })
            .or_else(|| {
                if menu_focused {
                    self.front_window()
                } else {
                    None
                }
            });
        if !preserve_context {
            self.shell.open = false;
            self.close_tray();
            self.shell.dock.close_context();
        }
        let position = self
            .seat
            .get_pointer()
            .map_or_else(Default::default, |pointer| {
                pointer.current_location().to_i32_round()
            });
        self.shell.screenshot.begin(target, position);
        self.dirty = true;
    }

    pub fn restore_screenshot_focus(&mut self) {
        // A live menu owns focus until its normal dismissal. Restoring the
        // parent too early would dismiss client popups or steal shell focus.
        if self.popup_grab_active()
            || self.shell.open
            || self.shell.tray.open.is_some()
            || self.shell.dock.context_open()
        {
            return;
        }
        if let Some(window) = self.shell.screenshot.window.as_ref()
            && self.space.element_location(window).is_some()
            && let Some(surface) = window.wl_surface()
            && self
                .seat
                .get_keyboard()
                .and_then(|keyboard| keyboard.current_focus().map(WlSurface::from))
                .as_ref()
                != Some(surface.as_ref())
        {
            self.focus(Some(window.clone()));
        }
    }

    pub fn matches_screenshot_shortcut(
        &self,
        keycode: u32,
        symbol: u32,
        modifiers: uwu_preferences::Modifiers,
    ) -> bool {
        self.capture_key.as_ref().is_some_and(|key| {
            key.modifiers == modifiers
                && key
                    .symbol
                    .map_or(keycode == key.keycode, |expected| expected == symbol)
        })
    }

    // Space is shared by rendering and hit testing. Keep transients above regular
    // windows without redirecting keyboard focus or grabbing the pointer.
    fn raise_dialogs(&mut self) {
        let dialogs: Vec<_> = self
            .space
            .elements()
            .filter(|w| {
                w.toplevel().is_some_and(|top| {
                    top.parent().is_some()
                        || w.user_data().get::<StandaloneConfirmation>().is_some()
                }) || w
                    .x11_surface()
                    .is_some_and(|x| !x.is_override_redirect() && x.is_transient_for().is_some())
            })
            .cloned()
            .collect();
        for dialog in dialogs {
            self.space.raise_element(&dialog, false);
        }
    }

    pub fn focus(&mut self, window: Option<Window>) {
        // Override-redirect menus receive pointer input, but must not take WM focus.
        if window.as_ref().is_some_and(|window| {
            window
                .x11_surface()
                .is_some_and(|surface| surface.is_override_redirect())
        }) {
            return;
        }
        let window = window
            .filter(|_| !self.lock.locked() && !self.shell.open && self.shell.tray.open.is_none());
        if window.is_some()
            && self.shell.dock.desktop.editing_name()
            && let Some(size) = self
                .space
                .outputs()
                .next()
                .and_then(|output| self.space.output_geometry(output))
                .map(|rect| rect.size)
        {
            self.shell
                .dock
                .name_key(crate::shell::dock::NameKey::Accept, size);
        }
        self.shell.dock.activate(window.as_ref().and_then(|window| {
            self.dock_windows
                .iter()
                .find(|entry| &entry.window == window)
                .map(|entry| entry.id)
        }));
        if let Some(window) = &window {
            self.space.raise_element(window, true);
            if let Some(surface) = window.x11_surface() {
                self.x11_raise_window(surface);
            }
            self.raise_dialogs();
        }
        for element in self.space.elements() {
            element.set_activated(window.as_ref() == Some(element));
            if let Some(toplevel) = element
                .toplevel()
                .filter(|top| top.is_initial_configure_sent())
            {
                toplevel.send_pending_configure();
            }
        }
        let surface = window.as_ref().and_then(KeyboardFocus::for_window);
        if let Some(keyboard) = self.seat.get_keyboard() {
            keyboard.set_focus(self, surface, SERIAL_COUNTER.next_serial());
        }
        self.dirty = true;
    }
}

struct ClientState {
    compositor: CompositorClientState,
    clipboard: text_clipboard::ClipboardClient,
}

impl ClientData for ClientState {
    fn disconnected(&self, id: ClientId, _: DisconnectReason) {
        self.clipboard.disconnected(id);
    }
}

impl CompositorHandler for Session {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        if let Some(data) = client.get_data::<smithay::xwayland::XWaylandClientData>() {
            return &data.compositor_state;
        }
        &client
            .get_data::<ClientState>()
            .expect("client registered by UwU OS")
            .compositor
    }

    fn new_surface(&mut self, surface: &WlSurface) {
        use smithay::wayland::{
            compositor::{add_blocker, add_pre_commit_hook},
            drm_syncobj::DrmSyncobjCachedState,
        };

        if self.syncobj.is_none() {
            return;
        }
        add_pre_commit_hook::<Self, _>(surface, |state, _, surface| {
            let acquire = with_states(surface, |states| {
                states
                    .cached_state
                    .get::<DrmSyncobjCachedState>()
                    .pending()
                    .acquire_point
                    .clone()
            });
            let Some(acquire) = acquire else { return };
            let Some(client) = surface.client() else {
                return;
            };
            let source = acquire.generate_blocker().and_then(|(blocker, source)| {
                let display = state.display.clone();
                state
                    .loop_handle
                    .insert_source(source, move |_, _, state| {
                        let client_state = state.client_compositor_state(&client);
                        client_state.blocker_cleared(state, &display);
                        Ok(())
                    })
                    .map_err(|error| std::io::Error::other(error.error))?;
                Ok(blocker)
            });
            match source {
                Ok(blocker) => add_blocker(surface, blocker),
                Err(error) => {
                    surface.post_error(0u32, format!("Unable to monitor acquire fence: {error}"))
                }
            }
        });
    }

    fn destroyed(&mut self, surface: &WlSurface) {
        self.destroy_drag_icon(surface);
        // A disappearing subsurface or popup can expose previously covered pixels.
        self.dirty = true;
    }

    fn commit(&mut self, surface: &WlSurface) {
        // Observe the committed attributes before Smithay consumes the buffer
        // assignment. Only leaf toplevels can take this fast path: a parent
        // commit can latch synchronized subsurfaces and change stacking.
        // Avoid allocating a child list for ordinary buffer updates.
        let empty_commit = with_states(surface, |states| {
            let mut attributes = states.cached_state.get::<SurfaceAttributes>();
            let attrs = attributes.current();
            let empty = empty_surface_attributes(attrs);
            drop(attributes);
            empty
                && states
                    .cached_state
                    .get::<PresentationFeedbackCachedState>()
                    .current()
                    .callbacks
                    .is_empty()
        }) && get_parent(surface).is_none()
            && get_children(surface).is_empty();
        let previous_view = empty_commit
            .then(|| with_renderer_surface_state(surface, |renderer| renderer.view()).flatten());
        on_commit_buffer_handler::<Self>(surface);
        let unchanged_view = previous_view.is_some_and(|previous| {
            previous == with_renderer_surface_state(surface, |renderer| renderer.view()).flatten()
        });
        self.commit_drag_icon(surface);
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        let window = self
            .dock_windows
            .iter_mut()
            .find(|entry| entry.window.wl_surface().as_deref() == Some(&root));
        let mut changed_window = None;
        let mut old_bounds = None;
        if let Some(entry) = window {
            let id = entry.id;
            let window = entry.window.clone();
            let was_visible = if window.is_x11() {
                entry
                    .last_geometry
                    .is_some_and(|geometry| !geometry.is_empty())
            } else {
                !window.bbox().is_empty()
            };
            old_bounds = self.space.element_location(&window).map(|location| {
                let mut bounds = window.bbox_with_popups();
                bounds.loc += location - window.geometry().loc;
                bounds
            });
            changed_window = Some((id, window.clone()));
            window.on_commit();
            let geometry = window.geometry();
            // xdg window geometry may already have changed in the cached
            // state before commit is called. Invalidate globally when its
            // coordinate origin/extent changes, so the previous output is
            // never missed by the local bounds calculation.
            if entry.last_geometry.replace(geometry) != Some(geometry) {
                self.dirty = true;
            }
            let mut remapped = false;
            if entry.placement.center_on_commit
                && entry.placement.mode() == windows::Mode::Normal
                && surface == &root
                && !window.bbox().is_empty()
            {
                let area = self.work_area;
                let parent = window.toplevel().and_then(ToplevelSurface::parent);
                let reference = parent
                    .and_then(|parent| {
                        self.space.elements().find_map(|candidate| {
                            if candidate.toplevel()?.wl_surface() != &parent {
                                return None;
                            }
                            let size = candidate.geometry().size;
                            (!size.is_empty()).then_some(Rectangle::new(
                                self.space.element_location(candidate)?,
                                size,
                            ))
                        })
                    })
                    .unwrap_or(area);
                let size = window.geometry().size;
                let location = Point::from((
                    (reference.loc.x + (reference.size.w - size.w) / 2)
                        .clamp(area.loc.x, area.loc.x + (area.size.w - size.w).max(0)),
                    (reference.loc.y + (reference.size.h - size.h) / 2)
                        .clamp(area.loc.y, area.loc.y + (area.size.h - size.h).max(0)),
                ));
                entry.placement.center_on_commit = false;
                if let Some(position) = &mut entry.minimized_at {
                    *position = location;
                } else {
                    self.space.map_element(window.clone(), location, false);
                    remapped = true;
                }
            }
            if surface == &root
                && let Some(anchor) = entry.placement.resize
            {
                if entry.minimized_at.is_none() && !window.geometry().size.is_empty() {
                    let location = anchor.location(window.geometry().size);
                    if self
                        .space
                        .element_location(&window)
                        .is_some_and(|previous| previous != location)
                    {
                        self.space.map_element(window.clone(), location, false);
                        remapped = true;
                    }
                }
                if anchor.acknowledged {
                    entry.placement.resize = None;
                }
            }
            if let Some(top) = window
                .toplevel()
                .filter(|top| top.wl_surface() == surface && !top.is_initial_configure_sent())
            {
                top.send_configure();
            }
            let visible = !window.bbox().is_empty();
            if was_visible != visible {
                self.dirty = true;
                if !window
                    .x11_surface()
                    .is_some_and(|surface| surface.is_override_redirect())
                {
                    self.shell.dock.visible(id, visible);
                }
                if !visible
                    && entry.hidden != workspaces::Hidden::Workspace
                    && let Some(position) = entry.minimized_at.take()
                {
                    entry.hidden = Default::default();
                    self.space.map_element(window.clone(), position, false);
                    self.shell.dock.set_minimized(id, false);
                }
            }
            if was_visible != visible
                && entry.minimized_at.is_none()
                && !self.shell.open
                && let Some(keyboard) = self.seat.get_keyboard()
            {
                let focus = keyboard.current_focus().map(WlSurface::from);
                if !was_visible
                    && visible
                    && (focus.is_none()
                        || window.toplevel().is_some_and(|t| t.parent().is_some())
                        || window.user_data().get::<StandaloneConfirmation>().is_some())
                    && !window
                        .x11_surface()
                        .is_some_and(|surface| surface.is_override_redirect())
                {
                    self.focus(Some(window));
                } else if was_visible && !visible && focus.as_ref() == Some(&root) {
                    self.focus(self.front_window());
                }
            }
            if !was_visible && visible {
                self.restore_login_window(id);
            }
            if remapped || (!was_visible && visible) {
                self.raise_dialogs();
            }
        }
        self.popups.commit(surface);
        if let Some(PopupKind::Xdg(popup)) = self.popups.find_popup(surface)
            && !popup.is_initial_configure_sent()
        {
            let _ = popup.send_configure();
        }
        if self.dirty {
            return;
        }
        if let Some((id, window)) = changed_window {
            let new_bounds = self.space.element_location(&window).map(|location| {
                let mut bounds = window.bbox_with_popups();
                bounds.loc += location - window.geometry().loc;
                bounds
            });
            // No new buffer, damage, callback or feedback; no subsurfaces
            // to latch, no view/geometry change and no window movement.
            // Input-only updates still go through Smithay above, but do not
            // need to wake the graphics backend. Never skip a commit with
            // a new buffer even if its damage is empty (buffer lifetime).
            if unchanged_view
                && root == *surface
                && old_bounds == new_bounds
                && PopupManager::popups_for_surface(&root).next().is_none()
            {
                return;
            }
            tracing::debug!(target: "uwu_redraw", reason = "window_commit", "Redraw event");
            if let Some(bounds) = old_bounds {
                self.invalidate_region(bounds);
            }
            if let Some(bounds) = new_bounds.filter(|bounds| Some(*bounds) != old_bounds) {
                self.invalidate_region(bounds);
            }
            let preview = self.shell_visible()
                && !self.shell.open
                && !self.lock.locked()
                && self.shell.tray.open.is_none()
                && self
                    .shell
                    .dock
                    .may_preview_window(id, self.fullscreen_area.size);
            let shot = &self.shell.screenshot;
            let captured = self.video_capture.is_some()
                && shot.requested
                && !shot.stop
                && shot.source == crate::shell::screenshot::Source::Window
                && shot.window.as_ref() == Some(&window);
            if preview || captured {
                self.invalidate_primary();
            }
        } else if self.popups.find_popup(&root).is_some()
            || matches!(&self.cursor_image, CursorImageStatus::Surface(cursor) if cursor == &root)
            || self
                .client_drag_icon()
                .is_some_and(|(icon, _)| icon == &root)
        {
            // Popup/cursor/drag surface trees have independent geometry; use a
            // conservative invalidation until their old and new extents are known.
            self.dirty = true;
        }
        // Unmapped, unpreviewed, uncaptured windows and unused roleless
        // surfaces do not require a redraw. Visible commits (including
        // callback-only commits) still pass through the damage tracker.
    }
}

impl XdgShellHandler for Session {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        let window = Window::new_wayland_window(surface.clone());
        self.space
            .map_element(window.clone(), self.work_area.loc, false);
        self.dock_windows.push(ManagedWindow {
            application: None,
            workspace: self.workspace,
            hidden: Default::default(),
            id: self.shell.dock.register(),
            window,
            minimized_at: None,
            last_geometry: None,
            placement: windows::Placement {
                center_on_commit: true,
                ..Default::default()
            },
        });
        surface.with_pending_state(|state| state.bounds = Some(self.work_area.size));
        self.update_dock_metadata(&surface);
    }

    fn app_id_changed(&mut self, surface: ToplevelSurface) {
        if let Some(keyboard) = self.seat.get_keyboard() {
            self.refresh_exceptions(
                keyboard
                    .current_focus()
                    .as_ref()
                    .map(KeyboardFocus::surface),
            );
        }
        self.update_dock_metadata(&surface);
    }

    fn title_changed(&mut self, surface: ToplevelSurface) {
        self.update_dock_metadata(&surface);
    }

    fn move_request(&mut self, surface: ToplevelSurface, seat: WlSeat, serial: Serial) {
        self.client_window_interaction(surface, seat, serial, None);
    }

    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        seat: WlSeat,
        serial: Serial,
        edge: smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::ResizeEdge,
    ) {
        self.client_window_interaction(surface, seat, serial, Some(edge));
    }

    fn maximize_request(&mut self, surface: ToplevelSurface) {
        self.set_window_mode(&surface, windows::Mode::Maximized, true);
    }

    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        self.set_window_mode(&surface, windows::Mode::Maximized, false);
    }

    fn fullscreen_request(
        &mut self,
        surface: ToplevelSurface,
        output: Option<smithay::reexports::wayland_server::protocol::wl_output::WlOutput>,
    ) {
        self.set_window_mode_on_output(
            &surface,
            windows::Mode::Fullscreen,
            true,
            output.as_ref().and_then(Output::from_resource),
        );
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        self.set_window_mode(&surface, windows::Mode::Fullscreen, false);
    }

    fn ack_configure(&mut self, surface: WlSurface, configure: Configure) {
        if let Configure::Toplevel(configure) = configure {
            self.ack_window_resize(&surface, configure.serial);
        }
    }

    fn minimize_request(&mut self, surface: ToplevelSurface) {
        if let Some(entry) = self
            .dock_windows
            .iter()
            .find(|entry| entry.window.toplevel() == Some(&surface))
        {
            self.minimize_dock_window(entry.id);
        }
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        self.cancel_destroyed_window_interaction(&surface);
        if let Some(index) = self
            .dock_windows
            .iter()
            .position(|entry| entry.window.toplevel() == Some(&surface))
        {
            let entry = self.dock_windows.remove(index);
            self.space.unmap_elem(&entry.window);
            self.shell.dock.remove(entry.id);
        }
        let focus = self
            .seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus().map(WlSurface::from));
        if !self.shell.open && (focus.is_none() || focus.as_ref() == Some(surface.wl_surface())) {
            self.focus(self.front_window());
        }
        self.dirty = true;
    }

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        self.constrain_popup(&surface);
        if let Err(error) = self.popups.track_popup(PopupKind::Xdg(surface)) {
            tracing::debug!(%error, "Cannot track popup");
        }
    }

    fn popup_destroyed(&mut self, _surface: PopupSurface) {
        self.dirty = true;
    }

    fn grab(&mut self, surface: PopupSurface, seat: WlSeat, serial: Serial) {
        let kind = PopupKind::Xdg(surface);
        let Ok(root) = find_popup_root_surface(&kind) else {
            return;
        };
        let Some(seat) = Seat::<Self>::from_resource(&seat).filter(|seat| seat == &self.seat)
        else {
            return;
        };
        let visible = self.space.elements().any(|window| {
            window
                .toplevel()
                .is_some_and(|top| top.wl_surface() == &root)
                && !window.bbox().is_empty()
        });
        let keyboard_focused = seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus().map(WlSurface::from))
            .is_some_and(|focus| focus.id().same_client_as(&root.id()));
        let pointer_grab = seat
            .get_pointer()
            .filter(|pointer| pointer.has_grab(serial))
            .and_then(|pointer| pointer.grab_start_data())
            .and_then(|start| start.focus)
            .is_some_and(|(focus, _)| focus.id().same_client_as(&root.id()));
        if !visible
            || self.lock.locked()
            || self.shell.open
            || self.shell.tray.open.is_some()
            || !(keyboard_focused || pointer_grab)
            || !self.valid_popup_serial(serial, &root)
        {
            let _ = PopupManager::dismiss_popup(&root, &kind);
            self.dirty = true;
            return;
        }
        let Ok(mut grab) = self.popups.grab_popup(root.into(), kind, &seat, serial) else {
            return;
        };
        let keyboard = seat.get_keyboard();
        let pointer = seat.get_pointer();
        // Validate both existing grabs before modifying either input device.
        let previous = grab.previous_serial().unwrap_or(serial);
        if keyboard.as_ref().is_some_and(|device| {
            device.is_grabbed() && !device.has_grab(serial) && !device.has_grab(previous)
        }) || pointer.as_ref().is_some_and(|device| {
            device.is_grabbed() && !device.has_grab(serial) && !device.has_grab(previous)
        }) {
            let _ = grab.ungrab(PopupUngrabStrategy::All);
            self.dirty = true;
            return;
        }
        if let Some(keyboard) = keyboard {
            keyboard.set_focus(self, grab.current_grab(), serial);
            keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
        }
        if let Some(pointer) = pointer {
            pointer.set_grab(self, PopupPointerGrab::new(&grab), serial, Focus::Keep);
        }
        self.shell.dock.close_context();
        self.popup_grab = Some(grab);
        self.dirty = true;
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        surface.with_pending_state(|state| {
            state.geometry = positioner.get_geometry();
            state.positioner = positioner;
        });
        self.constrain_popup(&surface);
        surface.send_repositioned(token);
    }
}

impl SeatHandler for Session {
    type KeyboardFocus = KeyboardFocus;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;
    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seats
    }
    fn focus_changed(&mut self, seat: &Seat<Self>, focus: Option<&KeyboardFocus>) {
        let surface = focus.map(KeyboardFocus::surface);
        self.refresh_exceptions(surface);
        use smithay::reexports::wayland_server::Resource;
        let client = if self.lock.locked() {
            None
        } else {
            surface.and_then(Resource::client)
        };
        set_data_device_focus(&self.display, seat, client.clone());
        set_primary_focus(&self.display, seat, client);
    }
    fn cursor_image(&mut self, _seat: &Seat<Self>, image: CursorImageStatus) {
        if self.cursor_image != image {
            if matches!(&image, CursorImageStatus::Surface(_))
                || matches!(&self.cursor_image, CursorImageStatus::Surface(_))
            {
                self.dirty = true;
            } else {
                // Smithay can invoke this handler while holding the pointer
                // mutex (focus transitions). Read its location only after
                // the input callback has returned to the main loop.
                self.cursor_changed = true;
            }
            self.cursor_image = image;
        }
    }
}

impl OutputHandler for Session {}
impl BufferHandler for Session {
    fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {}
}
impl ShmHandler for Session {
    fn shm_state(&self) -> &ShmState {
        &self.shm
    }
}
impl SelectionHandler for Session {
    type SelectionUserData = text_clipboard::ClipboardData;

    fn new_selection(
        &mut self,
        target: smithay::wayland::selection::SelectionTarget,
        source: Option<smithay::wayland::selection::SelectionSource>,
        seat: Seat<Self>,
    ) {
        if self.lock.locked() {
            return;
        }
        use file_clipboard::{COPIED_FILES, URI_LIST};
        use smithay::reexports::wayland_server::Resource;
        let types = source.map(|source| source.mime_types()).unwrap_or_default();
        self.x11_native_selection(target, types.clone());
        if target == smithay::wayland::selection::SelectionTarget::Clipboard {
            // Invalidate pending screenshot clipboard publications on newer selections.
            self.screenshot_generation = self.screenshot_generation.wrapping_add(1);
            self.file_clipboard = None;
            self.file_clipboard_mime = [COPIED_FILES, URI_LIST]
                .into_iter()
                .find(|mime| types.iter().any(|entry| entry == mime));
            let owner = (!types.is_empty())
                .then(|| {
                    seat.get_keyboard()
                        .and_then(|keyboard| keyboard.current_focus().map(WlSurface::from))
                        .and_then(|surface| surface.client())
                        .map(|client| client.id())
                })
                .flatten();
            self.text_clipboard.update(owner, &types);
            self.shell.dock.clipboard_available = self.file_clipboard_mime.is_some();
            self.dirty = true;
        }
    }

    fn send_selection(
        &mut self,
        target: smithay::wayland::selection::SelectionTarget,
        mime: String,
        fd: std::os::fd::OwnedFd,
        _: Seat<Self>,
        selection: &Self::SelectionUserData,
    ) {
        if self.lock.locked() {
            return;
        }
        match selection {
            text_clipboard::ClipboardData::X11(serial) => {
                self.x11_read_selection(target, *serial, mime, fd)
            }
            data => data.write(&mime, fd),
        }
    }
}
impl DataDeviceHandler for Session {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device
    }
}

impl PrimarySelectionHandler for Session {
    fn primary_selection_state(&self) -> &PrimarySelectionState {
        &self.primary_selection
    }
}

impl DmabufHandler for Session {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf_state
    }

    fn dmabuf_imported(
        &mut self,
        _global: &DmabufGlobal,
        dmabuf: Dmabuf,
        notifier: ImportNotifier,
    ) {
        if self
            .dmabuf_import
            .as_mut()
            .is_some_and(|import| import(&dmabuf))
        {
            let _ = notifier.successful::<Self>();
        } else {
            notifier.failed();
        }
    }
}

delegate_dmabuf!(Session);
delegate_compositor!(Session);
delegate_data_device!(Session);
delegate_primary_selection!(Session);
delegate_output!(Session);
delegate_seat!(Session);
delegate_shm!(Session);
delegate_xdg_shell!(Session);
impl smithay::wayland::xdg_foreign::XdgForeignHandler for Session {
    fn xdg_foreign_state(&mut self) -> &mut smithay::wayland::xdg_foreign::XdgForeignState {
        &mut self.xdg_foreign
    }
}
smithay::delegate_xdg_foreign!(Session);

smithay::delegate_cursor_shape!(Session);

impl smithay::wayland::tablet_manager::TabletSeatHandler for Session {}

impl smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitHandler for Session {
    fn keyboard_shortcuts_inhibit_state(
        &mut self,
    ) -> &mut smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitState {
        &mut self.shortcuts_inhibit
    }
    fn new_inhibitor(
        &mut self,
        inhibitor: smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitor,
    ) {
        inhibitor.activate();
    }
}
smithay::delegate_keyboard_shortcuts_inhibit!(Session);

smithay::delegate_presentation!(Session);

impl smithay::wayland::drm_syncobj::DrmSyncobjHandler for Session {
    fn drm_syncobj_state(&mut self) -> Option<&mut smithay::wayland::drm_syncobj::DrmSyncobjState> {
        self.syncobj.as_mut()
    }
}
smithay::delegate_drm_syncobj!(Session);

type Redraw = Box<dyn Fn(bool, &[Output], &[Output])>;

type OutputArea = (Output, Rectangle<i32, Logical>, Rectangle<i32, Logical>);

type BufferImport = Box<dyn FnMut(&Dmabuf) -> bool>;

#[cfg(test)]
mod redraw_tests {
    use super::*;
    use smithay::wayland::compositor::{BufferAssignment, Damage};

    #[test]
    fn commit_with_buffer_removal_offset_or_damage_is_not_empty() {
        let mut attrs = SurfaceAttributes::default();
        assert!(empty_surface_attributes(&attrs));
        attrs.buffer = Some(BufferAssignment::Removed);
        assert!(!empty_surface_attributes(&attrs));
        attrs.buffer = None;
        attrs.buffer_delta = Some((1, 0).into());
        assert!(!empty_surface_attributes(&attrs));
        attrs.buffer_delta = None;
        attrs.damage.push(Damage::Surface(Rectangle::new(
            (0, 0).into(),
            (1, 1).into(),
        )));
        assert!(!empty_surface_attributes(&attrs));
    }

    #[test]
    fn cursor_damage_covers_hotspots_across_output_edge() {
        let left: Rectangle<i32, Logical> = Rectangle::new((0, 0).into(), (100, 100).into());
        let right: Rectangle<i32, Logical> = Rectangle::new((100, 0).into(), (100, 100).into());
        let center = cursor_damage((40., 50.).into(), 32);
        assert!(center.overlaps(left));
        assert!(!center.overlaps(right));
        let edge = cursor_damage((99.5, 50.).into(), 32);
        assert!(edge.overlaps(left));
        assert!(edge.overlaps(right));
    }
}
