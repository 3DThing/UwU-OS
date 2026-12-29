//! Bounded notification state and lifecycle. No rendering, I/O or D-Bus calls.
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};
use uwu_preferences::NotificationTimeout;

pub const MAX_PENDING: usize = 64;
pub const MAX_ACTIONS: usize = 8;
const ANIMATION: Duration = Duration::from_millis(140);
const FRAME: Duration = Duration::from_millis(16);
const MAX_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Normal,
    Success,
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Application(String),
    Internal(Option<PathBuf>),
}

#[derive(Clone, Debug)]
pub struct Action {
    pub key: String,
    pub label: String,
}

/// Only small, normalized inline images are retained in the model.
#[derive(Clone, Debug, Default)]
pub struct Media {
    pub desktop_entry: String,
    pub origin: String,
    pub image_path: String,
    pub image: Option<Arc<image::RgbaImage>>,
    pub legacy_image: Option<Arc<image::RgbaImage>>,
}

#[derive(Clone, Debug)]
pub struct Request {
    pub source: Source,
    pub app_name: String,
    pub app_icon: String,
    pub media: Media,
    pub summary: String,
    pub body: String,
    pub kind: Kind,
    pub timeout: i32,
    pub actions: Vec<Action>,
    pub resident: bool,
    pub dismissible: bool,
}

#[derive(Debug)]
pub struct Notification {
    pub id: u32,
    // A replacement keeps its public ID but cannot receive a stale UI click.
    pub revision: u64,
    pub app_name: String,
    pub app_icon: String,
    pub media: Media,
    pub summary: String,
    pub body: String,
    pub timestamp: SystemTime,
    pub kind: Kind,
    pub timeout: i32,
    pub actions: Vec<Action>,
    pub resident: bool,
    pub dismissible: bool,
    pub source: Source,
    pub created_at: Instant,
}

#[derive(Clone)]
pub struct Entry {
    effects: bool,
    pub data: Arc<Notification>,
    pub icon: Option<Arc<image::RgbaImage>>,
    deadline: Option<Instant>,
    paused: Option<Duration>,
    closing_at: Option<Instant>,
}

impl Entry {
    pub fn closing(&self) -> bool {
        self.closing_at.is_some()
    }
    pub fn alpha(&self, now: Instant) -> f32 {
        if !self.effects {
            return if self.closing() { 0. } else { 1. };
        }
        let progress = |start: Instant| {
            (now.saturating_duration_since(start).as_secs_f32() / ANIMATION.as_secs_f32())
                .clamp(0.0, 1.0)
        };
        if let Some(start) = self.closing_at {
            1.0 - progress(start)
        } else {
            progress(self.data.created_at)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Body,
    Close,
    Action(usize),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hit {
    pub id: u32,
    pub revision: u64,
    pub target: Target,
}

#[derive(Debug)]
pub enum Signal {
    Closed { owner: String, id: u32, reason: u32 },
    Invoked { owner: String, id: u32, key: String },
}

#[derive(Debug)]
pub enum InternalAction {
    Open(PathBuf),
    Folder(PathBuf),
}

#[derive(Default)]
pub struct Changes {
    pub changed: bool,
    pub signals: Vec<Signal>,
}

impl Changes {
    fn closed(&mut self, data: &Notification, reason: u32) {
        self.changed = true;
        if let Source::Application(owner) = &data.source {
            self.signals.push(Signal::Closed {
                owner: owner.clone(),
                id: data.id,
                reason,
            });
        }
    }
}

pub struct Manager {
    pub effects: bool,
    entries: VecDeque<Entry>,
    next_id: u32,
    revision: u64,
    policy: NotificationTimeout,
    hovered: Option<(u32, u64)>,
}

pub fn clean(value: &str, limit: usize) -> String {
    value
        .chars()
        .filter(|c| !c.is_control() || matches!(*c, '\n' | '\t'))
        .filter(|c| !matches!(*c, '\u{fffe}' | '\u{ffff}'))
        .take(limit)
        .collect()
}

fn duration(policy: NotificationTimeout, data: &Notification) -> Option<Duration> {
    use NotificationTimeout::*;
    if matches!(policy, Never | Disabled) || data.resident || data.timeout == 0 {
        return None;
    }
    match policy {
        FiveSeconds if data.timeout > 0 => {
            Some(Duration::from_millis(data.timeout as u64).min(MAX_TIMEOUT))
        }
        FiveSeconds => Some(Duration::from_secs(5)),
        TenSeconds => Some(Duration::from_secs(10)),
        ThirtySeconds => Some(Duration::from_secs(30)),
        Seconds(0) | Never | Disabled => None,
        Seconds(value) => Some(Duration::from_secs(u64::from(value)).min(MAX_TIMEOUT)),
    }
}

impl Manager {
    pub fn new(policy: NotificationTimeout) -> Self {
        Self {
            effects: true,
            entries: VecDeque::new(),
            next_id: 1,
            revision: 0,
            policy,
            hovered: None,
        }
    }

    fn allocate_id(&mut self) -> u32 {
        loop {
            let id = self.next_id.max(1);
            self.next_id = id.wrapping_add(1).max(1);
            if !self.entries.iter().any(|entry| entry.data.id == id) {
                return id;
            }
        }
    }

    pub fn notify(
        &mut self,
        request: Request,
        replaces: u32,
        now: Instant,
    ) -> (Arc<Notification>, Changes) {
        let mut changes = Changes::default();
        let replace = self.entries.iter().position(|entry| {
            replaces != 0
                && entry.data.id == replaces
                && !entry.closing()
                && entry.data.source == request.source
        });
        let id = match replace {
            Some(index) => self.entries[index].data.id,
            None => self.allocate_id(),
        };
        self.revision = self.revision.wrapping_add(1);
        let data = Arc::new(Notification {
            id,
            revision: self.revision,
            app_name: clean(&request.app_name, 128),
            app_icon: request.app_icon,
            media: request.media,
            summary: clean(&request.summary, 256),
            body: clean(&request.body, 4096),
            timestamp: SystemTime::now(),
            kind: request.kind,
            timeout: request.timeout,
            actions: request
                .actions
                .into_iter()
                .take(MAX_ACTIONS)
                // Action identifiers are opaque protocol values. Do not truncate
                // or sanitize them into different identifiers.
                .filter(|action| !action.key.is_empty() && action.key.len() <= 1024)
                .map(|action| Action {
                    key: action.key,
                    label: clean(&action.label, 128),
                })
                .collect(),
            resident: request.resident,
            dismissible: request.dismissible,
            source: request.source,
            created_at: now,
        });
        if self.policy == NotificationTimeout::Disabled {
            changes.closed(&data, 4);
            return (data, changes);
        }
        let deadline = duration(self.policy, &data).map(|timeout| now + timeout);
        let entry = Entry {
            effects: self.effects,
            data: data.clone(),
            icon: None,
            deadline,
            paused: None,
            closing_at: None,
        };
        if let Some(index) = replace {
            let old = &self.entries[index].data;
            if self.hovered == Some((old.id, old.revision)) {
                self.hovered = None;
            }
            self.entries[index] = entry;
        } else {
            self.entries.push_back(entry);
        }
        changes.changed = true;
        while self.entries.len() > MAX_PENDING {
            self.evict_oldest(&mut changes);
        }
        (data, changes)
    }

    fn evict_oldest(&mut self, changes: &mut Changes) {
        if let Some(entry) = self.entries.pop_front() {
            if self.hovered == Some((entry.data.id, entry.data.revision)) {
                self.hovered = None;
            }
            if !entry.closing() {
                changes.closed(&entry.data, 4);
            }
            changes.changed = true;
        }
    }

    /// Keep a suffix of the queue that fits the actual output, oldest first.
    /// No output means no visual eviction (e.g. during hotplug).
    pub fn fit(
        &mut self,
        available: i32,
        gap: i32,
        mut height: impl FnMut(&Notification) -> i32,
    ) -> (Vec<Entry>, Changes) {
        let mut changes = Changes::default();
        if available <= 0 {
            return (Vec::new(), changes);
        }
        let heights: Vec<_> = self
            .entries
            .iter()
            .map(|entry| height(&entry.data).clamp(1, available))
            .collect();
        let gap = gap.max(0);
        let mut total = heights.iter().map(|h| i64::from(*h)).sum::<i64>()
            + i64::from(gap) * heights.len().saturating_sub(1) as i64;
        for h in heights {
            if total <= i64::from(available) || self.entries.len() <= 1 {
                break;
            }
            self.evict_oldest(&mut changes);
            total -= i64::from(h) + i64::from(gap);
        }
        (self.entries.iter().cloned().collect(), changes)
    }

    fn begin_close(entry: &mut Entry, now: Instant, reason: u32, changes: &mut Changes) {
        if entry.closing() {
            return;
        }
        entry.closing_at = Some(now);
        entry.deadline = None;
        entry.paused = None;
        changes.closed(&entry.data, reason);
    }

    pub fn close_from(&mut self, owner: &str, id: u32, now: Instant) -> Changes {
        let mut changes = Changes::default();
        if let Some(entry) = self.entries.iter_mut().find(|entry| {
            entry.data.id == id
                && matches!(&entry.data.source, Source::Application(source) if source == owner)
        }) {
            Self::begin_close(entry, now, 3, &mut changes);
        }
        changes
    }

    pub fn activate(&mut self, hit: Hit, now: Instant) -> (Option<InternalAction>, Changes) {
        let mut changes = Changes::default();
        let Some(entry) = self.entries.iter_mut().find(|entry| {
            !entry.closing() && entry.data.id == hit.id && entry.data.revision == hit.revision
        }) else {
            return (None, changes);
        };
        if hit.target == Target::Close {
            if entry.data.dismissible {
                Self::begin_close(entry, now, 2, &mut changes);
            }
            return (None, changes);
        }
        let action = match hit.target {
            Target::Body => entry.data.actions.iter().find(|a| a.key == "default"),
            Target::Action(index) => entry.data.actions.get(index),
            Target::Close => None,
        };
        let Some(action) = action else {
            return (None, changes);
        };
        let internal = match &entry.data.source {
            Source::Application(owner) => {
                changes.signals.push(Signal::Invoked {
                    owner: owner.clone(),
                    id: hit.id,
                    key: action.key.clone(),
                });
                None
            }
            Source::Internal(Some(path)) => match action.key.as_str() {
                "open" | "default" => Some(InternalAction::Open(path.clone())),
                "folder" => Some(InternalAction::Folder(path.clone())),
                _ => None,
            },
            Source::Internal(None) => None,
        };
        if !entry.data.resident {
            Self::begin_close(entry, now, 2, &mut changes);
        }
        (internal, changes)
    }

    pub fn hover(&mut self, hit: Option<Hit>, now: Instant) -> Changes {
        let hovered = hit.and_then(|hit| {
            self.entries
                .iter()
                .find(|e| !e.closing() && e.data.id == hit.id && e.data.revision == hit.revision)
                .map(|_| (hit.id, hit.revision))
        });
        if hovered == self.hovered {
            return Changes::default();
        }
        for entry in &mut self.entries {
            let identity = (entry.data.id, entry.data.revision);
            if Some(identity) == self.hovered {
                entry.deadline = entry.paused.take().map(|left| now + left);
            }
            if Some(identity) == hovered {
                entry.paused = entry
                    .deadline
                    .take()
                    .map(|deadline| deadline.saturating_duration_since(now));
            }
        }
        self.hovered = hovered;
        Changes {
            changed: true,
            signals: Vec::new(),
        }
    }

    pub fn set_policy(&mut self, policy: NotificationTimeout, now: Instant) -> Changes {
        let mut changes = Changes::default();
        if policy == self.policy {
            return changes;
        }
        self.policy = policy;
        changes.changed = true;
        if policy == NotificationTimeout::Disabled {
            while !self.entries.is_empty() {
                self.evict_oldest(&mut changes);
            }
            return changes;
        }
        for entry in &mut self.entries {
            if entry.closing() {
                continue;
            }
            let timeout = duration(policy, &entry.data);
            if self.hovered == Some((entry.data.id, entry.data.revision)) {
                entry.deadline = None;
                entry.paused = timeout;
            } else {
                entry.deadline = timeout.map(|d| now + d);
                entry.paused = None;
            }
        }
        changes
    }

    pub fn tick(&mut self, now: Instant) -> Changes {
        let mut changes = Changes::default();
        for entry in &mut self.entries {
            entry.effects = self.effects;
            if entry.deadline.is_some_and(|deadline| deadline <= now) {
                Self::begin_close(entry, now, 1, &mut changes);
            }
        }
        let before = self.entries.len();
        self.entries.retain(|entry| {
            !entry.closing_at.is_some_and(|start| {
                !self.effects || now.saturating_duration_since(start) >= ANIMATION
            })
        });
        changes.changed |= before != self.entries.len();
        if self.hovered.is_some_and(|id| {
            !self
                .entries
                .iter()
                .any(|entry| (entry.data.id, entry.data.revision) == id && !entry.closing())
        }) {
            self.hovered = None;
        }
        changes
    }

    pub fn next_wake(&self, now: Instant) -> Option<Duration> {
        self.entries
            .iter()
            .filter_map(|entry| {
                let start = entry.closing_at.unwrap_or(entry.data.created_at);
                let remaining = (start + ANIMATION).saturating_duration_since(now);
                let animation =
                    (self.effects && !remaining.is_zero()).then_some(FRAME.min(remaining));
                let expiry = entry.deadline.map(|d| d.saturating_duration_since(now));
                match (animation, expiry) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                }
            })
            .min()
    }

    pub fn contains(&self, data: &Arc<Notification>) -> bool {
        self.entries
            .iter()
            .any(|entry| !entry.closing() && Arc::ptr_eq(&entry.data, data))
    }

    pub fn set_icon(
        &mut self,
        data: &Arc<Notification>,
        icon: Option<Arc<image::RgbaImage>>,
    ) -> bool {
        let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| !entry.closing() && Arc::ptr_eq(&entry.data, data))
        else {
            return false;
        };
        if entry.icon.is_none() && icon.is_none() {
            return false;
        }
        entry.icon = icon;
        true
    }

    pub fn reset_icons(&mut self) -> Vec<Arc<Notification>> {
        self.entries
            .iter_mut()
            .map(|entry| {
                entry.icon = None;
                entry.data.clone()
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request(owner: &str) -> Request {
        Request {
            source: Source::Application(owner.into()),
            app_name: "test".into(),
            app_icon: String::new(),
            media: Media::default(),
            summary: "Hello".into(),
            body: "World".into(),
            kind: Kind::Normal,
            timeout: -1,
            actions: vec![Action {
                key: "default".into(),
                label: "Open".into(),
            }],
            resident: false,
            dismissible: true,
        }
    }
    fn hit(data: &Notification, target: Target) -> Hit {
        Hit {
            id: data.id,
            revision: data.revision,
            target,
        }
    }
    #[test]
    fn reduced_motion_arms_only_expiry() {
        let now = Instant::now();
        let mut manager = Manager::new(NotificationTimeout::Seconds(7));
        manager.effects = false;
        let mut input = request(":1.1");
        input.timeout = 500;
        manager.notify(input, 0, now);
        assert_eq!(manager.entries[0].alpha(now), 1.);
        assert_eq!(manager.next_wake(now), Some(Duration::from_secs(7)));
        manager.tick(now + Duration::from_secs(7));
        assert!(manager.entries.is_empty());
        assert_eq!(manager.next_wake(now), None);
    }

    #[test]
    fn fifo_uses_available_height_and_keeps_newest() {
        let now = Instant::now();
        let mut manager = Manager::new(NotificationTimeout::FiveSeconds);
        let (a, _) = manager.notify(request(":1.1"), 0, now);
        let (b, _) = manager.notify(request(":1.1"), 0, now);
        let (c, _) = manager.notify(request(":1.1"), 0, now);
        let (visible, changes) = manager.fit(228, 12, |_| 108);
        assert_eq!(
            visible.iter().map(|e| e.data.id).collect::<Vec<_>>(),
            vec![b.id, c.id]
        );
        assert!(
            matches!(changes.signals.as_slice(), [Signal::Closed { id, reason: 4, .. }] if *id == a.id)
        );
        assert!(manager.fit(0, 12, |_| 108).0.is_empty());
        assert_eq!(manager.entries.len(), 2);
    }
    #[test]
    fn custom_lifetime_overrides_client_duration_and_zero_persists() {
        let now = Instant::now();
        let mut manager = Manager::new(NotificationTimeout::Seconds(7));
        let mut input = request(":1.1");
        input.timeout = 1000;
        manager.notify(input, 0, now);
        assert!(
            manager
                .tick(now + Duration::from_secs(6))
                .signals
                .is_empty()
        );
        assert!(matches!(
            manager
                .tick(now + Duration::from_secs(7))
                .signals
                .as_slice(),
            [Signal::Closed { reason: 1, .. }]
        ));
        let mut manager = Manager::new(NotificationTimeout::Seconds(0));
        manager.notify(request(":1.1"), 0, now);
        assert!(
            manager
                .tick(now + Duration::from_secs(86400))
                .signals
                .is_empty()
        );
    }

    #[test]
    fn five_seconds_and_hover_resume_without_reset() {
        let now = Instant::now();
        let mut manager = Manager::new(NotificationTimeout::FiveSeconds);
        let (a, _) = manager.notify(request(":1.1"), 0, now);
        manager.hover(Some(hit(&a, Target::Body)), now + Duration::from_secs(2));
        assert!(
            manager
                .tick(now + Duration::from_secs(20))
                .signals
                .is_empty()
        );
        manager.hover(None, now + Duration::from_secs(20));
        assert!(
            manager
                .tick(now + Duration::from_secs(22))
                .signals
                .is_empty()
        );
        let changes = manager.tick(now + Duration::from_secs(23));
        assert!(matches!(
            changes.signals.as_slice(),
            [Signal::Closed { reason: 1, .. }]
        ));
        manager.tick(now + Duration::from_secs(24));
        assert!(manager.entries.is_empty());
        assert!(manager.next_wake(now + Duration::from_secs(24)).is_none());
    }
    #[test]
    fn replacement_and_close_are_owner_scoped_and_stale_clicks_are_ignored() {
        let now = Instant::now();
        let mut manager = Manager::new(NotificationTimeout::FiveSeconds);
        let (a, _) = manager.notify(request(":1.1"), 0, now);
        let (b, _) = manager.notify(request(":1.2"), a.id, now);
        assert_ne!(a.id, b.id);
        let (replacement, _) = manager.notify(request(":1.1"), a.id, now);
        assert_eq!(a.id, replacement.id);
        assert!(
            manager
                .activate(hit(&a, Target::Close), now)
                .1
                .signals
                .is_empty()
        );
        assert!(manager.close_from(":1.2", a.id, now).signals.is_empty());
        assert!(matches!(
            manager.close_from(":1.1", a.id, now).signals.as_slice(),
            [Signal::Closed { reason: 3, .. }]
        ));
    }
    #[test]
    fn flood_is_bounded_and_disabled_does_not_accumulate() {
        let now = Instant::now();
        let mut manager = Manager::new(NotificationTimeout::FiveSeconds);
        for _ in 0..10_000 {
            manager.notify(request(":1.1"), 0, now);
        }
        assert_eq!(manager.entries.len(), MAX_PENDING);
        manager.set_policy(NotificationTimeout::Disabled, now);
        assert!(manager.entries.is_empty());
        let (_, changes) = manager.notify(request(":1.1"), 0, now);
        assert!(matches!(
            changes.signals.as_slice(),
            [Signal::Closed { reason: 4, .. }]
        ));
        assert!(manager.entries.is_empty());
    }
    #[test]
    fn disabled_and_replaced_entries_are_not_active_for_icon_work() {
        let now = Instant::now();
        let mut manager = Manager::new(NotificationTimeout::FiveSeconds);
        let (old, _) = manager.notify(request(":1.1"), 0, now);
        let (new, _) = manager.notify(request(":1.1"), old.id, now);
        assert!(!manager.contains(&old));
        assert!(manager.contains(&new));
        manager.close_from(":1.1", new.id, now);
        assert!(!manager.contains(&new));
        manager.set_policy(NotificationTimeout::Disabled, now);
        let (suppressed, _) = manager.notify(request(":1.1"), 0, now);
        assert!(!manager.contains(&suppressed));
    }

    #[test]
    fn action_identifiers_are_returned_verbatim() {
        let now = Instant::now();
        let mut manager = Manager::new(NotificationTimeout::FiveSeconds);
        let mut input = request(":1.1");
        let key = "a".repeat(300);
        input.actions = vec![Action {
            key: key.clone(),
            label: "Open".into(),
        }];
        let (entry, _) = manager.notify(input, 0, now);
        let (_, changes) = manager.activate(hit(&entry, Target::Action(0)), now);
        assert!(matches!(changes.signals.first(),
            Some(Signal::Invoked { key: actual, .. }) if actual == &key));
    }

    #[test]
    fn resident_actions_do_not_close_and_manual_dismissal_still_works() {
        let now = Instant::now();
        let mut manager = Manager::new(NotificationTimeout::FiveSeconds);
        let mut input = request(":1.1");
        input.resident = true;
        let (a, _) = manager.notify(input, 0, now);
        assert!(
            manager
                .tick(now + Duration::from_secs(60))
                .signals
                .is_empty()
        );
        assert!(matches!(
            manager
                .activate(hit(&a, Target::Body), now)
                .1
                .signals
                .as_slice(),
            [Signal::Invoked { .. }]
        ));
        assert!(matches!(
            manager
                .activate(hit(&a, Target::Close), now)
                .1
                .signals
                .as_slice(),
            [Signal::Closed { reason: 2, .. }]
        ));
    }
}
