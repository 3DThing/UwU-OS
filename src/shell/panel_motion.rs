//! Reversible, time-based panel transitions; no work when at rest.
use smithay::utils::{Logical, Point, Rectangle, Size};
use std::time::{Duration, Instant};
use uwu_preferences::panels::{Edge, Placement};

const SHOW: Duration = Duration::from_millis(220);
const HIDE: Duration = Duration::from_millis(180);
const LEAVE_DELAY: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug)]
pub(super) struct Slide {
    progress: f64,
    from: f64,
    target: bool,
    start: Option<Instant>,
}

impl Default for Slide {
    fn default() -> Self {
        Self::new(true)
    }
}

impl Slide {
    pub(super) const fn new(visible: bool) -> Self {
        let progress = if visible { 1.0 } else { 0.0 };
        Self {
            progress,
            from: progress,
            target: visible,
            start: None,
        }
    }

    pub(super) fn targeting_visible(self) -> bool {
        self.target
    }
    pub(super) fn active(self) -> bool {
        self.start.is_some()
    }
    pub(super) fn visible(self) -> bool {
        self.progress > 0.0
    }
    pub(super) fn settled_visible(self) -> bool {
        !self.active() && self.target
    }

    pub(super) fn update(&mut self, now: Instant, target: bool) -> bool {
        let before = self.progress;
        if let Some(start) = self.start {
            let duration = if self.target { SHOW } else { HIDE };
            let t = (now.saturating_duration_since(start).as_secs_f64() / duration.as_secs_f64())
                .clamp(0.0, 1.0);
            // Smoothstep: soft acceleration and deceleration.
            let eased = t * t * (3.0 - 2.0 * t);
            let end = if self.target { 1.0 } else { 0.0 };
            self.progress = self.from + (end - self.from) * eased;
            if t >= 1.0 {
                self.progress = end;
                self.start = None;
            }
        }
        let changed = self.target != target;
        if changed {
            self.target = target;
            self.from = self.progress;
            let end = if target { 1.0 } else { 0.0 };
            self.start = if self.from == end {
                None
            } else {
                Some(if target { now } else { now + LEAVE_DELAY })
            };
        }
        changed || before != self.progress
    }

    pub(super) fn offset(
        self,
        rect: Rectangle<i32, Logical>,
        output: Size<i32, Logical>,
        placement: Placement,
    ) -> Point<i32, Logical> {
        let (x, y, w, h) = (rect.loc.x, rect.loc.y, rect.size.w, rect.size.h);
        let (dx, dy) = match placement.reveal_edge((output.w, output.h), (x, y, w, h)) {
            Edge::Top => (0, -y - h),
            Edge::Bottom => (0, output.h - y),
            Edge::Left => (-x - w, 0),
            Edge::Right => (output.w - x, 0),
        };
        let hidden = 1.0 - self.progress;
        (
            (f64::from(dx) * hidden).round() as i32,
            (f64::from(dy) * hidden).round() as i32,
        )
            .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn slide_reverses_from_current_position_and_stops() {
        let now = Instant::now();
        let mut slide = Slide::new(false);
        assert!(slide.update(now, true));
        assert!(slide.active());
        slide.update(now + SHOW / 2, true);
        assert!((slide.progress - 0.5).abs() < 0.001);
        let half = slide.progress;
        slide.update(now + SHOW / 2, false);
        assert_eq!(slide.progress, half);
        slide.update(now + SHOW / 2 + LEAVE_DELAY + HIDE, false);
        assert!(!slide.active());
        assert!(!slide.visible());
        assert!(!slide.update(now + SHOW + HIDE + LEAVE_DELAY, false));
    }
    #[test]
    fn offsets_move_entire_panel_outside_screen() {
        let rect = Rectangle::new((100, 810).into(), (300, 80).into());
        let size = (1440, 900).into();
        assert_eq!(
            Slide::new(false).offset(rect, size, Placement::new(50, 100)),
            (0, 90).into()
        );
        assert_eq!(
            Slide::new(true).offset(rect, size, Placement::new(50, 100)),
            (0, 0).into()
        );
    }
}
