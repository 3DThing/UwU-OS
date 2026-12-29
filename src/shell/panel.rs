use super::{
    panel_motion::Slide,
    svg::{Color, color},
};
use std::{
    cell::Cell,
    error::Error,
    sync::Arc,
    time::{Duration, Instant},
};
use uwu_preferences::panels::{Panels, TrayModule};

use chrono::{Datelike, Local, Timelike};
use resvg::usvg;
use smithay::{
    backend::renderer::{
        element::texture::{TextureBuffer, TextureRenderElement},
        gles::{GlesRenderer, GlesTexture},
    },
    utils::{Logical, Point, Rectangle, Size},
};

use crate::shell::{
    Action, highlight, scaled_texture_element, svg_texture,
    tray::{Item, Tray},
};

#[derive(Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelLayout {
    height: u32,
    radius: u32,
    top: i32,
    margin: i32,
    button_width: u32,
    tray_width: u32,
    font_size: u32,
    font_family: String,
    logo_x: u32,
    logo_size: u32,
    label_x: u32,
    layout_x: u32,
    wifi_x: u32,
    bluetooth_x: u32,
    sound_x: u32,
    battery_x: u32,
    clock_margin: u32,
    #[serde(skip)]
    preferences: Panels,
    #[serde(skip)]
    viewport: Cell<(i32, i32)>,
    #[serde(skip)]
    visibility: Cell<(Slide, Slide)>,
    #[serde(skip)]
    pub reduced_motion: bool,
    #[serde(skip)]
    tray_envelope: Cell<Option<Rectangle<i32, Logical>>>,
    #[serde(skip)]
    smart_overlap: Cell<(bool, bool)>,
    #[serde(skip)]
    visibility_revision: Cell<u64>,
    #[serde(skip)]
    slots: Vec<(Item, i32, i32)>,
}

impl PanelLayout {
    #[cfg(test)]
    fn parse(json: &str, preferences: Panels) -> Result<Self, Box<dyn Error>> {
        preferences.validate()?;
        Ok(Self::template(json)?.configure(preferences))
    }

    pub(super) fn template(json: &str) -> Result<Self, Box<dyn Error>> {
        let layout: Self = serde_json::from_str(json)?;
        if !(24..=128).contains(&layout.height)
            || layout.radius > layout.height / 2
            || !(0..=256).contains(&layout.top)
            || !(0..=256).contains(&layout.margin)
            || !(80..=640).contains(&layout.button_width)
            || !(180..=960).contains(&layout.tray_width)
            || !(8..=layout.height / 2).contains(&layout.font_size)
            || !(1..=layout.height).contains(&layout.logo_size)
            || layout.logo_x > layout.button_width.saturating_sub(layout.logo_size)
            || layout.label_x >= layout.button_width
            || [
                layout.layout_x,
                layout.wifi_x,
                layout.bluetooth_x,
                layout.sound_x,
                layout.battery_x,
                layout.clock_margin,
            ]
            .iter()
            .any(|&value| value >= layout.tray_width)
            || layout.font_family.trim().is_empty()
            || !layout
                .font_family
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, ' ' | ',' | '-'))
        {
            return Err("Invalid panel geometry or font family".into());
        }
        let edges = [
            0,
            layout.wifi_x.saturating_sub(6),
            layout.bluetooth_x.saturating_sub(6),
            layout.sound_x.saturating_sub(6),
            layout.battery_x.saturating_sub(6),
            (layout.battery_x + 30).min(layout.tray_width),
            layout.tray_width,
        ];
        if edges.windows(2).any(|pair| pair[0] >= pair[1]) {
            return Err("Invalid tray module boundaries".into());
        }
        Ok(layout)
    }

    pub(super) fn configure(mut self, preferences: Panels) -> Self {
        let edges = [
            0,
            self.wifi_x.saturating_sub(6),
            self.bluetooth_x.saturating_sub(6),
            self.sound_x.saturating_sub(6),
            self.battery_x.saturating_sub(6),
            (self.battery_x + 30).min(self.tray_width),
            self.tray_width,
        ];
        let original = [
            self.layout_x,
            self.wifi_x,
            self.bluetooth_x,
            self.sound_x,
            self.battery_x,
            self.tray_width - self.clock_margin,
        ];
        let mut left = 0u32;
        if preferences.cooling_icon {
            self.slots.push((Item::Cooling, 0, 32));
            left = 32;
        }
        for module in &preferences.tray_modules {
            let index = TrayModule::ALL
                .iter()
                .position(|item| item == module)
                .expect("known tray module");
            let width = edges[index + 1].saturating_sub(edges[index]).max(1)
                + if *module == TrayModule::Power && preferences.battery_percent {
                    35
                } else {
                    0
                };
            let x = left + original[index].saturating_sub(edges[index]);
            match module {
                TrayModule::Layout => self.layout_x = x,
                TrayModule::Network => self.wifi_x = x,
                TrayModule::Bluetooth => self.bluetooth_x = x,
                TrayModule::Sound => self.sound_x = x,
                TrayModule::Power => self.battery_x = x,
                TrayModule::Calendar => {} // aligned to its own slot's right edge
            }
            self.slots
                .push((Item::ALL[index], left as i32, (left + width) as i32));
            left += width;
        }
        self.tray_width = left.max(1);
        // Keep the theme's normal button width; extend for longer user text.
        if preferences.menu_label.is_empty() {
            self.button_width = (self.logo_x * 2 + self.logo_size).max(self.height);
        } else {
            let approximate = (preferences.menu_label.chars().count() as u32 * self.font_size * 3
                / 5)
            .saturating_add(self.label_x + 12);
            self.button_width = self.button_width.max(approximate).min(640);
        }
        self.visibility.set((
            Slide::new(!preferences.menu.auto_hide || preferences.menu_smart_hide),
            Slide::new(!preferences.tray.auto_hide || preferences.tray_smart_hide),
        ));
        self.preferences = preferences;
        self
    }

    pub fn set_viewport(&self, size: Size<i32, Logical>) {
        self.viewport.set((size.w, size.h));
    }

    pub fn visibility_revision(&self) -> u64 {
        self.visibility_revision.get()
    }
    pub(crate) fn animating(&self) -> bool {
        let (menu, tray) = self.visibility.get();
        menu.active() || tray.active()
    }
    pub fn applications_enabled(&self) -> bool {
        self.preferences.application_indicators
    }

    fn menu_radius(&self) -> u32 {
        self.preferences
            .menu_appearance
            .radius(self.button_width, self.height)
    }

    fn tray_radius(&self) -> u32 {
        self.preferences
            .tray_appearance
            .radius(self.tray_width, self.height)
    }

    pub(crate) fn indicator_background_style(&self, size: Size<i32, Logical>) -> (i32, f32) {
        let radius = (f64::from(
            self.preferences
                .tray_appearance
                .radius(u32::MAX, self.height),
        ) * f64::from(size.h)
            / f64::from(self.height))
        .round() as i32;
        (
            radius.min(size.w / 2).min(size.h / 2).max(0),
            self.preferences.tray_appearance.opacity(),
        )
    }
    fn menu_placement(&self) -> uwu_preferences::panels::Placement {
        let mut placement = self.preferences.menu;
        // Smart Hide changes visibility, never the resting geometry.
        placement.auto_hide &= !self.preferences.menu_smart_hide;
        placement
    }

    pub fn tray_placement(&self) -> uwu_preferences::panels::Placement {
        let mut placement = self.preferences.tray;
        placement.auto_hide &= !self.preferences.tray_smart_hide;
        placement
    }

    pub(crate) fn set_preferences(&mut self, preferences: Panels) {
        let (mut menu, mut tray) = self.visibility.get();
        if !preferences.menu.auto_hide
            || preferences.menu_smart_hide != self.preferences.menu_smart_hide
        {
            menu = Slide::new(true);
        }
        if !preferences.tray.auto_hide
            || preferences.tray_smart_hide != self.preferences.tray_smart_hide
        {
            tray = Slide::new(true);
        }
        self.visibility.set((menu, tray));
        self.smart_overlap.set((false, false));
        self.preferences = preferences;
        self.visibility_revision
            .set(self.visibility_revision.get().wrapping_add(1));
    }

    /// Check only real panel bounds at their resting positions, not their
    /// translated (possibly off-screen) rectangles. The caller supplies
    /// output-local overlap with mapped windows; no client or timer lives here.
    pub(crate) fn update_smart_overlap(
        &self,
        size: Size<i32, Logical>,
        indicator_area: Option<Rectangle<i32, Logical>>,
        mut overlaps: impl FnMut(Rectangle<i32, Logical>) -> bool,
    ) {
        self.set_viewport(size);
        let menu = self.preferences.menu_smart_hide && overlaps(self.button_area());
        let tray = self.preferences.tray_smart_hide
            && (self.tray_area().is_some_and(&mut overlaps)
                || indicator_area.is_some_and(overlaps));
        self.smart_overlap.set((menu, tray));
    }

    fn area(
        &self,
        placement: uwu_preferences::panels::Placement,
        width: u32,
    ) -> Rectangle<i32, Logical> {
        let output = self.viewport.get();
        let extent = (
            placement.scale_x(width as i32),
            placement.scale_y(self.height as i32),
        );
        if extent.0 <= 0 || extent.1 <= 0 {
            return Rectangle::from_size((0, 0).into());
        }
        let origin = placement.origin(output, extent, (self.margin, self.top));
        let edge = placement.reveal_edge(output, (origin.0, origin.1, extent.0, extent.1));
        let safe_w = if placement.auto_hide && edge == uwu_preferences::panels::Edge::Top {
            output.0 - 2 * uwu_preferences::panels::TOP_CONTROL_INSET.min(output.0.max(0) / 4)
        } else {
            output.0
        };
        let safe_h = if placement.auto_hide && edge.vertical() {
            output.1 - uwu_preferences::panels::SIDE_TOP_INSET.min(output.1.max(0) / 4)
        } else {
            output.1
        };
        let fit = (f64::from(safe_w) / f64::from(extent.0))
            .min(f64::from(safe_h) / f64::from(extent.1))
            .min(1.0);
        let extent = (
            (f64::from(extent.0) * fit).floor() as i32,
            (f64::from(extent.1) * fit).floor() as i32,
        );
        if extent.0 <= 0 || extent.1 <= 0 {
            return Rectangle::from_size((0, 0).into());
        }
        let (x, y) = placement.origin(output, extent, (self.margin, self.top));
        let (x, y, w, h) = placement.protect_controls(output, (x, y, extent.0, extent.1));
        Rectangle::new((x, y).into(), (w, h).into())
    }

    pub fn button_area(&self) -> Rectangle<i32, Logical> {
        self.area(self.menu_placement(), self.button_width)
    }

    pub fn button_rect(&self) -> Rectangle<i32, Logical> {
        let slide = self.visibility.get().0;
        if !slide.visible() {
            return Rectangle::from_size((0, 0).into());
        }
        let mut rect = self.button_area();
        rect.loc += slide.offset(rect, self.viewport.get().into(), self.menu_placement());
        rect
    }

    pub fn tray_area(&self) -> Option<Rectangle<i32, Logical>> {
        if self.slots.is_empty() && !self.applications_enabled() {
            return None;
        }
        let rect = self.area(self.tray_placement(), self.tray_width);
        (!rect.size.is_empty()).then_some(rect)
    }

    pub fn tray_rect(&self) -> Option<Rectangle<i32, Logical>> {
        let (mut rect, offset) = self.visible_tray()?;
        rect.loc += offset;
        Some(rect)
    }

    pub(super) fn visible_tray(&self) -> Option<(Rectangle<i32, Logical>, Point<i32, Logical>)> {
        let slide = self.visibility.get().1;
        if !slide.visible() {
            return None;
        }
        let rect = self.tray_area()?;
        let offset = slide.offset(
            self.tray_envelope.get().unwrap_or(rect),
            self.viewport.get().into(),
            self.tray_placement(),
        );
        Some((rect, offset))
    }

    pub fn reserved_bounds(&self, size: Size<i32, Logical>) -> (i32, i32) {
        self.set_viewport(size);
        let mut top = 0;
        let mut bottom = size.h;
        for (placement, smart_hide, area) in [
            (
                self.menu_placement(),
                self.preferences.menu_smart_hide,
                Some(self.button_area()),
            ),
            (
                self.tray_placement(),
                self.preferences.tray_smart_hide,
                self.tray_area(),
            ),
        ] {
            let Some(rect) = area.filter(|rect| !rect.size.is_empty()) else {
                continue;
            };
            if placement.auto_hide || smart_hide {
                continue;
            }
            if placement.y == 0 {
                top = top.max(rect.loc.y + rect.size.h);
            }
            if placement.y == 100 {
                bottom = bottom.min(rect.loc.y);
            }
        }
        (top, bottom)
    }

    /// Notification placement is independent of the client work area.
    /// Keep the tray's resting area clear even while the slide is hidden.
    pub(crate) fn notification_bounds(
        &self,
        size: Size<i32, Logical>,
        indicator_area: Option<Rectangle<i32, Logical>>,
        column: (i32, i32),
    ) -> (i32, i32) {
        let (mut top, mut bottom) = self.reserved_bounds(size);
        for rect in self.tray_area().into_iter().chain(indicator_area) {
            if rect.size.is_empty()
                || rect.loc.x >= column.1
                || rect.loc.x + rect.size.w <= column.0
            {
                continue;
            }
            if self.tray_placement().y == 100 {
                // A bottom tray must not be covered by the stack either.
                bottom = bottom.min(rect.loc.y);
            } else {
                top = top.max(rect.loc.y + rect.size.h);
            }
        }
        (top, bottom)
    }

    pub fn update_visibility(
        &self,
        size: Size<i32, Logical>,
        point: Option<Point<f64, Logical>>,
        menu_open: bool,
        tray_open: bool,
        indicator_area: Option<Rectangle<i32, Logical>>,
    ) -> bool {
        self.update_visibility_at(
            Instant::now(),
            size,
            point,
            menu_open,
            tray_open,
            indicator_area,
        )
    }

    fn update_visibility_at(
        &self,
        now: Instant,
        size: Size<i32, Logical>,
        point: Option<Point<f64, Logical>>,
        menu_open: bool,
        tray_open: bool,
        indicator_area: Option<Rectangle<i32, Logical>>,
    ) -> bool {
        self.set_viewport(size);
        let (mut menu_slide, mut tray_slide) = self.visibility.get();
        let reveals = |placement: uwu_preferences::panels::Placement,
                       rect: Rectangle<i32, Logical>,
                       slide: Slide| {
            let output = (size.w, size.h);
            let area = (rect.loc.x, rect.loc.y, rect.size.w, rect.size.h);
            point.is_some_and(|point| {
                let p = (point.x, point.y);
                placement.reveals(output, area, p)
                    || (slide.targeting_visible() && placement.retains(output, area, p))
                    || (slide.visible() && {
                        let shift = slide.offset(rect, size, placement);
                        Rectangle::new(rect.loc + shift, rect.size)
                            .to_f64()
                            .contains(point)
                    })
            })
        };
        let (menu_overlap, tray_overlap) = self.smart_overlap.get();
        let menu_placement = self.menu_placement();
        let tray_placement = self.tray_placement();
        let menu = (!menu_placement.auto_hide && !self.preferences.menu_smart_hide)
            || menu_open
            || (self.preferences.menu_smart_hide && !menu_overlap)
            || reveals(menu_placement, self.button_area(), menu_slide);
        let tray_area = match (self.tray_area(), indicator_area) {
            (Some(a), Some(b)) => {
                let x = a.loc.x.min(b.loc.x);
                let y = a.loc.y.min(b.loc.y);
                let right = (a.loc.x + a.size.w).max(b.loc.x + b.size.w);
                let bottom = (a.loc.y + a.size.h).max(b.loc.y + b.size.h);
                Some(Rectangle::new(
                    (x, y).into(),
                    (right - x, bottom - y).into(),
                ))
            }
            (a, b) => a.or(b),
        };
        let tray = (!tray_placement.auto_hide && !self.preferences.tray_smart_hide)
            || tray_open
            || (self.preferences.tray_smart_hide && !tray_overlap)
            || tray_area.is_some_and(|rect| reveals(tray_placement, rect, tray_slide));
        let envelope_changed = self.tray_envelope.replace(tray_area) != tray_area;
        let update = |slide: &mut Slide, target| {
            if self.reduced_motion {
                let changed = slide.active() || slide.targeting_visible() != target;
                *slide = Slide::new(target);
                changed
            } else {
                slide.update(now, target)
            }
        };
        let menu_changed = update(&mut menu_slide, menu);
        let tray_changed = update(&mut tray_slide, tray);
        self.visibility.set((menu_slide, tray_slide));
        let changed = menu_changed || tray_changed || envelope_changed;
        if changed {
            self.visibility_revision
                .set(self.visibility_revision.get().wrapping_add(1));
        }
        changed
    }

    fn tray_slots(&self) -> impl Iterator<Item = (Item, i32, i32)> + '_ {
        self.slots.iter().copied()
    }

    pub fn adjacent_item(&self, open: Option<Item>, backwards: bool) -> Option<Item> {
        let n = self.slots.len();
        if n == 0 {
            return None;
        }
        let current = self.slots.iter().position(|s| Some(s.0) == open);
        let index = match (current, backwards) {
            (Some(i), true) => (i + n - 1) % n,
            (Some(i), false) => (i + 1) % n,
            (None, true) => n - 1,
            (None, false) => 0,
        };
        Some(self.slots[index].0)
    }
    fn has(&self, item: Item) -> bool {
        self.slots.iter().any(|slot| slot.0 == item)
    }

    pub(super) fn tray_hit(&self, point: Point<f64, Logical>) -> Option<Action> {
        let rect = self.tray_rect()?;
        if !rect.to_f64().contains(point) {
            return None;
        }
        let x =
            (point.x - f64::from(rect.loc.x)) * f64::from(self.tray_width) / f64::from(rect.size.w);
        Some(
            self.tray_slots()
                .find_map(|(item, left, right)| {
                    (f64::from(left)..f64::from(right))
                        .contains(&x)
                        .then_some(Action::TrayToggle(item))
                })
                .unwrap_or(Action::Ignore),
        )
    }

    pub fn menu_rect(
        &self,
        output: Size<i32, Logical>,
        (width, height): (i32, i32),
    ) -> Rectangle<i32, Logical> {
        let button = self.button_area();
        let above = button.loc.y - self.margin - 8;
        let below = output.h - button.loc.y - button.size.h - self.margin - 8;
        let down = below >= above;
        let available_width = (output.w - 2 * self.margin).max(0);
        let available_height = (if down { below } else { above }).max(0);
        let scale = (f64::from(available_width) / f64::from(width))
            .min(f64::from(available_height) / f64::from(height))
            .min(1.0);
        let w = (f64::from(width) * scale).floor() as i32;
        let h = (f64::from(height) * scale).floor() as i32;
        let x = button.loc.x.clamp(
            self.margin.min(output.w.max(0)),
            (output.w - w - self.margin).max(self.margin.min(output.w.max(0))),
        );
        let y = if down {
            button.loc.y + button.size.h + 8
        } else {
            button.loc.y - h - 8
        };
        Rectangle::new((x, y).into(), (w, h).into())
    }

    fn baseline(&self) -> u32 {
        self.height / 2 + self.font_size * 5 / 12
    }
}

pub fn until_next_minute() -> Duration {
    let now = Local::now();
    Duration::from_secs(u64::from(60 - now.second()))
        - Duration::from_nanos(u64::from(now.nanosecond()))
}

pub struct Panel {
    pub layout: PanelLayout,
    options: usvg::Options<'static>,
    ink: Color,
    accent: Color,
    buttons: Vec<TextureBuffer<GlesTexture>>,
    menu_background: TextureBuffer<GlesTexture>,
    tray_background: TextureBuffer<GlesTexture>,
    tray: TextureBuffer<GlesTexture>,
    minute: (u32, u32, u32, u32),
    tray_state: Option<u64>,
    tray_effects: Vec<(Item, i32, [TextureBuffer<GlesTexture>; 2])>,
}

impl Panel {
    pub fn new(
        renderer: &mut GlesRenderer,
        surface: [u8; 3],
        ink: [u8; 3],
        layout: PanelLayout,
        logo: &str,
        accent: [u8; 3],
        fonts: Arc<usvg::fontdb::Database>,
    ) -> Result<Self, Box<dyn Error>> {
        let options = usvg::Options {
            fontdb: fonts,
            ..Default::default()
        };
        let surface = color(surface);
        let ink = color(ink);
        usvg::Tree::from_str(logo, &options)?;
        let logo_x = layout.logo_x;
        let logo_y = (layout.height - layout.logo_size) / 2;
        let logo_size = layout.logo_size;
        let label_x = layout.label_x;
        let baseline = layout.baseline();
        let menu_label = super::svg::text(&layout.preferences.menu_label);
        let text_width = layout.button_width.saturating_sub(label_x + 6).max(1);
        let body = format!(
            r#"<svg x="{logo_x}" y="{logo_y}" width="{logo_size}" height="{logo_size}" viewBox="0 0 48 48">{}</svg>
               <svg x="{label_x}" y="0" width="{text_width}" height="{}" overflow="hidden"><text x="0" y="{baseline}" font-weight="600">{menu_label}</text></svg>"#,
            logo.split_once("<svg")
                .and_then(|(_, svg)| svg.split_once('>'))
                .and_then(|(_, inner)| inner.rsplit_once("</svg>"))
                .ok_or("Invalid UwU OS icon")?
                .0,
            layout.height,
        );
        let accent = color(accent);
        let menu_background = panel_background(
            renderer,
            &options,
            layout.button_width,
            layout.height,
            layout.menu_radius(),
            &surface,
        )?;
        let tray_background = panel_background(
            renderer,
            &options,
            layout.tray_width,
            layout.height,
            layout.tray_radius(),
            &surface,
        )?;
        let mut buttons = Vec::new();
        for (opacity, stroke) in [
            (0.0, "none"),
            (0.16, "none"),
            (0.33, "none"),
            (0.0, &*accent),
        ] {
            let width = layout.button_width - 2;
            let height = layout.height - 2;
            let radius = layout.menu_radius().saturating_sub(1);
            let content = format!(
                r#"<rect x="1" y="1" width="{width}" height="{height}" rx="{radius}" fill="{accent}" fill-opacity="{opacity}" stroke="{stroke}" stroke-width="2"/>{body}"#
            );
            buttons.push(rasterize(
                renderer,
                &options,
                &layout,
                layout.button_width,
                &ink,
                &content,
            )?);
        }
        let mut tray_effects = Vec::new();
        for (item, left, right) in layout
            .tray_slots()
            .filter(|(_, left, right)| right - left > 8)
        {
            let size = ((right - left - 6) as u32, layout.height - 6);
            tray_effects.push((
                item,
                left + 3,
                [
                    highlight(renderer, &options, size, 8, &accent, (0.18, false))?,
                    highlight(renderer, &options, size, 8, &accent, (0.34, false))?,
                ],
            ));
        }
        let now = Local::now();
        let tray = make_tray(
            renderer,
            &options,
            &layout,
            [&ink, &accent],
            now,
            &Tray::default(),
        )?;
        Ok(Self {
            layout,
            options,
            ink,
            accent,
            buttons,
            menu_background,
            tray_background,
            tray,
            minute: minute(now),
            tray_state: None,
            tray_effects,
        })
    }

    pub(crate) fn render_key(&self) -> ((u32, u32, u32, u32), Option<u64>) {
        (self.minute, self.tray_state)
    }

    pub fn update_tray(
        &mut self,
        renderer: &mut GlesRenderer,
        status: &Tray,
    ) -> Result<(), Box<dyn Error>> {
        let now = Local::now();
        let key = status.indicator_revision;
        if self.minute != minute(now) || self.tray_state != Some(key) {
            self.tray = make_tray(
                renderer,
                &self.options,
                &self.layout,
                [&self.ink, &self.accent],
                now,
                status,
            )?;
            self.minute = minute(now);
            self.tray_state = Some(key);
        }
        Ok(())
    }

    pub fn tray_markers(
        &self,
        active: Option<Item>,
        hovered: Option<Action>,
        pressed: Option<Action>,
    ) -> impl Iterator<Item = TextureRenderElement<GlesTexture>> {
        let bar = self.layout.tray_rect();
        self.tray_effects
            .iter()
            .filter_map(move |(item, x, effects)| {
                let bar = bar?;
                let action = Some(Action::TrayToggle(*item));
                let selected = active == Some(*item) || pressed == action;
                (selected || hovered == action).then(|| {
                    let source_width = self
                        .layout
                        .slots
                        .iter()
                        .find(|slot| slot.0 == *item)
                        .map_or(8, |slot| slot.2 - slot.1 - 6);
                    let source_height = self.layout.height as i32 - 6;
                    let sx = f64::from(bar.size.w) / f64::from(self.layout.tray_width);
                    let sy = f64::from(bar.size.h) / f64::from(self.layout.height);
                    scaled_texture_element(
                        (bar.loc
                            + Point::new(
                                (f64::from(*x) * sx).round() as i32,
                                (3.0 * sy).round() as i32,
                            ))
                        .to_physical(1)
                        .to_f64(),
                        &effects[usize::from(selected)],
                        None,
                        (source_width, source_height).into(),
                        (
                            (f64::from(source_width) * sx).round().max(1.0) as i32,
                            (f64::from(source_height) * sy).round().max(1.0) as i32,
                        )
                            .into(),
                    )
                })
            })
    }

    pub fn elements(
        &self,
        button_state: usize,
    ) -> impl Iterator<Item = TextureRenderElement<GlesTexture>> {
        let menu = (
            self.layout.button_rect(),
            &self.buttons[button_state],
            &self.menu_background,
            self.layout.button_width,
            self.layout.preferences.menu_appearance.opacity(),
        );
        let tray = self
            .layout
            .tray_rect()
            .filter(|_| !self.layout.slots.is_empty())
            .map(|rect| {
                (
                    rect,
                    &self.tray,
                    &self.tray_background,
                    self.layout.tray_width,
                    self.layout.preferences.tray_appearance.opacity(),
                )
            });
        std::iter::once(menu)
            .chain(tray)
            .filter(|(rect, _, _, _, _)| !rect.size.is_empty())
            .flat_map(move |(rect, foreground, background, width, opacity)| {
                let source = (width as i32, self.layout.height as i32).into();
                let loc = rect.loc.to_physical(1).to_f64();
                // Smithay consumes front-to-back elements. Only the cached
                // background receives the user opacity; glyphs stay intact.
                [
                    scaled_texture_element(loc, foreground, None, source, rect.size),
                    scaled_texture_element(loc, background, Some(opacity), source, rect.size),
                ]
            })
    }
}

fn minute(now: chrono::DateTime<Local>) -> (u32, u32, u32, u32) {
    (now.month(), now.day(), now.hour(), now.minute())
}

fn battery_icon(
    mode: uwu_preferences::power::Mode,
    percent: bool,
    charge: Option<(u32, bool)>,
    ink: &str,
    accent: &str,
) -> String {
    use std::fmt::Write;
    use uwu_preferences::power::Mode;
    let mut icon = String::new();
    let centered = percent && charge.is_some() && mode != Mode::Balanced;
    if !centered && mode != Mode::Balanced {
        // Leave a transparent gutter around the badge on any panel background.
        icon.push_str(r#"<clipPath id="batteryCorner"><path d="M-1 8H27V26H7V18H-1Z"/></clipPath><g clip-path="url(#batteryCorner)">"#);
    }
    icon.push_str(r#"<rect y="10" width="22" height="14" rx="3"/><path d="M25 15v4"/>"#);
    if let Some((level, charging)) = charge {
        let available = if centered { 6 } else { 18 };
        let fill = level.min(100) as f32 * available as f32 / 100.0;
        let segments = if centered {
            [(2, fill.min(3.0)), (17, (fill - 3.0).max(0.0))]
        } else {
            [(2, fill.floor()), (0, 0.0)]
        };
        for (x, width) in segments {
            if width > 0.0 {
                write!(
                    icon,
                    r#"<rect x="{x}" y="13" width="{width}" height="8" rx="1" fill="{accent}" stroke="none"/>"#
                )
                .unwrap();
            }
        }
        if centered && charging {
            write!(
                icon,
                r#"<path d="M-2 11L-6 18H-4L-5 23L-1.5 16H-3.5Z" fill="{ink}" stroke="none"/>"#
            )
            .unwrap();
        } else if charging {
            icon.push_str(r#"<path d="M10 12l-5 6h4l-2 4 6-7H9z"/>"#);
        }
    } else {
        icon.push_str(r#"<path d="M7 15l7 4m0-4-7 4" opacity=".55"/>"#);
    }
    if mode != Mode::Balanced {
        icon.push_str(if centered {
            r#"<g transform="translate(11 17) scale(.9)" fill="none" stroke-width="1.5">"#
        } else {
            r#"</g><g transform="translate(0 25)" fill="none" stroke-width="1.5">"#
        });
        icon.push_str(match mode {
            Mode::PowerSaver => r#"<path d="M-3.5 3.5C-6 0-3-3.5 0-3.5Q3-3.5 5-5Q5 5-1 4.5Q-2.5 4.5-3.5 3.5ZM-5 5L1.5-1"/>"#,
            Mode::Performance => r#"<path d="M0 5C-3 5-5 2-4-1L-2 .5Q0-2-1-5Q2-4 2.5 0L4-1Q5 4 0 5Z"/>"#,
            Mode::Balanced => unreachable!(),
        });
        icon.push_str("</g>");
    }
    if let (true, Some((level, _))) = (percent, charge) {
        write!(
            icon,
            r#"<text x="31" y="21.5" font-size="12" fill="{ink}" stroke="none">{level}%</text>"#
        )
        .unwrap();
    }
    icon
}

fn make_tray(
    renderer: &mut GlesRenderer,
    options: &usvg::Options<'_>,
    layout: &PanelLayout,
    [ink, accent]: [&str; 2],
    now: chrono::DateTime<Local>,
    tray: &Tray,
) -> Result<TextureBuffer<GlesTexture>, Box<dyn Error>> {
    let days = ["Пн", "Вт", "Ср", "Чт", "Пт", "Сб", "Вс"];
    let months = [
        "янв", "фев", "мар", "апр", "май", "июн", "июл", "авг", "сен", "окт", "ноя", "дек",
    ];
    let date = format!(
        "{}, {} {} · {}",
        days[now.weekday().num_days_from_monday() as usize],
        now.day(),
        months[now.month0() as usize],
        now.format("%H:%M")
    );
    let PanelLayout {
        layout_x,
        wifi_x,
        bluetooth_x,
        sound_x,
        battery_x,
        ..
    } = layout;
    let baseline = layout.baseline();
    let icon_y = layout.height as i32 / 2 - 17;
    let clock_x = layout
        .tray_slots()
        .find(|(item, _, _)| *item == Item::Calendar)
        .map_or(0, |(_, _, right)| {
            right.saturating_sub(layout.clock_margin as i32)
        });
    let network = &tray.status.network;
    let signal = network.active_signal.unwrap_or(0);
    let wifi = if network.wired {
        "M0 10h16v11H0zM4 23h8M8 21v2"
    } else if signal == 0 {
        "M0 13Q8 6 16 13M3 16Q8 11 13 16M8 22h.1M1 23L15 9"
    } else if signal < 35 {
        "M6 19Q8 17 10 19M8 22h.1"
    } else if signal < 70 {
        "M3 16Q8 11 13 16M6 19Q8 17 10 19M8 22h.1"
    } else {
        "M0 13Q8 6 16 13M3 16Q8 11 13 16M6 19Q8 17 10 19M8 22h.1"
    };
    let bluetooth = &tray.status.bluetooth;
    let bt_opacity = if bluetooth.powered { "1" } else { ".42" };
    let bt_dot = if bluetooth.connected {
        r#"<circle cx="13" cy="17" r="1" />"#
    } else {
        ""
    };
    let sound = tray.status.sound.current();
    let sound_wave = match sound {
        Some(sink) if !sink.muted && sink.volume > 0 => "M12 14q4 3 0 6",
        _ => "M12 14l5 6m0-6-5 6",
    };
    let battery = tray.status.power.battery.as_ref();
    let battery_body = battery_icon(
        tray.power_mode,
        layout.preferences.battery_percent,
        battery.map(|b| (b.percentage, b.state == 1)),
        ink,
        accent,
    );
    let code = tray.layout_code();
    let mut body = String::new();
    use std::fmt::Write;
    if layout.has(Item::Layout) {
        write!(body, r#"<text x="{layout_x}" y="{baseline}">{code}</text>"#)?;
    }
    body.push_str(&format!(r#"<g fill="none" stroke="{ink}" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">"#));
    if layout.has(Item::Cooling) {
        write!(
            body,
            r#"<g transform="translate(16 {})"><circle r="9"/><circle r="1.7" fill="{ink}" stroke="none"/>"#,
            icon_y + 17
        )?;
        for angle in [0, 90, 180, 270] {
            write!(
                body,
                r#"<path transform="rotate({angle})" d="M0-2C-6-4-2-9 2-6Q4-5 0-2Z" fill="{ink}" stroke="none"/>"#
            )?;
        }
        body.push_str("</g>");
    }
    if layout.has(Item::Network) {
        let opacity = if network.active_signal.is_some() || network.wired {
            "1"
        } else {
            ".45"
        };
        write!(
            body,
            r#"<path transform="translate({wifi_x} {icon_y})" opacity="{opacity}" d="{wifi}"/>"#
        )?;
    }
    if layout.has(Item::Bluetooth) {
        write!(
            body,
            r#"<g transform="translate({bluetooth_x} {icon_y})" opacity="{bt_opacity}"><path d="M0 12l9 9-5 5V8l5 5-9 9"/>{bt_dot}</g>"#
        )?;
    }
    if layout.has(Item::Sound) {
        write!(
            body,
            r#"<path transform="translate({sound_x} {icon_y})" d="M0 14h4l5-4v14l-5-4H0z {sound_wave}"/>"#
        )?;
    }
    if layout.has(Item::Power) {
        write!(
            body,
            r#"<g color="{ink}" transform="translate({battery_x} {icon_y})">{battery_body}</g>"#
        )?;
    }
    body.push_str("</g>");
    if layout.has(Item::Calendar) {
        let adjacent = layout
            .slots
            .windows(2)
            .any(|s| s[0].0 == Item::Power && s[1].0 == Item::Calendar);
        let (clock_x, anchor) = if layout.preferences.battery_percent
            && adjacent
            && let Some(b) = battery
        {
            // Noto Sans 12px tabular digits plus the percent glyph and an 8px gap.
            let digits = b.percentage.max(1).ilog10() + 1;
            (i32::try_from(*battery_x + 49 + 7 * digits)?, "start")
        } else {
            (clock_x, "end")
        };
        write!(
            body,
            r#"<text x="{clock_x}" y="{baseline}" text-anchor="{anchor}">{date}</text>"#
        )?;
    }
    rasterize(renderer, options, layout, layout.tray_width, ink, &body)
}

fn background_svg(width: u32, height: u32, radius: u32, surface: &str) -> String {
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}"><rect width="{width}" height="{height}" rx="{radius}" fill="{surface}"/></svg>"#
    )
}

fn panel_background(
    renderer: &mut GlesRenderer,
    options: &usvg::Options<'_>,
    width: u32,
    height: u32,
    radius: u32,
    surface: &str,
) -> Result<TextureBuffer<GlesTexture>, Box<dyn Error>> {
    svg_texture(
        renderer,
        options,
        width,
        height,
        &background_svg(width, height, radius, surface),
    )
}

fn foreground_svg(layout: &PanelLayout, width: u32, ink: &str, body: &str) -> String {
    let PanelLayout {
        height,
        font_family,
        font_size,
        ..
    } = layout;
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}">
          <g fill="{ink}" font-family="{font_family}" font-size="{font_size}">{body}</g>
        </svg>"#
    )
}

fn rasterize(
    renderer: &mut GlesRenderer,
    options: &usvg::Options<'_>,
    layout: &PanelLayout,
    width: u32,
    ink: &str,
    body: &str,
) -> Result<TextureBuffer<GlesTexture>, Box<dyn Error>> {
    svg_texture(
        renderer,
        options,
        width,
        layout.height,
        &foreground_svg(layout, width, ink, body),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    const DESIGN: &str = include_str!("../../Design/PinkPie/panel.json");

    #[test]
    fn power_icon_geometry_and_percentage() {
        use uwu_preferences::power::Mode;
        let old = PanelLayout::parse(DESIGN, Panels::default()).unwrap();
        let layout = PanelLayout::parse(
            DESIGN,
            Panels {
                battery_percent: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(layout.tray_width, old.tray_width + 35);
        for mode in Mode::ALL {
            for charging in [true, false] {
                let body = battery_icon(mode, true, Some((100, charging)), "#444", "#555");
                let plain = battery_icon(mode, false, Some((100, charging)), "#444", "#555");
                if mode == Mode::Balanced {
                    assert_eq!(body.split_once("<text").unwrap().0, plain);
                } else {
                    assert!(body.contains("translate(11 17)"));
                    assert!(plain.contains("translate(0 25)"));
                    assert!(!body.contains("batteryCorner"));
                    assert!(!body.contains("currentColor"));
                }
                assert!(body.contains("100%"));
                usvg::Tree::from_str(
                    &foreground_svg(&layout, 60, "#444", &body),
                    &usvg::Options::default(),
                )
                .unwrap();
            }
            assert!(!battery_icon(mode, false, Some((100, false)), "#444", "#555").contains('%'));
        }
    }

    #[test]
    fn independent_background_and_foreground_alpha() {
        let mut prefs = Panels::default();
        prefs.menu_appearance.background_opacity = 0;
        prefs.menu_appearance.corner_radius = 0;
        prefs.tray_appearance.background_opacity = 45;
        prefs.tray_appearance.corner_radius = 17;
        let layout = PanelLayout::parse(DESIGN, prefs).unwrap();
        let pixels = |svg: String| {
            let tree = usvg::Tree::from_str(&svg, &usvg::Options::default()).unwrap();
            let mut image = resvg::tiny_skia::Pixmap::new(60, 34).unwrap();
            resvg::render(
                &tree,
                resvg::tiny_skia::Transform::identity(),
                &mut image.as_mut(),
            );
            image
        };
        let square = pixels(background_svg(60, 34, layout.menu_radius(), "#ff0000"));
        let rounded = pixels(background_svg(60, 34, layout.tray_radius(), "#ff0000"));
        assert_eq!(square.data()[3], 255);
        assert_eq!(rounded.data()[3], 0);
        assert_eq!(rounded.data()[(17 * 60 + 30) * 4 + 3], 255);
        let foreground = pixels(foreground_svg(
            &layout,
            60,
            "#ffffff",
            r#"<rect x="20" y="12" width="10" height="10"/>"#,
        ));
        assert_eq!(foreground.data()[3], 0);
        assert_eq!(foreground.data()[(16 * 60 + 25) * 4 + 3], 255);
        assert_eq!(layout.preferences.menu_appearance.opacity(), 0.0);
        assert_eq!(
            layout.indicator_background_style((120, 51).into()),
            (25, 0.45)
        );
    }

    #[test]
    fn modules_reorder_and_hit_uses_scaled_geometry() {
        let mut prefs = Panels {
            cooling_icon: true,
            tray_modules: vec![TrayModule::Sound, TrayModule::Layout],
            ..Default::default()
        };
        prefs.tray.scale_percent = 150;
        let layout = PanelLayout::parse(DESIGN, prefs).unwrap();
        let size = (1440, 900).into();
        layout.set_viewport(size);
        let bar = layout.tray_rect().unwrap();
        assert_eq!(bar.size.h, 51);
        assert_eq!(
            layout.adjacent_item(Some(Item::Sound), true),
            Some(Item::Cooling)
        );
        for (item, left, right) in layout.tray_slots() {
            let x = f64::from(bar.loc.x)
                + f64::from(left + right) * 0.5 * f64::from(bar.size.w)
                    / f64::from(layout.tray_width);
            assert!(
                layout.tray_hit((x, f64::from(bar.loc.y) + 5.0).into())
                    == Some(Action::TrayToggle(item))
            );
        }
        assert_eq!(
            layout
                .tray_slots()
                .map(|(item, _, _)| item)
                .collect::<Vec<_>>(),
            vec![Item::Cooling, Item::Sound, Item::Layout]
        );
    }

    #[test]
    fn notifications_keep_clear_of_tray_even_when_hidden() {
        let mut prefs = Panels {
            menu_smart_hide: true,
            tray_smart_hide: true,
            ..Default::default()
        };
        prefs.tray.scale_percent = 150;
        let mut layout = PanelLayout::parse(DESIGN, prefs.clone()).unwrap();
        let size = (1440, 900).into();
        let column = (1064, 1428);
        layout.set_viewport(size);
        let tray = layout.tray_area().unwrap();
        let expected = (tray.loc.y + tray.size.h, 900);
        assert_eq!(layout.reserved_bounds(size), (0, 900));
        assert_eq!(layout.notification_bounds(size, None, column), expected);
        let now = Instant::now();
        layout.update_smart_overlap(size, None, |_| true);
        layout.update_visibility_at(now, size, None, false, false, None);
        layout.update_visibility_at(now + Duration::from_secs(1), size, None, false, false, None);
        assert!(layout.tray_rect().is_none());
        assert_eq!(layout.notification_bounds(size, None, column), expected);
        layout.update_visibility_at(
            now + Duration::from_secs(2),
            size,
            Some((f64::from(tray.loc.x + tray.size.w / 2), 1.0).into()),
            false,
            false,
            None,
        );
        layout.update_visibility_at(
            now + Duration::from_secs(3),
            size,
            Some((f64::from(tray.loc.x + tray.size.w / 2), 1.0).into()),
            false,
            false,
            None,
        );
        assert_eq!(layout.tray_rect(), Some(tray));
        assert_eq!(layout.notification_bounds(size, None, column), expected);

        prefs.tray.x = 0;
        layout.set_preferences(prefs.clone());
        assert_eq!(layout.notification_bounds(size, None, column), (0, 900));
        let indicator = Rectangle::new((1100, 10).into(), (90, 51).into());
        assert_eq!(
            layout.notification_bounds(size, Some(indicator), column),
            (61, 900)
        );

        prefs.tray.x = 100;
        prefs.tray.y = 100;
        layout.set_preferences(prefs);
        let tray = layout.tray_area().unwrap();
        assert_eq!(
            layout.notification_bounds(size, None, column),
            (0, tray.loc.y)
        );
    }

    #[test]
    fn smart_hide_preserves_panel_geometry_even_with_autohide_enabled() {
        for size in [(1440, 900).into(), (640, 480).into()] {
            for (x, y) in [(0, 0), (100, 0), (0, 40), (100, 40), (50, 100)] {
                let mut prefs = Panels::default();
                prefs.menu.x = x;
                prefs.menu.y = y;
                prefs.tray.x = 100 - x;
                prefs.tray.y = y;
                prefs.tray.scale_percent = 150;
                let mut layout = PanelLayout::parse(DESIGN, prefs.clone()).unwrap();
                layout.set_viewport(size);
                let before = (layout.button_area(), layout.tray_area());
                prefs.menu_smart_hide = true;
                prefs.tray_smart_hide = true;
                prefs.menu.auto_hide = true;
                prefs.tray.auto_hide = true;
                layout.set_preferences(prefs);
                assert_eq!((layout.button_area(), layout.tray_area()), before);
                assert_eq!(layout.reserved_bounds(size), (0, size.h));
                assert!(!layout.tray_placement().auto_hide);
                let now = Instant::now();
                layout.update_smart_overlap(size, None, |_| true);
                layout.update_visibility_at(now, size, None, false, false, None);
                layout.update_visibility_at(
                    now + Duration::from_secs(1),
                    size,
                    None,
                    false,
                    false,
                    None,
                );
                assert!(layout.button_rect().size.is_empty());
                assert!(layout.tray_rect().is_none());
                layout.update_smart_overlap(size, None, |_| false);
                layout.update_visibility_at(
                    now + Duration::from_secs(2),
                    size,
                    None,
                    false,
                    false,
                    None,
                );
                layout.update_visibility_at(
                    now + Duration::from_secs(3),
                    size,
                    None,
                    false,
                    false,
                    None,
                );
                assert_eq!((layout.button_rect(), layout.tray_rect()), before);
            }
        }
    }

    #[test]
    fn smart_hide_independent_overlap_reveal_and_popup() {
        let mut prefs = Panels {
            menu_smart_hide: true,
            tray_smart_hide: true,
            ..Default::default()
        };
        prefs.menu.auto_hide = true; // Smart Hide takes priority.
        let layout = PanelLayout::parse(DESIGN, prefs).unwrap();
        let size = (1440, 900).into();
        assert_eq!(layout.reserved_bounds(size), (0, 900));
        let menu = layout.button_area();
        let tray = layout.tray_area().unwrap();
        let now = Instant::now();
        let later = |seconds| now + Duration::from_secs(seconds);
        layout.update_smart_overlap(size, None, |_| false);
        assert!(
            !layout.update_visibility_at(now, size, None, false, false, None)
                || layout.tray_rect().is_some()
        );
        assert!(!layout.button_rect().size.is_empty());

        layout.update_smart_overlap(size, None, |rect| rect.overlaps(menu));
        layout.update_visibility_at(later(1), size, None, false, false, None);
        layout.update_visibility_at(later(2), size, None, false, false, None);
        assert!(layout.button_rect().size.is_empty());
        assert!(layout.tray_rect().is_some());

        let edge = (f64::from(menu.loc.x + menu.size.w / 2), 0.0).into();
        layout.update_visibility_at(later(3), size, Some(edge), false, false, None);
        layout.update_visibility_at(later(4), size, Some(edge), false, false, None);
        assert!(!layout.button_rect().size.is_empty());
        layout.update_visibility_at(later(5), size, None, true, false, None);
        layout.update_visibility_at(later(6), size, None, true, false, None);
        assert!(!layout.button_rect().size.is_empty());

        layout.update_smart_overlap(size, None, |rect| rect.overlaps(tray));
        layout.update_visibility_at(later(7), size, None, false, false, None);
        layout.update_visibility_at(later(8), size, None, false, false, None);
        assert!(!layout.button_rect().size.is_empty());
        assert!(layout.tray_rect().is_none());
        layout.update_visibility_at(later(9), size, None, false, true, None);
        layout.update_visibility_at(later(10), size, None, false, true, None);
        assert!(layout.tray_rect().is_some());

        layout.update_smart_overlap(size, None, |_| false);
        layout.update_visibility_at(later(11), size, None, false, false, None);
        assert!(!layout.animating());
        assert!(!layout.update_visibility_at(later(12), size, None, false, false, None));
    }

    #[test]
    fn smart_tray_includes_indicator_area_and_reset_restores_reservation() {
        let prefs = Panels {
            tray_smart_hide: true,
            ..Default::default()
        };
        let mut layout = PanelLayout::parse(DESIGN, prefs).unwrap();
        let size = (1440, 900).into();
        layout.set_viewport(size);
        let indicator = Rectangle::new((600, 5).into(), (90, 34).into());
        let now = Instant::now();
        layout.update_smart_overlap(size, Some(indicator), |rect| rect.overlaps(indicator));
        layout.update_visibility_at(now, size, None, false, false, Some(indicator));
        layout.update_visibility_at(
            now + Duration::from_secs(1),
            size,
            None,
            false,
            false,
            Some(indicator),
        );
        assert!(layout.tray_rect().is_none());
        assert!(!layout.button_rect().size.is_empty());
        layout.set_preferences(Panels::default());
        assert!(layout.tray_rect().is_some());
        assert!(layout.reserved_bounds(size).0 > 0);
    }

    #[test]
    fn independent_autohide_and_bottom_popup() {
        let mut prefs = Panels::default();
        prefs.menu.auto_hide = true;
        prefs.menu.y = 100;
        let layout = PanelLayout::parse(DESIGN, prefs).unwrap();
        let size = (1440, 900).into();
        let (top, bottom) = layout.reserved_bounds(size);
        assert!(top > 0);
        assert_eq!(bottom, 900);
        assert!(layout.button_rect().size.is_empty());
        assert!(layout.tray_rect().is_some());
        let now = Instant::now();
        assert!(layout.update_visibility_at(
            now,
            size,
            Some((20.0, 899.0).into()),
            false,
            false,
            None
        ));
        layout.update_visibility_at(
            now + Duration::from_secs(1),
            size,
            Some((20.0, 899.0).into()),
            false,
            false,
            None,
        );
        let button = layout.button_rect();
        assert!(!button.size.is_empty());
        assert!(
            layout
                .menu_rect(size, crate::shell::menu::Layout::builtin().size)
                .loc
                .y
                < button.loc.y
        );
        assert!(layout.update_visibility_at(
            now + Duration::from_secs(2),
            size,
            None,
            false,
            false,
            None
        ));
        layout.update_visibility_at(now + Duration::from_secs(3), size, None, false, false, None);
        assert!(layout.button_rect().size.is_empty());
        assert!(layout.tray_rect().is_some());
    }
}
