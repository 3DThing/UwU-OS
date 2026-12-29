//! Ephemeral native output previews are never persisted until confirmed.
use super::{NestedSize, OutputPreferences};
use serde::{Deserialize, Serialize};
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mode {
    pub width: u32,
    pub height: u32,
    pub millihz: i32,
}
impl Mode {
    pub fn label(self) -> String {
        format!(
            "{} × {} · {:.2} Гц",
            self.width,
            self.height,
            self.millihz as f64 / 1000.
        )
    }
    pub fn size(self) -> NestedSize {
        NestedSize {
            width: self.width,
            height: self.height,
        }
    }
    pub fn apply(self, to: &mut OutputPreferences) {
        to.size = Some(self.size());
        to.refresh_millihz = Some(self.millihz);
    }
}
#[derive(Serialize, Deserialize)]
pub struct Output {
    pub name: String,
    pub current: Mode,
    #[serde(default)]
    pub settings: Option<OutputPreferences>,
    pub modes: Vec<Mode>,
}
#[derive(Serialize, Deserialize)]
pub enum Request {
    Preview(String, Mode),
    Configure(String, Mode, u16, super::Rotation),
    Cancel,
}
pub fn select(modes: impl Iterator<Item = Mode>, config: OutputPreferences) -> Option<Mode> {
    if config.size.is_none() && config.refresh_millihz.is_none() {
        return None;
    }
    modes
        .filter(|m| {
            config.size.is_none_or(|s| s == m.size())
                && config.refresh_millihz.is_none_or(|r| r == m.millihz)
        })
        .max_by_key(|m| m.millihz)
}
#[test]
fn exact_pair_or_preferred() {
    let a = Mode {
        width: 1920,
        height: 1080,
        millihz: 60000,
    };
    let b = Mode {
        millihz: 59940,
        ..a
    };
    let mut config = OutputPreferences::default();
    let choose = |config| select([a, b].into_iter(), config);
    assert!(choose(config).is_none());
    config.size = Some(a.size());
    assert!(choose(config) == Some(a));
    b.apply(&mut config);
    assert!(choose(config) == Some(b));
    config.refresh_millihz = Some(75000);
    assert!(choose(config).is_none());
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub struct NightLight {
    pub strength: u8,
    pub scheduled: bool,
    pub start: u8,
    pub end: u8,
}
impl Default for NightLight {
    fn default() -> Self {
        Self {
            strength: 18,
            scheduled: false,
            start: 21,
            end: 7,
        }
    }
}
impl NightLight {
    pub fn intensity(self, hour: u8) -> u8 {
        if !self.scheduled
            || if self.start > self.end {
                hour >= self.start || hour < self.end
            } else {
                (self.start..self.end).contains(&hour)
            }
        {
            self.strength.min(40)
        } else {
            0
        }
    }
}
#[test]
fn night_boundaries() {
    let mut n = NightLight {
        scheduled: true,
        ..Default::default()
    };
    assert_eq!(
        [20, 21, 0, 6, 7].map(|h| n.intensity(h)),
        [0, 18, 18, 18, 0]
    );
    n.start = 2;
    assert_eq!([1, 2, 7].map(|h| n.intensity(h)), [0, 18, 0]);
}
