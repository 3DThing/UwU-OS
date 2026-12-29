use std::f64::consts::{FRAC_PI_2, PI, TAU};

use gtk::{cairo, glib::translate::ToGlibPtr, pango, prelude::*};

use crate::design::{Color, Design, Id, Network, Node, Paint, PaintKind, Rect, State};

#[link(name = "pangocairo-1.0")]
unsafe extern "C" {
    pub(crate) fn pango_cairo_show_layout(
        cr: *mut cairo::ffi::cairo_t,
        layout: *mut pango::ffi::PangoLayout,
    );
}

fn shape(cr: &cairo::Context, node: &Node, w: f64, h: f64, square: bool, inset: f64) {
    cr.new_path();
    let w = (w - inset * 2.0).max(0.0);
    let h = (h - inset * 2.0).max(0.0);
    if node.kind == "ellipse" && w > 0.0 && h > 0.0 {
        let _ = cr.save();
        cr.translate(inset + w / 2.0, inset + h / 2.0);
        cr.scale(w / 2.0, h / 2.0);
        cr.arc(0.0, 0.0, 1.0, 0.0, TAU);
        let _ = cr.restore();
        cr.close_path();
    } else if let Some(corners) = node.corners.as_ref().filter(|_| !square) {
        let radii = corners
            .radii
            .map(|r| (r - inset).clamp(0.0, w.min(h) / 2.0));
        let [tl, tr, br, bl] = radii;
        for (x, y, radius, start) in [
            (w - tr, tr, tr, -FRAC_PI_2),
            (w - br, h - br, br, 0.0),
            (bl, h - bl, bl, FRAC_PI_2),
            (tl, tl, tl, PI),
        ] {
            cr.arc(x + inset, y + inset, radius, start, start + FRAC_PI_2);
        }
        cr.close_path();
    } else {
        cr.rectangle(inset, inset, w, h);
    }
}

/// A rounded Material state layer inside the interactive bounds.
pub fn highlight_path(cr: &cairo::Context, node: &Node, rect: Rect) {
    cr.new_path();
    let (x, y) = (rect.x + 1.0, rect.y + 1.0);
    let (w, h) = ((rect.w - 2.0).max(0.0), (rect.h - 2.0).max(0.0));
    if w == 0.0 || h == 0.0 {
        return;
    }
    let max_radius = w.min(h) / 2.0;
    let radius = if node.kind == "ellipse" || h <= 46.0 {
        max_radius
    } else {
        node.corners
            .as_ref()
            .map(|c| c.radii.into_iter().fold(0.0, f64::max))
            .unwrap_or(14.0)
            .max(8.0)
            .min(max_radius)
    };
    for (cx, cy, start) in [
        (x + w - radius, y + radius, -FRAC_PI_2),
        (x + w - radius, y + h - radius, 0.0),
        (x + radius, y + h - radius, FRAC_PI_2),
        (x + radius, y + radius, PI),
    ] {
        cr.arc(cx, cy, radius, start, start + FRAC_PI_2);
    }
    cr.close_path();
}

/// Passive caption in the existing scene: no pointer-intercepting surface.
pub fn sidebar_caption(
    cr: &cairo::Context,
    widget: &gtk::DrawingArea,
    anchor: Rect,
    view: Rect,
    sidebar_edge: f64,
    text: &str,
    palette: uwu_preferences::ContextPalette,
) {
    let x = sidebar_edge + 8.0;
    let available = (view.x + view.w - x - 8.0).min(300.0);
    if available < 24.0 || anchor.y + anchor.h < view.y || anchor.y > view.y + view.h {
        return;
    }
    let layout = widget.create_pango_layout(Some(text));
    let mut font = pango::FontDescription::new();
    font.set_family("Noto Sans");
    font.set_absolute_size(13.0 * f64::from(pango::SCALE));
    layout.set_font_description(Some(&font));
    layout.set_single_paragraph_mode(true);
    layout.set_ellipsize(pango::EllipsizeMode::End);
    let (natural, _) = layout.pixel_size();
    let w = (f64::from(natural) + 24.0).min(available);
    layout.set_width(((w - 24.0).max(1.0) * f64::from(pango::SCALE)) as i32);
    let (_, text_height) = layout.pixel_size();
    let h = (f64::from(text_height) + 16.0).max(32.0);
    let y = (anchor.y + (anchor.h - h) / 2.0)
        .max(view.y + 4.0)
        .min((view.y + view.h - h - 4.0).max(view.y + 4.0));
    let radius = 9.0_f64.min(w / 2.0).min(h / 2.0);
    let _ = cr.save();
    cr.new_path();
    for (cx, cy, start) in [
        (x + w - radius, y + radius, -FRAC_PI_2),
        (x + w - radius, y + h - radius, 0.0),
        (x + radius, y + h - radius, FRAC_PI_2),
        (x + radius, y + radius, PI),
    ] {
        cr.arc(cx, cy, radius, start, start + FRAC_PI_2);
    }
    cr.close_path();
    let [r, g, b] = palette.surface.map(|c| f64::from(c) / 255.0);
    cr.set_source_rgb(r, g, b);
    let _ = cr.fill_preserve();
    let [r, g, b] = palette.divider.map(|c| f64::from(c) / 255.0);
    cr.set_source_rgb(r, g, b);
    cr.set_line_width(1.0);
    let _ = cr.stroke();
    let [r, g, b] = palette.text.map(|c| f64::from(c) / 255.0);
    cr.set_source_rgb(r, g, b);
    cr.move_to(x + 12.0, y + (h - f64::from(text_height)) / 2.0);
    unsafe { pango_cairo_show_layout(cr.to_raw_none(), layout.to_glib_none().0) };
    let _ = cr.restore();
}

fn vector(cr: &cairo::Context, network: &Network, fill: bool) {
    cr.new_path();
    let mut previous = None;
    let mut start = None;
    let mut append = |index: usize| {
        let Some(segment) = network.segments.get(index) else {
            return;
        };
        let (Some(a), Some(b)) = (
            network.vertices.get(segment.a),
            network.vertices.get(segment.b),
        ) else {
            return;
        };
        if previous != Some(segment.a) {
            cr.move_to(a.x, a.y);
            start = Some(segment.a);
        }
        if segment.ta == [0.0; 2] && segment.tb == [0.0; 2] {
            cr.line_to(b.x, b.y);
        } else {
            cr.curve_to(
                a.x + segment.ta[0],
                a.y + segment.ta[1],
                b.x + segment.tb[0],
                b.y + segment.tb[1],
                b.x,
                b.y,
            );
        }
        previous = Some(segment.b);
        if start == previous {
            cr.close_path();
            previous = None;
        }
    };
    if fill && !network.regions.is_empty() {
        for region in &network.regions {
            cr.set_fill_rule(if region.winding == "evenOdd" {
                cairo::FillRule::EvenOdd
            } else {
                cairo::FillRule::Winding
            });
            for contour in &region.loops {
                cr.new_sub_path();
                for &index in contour {
                    append(index);
                }
                cr.close_path();
            }
        }
    } else {
        for index in 0..network.segments.len() {
            append(index);
        }
    }
}

fn paint(
    cr: &cairo::Context,
    design: &Design,
    paint: &Paint,
    w: f64,
    h: f64,
    palette: Option<&crate::design::PaletteMap>,
) -> bool {
    let themed = |color: Color| palette.map_or(color, |palette| palette.map(color));
    if !paint.visible {
        return false;
    }
    match &paint.kind {
        PaintKind::Solid { color } => themed(*color).apply(cr, paint.opacity),
        PaintKind::Gradient { from, to, stops } => {
            let gradient =
                cairo::LinearGradient::new(from[0] * w, from[1] * h, to[0] * w, to[1] * h);
            for stop in stops {
                let c = themed(stop.color);
                gradient.add_color_stop_rgba(stop.position, c.r, c.g, c.b, c.a * paint.opacity);
            }
            return cr.set_source(gradient).is_ok();
        }
        PaintKind::Image { image, scale_mode } => {
            let Some(pixbuf) = design.images.get(image) else {
                return false;
            };
            let (iw, ih) = (f64::from(pixbuf.width()), f64::from(pixbuf.height()));
            let (sx, sy) = (w / iw, h / ih);
            let scale = if scale_mode == "fit" {
                sx.min(sy)
            } else {
                sx.max(sy)
            };
            if scale <= 0.0 {
                return false;
            }
            let _ = cr.save();
            cr.clip_preserve();
            cr.translate((w - iw * scale) / 2.0, (h - ih * scale) / 2.0);
            cr.scale(scale, scale);
            cr.set_source_pixbuf(pixbuf, 0.0, 0.0);
            let _ = cr.paint_with_alpha(paint.opacity);
            let _ = cr.restore();
            return false;
        }
        PaintKind::Unknown => return false,
    }
    true
}

pub struct Scene<'a> {
    pub design: &'a Design,
    pub state: &'a State,
    pub widget: &'a gtk::DrawingArea,
    pub cr: &'a cairo::Context,
    pub square: bool,
    pub front: &'a [Id],
}

impl Scene<'_> {
    pub fn draw(&self, id: Id, root: bool) {
        self.draw_node(id, root, self.state.palette.as_ref());
    }

    fn draw_node(&self, id: Id, root: bool, palette: Option<&crate::design::PaletteMap>) {
        let palette = if self.state.artwork.contains(&id) {
            None
        } else {
            palette
        };
        let cr = self.cr;
        let node = &self.design.nodes[&id];
        if !self.design.visible(self.state, id) {
            return;
        }
        let rect = self.design.rect(self.state, node);
        let (w, h) = (rect.w.max(0.0), rect.h.max(0.0));
        let _ = cr.save();
        if !root {
            let [xx, yx, xy, yy, _, _] = node.transform;
            cr.transform(cairo::Matrix::new(xx, yx, xy, yy, rect.x, rect.y));
        }
        let square = self.square && (root || self.front.first() == Some(&id));
        let surface = self.state.surfaces.get(&id).copied();
        // The frame surrounds the visible viewport, while children scroll in canvas coordinates.
        let outline = |inset| {
            let view = self.state.viewport;
            if root
                && matches!(surface, Some(crate::dashboard::Surface::Window))
                && view.w > 0.
                && view.h > 0.
            {
                let _ = cr.save();
                cr.translate(view.x, view.y);
                shape(cr, node, view.w, view.h, square, inset);
                let _ = cr.restore();
            } else {
                shape(cr, node, w, h, square, inset);
            }
        };
        if node.kind == "text" {
            self.text(id, node, w, h, palette);
        } else {
            if let Some(network) = &node.network {
                vector(cr, network, true);
            } else {
                outline(0.0);
            }
            let bound_color = self
                .design
                .value(self.state, node, "fill")
                .and_then(|value| Color::deserialize(value).ok());
            if let (Some(role), Some(p)) = (surface, palette) {
                crate::dashboard::fill(cr, role, p);
            } else if let Some(color) = bound_color {
                palette.map_or(color, |p| p.map(color)).apply(cr, 1.0);
                let _ = cr.fill_preserve();
            } else {
                for fill in &node.fills {
                    if paint(cr, self.design, fill, w, h, palette) {
                        let _ = cr.fill_preserve();
                    }
                }
            }
            if node.clip || matches!(surface, Some(crate::dashboard::Surface::Window)) {
                cr.clip_preserve();
            }
            cr.new_path();
            let front = if root { self.front } else { &[] };
            for &child in node
                .children
                .iter()
                .filter(|child| !front.contains(child))
                .chain(front)
            {
                if front.first() == Some(&child) {
                    self.state.gallery.draw(self, id);
                }
                self.draw_node(child, false, palette);
            }
            if node.strokes.is_empty() || (surface.is_some() && !root) {
                let _ = cr.restore();
                return;
            }
            let stroke = node.stroke.as_ref();
            let weight = stroke.map_or(1.0, |s| s.weight);
            if let Some(network) = &node.network {
                vector(cr, network, false);
            } else if node.kind == "line" {
                cr.move_to(0.0, 0.0);
                cr.line_to(w, h);
            } else {
                let inset = if root || stroke.is_some_and(|s| s.align == "inside") {
                    weight / 2.0
                } else {
                    0.0
                };
                outline(inset);
            }
            cr.set_line_width(weight);
            if let Some(stroke) = stroke {
                cr.set_line_cap(match stroke.cap_start.as_str() {
                    "round" => cairo::LineCap::Round,
                    "square" => cairo::LineCap::Square,
                    _ => cairo::LineCap::Butt,
                });
                cr.set_line_join(match stroke.join.as_str() {
                    "round" => cairo::LineJoin::Round,
                    "bevel" => cairo::LineJoin::Bevel,
                    _ => cairo::LineJoin::Miter,
                });
                cr.set_dash(&stroke.dashes, 0.0);
            }
            for stroke in &node.strokes {
                if paint(cr, self.design, stroke, w, h, palette) {
                    let _ = cr.stroke_preserve();
                }
            }
            cr.new_path();
        }
        let _ = cr.restore();
    }

    fn text(
        &self,
        id: Id,
        node: &Node,
        w: f64,
        h: f64,
        palette: Option<&crate::design::PaletteMap>,
    ) {
        let Some(style) = &node.style else { return };
        let label = self.design.label(self.state, id);
        let layout = self.widget.create_pango_layout(Some(label));
        let mut font = pango::FontDescription::new();
        let window = palette.map(|p| &p.window);
        font.set_family(
            window
                .and_then(|w| w.font.as_deref())
                .unwrap_or(&style.font_family),
        );
        let size = window
            .and_then(|w| w.size)
            .map_or(style.font_size, |n| style.font_size * f64::from(n) / 14.);
        font.set_absolute_size(size * f64::from(pango::SCALE));
        font.set_weight(match style.font_style.as_str() {
            "Bold" => pango::Weight::Bold,
            "Semi Bold" | "SemiBold" => pango::Weight::Semibold,
            "Medium" => pango::Weight::Medium,
            "Light" => pango::Weight::Light,
            _ => pango::Weight::Normal,
        });
        if let Some(weight) = window.and_then(|w| w.weight) {
            font.set_weight(match weight {
                0..=349 => pango::Weight::Light,
                350..=449 => pango::Weight::Normal,
                450..=549 => pango::Weight::Medium,
                550..=649 => pango::Weight::Semibold,
                650..=749 => pango::Weight::Bold,
                _ => pango::Weight::Heavy,
            });
        }
        if style.font_style.contains("Italic") {
            font.set_style(pango::Style::Italic);
        }
        layout.set_font_description(Some(&font));
        layout.set_alignment(match node.align_h.as_deref() {
            Some("center") => pango::Alignment::Center,
            Some("right") => pango::Alignment::Right,
            _ => pango::Alignment::Left,
        });
        layout.set_width((w * f64::from(pango::SCALE)).round() as i32);
        layout.set_wrap(pango::WrapMode::WordChar);
        layout.set_height((h * f64::from(pango::SCALE)).round() as i32);
        layout.set_ellipsize(pango::EllipsizeMode::End);
        let attrs = pango::AttrList::new();
        if let Some(value) = style.letter_spacing["value"].as_f64().filter(|v| *v != 0.0) {
            let px = if style.letter_spacing["unit"] == "percent" {
                style.font_size * value / 100.0
            } else {
                value
            };
            attrs.insert(pango::AttrInt::new_letter_spacing(
                (px * f64::from(pango::SCALE)) as i32,
            ));
        }
        if let Some(value) = style.line_height["value"].as_f64().filter(|v| *v > 0.0) {
            let factor = if style.line_height["unit"] == "percent" {
                value / 100.0
            } else {
                value / style.font_size
            };
            layout.set_spacing(((factor - 1.0) * style.font_size * f64::from(pango::SCALE)) as i32);
        }
        layout.set_attributes(Some(&attrs));
        let cr = self.cr;
        for fill in &node.fills {
            if paint(cr, self.design, fill, w, h, palette) {
                cr.move_to(0.0, 0.0);
                // Both pointers belong to live Rust wrappers for the duration of this call.
                unsafe { pango_cairo_show_layout(cr.to_raw_none(), layout.to_glib_none().0) };
            }
        }
    }
}

use serde::Deserialize;

pub fn overlay_rect(view: Rect, overlay: &Node) -> Rect {
    Rect {
        x: view.x + (view.w - overlay.width).max(0.0) / 2.0,
        y: view.y + (view.h - overlay.height).max(0.0) / 2.0,
        w: overlay.width,
        h: overlay.height,
    }
}
