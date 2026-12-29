use gtk::cairo::{self, Context, Format, ImageSurface};
use image::{RgbaImage, imageops};
use std::collections::HashMap;
pub type Point = (f64, f64);
pub type Rect = [f64; 4];
pub type Color = [u8; 3];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Tool {
    #[default]
    Pen,
    Eraser,
    Blur,
    Pixel,
    Crop,
}

#[derive(Clone, serde::Deserialize)]
pub struct Settings {
    pub maximum_width: u32,
    pub maximum_strength: u32,
    pub name: String,
    pub width: u32,
    pub strength: u32,
}

pub struct Stroke {
    pub tool: Tool,
    pub color: Color,
    pub width: u32,
    pub strength: u32,
    pub points: Vec<Point>,
}
impl Stroke {
    fn bounds(&self) -> Rect {
        let (x, y) = self.points[0];
        let (u, v) = self.points[self.points.len() - 1];
        [
            x.min(u).floor(),
            y.min(v).floor(),
            (x - u).abs().round(),
            (y - v).abs().round(),
        ]
    }
}

#[derive(Default)]
pub struct Editor {
    pub revision: u64,
    layer: Option<ImageSurface>,
    // Effect tiles are computed once per brush setting and never cover more than 16 MiB.
    tiles: HashMap<(Tool, u32, i32, i32), ImageSurface>,
    history: Vec<Stroke>,
    exported_depth: usize,
    redo: Vec<Stroke>,
    pub crop: Option<Rect>,
}
impl Editor {
    pub fn has_changes(&self) -> bool {
        !self.history.is_empty() && self.history.len() != self.exported_depth
    }

    pub fn mark_exported(&mut self) {
        self.exported_depth = self.history.len();
    }

    pub fn start(&mut self, src: &ImageSurface, stroke: Stroke) -> Result<(), cairo::Error> {
        if stroke.tool != Tool::Crop && self.layer.is_none() {
            let layer = ImageSurface::create(Format::ARgb32, src.width(), src.height())?;
            let ctx = Context::new(&layer)?;
            ctx.set_source_surface(src, 0., 0.)?;
            ctx.paint()?;
            self.layer = Some(layer)
        }
        // A new stroke after undo can discard the exported history branch.
        if !self.redo.is_empty() && self.exported_depth > self.history.len() {
            self.exported_depth = 0;
        }
        self.redo.clear();
        self.revision = self.revision.wrapping_add(1);
        self.history.push(stroke);
        self.paint_segment(src)
    }
    pub fn extend(
        &mut self,
        src: &ImageSurface,
        mut p: Point,
        ratio: f64,
    ) -> Result<(), cairo::Error> {
        self.revision = self.revision.wrapping_add(1);
        let Some(s) = self.history.last_mut() else {
            return Ok(());
        };
        if s.tool == Tool::Crop {
            let (x, y) = s.points[0];
            let (dx, dy) = (p.0 - x, p.1 - y);
            if ratio > 0. {
                let w = dx.abs().min(dy.abs() * ratio);
                p = (x + dx.signum() * w, y + dy.signum() * w / ratio)
            }
            s.points.truncate(1);
        }
        if s.points.last() != Some(&p) {
            s.points.push(p);
            self.paint_segment(src)?
        }
        Ok(())
    }
    pub fn undo(&mut self, src: &ImageSurface, redo: bool) -> Result<(), cairo::Error> {
        self.revision = self.revision.wrapping_add(1);
        if redo {
            if let Some(s) = self.redo.pop() {
                self.replay(src, s)?
            }
        } else if let Some(s) = self.history.pop() {
            self.redo.push(s);
            if let Some(layer) = &self.layer {
                let c = Context::new(layer)?;
                c.set_operator(cairo::Operator::Source);
                c.set_source_surface(src, 0., 0.)?;
                c.paint()?;
            }
            self.crop = None;
            for s in std::mem::take(&mut self.history) {
                self.replay(src, s)?
            }
        }
        Ok(())
    }
    fn replay(&mut self, src: &ImageSurface, mut s: Stroke) -> Result<(), cairo::Error> {
        let rest = s.points.split_off(1);
        let redo = std::mem::take(&mut self.redo);
        self.start(src, s)?;
        self.redo = redo;
        for p in rest {
            self.extend(src, p, 0.)?
        }
        Ok(())
    }
    fn paint_segment(&mut self, src: &ImageSurface) -> Result<(), cairo::Error> {
        let s = self.history.last().unwrap();
        if s.tool == Tool::Crop {
            let r = s.bounds();
            self.crop = (r[2] >= 1. && r[3] >= 1.).then_some(r);
            return Ok(());
        }
        let ctx = Context::new(self.layer.as_ref().unwrap())?;
        let n = s.points.len();
        let (x, y) = s.points[n.saturating_sub(2)];
        let (u, v) = s.points[n - 1];
        ctx.set_line_cap(cairo::LineCap::Round);
        ctx.set_line_width(s.width as f64);
        ctx.move_to(x, y);
        ctx.line_to(u, v);
        match s.tool {
            Tool::Pen => {
                let [r, g, b] = s.color.map(|x| x as f64 / 255.);
                ctx.set_source_rgb(r, g, b);
                ctx.stroke()?
            }
            Tool::Eraser => {
                ctx.set_operator(cairo::Operator::Source);
                ctx.set_source_surface(src, 0., 0.)?;
                ctx.stroke()?
            }
            Tool::Blur | Tool::Pixel => {
                ctx.set_operator(cairo::Operator::Source);
                let (l, t, r, b) = ctx.stroke_extents()?;
                for j in (t.max(0.) as i32 / TILE)..=(b as i32 / TILE) {
                    for i in (l.max(0.) as i32 / TILE)..=(r as i32 / TILE) {
                        let (x, y) = (i * TILE, j * TILE);
                        if x >= src.width() || y >= src.height() {
                            continue;
                        }
                        if self.tiles.len() >= 64 {
                            self.tiles.clear()
                        }
                        let key = (s.tool, s.strength, x, y);
                        let tile = match self.tiles.entry(key) {
                            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                            std::collections::hash_map::Entry::Vacant(e) => {
                                e.insert(effect(src, x, y, s.tool, s.strength as i32)?)
                            }
                        };
                        ctx.save()?;
                        let path = ctx.copy_path()?;
                        ctx.new_path();
                        ctx.rectangle(x as f64, y as f64, TILE as f64, TILE as f64);
                        ctx.clip();
                        ctx.append_path(&path);
                        ctx.set_source_surface(tile, x as f64, y as f64)?;
                        ctx.stroke_preserve()?;
                        ctx.restore()?;
                    }
                }
            }
            Tool::Crop => unreachable!(),
        }
        Ok(())
    }
    pub fn render(&self, ctx: &Context, src: &ImageSurface) -> Result<(), cairo::Error> {
        ctx.set_source_surface(self.layer.as_ref().unwrap_or(src), 0., 0.)?;
        ctx.paint()?;
        Ok(())
    }
    pub fn snapshot(&self, src: &ImageSurface) -> Result<Snapshot, String> {
        let [x, y, w, h] = self
            .crop
            .unwrap_or([0., 0., src.width() as f64, src.height() as f64]);
        let dst =
            ImageSurface::create(Format::ARgb32, w as i32, h as i32).map_err(|e| e.to_string())?;
        let ctx = Context::new(&dst).map_err(|e| e.to_string())?;
        ctx.translate(-x, -y);
        self.render(&ctx, src).map_err(|e| e.to_string())?;
        drop(ctx);
        Ok(Snapshot {
            pixels: dst.take_data().map_err(|e| e.to_string())?,
            width: w as u32,
            height: h as u32,
        })
    }
}
pub struct Snapshot {
    pixels: cairo::ImageSurfaceDataOwned,
    width: u32,
    height: u32,
}
impl Snapshot {
    pub fn encode(mut self, writer: impl std::io::Write) -> image::ImageResult<()> {
        use image::ImageEncoder;
        // Unpremultiply in the worker, in-place, without another full RGBA allocation.
        for pixel in self.pixels.as_chunks_mut::<4>().0 {
            let [a, r, g, b] = u32::from_ne_bytes(*pixel).to_be_bytes();
            let straight = |v: u8| {
                if a == 0 {
                    0
                } else {
                    ((v as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8
                }
            };
            *pixel = [straight(r), straight(g), straight(b), a];
        }
        image::codecs::png::PngEncoder::new(writer).write_image(
            &self.pixels,
            self.width,
            self.height,
            image::ExtendedColorType::Rgba8,
        )
    }
}
const TILE: i32 = 256;
fn effect(
    src: &ImageSurface,
    x: i32,
    y: i32,
    tool: Tool,
    size: i32,
) -> Result<ImageSurface, cairo::Error> {
    let w = TILE.min(src.width() - x);
    let h = TILE.min(src.height() - y);
    let pad = if tool == Tool::Blur { size * 3 } else { 0 };
    let l = (x - pad).max(0);
    let t = (y - pad).max(0);
    let r = (x + w + pad).min(src.width());
    let b = (y + h + pad).min(src.height());
    let mut data = Vec::with_capacity(((r - l) * (b - t) * 4) as usize);
    let stride = src.stride() as usize;
    src.with_data(|bytes| {
        for row in t..b {
            let pos = row as usize * stride;
            data.extend_from_slice(&bytes[pos + l as usize * 4..pos + r as usize * 4]);
        }
    })
    .map_err(|_| cairo::Error::InvalidStatus)?;
    let img = RgbaImage::from_raw((r - l) as u32, (b - t) as u32, data).unwrap();
    let result = if tool == Tool::Blur {
        let blurred = imageops::fast_blur(&img, size as f32);
        imageops::crop_imm(&blurred, (x - l) as u32, (y - t) as u32, w as u32, h as u32).to_image()
    } else {
        let mut out = img;
        src.with_data(|bytes| {
            for (i, j, pixel) in out.enumerate_pixels_mut() {
                let sample =
                    |v: i32, limit: i32| ((v / size) * size + size / 2).min(limit - 1) as usize;
                let pos = sample(y + j as i32, src.height()) * stride
                    + sample(x + i as i32, src.width()) * 4;
                pixel.0.copy_from_slice(&bytes[pos..pos + 4])
            }
        })
        .map_err(|_| cairo::Error::InvalidStatus)?;
        out
    };
    ImageSurface::create_for_data(result.into_raw(), Format::ARgb32, w, h, w * 4)
}
