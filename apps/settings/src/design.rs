use std::{
    collections::{HashMap, HashSet},
    io,
};

use gtk::{cairo, gdk_pixbuf};
use serde::Deserialize;
use serde_json::Value;

const LAYOUT: &[u8] = include_bytes!("../resources/layout.json");
const PREVIEW: &[u8] = include_bytes!("../resources/preview.png");

pub type Id = u32;
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Copy, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn contains(self, x: f64, y: f64) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
}

#[derive(Clone, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Action {
    Navigate {
        dest: Id,
    },
    OpenOverlay {
        dest: Id,
        #[serde(default)]
        close_on_outside: bool,
    },
    SwapOverlay {
        dest: Id,
    },
    CloseOverlay,
    SetVariableMode {
        collection: String,
        mode: String,
    },
    SetVariable {
        variable: String,
        value: Value,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Deserialize)]
pub struct Interaction {
    pub trigger: Trigger,
    pub actions: Vec<Action>,
}

#[derive(Clone, Deserialize)]
pub struct Trigger {
    #[serde(rename = "type")]
    pub kind: String,
}

#[derive(Clone, Copy, Deserialize)]
pub struct Color {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

impl Color {
    pub fn apply(self, cr: &cairo::Context, opacity: f64) {
        cr.set_source_rgba(self.r, self.g, self.b, self.a * opacity);
    }
}

#[derive(Clone, Deserialize)]
pub struct Stop {
    pub position: f64,
    pub color: Color,
}

#[derive(Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PaintKind {
    Solid {
        color: Color,
    },
    Gradient {
        from: [f64; 2],
        to: [f64; 2],
        stops: Vec<Stop>,
    },
    Image {
        image: String,
        scale_mode: String,
    },
    #[serde(other)]
    Unknown,
}

fn yes() -> bool {
    true
}
fn one() -> f64 {
    1.0
}
fn identity() -> [f64; 6] {
    [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]
}

#[derive(Clone, Deserialize)]
pub struct Paint {
    #[serde(flatten)]
    pub kind: PaintKind,
    #[serde(default = "yes")]
    pub visible: bool,
    #[serde(default = "one")]
    pub opacity: f64,
}

#[derive(Clone, Deserialize)]
pub struct Corners {
    pub radii: [f64; 4],
}

#[derive(Clone, Deserialize)]
pub struct Stroke {
    pub weight: f64,
    pub align: String,
    pub cap_start: String,
    pub join: String,
    #[serde(default)]
    pub dashes: Vec<f64>,
}

#[derive(Clone, Deserialize)]
pub struct Vertex {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Deserialize)]
pub struct Segment {
    pub a: usize,
    pub b: usize,
    pub ta: [f64; 2],
    pub tb: [f64; 2],
}

#[derive(Clone, Deserialize)]
pub struct Region {
    pub loops: Vec<Vec<usize>>,
    pub winding: String,
}

#[derive(Clone, Deserialize)]
pub struct Network {
    pub vertices: Vec<Vertex>,
    pub segments: Vec<Segment>,
    pub regions: Vec<Region>,
}

#[derive(Clone, Deserialize)]
pub struct Style {
    pub font_family: String,
    pub font_style: String,
    pub font_size: f64,
    pub line_height: Value,
    pub letter_spacing: Value,
}

#[derive(Clone, Deserialize)]
pub struct Node {
    pub id: Id,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub width: f64,
    pub height: f64,
    #[serde(default = "identity")]
    pub transform: [f64; 6],
    #[serde(default = "yes")]
    pub visible: bool,
    #[serde(default)]
    pub clip: bool,
    #[serde(default)]
    pub children: Vec<Id>,
    #[serde(default)]
    pub bound: HashMap<String, String>,
    #[serde(default)]
    pub interactions: Vec<Interaction>,
    #[serde(default)]
    pub fills: Vec<Paint>,
    #[serde(default)]
    pub strokes: Vec<Paint>,
    pub stroke: Option<Stroke>,
    pub corners: Option<Corners>,
    pub network: Option<Network>,
    pub characters: Option<String>,
    pub style: Option<Style>,
    pub align_h: Option<String>,
}

#[derive(Deserialize)]
struct Variable {
    id: String,
    collection: String,
    values: HashMap<String, VariableValue>,
}

#[derive(Deserialize)]
struct VariableValue {
    value: Value,
}

#[derive(Deserialize)]
struct Mode {
    id: String,
}

#[derive(Deserialize)]
struct Collection {
    id: String,
    modes: Vec<Mode>,
}

#[derive(Deserialize)]
struct Variables {
    collections: Vec<Collection>,
    variables: Vec<Variable>,
}

#[derive(Deserialize)]
struct Document<'a> {
    format: String,
    version: u32,
    pages: Vec<Id>,
    #[serde(borrow)]
    nodes: HashMap<&'a str, &'a serde_json::value::RawValue>,
    variables: Variables,
}

#[derive(Default)]
pub struct State {
    pub viewport: Rect,
    pub gallery: crate::gallery::Gallery,
    pub modes: HashMap<String, String>,
    pub values: HashMap<String, Value>,
    pub labels: HashMap<Id, String>,
    pub hidden: HashSet<Id>,
    pub sidebar_hidden: HashSet<Id>,
    pub widths: HashMap<Id, f64>,
    pub heights: HashMap<Id, f64>,
    pub vertical: HashMap<Id, f64>,
    pub positions: HashMap<Id, f64>,
    pub reflow: HashMap<Id, Rect>,
    pub palette: Option<PaletteMap>,
    pub surfaces: HashMap<Id, crate::dashboard::Surface>,
    pub artwork: HashSet<Id>,
}

/// Maps the prototype's palette to semantic theme roles without mutating art or geometry.
pub struct PaletteMap {
    pub(crate) window: uwu_preferences::WindowStyle,
    from: [[u8; 3]; 12],
    pub(crate) to: [[u8; 3]; 12],
}
impl PaletteMap {
    pub fn new(theme: &uwu_preferences::Theme) -> Self {
        Self {
            window: theme.window.clone().unwrap_or_default(),
            from: uwu_preferences::Theme::builtin().ui_roles(),
            to: theme.ui_roles(),
        }
    }
    pub fn map(&self, color: Color) -> Color {
        if self.from == self.to {
            return color;
        }
        let rgb = [color.r, color.g, color.b].map(|v| v.clamp(0.0, 1.0) * 255.0);
        let mut weights = [0.0; 12];
        for (i, anchor) in self.from.iter().enumerate() {
            let distance: f64 = (0..3)
                .map(|k| (rgb[k] - f64::from(anchor[k])).powi(2))
                .sum();
            if distance < 0.5 {
                let [r, g, b] = self.to[i].map(|v| f64::from(v) / 255.0);
                return Color {
                    r,
                    g,
                    b,
                    a: color.a,
                };
            }
            weights[i] = 1.0 / (distance * distance);
        }
        let sum: f64 = weights.iter().sum();
        let mapped: [f64; 3] = std::array::from_fn(|k| {
            (0..12)
                .map(|i| weights[i] * f64::from(self.to[i][k]))
                .sum::<f64>()
                / (sum * 255.0)
        });
        Color {
            r: mapped[0],
            g: mapped[1],
            b: mapped[2],
            a: color.a,
        }
    }
}

pub struct Design {
    pub title: String,
    pub nodes: HashMap<Id, Node>,
    pub images: HashMap<String, gdk_pixbuf::Pixbuf>,
    pub frames: Vec<Id>,
    variables: HashMap<String, Variable>,
    defaults: HashMap<String, String>,
}

fn visit(
    id: Id,
    raw: &mut HashMap<&str, &serde_json::value::RawValue>,
    nodes: &mut HashMap<Id, Node>,
    depth: usize,
) -> Result<()> {
    if depth > 64 {
        return Err(io::Error::other("settings resource nesting limit exceeded").into());
    }
    let value = raw.remove(id.to_string().as_str()).ok_or_else(|| {
        io::Error::other(format!("Missing or repeated settings resource layer {id}"))
    })?;
    let node: Node = serde_json::from_str(value.get())
        .map_err(|error| io::Error::other(format!("settings resource layer {id}: {error}")))?;
    for &child in &node.children {
        visit(child, raw, nodes, depth + 1)?;
    }
    nodes.insert(id, node);
    Ok(())
}

impl Design {
    pub fn load(page: Id, overview: Id) -> Result<Self> {
        Self::load_internal(page, overview, true)
    }

    #[cfg(test)]
    pub(crate) fn load_structure(page: Id, overview: Id) -> Result<Self> {
        Self::load_internal(page, overview, false)
    }

    fn load_internal(page: Id, overview: Id, load_images: bool) -> Result<Self> {
        let mut document: Document<'_> = serde_json::from_slice(LAYOUT)?;
        if document.format != "uwu-settings"
            || document.version != 1
            || !document.pages.contains(&page)
        {
            return Err(io::Error::other(
                "Unsupported settings resource document or missing settings page",
            )
            .into());
        }
        let mut nodes = HashMap::new();
        visit(page, &mut document.nodes, &mut nodes, 0)?;
        let frames = nodes[&page].children.clone();
        if !frames.contains(&overview)
            || nodes[&overview].width <= 0.0
            || nodes[&overview].height <= 0.0
        {
            return Err(io::Error::other("Invalid settings overview frame").into());
        }
        let mut images = HashMap::new();
        for paint in nodes
            .values()
            .flat_map(|node| &node.fills)
            .filter(|_| load_images)
        {
            let PaintKind::Image { image, .. } = &paint.kind else {
                continue;
            };
            if images.contains_key(image) {
                continue;
            }
            if image != "preview" {
                return Err(io::Error::other(format!("Unknown settings image {image}")).into());
            }
            let stream =
                gio::MemoryInputStream::from_bytes(&gtk::glib::Bytes::from_static(PREVIEW));
            let pixbuf = gdk_pixbuf::Pixbuf::from_stream(&stream, gio::Cancellable::NONE)?;
            images.insert(image.clone(), pixbuf);
        }
        Ok(Self {
            title: nodes[&page].name.clone(),
            nodes,
            frames,
            images,
            variables: document
                .variables
                .variables
                .into_iter()
                .map(|v| (v.id.clone(), v))
                .collect(),
            defaults: document
                .variables
                .collections
                .into_iter()
                .filter_map(|c| Some((c.id, c.modes.into_iter().next()?.id)))
                .collect(),
        })
    }

    pub fn value<'a>(&'a self, state: &'a State, node: &Node, key: &str) -> Option<&'a Value> {
        let id = node.bound.get(key)?;
        if let Some(value) = state.values.get(id) {
            return Some(value);
        }
        let variable = self.variables.get(id)?;
        let mode = state
            .modes
            .get(&variable.collection)
            .or_else(|| self.defaults.get(&variable.collection))?;
        variable.values.get(mode).map(|value| &value.value)
    }

    pub fn visible(&self, state: &State, id: Id) -> bool {
        !state.hidden.contains(&id)
            && !state.sidebar_hidden.contains(&id)
            && self
                .value(state, &self.nodes[&id], "visible")
                .and_then(Value::as_bool)
                .unwrap_or(self.nodes[&id].visible)
    }

    pub fn rect(&self, state: &State, node: &Node) -> Rect {
        if let Some(rect) = state.reflow.get(&node.id) {
            return *rect;
        }
        let number = |key, fallback| {
            self.value(state, node, key)
                .and_then(Value::as_f64)
                .unwrap_or(fallback)
        };
        Rect {
            x: state
                .positions
                .get(&node.id)
                .copied()
                .unwrap_or_else(|| number("x", node.transform[4])),
            y: state
                .vertical
                .get(&node.id)
                .copied()
                .unwrap_or_else(|| number("y", node.transform[5])),
            w: state
                .widths
                .get(&node.id)
                .copied()
                .unwrap_or_else(|| number("width", node.width)),
            h: state
                .heights
                .get(&node.id)
                .copied()
                .unwrap_or_else(|| number("height", node.height)),
        }
    }

    pub fn label<'a>(&'a self, state: &'a State, id: Id) -> &'a str {
        let node = &self.nodes[&id];
        state
            .labels
            .get(&id)
            .map(String::as_str)
            .or_else(|| {
                self.value(state, node, "characters")
                    .and_then(Value::as_str)
            })
            .or(node.characters.as_deref())
            .unwrap_or("")
    }
}
