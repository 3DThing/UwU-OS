use super::*;
use gtk::cairo::{self, Context};
use serde::Deserialize;
use std::{collections::HashMap, path::Path};
use uwu_gtk_shortcuts::viewer::*;
#[derive(Deserialize)]
pub struct Design {
    pub minimum_size: [i32; 2],
    pub resize_edge: f64,
    pub padding: f64,
    pub rotation_speed: f64,
    pub zoom_step: f64,
    pub zoom_limits: [f64; 2],
    font: String,
    theme_mix: HashMap<String, (String, String, u16)>,
    colors: HashMap<String, String>,
    #[serde(skip)]
    pub palette: HashMap<String, Color>,
    #[serde(flatten)]
    pub panels: HashMap<String, Vec<Item>>,
}
impl Design {
    pub fn load(theme: Option<&Path>) -> Result<Self, String> {
        let path = std::env::var_os("UWU_MESH_CONFIG")
            .map(PathBuf::from)
            .or_else(|| {
                [
                    theme
                        .and_then(Path::parent)
                        .unwrap_or(Path::new("/usr/share/uwu-os/Design/PinkPie"))
                        .join("mesh.json"),
                    PathBuf::from("/usr/share/uwu-os/Design/PinkPie/mesh.json"),
                    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Design/PinkPie/mesh.json"),
                ]
                .into_iter()
                .find(|p| p.exists())
            });
        let text = match path {
            Some(p) => std::fs::read_to_string(p).map_err(|e| e.to_string())?,
            None => include_str!("../../../../Design/PinkPie/mesh.json").into(),
        };
        Self::parse(&text, theme)
    }
    pub fn parse(text: &str, theme: Option<&Path>) -> Result<Self, String> {
        let mut d: Self = serde_json::from_str(text).map_err(|e| e.to_string())?;
        for (k, v) in &d.colors {
            d.palette.insert(k.clone(), parse(v).ok_or(k)?);
        }
        if d.theme_mix.values().any(|v| v.2 > 100)
            || d.rotation_speed <= 0.
            || d.resize_edge < 0.
            || d.padding < 0.
            || d.zoom_step <= 1.
            || d.zoom_limits[0] <= 0.
            || d.zoom_limits[0] > d.zoom_limits[1]
            || d.minimum_size.iter().any(|v| *v <= 0)
        {
            return Err("Параметры темы".into());
        }
        apply_theme(theme, &d.theme_mix, &mut d.palette)?;
        for k in ["canvas", "selected", "border"] {
            if !d.palette.contains_key(k) {
                return Err(k.into());
            }
        }
        for k in ["viewer", "file", "view", "info", "clips"] {
            let p = d.panels.get(k).ok_or(k)?;
            if p.is_empty()
                || p[0].rect[2].min(p[0].rect[3]) <= 0.
                || k == "clips" && (p.len() != 3 || p[1].rect[3] < 1.)
                || k == "viewer" && !p.iter().any(|i| i.action == "canvas")
            {
                return Err(k.into());
            }
            for i in p {
                for color in [&i.fill, &i.stroke] {
                    if !color.is_empty() && !d.palette.contains_key(color) {
                        return Err(color.clone());
                    }
                }
            }
        }
        Ok(d)
    }
}
pub type Point = (f64, f64);
pub fn contains([x, y, w, h]: Rect, (u, v): Point) -> bool {
    u >= x && v >= y && u < x + w && v < y + h
}
impl State {
    pub fn layout(&self) -> (f64, f64, f64) {
        let [_, _, w, h] = self.design.panels["viewer"][0].rect;
        let scale = (self.size.0 / w).min(1.).min(self.size.1 / (h / 2.));
        (scale, self.size.0 / scale - w, self.size.1 / scale - h)
    }
    pub fn control(&self, key: &str) -> Rect {
        let (_, dx, dy) = self.layout();
        self.design.panels["viewer"]
            .iter()
            .find(|i| i.action == key)
            .map(|i| i.place(dx, dy))
            .unwrap_or_default()
    }
    pub fn canvas(&self) -> Rect {
        let s = self.layout().0;
        self.control("canvas").map(|v| v * s)
    }
    pub fn count(&self) -> usize {
        self.model.as_ref().map_or(0, |m| m.clips.len())
    }
    fn visible(&self, i: &Item) -> bool {
        match i.when.as_str() {
            "empty" => self.model.is_none() || !self.message.is_empty(),
            "animated" => self.count() > 0,
            "normal" => !self.maximized,
            "maximized" => self.maximized,
            "fit" => self.cam.zoom == 1. && self.cam.x == 0. && self.cam.y == 0.,
            "actual" => self.cam.zoom == 1. && (self.cam.x != 0. || self.cam.y != 0.),
            "half" => self.cam.zoom == 0.5,
            "three_quarters" => self.cam.zoom == 0.75,
            _ => true,
        }
    }
    pub fn rows(&self) -> usize {
        let p = &self.design.panels["clips"];
        self.count()
            .min(((self.control("canvas")[3] - 2. * p[1].rect[1]) / p[1].rect[3]).max(1.) as usize)
    }
    fn popup_rect(&self) -> Rect {
        let scale = self.layout().0;
        let (w, h) = (self.size.0 / scale, self.size.1 / scale);
        let [_, _, a, mut b] = self.design.panels[&self.popup][0].rect;
        let [x, y, width, height] = self.control(&self.popup);
        match self.popup.as_str() {
            "info" => [(w - a) / 2., (h - b) / 2., a, b],
            "clips" => {
                b += (self.rows() as f64 - 1.) * self.design.panels["clips"][1].rect[3];
                [x + width - a, y + height, a, b]
            }
            _ => [x, y + height, a, b],
        }
    }
    pub fn hit(&self, (u, v): Point) -> String {
        let (s, dx, dy) = self.layout();
        let p = (u / s, v / s);
        if self.popup.is_empty() {
            for i in self.design.panels["viewer"].iter().rev() {
                if !i.action.is_empty() && self.visible(i) && contains(i.place(dx, dy), p) {
                    return i.action.clone();
                }
            }
        } else {
            let [x, y, _, _] = self.popup_rect();
            let q = (p.0 - x, p.1 - y);
            let items = &self.design.panels[&self.popup];
            if self.popup == "clips" {
                let [a, b, w, h] = items[1].rect;
                if contains([a, b, w, h * self.rows() as f64], q) {
                    return format!("clip{}", self.offset + ((q.1 - b) / h) as usize);
                }
            } else {
                for i in items {
                    if !i.action.is_empty() && contains(i.rect, q) {
                        return i.action.clone();
                    }
                }
            }
            return "dismiss".into();
        }
        String::new()
    }
    fn label(&self, i: &Item, row: usize) -> String {
        if i.when == "empty" && !self.message.is_empty() {
            return self.message.clone();
        }
        let format = || {
            self.path
                .extension()
                .unwrap_or_default()
                .to_string_lossy()
                .to_uppercase()
        };
        let m = self.model.as_ref();
        match i.text.as_str() {
            "$name" => self
                .path
                .file_name()
                .map_or("UwU Viewer".into(), |n| n.to_string_lossy().into_owned()),
            "$meta" => m.map_or_else(String::new, |m| {
                format!("{}   ·   {} треуг.", format(), m.triangles)
            }),
            "$zoom" => format!("{}%", (self.cam.zoom * 100.).round()),
            "$size" => m.map(|m| m.triangles.to_string()).unwrap_or_default(),
            "$format" => format(),
            "$assets" => m
                .map(|m| format!("{} / {}", m.textures, m.clips.len()))
                .unwrap_or_default(),
            "$play" => if self.playing { "Ⅱ" } else { "▶" }.into(),
            "$clip" | "$title" => m
                .and_then(|m| {
                    m.clips.get(if i.text == "$clip" {
                        self.cam.clip as usize
                    } else {
                        row
                    })
                })
                .cloned()
                .unwrap_or_default(),
            _ => i.text.clone(),
        }
    }
    pub fn draw(&self, c: &Context, area: &gtk::DrawingArea) -> Result<(), cairo::Error> {
        let (s, dx, dy) = self.layout();
        c.scale(s, s);
        let (left, top, right, bottom) = c.clip_extents()?;
        c.set_line_cap(cairo::LineCap::Round);
        c.set_line_join(cairo::LineJoin::Round);
        let root = &self.design.panels["viewer"][0];
        let outer = [0., 0., self.size.0 / s, self.size.1 / s];
        let radius = if self.maximized { 0. } else { root.radius };
        rounded(c, outer, radius);
        c.clip();
        for key in ["viewer", self.popup.as_str()] {
            if key.is_empty() {
                continue;
            }
            let main = key == "viewer";
            let list = key == "clips";
            let items = &self.design.panels[key];
            let panel = if main { outer } else { self.popup_rect() };
            for (idx, i) in items.iter().enumerate() {
                if !self.visible(i)
                    || main && idx == 0
                    || i.action == "canvas" && self.model.is_some() && self.message.is_empty()
                {
                    continue;
                }
                let repeat = if list && idx != 0 { self.rows() } else { 1 };
                for row in 0..repeat {
                    let mut r = if main {
                        i.place(dx, dy)
                    } else if idx == 0 {
                        panel
                    } else {
                        i.rect
                    };
                    if !main && idx != 0 {
                        r[0] += panel[0];
                        r[1] += panel[1] + row as f64 * items[1].rect[3]
                    }
                    // GLArea may invalidate just the viewport on each animation frame.
                    if r[0] + r[2] + i.weight <= left
                        || r[1] + r[3] + i.weight <= top
                        || r[0] - i.weight >= right
                        || r[1] - i.weight >= bottom
                    {
                        continue;
                    }
                    let index = self.offset + row;
                    if !i.text.is_empty() {
                        source(c, self.design.palette[&i.fill]);
                        i.label(c, area, &self.design.font, &self.label(i, index), r);
                        continue;
                    }
                    i.shape(c, r);
                    let selected = if list && idx == 1 {
                        index == self.cam.clip as usize || self.hover == format!("clip{index}")
                    } else {
                        !matches!(i.action.as_str(), "" | "drag" | "canvas")
                            && (self.hover == i.action || self.popup == i.action)
                    };
                    let fill = if selected { "selected" } else { &i.fill };
                    if !fill.is_empty() {
                        source(c, self.design.palette[fill]);
                        c.fill_preserve()?
                    }
                    if !i.stroke.is_empty() {
                        source(c, self.design.palette[&i.stroke]);
                        c.set_line_width(i.weight);
                        c.stroke()?
                    }
                    c.new_path();
                }
            }
        }
        rounded(c, outer, radius);
        source(c, self.design.palette["border"]);
        c.set_line_width(root.weight * 2.);
        c.stroke()
    }
}
