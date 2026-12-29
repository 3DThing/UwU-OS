use std::{collections::HashMap, error::Error};

use smithay::{
    backend::renderer::{
        element::texture::{TextureBuffer, TextureRenderElement},
        gles::{GlesRenderer, GlesTexture},
    },
    utils::{Logical, Point, Rectangle},
};

use super::{Action, panel::PanelLayout};
use uwu_preferences::panels::{IndicatorDescriptor, IndicatorRule, Panels};

const CELL: i32 = 32;
const GAP: i32 = 8;

#[derive(Default)]
pub struct Items {
    pub entries: Vec<crate::system::indicators::Item>,
    all: Vec<crate::system::indicators::Item>,
    rules: Vec<IndicatorRule>,
    enabled: bool,
    published: Option<Vec<IndicatorDescriptor>>,
    page: usize,
    revision: u64,
}

impl Items {
    pub(crate) fn render_key(&self) -> (u64, usize) {
        (self.revision, self.page)
    }

    pub fn replace(&mut self, entries: Vec<crate::system::indicators::Item>) {
        self.all = entries;
        self.apply_rules();
    }

    pub(crate) fn configure(&mut self, panels: &Panels) {
        if self.enabled == panels.application_indicators && self.rules == panels.indicator_rules {
            return;
        }
        self.enabled = panels.application_indicators;
        self.rules.clone_from(&panels.indicator_rules);
        self.apply_rules();
    }

    fn apply_rules(&mut self) {
        let rank: HashMap<_, _> = self
            .rules
            .iter()
            .enumerate()
            .map(|(index, rule)| (rule.item.key.as_str(), (index, rule.visible)))
            .collect();
        let mut visible: Vec<_> = self
            .all
            .iter()
            .filter(|item| {
                self.enabled
                    && rank
                        .get(item.key.as_str())
                        .is_none_or(|(_, visible)| *visible)
            })
            .cloned()
            .collect();
        visible.sort_by_key(|item| {
            rank.get(item.key.as_str())
                .map_or(usize::MAX, |(index, _)| *index)
        });
        if self.entries != visible {
            self.entries = visible;
            self.page = 0;
            self.revision += 1;
        }
    }

    pub(crate) fn publish(&mut self, socket: &std::path::Path) {
        let mut seen = std::collections::HashSet::new();
        let descriptors: Vec<_> = self
            .all
            .iter()
            .filter(|item| seen.insert(item.key.as_str()))
            .map(|item| IndicatorDescriptor {
                key: item.key.clone(),
                title: item.title.clone(),
            })
            .collect();
        if self.published.as_ref() != Some(&descriptors) {
            match uwu_preferences::panels::publish_indicators(socket, &descriptors) {
                Ok(()) => self.published = Some(descriptors),
                Err(error) => tracing::warn!(%error, "Cannot publish tray indicator catalog"),
            }
        }
    }

    fn slots_at(
        &self,
        layout: &PanelLayout,
        width: i32,
        hidden: bool,
    ) -> Option<(Rectangle<i32, Logical>, usize, usize)> {
        if !layout.applications_enabled() || self.entries.is_empty() {
            return None;
        }
        let (bar, offset) = if hidden {
            (layout.tray_area()?, Point::from((0, 0)))
        } else {
            layout.visible_tray()?
        };
        let button = layout.button_area();
        let same_row =
            button.loc.y < bar.loc.y + bar.size.h && bar.loc.y < button.loc.y + button.size.h;
        let p = layout.tray_placement();
        let gap = p.scale_x(GAP).max(4);
        let cell = p.scale_x(CELL).max(16);
        let corner = if p.auto_hide && p.y == 0 {
            uwu_preferences::panels::TOP_CONTROL_INSET.min(width.max(0) / 4)
        } else {
            0
        };
        let mut left = gap.max(corner);
        let right = bar.loc.x - gap;
        let left_of_right = bar.loc.x + bar.size.w + gap;
        let mut right_edge = width - gap.max(corner);
        if same_row && button.loc.x + button.size.w <= bar.loc.x {
            left = left.max(button.loc.x + button.size.w + gap);
        }
        if same_row && button.loc.x >= bar.loc.x + bar.size.w {
            right_edge = right_edge.min(button.loc.x - gap);
        }
        let left_capacity = ((right - left - gap) / cell).max(0) as usize;
        let right_capacity = ((right_edge - left_of_right - gap) / cell).max(0) as usize;
        let on_left = left_capacity >= right_capacity;
        let capacity = left_capacity.max(right_capacity);
        if capacity == 0 {
            return None;
        }
        let count = self.entries.len().min(capacity);
        let width = cell * count as i32 + gap;
        let per_page = if self.entries.len() > capacity && capacity > 1 {
            capacity - 1
        } else {
            capacity
        };
        let x = if on_left {
            right - width
        } else {
            left_of_right
        };
        Some((
            Rectangle::new(
                Point::from((x, bar.loc.y)) + offset,
                (width, bar.size.h).into(),
            ),
            count,
            per_page,
        ))
    }

    fn slots(
        &self,
        layout: &PanelLayout,
        width: i32,
    ) -> Option<(Rectangle<i32, Logical>, usize, usize)> {
        self.slots_at(layout, width, false)
    }

    pub(crate) fn reveal_area(
        &self,
        layout: &PanelLayout,
        width: i32,
    ) -> Option<Rectangle<i32, Logical>> {
        self.slots_at(layout, width, true).map(|(rect, _, _)| rect)
    }

    fn cells(&self, count: usize, per_page: usize) -> impl Iterator<Item = Action> + '_ {
        let pages = self.entries.len().div_ceil(per_page);
        let offset = self.page.min(pages - 1) * per_page;
        let end = (offset + per_page).min(self.entries.len());
        self.entries[offset..end]
            .iter()
            .map(|item| Action::Indicator(item.id))
            .chain((count > per_page).then_some(Action::IndicatorPage))
    }

    pub fn hit(
        &self,
        layout: &PanelLayout,
        width: i32,
        point: Point<f64, Logical>,
    ) -> Option<Action> {
        let (bar, count, per_page) = self.slots(layout, width)?;
        if !bar.to_f64().contains(point) {
            return None;
        }
        let p = layout.tray_placement();
        let x = point.x as i32 - bar.loc.x - p.scale_x(GAP).max(4) / 2;
        if x < 0 {
            return Some(Action::Ignore);
        }
        Some(
            self.cells(count, per_page)
                .nth((x / p.scale_x(CELL).max(16)) as usize)
                .unwrap_or(Action::Ignore),
        )
    }

    pub fn advance(&mut self, layout: &PanelLayout, width: i32, delta: i32) {
        if let Some((_, _, per_page)) = self.slots(layout, width) {
            let pages = self.entries.len().div_ceil(per_page) as i32;
            self.page =
                (self.page.min(pages as usize - 1) as i32 + delta).rem_euclid(pages) as usize;
        }
    }
}

pub struct Textures {
    colors: [[u8; 3]; 3],
    background: Option<((i32, i32, i32), TextureBuffer<GlesTexture>)>,
    glyphs: Option<[TextureBuffer<GlesTexture>; 5]>,
    revision: Option<(u64, i32, i32, i32)>,
    icons: HashMap<u64, (std::sync::Arc<image::RgbaImage>, TextureBuffer<GlesTexture>)>,
}

impl Textures {
    pub fn new(colors: [[u8; 3]; 3]) -> Self {
        Self {
            colors,
            background: None,
            glyphs: None,
            revision: None,
            icons: HashMap::new(),
        }
    }

    pub fn update(
        &mut self,
        renderer: &mut GlesRenderer,
        items: &Items,
        layout: &PanelLayout,
        width: i32,
    ) -> Result<(), Box<dyn Error>> {
        let bar = items.slots_at(layout, width, true).map(|(bar, _, _)| bar);
        let key = (
            items.revision,
            bar.map_or(0, |bar| bar.size.w),
            bar.map_or(0, |bar| bar.size.h),
            bar.map_or(0, |bar| layout.indicator_background_style(bar.size).0),
        );
        if self.revision == Some(key) {
            return Ok(());
        }
        self.revision = Some(key);
        self.icons
            .retain(|id, _| items.entries.iter().any(|item| item.id == *id));
        let Some(bar) = bar else {
            self.background = None;
            return Ok(());
        };
        let [surface, ink, accent] = self.colors.map(super::svg::color);
        let options = resvg::usvg::Options::default();
        let (w, h) = (bar.size.w, bar.size.h);
        let (radius, _) = layout.indicator_background_style(bar.size);
        if self
            .background
            .as_ref()
            .is_none_or(|(size, _)| *size != (w, h, radius))
        {
            let svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}"><rect width="{w}" height="{h}" rx="{radius}" fill="{surface}"/></svg>"#
            );
            self.background = Some((
                (w, h, radius),
                super::svg_texture(renderer, &options, w as u32, h as u32, &svg)?,
            ));
        }
        if self.glyphs.is_none() {
            let mut glyph = |body: &str| {
                let svg = format!(
                    r#"<svg xmlns="http://www.w3.org/2000/svg" width="28" height="24">{body}</svg>"#
                );
                super::svg_texture(renderer, &options, 28, 24, &svg)
            };
            let dots = |color| {
                format!(
                    r#"<g fill="{color}"><circle cx="7" cy="12" r="2"/><circle cx="14" cy="12" r="2"/><circle cx="21" cy="12" r="2"/></g>"#
                )
            };
            self.glyphs = Some([
                glyph(&format!(
                    r#"<rect x="5" y="4" width="18" height="16" rx="4" stroke="{ink}" fill="none"/><circle cx="14" cy="12" r="2" fill="{ink}"/>"#
                ))?,
                glyph(&dots(&ink))?,
                glyph(&format!(
                    r#"<rect width="28" height="24" rx="7" fill="{accent}" opacity=".21"/>"#
                ))?,
                glyph(&format!(
                    r#"<rect width="28" height="24" rx="7" fill="{accent}" opacity=".36"/>"#
                ))?,
                glyph(&format!(
                    r#"<circle cx="24" cy="4" r="3" fill="{accent}"/>"#
                ))?,
            ]);
        }
        for item in &items.entries {
            if let Some(image) = &item.icon {
                if self
                    .icons
                    .get(&item.id)
                    .is_none_or(|(cached, _)| cached != image)
                {
                    self.icons.insert(
                        item.id,
                        (image.clone(), super::upload(renderer, (**image).clone())?),
                    );
                }
            } else {
                self.icons.remove(&item.id);
            }
        }
        Ok(())
    }

    pub fn elements(
        &self,
        items: &Items,
        layout: &PanelLayout,
        width: i32,
        hovered: Option<Action>,
        pressed: Option<Action>,
    ) -> impl Iterator<Item = TextureRenderElement<GlesTexture>> {
        items
            .slots(layout, width)
            .into_iter()
            .flat_map(move |(bar, count, per_page)| {
                let p = layout.tray_placement();
                let cell = p.scale_x(CELL).max(16);
                let inset = p.scale_x(GAP).max(4) / 2;
                let scale =
                    (f64::from(p.scale_x(24).min(p.scale_y(24)).min(bar.size.h - 2).max(1))) / 24.0;
                let extent = move |value: i32| (f64::from(value) * scale).round().max(1.0) as i32;
                let element =
                    move |texture: &TextureBuffer<GlesTexture>, x: i32, y: i32, w: i32, h: i32| {
                        super::scaled_texture_element(
                            (bar.loc + Point::new(x, y)).to_physical(1).to_f64(),
                            texture,
                            None,
                            (w, h).into(),
                            (extent(w), extent(h)).into(),
                        )
                    };
                let cells =
                    items
                        .cells(count, per_page)
                        .enumerate()
                        .flat_map(move |(index, action)| {
                            let x = inset + cell * index as i32;
                            let y = (bar.size.h - extent(24)) / 2;
                            let glyph_x = x + (cell - extent(28)) / 2;
                            let Some(glyphs) = &self.glyphs else {
                                return [None, None, None].into_iter().flatten();
                            };
                            let (icon, icon_width, icon_height, attention) = match action {
                                Action::Indicator(id) => {
                                    let (icon, width, height) = self.icons.get(&id).map_or(
                                        (&glyphs[0], 28, 24),
                                        |(image, tex)| {
                                            (tex, image.width() as i32, image.height() as i32)
                                        },
                                    );
                                    let attention = items
                                        .entries
                                        .iter()
                                        .find(|item| item.id == id)
                                        .is_some_and(|item| item.attention);
                                    (icon, width, height, attention)
                                }
                                _ => (&glyphs[1], 28, 24, false),
                            };
                            [
                                attention.then(|| element(&glyphs[4], glyph_x, y, 28, 24)),
                                Some(element(
                                    icon,
                                    x + (cell - extent(icon_width)) / 2,
                                    (bar.size.h - extent(icon_height)) / 2,
                                    icon_width,
                                    icon_height,
                                )),
                                (hovered == Some(action)).then(|| {
                                    element(
                                        &glyphs[if pressed == hovered { 3 } else { 2 }],
                                        glyph_x,
                                        y,
                                        28,
                                        24,
                                    )
                                }),
                            ]
                            .into_iter()
                            .flatten()
                        });
                let background = self.background.as_ref().map(|((w, h, _), tex)| {
                    super::scaled_texture_element(
                        bar.loc.to_physical(1).to_f64(),
                        tex,
                        Some(layout.indicator_background_style(bar.size).1),
                        (*w, *h).into(),
                        bar.size,
                    )
                });
                cells.chain(background)
            })
    }
}
