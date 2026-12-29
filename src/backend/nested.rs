use std::{
    cell::RefCell,
    error::Error,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

use smithay::{
    backend::{
        SwapBuffersError,
        egl::EGLDevice,
        renderer::{
            ImportDma,
            damage::{Error as DamageError, OutputDamageTracker},
            gles::GlesRenderer,
        },
        winit::{self, WinitEvent},
    },
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::calloop::{
        EventLoop,
        timer::{TimeoutAction, Timer},
    },
    utils::Transform,
    wayland::dmabuf::DmabufFeedbackBuilder,
};
use winit_crate::{
    dpi::PhysicalSize,
    window::{Fullscreen, Window},
};

use crate::wayland::Session;

use super::input::{Captures, input};

use super::scene::Scene;

fn nested_size(size: Option<uwu_preferences::NestedSize>) -> PhysicalSize<u32> {
    size.map_or_else(
        || PhysicalSize::new(1280, 720),
        |size| PhysicalSize::new(size.width, size.height),
    )
}

pub fn attach(
    event_loop: &EventLoop<'static, Session>,
    state: &mut Session,
    design: Option<PathBuf>,
    standalone: bool,
) -> Result<(), Box<dyn Error>> {
    let size = uwu_preferences::Preferences::load()
        .ok()
        .and_then(|preferences| preferences.nested_size);
    let mut attributes = Window::default_attributes()
        .with_title("UwU OS · PinkPie")
        .with_inner_size(nested_size(size));
    if standalone {
        attributes = attributes
            .with_fullscreen(Some(Fullscreen::Borderless(None)))
            .with_decorations(false);
    }
    let (mut backend, winit) = winit::init_from_attributes::<GlesRenderer>(attributes)?;
    backend.window().set_cursor_visible(false);
    let mut scene = Scene::new(event_loop, backend.renderer(), state, design)?;
    let output = Output::new(
        "UwU Nested".into(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "UwU OS".into(),
            model: "Nested".into(),
        },
    );
    let _global = output.create_global::<Session>(&state.display);
    let mode = Mode {
        size: backend.window_size(),
        refresh: 60_000,
    };
    output.change_current_state(
        Some(mode),
        Some(Transform::Flipped180),
        None,
        Some((0, 0).into()),
    );
    output.set_preferred(mode);
    state.space.map_output(&output, (0, 0));
    let size = (mode.size.w, mode.size.h).into();
    let (top, bottom) = scene.textures.panel.layout.reserved_bounds(size);
    state.update_work_area(size, top, bottom);

    let mut tracker = OutputDamageTracker::from_output(&output);
    let mut frames = 0_u64;
    let mut presented_size = None;
    let mut render_failures = 0u32;
    let mut retry_at: Option<Instant> = None;
    let formats = backend.renderer().dmabuf_formats();
    let feedback = if formats.iter().next().is_some() {
        // Use the DRM device selected by EGL, not an arbitrary /dev/dri node.
        EGLDevice::device_for_display(backend.renderer().egl_context().display())
            .and_then(|device| {
                device
                    .render_device_path()
                    .or_else(|_| device.drm_device_path())
            })
            .ok()
            .and_then(|path| std::fs::metadata(path).ok())
            .filter(|metadata| metadata.file_type().is_char_device())
            .and_then(|metadata| {
                DmabufFeedbackBuilder::new(metadata.rdev() as _, formats.iter().copied())
                    .build()
                    .inspect_err(|error| tracing::warn!(%error, "Unable to build DMA-BUF feedback"))
                    .ok()
            })
    } else {
        None
    };
    let backend = Rc::new(RefCell::new(backend));
    // Advertise only formats the active renderer can actually import. On a
    // software renderer without DMA-BUF support, wl_shm remains available.
    if formats.iter().next().is_some() {
        let import_backend = Rc::downgrade(&backend);
        state.dmabuf_import = Some(Box::new(move |buffer| {
            import_backend.upgrade().is_some_and(|backend| {
                backend
                    .try_borrow_mut()
                    .is_ok_and(|mut backend| backend.renderer().import_dmabuf(buffer, None).is_ok())
            })
        }));
        if let Some(feedback) = feedback {
            state
                .dmabuf_state
                .create_global_with_default_feedback::<Session>(&state.display, &feedback);
        } else {
            state
                .dmabuf_state
                .create_global::<Session>(&state.display, formats);
        }
    }
    let draw_backend = backend.clone();
    let mut captures = Captures::default();
    let retry_handle = event_loop.handle();

    event_loop
        .handle()
        .insert_source(winit, move |event, _, state| {
            let result = (|| -> Result<(), Box<dyn Error>> {
                match event {
                    WinitEvent::CloseRequested => state.stop.stop(),
                    WinitEvent::Focus(false) => {
                        state.cancel_indicator_request();
                        if state.shell.tray.open.is_some() {
                            state.close_tray();
                            state.focus(state.front_window());
                        }
                        state.cancel_window_interaction();
                        state.shell.dock.reset_pointer();
                        state.shell.dock.clear_desktop_selection();
                        captures.clear_pointer();
                        state.shell.screenshot.cancel_pointer();
                        captures.clear_layout_chord();
                        state.shell.menu.hovered = None;
                        state.shell.menu.pressed = None;
                        state.dirty = true;
                    }
                    WinitEvent::Resized { size, .. } => {
                        presented_size = None;
                        state.shell.screenshot.resized();
                        let mode = Mode {
                            size,
                            refresh: 60_000,
                        };
                        output.change_current_state(Some(mode), None, None, None);
                        output.set_preferred(mode);
                        let logical = (size.w, size.h).into();
                        let (top, bottom) = scene.textures.panel.layout.reserved_bounds(logical);
                        state.update_work_area(logical, top, bottom);
                        state.dirty = true;
                    }
                    WinitEvent::Input(event) => {
                        if !state.sleep.quiescing() {
                            input(state, &output, &scene.textures.panel.layout, event, &mut captures);
                        }
                    }
                    WinitEvent::Redraw => {
                        if state.sleep.quiescing() {
                            scene.release_capture();
                            captures.clear_pointer();
                            captures.clear_layout_chord();
                            return Ok(());
                        }
                        if retry_at.is_some_and(|deadline| Instant::now() < deadline) {
                            return Ok(());
                        }
                        retry_at = None;
                        if std::mem::take(&mut state.refresh_output) {
                            presented_size = None;
                            tracker = OutputDamageTracker::from_output(&output);
                        }
                        let mut backend = draw_backend.borrow_mut();
                        if std::mem::take(&mut state.resize_nested)
                            && !standalone
                            && let Ok(config) = uwu_preferences::Preferences::load()
                        {
                            let size = nested_size(config.nested_size);
                            if backend.window().inner_size() != size {
                                let _ = backend.window().request_inner_size(size);
                            }
                        }
                        let size = backend.window_size();
                        if size.w == 0 || size.h == 0 {
                            return Ok(());
                        }
                        state.dirty = false;

                        // Query the last bound surface only if it still has the same extent.
                        let age = if presented_size == Some(size) {
                            backend.buffer_age().unwrap_or(0)
                        } else {
                            0
                        };
                        let frame_start = std::time::Instant::now();
                        state.space.refresh();
                        state.popups.cleanup();
                        let (damage, render_states, previewed) = {
                            let (renderer, mut framebuffer) = backend.bind()?;
                            let (elements, previewed, _) = scene.elements(renderer, state, smithay::utils::Rectangle::from_size((size.w, size.h).into()), true, true)?;
                            let rendered = tracker.render_output(
                                renderer,
                                &mut framebuffer,
                                age,
                                &elements,
                                if state.lock.locked() { [0., 0., 0., 1.] } else { [0.2, 0.1, 0.14, 1.0] },
                            ).map_err(|error| -> Box<dyn Error> {
                                match error {
                                    DamageError::Rendering(error) => Box::new(SwapBuffersError::from(error)),
                                    other => Box::new(other),
                                }
                            });
                            scene.recycle_elements(elements);
                            let rendered = rendered?;
                            (rendered.damage.cloned(), rendered.states, previewed)
                        };
                        if let Some(damage) = damage {
                            backend.submit(Some(&damage))?;
                            if standalone { crate::system::autostart::presented(state); }
                            presented_size = Some(size);
                            frames += 1;
                            tracing::debug!(
                                frames,
                                age,
                                rectangles = damage.len(),
                                damaged_pixels = damage
                                    .iter()
                                    .map(|rect| i64::from(rect.size.w) * i64::from(rect.size.h))
                                    .sum::<i64>(),
                                frame_us = frame_start.elapsed().as_micros(),
                                "Presented frame"
                            );
                        }
                        super::scene::send_frames(state, &output, &render_states, previewed);
                        render_failures = 0;
                    }
                    _ => {}
                }
                Ok(())
            })();
            if let Err(error) = result {
                let recoverable = error.downcast_ref::<SwapBuffersError>().is_some_and(|error| {
                    matches!(error, SwapBuffersError::AlreadySwapped | SwapBuffersError::TemporaryFailure(_))
                });
                if recoverable && render_failures < 5 {
                    render_failures += 1;
                    let delay = Duration::from_millis(50u64 << (render_failures - 1));
                    // The previous buffer may have been partially rendered or not
                    // submitted. Reset damage tracking before attempting a new frame.
                    state.refresh_output = true;
                    retry_at = Some(Instant::now() + delay);
                    tracing::warn!(%error, attempt = render_failures, "Transient rendering failure; retrying");
                    if retry_handle.insert_source(
                        Timer::from_duration(delay),
                        |_, _, state| {
                            state.dirty = true;
                            TimeoutAction::Drop
                        },
                    ).is_ok() {
                        return;
                    }
                }
                state.fatal_error = Some(error);
                state.stop.stop();
            }
        })
        .map_err(|error| error.error)?;

    backend.borrow().window().request_redraw();
    state.request_redraw = Some(Box::new(move |_, _, _| {
        backend.borrow().window().request_redraw()
    }));
    Ok(())
}
