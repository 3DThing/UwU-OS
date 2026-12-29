use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Motion {
    pub speed: i8,
    pub flat: bool,
    pub left: bool,
    pub natural: bool,
    pub middle: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Scroll {
    #[default]
    Auto,
    TwoFinger,
    Edge,
    Off,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Click {
    #[default]
    Auto,
    Fingers,
    Areas,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Pointer {
    pub mouse: Motion,
    pub pad: Motion,
    pub tap: bool,
    pub swap_taps: bool,
    pub drag: bool,
    pub lock: bool,
    pub typing: bool,
    pub external: bool,
    pub scroll: Scroll,
    pub click: Click,
}
impl Default for Pointer {
    fn default() -> Self {
        Self {
            mouse: Motion::default(),
            pad: Motion::default(),
            tap: true,
            swap_taps: false,
            drag: true,
            lock: false,
            typing: true,
            external: false,
            scroll: Scroll::Auto,
            click: Click::Auto,
        }
    }
}

#[test]
fn legacy_and_independent_profiles() {
    let mut p = crate::Preferences::decode(b"{}").unwrap();
    assert_eq!(p.pointer, Pointer::default());
    p.pointer.mouse.speed = -100;
    p.pointer.pad.speed = 100;
    p.pointer.scroll = Scroll::Off;
    p.pointer.external = true;
    let bytes = serde_json::to_vec(&p).unwrap();
    assert_eq!(
        crate::Preferences::decode(&bytes).unwrap().pointer,
        p.pointer
    );
}
