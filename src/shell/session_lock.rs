//! Trusted compositor-only view for the PinkPie lock screen.
//! This module can only see a bounded mask count, never password bytes.
//! Render elements are cached independently of the desktop and of one
//! another. Coordinates below are logical pixels from the design.
use super::{svg::color as hex, svg_texture};
use chrono::{Datelike, Local};
use smithay::{
    backend::renderer::{
        element::{
            Kind,
            texture::{TextureBuffer, TextureRenderElement},
        },
        gles::{GlesRenderer, GlesTexture},
    },
    utils::{Physical, Size},
};
use std::{
    error::Error,
    sync::Arc,
    time::{Duration, Instant},
};
use uwu_preferences::LockPalette;

const CARD: (i32, i32) = (360, 302);
const CLOCK: (i32, i32) = (240, 66);
const BRAND: (i32, i32) = (224, 50);
const LAYOUT: (i32, i32) = (72, 40);
const MAX_MASK: usize = 28;
const CARET_INTERVAL: Duration = Duration::from_millis(500);
const CARET_ACTIVE: Duration = Duration::from_secs(4);
const MOTION_INTERVAL: Duration = Duration::from_millis(33);
const ERROR_MOTION: Duration = Duration::from_millis(264);
const TYPING_MOTION: Duration = Duration::from_millis(132);
const CHECK_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Status {
    #[default]
    Ready,
    Checking,
    Denied,
    Failed,
    Wait,
}

/// Only visual information is retained in the shell. The input owner
/// will set the mask length/status after each editing or PAM event.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Focus {
    #[default]
    Password,
    Unlock,
}

#[derive(Default)]
pub(crate) struct View {
    pub mask_count: usize,
    pub status: Status,
    pub focus: Focus,
    pub caps_lock: bool,
    activity: Option<Instant>,
    typed: Option<Instant>,
    error: Option<Instant>,
    checking: Option<Instant>,
}

impl View {
    pub(crate) fn button_enabled(&self) -> bool {
        self.mask_count != 0 && self.status != Status::Checking
    }

    pub(crate) fn activate(&mut self, now: Instant) {
        self.activity = Some(now);
    }

    pub(crate) fn stop_motion(&mut self) {
        self.activity = None;
        self.typed = None;
        self.error = None;
        self.checking = None;
    }

    pub(crate) fn update(&mut self, status: Status, count: usize, now: Instant) -> bool {
        if self.status == status && self.mask_count == count {
            return false;
        }
        if status != self.status {
            self.error = matches!(status, Status::Denied | Status::Failed).then_some(now);
            self.checking = (status == Status::Checking).then_some(now);
        }
        self.typed = (status == Status::Ready && count > self.mask_count && count <= MAX_MASK)
            .then_some(now);
        self.status = status;
        self.mask_count = count;
        if !self.button_enabled() || matches!(status, Status::Denied | Status::Failed) {
            self.focus = Focus::Password;
        }
        self.activate(now);
        true
    }

    fn elapsed(start: Option<Instant>, now: Instant) -> Option<Duration> {
        start.map(|start| now.saturating_duration_since(start))
    }

    fn caret_visible(&self, now: Instant) -> bool {
        self.focus == Focus::Password
            && self.status != Status::Checking
            && Self::elapsed(self.activity, now).is_none_or(|t| {
                t >= CARET_ACTIVE || (t.as_millis() / CARET_INTERVAL.as_millis()).is_multiple_of(2)
            })
    }

    fn error_offset(&self, now: Instant) -> i32 {
        const OFFSETS: [i32; 9] = [0, -4, 4, -3, 3, -2, 1, 0, 0];
        Self::elapsed(self.error, now)
            .filter(|&t| t < ERROR_MOTION)
            .map_or(0, |t| {
                OFFSETS[(t.as_millis() / MOTION_INTERVAL.as_millis()) as usize]
            })
    }

    fn dot_size(&self, now: Instant) -> i32 {
        const SIZES: [i32; 4] = [4, 8, 7, 6];
        Self::elapsed(self.typed, now)
            .filter(|&t| t < TYPING_MOTION)
            .map_or(6, |t| {
                SIZES[(t.as_millis() / MOTION_INTERVAL.as_millis()) as usize]
            })
    }

    fn checking_step(&self, now: Instant) -> usize {
        Self::elapsed(self.checking, now).map_or(0, |t| {
            ((t.as_millis() / CHECK_INTERVAL.as_millis()) % 3) as usize
        })
    }

    /// Absolute deadline of the next visual change. No idle animation
    /// source survives the finite caret/edit/error windows.
    pub(crate) fn next_frame(&self, now: Instant) -> Option<Instant> {
        let next = |start: Option<Instant>, step: Duration, limit: Option<Duration>| {
            let start = start?;
            let elapsed = now.saturating_duration_since(start);
            if limit.is_some_and(|end| elapsed >= end) {
                return None;
            }
            let n = (elapsed.as_millis() / step.as_millis() + 1) as u64;
            let delay = Duration::from_millis(n.saturating_mul(step.as_millis() as u64));
            Some(start + limit.map_or(delay, |end| delay.min(end)))
        };
        let caret = (self.focus == Focus::Password && self.status != Status::Checking)
            .then(|| next(self.activity, CARET_INTERVAL, Some(CARET_ACTIVE)))
            .flatten();
        let checking = (self.status == Status::Checking)
            .then(|| next(self.checking, CHECK_INTERVAL, None))
            .flatten();
        [
            caret,
            checking,
            next(self.error, MOTION_INTERVAL, Some(ERROR_MOTION)),
            next(self.typed, MOTION_INTERVAL, Some(TYPING_MOTION)),
        ]
        .into_iter()
        .flatten()
        .min()
    }
}

#[derive(Default, Clone, Copy)]
pub(crate) struct Interaction {
    pub button_hover: bool,
    pub button_pressed: bool,
    pub field_hover: bool,
    pub layout_hover: bool,
    pub layout_pressed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ButtonVisual {
    Normal,
    Hover,
    Pressed,
    Disabled,
}

fn button_visual(view: &View, hovered: bool, pressed: bool) -> ButtonVisual {
    if !view.button_enabled() {
        ButtonVisual::Disabled
    } else if hovered && pressed {
        ButtonVisual::Pressed
    } else if hovered {
        ButtonVisual::Hover
    } else {
        ButtonVisual::Normal
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Bounds {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

fn fit_card(w: i32, h: i32) -> Bounds {
    let factor = (f64::from((w - 24).max(1)) / 360.)
        .min(f64::from((h - 24).max(1)) / 302.)
        .min(1.);
    let cw = (360. * factor).round().max(1.) as i32;
    let ch = (302. * factor).round().max(1.) as i32;
    Bounds {
        x: (w - cw) / 2,
        y: (h - ch) / 2,
        w: cw,
        h: ch,
    }
}

/// Hit testing uses exactly the scaled lock card geometry.
pub(crate) fn unlock_hit(w: i32, h: i32, x: f64, y: f64) -> bool {
    card_hit(w, h, x, y, 221., 267.)
}

pub(crate) fn password_hit(w: i32, h: i32, x: f64, y: f64) -> bool {
    card_hit(w, h, x, y, 151., 204.)
}

fn card_hit(w: i32, h: i32, x: f64, y: f64, top: f64, bottom: f64) -> bool {
    let card = fit_card(w, h);
    let x = (x - f64::from(card.x)) * 360. / f64::from(card.w);
    let y = (y - f64::from(card.y)) * 302. / f64::from(card.h);
    (24.0..336.0).contains(&x) && (top..bottom).contains(&y)
}

pub(crate) fn layout_hit(w: i32, h: i32, x: f64, y: f64) -> bool {
    w >= 550
        && h >= 430
        && (f64::from(w - 40 - LAYOUT.0)..f64::from(w - 40)).contains(&x)
        && (f64::from(h - 32 - LAYOUT.1)..f64::from(h - 32)).contains(&y)
}

fn sub_bounds(card: Bounds, x: i32, y: i32, w: i32, h: i32) -> Bounds {
    let sx = |n: i32| (f64::from(n) * f64::from(card.w) / f64::from(CARD.0)).round() as i32;
    let sy = |n: i32| (f64::from(n) * f64::from(card.h) / f64::from(CARD.1)).round() as i32;
    Bounds {
        x: card.x + sx(x),
        y: card.y + sy(y),
        w: (sx(x + w) - sx(x)).max(1),
        h: (sy(y + h) - sy(y)).max(1),
    }
}

fn blend(a: [u8; 3], b: [u8; 3], percent: u16) -> [u8; 3] {
    std::array::from_fn(|i| {
        ((u16::from(a[i]) * (100 - percent) + u16::from(b[i]) * percent) / 100) as u8
    })
}

fn safe_text(value: &str, max_chars: usize) -> String {
    super::svg::escape(value.chars().filter(|ch| !ch.is_control()).take(max_chars))
}

fn wrap(size: (i32, i32), body: &str) -> String {
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{}" height="{}"><g font-family="Noto Sans, sans-serif">{body}</g></svg>"#,
        size.0, size.1
    )
}

fn card_body(p: LockPalette, user: &str) -> String {
    let surface = hex(p.surface);
    let account = hex(p.account);
    let text = hex(p.text);
    let muted = hex(p.muted);
    let border = hex(p.border);
    let accent = hex(p.accent);
    let user = safe_text(user, 24);
    format!(
        r#"
      <rect x="1" y="1" width="358" height="300" rx="26" fill="{surface}" stroke="{border}"/>
      <text x="180" y="59" font-size="25" font-weight="700" fill="{text}" text-anchor="middle">Сеанс заблокирован</text>
      <rect x="24" y="79" width="312" height="54" rx="16" fill="{account}" stroke="{border}"/>
      <circle cx="50" cy="106" r="18" fill="{border}"/>
      <circle cx="50" cy="101" r="5.6" fill="{accent}"/>
      <path d="M39 116 Q39 106 50 106 Q61 106 61 116Z" fill="{accent}"/>
      <text x="80" y="105" font-size="16" font-weight="600" fill="{text}">{user}</text>
      <text x="80" y="122" font-size="11" fill="{muted}">Текущий сеанс</text>
    "#
    )
}

fn field_body(p: LockPalette, view: &View, hovered: bool) -> String {
    let surface = hex(p.surface);
    let text = hex(p.text);
    let muted = hex(p.muted);
    let error = matches!(view.status, Status::Denied | Status::Failed);
    let focused = view.focus == Focus::Password && view.status != Status::Checking;
    let field_color = hex(if error {
        p.error_color()
    } else if focused || hovered {
        p.accent
    } else {
        p.border
    });
    let field_width = if error {
        2.5
    } else if focused {
        2.
    } else {
        1.
    };
    let count = view.mask_count.min(MAX_MASK);
    // Last dot and caret are independent small GPU textures; only the
    // preceding mask changes this layer. No password text enters the UI.
    let field = if count == 0 && view.status != Status::Checking {
        format!(r#"<text x="47" y="183" fill="{muted}" font-size="14">Введите пароль</text>"#)
    } else {
        (0..count.saturating_sub(1))
            .map(|i| {
                format!(
                    r#"<circle cx="{}" cy="177" r="3" fill="{text}"/>"#,
                    42 + i * 9
                )
            })
            .collect::<String>()
    };
    let caps = if view.caps_lock && view.status != Status::Checking {
        format!(
            r#"<rect x="235" y="144" width="89" height="15" rx="5" fill="{surface}"/><text x="319" y="155" text-anchor="end" font-size="10" font-weight="600" fill="{field_color}">⇧ Caps Lock</text>"#
        )
    } else {
        String::new()
    };
    format!(
        r#"<g transform="translate(-16 -137)">
      <rect x="24" y="151" width="312" height="53" rx="14" fill="{surface}" stroke="{field_color}" stroke-width="{field_width}"/>
      <rect x="35" y="143" width="59" height="15" fill="{surface}"/>
      <text x="41" y="155" font-size="12" font-weight="600" fill="{field_color}">Пароль</text>
      {caps}{field}</g>"#
    )
}

fn button_body(p: LockPalette, view: &View, visual: ButtonVisual) -> String {
    let (fill, ink) = match visual {
        ButtonVisual::Normal => (p.accent, p.on_accent),
        ButtonVisual::Hover => (blend(p.accent, p.on_accent, 10), p.on_accent),
        ButtonVisual::Pressed => (blend(p.accent, p.on_accent, 20), p.on_accent),
        ButtonVisual::Disabled => (blend(p.surface, p.text, 12), p.muted),
    };
    let fill = hex(fill);
    let ink = hex(ink);
    let button = match view.status {
        Status::Checking => "Проверка…",
        Status::Failed | Status::Wait => "Повторить",
        _ => "Разблокировать",
    };
    let focus = if view.focus == Focus::Unlock && view.button_enabled() {
        format!(
            r#"<rect x="3" y="3" width="306" height="40" rx="11" fill="none" stroke="{ink}" stroke-width="1.5"/>"#
        )
    } else {
        String::new()
    };
    let label_x = if view.status == Status::Checking {
        177
    } else {
        156
    };
    format!(
        r#"<rect width="312" height="46" rx="14" fill="{fill}"/>{focus}
      <text x="{label_x}" y="30" font-size="16" font-weight="600" text-anchor="middle" fill="{ink}">{button}</text>"#
    )
}

fn message_body(p: LockPalette, view: &View) -> String {
    let (message, color) = match view.status {
        Status::Ready => ("", p.muted),
        Status::Checking => ("Проверка пароля", p.muted),
        Status::Denied => ("Неверный пароль или отказ в доступе", p.error_color()),
        Status::Failed => ("Не удалось выполнить проверку", p.error_color()),
        Status::Wait => ("Подождите перед повторной попыткой", p.muted),
    };
    let color = hex(color);
    format!(
        r#"<text x="180" y="16" font-size="12" font-weight="600" fill="{color}" text-anchor="middle">{message}</text>"#
    )
}

#[derive(Default)]
struct TextureCache(Option<(String, TextureBuffer<GlesTexture>)>);

impl TextureCache {
    fn element(
        &mut self,
        renderer: &mut GlesRenderer,
        options: &resvg::usvg::Options<'_>,
        texture_size: (i32, i32),
        body: String,
        bounds: Bounds,
    ) -> Result<TextureRenderElement<GlesTexture>, Box<dyn Error>> {
        if self.0.as_ref().is_none_or(|(key, _)| key != &body) {
            let buffer = svg_texture(
                renderer,
                options,
                texture_size.0 as u32,
                texture_size.1 as u32,
                &wrap(texture_size, &body),
            )?;
            self.0 = Some((body, buffer));
        }
        Ok(TextureRenderElement::from_texture_buffer(
            (f64::from(bounds.x), f64::from(bounds.y)),
            &self.0.as_ref().unwrap().1,
            None,
            None,
            Some((bounds.w, bounds.h).into()),
            Kind::Unspecified,
        ))
    }
}

#[derive(Default)]
pub(crate) struct Screen {
    card: TextureCache,
    field: [TextureCache; 2],
    button: [TextureCache; 4],
    message: TextureCache,
    caret: TextureCache,
    mask_dot: TextureCache,
    checking_dot: [TextureCache; 3],
    clock: TextureCache,
    brand: TextureCache,
    layout: [TextureCache; 3],
    tint: TextureCache,
    shadow: TextureCache,
}

impl Screen {
    pub fn elements(
        &mut self,
        renderer: &mut GlesRenderer,
        fonts: Arc<resvg::usvg::fontdb::Database>,
        palette: LockPalette,
        (logo, user, layout): (&str, &str, &str),
        view: &View,
        (size, interaction): (Size<i32, Physical>, Interaction),
    ) -> Result<Vec<TextureRenderElement<GlesTexture>>, Box<dyn Error>> {
        let options = resvg::usvg::Options {
            fontdb: fonts,
            ..Default::default()
        };
        let w = size.w;
        let h = size.h;
        let card = fit_card(w, h);
        let text = hex(palette.text);
        let muted = hex(palette.muted);
        let surface = hex(palette.surface);
        let border = hex(palette.border);
        let shade = hex(palette.shade);
        let mut elements = Vec::with_capacity(16);
        let now = Instant::now();
        let dx = view.error_offset(now);
        let count = view.mask_count.min(MAX_MASK);
        // Foreground layers use immutable cached textures. Animation
        // changes only geometry/visibility; no animated SVG rasterization.
        if view.caret_visible(now) {
            let x = if count == 0 {
                40
            } else {
                42 + count as i32 * 9
            };
            elements.push(self.caret.element(
                renderer,
                &options,
                (2, 22),
                format!(r#"<rect width="2" height="22" rx="1" fill="{text}"/>"#),
                sub_bounds(card, x + dx, 166, 2, 22),
            )?);
        }
        if count != 0 {
            let diameter = view.dot_size(now);
            let x = 42 + (count as i32 - 1) * 9 + dx;
            elements.push(self.mask_dot.element(
                renderer,
                &options,
                (8, 8),
                format!(r#"<circle cx="4" cy="4" r="4" fill="{text}"/>"#),
                sub_bounds(
                    card,
                    x - diameter / 2,
                    177 - diameter / 2,
                    diameter,
                    diameter,
                ),
            )?);
        }
        if view.status == Status::Checking {
            for (i, dot) in self.checking_dot.iter_mut().enumerate() {
                let d = if i == view.checking_step(now) { 7 } else { 4 };
                elements.push(dot.element(
                    renderer,
                    &options,
                    (8, 8),
                    format!(r#"<circle cx="4" cy="4" r="4" fill="{muted}"/>"#),
                    sub_bounds(card, 108 + i as i32 * 10 - d / 2, 244 - d / 2, d, d),
                )?);
            }
        }
        elements.push(self.field[usize::from(interaction.field_hover)].element(
            renderer,
            &options,
            (328, 70),
            field_body(palette, view, interaction.field_hover),
            sub_bounds(card, 16 + dx, 137, 328, 70),
        )?);
        let visual = button_visual(view, interaction.button_hover, interaction.button_pressed);
        elements.push(self.button[visual as usize].element(
            renderer,
            &options,
            (312, 46),
            button_body(palette, view, visual),
            sub_bounds(card, 24, 221, 312, 46),
        )?);
        if view.status != Status::Ready {
            elements.push(self.message.element(
                renderer,
                &options,
                (360, 24),
                message_body(palette, view),
                sub_bounds(card, 0, 270, 360, 24),
            )?);
        }
        elements.push(self.card.element(
            renderer,
            &options,
            CARD,
            card_body(palette, user),
            card,
        )?);
        if w >= 550 && h >= 430 {
            let now = Local::now();
            let weekdays = [
                "Понедельник",
                "Вторник",
                "Среда",
                "Четверг",
                "Пятница",
                "Суббота",
                "Воскресенье",
            ];
            let date = format!(
                "{}, {} {}",
                weekdays[now.weekday().num_days_from_monday() as usize],
                now.day(),
                super::MONTHS_GENITIVE[now.month0() as usize]
            );
            let clock = format!(
                r#"<text x="239" y="34" text-anchor="end" font-size="31" font-weight="700" fill="{text}">{}</text>
              <text x="239" y="55" font-size="14" font-weight="500" text-anchor="end" fill="{muted}">{date}</text>"#,
                now.format("%H:%M")
            );
            elements.push(self.clock.element(
                renderer,
                &options,
                CLOCK,
                clock,
                Bounds {
                    x: w - 40 - CLOCK.0,
                    y: 29,
                    w: CLOCK.0,
                    h: CLOCK.1,
                },
            )?);
            // The same trusted design logo used by the desktop panel.
            // Nested SVG preserves its original viewBox.
            let icon = logo
                .find("<svg")
                .and_then(|start| {
                    let body = &logo[start..];
                    let end = body.find('>')?;
                    let attrs = &body[..end];
                    let viewbox = attrs
                        .find("viewBox=\"")
                        .and_then(|i| {
                            let val = &attrs[i + 9..];
                            val.find('"').map(|j| &val[..j])
                        })
                        .unwrap_or("0 0 24 24");
                    let close = body.rfind("</svg>")?;
                    Some(format!(
                        r#"<svg x="0" y="0" width="34" height="34" viewBox="{viewbox}">{}</svg>"#,
                        &body[end + 1..close]
                    ))
                })
                .unwrap_or_default();
            let brand = format!(
                r#"{icon}<text x="44" y="25" fill="{text}" font-size="21" font-weight="700">UwU OS</text>"#
            );
            elements.push(self.brand.element(
                renderer,
                &options,
                BRAND,
                brand,
                Bounds {
                    x: 36,
                    y: 32,
                    w: BRAND.0,
                    h: BRAND.1,
                },
            )?);
            let layout = safe_text(layout, 6);
            let layout_state = if interaction.layout_hover && interaction.layout_pressed {
                2
            } else if interaction.layout_hover {
                1
            } else {
                0
            };
            let layout_fill = hex(blend(
                palette.surface,
                palette.accent,
                [0, 18, 30][layout_state],
            ));
            let body = format!(
                r#"<rect x=".5" y=".5" width="71" height="39" rx="12" fill="{layout_fill}" stroke="{border}"/><text x="29" y="25" fill="{text}" font-size="14" font-weight="600" text-anchor="middle">{layout}</text><path d="M48 17 H60 L57 14 M60 23 H48 L51 26" fill="none" stroke="{text}" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#
            );
            elements.push(self.layout[layout_state].element(
                renderer,
                &options,
                LAYOUT,
                body,
                Bounds {
                    x: w - 40 - LAYOUT.0,
                    y: h - 32 - LAYOUT.1,
                    w: LAYOUT.0,
                    h: LAYOUT.1,
                },
            )?);
        }
        // Shadow and warm wallpaper tint: small independent textures,
        // never a fullscreen CPU raster or a copy of the desktop framebuffer.
        elements.push(self.shadow.element(
            renderer,
            &options,
            CARD,
            format!(r#"<rect width="360" height="302" rx="26" fill="{shade}" opacity=".07"/>"#),
            Bounds {
                y: card.y + 7,
                ..card
            },
        )?);
        elements.push(self.tint.element(
            renderer,
            &options,
            (1, 1),
            format!(r#"<rect width="1" height="1" fill="{surface}" opacity=".16"/>"#),
            Bounds { x: 0, y: 0, w, h },
        )?);
        Ok(elements)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lock_card_geometry_and_small_output() {
        assert_eq!(
            fit_card(1440, 900),
            Bounds {
                x: 540,
                y: 299,
                w: 360,
                h: 302
            }
        );
        let small = fit_card(320, 240);
        assert!(small.x >= 0 && small.y >= 0 && small.w <= 320 && small.h <= 240);
    }
    #[test]
    fn unlock_hit_matches_scaled_button() {
        assert!(unlock_hit(1440, 900, 720., 543.));
        assert!(!unlock_hit(1440, 900, 720., 400.));
        let card = fit_card(320, 240);
        assert!(unlock_hit(
            320,
            240,
            f64::from(card.x) + f64::from(card.w) / 2.,
            f64::from(card.y) + f64::from(card.h) * 244. / 302.
        ));
    }
    #[test]
    fn password_and_button_states() {
        assert!(password_hit(1440, 900, 720., 476.));
        assert!(!password_hit(1440, 900, 720., 543.));
        let mut view = View::default();
        assert!(button_visual(&view, true, true) == ButtonVisual::Disabled);
        view.mask_count = 1;
        assert!(button_visual(&view, false, false) == ButtonVisual::Normal);
        assert!(button_visual(&view, true, false) == ButtonVisual::Hover);
        assert!(button_visual(&view, true, true) == ButtonVisual::Pressed);
        assert!(button_visual(&view, false, true) == ButtonVisual::Normal);
        view.status = Status::Checking;
        assert!(button_visual(&view, true, true) == ButtonVisual::Disabled);
    }
    #[test]
    fn finite_animation_deadlines_and_idle() {
        let t = Instant::now();
        let mut view = View::default();
        assert_eq!(view.next_frame(t), None);
        view.activate(t);
        assert!(view.caret_visible(t));
        assert!(!view.caret_visible(t + CARET_INTERVAL));
        assert!(view.caret_visible(t + CARET_ACTIVE));
        assert_eq!(view.next_frame(t + CARET_ACTIVE), None);
        assert!(view.update(Status::Ready, 1, t));
        assert_eq!(view.next_frame(t), Some(t + MOTION_INTERVAL));
        assert_eq!(view.dot_size(t + TYPING_MOTION), 6);
        assert!(view.update(Status::Denied, 0, t));
        assert_ne!(view.error_offset(t + MOTION_INTERVAL), 0);
        assert_eq!(view.error_offset(t + ERROR_MOTION), 0);
        assert!(view.update(Status::Checking, 0, t));
        assert_eq!(view.next_frame(t), Some(t + CHECK_INTERVAL));
        assert_eq!(view.checking_step(t + CHECK_INTERVAL), 1);
        assert!(!view.caret_visible(t));
        view.stop_motion();
        assert_eq!(view.next_frame(t), None);
    }
    #[test]
    fn layout_hit_matches_visible_control() {
        assert!(layout_hit(1440, 900, 1360., 850.));
        assert!(!layout_hit(320, 240, 250., 190.));
        assert!(!layout_hit(1440, 900, 1320., 850.));
    }
    #[test]
    fn visual_text_is_bounded_and_escaped() {
        assert_eq!(safe_text("<&\"'\n", 8), "&lt;&amp;&quot;&apos;");
        assert_eq!(safe_text("abcdef", 3), "abc");
    }
}
