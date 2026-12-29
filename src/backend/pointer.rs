use smithay::reexports::input::{
    AccelProfile, ClickMethod, Device, DeviceCapability, ScrollMethod, SendEventsMode, TapButtonMap,
};
use uwu_preferences::pointer::{Click, Pointer, Scroll};

#[derive(Default)]
pub(crate) struct Devices {
    devices: Vec<(Device, bool)>,
    prefs: Pointer,
    disabled: bool,
}
impl Devices {
    pub fn remove(&mut self, d: &Device) {
        self.devices.retain(|(dev, _)| dev != d);
    }
    pub fn add(&mut self, mut d: Device) {
        if !d.has_capability(DeviceCapability::Pointer)
            || d.has_capability(DeviceCapability::TabletTool)
        {
            return;
        }
        let pad = d.config_tap_finger_count() > 0;
        configure(&mut d, pad, self.prefs, self.disabled);
        self.devices.push((d, pad));
    }
    pub fn update(&mut self, p: Pointer) {
        if self.prefs == p {
            return;
        }
        for (d, pad) in &mut self.devices {
            if *pad || p.mouse != self.prefs.mouse {
                configure(d, *pad, p, self.disabled);
            }
        }
        self.prefs = p;
    }
    pub fn toggle(&mut self) {
        self.disabled = !self.disabled;
        for (d, pad) in &self.devices {
            if *pad {
                events(d, self.prefs, self.disabled);
            }
        }
    }
}
fn events(d: &Device, p: Pointer, disabled: bool) {
    use SendEventsMode as Mode;
    let mode = if disabled {
        Mode::DISABLED
    } else if p.external
        && d.config_send_events_modes()
            .contains(Mode::DISABLED_ON_EXTERNAL_MOUSE)
    {
        Mode::DISABLED_ON_EXTERNAL_MOUSE
    } else {
        Mode::ENABLED
    };
    if let Err(error) = d.config_send_events_set_mode(mode) {
        tracing::warn!(?error, "Cannot switch touchpad");
    }
}
fn configure(d: &mut Device, pad: bool, p: Pointer, disabled: bool) {
    macro_rules! apply {
        ($expr:expr) => {
            if let Err(error) = $expr {
                tracing::warn!(
                    ?error,
                    setting = stringify!($expr),
                    "Pointer configuration rejected"
                );
            }
        };
    }
    let m = if pad { p.pad } else { p.mouse };
    if d.config_accel_is_available() {
        let profiles = d.config_accel_profiles();
        let profile = if m.flat {
            AccelProfile::Flat
        } else {
            AccelProfile::Adaptive
        };
        if profiles.contains(&profile) {
            apply!(d.config_accel_set_profile(profile));
        }
        apply!(d.config_accel_set_speed(f64::from(m.speed.clamp(-100, 100)) / 100.));
    }
    if d.config_left_handed_is_available() {
        apply!(d.config_left_handed_set(m.left));
    }
    if d.config_scroll_has_natural_scroll() {
        apply!(d.config_scroll_set_natural_scroll_enabled(m.natural));
    }
    if d.config_middle_emulation_is_available() {
        apply!(d.config_middle_emulation_set_enabled(m.middle));
    }
    if !pad {
        return;
    }
    events(d, p, disabled);
    if d.config_dwt_is_available() {
        apply!(d.config_dwt_set_enabled(p.typing));
    }
    apply!(d.config_tap_set_enabled(p.tap));
    if d.config_tap_finger_count() >= 2 {
        apply!(d.config_tap_set_button_map(if p.swap_taps {
            TapButtonMap::LeftMiddleRight
        } else {
            TapButtonMap::LeftRightMiddle
        }));
    }
    apply!(d.config_tap_set_drag_enabled(p.drag));
    apply!(d.config_tap_set_drag_lock_enabled(p.lock));
    let scroll = match p.scroll {
        Scroll::Auto => None,
        Scroll::TwoFinger => Some(ScrollMethod::TwoFinger),
        Scroll::Edge => Some(ScrollMethod::Edge),
        Scroll::Off => Some(ScrollMethod::NoScroll),
    };
    if let Some(method) = scroll
        .filter(|v| *v == ScrollMethod::NoScroll || d.config_scroll_methods().contains(v))
        .or_else(|| d.config_scroll_default_method())
    {
        apply!(d.config_scroll_set_method(method));
    }
    let click = match p.click {
        Click::Auto => None,
        Click::Fingers => Some(ClickMethod::Clickfinger),
        Click::Areas => Some(ClickMethod::ButtonAreas),
    };
    if let Some(method) = click
        .filter(|v| d.config_click_methods().contains(v))
        .or_else(|| d.config_click_default_method())
    {
        apply!(d.config_click_set_method(method));
    }
}
