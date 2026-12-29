//! Freedesktop notification endpoint on UwU's own application bus.
mod media;
mod model;
pub(crate) use model::{
    Action, Entry, Hit, InternalAction, Kind, Notification, Request, Source, Target,
};

use crate::wayland::Session;
use model::{Changes, Manager, Signal};
use smithay::reexports::calloop::{
    EventLoop, LoopHandle, RegistrationToken,
    ping::{Ping, make_ping},
    timer::{TimeoutAction, Timer},
};
use std::{
    collections::HashMap,
    error::Error,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use uwu_preferences::NotificationTimeout;
use zbus::{
    blocking::{Connection, connection::Builder},
    message::Header,
    zvariant::OwnedValue,
};

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const SIGNAL_CAPACITY: usize = 512;

enum SignalWork {
    Send(Signal),
    Stop,
}
enum IconWork {
    Resolve(Arc<Notification>),
    Stop,
}

struct Shared {
    manager: Mutex<Manager>,
    ping: Ping,
    signals: mpsc::SyncSender<SignalWork>,
    icons: mpsc::SyncSender<IconWork>,
    icon_theme: Mutex<(String, u64)>,
    stopping: AtomicBool,
    warned_signal_pressure: AtomicBool,
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, Manager> {
        self.manager
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }
    fn dispatch(&self, changes: Changes, wake: bool) {
        for signal in changes.signals {
            if matches!(
                self.signals.try_send(SignalWork::Send(signal)),
                Err(mpsc::TrySendError::Full(_))
            ) && !self.warned_signal_pressure.swap(true, Ordering::Relaxed)
            {
                tracing::warn!("Notification signal backlog full; dropping excess signals");
            }
        }
        if wake && changes.changed {
            self.ping.ping();
        }
    }
    fn submit(&self, request: Request, replaces: u32) -> u32 {
        // Keep signal enqueue order identical to the model's mutation order.
        let mut manager = self.lock();
        let (data, changes) = manager.notify(request, replaces, Instant::now());
        self.dispatch(changes, true);
        let active = manager.contains(&data);
        drop(manager);
        if active && media::has_media(&data) {
            let _ = self.icons.try_send(IconWork::Resolve(data.clone()));
        }
        data.id
    }
}

struct Endpoint(Arc<Shared>);

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Endpoint {
    fn get_capabilities(&self) -> Vec<&str> {
        vec!["actions", "body", "icon-static", "x-kde-origin-name"]
    }

    #[zbus(out_args("name", "vendor", "version", "spec_version"))]
    fn get_server_information(&self) -> (&str, &str, &str, &str) {
        (
            "Paw Notifications",
            "UwU OS",
            env!("CARGO_PKG_VERSION"),
            "1.2",
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        mut hints: HashMap<String, OwnedValue>,
        expire_timeout: i32,
        #[zbus(header)] header: Header<'_>,
    ) -> zbus::fdo::Result<u32> {
        let owner = header
            .sender()
            .ok_or_else(|| zbus::fdo::Error::Failed("Missing sender".into()))?;
        let critical = hints.get("urgency").and_then(|v| u8::try_from(v).ok()) == Some(2);
        let kind = match hints
            .get("x-uwu-kind")
            .and_then(|v| <&str>::try_from(v).ok())
        {
            Some("success") => Kind::Success,
            Some("warning") => Kind::Warning,
            Some("error") => Kind::Error,
            _ if critical => Kind::Error,
            _ => Kind::Normal,
        };
        let media = media::from_hints(&mut hints);
        let app_icon = media::bounded_reference(&app_icon);
        let app_name = if app_name.trim().is_empty() {
            if media.desktop_entry.is_empty() {
                "notify-send".to_owned()
            } else {
                media.desktop_entry.clone()
            }
        } else {
            app_name
        };
        let resident = hints
            .get("resident")
            .and_then(|v| bool::try_from(v).ok())
            .unwrap_or(false);
        let dismissible = hints
            .get("x-uwu-dismissible")
            .and_then(|v| bool::try_from(v).ok())
            .unwrap_or(true);
        let actions = actions
            .as_chunks::<2>()
            .0
            .iter()
            .take(model::MAX_ACTIONS)
            .map(|pair| Action {
                key: pair[0].clone(),
                label: pair[1].clone(),
            })
            .collect();
        Ok(self.0.submit(
            Request {
                source: Source::Application(owner.as_str().to_owned()),
                app_name,
                app_icon,
                media,
                summary,
                body,
                kind,
                timeout: expire_timeout,
                actions,
                resident,
                dismissible,
            },
            replaces_id,
        ))
    }

    fn close_notification(
        &self,
        id: u32,
        #[zbus(header)] header: Header<'_>,
    ) -> zbus::fdo::Result<()> {
        let owner = header
            .sender()
            .ok_or_else(|| zbus::fdo::Error::Failed("Missing sender".into()))?;
        let mut manager = self.0.lock();
        let changes = manager.close_from(owner.as_str(), id, Instant::now());
        self.0.dispatch(changes, true);
        Ok(())
    }

    #[zbus(signal)]
    async fn notification_closed(
        emitter: &zbus::object_server::SignalEmitter<'_>,
        id: u32,
        reason: u32,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn action_invoked(
        emitter: &zbus::object_server::SignalEmitter<'_>,
        id: u32,
        action_key: &str,
    ) -> zbus::Result<()>;
}

fn register_endpoint(address: &str, shared: Arc<Shared>) -> zbus::Result<Connection> {
    Builder::address(address)?
        .method_timeout(Duration::from_secs(2))
        .serve_at(PATH, Endpoint(shared))?
        .name(NAME)?
        .build()
}

fn send_signal(connection: &Connection, signal: Signal) -> zbus::Result<()> {
    match signal {
        Signal::Closed { owner, id, reason } => connection.emit_signal(
            Some(owner.as_str()),
            PATH,
            NAME,
            "NotificationClosed",
            &(id, reason),
        ),
        Signal::Invoked { owner, id, key } => connection.emit_signal(
            Some(owner.as_str()),
            PATH,
            NAME,
            "ActionInvoked",
            &(id, key),
        ),
    }
}

/// All icon filesystem access and decoding are outside the compositor loop.
fn resolve_icons(shared: Arc<Shared>, receiver: mpsc::Receiver<IconWork>) {
    let mut cache = media::IconCache::default();
    let mut previous_theme = None;
    while let Ok(IconWork::Resolve(data)) = receiver.recv() {
        if shared.stopping.load(Ordering::Relaxed) {
            break;
        }
        if !shared.lock().contains(&data) {
            continue;
        }
        let theme = shared
            .icon_theme
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if previous_theme.as_ref() != Some(&theme) {
            cache = media::IconCache::default();
            previous_theme = Some(theme.clone());
        }
        let image = cache.resolve(&data, &theme.0).map(Arc::new);
        let current = shared.icon_theme.lock().unwrap_or_else(|e| e.into_inner());
        if *current == theme && shared.lock().set_icon(&data, image) {
            shared.ping.ping();
        }
    }
}

pub(crate) struct Center {
    shared: Arc<Shared>,
    handle: LoopHandle<'static, Session>,
    timer: Option<RegistrationToken>,
}

impl Center {
    pub fn attach(
        event_loop: &EventLoop<'static, Session>,
        address: &str,
    ) -> Result<Self, Box<dyn Error>> {
        let (ping, source) = make_ping()?;
        let (signals, signal_receiver) = mpsc::sync_channel(SIGNAL_CAPACITY);
        let (icons, icon_receiver) = mpsc::sync_channel(model::MAX_PENDING);
        let policy = uwu_preferences::Preferences::load()
            .unwrap_or_default()
            .effective_notification_timeout();
        let shared = Arc::new(Shared {
            manager: Mutex::new(Manager::new(policy)),
            ping,
            signals,
            icons,
            icon_theme: Mutex::new((String::new(), 0)),
            stopping: AtomicBool::new(false),
            warned_signal_pressure: AtomicBool::new(false),
        });
        // Acquire the well-known name before installing workers or publishing
        // the address. A failed acquisition must not leave a partially live center.
        let connection = register_endpoint(address, shared.clone())?;
        let source_token = event_loop
            .handle()
            .insert_source(source, |_, _, state| Self::refresh(state))
            .map_err(|error| error.error)?;
        let signal_shared = shared.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("paw-notification-signals".into())
            .spawn(move || {
                while let Ok(SignalWork::Send(signal)) = signal_receiver.recv() {
                    if signal_shared.stopping.load(Ordering::Relaxed) {
                        break;
                    }
                    if let Err(error) = send_signal(&connection, signal) {
                        tracing::debug!(%error, "Notification recipient unavailable");
                    }
                    signal_shared
                        .warned_signal_pressure
                        .store(false, Ordering::Relaxed);
                }
            })
        {
            event_loop.handle().remove(source_token);
            return Err(error.into());
        }
        let icon_shared = shared.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("paw-notification-icons".into())
            .spawn(move || resolve_icons(icon_shared, icon_receiver))
        {
            tracing::warn!(%error, "Notification icons unavailable; using vector fallback");
        }
        Ok(Self {
            shared,
            handle: event_loop.handle(),
            timer: None,
        })
    }

    fn refresh(state: &mut Session) {
        let Some(center) = state.notifications.as_mut() else {
            return;
        };
        if let Some(timer) = center.timer.take() {
            center.handle.remove(timer);
        }
        let now = Instant::now();
        let next = {
            let mut manager = center.shared.lock();
            let changes = manager.tick(now);
            center.shared.dispatch(changes, false);
            manager.next_wake(now)
        };
        if let Some(delay) = next {
            match center
                .handle
                .insert_source(Timer::from_duration(delay), |_, _, state| {
                    if let Some(center) = state.notifications.as_mut() {
                        center.timer = None;
                    }
                    Self::refresh(state);
                    TimeoutAction::Drop
                }) {
                Ok(timer) => center.timer = Some(timer),
                Err(error) => {
                    tracing::warn!(error = %error.error, "Notification timer unavailable")
                }
            }
        }
        tracing::debug!(target: "uwu_redraw", reason = "notifications", "Redraw event");
        state.invalidate_primary();
    }

    pub fn submit(&self, request: Request) -> u32 {
        self.shared.submit(request, 0)
    }

    pub fn set_policy(&self, policy: NotificationTimeout, effects: bool) {
        let mut manager = self.shared.lock();
        let mut changes = manager.set_policy(policy, Instant::now());
        changes.changed |= manager.effects != effects;
        manager.effects = effects;
        self.shared.dispatch(changes, true);
    }

    pub fn fit(
        &self,
        available: i32,
        gap: i32,
        height: impl FnMut(&Notification) -> i32,
    ) -> Vec<Entry> {
        let mut manager = self.shared.lock();
        let (entries, changes) = manager.fit(available, gap, height);
        self.shared.dispatch(changes, true);
        entries
    }

    pub fn hover(&self, hit: Option<Hit>) {
        let mut manager = self.shared.lock();
        let changes = manager.hover(hit, Instant::now());
        self.shared.dispatch(changes, true);
    }

    pub fn activate(&self, hit: Hit) -> Option<InternalAction> {
        let mut manager = self.shared.lock();
        let (action, changes) = manager.activate(hit, Instant::now());
        self.shared.dispatch(changes, true);
        action
    }

    pub fn set_icon_theme(&self, theme: &str, generation: u64) {
        let mut current = self
            .shared
            .icon_theme
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if current.0 == theme && current.1 == generation {
            return;
        }
        *current = (theme.to_owned(), generation);
        let entries = self.shared.lock().reset_icons();
        drop(current);
        if !entries.is_empty() {
            self.shared.ping.ping();
        }
        for data in entries {
            if media::has_media(&data) {
                let _ = self.shared.icons.try_send(IconWork::Resolve(data));
            }
        }
    }
}

impl Drop for Center {
    fn drop(&mut self) {
        if let Some(timer) = self.timer.take() {
            self.handle.remove(timer);
        }
        self.shared.stopping.store(true, Ordering::Relaxed);
        let _ = self.shared.signals.try_send(SignalWork::Stop);
        let _ = self.shared.icons.try_send(IconWork::Stop);
    }
}
