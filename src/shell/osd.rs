use super::{
    GlesRenderer, GlesTexture, Kind, ShellTextures, TextureBuffer, TextureRenderElement,
    svg::color, svg_texture,
};
use crate::{system::levels::Level, wayland::Session};
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use std::time::{Duration, Instant};

const FADE: Duration = Duration::from_millis(150);
const HOLD: Duration = Duration::from_millis(1500);
const FRAME: Duration = Duration::from_millis(16);
const SIDE: u32 = 184;

fn placement(w: i32, h: i32) -> ((f64, f64), i32) {
    let side = (SIDE as i32).min(w).min(h);
    ((f64::from(w - side) / 2., f64::from(h - side) / 2.), side)
}

#[derive(Default)]
pub(crate) struct Overlay(Option<Visible>);
impl Overlay {
    pub fn effects(&mut self, enabled: bool) {
        if let Some(view) = &mut self.0 {
            view.effects = enabled;
        }
    }
}
struct Visible {
    effects: bool,
    level: Level,
    start: Instant,
    last: Instant,
}
impl Visible {
    fn alpha(&self, now: Instant) -> f32 {
        if !self.effects {
            return 1.;
        }
        let elapsed = now.saturating_duration_since(self.start);
        let remaining = (self.last + HOLD + FADE).saturating_duration_since(now);
        elapsed.min(remaining).min(FADE).div_duration_f32(FADE)
    }
    fn next(&self, now: Instant) -> Option<Duration> {
        if !self.effects {
            return (self.last + HOLD)
                .checked_duration_since(now)
                .filter(|v| !v.is_zero());
        }
        if now >= self.last + HOLD + FADE {
            None
        } else if now < self.start + FADE || now >= self.last + HOLD {
            Some(FRAME)
        } else {
            Some(self.last + HOLD - now)
        }
    }
}
impl Session {
    pub(crate) fn show_level(&mut self, level: Level) {
        let now = Instant::now();
        if let Some(view) = &mut self.osd.0 {
            view.start = now - FADE.mul_f32(view.alpha(now));
            view.last = now;
            if view.level != level {
                view.level = level;
                self.invalidate_primary();
            }
            return;
        }
        self.invalidate_primary();
        let effects = self.shell.tray.power_mode.effects();
        self.osd.0 = Some(Visible {
            effects,
            level,
            start: now,
            last: now,
        });
        if self
            .loop_handle()
            .insert_source(
                Timer::from_duration(if effects { FRAME } else { HOLD }),
                |_, _, state| {
                    let now = Instant::now();
                    let next = state.osd.0.as_ref().and_then(|view| view.next(now));
                    if state.lock.locked() {
                        state.osd.0 = None;
                        return TimeoutAction::Drop;
                    }
                    state.invalidate_primary();
                    match next {
                        Some(delay) => TimeoutAction::ToDuration(delay),
                        None => {
                            state.osd.0 = None;
                            TimeoutAction::Drop
                        }
                    }
                },
            )
            .is_err()
        {
            self.osd.0 = None;
            tracing::warn!("Unable to schedule OSD");
        }
    }
}

#[derive(Default)]
pub(super) struct Cache(Option<(Level, [u8; 3], TextureBuffer<GlesTexture>)>);

fn artwork(level: Level, accent: [u8; 3]) -> String {
    use Level::*;
    const AUDIO: &str = include_str!("../../Design/PinkPie/OSD/volume.svg");
    const KEYS: &str = include_str!("../../Design/PinkPie/OSD/keyboard-backlight.svg");
    const SUN: &str = include_str!("../../Design/PinkPie/OSD/brightness.svg");
    let svg = match level {
        Display(value) => {
            let height = 72. * f32::from(value) / 100.;
            SUN.replace(
                "y=\"68\" width=\"72\" height=\"48\"",
                &format!("y=\"{}\" width=\"72\" height=\"{height}\"", 116. - height),
            )
        }
        Volume(_) | Muted | Keyboard(_) => {
            let muted = matches!(level, Muted | Volume(0));
            let value = match level {
                Volume(v) | Keyboard(v) => v,
                _ => 0,
            };
            let mut svg = if matches!(level, Keyboard(_)) {
                KEYS
            } else {
                AUDIO
            }
            .to_owned();
            for (index, base) in ["1", "1", "0.22"].iter().enumerate() {
                let fraction = (f32::from(value) * 0.03 - index as f32).clamp(0., 1.);
                let alpha = if muted { 0. } else { 0.22 + 0.78 * fraction };
                svg = svg.replace(
                    &format!(r#"id="step{index}" opacity="{base}""#),
                    &format!(r#"opacity="{alpha}""#),
                );
            }
            if muted {
                svg = svg.replace(r#"id="mute" opacity="0""#, r#"opacity="1""#);
            }
            svg
        }
    };
    svg.replacen(
        r#"width="160" height="160""#,
        &format!(r#"width="{SIDE}" height="{SIDE}""#),
        1,
    )
    .replace("#973b68", &color(accent))
}

impl ShellTextures {
    pub(crate) fn level_element(
        &mut self,
        renderer: &mut GlesRenderer,
        overlay: &Overlay,
        w: i32,
        h: i32,
    ) -> Option<TextureRenderElement<GlesTexture>> {
        let view = overlay.0.as_ref()?;
        let accent = self.assets.theme.accent;
        let level = view.level;
        if !matches!(&self.osd.0,Some((l,c,_)) if *l==level && *c==accent) {
            let texture = svg_texture(
                renderer,
                &Default::default(),
                SIDE,
                SIDE,
                &artwork(level, accent),
            )
            .inspect_err(|error| tracing::warn!(%error,"Cannot draw OSD"))
            .ok()?;
            self.osd.0 = Some((level, accent, texture));
        }
        let (origin, side) = placement(w, h);
        Some(TextureRenderElement::from_texture_buffer(
            origin,
            &self.osd.0.as_ref()?.2,
            Some(view.alpha(Instant::now())),
            None,
            Some((side, side).into()),
            Kind::Unspecified,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use resvg::{tiny_skia, usvg};
    #[test]
    fn centered_on_even_odd_and_small_outputs() {
        for (w, h) in [(1920, 1080), (801, 601), (120, 300), (240, 100)] {
            let ((x, y), side) = placement(w, h);
            assert_eq!(2. * x + f64::from(side), f64::from(w));
            assert_eq!(2. * y + f64::from(side), f64::from(h));
            assert!(x >= 0. && y >= 0.);
        }
    }

    #[test]
    fn idle_between_fades_then_stop() {
        let start = Instant::now();
        let view = Visible {
            effects: true,
            level: Level::Muted,
            start,
            last: start,
        };
        assert_eq!(view.alpha(start), 0.);
        assert_eq!(view.next(start + FADE), Some(HOLD - FADE));
        assert_eq!(view.alpha(start + HOLD), 1.);
        assert_eq!(view.alpha(start + HOLD + FADE), 0.);
        assert_eq!(view.next(start + HOLD + FADE), None);
    }
    fn render(level: Level, color: [u8; 3]) -> tiny_skia::Pixmap {
        let tree = usvg::Tree::from_str(&artwork(level, color), &Default::default()).unwrap();
        let mut pixels = tiny_skia::Pixmap::new(SIDE, SIDE).unwrap();
        resvg::render(&tree, Default::default(), &mut pixels.as_mut());
        pixels
    }
    #[test]
    fn levels_fill_and_recolor() {
        for color in [[151, 59, 104], [128, 197, 243]] {
            for kind in [Level::Keyboard, Level::Display, Level::Volume] {
                let mut previous = 0;
                for value in [5, 33, 66, 100] {
                    let pix = render(kind(value), color);
                    let weight = pix.pixels().iter().map(|p| p.alpha() as u32).sum::<u32>();
                    assert!(weight > previous);
                    previous = weight;
                    assert!(
                        pix.pixels()
                            .iter()
                            .any(|p| p.alpha() == 255 && [p.red(), p.green(), p.blue()] == color)
                    );
                }
            }
            assert_eq!(
                render(Level::Muted, color).pixel(129, 82).unwrap().alpha(),
                255
            );
            assert_eq!(
                render(Level::Volume(100), color)
                    .pixel(129, 82)
                    .unwrap()
                    .alpha(),
                0
            );
            assert_eq!(
                render(Level::Keyboard(0), color)
                    .pixel(92, 35)
                    .unwrap()
                    .alpha(),
                56
            );
        }
    }
}
