use std::{
    cell::{Cell, RefCell},
    error::Error,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

use smithay::{
    backend::{
        SwapBuffersError,
        allocator::{
            Fourcc,
            gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
        },
        drm::{
            DrmDevice, DrmDeviceFd, DrmEvent, DrmEventMetadata, DrmEventTime, DrmNode, NodeType,
            compositor::{DrmCompositor, FrameFlags, PrimaryPlaneElement, RenderFrameError},
            exporter::gbm::GbmFramebufferExporter,
        },
        egl::{EGLContext, EGLDisplay},
        input::InputEvent,
        libinput::{LibinputInputBackend, LibinputSessionInterface},
        renderer::{
            ImportDma,
            damage::{Error as DamageError, OutputDamageTracker},
            element::{Id, RenderElement, RenderElementStates, utils::RescaleRenderElement},
            gles::{GlesError, GlesRenderer},
            sync::SyncPoint,
        },
        session::{Event as SeatEvent, Session as DeviceSession, libseat::LibSeatSession},
        udev::{UdevBackend, UdevEvent, primary_gpu},
    },
    desktop::utils::{OutputPresentationFeedback, surface_presentation_feedback_flags_from_states},
    output::{Mode, Output, OutputModeSource, PhysicalProperties, Scale},
    reexports::{
        calloop::{
            EventLoop, Interest, LoopHandle, Mode as PollMode, PostAction, RegistrationToken,
            channel,
            generic::Generic,
            timer::{TimeoutAction, Timer},
        },
        drm::control::{Device as _, Mode as DrmMode, ModeTypeFlags, connector, crtc},
        input::Libinput,
        wayland_protocols::wp::presentation_time::server::wp_presentation_feedback::Kind,
        wayland_server::backend::GlobalId,
    },
    utils::{Clock, DeviceFd, Monotonic, Time, Transform},
    wayland::{
        dmabuf::DmabufFeedbackBuilder,
        drm_syncobj::{DrmSyncobjState, supports_syncobj_eventfd},
        presentation::{PresentationState, Refresh},
    },
};

use super::{
    input::{Captures, input, vt_only},
    scene::{DesktopScene, Scene, SceneElement},
};
use crate::wayland::Session;
use uwu_session_lock::FrameTag;

type Compositor = DrmCompositor<
    GbmAllocator<DrmDeviceFd>,
    GbmFramebufferExporter<DrmDeviceFd>,
    SubmittedFrame,
    DrmDeviceFd,
>;

struct SubmittedFrame {
    feedback: OutputPresentationFeedback,
    states: RenderElementStates,
    previews: Vec<u64>,
    lock_tag: Option<FrameTag>,
}

// A rendered swapchain frame which cannot yet be submitted to KMS. The
// event source owns the exported fence fd; the head owns the frame feedback.
struct WaitingFrame {
    ready: Rc<Cell<bool>>,
    token: RegistrationToken,
    frame: SubmittedFrame,
}

// A no-damage frame has no page flip to pace the next client commit.
// Derive its pacing interval from the actual output mode, not a global FPS.
fn refresh_interval(millihz: i32) -> Duration {
    let millihz = if millihz > 0 { millihz as u64 } else { 60_000 };
    Duration::from_nanos(1_000_000_000_000u64.div_ceil(millihz))
}

// Seed the matching with valid existing assignments. Only augment an
// unmatched connector, so a hotplug does not churn working CRTCs unless needed.
fn assign_crtcs<T: Copy + Eq>(candidates: &[Vec<T>], existing: &[Option<T>]) -> Vec<Option<T>> {
    fn augment<T: Copy + Eq>(
        index: usize,
        candidates: &[Vec<T>],
        assigned: &mut [Option<T>],
        visited: &mut Vec<T>,
    ) -> bool {
        // A free CRTC is preferable to moving an already working display.
        if let Some(&free) = candidates[index].iter().find(|candidate| {
            !visited.contains(candidate) && !assigned.contains(&Some(**candidate))
        }) {
            assigned[index] = Some(free);
            return true;
        }
        for &candidate in &candidates[index] {
            if visited.contains(&candidate) {
                continue;
            }
            visited.push(candidate);
            let owner = assigned.iter().position(|value| *value == Some(candidate));
            if owner.is_none_or(|owner| augment(owner, candidates, assigned, visited)) {
                assigned[index] = Some(candidate);
                return true;
            }
        }
        false
    }
    let mut assigned = vec![None; candidates.len()];
    for (index, current) in existing.iter().copied().enumerate().take(candidates.len()) {
        if let Some(current) = current
            && candidates[index].contains(&current)
            && !assigned.contains(&Some(current))
        {
            assigned[index] = Some(current);
        }
    }
    for index in 0..candidates.len() {
        if assigned[index].is_none() {
            augment(index, candidates, &mut assigned, &mut Vec::new());
        }
    }
    assigned
}

/// Count connected connectors without opening every graphics device. Unknown
/// sysfs status is deliberately not treated as a fatal probe failure.
fn connected_displays(path: &std::path::Path, sysfs: &std::path::Path) -> usize {
    let Some(card) = path.file_name().and_then(|name| name.to_str()) else {
        return 0;
    };
    let prefix = format!("{card}-");
    let Ok(entries) = std::fs::read_dir(sysfs) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(&prefix))
                && std::fs::read_to_string(entry.path().join("status"))
                    .is_ok_and(|status| status.trim() == "connected")
        })
        .count()
}

fn gpu_priority(connected: usize, primary: bool) -> (std::cmp::Reverse<usize>, bool) {
    (std::cmp::Reverse(connected), !primary)
}

// A missed flip or a never-signaled fence must not leave the output busy forever.
const FRAME_WATCHDOG: Duration = Duration::from_secs(2);

struct DisplayOutput {
    // IDs identify output lifetimes, not recycled CRTC or connector handles.
    lock_id: u64,
    presented_lock: Option<FrameTag>,
    connector: connector::Handle,
    output: Output,
    global: GlobalId,
    compositor: Compositor,
    modes: Vec<DrmMode>,
    preferred: DrmMode,
    metrics: Option<OutputDamageTracker>,
    pending: bool,
    busy_since: Option<Instant>,
    waiting: Option<WaitingFrame>,
    dirty: bool,
    scene_dirty: bool,
    desktop_scene: Option<DesktopScene>,
    next_empty_frame_at: Option<Instant>,
    pacing_timer: Option<(RegistrationToken, Rc<Cell<bool>>)>,
}

impl DisplayOutput {
    fn invalidate_scene(&mut self) {
        self.desktop_scene = None;
        self.dirty = true;
        self.scene_dirty = true;
    }

    fn cancel_pacing(&mut self, handle: &LoopHandle<'static, Session>) {
        self.next_empty_frame_at = None;
        if let Some((token, fired)) = self.pacing_timer.take()
            && !fired.get()
        {
            handle.remove(token);
        }
    }

    fn pacing_pending(&self) -> bool {
        self.pacing_timer
            .as_ref()
            .is_some_and(|(_, fired)| !fired.get())
    }

    fn defer_until_refresh(&mut self, handle: &LoopHandle<'static, Session>) -> bool {
        let Some(deadline) = self.next_empty_frame_at else {
            return false;
        };
        if Instant::now() >= deadline {
            self.cancel_pacing(handle);
            return false;
        }
        if self.pacing_pending() {
            return true;
        }
        let fired = Rc::new(Cell::new(false));
        let signal = fired.clone();
        match handle.insert_source(Timer::from_deadline(deadline), move |_, _, state| {
            signal.set(true);
            if let Some(request) = &state.request_redraw {
                request(false, &[], &[]);
            }
            TimeoutAction::Drop
        }) {
            Ok(token) => {
                self.pacing_timer = Some((token, fired));
                true
            }
            Err(error) => {
                tracing::warn!(error = %error.error, "Unable to schedule empty-frame pacing");
                self.cancel_pacing(handle);
                false
            }
        }
    }

    fn busy(&self) -> bool {
        self.pending || self.waiting.is_some()
    }

    fn cancel_wait(&mut self, handle: &LoopHandle<'static, Session>) {
        if let Some(waiting) = self.waiting.take() {
            if !self.pending {
                self.busy_since = None;
            }
            if !waiting.ready.get() {
                handle.remove(waiting.token);
            }
            // Dropping the feedback discards a frame that was never presented.
        }
    }

    fn queue(&mut self, frame: SubmittedFrame) -> Result<(), SwapBuffersError> {
        self.compositor
            .queue_frame(frame)
            .map_err(SwapBuffersError::from)?;
        self.pending = true;
        self.busy_since = Some(Instant::now());
        Ok(())
    }

    fn submit_ready(&mut self) -> Result<(), SwapBuffersError> {
        if self
            .waiting
            .as_ref()
            .is_some_and(|waiting| waiting.ready.get())
        {
            let waiting = self.waiting.take().expect("ready fence");
            self.queue(waiting.frame)?;
        }
        Ok(())
    }

    fn submit(
        &mut self,
        frame: SubmittedFrame,
        sync: Option<SyncPoint>,
        handle: &LoopHandle<'static, Session>,
    ) -> Result<(), Box<dyn Error>> {
        if let Some(sync) = sync.filter(|sync| !sync.is_reached()) {
            if let Some(fd) = sync.export() {
                let ready = Rc::new(Cell::new(false));
                let signaled = ready.clone();
                match handle.insert_source(
                    Generic::new(fd, Interest::READ, PollMode::Level),
                    move |_, _, state| {
                        signaled.set(true);
                        // Wake the renderer without marking any output dirty:
                        // this is a completion of an existing prepared frame.
                        if let Some(request) = &state.request_redraw {
                            request(false, &[], &[]);
                        }
                        Ok(PostAction::Remove)
                    },
                ) {
                    Ok(token) => {
                        self.waiting = Some(WaitingFrame {
                            ready,
                            token,
                            frame,
                        });
                        self.busy_since = Some(Instant::now());
                        return Ok(());
                    }
                    Err(error) => {
                        tracing::warn!(error = %error.error, "Unable to register GPU fence; using asynchronous polling")
                    }
                }
            }
            // Drivers without native fence export still need correct ordering.
            // Check the fence only while a frame is in flight, never block input.
            let ready = Rc::new(Cell::new(false));
            let signaled = ready.clone();
            let token = handle
                .insert_source(
                    Timer::from_duration(Duration::from_millis(4)),
                    move |_, _, state| {
                        if sync.is_reached() {
                            signaled.set(true);
                            if let Some(request) = &state.request_redraw {
                                request(false, &[], &[]);
                            }
                            TimeoutAction::Drop
                        } else {
                            TimeoutAction::ToDuration(Duration::from_millis(4))
                        }
                    },
                )
                .map_err(|error| error.error)?;
            self.waiting = Some(WaitingFrame {
                ready,
                token,
                frame,
            });
            self.busy_since = Some(Instant::now());
            return Ok(());
        }
        self.queue(frame)?;
        Ok(())
    }
}

mod control;
pub(crate) use control::Control;
fn mode_info(mode: Mode) -> uwu_preferences::display::Mode {
    uwu_preferences::display::Mode {
        width: mode.size.w as u32,
        height: mode.size.h as u32,
        millihz: mode.refresh,
    }
}

struct Native {
    drm: DrmDevice,
    gbm: GbmDevice<DrmDeviceFd>,
    import_node: Option<DrmNode>,
    renderer: GlesRenderer,
    scene: Scene,
    scaled: Vec<RescaleRenderElement<SceneElement>>,
    outputs: Vec<DisplayOutput>,
    next_lock_output: u64,
    connected_count: usize,
    captures: Captures,
    configure_outputs: bool,
    rescan_pending: bool,
    retry_at: Option<Instant>,
    retry_timer: Option<(RegistrationToken, Rc<Cell<bool>>)>,
    retries: u32,
    seat_active: bool,
    activation_pending: bool,
    input_suspended: bool,
    libinput: Libinput,
    sleep_quiesced: bool,
    resume_epoch: u64,
    recover_context: bool,
    watchdog: Option<(RegistrationToken, Rc<Cell<bool>>)>,
    handle: LoopHandle<'static, Session>,
}

impl Native {
    fn scan(&mut self, state: &mut Session) -> Result<(), Box<dyn Error>> {
        let resources = self.drm.resource_handles()?;
        let mut connected = Vec::new();
        let mut connected_count = 0;
        for &handle in resources.connectors() {
            let info = self.drm.get_connector(handle, true)?;
            if info.state() == connector::State::Connected {
                connected_count += 1;
                if !info.modes().is_empty() {
                    connected.push(info);
                }
            }
        }
        // Existing connectors first, in their current display order, so the
        // main shell output remains stable across unrelated hotplug events.
        let previous: Vec<_> = self.outputs.iter().map(|head| head.connector).collect();
        connected.sort_by_key(|info| {
            previous
                .iter()
                .position(|id| *id == info.handle())
                .unwrap_or(usize::MAX)
        });
        let candidates: Vec<Vec<_>> = connected
            .iter()
            .map(|info| {
                let encoders: Vec<_> = info
                    .encoders()
                    .iter()
                    .filter_map(|&id| self.drm.get_encoder(id).ok())
                    .collect();
                resources
                    .crtcs()
                    .iter()
                    .copied()
                    .filter(|candidate| {
                        encoders.iter().any(|encoder| {
                            resources
                                .filter_crtcs(encoder.possible_crtcs())
                                .contains(candidate)
                        })
                    })
                    .collect()
            })
            .collect();
        let existing: Vec<_> = connected
            .iter()
            .map(|info| {
                self.outputs
                    .iter()
                    .find(|head| head.connector == info.handle())
                    .map(|head| head.compositor.crtc())
            })
            .collect();
        let assignment = assign_crtcs(&candidates, &existing);
        let plan: Vec<_> = connected.into_iter().zip(assignment).collect();

        // Release CRTCs which must be reassigned before creating new surfaces.
        // Keep wl_output identity for a connected display that merely changes CRTC.
        let handle = &self.handle;
        let mut detached = Vec::new();
        self.outputs.retain_mut(|head| {
            let chosen = plan
                .iter()
                .find(|(info, _)| info.handle() == head.connector);
            let keep = chosen.is_some_and(|(_, crtc)| *crtc == Some(head.compositor.crtc()));
            if !keep {
                head.cancel_wait(handle);
                head.cancel_pacing(handle);
                if chosen.is_some_and(|(_, crtc)| crtc.is_some()) {
                    detached.push((head.connector, head.output.clone(), head.global.clone()));
                } else {
                    remove_output(handle, state, &head.output, head.global.clone());
                }
            }
            keep
        });
        // Refresh EDID on unchanged heads as well.
        for head in &mut self.outputs {
            if let Some((info, _)) = plan
                .iter()
                .find(|(info, _)| info.handle() == head.connector)
                && head.modes.as_slice() != info.modes()
            {
                head.modes = info.modes().to_vec();
                head.preferred = info
                    .modes()
                    .iter()
                    .copied()
                    .find(|mode| mode.mode_type().contains(ModeTypeFlags::PREFERRED))
                    .unwrap_or(info.modes()[0]);
                head.output.set_preferred(Mode::from(head.preferred));
                for &mode in info.modes() {
                    head.output.add_mode(Mode::from(mode));
                }
                head.invalidate_scene();
            }
        }
        let order: Vec<_> = plan.iter().map(|(info, _)| info.handle()).collect();
        for (info, crtc) in plan {
            if self
                .outputs
                .iter()
                .any(|head| head.connector == info.handle())
            {
                continue;
            }
            let Some(crtc) = crtc else {
                tracing::warn!(connector = ?info.handle(), "No available CRTC for connector");
                continue;
            };
            let preferred = info
                .modes()
                .iter()
                .copied()
                .find(|mode| mode.mode_type().contains(ModeTypeFlags::PREFERRED))
                .unwrap_or(info.modes()[0]);
            let (width, height) = info.size().unwrap_or_default();
            let retained = detached.iter().position(|(id, _, _)| *id == info.handle());
            let output = retained
                .map(|index| detached[index].1.clone())
                .unwrap_or_else(|| {
                    Output::new(
                        format!("{}-{}", info.interface().as_str(), info.interface_id()),
                        PhysicalProperties {
                            size: (width as i32, height as i32).into(),
                            subpixel: info.subpixel().into(),
                            make: "DRM".into(),
                            model: info.interface().as_str().into(),
                        },
                    )
                });
            output.set_preferred(Mode::from(preferred));
            for &mode in info.modes() {
                output.add_mode(Mode::from(mode));
            }
            output.change_current_state(Some(preferred.into()), None, None, None);
            let surface = match self.drm.create_surface(crtc, preferred, &[info.handle()]) {
                Ok(surface) => surface,
                Err(error) => {
                    tracing::warn!(%error, connector = ?info.handle(), "Unable to create DRM output");
                    continue;
                }
            };
            let compositor = match DrmCompositor::new(
                &output,
                surface,
                None,
                GbmAllocator::new(
                    self.gbm.clone(),
                    GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT,
                ),
                GbmFramebufferExporter::new(self.gbm.clone(), self.import_node),
                [Fourcc::Xrgb8888, Fourcc::Argb8888],
                self.renderer
                    .egl_context()
                    .dmabuf_render_formats()
                    .iter()
                    .copied(),
                self.drm.cursor_size(),
                Some(self.gbm.clone()),
            ) {
                Ok(compositor) => compositor,
                Err(error) => {
                    tracing::warn!(%error, connector = ?info.handle(), "Unable to initialize DRM output compositor");
                    continue;
                }
            };
            let global = retained
                .map(|index| detached.swap_remove(index).2)
                .unwrap_or_else(|| output.create_global::<Session>(&state.display));
            self.next_lock_output = self
                .next_lock_output
                .checked_add(1)
                .expect("lock output identity exhausted");
            self.outputs.push(DisplayOutput {
                lock_id: self.next_lock_output,
                presented_lock: None,
                modes: info.modes().to_vec(),
                preferred,
                metrics: None,
                connector: info.handle(),
                output,
                global,
                compositor,
                pending: false,
                busy_since: None,
                waiting: None,
                dirty: true,
                scene_dirty: true,
                desktop_scene: None,
                next_empty_frame_at: None,
                pacing_timer: None,
            });
        }
        for (_, output, global) in detached {
            remove_output(handle, state, &output, global);
        }
        self.outputs.sort_by_key(|head| {
            order
                .iter()
                .position(|id| *id == head.connector)
                .unwrap_or(usize::MAX)
        });
        self.connected_count = connected_count;
        self.configure_outputs = true;
        self.place_outputs(state);
        // A connected display with a valid CRTC is not the same as a
        // headless machine. A transient modeset/GBM failure at login must
        // not leave us permanently without an output or input routing.
        self.rescan_pending = self.outputs.is_empty() && !order.is_empty();
        self.sync_lock_outputs(state);
        if self.rescan_pending {
            return Err("Connected DRM displays could not be initialized".into());
        }
        Ok(())
    }

    // A connected but uninitialized display (or pending topology probe)
    // is an unacknowledgeable output, never a reason to report protection.
    // Identity zero is reserved for that barrier; real outputs start at 1.
    fn sync_lock_outputs(&mut self, state: &mut Session) {
        if !state.lock.locked() {
            return;
        }
        if !state.lock.protected() {
            self.captures.clear_pointer();
            self.captures.clear_layout_chord();
            self.scene.release_capture();
        }
        if !state.lock.isolated() {
            state.isolate_lock_clients();
        }
        let incomplete = self.rescan_pending || self.connected_count != self.outputs.len();
        if state.lock.set_outputs(
            self.outputs
                .iter()
                .map(|head| head.lock_id)
                .chain(incomplete.then_some(0)),
        ) {
            for head in &mut self.outputs {
                head.invalidate_scene();
            }
        }
        for head in &mut self.outputs {
            let tag = state.lock.frame_tag(head.lock_id);
            if head
                .waiting
                .as_ref()
                .is_some_and(|waiting| waiting.frame.lock_tag != tag)
            {
                head.cancel_wait(&self.handle);
                head.invalidate_scene();
            }
            if head.presented_lock != tag {
                head.cancel_pacing(&self.handle);
                head.invalidate_scene();
            }
        }
    }

    fn invalidate_lock(&mut self, state: &mut Session) {
        if state.lock.locked() {
            state.lock.invalidate_presentations();
            self.sync_lock_outputs(state);
        }
    }

    fn configure(&mut self, state: &mut Session) -> Result<(), Box<dyn Error>> {
        self.invalidate_lock(state);
        self.configure_outputs = false;
        let preferences = match uwu_preferences::Preferences::load() {
            Ok(preferences) => preferences,
            Err(error) => {
                tracing::warn!(%error, "Unable to load native output settings");
                return Ok(());
            }
        };
        use uwu_preferences::Rotation;
        for head in &mut self.outputs {
            let name = head.output.name();
            let mut config = preferences.outputs.get(&name).copied().unwrap_or_default();
            if let Some(control) = &state.outputs_control {
                control.preview(&name, &mut config);
            }
            let selected = uwu_preferences::display::select(
                head.modes.iter().map(|m| mode_info(Mode::from(*m))),
                config,
            );
            let mode = selected
                .and_then(|choice| {
                    head.modes
                        .iter()
                        .copied()
                        .find(|m| mode_info(Mode::from(*m)) == choice)
                })
                .unwrap_or(head.preferred);
            let transform = match config.rotation {
                Rotation::Normal => Transform::Normal,
                Rotation::Left => Transform::_90,
                Rotation::Inverted => Transform::_180,
                Rotation::Right => Transform::_270,
            };
            let scale = f64::from(config.scale_percent.unwrap_or(100).clamp(50, 400)) / 100.;
            if head.compositor.pending_mode() != mode
                && let Err(error) = head.compositor.use_mode(mode)
            {
                tracing::warn!(%error, output = head.output.name(), "Display mode rejected; preserving current configuration");
                continue;
            }
            head.output.change_current_state(
                Some(mode.into()),
                Some(transform),
                Some(Scale::Fractional(scale)),
                None,
            );
            let mode_source = OutputModeSource::Static {
                size: Mode::from(mode).size,
                scale: 1.0.into(),
                transform,
            };
            if tracing::enabled!(tracing::Level::DEBUG)
                && head
                    .metrics
                    .as_ref()
                    .is_none_or(|tracker| tracker.mode() != &mode_source)
            {
                head.metrics = Some(OutputDamageTracker::from_mode_source(mode_source.clone()));
            }
            head.compositor.set_output_mode_source(mode_source);
            head.cancel_pacing(&self.handle);
            head.invalidate_scene();
        }
        self.place_outputs(state);
        if let Some(control) = &state.outputs_control {
            control.publish(&self.outputs);
        }
        Ok(())
    }

    fn place_outputs(&self, state: &mut Session) {
        let mut x = 0;
        for head in &self.outputs {
            let mode = head.output.current_mode().expect("configured output");
            let location = (x, 0).into();
            head.output
                .change_current_state(None, None, None, Some(location));
            state.space.map_output(&head.output, location);
            x += state
                .space
                .output_geometry(&head.output)
                .map_or(mode.size.w, |rect| rect.size.w);
        }
        if let Some(head) = self.outputs.first() {
            let size = state
                .space
                .output_geometry(&head.output)
                .expect("mapped output")
                .size;
            let (top, bottom) = self.scene.textures.panel.layout.reserved_bounds(size);
            state.update_work_area(size, top, bottom);
        } else {
            state.update_work_area((0, 0).into(), 0, 0);
        }
    }

    fn render(&mut self, state: &mut Session) -> Result<(), Box<dyn Error>> {
        if !self.drm.is_active() || self.retry_at.is_some_and(|at| Instant::now() < at) {
            return Ok(());
        }
        self.sync_lock_outputs(state);
        for head in &mut self.outputs {
            head.submit_ready()?;
        }
        self.configure_outputs |= std::mem::take(&mut state.resize_nested);
        if self.configure_outputs {
            if self.outputs.iter().any(DisplayOutput::busy) {
                return Ok(());
            }
            self.configure(state)?;
        }
        if state.refresh_output && self.outputs.iter().any(DisplayOutput::busy) {
            return Ok(());
        }
        if std::mem::take(&mut state.refresh_output) {
            self.invalidate_lock(state);
            for head in &mut self.outputs {
                head.compositor.reset_state()?;
                head.compositor.reset_buffers();
                head.cancel_pacing(&self.handle);
                head.invalidate_scene();
            }
        }
        if !self.outputs.iter().any(|head| head.dirty && !head.busy()) {
            return Ok(());
        }
        let mut refreshed = false;
        let locked = state.lock.locked();
        for (index, head) in self.outputs.iter_mut().enumerate() {
            if head.busy() || !head.dirty || head.defer_until_refresh(&self.handle) {
                continue;
            }
            let lock_tag = state.lock.frame_tag(head.lock_id);
            let needs_lock_flip = locked && lock_tag.is_some() && head.presented_lock != lock_tag;
            if needs_lock_flip {
                // Invalidate all old damage/buffer state before the first
                // frame of this lock presentation generation. Never claim
                // that an empty/no-damage frame was presented.
                head.compositor.reset_state()?;
                head.compositor.reset_buffers();
                head.desktop_scene = None;
            }
            let frame_start = Instant::now();
            let viewport = state
                .space
                .output_geometry(&head.output)
                .expect("mapped output");
            let scale = head.output.current_scale().fractional_scale();
            // A full scene invalidation always wins over a cursor update, even
            // when page-flip and input events arrive in the same dispatch batch.
            let cursor_only = !head.scene_dirty
                && Scene::can_prepare_cursor_only(state)
                && !state.dirty_outputs.contains(&head.output);
            let cacheable = cursor_only && scale == 1. && Scene::can_cache_desktop(state);
            let cache = head
                .desktop_scene
                .take()
                .filter(|cache| cacheable && cache.matches(viewport));
            let cached_desktop = cache.is_some();
            let (mut elements, previewed, cursor_count) = if let Some(cache) = cache {
                self.scene.cached_elements(&mut self.renderer, state, cache)
            } else {
                if !locked && !cursor_only && !refreshed {
                    state.space.refresh();
                    state.popups.cleanup();
                    refreshed = true;
                }
                self.scene.elements(
                    &mut self.renderer,
                    state,
                    viewport,
                    index == 0,
                    !cursor_only,
                )?
            };
            let rendered = if scale == 1. {
                render_frame(
                    &mut head.compositor,
                    &mut self.renderer,
                    &elements,
                    head.metrics.as_mut(),
                    locked,
                )
            } else {
                self.scaled.extend(elements.drain(..).map(|element| {
                    RescaleRenderElement::from_element(element, (0, 0).into(), scale)
                }));
                let rendered = render_frame(
                    &mut head.compositor,
                    &mut self.renderer,
                    &self.scaled,
                    head.metrics.as_mut(),
                    locked,
                );
                self.scaled.clear();
                rendered
            };
            head.desktop_scene = self.scene.remember_desktop(
                viewport,
                elements,
                cursor_count,
                rendered.is_ok()
                    && previewed.is_empty()
                    && scale == 1.
                    && Scene::can_cache_desktop(state),
            );
            let (empty, states, metrics, sync) = rendered?;
            let mut feedback = OutputPresentationFeedback::new(&head.output);
            for window in state
                .space
                .elements()
                .chain(previewed.iter().filter_map(|&id| state.dock_window(id)))
                .filter(|_| !locked)
            {
                window.take_presentation_feedback(
                    &mut feedback,
                    |surface, _| {
                        states
                            .element_was_presented(Id::from_wayland_resource(surface))
                            .then(|| head.output.clone())
                    },
                    |surface, _| surface_presentation_feedback_flags_from_states(surface, &states),
                );
            }
            if empty {
                // No KMS submission took place. Resolve feedback explicitly
                // instead of retaining requests for a page flip that never comes.
                feedback.discarded();
                if needs_lock_flip {
                    return Err(SwapBuffersError::TemporaryFailure(
                        "Lock frame did not produce a KMS submission".into(),
                    )
                    .into());
                }
                let rate = head.output.current_mode().map_or(0, |mode| mode.refresh);
                head.next_empty_frame_at = Some(Instant::now() + refresh_interval(rate));
                super::scene::send_frames(state, &head.output, &states, previewed);
                tracing::debug!(
                    output = head.output.name(),
                    cursor_only,
                    cached_desktop,
                    "No-damage DRM frame"
                );
            } else {
                head.submit(
                    SubmittedFrame {
                        feedback,
                        states,
                        previews: previewed,
                        lock_tag,
                    },
                    sync,
                    &self.handle,
                )?;
                if let Some((damaged_pixels, direct_scanout, cursor_plane)) = metrics {
                    tracing::debug!(
                        output = head.output.name(),
                        damaged_pixels,
                        direct_scanout,
                        cursor_plane,
                        frame_us = frame_start.elapsed().as_micros(),
                        waiting_for_fence = head.waiting.is_some(),
                        cursor_only,
                        cached_desktop,
                        "Queued DRM frame"
                    );
                }
            }
            head.dirty = false;
            head.scene_dirty = false;
        }
        Ok(())
    }

    fn cancel_retry(&mut self) {
        self.retry_at = None;
        if let Some((token, fired)) = self.retry_timer.take()
            && !fired.get()
        {
            self.handle.remove(token);
        }
    }

    fn quiesce_sleep(&mut self, state: &mut Session) {
        if !self.sleep_quiesced {
            self.sleep_quiesced = true;
            self.cancel_retry();
            self.cancel_watchdog();
            self.captures.clear_pointer();
            self.captures.clear_layout_chord();
            self.scene.release_capture();
            for head in &mut self.outputs {
                head.cancel_pacing(&self.handle);
                head.invalidate_scene();
            }
        }
        // A rendered but unsubmitted frame must not be queued after the
        // prepare signal. Wait for its fence while the delay budget permits.
        for head in &mut self.outputs {
            if !state.sleep.preparing()
                || !self.drm.is_active()
                || head
                    .waiting
                    .as_ref()
                    .is_some_and(|waiting| waiting.ready.get())
            {
                head.cancel_wait(&self.handle);
            }
        }
        state.sleep.backend_ready =
            !self.drm.is_active() || !self.outputs.iter().any(DisplayOutput::busy);
    }

    fn reset_after_resume(&mut self) -> Result<(), Box<dyn Error>> {
        self.cancel_watchdog();
        for head in &mut self.outputs {
            head.cancel_wait(&self.handle);
            head.cancel_pacing(&self.handle);
            head.pending = false;
            head.busy_since = None;
            head.invalidate_scene();
            head.compositor.reset_state()?;
            head.compositor.reset_buffers();
        }
        self.scene.release_capture();
        self.rescan_pending = true;
        Ok(())
    }

    fn cancel_watchdog(&mut self) {
        if let Some((token, fired)) = self.watchdog.take()
            && !fired.get()
        {
            self.handle.remove(token);
        }
    }

    fn arm_watchdog(&mut self) -> Result<(), Box<dyn Error>> {
        let Some(deadline) = self
            .outputs
            .iter()
            .filter_map(|head| head.busy_since)
            .map(|since| since + FRAME_WATCHDOG)
            .min()
        else {
            // No pending frames: cancel the timer instead of waking an idle session.
            self.cancel_watchdog();
            return Ok(());
        };
        if self
            .watchdog
            .as_ref()
            .is_some_and(|(_, fired)| !fired.get())
        {
            return Ok(());
        }
        self.watchdog = None;
        let fired = Rc::new(Cell::new(false));
        let signal = fired.clone();
        let token = self
            .handle
            .insert_source(Timer::from_deadline(deadline), move |_, _, state| {
                signal.set(true);
                if let Some(request) = &state.request_redraw {
                    request(false, &[], &[]);
                }
                TimeoutAction::Drop
            })
            .map_err(|error| error.error)?;
        self.watchdog = Some((token, fired));
        Ok(())
    }

    fn recover_stalled_frames(&mut self, state: &mut Session) -> Result<(), Box<dyn Error>> {
        let now = Instant::now();
        if self.outputs.iter().any(|head| {
            head.busy_since
                .is_some_and(|since| now.saturating_duration_since(since) >= FRAME_WATCHDOG)
        }) {
            self.invalidate_lock(state);
        }
        for head in &mut self.outputs {
            if head
                .busy_since
                .is_some_and(|since| now.saturating_duration_since(since) >= FRAME_WATCHDOG)
            {
                tracing::warn!(
                    output = head.output.name(),
                    "DRM frame completion timed out; resetting output"
                );
                head.cancel_wait(&self.handle);
                head.cancel_pacing(&self.handle);
                head.pending = false;
                head.busy_since = None;
                head.invalidate_scene();
                head.compositor.reset_state()?;
                head.compositor.reset_buffers();
            }
        }
        Ok(())
    }

    fn schedule_recovery(
        &mut self,
        error: Box<dyn Error>,
        context_error: bool,
    ) -> Result<(), Box<dyn Error>> {
        // Keep retrying explicitly recoverable errors, but do not spin a broken GPU.
        let delay = Duration::from_millis((50u64 << self.retries.min(7)).min(5000));
        self.retries = self.retries.saturating_add(1);
        self.cancel_retry();
        self.retry_at = Some(Instant::now() + delay);
        self.recover_context |= context_error;
        tracing::warn!(%error, attempt = self.retries, context_error, "Retrying DRM frame");
        for head in &mut self.outputs {
            if context_error {
                head.cancel_wait(&self.handle);
            }
            head.cancel_pacing(&self.handle);
            head.invalidate_scene();
            head.compositor.reset_buffer_ages();
        }
        let fired = Rc::new(Cell::new(false));
        let signal = fired.clone();
        let token = self
            .handle
            .insert_source(Timer::from_duration(delay), move |_, _, state| {
                signal.set(true);
                // Explicit completion wake works even if no output is currently dirty.
                if let Some(request) = &state.request_redraw {
                    request(false, &[], &[]);
                }
                TimeoutAction::Drop
            })
            .map_err(|error| error.error)?;
        self.retry_timer = Some((token, fired));
        Ok(())
    }

    fn redraw(&mut self, state: &mut Session) -> Result<(), Box<dyn Error>> {
        self.sync_lock_outputs(state);
        // Present opaque black secure frames during the sleep delay budget, then drain.
        if state.sleep.quiescing()
            && !(state.sleep.preparing()
                && state.lock.locked()
                && !state.lock.protected()
                && self.seat_active
                && !self.sleep_quiesced)
        {
            self.quiesce_sleep(state);
            return Ok(());
        }
        if !self.seat_active {
            return Ok(());
        }
        if self.retry_at.is_some_and(|at| Instant::now() < at) {
            return self.arm_watchdog();
        }
        // Input must not depend on successful GPU recovery: in particular
        // Ctrl+Alt+Fn must remain usable when the screen cannot be restored.
        let input_failed = if self.input_suspended {
            match self.libinput.resume() {
                Ok(()) => {
                    self.input_suspended = false;
                    tracing::info!("Seat input resumed");
                    false
                }
                Err(()) => true,
            }
        } else {
            false
        };
        // Seat activation and PrepareForSleep(false) are independent.
        if self.activation_pending
            || self.sleep_quiesced
            || self.resume_epoch != state.sleep.resume_epoch
        {
            self.invalidate_lock(state);
            let recovery = (|| -> Result<(), Box<dyn Error>> {
                if !self.drm.is_active() {
                    self.drm.activate(false)?;
                }
                self.reset_after_resume()?;
                Ok(())
            })();
            if let Err(error) = recovery {
                self.schedule_recovery(error, true)?;
                return Ok(());
            }
            self.activation_pending = false;
            self.sleep_quiesced = false;
            self.resume_epoch = state.sleep.resume_epoch;
            state.refresh_output = false;
            self.cancel_retry();
            self.retries = 0;
            tracing::info!("Seat graphics resumed");
        }
        if !self.drm.is_active() {
            return Ok(());
        }
        if let Err(error) = self.recover_stalled_frames(state) {
            self.schedule_recovery(error, true)?;
            return self.arm_watchdog();
        }
        if self.rescan_pending && !self.outputs.iter().any(DisplayOutput::busy) {
            if let Err(error) = self.scan(state) {
                self.schedule_recovery(error, false)?;
                return self.arm_watchdog();
            }
            state.dirty = true;
        }
        if self.recover_context {
            if self.outputs.iter().any(DisplayOutput::busy) {
                return self.arm_watchdog();
            }
            self.invalidate_lock(state);
            let recovery = (|| -> Result<(), Box<dyn Error>> {
                let display = self.renderer.egl_context().display();
                let context = EGLContext::new(display)?;
                let mut renderer = unsafe { GlesRenderer::new(context)? };
                self.scene.reset_renderer(&mut renderer, state)?;
                self.renderer = renderer;
                for head in &mut self.outputs {
                    head.compositor.reset_state()?;
                    head.compositor.reset_buffers();
                    head.cancel_pacing(&self.handle);
                    head.invalidate_scene();
                }
                Ok(())
            })();
            if let Err(error) = recovery {
                self.schedule_recovery(error, true)?;
                return self.arm_watchdog();
            }
            self.recover_context = false;
        }
        match self.render(state) {
            Ok(()) => {
                if input_failed {
                    // Render even if libinput failed, and retry input with
                    // bounded backoff instead of leaving a frozen cursor.
                    self.schedule_recovery("Unable to resume libinput".into(), false)?;
                } else {
                    self.cancel_retry();
                    self.retries = 0;
                }
            }
            Err(error) => {
                self.invalidate_lock(state);
                let swap_error = error.downcast_ref::<SwapBuffersError>();
                let context_error = matches!(swap_error, Some(SwapBuffersError::ContextLost(_)))
                    || matches!(
                        error.downcast_ref::<GlesError>(),
                        Some(GlesError::ContextActivationError(_))
                    );
                let temporary_error = matches!(
                    swap_error,
                    Some(SwapBuffersError::AlreadySwapped | SwapBuffersError::TemporaryFailure(_))
                );
                if !(context_error || temporary_error) {
                    return Err(error);
                }
                self.schedule_recovery(error, context_error)?;
            }
        }
        self.arm_watchdog()
    }

    fn finish(
        &mut self,
        crtc: crtc::Handle,
        metadata: Option<DrmEventMetadata>,
        state: &mut Session,
    ) -> Result<(), Box<dyn Error>> {
        if let Some(head) = self
            .outputs
            .iter_mut()
            .find(|head| head.compositor.crtc() == crtc)
            && head.pending
        {
            let submitted = match head.compositor.frame_submitted() {
                Ok(frame) => frame,
                Err(error) => {
                    head.pending = false;
                    head.busy_since = None;
                    head.invalidate_scene();
                    state.lock.invalidate_presentations();
                    if state.sleep.quiescing() {
                        self.recover_context = true;
                        self.quiesce_sleep(state);
                        return Ok(());
                    }
                    return self.schedule_recovery(error.into(), true);
                }
            };
            if let Some(mut frame) = submitted {
                if let Some(control) = &mut state.outputs_control
                    && control.awaiting()
                {
                    control.presented(
                        &head.output,
                        mode_info(Mode::from(head.compositor.current_mode())),
                    );
                }
                let (time, flags) = match metadata.map(|meta| meta.time) {
                    Some(DrmEventTime::Monotonic(timestamp)) if !timestamp.is_zero() => (
                        Time::<Monotonic>::from(timestamp),
                        Kind::Vsync | Kind::HwClock | Kind::HwCompletion,
                    ),
                    _ => (Clock::<Monotonic>::new().now(), Kind::Vsync),
                };
                let rate = head.output.current_mode().map_or(0, |mode| mode.refresh);
                let refresh = if rate > 0 {
                    Refresh::Fixed(Duration::from_nanos(1_000_000_000_000 / rate as u64))
                } else {
                    Refresh::Unknown
                };
                if self.seat_active && !self.rescan_pending && frame.lock_tag.is_none() {
                    crate::system::autostart::presented(state);
                }
                frame.feedback.presented(
                    time,
                    refresh,
                    metadata.map_or(0, |meta| u64::from(meta.sequence)),
                    flags,
                );
                // A successfully returned frame carries the exact generation
                // used when it was rendered, including across fence waits.
                if (!state.sleep.quiescing() || state.sleep.preparing())
                    && self.seat_active
                    && !self.rescan_pending
                    && let Some(tag) = frame.lock_tag
                    && state.lock.presented(tag)
                {
                    head.presented_lock = Some(tag);
                }
                if !state.sleep.quiescing() {
                    super::scene::send_frames(state, &head.output, &frame.states, frame.previews);
                }
            }
            head.pending = false;
            head.busy_since = None;
        }
        self.redraw(state)
    }
}

fn render_frame<E: RenderElement<GlesRenderer>>(
    compositor: &mut Compositor,
    renderer: &mut GlesRenderer,
    elements: &[E],
    metrics: Option<&mut OutputDamageTracker>,
    locked: bool,
) -> Result<FrameResult, Box<dyn Error>> {
    let frame = compositor
        .render_frame(
            renderer,
            elements,
            if locked {
                [0., 0., 0., 1.]
            } else {
                [0.2, 0.1, 0.14, 1.0]
            },
            if locked {
                FrameFlags::empty()
            } else {
                FrameFlags::DEFAULT
            },
        )
        .map_err(|error| -> Box<dyn Error> {
            match error {
                RenderFrameError::PrepareFrame(error) => Box::new(SwapBuffersError::from(error)),
                RenderFrameError::RenderFrame(DamageError::Rendering(error)) => {
                    Box::new(SwapBuffersError::from(error))
                }
                error => Box::new(error),
            }
        })?;
    let sync = if frame.needs_sync()
        && let PrimaryPlaneElement::Swapchain(element) = &frame.primary_element
    {
        Some(element.sync.clone())
    } else {
        None
    };
    let metrics = if let Some(tracker) = metrics {
        let (damage, _) = frame.damage_from_age(tracker, 1, [])?;
        let pixels = damage
            .into_iter()
            .flatten()
            .map(|rect| i64::from(rect.size.w) * i64::from(rect.size.h))
            .sum();
        Some((
            pixels,
            matches!(frame.primary_element, PrimaryPlaneElement::Element(_)),
            frame.cursor_element.is_some(),
        ))
    } else {
        None
    };
    Ok((frame.is_empty, frame.states, metrics, sync))
}

fn remove_output(
    handle: &LoopHandle<'static, Session>,
    state: &mut Session,
    output: &Output,
    global: GlobalId,
) {
    state.space.unmap_output(output);
    state.display.disable_global::<Session>(global.clone());
    if let Err(error) = handle.insert_source(Timer::from_duration(Duration::from_secs(5)), {
        let global = global.clone();
        move |_, _, state| {
            state.display.remove_global::<Session>(global.clone());
            TimeoutAction::Drop
        }
    }) {
        tracing::warn!(%error, "Unable to schedule removal of disabled output");
        state.display.remove_global::<Session>(global);
    }
}

fn report(result: Result<(), Box<dyn Error>>, state: &mut Session) {
    if let Err(error) = result {
        state.fatal_error = Some(error);
        state.stop.stop();
    }
}

pub fn attach(
    event_loop: &EventLoop<'static, Session>,
    state: &mut Session,
    design: Option<PathBuf>,
) -> Result<(), Box<dyn Error>> {
    Control::attach(event_loop, state)?;
    PresentationState::new::<Session>(&state.display, Clock::<Monotonic>::new().id() as u32);
    let (mut seat, seat_events) = LibSeatSession::new()?;
    let seat_name = seat.seat();
    let mut vt_session = seat.clone();
    state.switch_vt = Some(Box::new(move |vt| {
        if let Err(error) = vt_session.change_vt(vt) {
            tracing::warn!(%error, vt, "Unable to switch virtual terminal");
        }
    }));

    let udev = UdevBackend::new(&seat_name)?;
    let primary = match primary_gpu(&seat_name) {
        Ok(primary) => primary,
        Err(error) => {
            tracing::warn!(%error, "Unable to determine boot GPU");
            None
        }
    };
    let mut devices: Vec<_> = udev
        .device_list()
        .map(|(id, path)| (id, path.to_path_buf()))
        .collect();
    devices.sort_by_cached_key(|(_, path)| {
        (
            gpu_priority(
                connected_displays(path, std::path::Path::new("/sys/class/drm")),
                primary.as_deref() == Some(path.as_path()),
            ),
            path.clone(),
        )
    });
    let mut selected = None;
    for (device_id, path) in devices {
        let attempt = (|| -> Result<_, Box<dyn Error>> {
            let fd = seat.open(
                &path,
                rustix::fs::OFlags::RDWR
                    | rustix::fs::OFlags::CLOEXEC
                    | rustix::fs::OFlags::NONBLOCK,
            )?;
            let fd = DrmDeviceFd::new(DeviceFd::from(fd));
            let (drm, events) = DrmDevice::new(fd.clone(), false)?;
            let gbm = GbmDevice::new(fd.clone())?;
            let display = unsafe { EGLDisplay::new(gbm.clone())? };
            let context = EGLContext::new(&display)?;
            let renderer = unsafe { GlesRenderer::new(context)? };
            Ok((device_id, fd, drm, events, gbm, renderer))
        })();
        match attempt {
            Ok(device) => {
                tracing::info!(?path, "Selected DRM graphics device");
                selected = Some(device);
                break;
            }
            Err(error) => tracing::warn!(?path, %error, "DRM graphics device rejected"),
        }
    }
    let (device_id, fd, drm, drm_events, gbm, mut renderer) =
        selected.ok_or("No usable DRM/GBM/EGL device on the active seat")?;
    if supports_syncobj_eventfd(&fd) {
        state.syncobj = Some(DrmSyncobjState::new::<Session>(&state.display, fd));
    }
    let scene = Scene::new(event_loop, &mut renderer, state, design)?;
    let formats = renderer.dmabuf_formats();
    let render_node = DrmNode::from_dev_id(device_id).ok().map(|node| {
        node.node_with_type(NodeType::Render)
            .and_then(Result::ok)
            .unwrap_or(node)
    });
    let import_node =
        if std::env::var_os("UWU_DISABLE_DIRECT_SCANOUT").is_some_and(|value| value == "1") {
            None
        } else {
            render_node
        };
    tracing::info!(
        ?render_node,
        direct_scanout_enabled = import_node.is_some(),
        "DRM DMA-BUF import configuration"
    );
    let mut libinput =
        Libinput::new_with_udev::<LibinputSessionInterface<LibSeatSession>>(seat.clone().into());
    libinput
        .udev_assign_seat(&seat_name)
        .map_err(|()| "Unable to assign libinput seat")?;
    // At login the greeter may still own the seat. Assigning the seat can
    // succeed even if libinput could not open any devices. Suspend explicitly
    // so the first ActivateSession resumes monitoring and retries enumeration.
    if !seat.is_active() {
        libinput.suspend();
    }
    state.sleep.native_backend = true;
    state.native_seat_active = seat.is_active();
    let native = Native {
        drm,
        gbm,
        import_node,
        renderer,
        scene,
        scaled: Vec::new(),
        outputs: Vec::new(),
        next_lock_output: 0,
        connected_count: 0,
        captures: Captures::default(),
        configure_outputs: true,
        rescan_pending: true,
        retry_at: None,
        retry_timer: None,
        retries: 0,
        seat_active: seat.is_active(),
        activation_pending: !seat.is_active(),
        input_suspended: !seat.is_active(),
        libinput: libinput.clone(),
        sleep_quiesced: false,
        resume_epoch: state.sleep.resume_epoch,
        recover_context: false,
        watchdog: None,
        handle: event_loop.handle(),
    };
    // Initial scan is performed by redraw after seat activation. LightDM
    // may still be switching away from its greeter when this process starts.
    tracing::info!(active = native.seat_active, "Native seat initialized");
    let native = Rc::new(RefCell::new(native));

    if formats.iter().next().is_some() {
        let weak = Rc::downgrade(&native);
        state.dmabuf_import = Some(Box::new(move |buffer| {
            weak.upgrade().is_some_and(|native| {
                let mut native = native.borrow_mut();
                if native.renderer.import_dmabuf(buffer, None).is_err() {
                    return false;
                }
                // The node is a compatibility hint, not a claim about where
                // the client allocated the buffer. GBM/KMS still validates it.
                buffer.set_node(render_node);
                true
            })
        }));
        let feedback = DmabufFeedbackBuilder::new(
            render_node.map_or(device_id, |node| node.dev_id()),
            formats.iter().copied(),
        )
        .build()?;
        state
            .dmabuf_state
            .create_global_with_default_feedback::<Session>(&state.display, &feedback);
    }

    let handle = event_loop.handle();
    let runtime = native.clone();
    handle
        .insert_source(
            LibinputInputBackend::new(libinput.clone()),
            move |event, _, state| {
                let mut runtime = runtime.borrow_mut();
                if let InputEvent::DeviceRemoved { device } = &event {
                    state.pointers.remove(device);
                    return;
                }
                if let InputEvent::DeviceAdded { device } = event {
                    state.pointers.add(device);
                    return;
                }
                if state.sleep.quiescing() || !runtime.seat_active || runtime.input_suspended {
                    return;
                }
                if runtime.activation_pending
                    || runtime.sleep_quiesced
                    || runtime.outputs.is_empty()
                {
                    if state.lock.locked() {
                        tracing::dispatcher::with_default(&tracing::Dispatch::none(), || {
                            vt_only(state, event)
                        });
                    } else {
                        vt_only(state, event);
                    }
                    return;
                }
                let Native {
                    scene,
                    outputs,
                    captures,
                    ..
                } = &mut *runtime;
                if let Some(head) = outputs.first() {
                    input(
                        state,
                        &head.output,
                        &scene.textures.panel.layout,
                        event,
                        captures,
                    );
                }
            },
        )
        .map_err(|error| error.error)?;

    let runtime = native.clone();
    handle
        .insert_source(seat_events, move |event, _, state| {
            let mut runtime = runtime.borrow_mut();
            match event {
                SeatEvent::PauseSession => {
                    tracing::info!("Seat deactivated");
                    runtime.seat_active = false;
                    state.native_seat_active = false;
                    state.lock.set_seat_active(false);
                    runtime.activation_pending = true;
                    if !runtime.input_suspended {
                        runtime.libinput.suspend();
                        runtime.input_suspended = true;
                    }
                    runtime.captures.clear_pointer();
                    runtime.captures.clear_layout_chord();
                    let handle = runtime.handle.clone();
                    for head in &mut runtime.outputs {
                        head.cancel_wait(&handle);
                        head.cancel_pacing(&handle);
                        head.pending = false;
                        head.busy_since = None;
                    }
                    runtime.cancel_watchdog();
                    runtime.cancel_retry();
                    runtime.drm.pause();
                    runtime.retries = 0;
                    if state.sleep.quiescing() {
                        state.sleep.backend_ready = true;
                    }
                }
                SeatEvent::ActivateSession => {
                    tracing::info!("Seat activated");
                    runtime.seat_active = true;
                    state.native_seat_active = true;
                    state.refresh_power();
                    state.lock.set_seat_active(true);
                    runtime.activation_pending = true;
                    runtime.cancel_retry();
                    runtime.retries = 0;
                    report(runtime.redraw(state), state);
                }
            }
        })
        .map_err(|error| error.error)?;

    let runtime = native.clone();
    handle
        .insert_source(drm_events, move |event, metadata, state| match event {
            DrmEvent::VBlank(crtc) => {
                report(runtime.borrow_mut().finish(crtc, *metadata, state), state)
            }
            DrmEvent::Error(error) => {
                let mut runtime = runtime.borrow_mut();
                runtime.invalidate_lock(state);
                if state.sleep.quiescing() {
                    runtime.recover_context = true;
                    runtime.quiesce_sleep(state);
                } else if runtime.seat_active
                    && runtime.drm.is_active()
                    && runtime.retry_at.is_none_or(|at| Instant::now() >= at)
                {
                    let result = runtime
                        .schedule_recovery(error.into(), true)
                        .and_then(|()| runtime.arm_watchdog());
                    report(result, state);
                }
            }
        })
        .map_err(|error| error.error)?;

    let runtime = native.clone();
    handle
        .insert_source(udev, move |event, _, state| {
            let mut runtime = runtime.borrow_mut();
            match event {
                UdevEvent::Changed { device_id: changed } if changed == device_id => {
                    runtime.rescan_pending = true;
                    runtime.invalidate_lock(state);
                    // Reassign only after all in-flight flips/fences complete.
                    // redraw also handles the no-output case, unlike dirty routing.
                    report(runtime.redraw(state), state);
                }
                UdevEvent::Removed { device_id: removed } if removed == device_id => {
                    report(Err("Active DRM device was removed".into()), state);
                }
                _ => {}
            }
        })
        .map_err(|error| error.error)?;

    let (redraw, events) = channel::sync_channel(1);
    let runtime = native.clone();
    handle
        .insert_source(events, move |event, _, state| {
            if let channel::Event::Msg(()) = event {
                report(runtime.borrow_mut().redraw(state), state);
            }
        })
        .map_err(|error| error.error)?;
    let shutdown = Rc::downgrade(&native);
    state.shutdown_backend = Some(Box::new(move || {
        if let Some(native) = shutdown.upgrade() {
            let mut native = native.borrow_mut();
            if !native.input_suspended {
                native.libinput.suspend();
                native.input_suspended = true;
            }
            native.cancel_retry();
            native.cancel_watchdog();
            let handle = native.handle.clone();
            for head in &mut native.outputs {
                head.cancel_wait(&handle);
                head.cancel_pacing(&handle);
            }
            native.drm.pause();
            tracing::info!("Native seat released for session exit");
        }
    }));
    redraw.try_send(())?;
    state.request_redraw = Some(Box::new(move |all, outputs, cursors| {
        // Merge invalidations before notifying the one-slot event source, so a
        // full channel never drops an output's pending redraw.
        let mut native = native.borrow_mut();
        for head in &mut native.outputs {
            if all || outputs.contains(&head.output) {
                head.invalidate_scene();
            } else if cursors.contains(&head.output) {
                head.dirty = true;
            }
        }
        // Explicit completion notifications (GPU fence, pacing timer) must
        // always wake the backend. Ordinary requests can wait for an already
        // registered completion if every dirty output is busy or paced.
        let completion = !all && outputs.is_empty() && cursors.is_empty();
        if completion
            || (native.drm.is_active()
                && native
                    .outputs
                    .iter()
                    .any(|head| head.dirty && !head.busy() && !head.pacing_pending()))
        {
            let _ = redraw.try_send(());
        }
    }));
    Ok(())
}

type FrameResult = (
    bool,
    RenderElementStates,
    Option<(i64, bool, bool)>,
    Option<SyncPoint>,
);

#[cfg(test)]
mod pacing_tests {
    use super::{assign_crtcs, connected_displays, gpu_priority, refresh_interval};

    #[test]
    fn matching_does_not_starve_a_connector_with_one_choice() {
        assert_eq!(
            assign_crtcs(&[vec![1, 2], vec![1]], &[]),
            vec![Some(2), Some(1)]
        );
        assert_eq!(
            assign_crtcs(&[vec![1], vec![1]], &[])
                .iter()
                .flatten()
                .count(),
            1
        );
    }
    #[test]
    fn matching_preserves_existing_when_possible_and_reassigns_when_required() {
        assert_eq!(
            assign_crtcs(&[vec![1, 2], vec![2, 3]], &[Some(2), None]),
            vec![Some(2), Some(3)]
        );
        assert_eq!(
            assign_crtcs(&[vec![1, 2], vec![1]], &[Some(1), None]),
            vec![Some(2), Some(1)]
        );
        assert_eq!(
            assign_crtcs(&[vec![2], vec![1]], &[Some(1), None]),
            vec![Some(2), Some(1)]
        );
    }

    #[test]
    fn startup_gpu_selection_prefers_connected_displays() {
        let root = tempfile::tempdir().unwrap();
        for (name, status) in [
            ("card0-eDP-1", "disconnected"),
            ("card1-DP-1", "connected"),
            ("card1-HDMI-A-1", "connected"),
            ("card10-DP-1", "connected"),
        ] {
            let directory = root.path().join(name);
            std::fs::create_dir(&directory).unwrap();
            std::fs::write(directory.join("status"), status).unwrap();
        }
        assert_eq!(
            connected_displays(std::path::Path::new("/dev/dri/card0"), root.path()),
            0
        );
        assert_eq!(
            connected_displays(std::path::Path::new("/dev/dri/card1"), root.path()),
            2
        );
        assert!(gpu_priority(2, false) < gpu_priority(0, true));
        assert!(gpu_priority(2, true) < gpu_priority(2, false));
    }
    use std::time::Duration;

    #[test]
    fn mode_refresh_controls_pacing() {
        assert_eq!(refresh_interval(60_000), Duration::from_nanos(16_666_667));
        assert_eq!(refresh_interval(120_000), Duration::from_nanos(8_333_334));
        assert_eq!(refresh_interval(0), refresh_interval(60_000));
    }
}
