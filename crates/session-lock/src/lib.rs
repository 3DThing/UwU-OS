//! Fail-closed lock lifecycle, independent of Wayland, DRM and PAM.
//! Only the compositor may drive this state. No client protocol may call
//! authentication_completed or acknowledge a presentation directly.
//!
//! The integration must isolate input/capture before marking isolation
//! ready, pass tags through actual DRM submissions, and invalidate on
//! modeset, seat loss, sleep and renderer reset. No timer runs in idle.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

pub mod auth;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameTag {
    lock: u64,
    presentation: u64,
    output: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Attempt {
    lock: u64,
    serial: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuthResult {
    Authenticated,
    Denied,
    Failed,
    Cancelled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Completion {
    Stale,
    StayedLocked,
    Unlocked,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StartError {
    NotProtected,
    Busy,
    RetryAfter(Duration),
}

struct InFlight {
    token: Attempt,
    eligible: bool,
}

#[derive(Default)]
pub struct Lock {
    locked: bool,
    epoch: u64,
    presentation: u64,
    next_attempt: u64,
    outputs: BTreeMap<u64, bool>,
    isolated: bool,
    active_seat: bool,
    flight: Option<InFlight>,
    failures: u32,
    retry_at: Option<Instant>,
}

fn increment(value: &mut u64) {
    // Never wrap a token into a previous security generation.
    *value = value
        .checked_add(1)
        .expect("session lock generation exhausted");
}

impl Lock {
    pub fn locked(&self) -> bool {
        self.locked
    }
    /// A change invalidates partial password input as well as auth attempts.
    pub fn generation(&self) -> (u64, u64) {
        (self.epoch, self.presentation)
    }
    pub fn isolated(&self) -> bool {
        self.locked && self.isolated
    }

    /// The caller immediately switches to the exclusive lock scene when
    /// this returns true. Repeated lock requests cannot reset credentials
    /// or acknowledge protection. Output IDs are compositor-lifetime
    /// identities, not connector names that can be reused after hotplug.
    pub fn begin(&mut self, outputs: impl IntoIterator<Item = u64>, active_seat: bool) -> bool {
        if self.locked {
            return false;
        }
        increment(&mut self.epoch);
        increment(&mut self.presentation);
        self.locked = true;
        self.isolated = false;
        self.active_seat = active_seat;
        self.outputs = outputs.into_iter().map(|id| (id, false)).collect();
        self.failures = 0;
        self.retry_at = None;
        self.invalidate_attempt();
        true
    }

    /// This is a trust boundary, not a notification from a client.
    /// Call only after focus, grabs, capture and selection are isolated.
    pub fn set_isolated(&mut self, ready: bool) {
        if self.locked && self.isolated != ready {
            self.isolated = ready;
            // Loss of isolation invalidates both credentials and previous
            // physical presentation proof. Regaining isolation alone cannot
            // make a possibly exposed scene protected again.
            if !ready {
                self.invalidate_presentations();
            }
        }
    }

    pub fn set_seat_active(&mut self, active: bool) -> bool {
        if !self.locked || self.active_seat == active {
            return false;
        }
        self.active_seat = active;
        self.invalidate_presentations();
        true
    }

    /// Reconcile the complete output set. On a change, require a new
    /// secure frame on all outputs; the caller must redraw all heads.
    pub fn set_outputs(&mut self, outputs: impl IntoIterator<Item = u64>) -> bool {
        if !self.locked {
            return false;
        }
        let outputs: BTreeSet<_> = outputs.into_iter().collect();
        if self.outputs.keys().copied().eq(outputs.iter().copied()) {
            return false;
        }
        self.outputs = outputs.into_iter().map(|id| (id, false)).collect();
        self.invalidate_presentations();
        true
    }

    /// Call on suspend, modeset, buffer reset or graphics recovery, even
    /// when output IDs did not change. Old queued frame tags become stale.
    /// Invalidation never clears the lock and never permits a new auth
    /// worker until the previous one has been reaped.
    pub fn invalidate_presentations(&mut self) {
        if !self.locked {
            return;
        }
        increment(&mut self.presentation);
        for value in self.outputs.values_mut() {
            *value = false;
        }
        self.invalidate_attempt();
    }

    pub fn frame_tag(&self, output: u64) -> Option<FrameTag> {
        (self.locked && self.active_seat && self.outputs.contains_key(&output)).then_some(
            FrameTag {
                lock: self.epoch,
                presentation: self.presentation,
                output,
            },
        )
    }

    /// Only call after a successful physical page-flip of the opaque
    /// lock scene; rendering, GPU-fence completion or queueing is not
    /// sufficient. Never tag a cached or normal desktop frame.
    pub fn presented(&mut self, tag: FrameTag) -> bool {
        if !self.locked
            || !self.active_seat
            || tag.lock != self.epoch
            || tag.presentation != self.presentation
        {
            return false;
        }
        let Some(presented) = self.outputs.get_mut(&tag.output) else {
            return false;
        };
        *presented = true;
        true
    }

    pub fn protected(&self) -> bool {
        self.locked
            && self.isolated
            && self.active_seat
            && !self.outputs.is_empty()
            && self.outputs.values().all(|presented| *presented)
    }

    pub fn request_auth(&mut self, now: Instant) -> Result<Attempt, StartError> {
        if !self.protected() {
            return Err(StartError::NotProtected);
        }
        if self.flight.is_some() {
            return Err(StartError::Busy);
        }
        if let Some(left) = self.retry_at.and_then(|at| at.checked_duration_since(now))
            && !left.is_zero()
        {
            return Err(StartError::RetryAfter(left));
        }
        increment(&mut self.next_attempt);
        let token = Attempt {
            lock: self.epoch,
            serial: self.next_attempt,
        };
        self.flight = Some(InFlight {
            token,
            eligible: true,
        });
        Ok(token)
    }

    /// The owner cancels the worker when this becomes false, but keeps
    /// the in-flight slot occupied until receiving its reaped completion.
    pub fn attempt_eligible(&self, token: Attempt) -> bool {
        self.flight
            .as_ref()
            .is_some_and(|flight| flight.token == token && flight.eligible)
            && self.protected()
    }

    pub fn invalidate_attempt(&mut self) {
        if let Some(flight) = &mut self.flight {
            flight.eligible = false;
        }
    }

    /// Worker completion (including start failure) must be delivered
    /// exactly once. A duplicate/old completion cannot release a newer
    /// worker's slot or unlock. Never accept a raw boolean from UI/IPC.
    pub fn authentication_completed(
        &mut self,
        token: Attempt,
        result: AuthResult,
        now: Instant,
    ) -> Completion {
        if !self
            .flight
            .as_ref()
            .is_some_and(|flight| flight.token == token)
        {
            return Completion::Stale;
        }
        let eligible = self.attempt_eligible(token);
        self.flight = None;
        if !eligible {
            return Completion::StayedLocked;
        }
        if result == AuthResult::Authenticated {
            self.locked = false;
            self.isolated = false;
            self.outputs.clear();
            self.retry_at = None;
            self.failures = 0;
            return Completion::Unlocked;
        }
        // Additional bounded, event-driven rate limiting; no timer or
        // repeated wakeups. PAM may impose a longer policy independently.
        if result != AuthResult::Cancelled {
            let delay = Duration::from_millis((250u64 << self.failures.min(4)).min(4000));
            self.failures = self.failures.saturating_add(1);
            self.retry_at = Some(now + delay);
        }
        Completion::StayedLocked
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn protected() -> Lock {
        let mut lock = Lock::default();
        assert!(lock.begin([1, 2], true));
        lock.set_isolated(true);
        assert!(lock.presented(lock.frame_tag(1).unwrap()));
        assert!(lock.presented(lock.frame_tag(2).unwrap()));
        assert!(lock.protected());
        lock
    }

    #[test]
    fn presentation_requires_all_heads_and_isolation() {
        let mut lock = Lock::default();
        assert!(lock.begin([1, 2], true));
        assert!(lock.locked());
        assert!(!lock.begin([3], true));
        let one = lock.frame_tag(1).unwrap();
        let two = lock.frame_tag(2).unwrap();
        assert!(lock.presented(one));
        lock.set_isolated(true);
        assert!(!lock.protected());
        assert_eq!(
            lock.request_auth(Instant::now()),
            Err(StartError::NotProtected)
        );
        lock.set_isolated(false);
        assert!(!lock.presented(two));
        assert!(!lock.protected());
        lock.set_isolated(true);
        assert!(!lock.protected());
        assert!(lock.presented(lock.frame_tag(1).unwrap()));
        assert!(lock.presented(lock.frame_tag(2).unwrap()));
        assert!(lock.protected());
    }

    #[test]
    fn headless_or_inactive_never_protected() {
        let mut lock = Lock::default();
        lock.begin([], true);
        lock.set_isolated(true);
        assert!(!lock.protected());
        assert!(lock.set_outputs([1]));
        let old = lock.frame_tag(1).unwrap();
        assert!(lock.set_seat_active(false));
        assert!(!lock.presented(old));
        assert_eq!(lock.frame_tag(1), None);
        assert!(lock.set_seat_active(true));
        assert!(!lock.presented(old));
        assert!(lock.presented(lock.frame_tag(1).unwrap()));
        assert!(lock.protected());
    }

    #[test]
    fn topology_and_recovery_discard_old_frame_tags() {
        let mut lock = protected();
        let old = lock.frame_tag(1).unwrap();
        assert!(!lock.set_outputs([2, 1, 2]));
        assert!(lock.protected());
        assert!(lock.set_outputs([1, 3]));
        assert!(!lock.protected());
        assert!(!lock.presented(old));
        assert_eq!(lock.frame_tag(2), None);
        let new = lock.frame_tag(1).unwrap();
        lock.invalidate_presentations();
        assert!(!lock.presented(new));
        assert!(lock.locked());
    }

    #[test]
    fn old_auth_cannot_unlock_after_suspend_or_topology_change() {
        let mut lock = protected();
        let now = Instant::now();
        let token = lock.request_auth(now).unwrap();
        lock.invalidate_presentations();
        assert!(!lock.attempt_eligible(token));
        assert!(lock.presented(lock.frame_tag(1).unwrap()));
        assert!(lock.presented(lock.frame_tag(2).unwrap()));
        assert_eq!(lock.request_auth(now), Err(StartError::Busy));
        assert_eq!(
            lock.authentication_completed(token, AuthResult::Authenticated, now),
            Completion::StayedLocked
        );
        let next = lock.request_auth(now).unwrap();
        assert_ne!(token, next);
        assert_eq!(
            lock.authentication_completed(token, AuthResult::Authenticated, now),
            Completion::Stale
        );
        assert!(lock.attempt_eligible(next));
        assert_eq!(
            lock.authentication_completed(next, AuthResult::Authenticated, now),
            Completion::Unlocked
        );
        assert!(!lock.locked());
    }

    #[test]
    fn deny_and_worker_failure_stay_locked_with_backoff() {
        let mut lock = protected();
        let now = Instant::now();
        let token = lock.request_auth(now).unwrap();
        assert_eq!(
            lock.authentication_completed(token, AuthResult::Denied, now),
            Completion::StayedLocked
        );
        assert_eq!(
            lock.request_auth(now),
            Err(StartError::RetryAfter(Duration::from_millis(250)))
        );
        let later = now + Duration::from_millis(250);
        let token = lock.request_auth(later).unwrap();
        assert_eq!(
            lock.authentication_completed(token, AuthResult::Failed, later),
            Completion::StayedLocked
        );
        assert_eq!(
            lock.request_auth(later),
            Err(StartError::RetryAfter(Duration::from_millis(500)))
        );
        assert!(lock.locked());
    }

    #[test]
    fn new_lock_rejects_old_frames_and_auth_results() {
        let mut lock = protected();
        let frame = lock.frame_tag(1).unwrap();
        let now = Instant::now();
        let token = lock.request_auth(now).unwrap();
        assert_eq!(
            lock.authentication_completed(token, AuthResult::Authenticated, now),
            Completion::Unlocked
        );
        assert!(lock.begin([1], true));
        lock.set_isolated(true);
        assert!(!lock.presented(frame));
        assert_eq!(
            lock.authentication_completed(token, AuthResult::Authenticated, now),
            Completion::Stale
        );
        assert!(lock.locked());
        assert!(!lock.protected());
    }

    #[test]
    fn loss_of_isolation_invalidates_attempt_even_if_restored() {
        let mut lock = protected();
        let now = Instant::now();
        let token = lock.request_auth(now).unwrap();
        lock.set_isolated(false);
        lock.set_isolated(true);
        assert!(!lock.protected());
        assert!(lock.presented(lock.frame_tag(1).unwrap()));
        assert!(lock.presented(lock.frame_tag(2).unwrap()));
        assert!(lock.protected());
        assert_eq!(
            lock.authentication_completed(token, AuthResult::Authenticated, now),
            Completion::StayedLocked
        );
        assert!(lock.locked());
    }
}
