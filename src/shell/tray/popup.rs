use std::{error::Error, fmt::Write, sync::Arc};

use chrono::Datelike;
use resvg::usvg;
use smithay::{
    backend::renderer::{
        element::{
            Kind,
            texture::{TextureBuffer, TextureRenderElement},
        },
        gles::{GlesRenderer, GlesTexture},
    },
    utils::{Logical, Point, Rectangle, Size},
};

use super::{Activate, Item, PAD, ROW, TITLE, Tray};
use crate::shell::{
    Action, MONTHS_GENITIVE, highlight,
    svg::{Color, color, label as escaped},
    svg_texture,
};

const MONTHS: [&str; 12] = [
    "Январь",
    "Февраль",
    "Март",
    "Апрель",
    "Май",
    "Июнь",
    "Июль",
    "Август",
    "Сентябрь",
    "Октябрь",
    "Ноябрь",
    "Декабрь",
];

struct Highlights {
    width: i32,
    row: [TextureBuffer<GlesTexture>; 3],
    arrow: [TextureBuffer<GlesTexture>; 2],
}

pub struct Popup {
    key: Option<(u64, Size<i32, Logical>)>,
    texture: Option<TextureBuffer<GlesTexture>>,
    effects: Option<Highlights>,
    options: usvg::Options<'static>,
    colors: [Color; 3],
}

impl Popup {
    pub fn new(colors: [[u8; 3]; 3], fonts: Arc<usvg::fontdb::Database>) -> Self {
        Self {
            key: None,
            texture: None,
            effects: None,
            options: usvg::Options {
                fontdb: fonts,
                ..Default::default()
            },
            colors: colors.map(color),
        }
    }

    pub fn elements(
        &self,
        tray: &Tray,
        rect: Rectangle<i32, Logical>,
        hovered: Option<Action>,
        pressed: Option<Action>,
    ) -> impl Iterator<Item = TextureRenderElement<GlesTexture>> {
        let make_element = move |x, y, texture| {
            TextureRenderElement::from_texture_buffer(
                (rect.loc + Point::new(x, y)).to_physical(1).to_f64(),
                texture,
                None,
                None,
                None,
                Kind::Unspecified,
            )
        };
        let marker = |action, style: usize| {
            tray.open?;
            let effects = self.effects.as_ref()?;
            match action {
                Action::TrayRow(index) => {
                    let available = tray.available(rect);
                    let slot = index.checked_sub(tray.visible_offset(available))?;
                    if slot >= available || tray.rows.get(index)?.action.is_none() {
                        return None;
                    }
                    Some(make_element(
                        PAD,
                        TITLE + slot as i32 * ROW,
                        &effects.row[style],
                    ))
                }
                Action::TrayMonth(direction) if tray.open == Some(Item::Calendar) => {
                    Some(make_element(
                        rect.size.w - if direction < 0 { 84 } else { 44 },
                        55,
                        &effects.arrow[style.min(1)],
                    ))
                }
                Action::TrayScroll(direction) if tray.open != Some(Item::Calendar) => {
                    Some(make_element(
                        rect.size.w - if direction < 0 { 72 } else { 40 },
                        rect.size.h - 32,
                        &effects.arrow[style.min(1)],
                    ))
                }
                _ => None,
            }
        };
        let focused = tray
            .focused
            .and_then(|index| marker(Action::TrayRow(index), 2));
        let active =
            hovered.and_then(|action| marker(action, usize::from(Some(action) == pressed)));
        let background = self
            .texture
            .as_ref()
            .map(|texture| make_element(0, 0, texture));
        [focused, active, background].into_iter().flatten()
    }

    pub fn update(
        &mut self,
        renderer: &mut GlesRenderer,
        tray: &Tray,
        size: Size<i32, Logical>,
    ) -> Result<(), Box<dyn Error>> {
        let Some(item) = tray.open.filter(|_| size.w >= 120 && size.h >= 50) else {
            self.key = None;
            self.texture = None;
            return Ok(());
        };
        let key = (tray.revision, size);
        if self.key == Some(key) {
            return Ok(());
        }
        let [surface, ink, accent] = &self.colors;
        let (w, h) = (size.w, size.h);
        if self
            .effects
            .as_ref()
            .is_none_or(|effects| effects.width != w)
        {
            let mut effect =
                |size, value| highlight(renderer, &self.options, size, 8, accent, value);
            let row = ((w - PAD * 2) as u32, 32);
            let arrow = (32, 32);
            self.effects = Some(Highlights {
                width: w,
                row: [
                    effect(row, (0.18, false))?,
                    effect(row, (0.32, false))?,
                    effect(row, (0.0, true))?,
                ],
                arrow: [effect(arrow, (0.18, false))?, effect(arrow, (0.32, false))?],
            });
        }
        let mut svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}">
            <rect width="{w}" height="{h}" rx="16" fill="{surface}"/>
            <g font-family="Noto Sans, sans-serif" font-size="13" fill="{ink}">
            <text x="16" y="31" font-size="17" font-weight="600">{}</text>"#,
            escaped(tray.app_title().unwrap_or_else(|| item.title()), 30)
        );
        if item == Item::Calendar {
            draw_calendar(&mut svg, tray, w, h, accent);
        } else {
            let available = tray.available(Rectangle::from_size(size));
            let offset = tray.visible_offset(available);
            for (slot, row) in tray.rows.iter().skip(offset).take(available).enumerate() {
                let y = TITLE + slot as i32 * ROW;
                let right = w - 20;
                let baseline = y + 21;
                let detail_limit = ((w / 2 - 20) / 7).max(3) as usize;
                let detail_width = row.detail.chars().take(detail_limit).count() as i32 * 7;
                let label_limit = ((w - 46 - detail_width) / 8).max(3) as usize;
                let label = escaped(&row.label, label_limit);
                let detail = escaped(&row.detail, detail_limit);
                let _ = write!(
                    svg,
                    r#"<text x="20" y="{baseline}">{label}</text><text x="{right}" y="{baseline}" text-anchor="end" font-size="11">{detail}</text>"#
                );
                if matches!(row.action, Some(Activate::Volume | Activate::FanSlider(_))) && w >= 220
                {
                    let length = w - 166;
                    let level = if let Some(Activate::FanSlider(i)) = row.action {
                        tray.fan_level(i) as i32
                    } else {
                        tray.status
                            .sound
                            .current()
                            .map_or(0, |sink| sink.volume.min(100)) as i32
                    };
                    let fill = length * level / 100;
                    let y = y + 13;
                    let _ = write!(
                        svg,
                        r#"<rect x="110" y="{y}" width="{length}" height="6" rx="3" fill="{ink}" opacity=".18"/><rect x="110" y="{y}" width="{fill}" height="6" rx="3" fill="{accent}"/><circle cx="{}" cy="{}" r="6" fill="{accent}"/>"#,
                        110 + fill,
                        y + 3
                    );
                }
            }
            let footer = h - 12;
            if let Some(service) = item.service() {
                let message = if tray.pending[service as usize] {
                    Some("Выполняется…")
                } else {
                    tray.notices[service as usize].as_deref()
                };
                if let Some(message) = message {
                    let _ = write!(
                        svg,
                        r#"<text x="16" y="{footer}" font-size="11">{}</text>"#,
                        escaped(message, ((w - 42) / 7) as usize)
                    );
                }
            }
            for (enabled, symbol, x) in [
                (offset > 0, "‹", w - 56),
                (offset + available < tray.rows.len(), "›", w - 24),
            ] {
                if enabled {
                    let _ = write!(
                        svg,
                        r#"<text x="{x}" y="{footer}" text-anchor="middle" font-size="16">{symbol}</text>"#
                    );
                }
            }
        }
        svg.push_str("</g></svg>");
        self.texture = Some(svg_texture(
            renderer,
            &self.options,
            w as u32,
            h as u32,
            &svg,
        )?);
        self.key = Some(key);
        Ok(())
    }
}

fn draw_calendar(svg: &mut String, tray: &Tray, width: i32, height: i32, accent: &str) {
    let title = MONTHS[tray.month.month0() as usize];
    let year = tray.month.year();
    let _ = write!(
        svg,
        r#"<text x="17" y="76" font-weight="600">{title} {year}</text>"#
    );
    for (text, x) in [("‹", width - 68), ("›", width - 28)] {
        let _ = write!(
            svg,
            r#"<text x="{x}" y="78" text-anchor="middle" font-size="22">{text}</text>"#
        );
    }
    let spacing = (width - 24) / 7;
    let pitch = ((height - 145) / 6).clamp(17, 33);
    let radius = (pitch / 2 - 2).min(14);
    for (index, day) in ["Пн", "Вт", "Ср", "Чт", "Пт", "Сб", "Вс"]
        .iter()
        .enumerate()
    {
        let x = 12 + spacing / 2 + index as i32 * spacing;
        let _ = write!(
            svg,
            r#"<text x="{x}" y="104" text-anchor="middle" font-size="11" opacity=".72">{day}</text>"#
        );
    }
    let start = tray.month.weekday().num_days_from_monday() as i32;
    for day in 1..=31 {
        let Some(date) = tray.month.with_day(day) else {
            break;
        };
        let index = start + day as i32 - 1;
        let x = 12 + spacing / 2 + index % 7 * spacing;
        let y = 124 + index / 7 * pitch;
        if date == tray.today {
            let _ = write!(
                svg,
                r#"<circle cx="{x}" cy="{y}" r="{radius}" fill="{accent}" fill-opacity=".4" stroke="{accent}"/>"#
            );
        }
        let _ = write!(
            svg,
            r#"<text x="{x}" y="{}" text-anchor="middle">{day}</text>"#,
            y + 4
        );
    }
    let month = MONTHS_GENITIVE[tray.today.month0() as usize];
    let _ = write!(
        svg,
        r#"<text x="17" y="{}" font-size="12">Сегодня · {} {month}</text>"#,
        height - 14,
        tray.today.day()
    );
}
