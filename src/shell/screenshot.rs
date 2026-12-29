use std::{error::Error, fmt::Write, sync::Arc, time::Instant};

use smithay::{
    backend::renderer::{
        element::{
            Kind,
            solid::{SolidColorBuffer, SolidColorRenderElement},
            texture::{TextureBuffer, TextureRenderElement},
        },
        gles::{GlesRenderer, GlesTexture},
    },
    desktop::Window,
    utils::{Logical, Point, Rectangle, Size},
};

use super::{Theme, svg::color, svg_texture};

type Rect = Rectangle<i32, Logical>;
type Position = Point<i32, Logical>;
type Extent = Size<i32, Logical>;

#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Screen,
    Window,
    #[default]
    Region,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Button {
    Source(Source),
    Cursor,
    Microphone,
    SystemAudio,
    Snapshot,
    Video,
    Capture,
    Close,
    Stop,
}

#[derive(Clone, Copy)]
enum Drag {
    Select(Position),
    Adjust {
        start: Position,
        original: Rect,
        edges: (i32, i32),
    },
}

#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct CaptureOptions {
    source: Source,
    video: bool,
    capture_cursor: bool,
    microphone: bool,
    system_audio: bool,
}

impl CaptureOptions {
    fn path() -> std::path::PathBuf {
        gio::glib::user_config_dir().join("uwu-os/screenshot.json")
    }

    fn load() -> Self {
        std::fs::read(Self::path())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn save(self) {
        use std::{
            io::Write,
            sync::{Mutex, OnceLock},
        };
        // Serialise saves without blocking the compositor on filesystem I/O.
        static PENDING: OnceLock<Mutex<Option<CaptureOptions>>> = OnceLock::new();
        static RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        use std::sync::atomic::Ordering;
        let pending = PENDING.get_or_init(|| Mutex::new(None));
        let Ok(mut guard) = pending.lock() else {
            return;
        };
        *guard = Some(self);
        if RUNNING.swap(true, Ordering::AcqRel) {
            return;
        }
        drop(guard);
        gio::spawn_blocking(move || {
            loop {
                let next = {
                    let Ok(mut guard) = pending.lock() else {
                        return;
                    };
                    match guard.take() {
                        Some(options) => options,
                        None => {
                            RUNNING.store(false, Ordering::Release);
                            return;
                        }
                    }
                };
                let result = (|| -> std::io::Result<()> {
                    let path = Self::path();
                    let parent = path.parent().expect("screenshot config directory");
                    std::fs::create_dir_all(parent)?;
                    let mut file = tempfile::NamedTempFile::new_in(parent)?;
                    serde_json::to_writer_pretty(&mut file, &next)?;
                    file.write_all(b"\n")?;
                    file.persist(&path).map_err(|error| error.error)?;
                    Ok(())
                })();
                if let Err(error) = result {
                    tracing::warn!(%error, "Cannot save screenshot options");
                }
            }
        });
    }
}

#[derive(Default)]
pub struct Screenshot {
    pub open: bool,
    pub source: Source,
    pub window: Option<Window>,
    pub window_outline: Option<Rect>,
    pub region: Option<Rect>,
    pub video: bool,
    pub capture_cursor: bool,
    pub microphone: bool,
    pub system_audio: bool,
    pub requested: bool,
    pub recording: Option<Instant>,
    pub stop: bool,
    pub message: Option<String>,
    focus: Option<Button>,
    cursor: Position,
    drag: Option<Drag>,
    keyboard_anchor: Option<Position>,
    hovered: Option<Button>,
    pressed: Option<Button>,
}

fn region(a: Position, b: Position) -> Option<Rect> {
    let rect = Rect::new(
        (a.x.min(b.x), a.y.min(b.y)).into(),
        ((b.x - a.x).abs(), (b.y - a.y).abs()).into(),
    );
    (!rect.is_empty()).then_some(rect)
}

fn clamp(point: Position, size: Extent) -> Position {
    (point.x.clamp(0, size.w), point.y.clamp(0, size.h)).into()
}

fn adjust(rect: Rect, delta: Position, edges: (i32, i32), size: Extent) -> Rect {
    let right = rect.loc.x + rect.size.w;
    let bottom = rect.loc.y + rect.size.h;
    let axis = |first: i32, last: i32, delta: i32, edge: i32, limit: i32| match edge {
        -1 => ((first + delta).clamp(0, last - 1), last),
        1 => (first, (last + delta).clamp(first + 1, limit)),
        _ if edges == (0, 0) => {
            let start = (first + delta).clamp(0, limit - (last - first));
            (start, start + last - first)
        }
        _ => (first, last),
    };
    let (x, right) = axis(rect.loc.x, right, delta.x, edges.0, size.w);
    let (y, bottom) = axis(rect.loc.y, bottom, delta.y, edges.1, size.h);
    Rect::new((x, y).into(), (right - x, bottom - y).into())
}

fn handles(rect: Rect) -> impl Iterator<Item = (Position, (i32, i32))> {
    [-1, 0, 1].into_iter().flat_map(move |x| {
        [-1, 0, 1].into_iter().filter_map(move |y| {
            (x != 0 || y != 0).then_some((
                (
                    rect.loc.x + (x + 1) * rect.size.w / 2,
                    rect.loc.y + (y + 1) * rect.size.h / 2,
                )
                    .into(),
                (x, y),
            ))
        })
    })
}

impl Screenshot {
    fn options(&self) -> CaptureOptions {
        CaptureOptions {
            source: self.source,
            video: self.video,
            capture_cursor: self.capture_cursor,
            microphone: self.microphone,
            system_audio: self.system_audio,
        }
    }

    pub fn reset_capture(&mut self) {
        let options = self.options();
        *self = Self::default();
        self.apply_options(options);
    }

    fn apply_options(&mut self, options: CaptureOptions) {
        self.source = options.source;
        self.video = options.video;
        self.capture_cursor = options.capture_cursor;
        self.microphone = options.microphone;
        self.system_audio = options.system_audio;
    }

    pub fn begin(&mut self, window: Option<Window>, position: Position) {
        if self.open {
            self.keyboard_anchor = None;
            self.focus = Some(if self.recording.is_some() {
                Button::Stop
            } else {
                Button::Source(self.source)
            });
        } else {
            self.reset_capture();
            self.open = true;
            self.window = window;
            self.cursor = position;
        }
    }

    pub fn restore_options(&mut self) {
        self.apply_options(CaptureOptions::load());
    }

    pub fn start_recording(&mut self) {
        self.recording = Some(Instant::now());
        self.focus = None;
        self.hovered = None;
        self.message = None;
    }

    pub fn resized(&mut self) {
        self.region = None;
        self.drag = None;
        self.keyboard_anchor = None;
        if self.recording.is_some() && self.source != Source::Window {
            self.stop = true;
        } else if self.open && self.source == Source::Region {
            self.message = Some("Размер экрана изменился. Выберите область заново".into());
        }
    }

    fn available(&self) -> bool {
        !self.requested
            && match self.source {
                Source::Region => self.region.is_some() && self.keyboard_anchor.is_none(),
                Source::Screen => true,
                Source::Window => self.window_outline.is_some(),
            }
    }

    fn layout(&self, size: Extent) -> (Rect, impl Iterator<Item = (Button, Rect)> + use<>) {
        use Button::*;
        const TARGET: i32 = 40;
        const GAP: i32 = 4;
        let recording = self.recording.is_some();
        let width = (if recording { 212 } else { 400 }).min((size.w - 16).max(1));
        let pad = 8.min((width - 1) / 2);
        let x = (size.w - width) / 2;
        let y = 16;
        let mut buttons = [(Close, Rect::default()); 10];
        let mut count = 0;
        let height;
        if recording {
            let stop_width = 136.min(width - 2 * pad);
            let stop_y = if width >= 200 { 6 } else { 36 };
            buttons[0] = (
                Stop,
                Rect::new(
                    (x + width - pad - stop_width, y + stop_y).into(),
                    (stop_width, TARGET).into(),
                ),
            );
            count = 1;
            height = stop_y + TARGET + 6;
        } else {
            let mut dx = pad;
            let mut dy = 6;
            for (index, (button, preferred)) in [
                (Source(super::screenshot::Source::Screen), TARGET),
                (Source(super::screenshot::Source::Window), TARGET),
                (Source(super::screenshot::Source::Region), TARGET),
                (Snapshot, 80),
                (Video, 80),
                (Capture, TARGET),
                (Close, TARGET),
                (Cursor, 168),
                (Microphone, TARGET),
                (SystemAudio, TARGET),
            ]
            .into_iter()
            .enumerate()
            {
                if index == 7 {
                    dy += TARGET + GAP;
                    dx = ((width - 248) / 2).max(pad);
                } else if matches!(index, 3 | 5) {
                    dx += GAP;
                }
                let w = preferred.min(width - 2 * pad);
                if dx + w > width - pad {
                    dx = pad;
                    dy += TARGET + GAP;
                }
                buttons[count] = (
                    button,
                    Rect::new((x + dx, y + dy).into(), (w, TARGET).into()),
                );
                count += 1;
                dx += w;
            }
            height = dy + TARGET + 6;
        }
        let panel = Rect::new((x, y).into(), (width, height).into());
        (panel, buttons.into_iter().take(count))
    }

    pub fn blocks_pointer(&self, point: Position, size: Extent) -> bool {
        self.open && (self.recording.is_none() || self.layout(size).0.contains(point))
    }

    fn hit(&self, point: Position, size: Extent) -> Option<Button> {
        self.layout(size)
            .1
            .find(|(_, rect)| rect.contains(point))
            .map(|(button, _)| button)
    }

    fn activate(&mut self, button: Button) {
        let before = self.options();
        if self.requested && !matches!(button, Button::Close | Button::Stop) {
            return;
        }
        self.keyboard_anchor = None;
        match button {
            Button::Source(source) => {
                self.source = source;
                self.message = None;
            }
            Button::Cursor => self.capture_cursor = !self.capture_cursor,
            Button::Microphone if self.video => self.microphone = !self.microphone,
            Button::SystemAudio if self.video => self.system_audio = !self.system_audio,
            Button::Microphone | Button::SystemAudio => {}
            Button::Snapshot => self.video = false,
            Button::Video => self.video = true,
            Button::Capture if self.available() => {
                self.message = None;
                self.requested = true;
            }
            Button::Close => self.open = false,
            Button::Stop => self.stop = true,
            Button::Capture => {}
        }
        if self.options() != before && self.open {
            self.options().save();
        }
    }

    pub fn cancel_pointer(&mut self) {
        self.drag = None;
        self.pressed = None;
        self.hovered = None;
    }

    pub fn motion(&mut self, point: Position, size: Extent) -> bool {
        let hit = self.hit(point, size);
        let changed = self.hovered != hit;
        if changed {
            self.hovered = hit;
        }
        let previous = self.region;
        if let Some(drag) = self.drag {
            let point = clamp(point, size);
            self.region = match drag {
                Drag::Select(start) => region(start, point),
                Drag::Adjust {
                    original,
                    start,
                    edges,
                } => Some(adjust(original, point - start, edges, size)),
            };
        }
        changed || previous != self.region
    }

    pub fn click(&mut self, point: Position, size: Extent, down: bool) {
        let hit = self.hit(point, size);
        if !down {
            self.drag = None;
            if let Some(button) = self.pressed.take().filter(|button| Some(*button) == hit) {
                self.activate(button);
            }
            return;
        }
        self.focus = None;
        self.pressed = hit;
        self.keyboard_anchor = None;
        if self.source != Source::Region
            || self.recording.is_some()
            || self.layout(size).0.contains(point)
            || self.requested
        {
            return;
        }
        if let Some(rect) = self.region {
            let edge = handles(rect).find(|(handle, _)| {
                (handle.x - point.x).abs() <= 7 && (handle.y - point.y).abs() <= 7
            });
            if edge.is_some() || rect.contains(point) {
                self.drag = Some(Drag::Adjust {
                    start: point,
                    original: rect,
                    edges: edge.map_or((0, 0), |(_, edges)| edges),
                });
                return;
            }
        }
        self.message = None;
        self.region = None;
        self.cursor = clamp(point, size);
        self.drag = Some(Drag::Select(self.cursor));
    }

    pub fn key(
        &mut self,
        key: smithay::input::keyboard::Keysym,
        shift: bool,
        command: Option<uwu_preferences::shortcuts::Command>,
        size: Extent,
    ) -> bool {
        use smithay::input::keyboard::Keysym as K;
        use uwu_preferences::shortcuts::Command::*;
        if self.open
            && let Some(command) = command.filter(|c| c.panel())
        {
            match command {
                ShotRecord if self.recording.is_some() => self.activate(Button::Stop),
                ShotRecord => {
                    self.activate(Button::Video);
                    self.activate(Button::Capture);
                }
                _ if self.recording.is_some() => return false,
                ShotVideo => self.activate(Button::Video),
                ShotScreen | ShotWindow | ShotRegion => {
                    self.activate(Button::Snapshot);
                    self.activate(Button::Source(match command {
                        ShotScreen => Source::Screen,
                        ShotWindow => Source::Window,
                        _ => Source::Region,
                    }));
                }
                _ => return false,
            }
            return true;
        }
        if !self.open || (self.recording.is_some() && self.focus.is_none()) {
            return false;
        }
        match key {
            K::Escape if self.recording.is_none() => self.open = false,
            K::Escape => self.focus = None,
            K::Tab | K::ISO_Left_Tab => {
                let mut buttons: Vec<_> = self
                    .layout(size)
                    .1
                    .map(|(button, _)| button)
                    .filter(|button| *button != Button::Capture || self.available())
                    .map(Some)
                    .collect();
                if self.source == Source::Region && self.recording.is_none() {
                    buttons.insert(0, None);
                }
                let index = buttons.iter().position(|button| *button == self.focus);
                self.focus = buttons[index
                    .map_or(if shift { buttons.len() - 1 } else { 0 }, |i| {
                        (i + if shift { buttons.len() - 1 } else { 1 }) % buttons.len()
                    })];
            }
            K::Return | K::KP_Enter | K::space if self.focus.is_some() => {
                self.activate(self.focus.unwrap())
            }
            K::Return | K::KP_Enter if self.available() && self.keyboard_anchor.is_none() => {
                self.activate(Button::Capture)
            }
            K::space if self.source == Source::Region => {
                if self.keyboard_anchor.take().is_none() {
                    self.keyboard_anchor = Some(clamp(self.cursor, size));
                    self.region = None;
                    self.message = None;
                }
            }
            K::Left | K::Right | K::Up | K::Down
                if self.source == Source::Region && self.recording.is_none() =>
            {
                self.focus = None;
                let delta = match key {
                    K::Left => (-1, 0),
                    K::Right => (1, 0),
                    K::Up => (0, -1),
                    _ => (0, 1),
                };
                let delta: Position = delta.into();
                self.cursor = clamp(self.cursor + delta, size);
                if let Some(anchor) = self.keyboard_anchor {
                    self.region = region(anchor, self.cursor);
                } else if let Some(rect) = self.region {
                    let edges = if shift {
                        (delta.x.abs(), delta.y.abs())
                    } else {
                        (0, 0)
                    };
                    self.region = Some(adjust(rect, delta, edges, size));
                } else {
                    self.keyboard_anchor = None;
                }
            }
            _ => {}
        }
        true
    }
}

#[derive(Default)]
pub struct Overlay {
    panel: Option<(String, TextureBuffer<GlesTexture>)>,
    tooltip: Option<(String, TextureBuffer<GlesTexture>)>,
    label: Option<(String, TextureBuffer<GlesTexture>)>,
    solids: Vec<SolidColorBuffer>,
}

fn icon(button: Button, video: bool) -> (&'static str, &'static str) {
    macro_rules! svg {
        ($name:literal) => {
            include_str!(concat!("../../apps/screenshot/icons/", $name, ".svg"))
        };
    }
    match button {
        Button::Source(Source::Screen) => (svg!("screen"), "Весь экран"),
        Button::Source(Source::Window) => (svg!("window"), "Активное окно"),
        Button::Source(Source::Region) => (svg!("region"), "Область"),
        Button::Cursor => (
            r#"<svg><rect x="3" y="3" width="18" height="18" rx="3" fill="none" stroke="currentColor" stroke-width="2"/></svg>"#,
            "Курсор в кадре",
        ),
        Button::Microphone => (
            r#"<svg><rect x="9" y="2" width="6" height="13" rx="3" fill="none" stroke="currentColor" stroke-width="2"/><path d="M5 10v2a7 7 0 0014 0v-2M12 19v4M8 23h8" fill="none" stroke="currentColor" stroke-width="2"/></svg>"#,
            "Микрофон",
        ),
        Button::SystemAudio => (
            r#"<svg><path d="M3 9h4l5-5v16l-5-5H3zM16 8q6 4 0 8M19 4q10 8 0 16" fill="none" stroke="currentColor" stroke-width="2"/></svg>"#,
            "Звук системы",
        ),
        Button::Snapshot => (svg!("camera"), "Снимок"),
        Button::Video => (svg!("video"), "Видео"),
        Button::Capture if video => (svg!("record"), "Начать запись"),
        Button::Capture => (svg!("camera"), "Сделать снимок"),
        Button::Close => (svg!("close"), "Закрыть"),
        Button::Stop => (svg!("stop"), "Остановить"),
    }
}

fn texture(
    slot: &mut Option<(String, TextureBuffer<GlesTexture>)>,
    renderer: &mut GlesRenderer,
    options: &resvg::usvg::Options<'_>,
    origin: Position,
    size: Extent,
    svg: String,
) -> Result<TextureRenderElement<GlesTexture>, Box<dyn Error>> {
    if slot.as_ref().is_none_or(|(key, _)| *key != svg) {
        let value = svg_texture(renderer, options, size.w as u32, size.h as u32, &svg)?;
        *slot = Some((svg, value));
    }
    Ok(TextureRenderElement::from_texture_buffer(
        origin.to_f64().to_physical(1.0),
        &slot.as_ref().unwrap().1,
        None,
        None,
        None,
        Kind::Unspecified,
    ))
}

fn text(svg: &mut String, x: i32, y: i32, ink: &str, value: &str) {
    let value = super::svg::text(value);
    let _ = write!(
        svg,
        r#"<text x="{x}" y="{y}" font-family="Noto Sans, DejaVu Sans, sans-serif" font-size="12" fill="{ink}">{value}</text>"#
    );
}

impl Overlay {
    pub fn elements(
        &mut self,
        renderer: &mut GlesRenderer,
        fonts: Arc<resvg::usvg::fontdb::Database>,
        theme: &Theme,
        state: &Screenshot,
        size: Extent,
    ) -> Result<OverlayElements, Box<dyn Error>> {
        if !state.open {
            self.panel = None;
            self.label = None;
            self.tooltip = None;
            self.solids.clear();
            return Ok((Vec::new(), Vec::new()));
        }
        let options = resvg::usvg::Options {
            fontdb: fonts,
            ..Default::default()
        };
        let colors = theme.context_palette();
        let screenshot = theme.screenshot_palette();
        let ink = color(screenshot.text);
        let surface = color(screenshot.surface);
        let accent = color(screenshot.accent);
        let on_accent = color(theme._on_accent);
        let border = color(screenshot.border);
        let selected = color(screenshot.selection);
        let disabled = color(colors.disabled);
        let (panel, buttons) = state.layout(size);
        let (w, h) = (panel.size.w, panel.size.h);
        let mut svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}"><rect x=".5" y=".5" width="{}" height="{}" rx="20" fill="{surface}" stroke="{border}"/>"#,
            w - 1,
            h - 1
        );
        if let Some(started) = state.recording {
            let seconds = started.elapsed().as_secs();
            let _ = write!(svg, r#"<circle cx="18" cy="26" r="4" fill="{accent}"/>"#);
            text(
                &mut svg,
                30,
                30,
                &ink,
                &format!("{:02}:{:02}", seconds / 60, seconds % 60),
            );
        }
        // Draw a tonal capsule behind each contiguous source/mode group.
        let buttons: Vec<_> = buttons.collect();
        for group in [0..3, 3..5] {
            if state.recording.is_some() {
                break;
            }
            let members = &buttons[group];
            let first = members[0].1;
            let last = members[members.len() - 1].1;
            if first.loc.y == last.loc.y {
                let x = first.loc.x - panel.loc.x;
                let y = first.loc.y - panel.loc.y + 3;
                let width = last.loc.x + last.size.w - first.loc.x;
                let _ = write!(
                    svg,
                    r#"<rect x="{x}" y="{y}" width="{width}" height="34" rx="17" fill="{selected}"/>"#
                );
            }
        }
        for (button, rect) in buttons {
            let p = rect.loc - panel.loc;
            let (x, y) = (p.x, p.y);
            let (asset, mut label) = icon(button, state.video);
            if button == Button::Stop && state.stop {
                label = "Сохранение…";
            }
            let enabled = (button != Button::Capture || state.available())
                && (!matches!(button, Button::Microphone | Button::SystemAudio) || state.video);
            let active = (button == Button::Cursor && state.capture_cursor)
                || (button == Button::Microphone && state.microphone)
                || (button == Button::SystemAudio && state.system_audio)
                || button == Button::Source(state.source)
                || button
                    == if state.video {
                        Button::Video
                    } else {
                        Button::Snapshot
                    };
            let highlighted = state.pressed == Some(button) || state.hovered == Some(button);
            let format = matches!(button, Button::Video | Button::Snapshot);
            let primary = enabled
                && (button == Button::Stop
                    || button == Button::Capture
                    || (active && (format || matches!(button, Button::Source(_)))));
            let fill = if primary {
                &*accent
            } else if enabled && (active || highlighted) {
                &*selected
            } else {
                "none"
            };
            let fg = if primary {
                &on_accent
            } else if enabled {
                &ink
            } else {
                &disabled
            };
            let (inset, vertical_inset, radius) = (2.min((rect.size.w - 1) / 2), 3, 17);
            let _ = write!(
                svg,
                r#"<g><rect x="{}" y="{}" width="{}" height="{}" rx="{radius}" fill="{fill}"/>"#,
                x + inset,
                y + vertical_inset,
                rect.size.w - 2 * inset,
                rect.size.h - 2 * vertical_inset
            );

            if state.focus == Some(button) {
                let _ = write!(
                    svg,
                    r#"<rect x="{}" y="{}" width="{}" height="{}" rx="{}" fill="none" stroke="{fg}" stroke-width="2"/>"#,
                    x + inset,
                    y + vertical_inset,
                    (rect.size.w - 2 * inset).max(1),
                    rect.size.h - 2 * vertical_inset,
                    radius - 2
                );
            }
            let width = if format || matches!(button, Button::Stop | Button::Close) {
                18
            } else if matches!(button, Button::Source(_)) {
                20
            } else {
                24
            };
            let width = width.min(rect.size.w);
            let show_label = rect.size.w
                >= match button {
                    Button::Cursor => 150,
                    Button::Stop => 120,
                    Button::Snapshot | Button::Video => 75,
                    _ => i32::MAX,
                };
            let ix = if show_label {
                x + 8
            } else {
                x + (rect.size.w - width) / 2
            };
            let iy = y + (rect.size.h - width) / 2;
            let contents = asset
                .split_once('>')
                .unwrap()
                .1
                .trim_end()
                .strip_suffix("</svg>")
                .unwrap();
            let _ = write!(
                svg,
                r#"<svg x="{ix}" y="{iy}" width="{width}" height="{width}" viewBox="0 0 24 24">{}</svg>"#,
                contents.replace("currentColor", fg)
            );
            if button == Button::Cursor && active {
                let _ = write!(
                    svg,
                    r#"<path d="M{} {}l5 5 9-10" fill="none" stroke="{fg}" stroke-width="2"/>"#,
                    ix + 5,
                    iy + 12
                );
            }
            if matches!(button, Button::Microphone | Button::SystemAudio) && !active {
                let _ = write!(
                    svg,
                    r#"<path d="M{} {}l20 20" stroke="{fg}" stroke-width="2"/>"#,
                    ix + 2,
                    iy + 2
                );
            }
            if show_label {
                text(
                    &mut svg,
                    x + if button == Button::Cursor { 36 } else { 29 },
                    y + rect.size.h / 2 + 4,
                    fg,
                    label,
                );
            }
            svg.push_str("</g>");
        }
        svg.push_str("</svg>");
        let panel_element = texture(
            &mut self.panel,
            renderer,
            &options,
            panel.loc,
            panel.size,
            svg,
        )?;
        let mut textures = vec![panel_element];
        let selection = match state.source {
            Source::Region => state.region,
            Source::Window => state.window_outline,
            Source::Screen => None,
        };
        let hint = state.message.as_deref().or_else(|| {
            if state.source == Source::Window && selection.is_none() {
                Some("Выберите другой источник. Активного окна нет")
            } else {
                state
                    .hovered
                    .or(state.focus)
                    .filter(|button| {
                        !matches!(button, Button::Video | Button::Snapshot | Button::Stop)
                    })
                    .map(|button| icon(button, state.video).1)
            }
        });
        if let Some(hint) = hint {
            let width = ((hint.chars().count() as i32 * 8 + 20).max(56)).min(size.w);
            let mut svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="28"><rect width="{width}" height="28" rx="14" fill="{surface}"/>"#
            );
            text(&mut svg, 10, 19, &ink, hint);
            svg.push_str("</svg>");
            textures.push(texture(
                &mut self.tooltip,
                renderer,
                &options,
                ((size.w - width) / 2, panel.loc.y + h + 6).into(),
                (width, 28).into(),
                svg,
            )?);
        }
        if state.source == Source::Region
            && state.recording.is_none()
            && let Some(rect) = selection
        {
            let width = 144.min(size.w);
            let x = (rect.loc.x + (rect.size.w - width) / 2).clamp(0, size.w - width);
            let y = (rect.loc.y + rect.size.h + 16).min((size.h - 28).max(0));
            let (w, h) = (rect.size.w, rect.size.h);
            let text_x = width / 2;
            let svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="28"><rect width="{width}" height="28" rx="14" fill="{accent}"/><text x="{text_x}" y="19" text-anchor="middle" font-family="Noto Sans, DejaVu Sans, sans-serif" font-size="12" font-weight="600" fill="{on_accent}">{w} × {h} px</text></svg>"#
            );
            textures.push(texture(
                &mut self.label,
                renderer,
                &options,
                (x, y).into(),
                (width, 28).into(),
                svg,
            )?);
        }

        let mut solids = Vec::new();
        let mut solid = |rect: Rect, [r, g, b]: [u8; 3], alpha| {
            if rect.is_empty() {
                return;
            }
            let i = solids.len();
            if i == self.solids.len() {
                self.solids.push(SolidColorBuffer::default());
            }
            self.solids[i].update(
                rect.size,
                [
                    f32::from(r) / 255. * alpha,
                    f32::from(g) / 255. * alpha,
                    f32::from(b) / 255. * alpha,
                    alpha,
                ],
            );
            solids.push(SolidColorRenderElement::from_buffer(
                &self.solids[i],
                rect.loc.to_physical(1),
                1.,
                1.,
                Kind::Unspecified,
            ));
        };
        let outline =
            selection.filter(|_| state.recording.is_none() || state.source == Source::Region);
        if let Some(rect) = outline {
            let (x, y, w, h) = (rect.loc.x, rect.loc.y, rect.size.w, rect.size.h);
            if state.source == Source::Region && state.recording.is_none() {
                for (p, _) in handles(rect) {
                    solid(
                        Rect::new((p.x - 4, p.y - 4).into(), (9, 9).into()),
                        theme._on_accent,
                        1.,
                    );
                    solid(
                        Rect::new((p.x - 5, p.y - 5).into(), (11, 11).into()),
                        screenshot.accent,
                        1.,
                    );
                }
            }
            for (p, s) in [
                ((x, y), (w, 2)),
                ((x, y + h - 2), (w, 2)),
                ((x, y), (2, h)),
                ((x + w - 2, y), (2, h)),
            ] {
                solid(Rect::new(p.into(), s.into()), screenshot.accent, 1.);
            }
        } else if state.source == Source::Region && state.recording.is_none() {
            let p = state.cursor;
            solid(
                Rect::new((p.x - 6, p.y).into(), (13, 1).into()),
                theme._on_accent,
                1.,
            );
            solid(
                Rect::new((p.x, p.y - 6).into(), (1, 13).into()),
                theme._on_accent,
                1.,
            );
        }
        if state.recording.is_none() {
            let alpha = if state.source == Source::Screen {
                0.18
            } else {
                0.45
            };
            if let Some(rect) = selection.and_then(|rect| rect.intersection(Rect::from_size(size)))
            {
                let (x, y, w, h) = (rect.loc.x, rect.loc.y, rect.size.w, rect.size.h);
                for (p, s) in [
                    ((0, 0), (size.w, y)),
                    ((0, y + h), (size.w, size.h - y - h)),
                    ((0, y), (x, h)),
                    ((x + w, y), (size.w - x - w, h)),
                ] {
                    solid(Rect::new(p.into(), s.into()), screenshot.shade, alpha);
                }
            } else {
                solid(Rect::from_size(size), screenshot.shade, alpha);
            }
        }
        Ok((textures, solids))
    }
}

pub(crate) type OverlayElements = (
    Vec<TextureRenderElement<GlesTexture>>,
    Vec<SolidColorRenderElement>,
);

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recording_shortcut_only_works_inside_the_panel() {
        use uwu_preferences::shortcuts::Command::ShotRecord;
        let mut state = Screenshot::default();
        let press = |s: &mut Screenshot| {
            s.key(
                smithay::input::keyboard::Keysym::r,
                false,
                Some(ShotRecord),
                (1280, 720).into(),
            )
        };
        assert!(!press(&mut state));
        state.open = true;
        state.source = Source::Screen;
        state.video = true;
        assert!(press(&mut state));
        assert!(state.requested);
        state.start_recording();
        assert!(press(&mut state));
        assert!(state.stop);
    }

    #[test]
    fn reset_keeps_choices_but_discards_capture_state() {
        let options = CaptureOptions {
            source: Source::Window,
            video: true,
            capture_cursor: true,
            microphone: true,
            system_audio: true,
        };
        let mut state = Screenshot::default();
        state.apply_options(options);
        state.open = true;
        state.requested = true;
        state.reset_capture();
        assert!(state.options() == options);
        assert!(!state.open && !state.requested && state.region.is_none());
        state.begin(None, Position::default());
        assert!(state.options() == options);
        assert!(state.open);
    }

    #[test]
    fn options_fit_panel_and_audio_only_changes_video() {
        for width in [240, 280, 320, 400, 416, 640, 800, 1280] {
            let mut state = Screenshot::default();
            let (panel, buttons) = state.layout((width, 720).into());
            let buttons: Vec<_> = buttons.collect();
            assert_eq!(buttons.len(), 10);
            for (index, (_, rect)) in buttons.iter().enumerate() {
                assert_eq!(rect.intersection(panel), Some(*rect));
                assert!(
                    buttons
                        .iter()
                        .skip(index + 1)
                        .all(|(_, other)| !rect.overlaps(*other))
                );
            }
            state.activate(Button::Microphone);
            assert!(!state.microphone);
            state.activate(Button::Video);
            state.activate(Button::Microphone);
            state.activate(Button::SystemAudio);
            state.activate(Button::Cursor);
            assert!(state.microphone && state.system_audio && state.capture_cursor);
            state.requested = true;
            state.activate(Button::Cursor);
            assert!(state.capture_cursor);
        }
    }
}
