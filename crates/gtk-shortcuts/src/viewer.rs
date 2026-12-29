pub type Rect = [f64; 4];
pub type Color = [u8; 3];
use gtk::{
    cairo::{self, Context},
    glib::translate::*,
    pango,
    prelude::*,
};
use serde::Deserialize;
use std::{collections::HashMap, path::Path};

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Item {
    pub rect: Rect,
    pub anchor: String,
    pub action: String,
    pub when: String,
    pub marker: String,
    pub text: String,
    pub fill: String,
    pub stroke: String,
    pub radius: f64,
    pub weight: f64,
    pub size: f64,
    pub align: String,
    pub font: String,
    pub path: Vec<[f64; 8]>,
}
pub fn parse(s: &str) -> Option<Color> {
    let s = s.trim().trim_start_matches('#');
    if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let [_, r, g, b] = u32::from_str_radix(s, 16).ok()?.to_be_bytes();
    Some([r, g, b])
}
pub fn source(ctx: &Context, c: Color) {
    let [r, g, b] = c.map(|x| x as f64 / 255.);
    ctx.set_source_rgb(r, g, b)
}
pub fn rounded(ctx: &Context, [x, y, w, h]: Rect, r: f64) {
    let r = r.min(w / 2.).min(h / 2.).max(0.);
    if r == 0. {
        ctx.rectangle(x, y, w, h);
        return;
    }
    let q = std::f64::consts::FRAC_PI_2;
    ctx.new_sub_path();
    for (i, (a, b)) in [
        (x + w - r, y + r),
        (x + w - r, y + h - r),
        (x + r, y + h - r),
        (x + r, y + r),
    ]
    .iter()
    .enumerate()
    {
        ctx.arc(*a, *b, r, (i as f64 - 1.) * q, i as f64 * q)
    }
    ctx.close_path()
}
#[link(name = "pangocairo-1.0")]
unsafe extern "C" {
    fn pango_cairo_show_layout(ctx: *mut cairo::ffi::cairo_t, layout: *mut pango::ffi::PangoLayout);
}
impl Item {
    pub fn place(&self, dx: f64, dy: f64) -> Rect {
        let [mut x, mut y, mut w, mut h] = self.rect;
        if self.anchor == "middle_center" {
            y += dy / 2.
        }
        if self.anchor.starts_with("bottom") {
            y += dy
        }
        if self.anchor.ends_with("right") {
            x += dx
        }
        if self.anchor.ends_with("center") {
            x += dx / 2.
        }
        if self.anchor.ends_with("stretch") || self.anchor == "fill" {
            w += dx
        }
        if self.anchor == "fill" {
            h += dy
        }
        [x, y, w, h]
    }
    pub fn label(
        &self,
        ctx: &Context,
        area: &gtk::DrawingArea,
        font: &str,
        text: &str,
        [x, y, w, h]: Rect,
    ) {
        let layout = area.create_pango_layout(Some(text));
        let mut desc = pango::FontDescription::new();
        desc.set_family(font);
        desc.set_absolute_size(self.size * pango::SCALE as f64);
        desc.set_weight(match self.font.as_str() {
            "Bold" => pango::Weight::Bold,
            "Semi Bold" => pango::Weight::Semibold,
            _ => pango::Weight::Normal,
        });
        layout.set_font_description(Some(&desc));
        layout.set_width((w * pango::SCALE as f64) as i32);
        layout.set_ellipsize(pango::EllipsizeMode::Middle);
        layout.set_single_paragraph_mode(true);
        layout.set_alignment(match self.align.as_str() {
            "center" => pango::Alignment::Center,
            "right" => pango::Alignment::Right,
            _ => pango::Alignment::Left,
        });
        ctx.move_to(x, (y + (h - layout.pixel_size().1 as f64) / 2.).round());
        // Borrow both objects for the duration of this synchronous PangoCairo call.
        unsafe { pango_cairo_show_layout(ctx.to_raw_none(), layout.to_glib_none().0) }
    }
    pub fn shape(&self, ctx: &Context, r: Rect) {
        if self.path.is_empty() {
            rounded(ctx, r, self.radius)
        } else {
            for &[x, y, a, b, c, d, u, v] in &self.path {
                ctx.move_to(r[0] + x, r[1] + y);
                ctx.curve_to(r[0] + a, r[1] + b, r[0] + c, r[1] + d, r[0] + u, r[1] + v)
            }
        }
    }
}
pub fn apply_theme(
    path: Option<&Path>,
    mix: &HashMap<String, (String, String, u16)>,
    palette: &mut HashMap<String, Color>,
) -> Result<(), String> {
    if let Some(p) = path {
        let theme = uwu_preferences::read_theme(p).map_err(|e| e.to_string())?;
        let base = uwu_preferences::Theme::builtin();
        if (
            theme.surface,
            theme.on_surface,
            theme.accent,
            theme.panel_surface,
        ) != (
            base.surface,
            base.on_surface,
            base.accent,
            base.panel_surface,
        ) {
            let resolve = |key: &str| match key {
                "surface" => Ok(theme.surface),
                "on_surface" => Ok(theme.on_surface),
                "panel" => Ok(theme.panel_surface.unwrap_or(theme.surface)),
                "accent" => Ok(theme.accent),
                "on_accent" => Ok(theme._on_accent),
                _ => Err(format!("Неизвестная роль темы {key}")),
            };
            for (name, (left, right, t)) in mix {
                let (a, b) = (resolve(left)?, resolve(right)?);
                palette.insert(
                    name.clone(),
                    std::array::from_fn(|i| {
                        ((a[i] as u16 * (100 - t) + b[i] as u16 * t) / 100) as u8
                    }),
                );
            }
        }
    }
    Ok(())
}
