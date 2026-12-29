use std::{error::Error, path::PathBuf, sync::Arc};

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            Bind, ExportMem, Offscreen,
            damage::OutputDamageTracker,
            element::{
                AsRenderElements,
                utils::{CropRenderElement, Relocate, RelocateRenderElement, RescaleRenderElement},
            },
            gles::{GlesRenderbuffer, GlesRenderer},
        },
    },
    reexports::calloop::{
        EventLoop, Interest, Mode, PostAction, channel,
        generic::Generic,
        timer::{TimeoutAction, Timer},
    },
    utils::{Buffer, Logical, Rectangle, Size, Transform},
};

use super::scene::SceneElement;
use crate::{shell::screenshot::Source, wayland::Session};

enum Update {
    Png(u64, std::io::Result<(PathBuf, Vec<u8>)>),
    VideoStarted,
    Video(std::io::Result<PathBuf>),
    Error(&'static str, String),
}

const FRAME_INTERVAL: std::time::Duration = std::time::Duration::from_nanos(1_000_000_000 / 30);

pub fn attach(
    event_loop: &EventLoop<'static, Session>,
    socket: &std::path::Path,
) -> std::io::Result<Capture> {
    let launcher = uwu_screenshot::launcher::Listener::bind(socket)?;
    let handle = event_loop.handle();
    handle
        .insert_source(
            Generic::new(launcher.socket.try_clone()?, Interest::READ, Mode::Level),
            move |_, _, state| {
                let mut message = [0; 8];
                let mut open = false;
                while let Ok(count) = launcher.socket.recv(&mut message) {
                    open |= &message[..count] == b"open";
                }
                if open {
                    state.open_screenshot();
                }
                Ok(PostAction::Continue)
            },
        )
        .map_err(|error| error.error)?;
    let (sender, receiver) = channel::channel();
    let timers = handle.clone();
    let clipboard_updates = sender.clone();
    handle.insert_source(receiver, move |event, _, state| {
        let channel::Event::Msg(update) = event else { return };
        let notice = match update {
            Update::Png(generation, Ok((path, png))) => {
                let title = if !state.lock.locked() && state.screenshot_generation == generation {
                    let updates = clipboard_updates.clone();
                    state.copy_screenshot(png, move |error| {
                        let _ = updates.send(Update::Error("Не удалось передать PNG из буфера обмена", error.to_string()));
                    });
                    "Снимок сохранён и скопирован"
                } else {
                    "Снимок сохранён"
                };
                Some((title, None, Some(path)))
            }
            Update::VideoStarted => {
                let shot = &mut state.shell.screenshot;
                if shot.open && shot.requested && !shot.stop {
                    shot.start_recording();
                    state.restore_screenshot_focus();
                    if let Err(error) = timers.insert_source(Timer::immediate(), |deadline, _, state| {
                        if state.shell.screenshot.recording.is_some() && !state.shell.screenshot.stop {
                            state.invalidate_primary();
                            let now = std::time::Instant::now();
                            let next = deadline + FRAME_INTERVAL;
                            TimeoutAction::ToInstant(if next > now { next } else { now + FRAME_INTERVAL })
                        } else {
                            TimeoutAction::Drop
                        }
                    }) {
                        state.shell.screenshot.stop = true;
                        tracing::warn!(error = %error.error, "Не удалось запустить таймер записи");
                    }
                }
                None
            }
            Update::Video(Ok(path)) => {
                state.shell.screenshot.reset_capture();
                state.video_capture = None;
                Some(("Запись сохранена", None, Some(path)))
            }
            Update::Png(_, Err(error)) => Some(("Не удалось сохранить снимок", Some(error.to_string()), None)),
            Update::Video(Err(error)) => {
                state.video_capture = None;
                let shot = &mut state.shell.screenshot;
                shot.recording = None;
                shot.requested = false;
                shot.stop = false;
                if shot.open {
                    shot.message = Some("Не удалось записать видео".into());
                }
                Some(("Не удалось записать видео", Some(error.to_string()), None))
            }
            Update::Error(title, message) => Some((title, Some(message), None)),
        };
        if let Some((title, detail, path)) = notice {
            let detail = detail.unwrap_or_else(|| {
                path.as_ref().and_then(|path| path.file_name()).unwrap_or_default().to_string_lossy().into_owned()
            });
            if let Some(center) = &state.notifications {
                use crate::system::notifications::{Action, Kind, Request, Source};
                let kind = if path.is_some() { Kind::Success } else { Kind::Error };
                let actions = if path.is_some() {
                    vec![Action { key: "default".into(), label: "Открыть файл".into() },
                         Action { key: "open".into(), label: "Открыть файл".into() },
                         Action { key: "folder".into(), label: "В папку".into() }]
                } else { Vec::new() };
                center.submit(Request { source: Source::Internal(path), app_name: "UwU Screenshot".into(),
                    app_icon: "org.uwuos.Screenshot".into(), media: Default::default(), summary: title.into(), body: detail,
                    kind, timeout: -1, actions, resident: false, dismissible: true });
            } else {
                tracing::warn!(%title, %detail, "Notification center unavailable");
            }
        }
        state.dirty = true;
    }).map_err(|error| error.error)?;
    Ok(Capture {
        updates: sender,
        readback: Readback::default(),
        last_frame: None,
    })
}

type Rect = Rectangle<i32, Logical>;

fn window_bounds(state: &Session) -> Option<Rect> {
    let window = state.shell.screenshot.window.as_ref()?;
    let loc = state.space.element_location(window)?;
    use smithay::utils::IsAlive;
    if !window.alive() {
        return None;
    }
    let bounds = Rect::new(loc, window.geometry().size);
    Some(
        state
            .x11_titlebar(window)
            .map_or(bounds, |bar| bounds.merge(bar)),
    )
}

fn bounds(state: &Session, screen: Rect) -> Option<Rect> {
    let shot = &state.shell.screenshot;
    match shot.source {
        Source::Region => shot.region.and_then(|rect| rect.intersection(screen)),
        Source::Screen => Some(screen),
        Source::Window => window_bounds(state),
    }
    .filter(|rect| !rect.is_empty())
}

#[derive(Default)]
struct Readback {
    target: Option<ReadbackTarget>,
}

struct ReadbackTarget {
    size: Size<i32, Buffer>,
    buffer: GlesRenderbuffer,
    scene: OutputDamageTracker,
    render: OutputDamageTracker,
    pixels: Option<Arc<Vec<u8>>>,
}

impl Readback {
    fn frame(
        &mut self,
        renderer: &mut GlesRenderer,
        state: &Session,
        bounds: Rect,
        scene: &[SceneElement],
        fixed_size: Option<uwu_screenshot::video::Size>,
    ) -> Result<Arc<Vec<u8>>, Box<dyn Error>> {
        let size: Size<i32, Buffer> = fixed_size
            .map_or((bounds.size.w, bounds.size.h), |size| {
                (size.width, size.height)
            })
            .into();
        if self
            .target
            .as_ref()
            .is_none_or(|target| target.size != size)
        {
            // The winit target has a different origin. Here row zero is the first PNG row.
            self.target = Some(ReadbackTarget {
                size,
                buffer: renderer.create_buffer(Fourcc::Abgr8888, size)?,
                scene: OutputDamageTracker::new((size.w, size.h), 1., Transform::Normal),
                render: OutputDamageTracker::new((size.w, size.h), 1., Transform::Normal),
                pixels: None,
            });
        }
        let target = self.target.as_mut().unwrap();
        let window_scene;
        let window = state.shell.screenshot.source == Source::Window;
        let scene: Vec<&SceneElement> = if window {
            let window = state
                .shell
                .screenshot
                .window
                .as_ref()
                .ok_or("Окно закрыто")?;
            let origin = bounds.loc - window.geometry().loc;
            let elements = window
                .render_elements(renderer, origin.to_physical(1), 1.0.into(), 1.0)
                .into_iter()
                .map(SceneElement::Client)
                .collect::<Vec<_>>();
            window_scene = elements;
            let mut selected: Vec<&SceneElement> = Vec::new();
            if state.shell.screenshot.capture_cursor {
                selected.extend(scene.iter().filter(|element| {
                    smithay::backend::renderer::element::Element::kind(*element)
                        == smithay::backend::renderer::element::Kind::Cursor
                }));
            }
            selected.extend(window_scene.iter());
            selected
        } else {
            scene.iter().collect::<Vec<_>>()
        };
        let scale = (f64::from(size.w) / f64::from(bounds.size.w))
            .min(f64::from(size.h) / f64::from(bounds.size.h));
        let content_size = bounds.size.to_f64().to_physical(scale).to_i32_round();
        let inset = ((size.w - content_size.w) / 2, (size.h - content_size.h) / 2);
        let offset = (inset.0 - bounds.loc.x, inset.1 - bounds.loc.y);
        let content = Rectangle::new(inset.into(), content_size);
        let elements: Vec<_> = scene
            .iter()
            .filter_map(|element| {
                let element =
                    RescaleRenderElement::from_element(*element, bounds.loc.to_physical(1), scale);
                let element =
                    RelocateRenderElement::from_element(element, offset, Relocate::Relative);
                CropRenderElement::from_element(element, 1., content)
            })
            .collect();

        let changed = target.scene.damage_output(1, &elements)?.0.is_some();
        if !changed && let Some(pixels) = &target.pixels {
            return Ok(pixels.clone());
        }

        let mut framebuffer = renderer.bind(&mut target.buffer)?;
        // A persistent offscreen renderbuffer has age 1 after the first frame.
        // Unlike a swapchain, it is not replaced when a frame is presented.
        let age = usize::from(target.pixels.is_some());
        let alpha = if window && fixed_size.is_none() {
            0.
        } else {
            1.
        };
        let rendered = target.render.render_output(
            renderer,
            &mut framebuffer,
            age,
            &elements,
            [0., 0., 0., alpha],
        )?;
        if rendered.damage.is_none()
            && let Some(pixels) = &target.pixels
        {
            return Ok(pixels.clone());
        }
        // A single bounding box keeps readback to one GPU synchronization.
        // Only patch a complete frame after the encoder has released it.
        let previous = target.pixels.take().and_then(Arc::into_inner);
        let full = Rectangle::from_size(size);
        let region = rendered
            .damage
            .filter(|_| previous.is_some())
            .and_then(|rects| rects.iter().copied().reduce(|a, b| a.merge(b)))
            .map(|r| Rectangle::new((r.loc.x, r.loc.y).into(), (r.size.w, r.size.h).into()))
            .and_then(|r| full.intersection(r))
            .unwrap_or(full);
        let mapping = renderer.copy_framebuffer(&framebuffer, region, Fourcc::Abgr8888)?;
        let mapped = renderer.map_texture(&mapping)?;
        let mut pixels = previous.unwrap_or_default();
        if region == full {
            pixels.clear();
            pixels.extend_from_slice(mapped);
        } else {
            patch_rgba(&mut pixels, size.w, region, mapped);
        }
        let pixels = Arc::new(pixels);
        target.pixels = Some(pixels.clone());
        Ok(pixels)
    }

    fn release(&mut self) {
        self.target = None;
    }
}

pub struct Capture {
    updates: channel::Sender<Update>,
    readback: Readback,
    last_frame: Option<u128>,
}

impl Capture {
    pub fn reset_renderer(&mut self) {
        self.readback.release();
        self.last_frame = None;
    }

    pub fn render(
        &mut self,
        renderer: &mut GlesRenderer,
        state: &mut Session,
        viewport: Rect,
        scene: &[SceneElement],
    ) {
        if state.sleep.quiescing() || state.lock.locked() {
            self.readback.release();
            return;
        }
        // The worker can finish asynchronously (including encoder errors).
        // Release its GPU target and cached CPU frame even if the panel stays open.
        if state.video_capture.is_none() {
            self.readback.release();
        }
        if !state.shell.screenshot.open && state.video_capture.is_none() {
            return;
        }
        let window_outline = window_bounds(state);
        state.shell.screenshot.window_outline = window_outline;
        let capture_bounds = state
            .shell
            .screenshot
            .requested
            .then(|| bounds(state, viewport))
            .flatten();
        let shot = &mut state.shell.screenshot;
        if let Some(recording) = &mut state.video_capture {
            let Some(bounds) = capture_bounds.filter(|_| shot.open && !shot.stop) else {
                shot.stop = true;
                recording.stop();
                self.readback.release();
                return;
            };
            let Some(started) = shot.recording else {
                return;
            };
            let elapsed = started.elapsed();
            let slot = elapsed.as_nanos() / FRAME_INTERVAL.as_nanos();
            if !recording.has_capacity() || self.last_frame == Some(slot) {
                return;
            }
            self.last_frame = Some(slot);
            let size = recording.size;
            match self
                .readback
                .frame(renderer, state, bounds, scene, Some(size))
            {
                Ok(pixels) => state.video_capture.as_mut().unwrap().send(pixels, elapsed),
                Err(error) => {
                    self.readback.release();
                    state.shell.screenshot.stop = true;
                    state.dirty = true;
                    let _ = self
                        .updates
                        .send(Update::Error("Не удалось получить кадр", error.to_string()));
                }
            }
        } else if shot.open && shot.requested {
            if shot.video {
                self.begin_video(state, capture_bounds);
            } else {
                self.snapshot(renderer, state, scene, capture_bounds);
            }
        }
    }

    fn begin_video(&mut self, state: &mut Session, area: Option<Rect>) {
        let recorder = area
            .ok_or_else(|| std::io::Error::other("Источник захвата недоступен"))
            .and_then(|rect| {
                let size = uwu_screenshot::video::Size {
                    width: rect.size.w,
                    height: rect.size.h,
                };
                let ready = self.updates.clone();
                let finished = self.updates.clone();
                uwu_screenshot::video::Recording::start(
                    size,
                    uwu_screenshot::video::Audio {
                        microphone: state.shell.screenshot.microphone,
                        system: state.shell.screenshot.system_audio,
                    },
                    move || {
                        let _ = ready.send(Update::VideoStarted);
                    },
                    move |result| {
                        let _ = finished.send(Update::Video(result));
                    },
                )
            });
        self.last_frame = None;
        match recorder {
            Ok(recording) => {
                state.video_capture = Some(recording);
                state.shell.screenshot.message = Some("Запуск записи…".into());
            }
            Err(error) => {
                state.shell.screenshot.requested = false;
                let _ = self.updates.send(Update::Video(Err(error)));
            }
        }
    }

    fn snapshot(
        &mut self,
        renderer: &mut GlesRenderer,
        state: &mut Session,
        scene: &[SceneElement],
        area: Option<Rect>,
    ) {
        let transparent = state.shell.screenshot.source == Source::Window;
        let result = area
            .ok_or("Источник захвата недоступен".into())
            .and_then(|bounds| {
                self.readback
                    .frame(renderer, state, bounds, scene, None)
                    .map(|pixels| (bounds.size, pixels))
            });
        self.readback.release();
        state.restore_screenshot_focus();
        state.shell.screenshot.reset_capture();
        match result {
            Ok((size, mut pixels)) => {
                let updates = self.updates.clone();
                state.screenshot_generation = state.screenshot_generation.wrapping_add(1);
                let generation = state.screenshot_generation;
                gio::spawn_blocking(move || {
                    if transparent {
                        // GLES blends premultiplied colors, while PNG stores straight alpha.
                        for pixel in Arc::make_mut(&mut pixels).as_chunks_mut::<4>().0 {
                            let alpha = u32::from(pixel[3]);
                            if (1..255).contains(&alpha) {
                                for channel in &mut pixel[..3] {
                                    *channel = ((u32::from(*channel) * 255 + alpha / 2) / alpha)
                                        .min(255)
                                        as u8;
                                }
                            }
                        }
                    }
                    let png = uwu_screenshot::save_png(size.w as u32, size.h as u32, &pixels);
                    let _ = updates.send(Update::Png(generation, png));
                });
            }
            Err(error) => {
                let _ = self.updates.send(Update::Error(
                    "Не удалось сделать снимок",
                    error.to_string(),
                ));
            }
        }
    }
}

fn patch_rgba(pixels: &mut [u8], width: i32, region: Rectangle<i32, Buffer>, data: &[u8]) {
    let stride = width as usize * 4;
    let offset = region.loc.y as usize * stride + region.loc.x as usize * 4;
    for (row, src) in data.chunks_exact(region.size.w as usize * 4).enumerate() {
        let start = offset + row * stride;
        pixels[start..start + src.len()].copy_from_slice(src);
    }
}

#[test]
fn patch_preserves_pixels_outside_damage() {
    let mut pixels = [0; 48];
    let region = Rectangle::new((2, 1).into(), (2, 2).into());
    patch_rgba(
        &mut pixels,
        4,
        region,
        &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16],
    );
    assert_eq!(&pixels[24..32], &[1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(&pixels[40..], &[9, 10, 11, 12, 13, 14, 15, 16]);
    assert_eq!(pixels.iter().filter(|&&byte| byte == 0).count(), 32);
}
