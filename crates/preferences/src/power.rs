//! A stored choice, independent of the drivers present on the current host.
use crate::{Preferences, panels::Panels};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    PowerSaver,
    #[default]
    Balanced,
    Performance,
}

impl Mode {
    pub const ALL: [Self; 3] = [Self::PowerSaver, Self::Balanced, Self::Performance];

    pub fn id(self) -> &'static str {
        match self {
            Self::PowerSaver => "power-saver",
            Self::Balanced => "balanced",
            Self::Performance => "performance",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::PowerSaver => "Энергосбережение",
            Self::Balanced => "Сбалансированный",
            Self::Performance => "Производительность",
        }
    }

    pub fn effects(self) -> bool {
        self == Self::Balanced
    }

    pub fn select(self) -> std::io::Result<()> {
        Preferences::edit(|prefs| {
            prefs.power_mode = self;
            Ok(())
        })
    }

    // Only transform the compositor's copy. Never persist these overrides.
    pub fn panels(self, mut panels: Panels) -> Panels {
        if !self.effects() {
            panels.menu_appearance.background_opacity = 100;
            panels.tray_appearance.background_opacity = 100;
            let dock = &mut panels.dock_behavior;
            dock.background_opacity = 100;
            dock.animations = false;
            dock.launch_bounce = false;
            dock.magnification = false;
            dock.hover_preview = false;
        }
        panels
    }

    pub fn window_duration(self, configured: Option<u16>) -> Option<u16> {
        if self.effects() { configured } else { Some(0) }
    }
}

#[test]
fn overrides_are_reversible() {
    let mut prefs: Preferences = serde_json::from_str("{}").unwrap();
    assert_eq!(prefs.power_mode, Mode::Balanced);
    prefs.panels.dock_behavior.magnification = true;
    prefs.panels.menu_appearance.background_opacity = 45;
    for mode in Mode::ALL {
        let p = mode.panels(prefs.panels.clone());
        assert_eq!(p.dock_behavior.magnification, mode.effects());
        assert_eq!(
            p.menu_appearance.background_opacity,
            if mode.effects() { 45 } else { 100 }
        );
        assert_eq!(
            mode.window_duration(Some(250)),
            Some(if mode.effects() { 250 } else { 0 })
        );
        assert_eq!(serde_json::to_value(mode).unwrap(), mode.id());
    }
    assert_eq!(prefs.panels.menu_appearance.background_opacity, 45);
}

/// Zero selects the driver minimum independently for each policy.
pub const MINIMUM: u8 = 0;
pub const DEFAULT_LIMIT: u8 = 60;
pub fn valid_limit(value: u8) -> bool {
    value <= 100 && value.is_multiple_of(10)
}

impl Preferences {
    pub fn saver_limit(&self) -> u8 {
        self.saver_cpu_percent
            .filter(|v| valid_limit(*v))
            .unwrap_or(DEFAULT_LIMIT)
    }
}

pub fn saver_target(min: u64, normal: u64, percent: u8) -> u64 {
    (normal * u64::from(percent) / 100).max(min)
}

pub fn cpu_target(p: &std::path::Path, mode: Mode, percent: u8) -> Option<(u64, u64)> {
    let number = |key: &str| {
        std::fs::read_to_string(p.join(key))
            .ok()?
            .trim()
            .parse::<u64>()
            .ok()
    };
    let min = number("cpuinfo_min_freq")?;
    let max = number("cpuinfo_max_freq").filter(|n| *n >= min)?;
    let normal = number("base_frequency").unwrap_or(max).clamp(min, max);
    let target = match mode {
        Mode::Performance => max,
        Mode::Balanced => normal,
        Mode::PowerSaver => saver_target(min, normal, percent),
    };
    Some((min, target))
}

#[test]
fn saved_limit() {
    let mut p: Preferences = serde_json::from_str("{}").unwrap();
    assert_eq!(p.saver_limit(), 60);
    assert!(p.saver_cpu_cores.is_none());
    p.saver_cpu_cores = std::num::NonZeroU32::new(1);
    p.saver_cpu_percent = Some(40);
    let restored: Preferences = serde_json::from_value(serde_json::to_value(p).unwrap()).unwrap();
    assert_eq!(restored.saver_limit(), 40);
    assert_eq!(restored.saver_cpu_cores.unwrap().get(), 1);
    assert!(!valid_limit(1) && !valid_limit(110));
}

pub const CORE_COUNT: &str = "/run/uwu-power-cores";

// Offline CPUs can lose their topology directory. Group only online threads,
// using the kernel's sibling list as a package-independent identity.
pub fn online_cores(root: &std::path::Path) -> std::io::Result<Vec<Vec<u32>>> {
    use std::{collections::BTreeMap, fs, io};
    let invalid = || io::Error::other("Invalid CPU topology");
    let mut groups = BTreeMap::<String, Vec<u32>>::new();
    for span in fs::read_to_string(root.join("online"))?.trim().split(',') {
        let (a, b) = span.split_once('-').unwrap_or((span, span));
        let parse = |s: &str| s.parse::<u32>().map_err(|_| invalid());
        for id in parse(a)?..=parse(b)? {
            let path = root.join(format!("cpu{id}/topology"));
            let key = fs::read_to_string(path.join("core_cpus_list"))
                .or_else(|_| fs::read_to_string(path.join("thread_siblings_list")))?;
            if key.trim().is_empty() {
                return Err(invalid());
            }
            groups.entry(key).or_default().push(id);
        }
    }
    let mut cores: Vec<_> = groups.into_values().collect();
    cores.sort_unstable_by_key(|g| g[0]);
    if cores.is_empty() {
        return Err(invalid());
    }
    Ok(cores)
}

/// Minutes without input. Zero disables a timer. No automatic actions until
/// the user explicitly enables them in Settings.
#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct IdlePolicy {
    pub lock_minutes: [u16; 2],
    pub suspend_minutes: [u16; 2],
    pub warning_percent: u8,
    pub suspend_critical: bool,
}
