//! Finite, event-driven icon effects. No textures, timers or client buffers
//! are owned here; the compositor's existing animation deadline drives samples.
use std::time::{Duration, Instant};

const HOVER_DURATION: Duration = Duration::from_millis(120);
const BOUNCE_DURATION: Duration = Duration::from_millis(440);

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct Magnification {
    center: f64,
    amount: f64,
    tracking: Option<Instant>,
    from_amount: f64,
    target_center: f64,
    target_amount: f64,
    started: Option<Instant>,
}

impl Magnification {
    pub(super) fn animating(&self) -> bool {
        self.started.is_some() || self.tracking.is_some()
    }
    pub(super) fn visible(&self) -> bool {
        self.amount > 0.0
    }

    pub(super) fn update(&mut self, now: Instant, target: Option<f64>) -> bool {
        let target_amount = if target.is_some() { 1.0 } else { 0.0 };
        let target_center = target.unwrap_or(self.target_center);
        let retargeted = (target_center, target_amount) != (self.target_center, self.target_amount);
        if !retargeted && !self.animating() {
            return false;
        }

        let before = (self.center, self.amount);
        if let Some(started) = self.started {
            let t = (now.saturating_duration_since(started).as_secs_f64()
                / HOVER_DURATION.as_secs_f64())
            .clamp(0.0, 1.0);
            let eased = t * t * (3.0 - 2.0 * t);
            self.amount = self.from_amount + (self.target_amount - self.from_amount) * eased;
            if t >= 1.0 {
                self.amount = self.target_amount;
                self.started = None;
            }
        }
        // Follow the previous focus over the elapsed interval. Splitting an
        // interval into more pointer events preserves the same decay.
        if self.amount == 0.0 {
            self.center = target_center;
        } else if let Some(last) = self.tracking {
            let dt = now.saturating_duration_since(last).as_secs_f64();
            let remaining = (self.center - self.target_center) * (-dt / 0.020).exp();
            // Below a fraction of a logical pixel, stop requesting frames.
            self.center = if remaining.abs() < 0.005 {
                self.target_center
            } else {
                self.target_center + remaining
            };
        }
        self.target_center = target_center;
        self.tracking = (self.center != target_center).then_some(now);

        // Pointer movement within the bar must not restart the entry curve.
        if self.target_amount != target_amount {
            self.from_amount = self.amount;
            self.target_amount = target_amount;
            self.started = (self.amount != target_amount).then_some(now);
        }
        retargeted || before != (self.center, self.amount)
    }

    pub(super) fn factor(&self, index: usize, maximum_percent: u8) -> f64 {
        if self.amount == 0.0 {
            return 1.0;
        }
        // Compact cosine falloff: only the focused tile and nearby tiles
        // grow. At 160% even two equidistant neighbors fit the 70px pitch.
        let distance = (index as f64 - self.center).abs();
        if distance >= 1.5 {
            return 1.0;
        }
        let weight = 0.5 + 0.5 * (std::f64::consts::PI * distance / 1.5).cos();
        1.0 + (f64::from(maximum_percent) / 100.0 - 1.0) * self.amount * weight
    }
}

pub(super) fn bounce_lift(start: Instant, now: Instant) -> Option<f64> {
    let elapsed = now.saturating_duration_since(start);
    if elapsed >= BOUNCE_DURATION {
        return None;
    }
    let t = elapsed.as_secs_f64() / BOUNCE_DURATION.as_secs_f64();
    let (phase, amplitude) = if t < 0.6 {
        (t / 0.6, 18.0)
    } else {
        ((t - 0.6) / 0.4, 8.0)
    };
    Some(amplitude * (std::f64::consts::PI * phase).sin().max(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moving_pointer_does_not_restart_entry_or_leave_idle_work() {
        let start = Instant::now();
        for interval in [1, 4, 8, 16] {
            let mut motion = Magnification::default();
            for ms in (0..=480).step_by(interval) {
                motion.update(start + Duration::from_millis(ms), Some(ms as f64 / 120.0));
                if ms >= 120 {
                    assert_eq!(motion.amount, 1.0);
                }
            }
            assert!((3.75..4.0).contains(&motion.center));
            motion.update(start + Duration::from_millis(576), Some(4.0));
            assert_eq!(motion.center, 4.0);
            assert!(!motion.animating());
            assert!(!motion.update(start + Duration::from_millis(592), Some(4.0)));
        }
    }

    #[test]
    fn magnification_settles_and_reverses_without_idle_frames() {
        let now = Instant::now();
        let mut motion = Magnification::default();
        assert!(!motion.update(now, None));
        assert!(motion.update(now, Some(2.0)));
        assert!(motion.animating());
        motion.update(now + HOVER_DURATION / 2, Some(2.0));
        assert!(motion.factor(2, 160) > motion.factor(1, 160));
        assert_eq!(motion.factor(0, 160), 1.0);
        motion.update(now + HOVER_DURATION, Some(2.0));
        assert!((motion.factor(2, 160) - 1.6).abs() < 1e-9);
        assert!(!motion.animating());
        assert!(!motion.update(now + HOVER_DURATION * 2, Some(2.0)));
        motion.update(now + HOVER_DURATION * 2, None);
        assert!(motion.animating());
        motion.update(now + HOVER_DURATION * 3, None);
        assert!(!motion.visible());
        assert!(!motion.animating());
        assert_eq!(motion.factor(2, 160), 1.0);
    }

    #[test]
    fn bounce_is_finite_and_returns_to_baseline() {
        let now = Instant::now();
        assert_eq!(bounce_lift(now, now), Some(0.0));
        assert!(bounce_lift(now, now + Duration::from_millis(130)).unwrap() > 17.0);
        assert!(bounce_lift(now, now + Duration::from_millis(350)).unwrap() > 0.0);
        assert_eq!(bounce_lift(now, now + BOUNCE_DURATION), None);
    }
}
