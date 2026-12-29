//! Compositor-owned notification cards. Geometry is shared by drawing and input.
use super::svg::{color, text as xml};
use crate::system::notifications::{Center, Entry, Hit, Kind, Notification, Target};
use smithay::{
    backend::renderer::{
        element::{
            Kind as ElementKind,
            texture::{TextureBuffer, TextureRenderElement},
        },
        gles::{GlesRenderer, GlesTexture},
    },
    utils::{Logical, Point, Rectangle},
};
use std::{collections::HashMap, fmt::Write, sync::Arc, time::Instant};
use uwu_preferences::{NotificationLayout, NotificationPalette};
type Rect = Rectangle<i32, Logical>;
type Texture = TextureBuffer<GlesTexture>;

#[derive(Default)]
pub(crate) struct View {
    viewport: Option<Rect>,
    cards: Vec<HitCard>,
}
struct HitCard {
    id: u32,
    revision: u64,
    rect: Rect,
    close: Option<Rect>,
    actions: Vec<(usize, Rect)>,
    closing: bool,
}

impl View {
    pub fn hit(&self, viewport: Rect, position: Point<f64, Logical>) -> Option<Hit> {
        if self.viewport != Some(viewport) {
            return None;
        }
        let local = position - viewport.loc.to_f64();
        self.cards
            .iter()
            .find(|card| card.rect.to_f64().contains(local))
            .map(|card| {
                let target = if card.closing {
                    Target::Body
                } else if card.close.is_some_and(|rect| rect.to_f64().contains(local)) {
                    Target::Close
                } else if let Some((index, _)) = card
                    .actions
                    .iter()
                    .find(|(_, rect)| rect.to_f64().contains(local))
                {
                    Target::Action(*index)
                } else {
                    Target::Body
                };
                Hit {
                    id: card.id,
                    revision: card.revision,
                    target,
                }
            })
    }
}

struct CardLayout {
    height: i32,
    icon: Rect,
    text_x: i32,
    text_width: i32,
    metadata_y: i32,
    title_y: i32,
    body_y: i32,
    title: Vec<String>,
    body: Vec<String>,
    close: Rect,
    actions: Vec<(usize, Rect)>,
}

// Conservative width estimates; SVG clips each column even for unusual fonts.
fn glyph_units(c: char) -> usize {
    if c.is_ascii() {
        if c.is_ascii_whitespace() { 1 } else { 2 }
    } else if ('\u{2e80}'..='\u{9fff}').contains(&c) || c >= '\u{1f000}' {
        4
    } else {
        2
    }
}
fn budget(width: i32, font: i32) -> usize {
    ((width.max(1) * 3 / font.max(1)) as usize).max(1)
}
fn truncate(value: &str, limit: usize) -> String {
    let mut used = 0;
    let mut result = String::new();
    for c in value.chars() {
        let cost = glyph_units(c);
        if used + cost > limit {
            while used + 2 > limit {
                let Some(last) = result.pop() else {
                    break;
                };
                used -= glyph_units(last);
            }
            result.push('…');
            return result;
        }
        result.push(c);
        used += cost;
    }
    result
}
fn wrap(value: &str, width: i32, font: i32, max_lines: usize) -> Vec<String> {
    if value.trim().is_empty() || max_lines == 0 {
        return Vec::new();
    }
    let limit = budget(width, font);
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut used = 0;
    for word in value.split_whitespace() {
        let cost = word.chars().map(glyph_units).sum::<usize>();
        if !line.is_empty() && used + 1 + cost > limit {
            if lines.len() + 1 == max_lines {
                line.push('…');
                lines.push(truncate(&line, limit));
                return lines;
            }
            lines.push(std::mem::take(&mut line));
            used = 0;
        }
        if !line.is_empty() {
            line.push(' ');
            used += 1;
        }
        for c in word.chars() {
            let unit = glyph_units(c);
            if used + unit > limit && !line.is_empty() {
                if lines.len() + 1 == max_lines {
                    line.push('…');
                    lines.push(truncate(&line, limit));
                    return lines;
                }
                lines.push(std::mem::take(&mut line));
                used = 0;
            }
            line.push(c);
            used += unit;
        }
    }
    if !line.is_empty() && lines.len() < max_lines {
        lines.push(line);
    }
    lines
}

// Keep a usable text column on narrow outputs and fit the icon to the
// actual available card height, without changing the configured theme.
fn icon_extent(width: i32, available: i32, l: &NotificationLayout) -> i32 {
    l.icon_size
        .min(width - 2 * l.padding - l.content_gap - l.close_size - 32)
        .min(available - 2 * l.padding)
        .max(0)
}

// Source and destination are independent: Smithay defaults a missing source
// to the requested logical size, which crops larger icon textures.
fn fit_icon(slot: Rect, width: u32, height: u32) -> Option<(Rectangle<f64, Logical>, Rect)> {
    if width == 0 || height == 0 || slot.size.w <= 0 || slot.size.h <= 0 {
        return None;
    }
    let scale =
        (f64::from(slot.size.w) / f64::from(width)).min(f64::from(slot.size.h) / f64::from(height));
    let w = (f64::from(width) * scale).round().max(1.0) as i32;
    let h = (f64::from(height) * scale).round().max(1.0) as i32;
    let dest = Rect::new(
        (
            slot.loc.x + (slot.size.w - w) / 2,
            slot.loc.y + (slot.size.h - h) / 2,
        )
            .into(),
        (w, h).into(),
    );
    let source = Rectangle::new(
        (0.0, 0.0).into(),
        (f64::from(width), f64::from(height)).into(),
    );
    Some((source, dest))
}

fn card_layout(
    data: &Notification,
    width: i32,
    available: i32,
    l: &NotificationLayout,
) -> CardLayout {
    let extent = icon_extent(width, available, l);
    let text_x = l.padding + extent + l.content_gap;
    let text_width = (width - text_x - l.padding).max(1);
    let metadata_y = l.padding + l.metadata_font + 1;
    let title_y = metadata_y + l.content_gap + l.title_font;
    let mut title = wrap(
        &data.summary,
        text_width,
        l.title_font,
        l.max_title_lines as usize,
    );
    let mut body = wrap(
        &data.body,
        text_width,
        l.body_font,
        l.max_body_lines as usize,
    );
    if title.is_empty() {
        title = wrap(&data.app_name, text_width, l.title_font, 1);
    }
    let mut action_indices: Vec<_> = data
        .actions
        .iter()
        .enumerate()
        .filter(|(_, action)| action.key != "default" && !action.label.is_empty())
        .map(|(index, _)| index)
        .collect();
    let columns = if text_width >= l.action_height * 6 {
        2
    } else {
        1
    };
    action_indices.truncate(columns * l.max_action_rows as usize);
    let body_baseline = |title: &[String]| {
        title_y
            + title.len().saturating_sub(1) as i32 * (l.title_font + 4)
            + l.body_font
            + l.content_gap
            + 2
    };
    let dimensions = |title: &[String], body: &[String], actions: &[usize]| {
        let body_y = body_baseline(title);
        let end = if body.is_empty() {
            title_y + title.len().saturating_sub(1) as i32 * (l.title_font + 4)
        } else {
            body_y + body.len().saturating_sub(1) as i32 * (l.body_font + 5)
        };
        let action_y = (end + l.content_gap * 2).max(l.min_height - l.content_gap);
        let rows = actions.len().div_ceil(columns) as i32;
        let height = if rows == 0 {
            l.min_height.max(end + l.padding + 4)
        } else {
            action_y + rows * l.action_height + (rows - 1) * l.action_gap + l.padding + 4
        };
        (body_y, action_y, height)
    };
    while dimensions(&title, &body, &action_indices).2 > available {
        if body.len() > 1 {
            body.pop();
            if let Some(last) = body.last_mut() {
                last.push('…');
            }
        } else if title.len() > 1 {
            title.pop();
            if let Some(last) = title.last_mut() {
                last.push('…');
            }
        } else if action_indices.len() > columns {
            action_indices.truncate(columns);
        } else if !body.is_empty() {
            body.clear();
        } else if !action_indices.is_empty() {
            action_indices.clear();
        } else {
            break;
        }
    }
    let (body_y, action_y, height) = dimensions(&title, &body, &action_indices);
    let height = height.min(available).max(1);
    let button_width = ((text_width - (columns as i32 - 1) * l.action_gap) / columns as i32).max(1);
    let actions = action_indices
        .into_iter()
        .enumerate()
        .filter_map(|(slot, index)| {
            let rect = Rect::new(
                (
                    text_x + (slot % columns) as i32 * (button_width + l.action_gap),
                    action_y + (slot / columns) as i32 * (l.action_height + l.action_gap),
                )
                    .into(),
                (button_width, l.action_height).into(),
            );
            (rect.loc.y + rect.size.h <= height).then_some((index, rect))
        })
        .collect();
    let close = Rect::new(
        (width - l.padding - l.close_size, l.padding - 2).into(),
        (l.close_size, l.close_size).into(),
    );
    let extent = extent.min((height - 2 * l.padding).max(0));
    let icon = Rect::new((l.padding, l.padding).into(), (extent, extent).into());
    CardLayout {
        height,
        icon,
        text_x,
        text_width,
        metadata_y,
        title_y,
        body_y,
        title,
        body,
        close,
        actions,
    }
}

fn draw_text(svg: &mut String, x: i32, y: i32, font: i32, weight: &str, color: &str, value: &str) {
    let _ = write!(
        svg,
        r#"<text x="{x}" y="{y}" font-size="{font}" font-weight="{weight}" fill="{color}">{}</text>"#,
        xml(value)
    );
}

fn card_svg(
    entry: &Entry,
    card: &CardLayout,
    width: i32,
    l: &NotificationLayout,
    p: NotificationPalette,
    has_icon: bool,
) -> String {
    let (background, stroke, status) = match entry.data.kind {
        Kind::Normal => (p.surface, p.border, p.accent),
        Kind::Success => (p.surface, p.border, p.success),
        Kind::Warning => (p.warning_surface, p.warning, p.warning),
        Kind::Error => (p.error_surface, p.error, p.error),
    };
    let (surface, border, ink, muted, body, close, action, accent, status) = (
        color(background),
        color(stroke),
        color(p.text),
        color(p.muted),
        color(p.body),
        color(p.close),
        color(p.action),
        color(p.accent),
        color(status),
    );
    let height = card.height + l.shadow_offset;
    let radius = l.radius.min(card.height / 2);
    let mut svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" font-family="{}">
    <rect x="1" y="{}" width="{}" height="{}" rx="{radius}" fill="{accent}" fill-opacity=".14"/>
    <rect x=".5" y=".5" width="{}" height="{}" rx="{radius}" fill="{surface}" stroke="{border}"/>"#,
        xml(&l.font_family),
        l.shadow_offset,
        width - 2,
        card.height - 1,
        width - 1,
        card.height - 1
    );
    let _ = write!(
        svg,
        r#"<defs><clipPath id="content"><rect x="{}" y="0" width="{}" height="{}"/></clipPath></defs>"#,
        card.text_x, card.text_width, card.height
    );
    // No decorative frame or filled square, even for the vector fallback.
    if !has_icon && card.icon.size.w > 0 {
        let x = f64::from(card.icon.loc.x) + f64::from(card.icon.size.w) / 2.0;
        let y = f64::from(card.icon.loc.y) + f64::from(card.icon.size.h) / 2.0;
        let scale = f64::from(card.icon.size.w) / 28.0;
        let icon_path = match entry.data.kind {
            Kind::Success => "M-8 0l5 5 10-10",
            Kind::Warning => "M0 -9l10 17h-20z M0 -3v5 M0 5v1",
            Kind::Error => "M0 -9a9 9 0 1 1 0 18a9 9 0 1 1 0 -18 M-4 -4l8 8m0-8l-8 8",
            Kind::Normal => "M-7 4h14l-2-3v-4a5 5 0 0 0-10 0v4z M-2 7h4",
        };
        let _ = write!(
            svg,
            r#"<g transform="translate({x} {y}) scale({scale})"><path d="{icon_path}" stroke="{status}" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/></g>"#
        );
    }
    let close_x = card.close.loc.x + card.close.size.w / 2;
    let close_y = card.close.loc.y + card.close.size.h / 2;
    if entry.data.dismissible {
        let _ = write!(
            svg,
            r#"<circle cx="{close_x}" cy="{close_y}" r="{}" fill="{close}"/>
        <path d="M{} {}l8 8m0-8l-8 8" stroke="{accent}" stroke-width="1.5" stroke-linecap="round"/>"#,
            l.close_size / 2,
            close_x - 4,
            close_y - 4
        );
    }
    let time_x = card.close.loc.x - l.action_gap;
    let time = chrono::DateTime::<chrono::Local>::from(entry.data.timestamp)
        .format("%H:%M")
        .to_string();
    let app_width = (time_x - card.text_x - l.time_font * 4).max(1);
    let _ = write!(svg, r#"<g clip-path="url(#content)">"#);
    let attribution = if entry.data.media.origin.is_empty() {
        entry.data.app_name.clone()
    } else {
        format!("{} · {}", entry.data.media.origin, entry.data.app_name)
    };
    draw_text(
        &mut svg,
        card.text_x,
        card.metadata_y,
        l.metadata_font,
        "600",
        &muted,
        &truncate(&attribution, budget(app_width, l.metadata_font)),
    );
    let _ = write!(
        svg,
        r#"<text x="{time_x}" y="{}" text-anchor="end" font-size="{}" fill="{muted}">{time}</text>"#,
        card.metadata_y, l.time_font
    );
    for (i, line) in card.title.iter().enumerate() {
        draw_text(
            &mut svg,
            card.text_x,
            card.title_y + i as i32 * (l.title_font + 4),
            l.title_font,
            "700",
            &ink,
            line,
        );
    }
    for (i, line) in card.body.iter().enumerate() {
        draw_text(
            &mut svg,
            card.text_x,
            card.body_y + i as i32 * (l.body_font + 5),
            l.body_font,
            "400",
            &body,
            &truncate(line, budget(card.text_width, l.body_font)),
        );
    }
    for (slot, (index, rect)) in card.actions.iter().enumerate() {
        let fill = if slot == 0 { &action } else { &close };
        let label = truncate(
            &entry.data.actions[*index].label,
            budget(rect.size.w - l.action_gap * 2, l.action_font),
        );
        let _ = write!(
            svg,
            r#"<rect x="{}" y="{}" width="{}" height="{}" rx="{}" fill="{fill}"/>
        <text x="{}" y="{}" text-anchor="middle" font-size="{}" font-weight="600" fill="{ink}">{}</text>"#,
            rect.loc.x,
            rect.loc.y,
            rect.size.w,
            rect.size.h,
            l.action_radius,
            rect.loc.x + rect.size.w / 2,
            rect.loc.y + rect.size.h / 2 + l.action_font / 3,
            l.action_font,
            xml(&label)
        );
    }
    svg.push_str("</g></svg>");
    svg
}

#[derive(Default)]
struct CachedCard {
    layout: Option<(u64, CardLayout)>,
    background: Option<(bool, Texture)>,
    icon: Option<(Arc<image::RgbaImage>, Texture)>,
}

#[derive(Default)]
pub(crate) struct Renderer {
    style: Option<(i32, i32, NotificationLayout, NotificationPalette)>,
    cache: HashMap<u32, CachedCard>,
}

impl Renderer {
    pub fn elements(
        &mut self,
        renderer: &mut GlesRenderer,
        fonts: Arc<resvg::usvg::fontdb::Database>,
        center: &Center,
        (viewport, panel_bottom, dock_top): (Rect, i32, i32),
        layout: &NotificationLayout,
        palette: NotificationPalette,
    ) -> (Vec<TextureRenderElement<GlesTexture>>, View) {
        let width = layout.width.min(viewport.size.w - 2 * layout.margin);
        let top = panel_bottom + layout.gap;
        let available = (viewport.size.h.min(dock_top) - top - layout.margin).max(0);
        // Reserve space for the actual shadow even for a single tall card.
        let card_available = available - layout.shadow_offset;
        if icon_extent(width, card_available, layout) < 16 {
            return (Vec::new(), View::default());
        }
        if self
            .style
            .as_ref()
            .is_none_or(|(w, h, l, p)| (*w, *h, l, *p) != (width, card_available, layout, palette))
        {
            self.cache.clear();
            self.style = Some((width, card_available, layout.clone(), palette));
        }
        let entries = center.fit(available, layout.gap, |data| {
            let cached = self.cache.entry(data.id).or_default();
            if cached
                .layout
                .as_ref()
                .is_none_or(|(rev, _)| *rev != data.revision)
            {
                cached.layout = Some((
                    data.revision,
                    card_layout(data, width, card_available, layout),
                ));
                cached.background = None;
            }
            cached.layout.as_ref().unwrap().1.height + layout.shadow_offset
        });
        self.cache
            .retain(|id, _| entries.iter().any(|entry| entry.data.id == *id));
        let mut view = View {
            viewport: Some(viewport),
            cards: Vec::new(),
        };
        let mut elements = Vec::new();
        let now = Instant::now();
        let options = resvg::usvg::Options {
            fontdb: fonts,
            ..Default::default()
        };
        let mut y = top;
        let x = viewport.size.w - layout.margin - width;
        for entry in entries {
            let cached = self.cache.get_mut(&entry.data.id).unwrap();
            let card = &cached.layout.as_ref().unwrap().1;
            let origin: Point<i32, Logical> = (x, y).into();
            let rect = Rect::new(origin, (width, card.height).into());
            y += card.height + layout.shadow_offset + layout.gap;

            if let Some(image) = entry.icon.as_ref() {
                if cached
                    .icon
                    .as_ref()
                    .is_none_or(|(old, _)| !Arc::ptr_eq(old, image))
                {
                    cached.icon = super::upload_ref(renderer, image)
                        .ok()
                        .map(|texture| (image.clone(), texture));
                }
            } else {
                cached.icon = None;
            }
            let has_icon = cached.icon.is_some();
            if cached
                .background
                .as_ref()
                .is_none_or(|(old, _)| *old != has_icon)
            {
                let svg = card_svg(&entry, card, width, layout, palette, has_icon);
                match super::svg_texture(
                    renderer,
                    &options,
                    width as u32,
                    (card.height + layout.shadow_offset) as u32,
                    &svg,
                ) {
                    Ok(texture) => cached.background = Some((has_icon, texture)),
                    Err(error) => {
                        tracing::warn!(%error, "Notification card rendering failed");
                        continue;
                    }
                }
            }
            let alpha = entry.alpha(now);
            if let Some((image, texture)) = &cached.icon
                && let Some((source, destination)) =
                    fit_icon(card.icon, image.width(), image.height())
            {
                let icon_origin = origin + destination.loc;
                elements.push(TextureRenderElement::from_texture_buffer(
                    icon_origin.to_f64().to_physical(1.0),
                    texture,
                    Some(alpha),
                    Some(source),
                    Some(destination.size),
                    ElementKind::Unspecified,
                ));
            }
            if let Some((_, texture)) = &cached.background {
                elements.push(TextureRenderElement::from_texture_buffer(
                    origin.to_f64().to_physical(1.0),
                    texture,
                    Some(alpha),
                    None,
                    None,
                    ElementKind::Unspecified,
                ));
            }
            let translate = |mut rect: Rect| {
                rect.loc += origin;
                rect
            };
            view.cards.push(HitCard {
                id: entry.data.id,
                revision: entry.data.revision,
                rect,
                close: entry.data.dismissible.then(|| translate(card.close)),
                actions: card
                    .actions
                    .iter()
                    .copied()
                    .map(|(index, rect)| (index, translate(rect)))
                    .collect(),
                closing: entry.closing(),
            });
        }
        (elements, view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn icon_fit_uses_full_source_and_centers_without_distortion() {
        let slot = Rect::new((14, 14).into(), (36, 36).into());
        for (width, height, expected) in [
            (64, 64, Rect::new((14, 14).into(), (36, 36).into())),
            (128, 64, Rect::new((14, 23).into(), (36, 18).into())),
            (64, 128, Rect::new((23, 14).into(), (18, 36).into())),
        ] {
            let (source, destination) = fit_icon(slot, width, height).unwrap();
            assert_eq!(
                source,
                Rectangle::new(
                    (0.0, 0.0).into(),
                    (f64::from(width), f64::from(height)).into()
                )
            );
            assert_eq!(destination, expected);
        }
        assert!(fit_icon(slot, 0, 64).is_none());
    }

    #[test]
    fn icon_extent_shrinks_with_available_space() {
        let layout: NotificationLayout =
            serde_json::from_str(include_str!("../../Design/PinkPie/notifications.json")).unwrap();
        assert_eq!(icon_extent(364, 108, &layout), 36);
        assert_eq!(icon_extent(118, 108, &layout), 24);
        assert_eq!(icon_extent(364, 48, &layout), 20);
    }

    #[test]
    fn hostile_text_is_escaped_and_bounded() {
        assert_eq!(xml("<&>\"'"), "&lt;&amp;&gt;&quot;&apos;");
        let text = "Очень длинное сообщение ".repeat(1_000);
        let lines = wrap(&text, 200, 13, 3);
        assert_eq!(lines.len(), 3);
        assert!(lines.last().unwrap().ends_with('…'));
        assert!(wrap(&"界".repeat(10_000), 80, 13, 2).len() <= 2);
    }
}
