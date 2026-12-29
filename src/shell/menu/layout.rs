use super::{Bounds, Error, Icon};
use serde::Deserialize;
use std::{
    fmt::Write,
    path::Path,
    sync::{Arc, OnceLock},
};

#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    version: u8,
    pub size: (i32, i32),
    pub font_family: String,
    pub radius: u16,
    pub border_opacity: f32,
    pub page_size: usize,
    pub focus_radius: u16,
    pub path_width: f32,
    pub focus_width: u8,
    pub hover_opacity: f32,
    pub pressed_opacity: f32,
    pub query: Query,
    pub sidebar: Option<Component>,
    #[serde(default)]
    pub selected_opacity: f32,
    pub home: Component,
    pub heading: Component,
    pub back: Component,
    pub home_search: Component,
    pub search: Component,
    pub clear: Component,
    pub quick_title: Component,
    pub pin: Component,
    pub catalog: Component,
    pub profile: Component,
    pub session: Component,
    pub category: Component,
    pub application: Component,
    pub empty: Component,
    pub show_all: Component,
    pub previous: Component,
    pub next: Component,
    pub page: Component,
    pub power: Component,
    pub message: Component,
    pub confirmation: Component,
    pub cancel: Component,
    pub confirm: Component,
}

#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Query {
    pub bounds: Bounds,
    pub baseline: u16,
    pub size: u16,
}

#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Component {
    pub bounds: Bounds,
    #[serde(default)]
    step: [i32; 2],
    #[serde(default = "one")]
    columns: usize,
    #[serde(default)]
    pub radius: u16,
    #[serde(default)]
    opacity: f32,
    #[serde(default)]
    labels: Vec<Label>,
    #[serde(default)]
    path: String,
    icon: Option<[i32; 3]>,
    artwork: Option<String>,
    pub max_chars: Option<usize>,
}
fn one() -> usize {
    1
}

#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Label {
    x: u16,
    y: u16,
    size: u16,
    weight: u16,
    color: String,
    anchor: String,
}

impl Layout {
    pub fn load<'a>(
        directories: impl Iterator<Item = &'a Path>,
    ) -> Result<Arc<Self>, Box<dyn Error>> {
        for dir in directories {
            match std::fs::read_to_string(dir.join("menu.json")) {
                Ok(data) => return Self::parse(&data),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(err) => return Err(err.into()),
            }
        }
        Ok(Self::builtin())
    }
    pub fn builtin() -> Arc<Self> {
        static DEFAULT: OnceLock<Arc<Layout>> = OnceLock::new();
        DEFAULT
            .get_or_init(|| {
                Self::parse(include_str!("../../../Design/PinkPie/menu.json"))
                    .expect("PinkPie menu.json")
            })
            .clone()
    }
    fn parse(data: &str) -> Result<Arc<Self>, Box<dyn Error>> {
        let l: Self = serde_json::from_str(data)?;
        let (w, h) = l.size;
        if l.version != 1
            || !(1..=32).contains(&l.page_size)
            || !(0.1..=12.0).contains(&l.path_width)
            || !(1..=2048).contains(&w)
            || !(1..=2048).contains(&h)
            || l.font_family.is_empty()
            || l.font_family.contains(['<', '>', '&', '"'])
            || !(1..=8).contains(&l.focus_width)
            || [
                l.selected_opacity,
                l.border_opacity,
                l.hover_opacity,
                l.pressed_opacity,
            ]
            .iter()
            .any(|a| !(0.0..=1.0).contains(a))
        {
            return Err("Invalid menu.json canvas or style".into());
        }
        let [x, y, qw, qh] = l.query.bounds;
        if x < 0
            || y < 0
            || qw <= 0
            || qh <= 0
            || x.saturating_add(qw) > w
            || y.saturating_add(qh) > h
            || l.query.size == 0
            || l.query.size > 128
            || i32::from(l.query.baseline) > qh
        {
            return Err("Invalid menu.json query".into());
        }
        for (c, n) in [
            (&l.home, 1),
            (&l.heading, 1),
            (&l.back, 1),
            (&l.home_search, 1),
            (&l.search, 1),
            (&l.clear, 1),
            (&l.quick_title, 1),
            (&l.pin, super::PINNED.len()),
            (&l.catalog, super::HOME_TILES.len()),
            (&l.profile, 1),
            (&l.session, 1),
            (&l.category, super::CATEGORIES.len()),
            (&l.application, l.page_size),
            (&l.empty, 1),
            (&l.show_all, 1),
            (&l.previous, 1),
            (&l.next, 1),
            (&l.page, 1),
            (&l.power, super::PowerAction::ALL.len()),
            (&l.message, 1),
            (&l.confirmation, 1),
            (&l.cancel, 1),
            (&l.confirm, 1),
        ]
        .into_iter()
        .chain(l.sidebar.iter().map(|c| (c, 1)))
        {
            let [a, b, cw, ch] = c.bounds;
            if c.columns == 0
                || cw <= 0
                || ch <= 0
                || a < 0
                || b < 0
                || a > w
                || b > h
                || cw > w
                || ch > h
                || c.step.iter().any(|s| !(0..=2048).contains(s))
                || !(0.0..=1.0).contains(&c.opacity)
                || c.path.len() > 4096
                || c.path.contains(['<', '>', '&', '"'])
                || c.artwork.as_ref().is_some_and(|s| {
                    !s.chars()
                        .all(|v| v.is_alphanumeric() || matches!(v, '-' | '_'))
                })
                || c.icon.is_some_and(|[x, y, s]| {
                    s <= 0 || x < 0 || y < 0 || x.saturating_add(s) > cw || y.saturating_add(s) > ch
                })
                || c.labels.iter().any(|t| {
                    t.size == 0
                        || t.size > 128
                        || !matches!(t.color.as_str(), "ink" | "muted" | "accent")
                        || !matches!(t.anchor.as_str(), "start" | "middle" | "end")
                })
            {
                return Err(format!("Invalid menu.json component at {a},{b}").into());
            }
            for i in 0..n {
                let [a, b, _, _] = c.at(i);
                if a + cw > w || b + ch > h || (0..i).any(|j| overlap(c.at(i), c.at(j))) {
                    return Err(format!("Invalid menu.json grid at {a},{b}").into());
                }
            }
        }
        let [sx, sy, sw, sh] = l.search.bounds;
        let [cx, cy, ccw, cch] = l.clear.bounds;
        if cx <= sx
            || cx + ccw != sx + sw
            || cy != sy
            || cch != sh
            || x + qw > cx - sx
            || y + qh > sh
            || x + qw > l.home_search.bounds[2]
            || y + qh > l.home_search.bounds[3]
            || overlap(l.cancel.bounds, l.confirm.bounds)
        {
            return Err("Invalid menu.json search or confirmation geometry".into());
        }
        Ok(Arc::new(l))
    }
}
fn overlap([x, y, w, h]: Bounds, [a, b, c, d]: Bounds) -> bool {
    x < a + c && a < x + w && y < b + d && b < y + h
}

impl Component {
    pub fn at(&self, i: usize) -> Bounds {
        let [x, y, w, h] = self.bounds;
        [
            x + self.step[0] * (i % self.columns) as i32,
            y + self.step[1] * (i / self.columns) as i32,
            w,
            h,
        ]
    }
}

pub struct Painter<'a> {
    pub path_width: f32,
    pub svg: String,
    pub icons: Vec<(Icon, i32, i32, i32)>,
    pub ink: &'a str,
    pub muted: &'a str,
    pub accent: &'a str,
}
impl Painter<'_> {
    pub fn draw(&mut self, c: &Component, i: usize, values: &[&str], icon: Option<Icon>) {
        self.draw_with_opacity(c, i, values, icon, c.opacity);
    }
    pub fn draw_with_opacity(
        &mut self,
        c: &Component,
        i: usize,
        values: &[&str],
        icon: Option<Icon>,
        opacity: f32,
    ) {
        let [x, y, w, h] = c.at(i);
        let svg = &mut self.svg;
        let id = svg.len();
        write!(svg,r##"<g transform="translate({x} {y})"><rect width="{w}" height="{h}" rx="{}" fill="{}" fill-opacity="{}"/><clipPath id="c{id}"><rect width="{w}" height="{h}"/></clipPath><g clip-path="url(#c{id})">"##,c.radius,self.accent,opacity).unwrap();
        if !c.path.is_empty() {
            let stroke_width = self.path_width;
            write!(svg,r#"<path d="{}" fill="none" stroke="{}" stroke-width="{stroke_width}" stroke-linecap="round" stroke-linejoin="round"/>"#,c.path,self.ink).unwrap();
        }
        for (t, value) in c.labels.iter().zip(values) {
            let color = match t.color.as_str() {
                "muted" => self.muted,
                "accent" => self.accent,
                _ => self.ink,
            };
            write!(svg,r#"<text x="{}" y="{}" font-size="{}" font-weight="{}" text-anchor="{}" fill="{color}">{value}</text>"#,t.x,t.y,t.size,t.weight,t.anchor).unwrap();
        }
        svg.push_str("</g></g>");
        if let Some([a, b, size]) = c.icon
            && let Some(icon) = c.artwork.clone().map(Icon::Installed).or(icon)
        {
            self.icons.push((icon, x + a, y + b, size));
        }
    }
}
