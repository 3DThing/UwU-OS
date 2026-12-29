use crate::edit::*;
use serde::Deserialize;
use std::{collections::HashMap, path::Path};
pub use uwu_gtk_shortcuts::viewer::{Item, parse, rounded, source};
#[derive(Deserialize)]
pub struct Design {
    pub minimum_size: [i32; 2],
    pub resize_edge: f64,
    theme_mix: HashMap<String, (String, String, u16)>,
    pub font: String,
    pub padding: f64,
    pub editor_padding: f64,
    pub zoom_step: f64,
    pub zoom_limits: [f64; 2],
    colors: HashMap<String, String>,
    swatches: [String; 6],
    pub tools: HashMap<Tool, Settings>,
    #[serde(flatten)]
    pub panels: HashMap<String, Vec<Item>>,
    #[serde(skip)]
    pub palette: HashMap<String, Color>,
}
pub fn hex([r, g, b]: Color) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}
pub fn rgb((h, s, v): (f64, f64, f64)) -> Color {
    [5., 3., 1.].map(|n| {
        let k = (n + 6. * h) % 6.;
        ((v - v * s * k.min(4. - k).clamp(0., 1.)) * 255.).round() as u8
    })
}
impl Design {
    pub fn load(path: Option<&Path>) -> Result<Self, String> {
        let local = path.and_then(Path::parent).map(|p| p.join("imager.json"));
        let location = std::env::var_os("UWU_IMAGER_CONFIG")
            .map(std::path::PathBuf::from)
            .or_else(|| local.filter(|p| p.exists()))
            .or_else(|| {
                [
                    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Design/PinkPie/imager.json"),
                    "/usr/share/uwu-os/Design/PinkPie/imager.json".into(),
                ]
                .into_iter()
                .find(|p| p.exists())
            });
        let json = match location {
            Some(p) => std::fs::read_to_string(p).map_err(|e| e.to_string())?,
            None => include_str!("../../../Design/PinkPie/imager.json").to_owned(),
        };
        let mut design = Self::parse(&json)?;
        uwu_gtk_shortcuts::viewer::apply_theme(path, &design.theme_mix, &mut design.palette)?;
        Ok(design)
    }
    pub fn parse(json: &str) -> Result<Self, String> {
        let mut d: Self = serde_json::from_str(json).map_err(|e| e.to_string())?;
        for (name, c) in &d.colors {
            d.palette.insert(
                name.clone(),
                parse(c).ok_or_else(|| format!("Цвет {name}"))?,
            );
        }
        for (i, c) in d.swatches.iter().enumerate() {
            d.palette
                .insert(format!("swatch{i}"), parse(c).ok_or("Цвет пера")?);
        }
        if d.theme_mix.values().any(|(_, _, t)| *t > 100)
            || d.minimum_size.iter().any(|v| *v <= 0)
            || d.resize_edge < 0.
        {
            return Err("Размер окна или палитра".into());
        }
        if !(d.zoom_step > 1.
            && d.zoom_limits[0] > 0.
            && d.zoom_limits[1] >= d.zoom_limits[0]
            && d.padding >= 0.
            && d.editor_padding >= 0.)
            || d.tools.len() != 5
            || d.tools.values().any(|t| {
                !(2..=256).contains(&t.maximum_width)
                    || !(2..=64).contains(&t.maximum_strength)
                    || !(1..=t.maximum_width).contains(&t.width)
                    || !(1..=t.maximum_strength).contains(&t.strength)
            })
        {
            return Err("Параметры инструментов или масштаба".into());
        }
        for key in ["ink", "accent", "selected", "border", "canvas"] {
            if !d.palette.contains_key(key) {
                return Err(key.to_string());
            }
        }
        for name in [
            "viewer", "editor", "file", "view", "info", "options", "palette", "save",
        ] {
            let panel = d.panels.get(name).ok_or(name)?;
            if panel.is_empty()
                || panel[0].rect[2] <= 0.
                || panel[0].rect[3] <= 0.
                || matches!(name, "viewer" | "editor")
                    && !panel.iter().any(|i| i.action == "canvas")
            {
                return Err(name.into());
            }
            for i in panel {
                if (!i.text.is_empty() && (i.fill.is_empty() || i.size <= 0.))
                    || i.rect[2] < 0.
                    || i.rect[3] < 0.
                    || i.action.starts_with("swatch") && !d.palette.contains_key(&i.action)
                    || i.action == "canvas"
                        && (i.fill.is_empty()
                            || i.rect[2].min(i.rect[3]) <= 2. * d.padding.max(d.editor_padding))
                {
                    return Err(format!("Некорректный элемент {name}"));
                }
                for key in [&i.fill, &i.stroke] {
                    if !key.is_empty() && key != "brush" && !d.palette.contains_key(key) {
                        return Err(key.clone());
                    }
                }
            }
        }
        Ok(d)
    }
}
