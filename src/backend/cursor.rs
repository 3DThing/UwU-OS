use super::scene::SceneElement;
use crate::wayland::Session;
use cursor_icon::CursorIcon;
use smithay::{
    backend::renderer::{
        element::{
            Kind,
            surface::render_elements_from_surface_tree,
            texture::{TextureBuffer, TextureRenderElement},
        },
        gles::{GlesRenderer, GlesTexture},
    },
    input::pointer::{CursorImageStatus, CursorImageSurfaceData},
    wayland::compositor::with_states,
};
use std::{
    collections::HashMap,
    error::Error,
    path::{Path, PathBuf},
};

type Sprite = (TextureBuffer<GlesTexture>, (i32, i32));
struct Frame {
    sprite: Sprite,
    delay: u64,
    extent: i32,
}
struct Animation {
    frames: Vec<Frame>,
    duration: u64,
}
impl Animation {
    fn current(&self, elapsed: u128) -> (&Sprite, Option<u64>) {
        let mut time = (elapsed % u128::from(self.duration)) as u64;
        for frame in &self.frames {
            if time < frame.delay {
                return (
                    &frame.sprite,
                    (self.frames.len() > 1).then_some(frame.delay - time),
                );
            }
            time -= frame.delay;
        }
        (&self.frames[0].sprite, None)
    }
}
// The common named cursor has exactly one element; avoid allocating a
// temporary Vec just to prepend it to the already allocated scene.
#[expect(
    clippy::large_enum_variant,
    reason = "A named cursor is built every frame. Keep the element inline without a heap allocation."
)]
pub(super) enum CursorFrame {
    Hidden,
    Named(SceneElement, Option<u64>),
    Client(Vec<SceneElement>),
}

impl CursorFrame {
    pub fn prepend(self, scene: &mut Vec<SceneElement>) -> (usize, Option<u64>) {
        match self {
            Self::Hidden => (0, None),
            Self::Named(element, delay) => {
                scene.insert(0, element);
                (1, delay)
            }
            Self::Client(elements) => {
                let count = elements.len();
                scene.splice(0..0, elements);
                (count, None)
            }
        }
    }
}

pub struct Cursors {
    path: Option<PathBuf>,
    sprites: HashMap<CursorIcon, Animation>,
}
impl Cursors {
    pub fn new(renderer: &mut GlesRenderer, path: Option<PathBuf>) -> Result<Self, Box<dyn Error>> {
        let mut this = Self {
            path: None,
            sprites: HashMap::new(),
        };
        if let Err(error) = this.load_path(renderer, path) {
            tracing::warn!(%error, "Ignoring invalid cursor preferences; using PinkPie");
            this.load_path(renderer, None)?;
        }
        Ok(this)
    }

    pub fn extent(&self) -> i32 {
        self.sprites
            .values()
            .flat_map(|animation| &animation.frames)
            .map(|frame| frame.extent)
            .max()
            .unwrap_or(32)
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub(super) fn load_path(
        &mut self,
        renderer: &mut GlesRenderer,
        path: Option<PathBuf>,
    ) -> Result<(), Box<dyn Error>> {
        let builtin = Path::new(env!("CARGO_MANIFEST_DIR")).join("Design/PinkPie/cursors");
        let builtin = if builtin.is_dir() {
            builtin
        } else {
            PathBuf::from("/usr/share/uwu-os/Design/PinkPie/cursors")
        };
        if let Some(path) = &path
            && (!path.is_dir() || load_xcursor(renderer, path, CursorIcon::Default)?.is_none())
        {
            return Err("Тема не содержит курсора default / left_ptr".into());
        }
        let mut sprites = HashMap::new();
        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(builtin.join("hotspots.json"))?)?;
        let exported =
            uwu_preferences::cursors::directory()?.join(uwu_preferences::cursors::BUILTIN);
        if path.is_none() {
            std::fs::create_dir_all(exported.join("cursors"))?;
            write_changed(
                &exported.join("index.theme"),
                b"[Icon Theme]\nName=UwU-PinkPie\nInherits=default\n",
            )?;
        }
        for (name, hot) in manifest["cursors"]
            .as_object()
            .ok_or("Invalid cursor manifest")?
        {
            let Ok(icon) = name.parse::<CursorIcon>() else {
                continue;
            };
            let svg = std::fs::read_to_string(builtin.join(format!("{name}.svg")))?;
            let tree = resvg::usvg::Tree::from_str(&svg, &resvg::usvg::Options::default())?;
            let mut pixels =
                resvg::tiny_skia::Pixmap::new(32, 32).ok_or("Cursor allocation failed")?;
            resvg::render(
                &tree,
                resvg::tiny_skia::Transform::identity(),
                &mut pixels.as_mut(),
            );
            let hotspot = (
                hot["x"].as_u64().unwrap_or(0) as u32,
                hot["y"].as_u64().unwrap_or(0) as u32,
            );
            if path.is_none() {
                let bytes = uwu_preferences::cursors::encode(32, 32, hotspot, pixels.data())?;
                write_changed(&exported.join("cursors").join(name), &bytes)?;
                for alias in icon.alt_names() {
                    write_changed(&exported.join("cursors").join(alias), &bytes)?;
                }
            }
            let custom = match &path {
                Some(path) => load_xcursor(renderer, path, icon)?,
                None => None,
            };
            let sprite = if let Some(sprite) = custom {
                sprite
            } else {
                let image = image::RgbaImage::from_raw(32, 32, pixels.take())
                    .ok_or("Invalid cursor pixels")?;
                let sprite = (
                    crate::shell::upload(renderer, image)?,
                    (hotspot.0 as i32, hotspot.1 as i32),
                );
                Animation {
                    frames: vec![Frame {
                        sprite,
                        delay: 100,
                        extent: 32,
                    }],
                    duration: 100,
                }
            };
            sprites.insert(icon, sprite);
        }
        if path.is_some() && sprites.is_empty() {
            return Err("Пустая тема курсоров".into());
        }
        self.path = path;
        self.sprites = sprites;
        Ok(())
    }
    pub fn frame(
        &self,
        renderer: &mut GlesRenderer,
        state: &Session,
        origin: smithay::utils::Point<i32, smithay::utils::Logical>,
    ) -> CursorFrame {
        let Some(pointer) = state.seat.get_pointer() else {
            return CursorFrame::Hidden;
        };
        let position = pointer.current_location();
        match state.effective_cursor_image(position) {
            CursorImageStatus::Hidden => CursorFrame::Hidden,
            CursorImageStatus::Surface(surface) => {
                let hotspot = with_states(&surface, |states| {
                    states
                        .data_map
                        .get::<CursorImageSurfaceData>()
                        .map(|data| data.lock().unwrap().hotspot)
                        .unwrap_or_default()
                });
                CursorFrame::Client(render_elements_from_surface_tree(
                    renderer,
                    &surface,
                    (position.to_i32_round() - hotspot - origin).to_physical(1),
                    1.,
                    1.,
                    Kind::Cursor,
                ))
            }
            CursorImageStatus::Named(icon) => {
                let Some(animation) = self
                    .sprites
                    .get(&icon)
                    .or_else(|| self.sprites.get(&CursorIcon::Default))
                else {
                    return CursorFrame::Hidden;
                };
                let ((texture, (x, y)), delay) = if state.shell.tray.power_mode.effects() {
                    animation.current(state.started.elapsed().as_millis())
                } else {
                    (&animation.frames[0].sprite, None)
                };
                CursorFrame::Named(
                    SceneElement::Shell(TextureRenderElement::from_texture_buffer(
                        (position
                            - origin.to_f64()
                            - smithay::utils::Point::from((*x as f64, *y as f64)))
                        .to_physical(1.),
                        texture,
                        None,
                        None,
                        None,
                        Kind::Cursor,
                    )),
                    delay,
                )
            }
        }
    }
}
fn load_xcursor(
    renderer: &mut GlesRenderer,
    path: &Path,
    icon: CursorIcon,
) -> Result<Option<Animation>, Box<dyn Error>> {
    let directory = if path.join("cursors").is_dir() {
        path.join("cursors")
    } else {
        path.to_owned()
    };
    let inherited = path
        .file_name()
        .and_then(|name| name.to_str())
        .map(xcursor::CursorTheme::load);
    for name in std::iter::once(icon.name()).chain(icon.alt_names().iter().copied()) {
        let local = directory.join(name);
        let file = if local.is_file() {
            local
        } else if let Some(file) = inherited.as_ref().and_then(|theme| theme.load_icon(name)) {
            file
        } else {
            continue;
        };
        let bytes = std::fs::read(file)?;
        let images = uwu_preferences::cursors::parse(&bytes)?;
        let Some(size) = images
            .iter()
            .min_by_key(|image| image.size.abs_diff(32))
            .map(|image| image.size)
        else {
            continue;
        };
        let mut frames = Vec::new();
        let mut duration = 0;
        for mut image in images
            .into_iter()
            .filter(|image| image.size == size)
            .take(256)
        {
            if image.width > 512 || image.height > 512 {
                return Err("Слишком большой курсор".into());
            }
            let delay = u64::from(image.delay.max(10));
            duration += delay;
            // Xcursor stores native little-endian ARGB (BGRA bytes).
            for pixel in image.pixels_rgba.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
            let extent = image.width.max(image.height) as i32;
            let rgba = image::RgbaImage::from_raw(image.width, image.height, image.pixels_rgba)
                .ok_or("Invalid cursor pixels")?;
            frames.push(Frame {
                sprite: (
                    crate::shell::upload(renderer, rgba)?,
                    (image.xhot as i32, image.yhot as i32),
                ),
                delay,
                extent,
            });
        }
        return Ok(Some(Animation { frames, duration }));
    }
    Ok(None)
}

fn write_changed(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if std::fs::read(path).is_ok_and(|previous| previous == bytes) {
        return Ok(());
    }
    use std::io::Write;
    let mut temporary = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    temporary.write_all(bytes)?;
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(())
}
