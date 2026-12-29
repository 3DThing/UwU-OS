//! User-owned panel configuration shared by the shell and Settings.
//! Positions are percentages of the available screen travel, not pixels.
use serde::{Deserialize, Serialize};
use std::io;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Edge {
    Bottom,
    Top,
    Left,
    Right,
}

impl Edge {
    pub const ALL: [Self; 4] = [Self::Bottom, Self::Top, Self::Left, Self::Right];
    pub fn vertical(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Bottom => "Снизу",
            Self::Top => "Сверху",
            Self::Left => "Слева",
            Self::Right => "Справа",
        }
    }
}

/// Logical pixels; protect window controls at the top corners independently
/// of the panel scale, and require contact with the actual screen edge.
pub const REVEAL_STRIP: i32 = 2;
pub const TOP_CONTROL_INSET: i32 = 112;
pub const SIDE_TOP_INSET: i32 = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(from = "PlacementWire")]
pub struct Placement {
    pub x: u8,
    pub y: u8,
    #[serde(default)]
    pub auto_hide: bool,
    pub scale_percent: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edge: Option<Edge>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlacementWire {
    x: u8,
    y: u8,
    #[serde(default)]
    auto_hide: bool,
    #[serde(default)]
    scale_percent: Option<u8>,
    #[serde(default)]
    edge: Option<Edge>,
    #[serde(default)]
    width_percent: Option<u8>,
    #[serde(default)]
    height_percent: Option<u8>,
}

impl From<PlacementWire> for Placement {
    fn from(wire: PlacementWire) -> Self {
        // Preserve the old height if customized, otherwise the old width.
        let scale_percent = wire
            .scale_percent
            .or(wire.height_percent.filter(|value| *value != 100))
            .or(wire.width_percent)
            .or(wire.height_percent)
            .unwrap_or(100);
        Self {
            x: wire.x,
            y: wire.y,
            auto_hide: wire.auto_hide,
            scale_percent,
            edge: wire.edge,
        }
    }
}

impl Placement {
    pub const fn new(x: u8, y: u8) -> Self {
        Self {
            x,
            y,
            auto_hide: false,
            scale_percent: 100,
            edge: None,
        }
    }

    pub fn validate(self) -> io::Result<()> {
        if !(50..=150).contains(&self.scale_percent) {
            return Err(io::Error::other(
                "Panel size must be within 50..=150 percent",
            ));
        }
        if self.x > 100 || self.y > 100 {
            return Err(io::Error::other("Panel position must be within 0..=100"));
        }
        Ok(())
    }

    pub fn scale_x(self, value: i32) -> i32 {
        (f64::from(value) * f64::from(self.scale_percent) / 100.0).round() as i32
    }

    pub fn scale_y(self, value: i32) -> i32 {
        (f64::from(value) * f64::from(self.scale_percent) / 100.0).round() as i32
    }

    /// Keep a horizontal panel within its output, even on a small display.
    pub fn origin(self, output: (i32, i32), extent: (i32, i32), margin: (i32, i32)) -> (i32, i32) {
        let coordinate = |output: i32, extent: i32, margin: i32, percent: u8| {
            let travel = (output - extent).max(0);
            let margin = margin.clamp(0, travel / 2);
            margin + (f64::from(travel - 2 * margin) * f64::from(percent) / 100.0).round() as i32
        };
        (
            coordinate(output.0, extent.0, margin.0, self.x),
            coordinate(output.1, extent.1, margin.1, self.y),
        )
    }

    pub fn dock_edge(self) -> Edge {
        self.edge.unwrap_or_else(|| {
            [
                (self.y, Edge::Top),
                (100u8.saturating_sub(self.y), Edge::Bottom),
                (self.x, Edge::Left),
                (100u8.saturating_sub(self.x), Edge::Right),
            ]
            .into_iter()
            .min_by_key(|(distance, _)| *distance)
            .unwrap()
            .1
        })
    }

    pub fn along(self) -> u8 {
        if self.dock_edge().vertical() {
            self.y
        } else {
            self.x
        }
    }

    pub fn set_edge(&mut self, edge: Edge) {
        let along = self.along();
        self.edge = Some(edge);
        match edge {
            Edge::Bottom => {
                self.x = along;
                self.y = 100;
            }
            Edge::Top => {
                self.x = along;
                self.y = 0;
            }
            Edge::Left => {
                self.x = 0;
                self.y = along;
            }
            Edge::Right => {
                self.x = 100;
                self.y = along;
            }
        }
    }

    pub fn reveal_edge(self, output: (i32, i32), rect: (i32, i32, i32, i32)) -> Edge {
        if let Some(edge) = self.edge {
            return edge;
        }
        if self.y == 0 {
            return Edge::Top;
        }
        if self.y == 100 {
            return Edge::Bottom;
        }
        if self.x == 0 {
            return Edge::Left;
        }
        if self.x == 100 {
            return Edge::Right;
        }
        let (x, y, w, h) = rect;
        [
            (y, Edge::Top),
            (output.1 - y - h, Edge::Bottom),
            (x, Edge::Left),
            (output.0 - x - w, Edge::Right),
        ]
        .into_iter()
        .min_by_key(|(distance, _)| *distance)
        .unwrap()
        .1
    }

    /// Keep a top auto-hidden panel clear of the normal titlebar controls.
    /// The same adjusted bounds are used by rendering, activation and input.
    pub fn protect_controls(
        self,
        output: (i32, i32),
        rect: (i32, i32, i32, i32),
    ) -> (i32, i32, i32, i32) {
        let (mut x, mut y, w, h) = rect;
        if self.auto_hide {
            match self.reveal_edge(output, rect) {
                Edge::Top => {
                    let inset = TOP_CONTROL_INSET.min((output.0 - w).max(0) / 2);
                    x = x.clamp(inset, (output.0 - w - inset).max(inset));
                }
                Edge::Left | Edge::Right => {
                    y = y.max(SIDE_TOP_INSET.min((output.1 - h).max(0)));
                }
                Edge::Bottom => {}
            }
        }
        (x, y, w, h)
    }

    /// A hidden panel activates only on the two-logical-pixel screen edge
    /// projected from its bounds, not over the covered application.
    pub fn reveals(
        self,
        output: (i32, i32),
        rect: (i32, i32, i32, i32),
        point: (f64, f64),
    ) -> bool {
        let (x, y, w, h) = rect;
        if w <= 0 || h <= 0 || output.0 <= 0 || output.1 <= 0 {
            return false;
        }
        let (px, py) = point;
        let edge = self.reveal_edge(output, rect);
        let x_in = px >= f64::from(x) && px < f64::from(x + w);
        let y_in = py >= f64::from(y) && py < f64::from(y + h);
        match edge {
            Edge::Top => x_in && py >= 0.0 && py < f64::from(REVEAL_STRIP),
            Edge::Bottom => {
                x_in && py >= f64::from(output.1 - REVEAL_STRIP) && py < f64::from(output.1)
            }
            Edge::Left => y_in && px >= 0.0 && px < f64::from(REVEAL_STRIP),
            Edge::Right => {
                y_in && px >= f64::from(output.0 - REVEAL_STRIP) && px < f64::from(output.0)
            }
        }
    }

    /// Once shown, retain the panel and the narrow approach corridor to it,
    /// so the pointer can travel from the trigger to its actual buttons.
    pub fn retains(
        self,
        output: (i32, i32),
        rect: (i32, i32, i32, i32),
        point: (f64, f64),
    ) -> bool {
        let (x, y, w, h) = rect;
        if w <= 0 || h <= 0 {
            return false;
        }
        let (px, py) = point;
        let (left, top, right, bottom) = match self.reveal_edge(output, rect) {
            Edge::Top => (x - 4, 0, x + w + 4, y + h + 4),
            Edge::Bottom => (x - 4, y - 4, x + w + 4, output.1),
            Edge::Left => (0, y - 4, x + w + 4, y + h + 4),
            Edge::Right => (x - 4, y - 4, output.0, y + h + 4),
        };
        px >= f64::from(left.max(0))
            && px < f64::from(right.min(output.0))
            && py >= f64::from(top.max(0))
            && py < f64::from(bottom.min(output.1))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrayModule {
    Layout,
    Network,
    Bluetooth,
    Sound,
    Power,
    Calendar,
}
impl TrayModule {
    pub const ALL: [Self; 6] = [
        Self::Layout,
        Self::Network,
        Self::Bluetooth,
        Self::Sound,
        Self::Power,
        Self::Calendar,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Layout => "Раскладка клавиатуры",
            Self::Network => "Сеть",
            Self::Bluetooth => "Bluetooth",
            Self::Sound => "Звук",
            Self::Power => "Батарея",
            Self::Calendar => "Часы и календарь",
        }
    }
}

/// Stable identity and display name advertised by a StatusNotifierItem.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct IndicatorDescriptor {
    pub key: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct IndicatorRule {
    pub item: IndicatorDescriptor,
    pub visible: bool,
}

/// The settings client and compositor share a session-local catalog, never
/// executable commands or private D-Bus connection identifiers.
fn catalog_path(socket: &std::path::Path) -> io::Result<std::path::PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .ok_or_else(|| io::Error::other("No runtime directory"))?;
    let name = socket
        .file_name()
        .ok_or_else(|| io::Error::other("No Wayland socket"))?;
    let mut filename = std::ffi::OsString::from("uwu-tray-");
    filename.push(name);
    filename.push(".json");
    Ok(std::path::PathBuf::from(runtime).join(filename))
}

pub fn publish_indicators(
    socket: &std::path::Path,
    items: &[IndicatorDescriptor],
) -> io::Result<()> {
    use std::io::Write;
    let path = catalog_path(socket)?;
    let mut file = tempfile::NamedTempFile::new_in(path.parent().expect("runtime directory"))?;
    serde_json::to_writer(&mut file, items)?;
    file.flush()?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

pub fn available_indicators() -> io::Result<Vec<IndicatorDescriptor>> {
    let socket = std::env::var_os("WAYLAND_DISPLAY")
        .ok_or_else(|| io::Error::other("No Wayland session"))?;
    let path = catalog_path(std::path::Path::new(&socket))?;
    match std::fs::read(path) {
        Ok(data) => Ok(serde_json::from_slice(&data)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

/// Behaviour is separate from geometry shared with the menu and tray.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DockBehavior {
    pub hover_preview: bool,
    pub preview_delay_ms: u16,
    pub click_minimizes: bool,
    pub group_click_preview: bool,
    pub middle_click_new_window: bool,
    pub smart_hide: bool,
    pub animations: bool,
    pub magnification: bool,
    pub magnification_percent: u8,
    pub launch_bounce: bool,
    pub adaptive_scale: bool,
    pub minimum_scale: u8,
    pub show_trash: bool,
    pub show_indicators: bool,
    pub show_separator: bool,
    pub background_opacity: u8,
    pub corner_radius: u8,
}

impl Default for DockBehavior {
    fn default() -> Self {
        Self {
            hover_preview: true,
            preview_delay_ms: 350,
            click_minimizes: true,
            group_click_preview: true,
            middle_click_new_window: true,
            smart_hide: false,
            animations: true,
            magnification: false,
            magnification_percent: 150,
            launch_bounce: false,
            adaptive_scale: false,
            minimum_scale: 65,
            show_trash: true,
            show_indicators: true,
            show_separator: false,
            background_opacity: 100,
            corner_radius: 24,
        }
    }
}

/// Appearance of a system panel, independent from its icons and placement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PanelAppearance {
    pub background_opacity: u8,
    pub corner_radius: u8,
}

impl Default for PanelAppearance {
    fn default() -> Self {
        Self {
            background_opacity: 100,
            corner_radius: 17,
        }
    }
}

impl PanelAppearance {
    pub fn opacity(self) -> f32 {
        f32::from(self.background_opacity) / 100.0
    }

    pub fn radius(self, width: u32, height: u32) -> u32 {
        u32::from(self.corner_radius).min(width / 2).min(height / 2)
    }

    fn validate(self) -> io::Result<()> {
        if self.background_opacity > 100 || self.corner_radius > 32 {
            return Err(io::Error::other("Invalid system panel appearance"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Panels {
    pub menu: Placement,
    pub tray: Placement,
    /// Smart Hide is independent of ordinary auto-hide and takes priority
    /// when both are enabled. These flags default to false for old profiles.
    pub menu_smart_hide: bool,
    pub tray_smart_hide: bool,
    pub menu_appearance: PanelAppearance,
    pub tray_appearance: PanelAppearance,
    pub dock: Placement,
    pub dock_behavior: DockBehavior,
    pub menu_label: String,
    pub tray_modules: Vec<TrayModule>,
    pub battery_percent: bool,
    pub cooling_icon: bool,
    pub application_indicators: bool,
    pub indicator_rules: Vec<IndicatorRule>,
}

impl Default for Panels {
    fn default() -> Self {
        Self {
            menu: Placement::new(0, 0),
            tray: Placement::new(100, 0),
            menu_smart_hide: false,
            tray_smart_hide: false,
            menu_appearance: PanelAppearance::default(),
            tray_appearance: PanelAppearance::default(),
            dock: Placement::new(50, 100),
            dock_behavior: DockBehavior::default(),
            menu_label: "Приложения".into(),
            tray_modules: TrayModule::ALL.to_vec(),
            battery_percent: false,
            cooling_icon: false,
            application_indicators: true,
            indicator_rules: Vec::new(),
        }
    }
}

impl Panels {
    pub fn validate(&self) -> io::Result<()> {
        self.menu.validate()?;
        self.tray.validate()?;
        self.dock.validate()?;
        self.menu_appearance.validate()?;
        self.tray_appearance.validate()?;
        if self.dock_behavior.preview_delay_ms > 2000 {
            return Err(io::Error::other(
                "Dock preview delay must be within 0..=2000 ms",
            ));
        }
        let dock = self.dock_behavior;
        if !(50..=150).contains(&dock.minimum_scale)
            || !(20..=100).contains(&dock.background_opacity)
            || dock.corner_radius > 32
            || !(110..=160).contains(&dock.magnification_percent)
        {
            return Err(io::Error::other("Invalid DockBar appearance"));
        }
        if self.menu_label.chars().count() > 48 || self.menu_label.chars().any(char::is_control) {
            return Err(io::Error::other("Invalid system menu label"));
        }
        let mut seen = std::collections::HashSet::new();
        if self.tray_modules.iter().any(|module| !seen.insert(*module)) {
            return Err(io::Error::other("Duplicate tray module"));
        }
        let mut keys = std::collections::HashSet::new();
        if self.indicator_rules.len() > 1024
            || self.indicator_rules.iter().any(|rule| {
                let item = &rule.item;
                item.key.is_empty()
                    || item.key.chars().count() > 256
                    || item.title.chars().count() > 128
                    || !keys.insert(&item.key)
            })
        {
            return Err(io::Error::other("Invalid application indicator rules"));
        }
        Ok(())
    }

    /// Keep explicit rules for inactive applications, and append newly discovered
    /// indicators in registration order. This list is edited only on user action.
    pub fn rules_with_catalog(&self, items: &[IndicatorDescriptor]) -> Vec<IndicatorRule> {
        let mut rules = self.indicator_rules.clone();
        for item in items {
            if let Some(rule) = rules.iter_mut().find(|rule| rule.item.key == item.key) {
                rule.item.title.clone_from(&item.title);
            } else if rules.len() < 1024 {
                rules.push(IndicatorRule {
                    item: item.clone(),
                    visible: true,
                });
            }
        }
        rules
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn placement_is_independent_of_resolution() {
        let p = Placement::new(100, 100);
        assert_eq!(p.origin((1440, 900), (200, 36), (12, 8)), (1228, 856));
        assert_eq!(p.origin((800, 600), (200, 36), (12, 8)), (588, 556));
        assert!(p.reveals((800, 600), (588, 556, 200, 36), (700.0, 599.0)));
        assert!(!p.reveals((800, 600), (588, 556, 200, 36), (300.0, 599.0)));
    }
    #[test]
    fn activation_does_not_cover_window_controls() {
        let mut p = Placement::new(100, 0);
        p.auto_hide = true;
        let rect = p.protect_controls((1440, 900), (1138, 10, 290, 34));
        assert_eq!(rect, (1038, 10, 290, 34));
        assert!(!p.reveals((1440, 900), rect, (1200.0, 20.0)));
        assert!(!p.reveals((1440, 900), rect, (1439.0, 0.0)));
        assert!(p.reveals((1440, 900), rect, (1200.0, 1.0)));
        assert!(p.retains((1440, 900), rect, (1200.0, 20.0)));
    }

    #[test]
    fn dock_side_keeps_position_along_edge() {
        let mut p = Placement::new(70, 100);
        p.set_edge(Edge::Left);
        assert_eq!((p.x, p.y), (0, 70));
        p.set_edge(Edge::Top);
        assert_eq!((p.x, p.y), (70, 0));
    }

    #[test]
    fn size_and_indicator_rules_are_preserved() {
        let mut panels = Panels::default();
        panels.dock.scale_percent = 125;
        assert_eq!(panels.dock.scale_x(80), 100);
        assert_eq!(panels.dock.scale_y(80), 100);
        let old: Placement =
            serde_json::from_str(r#"{"x":50,"y":100,"width_percent":125,"height_percent":75}"#)
                .unwrap();
        assert_eq!(old.scale_percent, 75);
        let old: Placement =
            serde_json::from_str(r#"{"x":50,"y":100,"width_percent":125,"height_percent":100}"#)
                .unwrap();
        assert_eq!(old.scale_percent, 125);
        assert!(
            !serde_json::to_string(&old)
                .unwrap()
                .contains("width_percent")
        );
        let item = IndicatorDescriptor {
            key: "music".into(),
            title: "Music".into(),
        };
        panels.indicator_rules = vec![IndicatorRule {
            item: item.clone(),
            visible: false,
        }];
        assert!(!panels.rules_with_catalog(&[item])[0].visible);
        let decoded: Panels =
            serde_json::from_str(&serde_json::to_string(&panels).unwrap()).unwrap();
        assert_eq!(panels, decoded);
    }

    #[test]
    fn panel_appearance_is_independent_and_validated() {
        let mut panels: Panels = serde_json::from_str("{}").unwrap();
        assert_eq!(panels.menu_appearance, PanelAppearance::default());
        panels.menu_appearance.background_opacity = 0;
        panels.menu_appearance.corner_radius = 0;
        panels.tray_appearance.background_opacity = 45;
        panels.tray_appearance.corner_radius = 32;
        assert!(panels.validate().is_ok());
        assert_eq!(panels.menu_appearance.opacity(), 0.0);
        assert_eq!(panels.tray_appearance.radius(290, 34), 17);
        let decoded: Panels =
            serde_json::from_str(&serde_json::to_string(&panels).unwrap()).unwrap();
        assert_eq!(decoded, panels);
        panels.tray_appearance.background_opacity = 101;
        assert!(panels.validate().is_err());
        panels.tray_appearance.background_opacity = 100;
        panels.menu_appearance.corner_radius = 33;
        assert!(panels.validate().is_err());
    }

    #[test]
    fn defaults_migrate_and_duplicate_modules_are_rejected() {
        let mut panels: Panels = serde_json::from_str("{}").unwrap();
        assert_eq!(panels, Panels::default());
        panels.tray_modules.push(TrayModule::Sound);
        assert!(panels.validate().is_err());
    }
}
