use std::cell::Cell;

use smithay::{
    backend::input::ButtonState,
    desktop::{Window, WindowSurfaceType},
    input::{Seat, pointer::ButtonEvent},
    output::Output,
    reexports::{
        wayland_protocols::xdg::shell::server::xdg_toplevel::{ResizeEdge, State},
        wayland_server::{
            Resource,
            protocol::{wl_seat::WlSeat, wl_surface::WlSurface},
        },
    },
    utils::{Logical, Point, Rectangle, SERIAL_COUNTER, Serial, Size},
    wayland::{
        compositor::{get_parent, with_states},
        shell::xdg::{SurfaceCachedState, ToplevelSurface},
    },
};

use super::Session;

type Rect = Rectangle<i32, Logical>;

pub(crate) const X11_TITLE_HEIGHT: i32 = 42;
pub(crate) const X11_CONTROL_WIDTH: i32 = 39;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum X11Control {
    Close,
    Maximize,
    Minimize,
}

fn x11_has_frame(window: &Window) -> bool {
    use smithay::xwayland::xwm::WmWindowType;
    window.x11_surface().is_some_and(|surface| {
        !surface.is_override_redirect()
            && !surface.is_decorated()
            && matches!(
                surface.window_type(),
                None | Some(WmWindowType::Normal | WmWindowType::Dialog | WmWindowType::Utility)
            )
    })
}

pub(super) fn x11_content_area(window: &Window, mut area: Rect) -> Rect {
    if x11_has_frame(window) && area.size.h > X11_TITLE_HEIGHT {
        area.loc.y += X11_TITLE_HEIGHT;
        area.size.h -= X11_TITLE_HEIGHT;
    }
    area
}

#[derive(Default)]
struct WindowMode(Cell<Mode>, Cell<Option<Rect>>);

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Normal,
    Maximized,
    Fullscreen,
}

#[derive(Default)]
pub(super) struct Placement {
    pub center_on_commit: bool,
    pub restore: Option<Rect>,
    pub maximized: bool,
    pub fullscreen: bool,
    pub resize: Option<ResizeAnchor>,
    pub output: Option<Output>,
}

impl Placement {
    pub(super) fn mode(&self) -> Mode {
        if self.fullscreen {
            Mode::Fullscreen
        } else if self.maximized {
            Mode::Maximized
        } else {
            Mode::Normal
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct ResizeAnchor {
    original: Rect,
    edges: Edges,
    final_serial: Option<Serial>,
    pub(super) acknowledged: bool,
}

impl ResizeAnchor {
    pub fn location(&self, size: Size<i32, Logical>) -> Point<i32, Logical> {
        self.original.loc
            + Point::from((
                if self.edges.x < 0 {
                    self.original.size.w - size.w
                } else {
                    0
                },
                if self.edges.y < 0 {
                    self.original.size.h - size.h
                } else {
                    0
                },
            ))
    }
}

#[derive(Clone, Copy)]
struct Edges {
    x: i32,
    y: i32,
}

impl Edges {
    fn from_xdg(edge: ResizeEdge) -> Option<Self> {
        let (x, y) = match edge {
            ResizeEdge::Top => (0, -1),
            ResizeEdge::Bottom => (0, 1),
            ResizeEdge::Left => (-1, 0),
            ResizeEdge::Right => (1, 0),
            ResizeEdge::TopLeft => (-1, -1),
            ResizeEdge::TopRight => (1, -1),
            ResizeEdge::BottomLeft => (-1, 1),
            ResizeEdge::BottomRight => (1, 1),
            _ => return None,
        };
        Some(Self { x, y })
    }
}

pub(super) struct Interaction {
    window: Window,
    button: u32,
    start: Point<f64, Logical>,
    original: Rect,
    resize: Option<Edges>,
    client_button: bool,
    last_size: Size<i32, Logical>,
    keyboard_delta: Point<f64, Logical>,
}

impl Session {
    pub fn update_work_area(&mut self, size: Size<i32, Logical>, top: i32, bottom: i32) {
        if size.is_empty() {
            // Keep the last usable work area for normal window placement, but
            // never leave stale output identities after unplugging all monitors.
            self.output_areas.clear();
            return;
        }
        let bottom = bottom
            .min(self.shell.dock.work_area_bottom(size))
            .clamp(1, size.h);
        let top = top
            .max(self.shell.dock.work_area_top(size))
            .clamp(0, bottom - 1);
        let right = self.shell.dock.work_area_right(size).clamp(1, size.w);
        let left = self.shell.dock.work_area_left(size).clamp(0, right - 1);
        let area = Rect::new((left, top).into(), (right - left, bottom - top).into());
        let fullscreen = Rect::from_size(size);
        let areas: Vec<_> = self
            .space
            .outputs()
            .filter_map(|output| {
                let full = self.space.output_geometry(output)?;
                let work = if full.loc == fullscreen.loc {
                    area
                } else {
                    full
                };
                Some((output.clone(), work, full))
            })
            .collect();
        if self.work_area == area
            && self.fullscreen_area == fullscreen
            && self.output_areas == areas
        {
            return;
        }
        self.fullscreen_area = fullscreen;
        self.work_area = area;
        self.output_areas = areas;
        let stacking: Vec<_> = self.space.elements().cloned().collect();
        let mut reordered = false;
        for entry in &mut self.dock_windows {
            let mode = entry.placement.mode();
            let selected = entry
                .placement
                .output
                .as_ref()
                .and_then(|output| {
                    self.output_areas
                        .iter()
                        .find(|(candidate, _, _)| candidate == output)
                })
                .or_else(|| {
                    self.output_areas
                        .iter()
                        .find(|(_, _, full)| full.loc == fullscreen.loc)
                });
            if mode != Mode::Normal {
                entry.placement.output = selected.map(|(output, _, _)| output.clone());
            }
            let work = selected.map_or(area, |(_, work, _)| *work);
            let area = if mode == Mode::Fullscreen {
                selected.map_or(fullscreen, |(_, _, full)| *full)
            } else {
                work
            };

            if let Some(top) = entry.window.toplevel() {
                top.with_pending_state(|state| {
                    state.bounds = Some(area.size);
                    if mode != Mode::Normal {
                        state.size = Some(area.size);
                    }
                });
                if top.is_initial_configure_sent() {
                    top.send_pending_configure();
                }
            } else if mode != Mode::Normal
                && let Some(surface) = entry.window.x11_surface()
            {
                let content = if mode == Mode::Maximized {
                    x11_content_area(&entry.window, area)
                } else {
                    area
                };
                let _ = surface.configure(content);
            }
            if mode != Mode::Normal {
                let data = entry.window.user_data();
                data.insert_if_missing(WindowMode::default);
                data.get::<WindowMode>().unwrap().1.set(Some(area));
                let location = if mode == Mode::Maximized {
                    x11_content_area(&entry.window, area).loc
                } else {
                    area.loc
                };
                if let Some(position) = &mut entry.minimized_at {
                    *position = location;
                } else if self.space.element_location(&entry.window) != Some(location) {
                    self.space
                        .map_element(entry.window.clone(), location, false);
                    reordered = true;
                }
            } else {
                // A normal window may have been left entirely on a disconnected
                // monitor. Relocate only inaccessible windows; preserve visible ones.
                let current = entry
                    .minimized_at
                    .or_else(|| self.space.element_location(&entry.window));
                let size = entry.window.geometry().size;
                if let Some(position) = current
                    && !size.is_empty()
                    && !self
                        .output_areas
                        .iter()
                        .any(|(_, _, full)| full.overlaps(Rect::new(position, size)))
                {
                    let location = area.loc
                        + Point::from((
                            (area.size.w - size.w).max(0) / 2,
                            (area.size.h - size.h).max(0) / 2,
                        ));
                    if let Some(position) = &mut entry.minimized_at {
                        *position = location;
                    } else {
                        self.space
                            .map_element(entry.window.clone(), location, false);
                        reordered = true;
                    }
                }
            }
        }
        if reordered {
            for window in stacking {
                self.space.raise_element(&window, false);
            }
        }
        self.dirty = true;
    }

    pub(super) fn output_for_window(&self, window: &Window) -> Option<&(Output, Rect, Rect)> {
        let geometry = self.space.element_geometry(window);
        self.output_areas.iter().max_by_key(|(_, _, full)| {
            let overlap = geometry.map_or(0, |rect| {
                let width = (i64::from(rect.loc.x) + i64::from(rect.size.w))
                    .min(i64::from(full.loc.x) + i64::from(full.size.w))
                    - i64::from(rect.loc.x.max(full.loc.x));
                let height = (i64::from(rect.loc.y) + i64::from(rect.size.h))
                    .min(i64::from(full.loc.y) + i64::from(full.size.h))
                    - i64::from(rect.loc.y.max(full.loc.y));
                width.max(0) * height.max(0)
            });
            (overlap, full.loc == self.fullscreen_area.loc)
        })
    }

    pub fn window_clip(&self, window: &Window) -> Option<Rect> {
        window
            .user_data()
            .get::<WindowMode>()
            .and_then(|mode| mode.1.get())
    }

    pub fn shell_visible(&self) -> bool {
        self.shell.open
            || self.shell.tray.open.is_some()
            || !self
                .space
                .elements()
                .rev()
                .find(|window| {
                    self.space
                        .element_geometry(window)
                        .is_some_and(|rect| rect.overlaps(self.fullscreen_area))
                })
                .is_some_and(|window| {
                    window
                        .user_data()
                        .get::<WindowMode>()
                        .is_some_and(|mode| mode.0.get() == Mode::Fullscreen)
                        && self
                            .window_clip(window)
                            .is_some_and(|area| area.overlaps(self.fullscreen_area))
                })
    }

    pub(crate) fn x11_titlebar(&self, window: &Window) -> Option<Rect> {
        if !x11_has_frame(window)
            || window
                .user_data()
                .get::<WindowMode>()
                .is_some_and(|mode| mode.0.get() == Mode::Fullscreen)
        {
            return None;
        }
        let geometry = self.space.element_geometry(window)?;
        (!geometry.is_empty()).then(|| {
            Rect::new(
                geometry.loc - Point::from((0, X11_TITLE_HEIGHT)),
                (geometry.size.w, X11_TITLE_HEIGHT).into(),
            )
        })
    }

    fn x11_titlebar_target(
        &self,
        position: Point<f64, Logical>,
    ) -> Option<(&Window, Option<X11Control>)> {
        let (window, _) = self.window_under(position)?;
        let bar = self
            .x11_titlebar(window)
            .filter(|bar| bar.to_f64().contains(position))?;
        let width = (bar.size.w / 3).min(X11_CONTROL_WIDTH);
        let control = (width >= 12)
            .then(|| {
                use uwu_preferences::Control;
                let style = &self.shell.window_style;
                let x = position.x - f64::from(bar.loc.x + style.origin(bar.size.w, width));
                if x < 0.0 {
                    return None;
                }
                style
                    .order()
                    .get((x / f64::from(width)) as usize)
                    .map(|key| match key {
                        Control::Close => X11Control::Close,
                        Control::Maximize => X11Control::Maximize,
                        Control::Minimize => X11Control::Minimize,
                    })
            })
            .flatten();
        Some((window, control))
    }

    pub(crate) fn x11_titlebar_press(
        &mut self,
        position: Point<f64, Logical>,
        button: u32,
    ) -> bool {
        let Some((window, control)) = self.x11_titlebar_target(position) else {
            return false;
        };
        let window = window.clone();
        if let Some(control) = control {
            self.pressed_x11_control = Some((window.clone(), control));
            self.focus(Some(window));
        } else if self.start_window_interaction(window.clone(), position, button, None, false) {
            self.focus(Some(window));
        }
        true
    }

    pub(crate) fn x11_titlebar_release(&mut self, position: Point<f64, Logical>) -> bool {
        let Some((window, control)) = self.pressed_x11_control.take() else {
            return false;
        };
        self.dirty = true;
        if self.x11_titlebar_target(position) == Some((&window, Some(control))) {
            match control {
                X11Control::Close => {
                    if let Some(surface) = window.x11_surface() {
                        let _ = surface.close();
                    }
                }
                X11Control::Maximize => {
                    let maximize = window
                        .user_data()
                        .get::<WindowMode>()
                        .is_none_or(|mode| mode.0.get() != Mode::Maximized);
                    self.set_window_mode_for(&window, Mode::Maximized, maximize, None);
                    self.focus(Some(window));
                }
                X11Control::Minimize => {
                    if let Some(id) = self
                        .dock_windows
                        .iter()
                        .find(|entry| entry.window == window)
                        .map(|entry| entry.id)
                    {
                        self.minimize_dock_window(id);
                    }
                }
            }
        }
        true
    }

    pub fn window_under(
        &self,
        position: Point<f64, Logical>,
    ) -> Option<(&Window, Point<i32, Logical>)> {
        self.space.elements().rev().find_map(|window| {
            if self
                .window_clip(window)
                .is_some_and(|area| !area.to_f64().contains(position))
            {
                return None;
            }
            let origin = self.space.element_location(window)? - window.geometry().loc;
            let relative = position - origin.to_f64();
            (window
                .surface_under(relative, WindowSurfaceType::ALL)
                .is_some()
                || self
                    .x11_titlebar(window)
                    .is_some_and(|bar| bar.to_f64().contains(position)))
            .then_some((window, origin))
        })
    }

    pub(super) fn set_window_mode(&mut self, surface: &ToplevelSurface, mode: Mode, enabled: bool) {
        self.set_window_mode_on_output(surface, mode, enabled, None);
    }

    pub(super) fn set_window_mode_on_output(
        &mut self,
        surface: &ToplevelSurface,
        mode: Mode,
        enabled: bool,
        requested: Option<Output>,
    ) {
        let Some(window) = self
            .dock_windows
            .iter()
            .find(|entry| entry.window.toplevel() == Some(surface))
            .map(|entry| entry.window.clone())
        else {
            return;
        };
        self.set_window_mode_for(&window, mode, enabled, requested);
    }

    pub(super) fn set_window_mode_for(
        &mut self,
        window: &Window,
        mode: Mode,
        enabled: bool,
        requested: Option<Output>,
    ) {
        if self
            .interaction
            .as_ref()
            .is_some_and(|grab| &grab.window == window)
        {
            self.finish_window_interaction();
        }
        let Some(current) = self
            .dock_windows
            .iter()
            .find(|entry| &entry.window == window)
        else {
            return;
        };
        let chosen = requested
            .as_ref()
            .and_then(|output| {
                self.output_areas
                    .iter()
                    .find(|(candidate, _, _)| candidate == output)
            })
            .or_else(|| {
                current.placement.output.as_ref().and_then(|output| {
                    self.output_areas
                        .iter()
                        .find(|(candidate, _, _)| candidate == output)
                })
            })
            .or_else(|| self.output_for_window(&current.window))
            .cloned();
        let work = chosen.as_ref().map_or(self.work_area, |(_, work, _)| *work);
        let full = chosen
            .as_ref()
            .map_or(self.fullscreen_area, |(_, _, full)| *full);
        let chosen_output = chosen.map(|(output, _, _)| output);
        let Some(entry) = self
            .dock_windows
            .iter_mut()
            .find(|entry| &entry.window == window)
        else {
            return;
        };
        let previous = entry.placement.mode();
        match mode {
            Mode::Maximized => entry.placement.maximized = enabled,
            Mode::Fullscreen => entry.placement.fullscreen = enabled,
            Mode::Normal => return,
        }
        let next = entry.placement.mode();
        if previous == next && (next == Mode::Normal || entry.placement.output == chosen_output) {
            if let Some(surface) = window
                .toplevel()
                .filter(|surface| surface.is_initial_configure_sent())
            {
                surface.send_configure();
            }
            return;
        }
        let data = entry.window.user_data();
        data.insert_if_missing(WindowMode::default);
        data.get::<WindowMode>().unwrap().0.set(next);
        entry.placement.resize = None;
        if previous == Mode::Normal {
            let location = entry
                .minimized_at
                .or_else(|| self.space.element_location(&entry.window));
            entry.placement.restore =
                location.map(|location| Rect::new(location, entry.window.geometry().size));
        }
        entry.placement.output = if next == Mode::Normal {
            None
        } else {
            chosen_output
        };
        let (size, location) = if next == Mode::Normal {
            let restore = entry.placement.restore.take();
            (
                restore
                    .filter(|rect| !rect.size.is_empty())
                    .map(|rect| rect.size),
                restore
                    .filter(|rect| {
                        self.output_areas
                            .iter()
                            .any(|(_, _, full)| full.overlaps(*rect))
                    })
                    .map_or(work.loc, |rect| rect.loc),
            )
        } else {
            let area = if next == Mode::Fullscreen { full } else { work };
            let content = if next == Mode::Maximized {
                x11_content_area(window, area)
            } else {
                area
            };
            (Some(content.size), content.loc)
        };
        data.get::<WindowMode>().unwrap().1.set(match next {
            Mode::Normal => None,
            Mode::Maximized => Some(work),
            Mode::Fullscreen => Some(full),
        });
        if let Some(surface) = window.toplevel() {
            surface.with_pending_state(|state| {
                state.states.unset(State::Resizing);
                state.states.unset(State::Maximized);
                state.states.unset(State::Fullscreen);
                match next {
                    Mode::Normal => {}
                    Mode::Maximized => {
                        state.states.set(State::Maximized);
                    }
                    Mode::Fullscreen => {
                        state.states.set(State::Fullscreen);
                    }
                }
                state.size = size;
                state.bounds = Some(work.size);
            });
            if surface.is_initial_configure_sent() {
                surface.send_configure();
            }
        } else if let Some(surface) = window.x11_surface() {
            let _ = surface.set_maximized(entry.placement.maximized);
            let _ = surface.set_fullscreen(entry.placement.fullscreen);
            let _ = surface.configure(Rect::new(location, size.unwrap_or(surface.geometry().size)));
        }
        self.motion.start(
            window,
            self.space.element_geometry(window),
            size.map(|size| Rect::new(location, size)),
        );
        if let Some(position) = &mut entry.minimized_at {
            *position = location;
        } else {
            self.space
                .map_element(entry.window.clone(), location, false);
            self.raise_dialogs();
        }
        self.dirty = true;
    }

    pub fn place_window(&mut self, command: uwu_preferences::shortcuts::Command) {
        use uwu_preferences::shortcuts::Command::*;
        let Some(window) = self.command_window() else {
            return;
        };
        let Some(entry) = self.dock_windows.iter().find(|e| e.window == window) else {
            return;
        };
        let mode = entry.placement.mode();
        let Some((_, area, _)) = self.output_for_window(&window).cloned() else {
            return;
        };
        let mut target = area;
        if matches!(command, MonitorLeft | MonitorRight) {
            let Some((output, work, _)) = self
                .output_areas
                .iter()
                .filter(|(_, other, _)| {
                    if command == MonitorLeft {
                        other.loc.x < area.loc.x
                    } else {
                        other.loc.x > area.loc.x
                    }
                })
                .min_by_key(|(_, other, _)| other.loc.x.abs_diff(area.loc.x))
                .cloned()
            else {
                return;
            };
            if mode != Mode::Normal {
                self.set_window_mode_for(&window, mode, true, Some(output));
                return;
            }
            target.size = window.geometry().size;
            target.loc =
                work.loc + (self.space.element_location(&window).unwrap_or(area.loc) - area.loc);
            target.loc.x = target.loc.x.clamp(
                work.loc.x,
                work.loc.x + (work.size.w - target.size.w).max(0),
            );
            target.loc.y = target.loc.y.clamp(
                work.loc.y,
                work.loc.y + (work.size.h - target.size.h).max(0),
            );
        } else {
            if mode == Mode::Fullscreen {
                self.set_window_mode_for(&window, Mode::Fullscreen, false, None);
            }
            self.set_window_mode_for(&window, Mode::Maximized, false, None);
            if !matches!(command, TileTop | TileBottom) {
                target.size.w /= 2;
                if matches!(command, TileRight | TileTopRight | TileBottomRight) {
                    target.loc.x += target.size.w;
                    target.size.w = area.size.w - target.size.w;
                }
            }
            if !matches!(command, TileLeft | TileRight) {
                target.size.h /= 2;
                if matches!(command, TileBottom | TileBottomRight | TileBottomLeft) {
                    target.loc.y += target.size.h;
                    target.size.h = area.size.h - target.size.h;
                }
            }
            target = x11_content_area(&window, target);
        }
        if let Some(top) = window.toplevel() {
            top.with_pending_state(|state| state.size = Some(target.size));
            top.send_pending_configure();
        } else if let Some(surface) = window.x11_surface() {
            let _ = surface.configure(target);
        }
        self.space.map_element(window, target.loc, false);
        self.raise_dialogs();
        self.dirty = true;
    }

    pub fn window_shortcut(&mut self, mode: Option<Mode>) {
        let Some(focus) = self.seat.get_keyboard().and_then(|keyboard| {
            keyboard
                .current_focus()
                .map(smithay::reexports::wayland_server::protocol::wl_surface::WlSurface::from)
        }) else {
            return;
        };
        use smithay::wayland::seat::WaylandFocus;
        let Some(entry) = self
            .dock_windows
            .iter()
            .find(|entry| entry.window.wl_surface().as_deref() == Some(&focus))
        else {
            return;
        };
        if let Some(mode) = mode {
            let window = entry.window.clone();
            let enable = entry.placement.mode() != mode;
            self.set_window_mode_for(&window, mode, enable, None);
        } else {
            self.minimize_dock_window(entry.id);
        }
    }

    pub(super) fn client_window_interaction(
        &mut self,
        surface: ToplevelSurface,
        seat: WlSeat,
        serial: Serial,
        resize: Option<ResizeEdge>,
    ) {
        let Some(pointer) = Seat::<Self>::from_resource(&seat)
            .filter(|seat| seat == &self.seat)
            .and_then(|seat| seat.get_pointer())
            .filter(|pointer| pointer.has_grab(serial))
        else {
            return;
        };
        let Some(start) = pointer.grab_start_data() else {
            return;
        };
        let Some((mut focused, _)) = start.focus else {
            return;
        };
        if !focused.id().same_client_as(&surface.wl_surface().id()) {
            return;
        }
        while let Some(parent) = get_parent(&focused) {
            focused = parent;
        }
        if &focused != surface.wl_surface() {
            return;
        }
        let edges = match resize {
            Some(edge) => match Edges::from_xdg(edge) {
                Some(edges) => Some(edges),
                None => return,
            },
            None => None,
        };
        let Some(window) = self
            .dock_windows
            .iter()
            .find(|entry| entry.window.toplevel() == Some(&surface))
            .map(|entry| entry.window.clone())
        else {
            return;
        };
        self.start_window_interaction(window, start.location, start.button, edges, true);
    }

    /// X11 EWMH requests do not carry a Wayland serial. Only accept the
    /// active implicit pointer grab of the exact requesting X11 surface.
    pub(super) fn x11_client_interaction(
        &mut self,
        surface: &smithay::xwayland::X11Surface,
        button: u32,
        resize: Option<smithay::xwayland::xwm::ResizeEdge>,
    ) {
        if self.lock.locked() || surface.is_override_redirect() {
            return;
        }
        let Some(pointer) = self
            .seat
            .get_pointer()
            .filter(|pointer| pointer.is_grabbed())
        else {
            return;
        };
        let Some(start) = pointer.grab_start_data() else {
            return;
        };
        let Some((mut focused, _)) = start.focus else {
            return;
        };
        while let Some(parent) = get_parent(&focused) {
            focused = parent;
        }
        if surface.wl_surface().as_ref() != Some(&focused) {
            return;
        }
        // EWMH uses X button numbers, whereas the seat uses Linux evdev codes.
        let Some(expected) = x11_button_code(button) else {
            return;
        };
        if start.button != expected {
            return;
        }
        use smithay::xwayland::xwm::ResizeEdge as X;
        let edges = resize.map(|edge| {
            let (x, y) = match edge {
                X::Top => (0, -1),
                X::Bottom => (0, 1),
                X::Left => (-1, 0),
                X::Right => (1, 0),
                X::TopLeft => (-1, -1),
                X::TopRight => (1, -1),
                X::BottomLeft => (-1, 1),
                X::BottomRight => (1, 1),
            };
            Edges { x, y }
        });
        let Some(window) = self
            .dock_windows
            .iter()
            .find(|entry| {
                entry.window.x11_surface() == Some(surface) && entry.minimized_at.is_none()
            })
            .map(|entry| entry.window.clone())
        else {
            return;
        };
        self.start_window_interaction(window, start.location, start.button, edges, true);
    }

    pub(super) fn cancel_x11_interaction(&mut self, window: &Window) {
        if self
            .interaction
            .as_ref()
            .is_some_and(|grab| &grab.window == window)
        {
            self.finish_window_interaction();
        }
        if self
            .pressed_x11_control
            .as_ref()
            .is_some_and(|(pressed, _)| pressed == window)
        {
            self.pressed_x11_control = None;
        }
    }

    fn resize_target(&self, position: Point<f64, Logical>) -> Option<(Window, Edges)> {
        let (window, _) = self.window_under(position)?;
        let origin = self.space.element_location(window)?;
        if self.window_clip(window).is_some() {
            return None;
        }
        let point = position - origin.to_f64();
        let size = window.geometry().size;
        // Client-side decorations can leave only a narrow resize margin. Also
        // accept presses just inside the visible edge of a normal window.
        let edge = |coordinate: f64, length: i32, inside: f64| {
            if (-8. ..inside).contains(&coordinate) {
                -1
            } else if (f64::from(length) - inside..f64::from(length) + 8.).contains(&coordinate) {
                1
            } else {
                0
            }
        };
        let x = edge(point.x, size.w, 5.);
        let y = edge(point.y, size.h, 5.);
        if x == 0 && y == 0 {
            return None;
        }
        let edges = Edges {
            x: if y == 0 {
                x
            } else {
                edge(point.x, size.w, 12.)
            },
            y: if x == 0 {
                y
            } else {
                edge(point.y, size.h, 12.)
            },
        };
        Some((window.clone(), edges))
    }

    pub fn resize_cursor(&self, position: Point<f64, Logical>) -> Option<cursor_icon::CursorIcon> {
        let edges = if let Some(grab) = &self.interaction {
            if grab.resize.is_none() {
                return Some(cursor_icon::CursorIcon::Move);
            }
            grab.resize
        } else {
            self.resize_target(position).map(|(_, edges)| edges)
        }?;
        use cursor_icon::CursorIcon::*;
        Some(match (edges.x, edges.y) {
            (-1, -1) | (1, 1) => NwseResize,
            (-1, 1) | (1, -1) => NeswResize,
            (0, _) => NsResize,
            _ => EwResize,
        })
    }

    pub fn edge_window_resize(&mut self, position: Point<f64, Logical>, button: u32) -> bool {
        let Some((window, edges)) = self.resize_target(position) else {
            return false;
        };
        let window = window.clone();
        if self.start_window_interaction(window.clone(), position, button, Some(edges), false) {
            self.focus(Some(window));
            return true;
        }
        false
    }

    pub fn alt_window_interaction(&mut self, position: Point<f64, Logical>, button: u32) -> bool {
        let Some((window, _)) = self.window_under(position) else {
            return false;
        };
        let window = window.clone();
        let resize = match button {
            0x110 => None,
            0x111 => {
                let Some(location) = self.space.element_location(&window) else {
                    return false;
                };
                let relative = position - location.to_f64();
                let size = window.geometry().size;
                Some(Edges {
                    x: if relative.x < f64::from(size.w) / 2. {
                        -1
                    } else {
                        1
                    },
                    y: if relative.y < f64::from(size.h) / 2. {
                        -1
                    } else {
                        1
                    },
                })
            }
            _ => return false,
        };
        if self.start_window_interaction(window.clone(), position, button, resize, false) {
            self.focus(Some(window));
            true
        } else {
            false
        }
    }

    fn start_window_interaction(
        &mut self,
        window: Window,
        start: Point<f64, Logical>,
        button: u32,
        resize: Option<Edges>,
        client_button: bool,
    ) -> bool {
        if self.lock.locked()
            || window
                .x11_surface()
                .is_some_and(|surface| surface.is_override_redirect())
            || self.interaction.is_some()
            || self.shell.open
            || self.shell.tray.open.is_some()
            || self.window_clip(&window).is_some()
        {
            return false;
        }
        let Some(location) = self.space.element_location(&window) else {
            return false;
        };
        let size = window.geometry().size;
        if size.is_empty() {
            return false;
        }
        let original = Rect::new(location, size);
        if let Some(entry) = self
            .dock_windows
            .iter_mut()
            .find(|entry| entry.window == window)
        {
            entry.placement.resize = resize.map(|edges| ResizeAnchor {
                original,
                edges,
                final_serial: None,
                acknowledged: false,
            });
        }
        self.interaction = Some(Interaction {
            window,
            button,
            start,
            original,
            resize,
            client_button,
            last_size: size,
            keyboard_delta: (0.0, 0.0).into(),
        });
        true
    }

    pub fn window_interaction_active(&self) -> bool {
        self.interaction.is_some()
    }

    pub fn begin_keyboard_move(&mut self, resize: bool) {
        if let Some(window) = self.command_window() {
            self.start_window_interaction(
                window,
                (0.0, 0.0).into(),
                0,
                resize.then_some(Edges { x: 1, y: 1 }),
                false,
            );
        }
    }

    pub fn keyboard_move(&mut self, key: smithay::input::keyboard::Keysym, fine: bool) -> bool {
        use smithay::input::keyboard::Keysym as K;
        let Some(grab) = self.interaction.as_mut().filter(|g| g.button == 0) else {
            return false;
        };
        let step = if fine { 1.0 } else { 16.0 };
        match key {
            K::Left => grab.keyboard_delta.x -= step,
            K::Right => grab.keyboard_delta.x += step,
            K::Up => grab.keyboard_delta.y -= step,
            K::Down => grab.keyboard_delta.y += step,
            K::Return | K::KP_Enter => {
                self.finish_window_interaction();
                return true;
            }
            K::Escape => {
                self.apply_window_motion((0.0, 0.0).into());
                self.finish_window_interaction();
                return true;
            }
            _ => return false,
        }
        let position = grab.keyboard_delta;
        self.apply_window_motion(position)
    }

    pub fn window_motion(&mut self, position: Point<f64, Logical>) -> bool {
        if self.interaction.as_ref().is_some_and(|g| g.button == 0) {
            return true;
        }
        self.apply_window_motion(position)
    }

    fn apply_window_motion(&mut self, position: Point<f64, Logical>) -> bool {
        let Some(grab) = &mut self.interaction else {
            return false;
        };
        let delta: Point<i32, Logical> = (position - grab.start).to_i32_round();
        if let Some(edges) = grab.resize {
            if let Some(surface) = grab.window.x11_surface() {
                let min = surface.min_size().unwrap_or_else(|| (1, 1).into());
                let max = surface.max_size().unwrap_or_else(|| (0, 0).into());
                let size = Size::from((
                    x11_dimension(
                        grab.original
                            .size
                            .w
                            .saturating_add(delta.x.saturating_mul(edges.x)),
                        min.w,
                        max.w,
                    ),
                    x11_dimension(
                        grab.original
                            .size
                            .h
                            .saturating_add(delta.y.saturating_mul(edges.y)),
                        min.h,
                        max.h,
                    ),
                ));
                if size != grab.last_size {
                    grab.last_size = size;
                    let anchor = ResizeAnchor {
                        original: grab.original,
                        edges,
                        final_serial: None,
                        acknowledged: true,
                    };
                    let _ = surface.configure(Rect::new(anchor.location(size), size));
                }
                return true;
            }
            let Some(surface) = grab.window.toplevel() else {
                return true;
            };
            let constraints = with_states(surface.wl_surface(), |state| {
                *state.cached_state.get::<SurfaceCachedState>().current()
            });
            let clamp = |value: i32, min: i32, max: i32| {
                let min = min.max(1);
                value.clamp(min, if max > 0 { max.max(min) } else { i32::MAX })
            };
            let size = Size::from((
                clamp(
                    grab.original.size.w.saturating_add(delta.x * edges.x),
                    constraints.min_size.w,
                    constraints.max_size.w,
                ),
                clamp(
                    grab.original.size.h.saturating_add(delta.y * edges.y),
                    constraints.min_size.h,
                    constraints.max_size.h,
                ),
            ));
            if size != grab.last_size {
                grab.last_size = size;
                surface.with_pending_state(|state| {
                    state.size = Some(size);
                    state.states.set(State::Resizing);
                });
                surface.send_pending_configure();
            }
        } else {
            let mut location = grab.original.loc + delta;
            if x11_has_frame(&grab.window)
                && let Some((_, area, _)) = self
                    .output_areas
                    .iter()
                    .find(|(_, _, full)| full.to_f64().contains(position))
            {
                location.y = location.y.max(area.loc.y + X11_TITLE_HEIGHT);
            }
            if self
                .space
                .element_location(&grab.window)
                .is_some_and(|current| current != location)
            {
                if let Some(surface) = grab.window.x11_surface() {
                    let _ = surface.configure(Rect::new(location, surface.geometry().size));
                }
                self.space.map_element(grab.window.clone(), location, false);
                self.raise_dialogs();
                self.dirty = true;
            }
        }
        true
    }

    pub fn window_button(&mut self, button: u32, released: bool) -> Option<bool> {
        let grab = self.interaction.as_ref()?;
        let forward = grab.client_button;
        if released && button == grab.button {
            self.finish_window_interaction();
        }
        Some(forward)
    }

    pub fn cancel_window_interaction(&mut self) {
        let client_button = self
            .interaction
            .as_ref()
            .filter(|grab| grab.client_button)
            .map(|grab| grab.button);
        self.finish_window_interaction();
        if let Some((button, pointer)) = client_button.zip(self.seat.get_pointer()) {
            let time = self.started.elapsed().as_millis() as u32;
            pointer.button(
                self,
                &ButtonEvent {
                    button,
                    state: ButtonState::Released,
                    serial: SERIAL_COUNTER.next_serial(),
                    time,
                },
            );
            pointer.frame(self);
        }
    }

    pub(super) fn cancel_destroyed_window_interaction(&mut self, surface: &ToplevelSurface) {
        if self
            .interaction
            .as_ref()
            .is_some_and(|grab| grab.window.toplevel() == Some(surface))
        {
            self.interaction = None;
        }
    }

    pub(super) fn finish_window_interaction(&mut self) {
        let Some(grab) = self.interaction.take() else {
            return;
        };
        if grab.window.x11_surface().is_some()
            && let Some(entry) = self
                .dock_windows
                .iter_mut()
                .find(|entry| entry.window == grab.window)
        {
            entry.placement.resize = None;
        }
        if grab.resize.is_some()
            && let Some(surface) = grab.window.toplevel()
        {
            surface.with_pending_state(|state| {
                state.states.unset(State::Resizing);
            });
            let serial = surface.send_pending_configure();
            if let Some(entry) = self
                .dock_windows
                .iter_mut()
                .find(|entry| entry.window == grab.window)
                && let Some(anchor) = &mut entry.placement.resize
            {
                if let Some(serial) = serial {
                    anchor.final_serial = Some(serial);
                } else {
                    entry.placement.resize = None;
                }
            }
        }
    }

    pub(super) fn ack_window_resize(&mut self, surface: &WlSurface, serial: Serial) {
        if let Some(entry) = self.dock_windows.iter_mut().find(|entry| {
            entry
                .window
                .toplevel()
                .is_some_and(|top| top.wl_surface() == surface)
        }) && let Some(anchor) = &mut entry.placement.resize
            && anchor.final_serial.is_some_and(|last| serial >= last)
        {
            anchor.acknowledged = true;
        }
    }
}

fn x11_button_code(button: u32) -> Option<u32> {
    match button {
        1 => Some(0x110),
        2 => Some(0x112),
        3 => Some(0x111),
        8 => Some(0x113),
        9 => Some(0x114),
        _ => None,
    }
}

fn x11_dimension(value: i32, min: i32, max: i32) -> i32 {
    let min = min.clamp(1, i32::from(u16::MAX));
    let max = if max > 0 {
        max.clamp(min, i32::from(u16::MAX))
    } else {
        i32::from(u16::MAX)
    };
    value.clamp(min, max)
}

#[cfg(test)]
mod x11_interaction_tests {
    use super::*;
    #[test]
    fn button_mapping_rejects_wheel_and_keyboard_requests() {
        assert_eq!(x11_button_code(1), Some(0x110));
        assert_eq!(x11_button_code(2), Some(0x112));
        assert_eq!(x11_button_code(3), Some(0x111));
        assert_eq!(x11_button_code(0), None);
        assert_eq!(x11_button_code(4), None);
    }
    #[test]
    fn size_constraints_are_bounded_and_handle_invalid_hints() {
        assert_eq!(x11_dimension(20, 100, 500), 100);
        assert_eq!(x11_dimension(900, 100, 500), 500);
        assert_eq!(x11_dimension(100, 300, 20), 300);
        assert_eq!(x11_dimension(i32::MAX, 0, 0), 65535);
        assert_eq!(x11_dimension(-1, -5, 0), 1);
    }
}
