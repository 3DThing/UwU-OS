use std::{
    error::Error,
    path::{Path, PathBuf},
    time::Duration,
};

use super::{cursor::Cursors, screenshot::Capture};
mod layers;
use crate::{
    shell::{ScreenshotElement, ShellTextures},
    system::preferences::VisualProfile,
    wayland::Session,
};
use layers::{Layers, SharedTexture};
use smithay::{
    backend::renderer::{
        element::{
            AsRenderElements, Element, Kind, render_elements,
            surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree},
            texture::TextureRenderElement,
            utils::{CropRenderElement, Relocate, RelocateRenderElement, RescaleRenderElement},
        },
        gles::{GlesRenderer, GlesTexture},
    },
    desktop::PopupManager,
    reexports::calloop::{
        EventLoop, LoopHandle,
        timer::{TimeoutAction, Timer},
    },
    utils::{Logical, Physical, Point, Rectangle, Size},
    wayland::seat::WaylandFocus,
};

type Moving<E> = RelocateRenderElement<RescaleRenderElement<E>>;

#[derive(Clone, Copy)]
struct WindowTransform {
    pivot: Point<i32, Physical>,
    offset: Point<i32, Physical>,
    scale: (f64, f64),
}

impl WindowTransform {
    fn apply<E: Element>(&self, element: E) -> Moving<E> {
        RelocateRenderElement::from_element(
            RescaleRenderElement::from_element(element, self.pivot, self.scale),
            self.offset,
            Relocate::Relative,
        )
    }
}

type Thumbnail =
    RelocateRenderElement<RescaleRenderElement<WaylandSurfaceRenderElement<GlesRenderer>>>;

render_elements! {
    pub(super) SceneElement<=GlesRenderer>;
    Shell=TextureRenderElement<GlesTexture>,
    CachedShell=SharedTexture,
    ScreenshotSolid=smithay::backend::renderer::element::solid::SolidColorRenderElement,
    Thumbnail=Thumbnail,
    MovingTitle=Moving<TextureRenderElement<GlesTexture>>,
    MovingBorder=Moving<smithay::backend::renderer::element::solid::SolidColorRenderElement>,
    Client=WaylandSurfaceRenderElement<GlesRenderer>,
    ClippedClient=CropRenderElement<WaylandSurfaceRenderElement<GlesRenderer>>,
}

// Cache only shell-owned render elements. Never keep a Wayland client's
// buffer alive solely to speed up pointer motion.
pub(super) struct DesktopScene {
    viewport: Rectangle<i32, Logical>,
    elements: Vec<SceneElement>,
}

impl DesktopScene {
    pub fn matches(&self, viewport: Rectangle<i32, Logical>) -> bool {
        self.viewport == viewport
    }
}

pub(super) struct Scene {
    pub textures: ShellTextures,
    cursors: Cursors,
    capture: Capture,
    design: Option<PathBuf>,
    loop_handle: LoopHandle<'static, Session>,
    night: smithay::backend::renderer::element::solid::SolidColorBuffer,
    scratch: Vec<SceneElement>,
    layers: Layers,
}

impl Scene {
    pub fn new(
        event_loop: &EventLoop<'static, Session>,
        renderer: &mut GlesRenderer,
        state: &mut Session,
        design: Option<PathBuf>,
    ) -> Result<Self, Box<dyn Error>> {
        if let Err(error) = crate::system::desktop::attach(event_loop, state) {
            tracing::warn!(%error, "Unable to monitor desktop directory");
        }
        if let Err(error) = crate::system::volumes::attach(event_loop) {
            tracing::warn!(%error, "Unable to monitor removable volumes");
        }
        let (textures, cursors) = Self::load(event_loop, renderer, state, design.as_deref())?;
        let capture = super::screenshot::attach(event_loop, &state.socket)?;
        use crate::shell::panel::until_next_minute;
        event_loop
            .handle()
            .insert_source(Timer::from_duration(until_next_minute()), |_, _, state| {
                tracing::debug!(target: "uwu_redraw", reason = "clock", "Redraw event");
                state.shell.tray.refresh_date();
                crate::system::preferences::update_night(state);
                crate::system::idle::tick(state);
                if state.lock.locked() {
                    state.dirty = true;
                } else {
                    state.invalidate_primary();
                }
                TimeoutAction::ToDuration(until_next_minute())
            })
            .map_err(|error| error.error)?;
        Ok(Self {
            textures,
            cursors,
            capture,
            design,
            loop_handle: event_loop.handle(),
            night: smithay::backend::renderer::element::solid::SolidColorBuffer::new(
                (0, 0),
                [0.; 4],
            ),
            scratch: Vec::new(),
            layers: Layers::default(),
        })
    }

    fn load(
        event_loop: &EventLoop<'static, Session>,
        renderer: &mut GlesRenderer,
        state: &mut Session,
        design: Option<&Path>,
    ) -> Result<(ShellTextures, Cursors), Box<dyn Error>> {
        let profile = VisualProfile::from(uwu_preferences::Preferences::load().unwrap_or_default());
        state.visual.requested = profile.clone();
        let (textures, cursors) = Self::load_resources(renderer, state, design, profile)?;
        state.visual.loader.attach(event_loop, design)?;
        if let Err(error) = crate::system::preferences::watch(event_loop) {
            tracing::warn!(%error, "Unable to monitor session preferences");
        }
        if let Some(directory) = design {
            crate::shell::design::watch(event_loop, directory)?;
            state.launcher.set_live_design(directory.to_path_buf());
            println!("Live design: {}", directory.display());
        }
        Ok((textures, cursors))
    }

    fn load_resources(
        renderer: &mut GlesRenderer,
        state: &mut Session,
        design: Option<&Path>,
        mut profile: VisualProfile,
    ) -> Result<(ShellTextures, Cursors), Box<dyn Error>> {
        let cursors = Cursors::new(renderer, profile.cursor.clone())?;
        let mut textures = ShellTextures::new(renderer, design, profile.panels.clone())?;
        profile.cursor = cursors.path().map(PathBuf::from);
        if (profile.appearance.theme.is_some() || profile.appearance.wallpaper.is_some())
            && let Err(error) = textures.reload(renderer, design, &profile.appearance)
        {
            tracing::warn!(%error, "Ignoring invalid appearance preferences");
            profile.appearance = Default::default();
        }
        state.cursor_extent = cursors.extent();
        state
            .launcher
            .set_live_theme(profile.appearance.theme.clone());
        state.visual.applied = profile;
        state.visual.loader.committed(&textures);
        state.shell.window_style = textures.theme().window.clone().unwrap_or_default();
        state.launcher.set_application_theme(textures.theme());
        state
            .launcher
            .set_cursor_theme(cursors.path().map(PathBuf::from));
        Ok((textures, cursors))
    }

    pub fn release_capture(&mut self) {
        self.capture.reset_renderer();
    }

    pub fn reset_renderer(
        &mut self,
        renderer: &mut GlesRenderer,
        state: &mut Session,
    ) -> Result<(), Box<dyn Error>> {
        // Rebuild the last working scene without consuming queued changes.
        let profile = state.visual.applied.clone();
        let (textures, cursors) =
            Self::load_resources(renderer, state, self.design.as_deref(), profile)?;
        // A prepared wallpaper may have reused the old renderer’s background.
        if state.visual.loader.busy() {
            state.visual.loader.invalidate();
            state.visual.schedule_design();
        }
        self.textures = textures;
        self.cursors = cursors;
        self.capture.reset_renderer();
        self.layers = Layers::default();
        Ok(())
    }

    pub fn recycle_elements(&mut self, mut elements: Vec<SceneElement>) {
        // Keep only allocation capacity; release all client buffers/textures
        // promptly instead of retaining the rendered scene until another frame.
        elements.clear();
        self.scratch = elements;
    }

    pub fn can_prepare_cursor_only(state: &Session) -> bool {
        !state.lock.locked()
            && !state.dirty
            && !state.visual.pending
            && !state.visual.loader.ready()
            && !state.refresh_output
            && !state.resize_nested
            && !state.shell.open
            && state.shell.tray.open.is_none()
            && !state.shell.screenshot.open
            && state.video_capture.is_none()
            && !state.shell.dock.dragging()
            && !state.shell.dock.desktop_band_active()
            && state.client_drag_icon().is_none()
            && state.desktop_drag_icon().is_none()
            && !matches!(
                &state.cursor_image,
                smithay::input::pointer::CursorImageStatus::Surface(_)
            )
    }

    pub fn can_cache_desktop(state: &Session) -> bool {
        Self::can_prepare_cursor_only(state) && state.space.elements().next().is_none()
    }

    pub fn cached_elements(
        &mut self,
        renderer: &mut GlesRenderer,
        state: &mut Session,
        mut cache: DesktopScene,
    ) -> SceneLayers {
        // Defense in depth: no cached desktop or client cursor on the lock path.
        if state.lock.locked() {
            self.recycle_elements(cache.elements);
            return (std::mem::take(&mut self.scratch), Vec::new(), 0);
        }
        let count = prepend_cursor(
            &self.cursors,
            &self.loop_handle,
            renderer,
            state,
            cache.viewport.loc,
            &mut cache.elements,
        );
        (cache.elements, Vec::new(), count)
    }

    pub fn remember_desktop(
        &mut self,
        viewport: Rectangle<i32, Logical>,
        mut elements: Vec<SceneElement>,
        cursor_count: usize,
        cacheable: bool,
    ) -> Option<DesktopScene> {
        // Bound metadata storage; all remaining elements must be shell textures,
        // with no client/thumbnail buffers or screenshot layers.
        if cacheable
            && elements.len() <= 512
            && cursor_count <= elements.len()
            && elements.iter().enumerate().all(|(index, element)| {
                matches!(
                    element,
                    SceneElement::Shell(_) | SceneElement::CachedShell(_)
                ) && (element.kind() == Kind::Cursor) == (index < cursor_count)
            })
        {
            elements.drain(..cursor_count);
            if elements.capacity() > 1024 {
                elements.shrink_to(512);
            }
            Some(DesktopScene { viewport, elements })
        } else {
            self.recycle_elements(elements);
            None
        }
    }

    pub fn elements(
        &mut self,
        renderer: &mut GlesRenderer,
        state: &mut Session,
        viewport: Rectangle<i32, Logical>,
        shell_output: bool,
        refresh_scene: bool,
    ) -> Result<SceneLayers, Box<dyn Error>> {
        // Before suspend only an opaque black frame may reach KMS. Do
        // not show the unlock UI, wallpaper or pointer until resume.
        if state.lock.locked() && state.sleep.quiescing() {
            self.release_capture();
            self.scratch.clear();
            return Ok((std::mem::take(&mut self.scratch), Vec::new(), 0));
        }
        // Consume one event. Failed components remain different from the
        // requested profile, but only another event may schedule a retry.
        let apply_visual = shell_output && std::mem::take(&mut state.visual.pending);
        if apply_visual && state.visual.requested.cursor != state.visual.applied.cursor {
            let path = state.visual.requested.cursor.clone();
            match self.cursors.load_path(renderer, path.clone()) {
                Ok(()) => {
                    state.cursor_extent = self.cursors.extent();
                    state.visual.applied.cursor = path.clone();
                    state.launcher.set_cursor_theme(path);
                }
                Err(error) => tracing::warn!(%error, "Cursor theme rejected"),
            }
        }
        let mut refresh_scene = refresh_scene;
        if shell_output && let Some(prepared) = state.visual.loader.take() {
            match self.textures.apply_design(renderer, *prepared) {
                Ok(()) => {
                    state.visual.loader.committed(&self.textures);
                    state.visual.design_applied();
                    state
                        .launcher
                        .set_live_theme(state.visual.applied.appearance.theme.clone());
                    self.layers = Layers::default();
                    refresh_scene = true;
                    let (top, bottom) = self.textures.panel.layout.reserved_bounds(viewport.size);
                    state.update_work_area(viewport.size, top, bottom);
                    state.shell.window_style =
                        self.textures.theme().window.clone().unwrap_or_default();
                    state.launcher.set_application_theme(self.textures.theme());
                }
                Err(error) => tracing::warn!(%error, "Design reload rejected"),
            }
        }
        if apply_visual && state.visual.requested.panels != state.visual.applied.panels {
            let panels = state.visual.requested.panels.clone();
            match self.textures.apply_panel_preferences(renderer, &panels) {
                Ok(()) => {
                    // Invalidate geometry-dependent layer descriptors once; no
                    // cursor, wallpaper or application theme reload is necessary.
                    self.layers = Layers::default();
                    state.shell.dock.set_placement(panels.dock);
                    state.shell.dock.set_behavior(panels.dock_behavior);
                    state.shell.indicators.configure(&panels);
                    state.visual.applied.panels = panels;
                    if state.shell.tray.open.is_some() {
                        state.close_tray();
                        if !state.shell.open {
                            state.focus(state.front_window());
                        }
                    }
                    state.shell.menu.hovered = None;
                    state.shell.menu.pressed = None;
                    let (top, bottom) = self.textures.panel.layout.reserved_bounds(viewport.size);
                    state.update_work_area(viewport.size, top, bottom);
                    refresh_scene = true;
                }
                Err(error) => tracing::warn!(%error, "Panel preferences rejected"),
            }
        }
        // The lock scene uses only compositor-owned textures and named
        // theme cursors. No client cursor surface or desktop is sampled.
        if state.lock.locked() {
            state.shell.notification_view = Default::default();
            if let Some(center) = &state.notifications {
                center.hover(None);
            }
            self.release_capture();
            self.scratch.clear();
            use crate::shell::session_lock::{self, Interaction};
            let interaction =
                state
                    .seat
                    .get_pointer()
                    .map_or_else(Interaction::default, |pointer| {
                        let pos = pointer.current_location() - viewport.loc.to_f64();
                        let (w, h) = (viewport.size.w, viewport.size.h);
                        Interaction {
                            button_hover: session_lock::unlock_hit(w, h, pos.x, pos.y),
                            button_pressed: state.native_lock.button_down,
                            field_hover: session_lock::password_hit(w, h, pos.x, pos.y),
                            layout_hover: session_lock::layout_hit(w, h, pos.x, pos.y),
                            layout_pressed: state.native_lock.layout_down,
                        }
                    });
            let cursor_count = match self.textures.lock_elements(
                renderer,
                &state.lock_view,
                state.shell.tray.layout_code(),
                (viewport.size.w, viewport.size.h).into(),
                interaction,
            ) {
                Ok(elements) => {
                    self.scratch
                        .extend(elements.into_iter().map(SceneElement::Shell));
                    prepend_cursor(
                        &self.cursors,
                        &self.loop_handle,
                        renderer,
                        state,
                        viewport.loc,
                        &mut self.scratch,
                    )
                }
                Err(error) => {
                    tracing::warn!(%error, "Unable to render lock UI");
                    state.lock.set_isolated(false);
                    0
                }
            };
            return Ok((std::mem::take(&mut self.scratch), Vec::new(), cursor_count));
        }
        let refresh_scene = if shell_output {
            if refresh_scene {
                // All three panels use the same event-driven overlap rule.
                // Only mapped window geometry on the current output counts.
                let overlaps = |mut bounds: Rectangle<i32, Logical>| {
                    bounds.loc += viewport.loc;
                    !bounds.size.is_empty()
                        && state.space.elements().any(|window| {
                            state
                                .space
                                .element_geometry(window)
                                .is_some_and(|rect| rect.overlaps(bounds))
                        })
                };
                let layout = &self.textures.panel.layout;
                layout.set_viewport(viewport.size);
                let indicator_area = state.shell.indicators.reveal_area(layout, viewport.size.w);
                layout.update_smart_overlap(viewport.size, indicator_area, &overlaps);
                let dock_overlap = state
                    .shell
                    .dock
                    .smart_hide_bounds(viewport.size)
                    .is_some_and(overlaps);
                state.shell.dock.set_smart_overlap(dock_overlap);
            }
            let point = state
                .seat
                .get_pointer()
                .map(|pointer| pointer.current_location() - viewport.loc.to_f64());
            self.textures.panel.layout.reduced_motion = !state.shell.tray.power_mode.effects();
            let changed = state.shell.update_panel_visibility(
                &self.textures.panel.layout,
                viewport.size,
                point,
            );
            let icon_motion_allowed = state.shell_visible()
                && !state.shell.open
                && state.shell.tray.open.is_none()
                && (!state.shell.screenshot.open || state.shell.screenshot.recording.is_some());
            let changed = state.shell.dock.advance_icon_motion(
                std::time::Instant::now(),
                viewport.size,
                icon_motion_allowed,
            ) || changed;
            let animating = self.textures.panel.layout.animating() || state.shell.dock.animating();
            if state.shell_visible() && animating && !state.panel_animation_timer {
                // One shot per animated frame; when all panels settle there is
                // no recurring timer or redraw request.
                state.panel_animation_timer = self.loop_handle.insert_source(
                    Timer::from_duration(Duration::from_millis(16)),
                    |_, _, state| {
                        tracing::debug!(target: "uwu_redraw", reason = "panel_animation", "Redraw event");
                        state.panel_animation_timer = false;
                        if !state.lock.locked() && state.shell_visible() { state.invalidate_primary(); }
                        TimeoutAction::Drop
                    },
                ).is_ok();
            }
            changed || refresh_scene
        } else {
            refresh_scene
        };
        let Self {
            textures,
            cursors,
            capture,
            design: _,
            loop_handle,
            night,
            scratch,
            layers,
        } = self;
        let size: Size<i32, Physical> = (viewport.size.w, viewport.size.h).into();
        if shell_output && refresh_scene {
            state.shell.dock.refresh_geometry((size.w, size.h).into());
        }
        // A hover deadline is a one-shot event, not an idle polling loop.
        // Re-evaluate the current candidate on wakeup; a cancelled hover does
        // not request a frame and an old deadline cannot open the wrong tile.
        let allow_dock_preview =
            state.shell_visible() && !state.shell.open && state.shell.tray.open.is_none();
        let mut refresh_scene = refresh_scene;
        if shell_output {
            let now = std::time::Instant::now();
            refresh_scene |=
                state
                    .shell
                    .dock
                    .advance_preview(now, viewport.size, allow_dock_preview);
            if let Some(deadline) = state.shell.dock.preview_deadline()
                && !state.dock_preview_timer
            {
                state.dock_preview_timer = loop_handle.insert_source(
                    Timer::from_duration(deadline.saturating_duration_since(now)),
                    |_, _, state| {
                        tracing::debug!(target: "uwu_redraw", reason = "dock_preview", "Redraw event");
                        state.dock_preview_timer = false;
                        if !state.lock.locked() && state.shell.dock.preview_deadline().is_some() {
                            state.invalidate_primary();
                        }
                        TimeoutAction::Drop
                    },
                ).is_ok();
            }
        }
        let mut previewed = Vec::new();
        if shell_output && refresh_scene && state.shell_visible() {
            state
                .shell
                .dock
                .desktop
                .prepare_desktop_previews((size.w, size.h).into());
            textures.panel.update_tray(renderer, &state.shell.tray)?;
            textures.indicators.update(
                renderer,
                &state.shell.indicators,
                &textures.panel.layout,
                size.w,
            )?;
            let popup = textures
                .panel
                .layout
                .tray_rect()
                .map(|bar| state.shell.tray.rect(bar, (size.w, size.h).into()).size)
                .unwrap_or_default();
            textures.tray.update(renderer, &state.shell.tray, popup)?;

            if state.shell.open {
                textures.sync_menu(&mut state.shell.menu);
                textures.menu.update(renderer, &state.shell.menu)?;
            } else {
                textures.menu.release_base();
            }
            textures.update_dock(renderer, &state.shell.dock, size, allow_dock_preview)?;
        }
        let mut scene = std::mem::take(scratch);
        if let Some(pointer) = state.seat.get_pointer() {
            let position = pointer.current_location().to_i32_round() - viewport.loc;
            if let Some((surface, offset)) = state.client_drag_icon() {
                scene.extend(render_elements_from_surface_tree::<_, SceneElement>(
                    renderer,
                    surface,
                    (position + offset).to_physical(1),
                    1.,
                    1.,
                    Kind::Unspecified,
                ));
            } else if shell_output
                && let Some(file) = state.desktop_drag_icon()
                && !state.shell.dock.desktop_drag_preview()
            {
                scene.push(SceneElement::Shell(
                    textures.dock.desktop_drag_icon(file, position),
                ));
            }
        }
        if shell_output
            && let Some(element) =
                textures.level_element(renderer, &state.osd, viewport.size.w, viewport.size.h)
        {
            scene.push(SceneElement::Shell(element));
        }
        // Context menus have their own foreground layer, above panel and dock artwork.
        if shell_output && state.shell.dock.context_open() && state.shell_visible() {
            scene.extend(
                textures
                    .dock
                    .context_elements(&state.shell.dock, size)
                    .into_iter()
                    .map(SceneElement::Shell),
            );
        }
        let popup_index = scene.len();
        let mut popup_elements = Vec::new();
        if shell_output && state.shell.dock.desktop.name_overlay_active() && state.shell_visible() {
            scene.extend(
                textures
                    .dock
                    .desktop_name_element(&state.shell.dock, (size.w, size.h).into())
                    .map(SceneElement::Shell),
            );
        }
        // Notification overlay is independent of the panel/fullscreen policy and clients.
        if shell_output {
            if let Some(center) = &state.notifications {
                let dock_top = state.shell.dock.work_area_bottom(viewport.size);
                let (elements, view) = textures.notification_elements(
                    renderer,
                    center,
                    viewport,
                    dock_top,
                    &state.shell.indicators,
                );
                let hover = state
                    .seat
                    .get_pointer()
                    .filter(|pointer| {
                        !pointer.is_grabbed()
                            && !state.shell.screenshot.open
                            && !state.popup_grab_active()
                    })
                    .and_then(|pointer| view.hit(viewport, pointer.current_location()));
                center.hover(hover);
                state.shell.notification_view = view;
                scene.extend(elements.into_iter().map(SceneElement::Shell));
            } else {
                state.shell.notification_view = Default::default();
            }
        }
        if shell_output && state.shell_visible() {
            if state.desktop_drag_icon().is_none() || state.shell.dock.desktop_drag_preview() {
                scene.extend(
                    textures
                        .dock
                        .drag_elements(&state.shell.dock)
                        .map(SceneElement::Shell),
                );
            }
            // Never construct surface render elements when the preview popup
            // is not allowed, even if a cached scene texture still exists.
            let thumbnails = if allow_dock_preview {
                textures
                    .dock
                    .thumbnails(&state.shell.dock, (size.w, size.h).into())
            } else {
                Vec::new()
            };
            for (id, rect) in thumbnails {
                let Some(window) = state.dock_window(id) else {
                    continue;
                };
                let bbox = window.bbox();
                let Some(surface) = window.wl_surface().filter(|_| !bbox.is_empty()) else {
                    continue;
                };
                let scale = (f64::from(rect.size.w) / f64::from(bbox.size.w))
                    .min(f64::from(rect.size.h) / f64::from(bbox.size.h))
                    .min(1.0);
                let extent = bbox.size.to_f64().to_physical(scale).to_i32_round::<i32>();
                let location = rect.loc.to_physical(1)
                    + Point::from(((rect.size.w - extent.w) / 2, (rect.size.h - extent.h) / 2));
                let surfaces: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
                    render_elements_from_surface_tree(
                        renderer,
                        &surface,
                        Point::from((-bbox.loc.x, -bbox.loc.y)),
                        1.,
                        1.,
                        Kind::Unspecified,
                    );
                scene.extend(surfaces.into_iter().map(|element| {
                    let scaled =
                        RescaleRenderElement::from_element(element, Point::from((0, 0)), scale);
                    SceneElement::Thumbnail(RelocateRenderElement::from_element(
                        scaled,
                        location,
                        Relocate::Relative,
                    ))
                }));
                if state.space.element_location(window).is_none() {
                    previewed.push(id);
                }
            }
            layers.foreground(textures, &state.shell, size, &mut scene);
        } else if shell_output {
            layers.hide_foreground();
        }
        let frame_time = std::time::Instant::now();
        if state.motion.running() && !state.motion.pending {
            state.motion.pending = loop_handle
                .insert_source(
                    Timer::from_duration(Duration::from_secs_f64(1.0 / 60.0)),
                    |_, _, state| {
                        state.advance_windows();
                        TimeoutAction::Drop
                    },
                )
                .is_ok();
        }
        textures.prune_window_frames();
        for window in state.space.elements().rev() {
            let Some(location) = state.space.element_location(window) else {
                continue;
            };
            let origin = location - window.geometry().loc;
            let mut bounds = window.bbox_with_popups();
            bounds.loc += origin;
            let titlebar = state.x11_titlebar(window);
            if let Some(bar) = titlebar {
                bounds = bounds.merge(bar);
            }
            let size = window.geometry().size;
            let frame = state
                .motion
                .frame(window, frame_time)
                .filter(|_| !size.is_empty());
            let transform = frame.map(|rect| WindowTransform {
                pivot: (location - viewport.loc).to_physical(1),
                offset: (rect.loc - location).to_physical(1),
                scale: (
                    rect.size.w as f64 / size.w as f64,
                    rect.size.h as f64 / size.h as f64,
                ),
            });
            if !viewport.overlaps(bounds) && !frame.is_some_and(|r| viewport.overlaps(r)) {
                continue;
            }
            if let Some(mut bar) = titlebar {
                bar.loc -= viewport.loc;
                match textures.x11_frame(renderer, window, bar) {
                    Ok((title, borders)) if transform.is_some() => {
                        let motion = transform.unwrap();
                        scene.extend(
                            title
                                .into_iter()
                                .flatten()
                                .map(|e| SceneElement::MovingTitle(motion.apply(e))),
                        );
                        scene.extend(
                            borders
                                .into_iter()
                                .flatten()
                                .map(|e| SceneElement::MovingBorder(motion.apply(e))),
                        );
                    }
                    Ok((title, borders)) => {
                        scene.extend(title.into_iter().flatten().map(SceneElement::Shell));
                        scene.extend(
                            borders
                                .into_iter()
                                .flatten()
                                .map(SceneElement::ScreenshotSolid),
                        );
                    }
                    Err(error) => tracing::debug!(%error, "Cannot render X11 titlebar"),
                }
            }
            let origin = (origin - viewport.loc).to_physical(1);
            if window
                .x11_surface()
                .is_some_and(|surface| surface.is_override_redirect())
            {
                popup_elements.extend(
                    window
                        .render_elements::<WaylandSurfaceRenderElement<GlesRenderer>>(
                            renderer,
                            origin,
                            1.0.into(),
                            1.0,
                        )
                        .into_iter()
                        .map(SceneElement::Client),
                );
                continue;
            }
            // Smithay's Window renderer combines popups and the parent. Render
            // each popup tree once here so it can exceed the parent's clip and panels.
            let elements = if let Some(toplevel) = window.toplevel() {
                let root = toplevel.wl_surface();
                for (popup, offset) in PopupManager::popups_for_surface(root) {
                    let location = origin
                        + (window.geometry().loc + offset - popup.geometry().loc).to_physical(1);
                    let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
                        render_elements_from_surface_tree(
                            renderer,
                            popup.wl_surface(),
                            location,
                            1.,
                            1.,
                            Kind::Unspecified,
                        );
                    if let Some(motion) = transform {
                        popup_elements.extend(
                            elements
                                .into_iter()
                                .map(|element| SceneElement::Thumbnail(motion.apply(element))),
                        );
                    } else {
                        popup_elements.extend(elements.into_iter().map(SceneElement::Client));
                    }
                }
                render_elements_from_surface_tree(renderer, root, origin, 1., 1., Kind::Unspecified)
            } else {
                window.render_elements(renderer, origin, 1.0.into(), 1.0)
            };
            if let Some(motion) = transform {
                scene.extend(
                    elements
                        .into_iter()
                        .map(|e| SceneElement::Thumbnail(motion.apply(e))),
                );
            } else if let Some(clip) = state.window_clip(window) {
                scene.extend(
                    elements
                        .into_iter()
                        .filter_map(|element| {
                            CropRenderElement::from_element(
                                element,
                                1.0,
                                Rectangle::new(clip.loc - viewport.loc, clip.size)
                                    .to_physical_precise_round(1.0),
                            )
                        })
                        .map(SceneElement::ClippedClient),
                );
            } else {
                scene.extend(elements.into_iter().map(SceneElement::Client));
            }
        }
        if shell_output {
            state.popup_overlay_active = !popup_elements.is_empty();
        }
        if !popup_elements.is_empty() {
            scene.splice(popup_index..popup_index, popup_elements);
        }
        layers.background(
            textures,
            renderer,
            &state.shell,
            size,
            shell_output,
            &mut scene,
        )?;
        let include_cursor = state.shell.screenshot.capture_cursor;
        let local_viewport = Rectangle::from_size(viewport.size);
        // Capture without the cursor may restore focus or close its overlay.
        // Resolve the on-screen cursor afterwards, as in the original path.
        if shell_output && !include_cursor {
            capture.render(renderer, state, local_viewport, &scene);
        }
        let cursor_count = prepend_cursor(
            cursors,
            loop_handle,
            renderer,
            state,
            viewport.loc,
            &mut scene,
        );
        if shell_output && include_cursor {
            capture.render(renderer, state, local_viewport, &scene);
        }
        if shell_output
            && let Ok(elements) =
                textures.screenshot_elements(renderer, &state.shell, (size.w, size.h).into())
        {
            // Front-to-back order: cursor, capture controls, desktop.
            // Add controls only after capture.render, so they never enter the recording.
            scene.splice(
                cursor_count..cursor_count,
                elements.map(|element| match element {
                    ScreenshotElement::Texture(texture) => SceneElement::Shell(texture),
                    ScreenshotElement::Solid(solid) => SceneElement::ScreenshotSolid(solid),
                }),
            );
        }
        // Apply the tint after capture so it is never baked into recordings.
        if state.night_strength > 0 {
            use smithay::backend::renderer::element::{Kind, solid::SolidColorRenderElement};
            let a = f32::from(state.night_strength) / 100.;
            night.update(viewport.size, [a, 0.55 * a, 0.08 * a, a]);
            scene.insert(
                cursor_count,
                SceneElement::ScreenshotSolid(SolidColorRenderElement::from_buffer(
                    night,
                    (0, 0),
                    1.,
                    1.,
                    Kind::Unspecified,
                )),
            );
        }
        Ok((scene, previewed, cursor_count))
    }
}

fn prepend_cursor(
    cursors: &Cursors,
    loop_handle: &LoopHandle<'static, Session>,
    renderer: &mut GlesRenderer,
    state: &mut Session,
    origin: Point<i32, Logical>,
    scene: &mut Vec<SceneElement>,
) -> usize {
    let (count, delay) = cursors.frame(renderer, state, origin).prepend(scene);
    if !state.cursor_timer
        && let Some(delay) = delay
    {
        state.cursor_timer = loop_handle
            .insert_source(
                Timer::from_duration(Duration::from_millis(delay)),
                |_, _, state| {
                    tracing::debug!(target: "uwu_redraw", reason = "cursor_timer", "Redraw event");
                    state.cursor_timer = false;
                    state.invalidate_cursor();
                    TimeoutAction::Drop
                },
            )
            .is_ok();
    }
    count
}

pub(super) fn send_frames(
    state: &Session,
    output: &smithay::output::Output,
    render_states: &smithay::backend::renderer::element::RenderElementStates,
    previewed: Vec<u64>,
) {
    if state.lock.locked() {
        return;
    }
    use smithay::{backend::renderer::element::Id, desktop::utils::send_frames_surface_tree};
    let frame_time = state.started.elapsed();
    if let smithay::input::pointer::CursorImageStatus::Surface(surface) = &state.cursor_image {
        send_frames_surface_tree(surface, output, frame_time, Some(Duration::ZERO), |_, _| {
            Some(output.clone())
        });
    }
    if let Some((surface, _)) = state.client_drag_icon() {
        send_frames_surface_tree(surface, output, frame_time, Some(Duration::ZERO), |_, _| {
            Some(output.clone())
        });
    }
    let shot = &state.shell.screenshot;
    let captured_window = (state.video_capture.is_some()
        && shot.requested
        && !shot.stop
        && shot.source == crate::shell::screenshot::Source::Window)
        .then_some(shot.window.as_ref())
        .flatten();
    for window in state
        .space
        .elements()
        .chain(previewed.into_iter().filter_map(|id| state.dock_window(id)))
    {
        // A root may have no buffer of its own while a child or
        // popup is visible. Decide visibility for the whole window.
        // Thumbnail render elements retain their surface IDs.
        // A presented root is sufficient. Walk the tree only for a
        // hidden/bufferless root with potentially visible children.
        let mut visible = captured_window == Some(window)
            || window.wl_surface().is_some_and(|root| {
                render_states.element_was_presented(Id::from_wayland_resource(root.as_ref()))
            });
        if !visible {
            window.with_surfaces(|surface, _| {
                visible = visible
                    || render_states.element_was_presented(Id::from_wayland_resource(surface));
            });
        }
        if !visible {
            // Retain pending callbacks until the window becomes
            // visible again. Mapping, moving, exposing a preview
            // and capture already request a redraw.
            continue;
        }
        window.send_frame(output, frame_time, Some(Duration::ZERO), |_, _| {
            Some(output.clone())
        });
    }
}

type SceneLayers = (Vec<SceneElement>, Vec<u64>, usize);
