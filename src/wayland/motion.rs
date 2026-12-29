use super::{Session, Window};
use smithay::utils::{Logical, Rectangle};
use std::time::{Duration, Instant};

type Rect = Rectangle<i32, Logical>;

const DEFAULT_MS: u16 = 220;

pub(crate) struct Motion {
    duration: Duration,
    active: Vec<Transition>,
    pub pending: bool,
}

impl Default for Motion {
    fn default() -> Self {
        Self {
            duration: Duration::from_millis(DEFAULT_MS.into()),
            active: Vec::new(),
            pending: false,
        }
    }
}

struct Transition {
    window: Window,
    from: Rect,
    to: Rect,
    start: Instant,
    duration: Duration,
}

fn interpolate(from: Rect, to: Rect, t: f64) -> Rect {
    let remaining = (1.0 - t.clamp(0., 1.)).powi(3);
    let mix = |a: i32, b: i32| (b as f64 + (a as f64 - b as f64) * remaining).round() as i32;
    Rect::new(
        (mix(from.loc.x, to.loc.x), mix(from.loc.y, to.loc.y)).into(),
        (mix(from.size.w, to.size.w), mix(from.size.h, to.size.h)).into(),
    )
}

impl Transition {
    fn sample(&self, now: Instant) -> Rect {
        interpolate(
            self.from,
            self.to,
            now.duration_since(self.start).as_secs_f64() / self.duration.as_secs_f64(),
        )
    }
}

impl Motion {
    pub fn configure(&mut self, ms: Option<u16>) {
        self.duration = Duration::from_millis(ms.unwrap_or(DEFAULT_MS).min(1000).into());
        if self.duration.is_zero() {
            self.active.clear();
        }
    }
    pub fn start(&mut self, window: &Window, mut from: Option<Rect>, to: Option<Rect>) {
        let start = Instant::now();
        if let Some(i) = self.active.iter().position(|a| &a.window == window) {
            from = Some(self.active.swap_remove(i).sample(start));
        }
        if let (Some(from), Some(to)) = (from, to)
            && !self.duration.is_zero()
            && !from.is_empty()
            && !to.is_empty()
            && from != to
        {
            self.active.push(Transition {
                window: window.clone(),
                from,
                to,
                start,
                duration: self.duration,
            });
        }
    }
    pub fn running(&self) -> bool {
        !self.active.is_empty()
    }
    pub fn frame(&self, window: &Window, now: Instant) -> Option<Rect> {
        self.active
            .iter()
            .find(|a| &a.window == window)
            .map(|a| a.sample(now))
    }
}

impl Session {
    pub(crate) fn advance_windows(&mut self) {
        self.motion.pending = false;
        let now = Instant::now();
        let mut i = 0;
        while i < self.motion.active.len() {
            let a = &self.motion.active[i];
            let region = a.from.merge(a.to);
            if now.duration_since(a.start) >= a.duration
                || self.space.element_location(&a.window) != Some(a.to.loc)
                || self.lock.locked()
            {
                self.motion.active.swap_remove(i);
            } else {
                i += 1;
            }
            self.invalidate_region(region);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expansion_and_reversal_across_outputs() {
        let small = Rect::new((-800, 200).into(), (640, 480).into());
        let large = Rect::new((0, 0).into(), (1920, 1080).into());
        let mid = interpolate(small, large, 0.5);
        assert_eq!(interpolate(small, large, 0.), small);
        assert_eq!(interpolate(small, large, 1.1), large);
        assert!(mid.loc.x > -400 && mid.loc.x < 0);
        assert!(mid.size.w > 1280 && mid.size.w < 1920);
        assert_eq!(interpolate(mid, small, 0.), mid);
        assert_eq!(interpolate(mid, small, 1.), small);
    }
}
