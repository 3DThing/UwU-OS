use gio::{
    glib::{
        self, Variant,
        variant::{Handle, ToVariant},
    },
    prelude::*,
};
use std::{
    error::Error,
    os::fd::{FromRawFd, OwnedFd},
    thread,
    time::{Duration, Instant},
};

use smithay::reexports::calloop::{
    EventLoop, RegistrationToken, channel,
    timer::{TimeoutAction, Timer},
};
use zbus::{
    blocking::{Connection, Proxy, connection::Builder},
    proxy::MethodFlags,
};

use crate::wayland::Session;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PowerAction {
    Logout,
    Lock,
    Suspend,
    Reboot,
    PowerOff,
}

impl PowerAction {
    pub const ALL: [Self; 5] = [
        Self::Lock,
        Self::Logout,
        Self::Suspend,
        Self::Reboot,
        Self::PowerOff,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Lock => "Заблокировать сеанс",
            Self::Logout => "Выйти из сеанса",
            Self::Suspend => "Перейти в спящий режим",
            Self::Reboot => "Перезагрузить компьютер",
            Self::PowerOff => "Выключить компьютер",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Lock => "Приложения останутся открытыми. Для входа потребуется пароль.",
            Self::Logout => "Приложения UwU OS закроются. Откроется экран входа.",
            Self::Suspend => "Компьютер уснёт, а приложения останутся открытыми.",
            Self::Reboot | Self::PowerOff => "Сохраните работу во всех открытых приложениях.",
        }
    }

    fn method(self) -> (&'static str, &'static str) {
        match self {
            Self::Lock | Self::Logout => unreachable!("handled by the compositor"),
            Self::Suspend => ("CanSuspend", "Suspend"),
            Self::Reboot => ("CanReboot", "Reboot"),
            Self::PowerOff => ("CanPowerOff", "PowerOff"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PowerEvent {
    Finished,
    Unavailable,
    Failed,
}

const SERVICE: &str = "org.freedesktop.login1";
const PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";

/// Power state is independent of DRM seat ownership and of authentication.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Awake,
    Preparing,
    Quiescent,
}

// Linux BOOTTIME includes suspend while MONOTONIC excludes it. Sample
// only at transitions; no periodic polling and no wall-clock dependency.
fn suspend_offset_ns() -> i128 {
    use rustix::time::{ClockId, clock_gettime};
    let nanos = |id| {
        let ts = clock_gettime(id);
        i128::from(ts.tv_sec) * 1_000_000_000 + i128::from(ts.tv_nsec)
    };
    let before = nanos(ClockId::Monotonic);
    let boot = nanos(ClockId::Boottime);
    let after = nanos(ClockId::Monotonic);
    boot - (before + after) / 2
}

fn elapsed_suspend_ms(before: i128, after: i128) -> u64 {
    u64::try_from((after - before).max(0) / 1_000_000).unwrap_or(u64::MAX)
}

#[derive(Default)]
pub(crate) struct SleepController {
    phase: Phase,
    inhibitor: Option<OwnedFd>,
    deadline: Option<Instant>,
    timer: Option<RegistrationToken>,
    pub(crate) backend_ready: bool,
    pub(crate) native_backend: bool,
    pub(crate) resume_epoch: u64,
    delay_available: bool,
    suspend_offset: Option<i128>,
}

impl SleepController {
    pub(crate) fn quiescing(&self) -> bool {
        self.phase != Phase::Awake
    }
    pub(crate) fn preparing(&self) -> bool {
        self.phase == Phase::Preparing
    }

    fn begin(&mut self, inhibitor: Option<OwnedFd>, deadline: Instant) -> bool {
        if self.quiescing() {
            // Duplicate true must not replace the first deadline.
            return false;
        }
        self.phase = Phase::Preparing;
        self.inhibitor = inhibitor;
        self.deadline = Some(deadline);
        self.backend_ready = false;
        true
    }

    fn release(&mut self) {
        self.inhibitor = None;
        self.deadline = None;
        if self.quiescing() {
            self.phase = Phase::Quiescent;
        }
    }

    fn awake(&mut self) -> bool {
        if !self.quiescing() {
            return false;
        }
        self.release();
        self.phase = Phase::Awake;
        self.resume_epoch = self.resume_epoch.wrapping_add(1);
        true
    }

    fn ready(&self, now: Instant, recording_pending: bool) -> bool {
        self.phase == Phase::Preparing
            && ((!recording_pending && self.backend_ready)
                || self.deadline.is_some_and(|deadline| now >= deadline))
    }
}

/// FD ownership travels with the sleep notification, never in the menu's
/// request/result state. Losing the receiver also releases the inhibitor.
pub(crate) enum Event {
    Result(PowerEvent),
    LockRequested,
    DelayAvailable(bool),
    Offline,
    Preparing {
        inhibitor: Option<OwnedFd>,
        deadline: Instant,
    },
    Awake,
}

fn login_manager(connection: &Connection) -> zbus::Result<Proxy<'_>> {
    Proxy::new(
        connection,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )
}

// Only opt in after the administrator has validated resume on this installation.
// Probe on the power worker, once per request. Never retry a dispatched sleep.
fn sleep_method(enabled: bool, capability: impl FnOnce() -> Option<String>) -> &'static str {
    if enabled && capability().as_deref() == Some("yes") {
        "SuspendThenHibernate"
    } else {
        "Suspend"
    }
}

fn request(action: PowerAction) -> zbus::Result<PowerEvent> {
    let connection = Builder::system()?
        .method_timeout(Duration::from_secs(90))
        .build()?;
    let manager = login_manager(&connection)?;
    let (check, method) = action.method();
    let allowed: String = manager.call(check, &())?;
    if !matches!(allowed.as_str(), "yes" | "challenge") {
        return Ok(PowerEvent::Unavailable);
    }
    let method = if action == PowerAction::Suspend {
        sleep_method(
            std::path::Path::new("/etc/systemd/sleep.conf.d/60-uwu-long-sleep.conf").is_file(),
            || manager.call("CanSuspendThenHibernate", &()).ok(),
        )
    } else {
        method
    };
    manager.call_with_flags::<_, _, ()>(
        method,
        MethodFlags::AllowInteractiveAuth.into(),
        &(true,),
    )?;
    Ok(PowerEvent::Finished)
}

// Use a private connection so a disconnect can be recovered independently of
// the desktop's other GIO users. All I/O runs on this worker's GLib context.
async fn system_bus() -> Result<gio::DBusConnection, glib::Error> {
    let address = gio::dbus_address_get_for_bus_sync(gio::BusType::System, gio::Cancellable::NONE)?;
    let bus = gio::DBusConnection::for_address_future(
        &address,
        gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
            | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
        None,
    )
    .await?;
    bus.set_exit_on_close(false);
    Ok(bus)
}

fn invalid_reply(message: &str) -> glib::Error {
    glib::Error::new(gio::IOErrorEnum::Failed, message)
}

async fn property<T: glib::variant::FromVariant>(
    bus: &gio::DBusConnection,
    owner: &str,
    name: &str,
) -> Result<T, glib::Error> {
    let parameters = (MANAGER, name).to_variant();
    let result = bus
        .call_future(
            Some(owner),
            PATH,
            "org.freedesktop.DBus.Properties",
            "Get",
            Some(&parameters),
            None,
            gio::DBusCallFlags::NONE,
            5_000,
        )
        .await?;
    result
        .get::<(Variant,)>()
        .and_then(|(value,)| value.get::<T>())
        .ok_or_else(|| invalid_reply("Invalid logind property"))
}

async fn owner(bus: &gio::DBusConnection) -> Result<String, glib::Error> {
    let params = (SERVICE,).to_variant();
    let reply = bus
        .call_future(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "GetNameOwner",
            Some(&params),
            None,
            gio::DBusCallFlags::NONE,
            5_000,
        )
        .await?;
    reply
        .get::<(String,)>()
        .map(|(owner,)| owner)
        .ok_or_else(|| invalid_reply("Invalid logind name owner"))
}

async fn inhibit(bus: &gio::DBusConnection, owner: &str) -> Result<OwnedFd, glib::Error> {
    let params = ("sleep", "UwU OS", "Finish session preparation", "delay").to_variant();
    let (reply, fds) = bus
        .call_with_unix_fd_list_future(
            Some(owner),
            PATH,
            MANAGER,
            "Inhibit",
            Some(&params),
            None,
            gio::DBusCallFlags::NONE,
            5_000,
            None::<&gio::UnixFDList>,
        )
        .await?;
    let (Handle(index),) = reply
        .get::<(Handle,)>()
        .ok_or_else(|| invalid_reply("Invalid logind inhibitor handle"))?;
    let fd = fds.get(index)?;
    // gio 0.18 returns a newly duplicated, owned descriptor from get().
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn preparation_budget(max_usec: u64) -> Duration {
    // Leave room for dispatch and final logind handling. Never use an
    // unbounded delay even if a system administrator configured a huge limit.
    let max = Duration::from_micros(max_usec).min(Duration::from_secs(5));
    max.saturating_sub(Duration::from_millis(250))
}

enum Signal {
    Sleep(bool, Instant),
    LockRequested,
    OwnerChanged,
    Closed,
}

struct Subscriptions(gio::DBusConnection, Vec<gio::SignalSubscriptionId>);
impl Drop for Subscriptions {
    fn drop(&mut self) {
        for id in self.1.drain(..) {
            self.0.signal_unsubscribe(id);
        }
    }
}

async fn watch_once(events: &channel::Sender<Event>) -> Result<(), glib::Error> {
    let bus = system_bus().await?;
    let result = watch_connection(&bus, events).await;
    // Explicitly close the private connection before reconnecting.
    if !bus.is_closed() {
        let _ = bus.close_future().await;
    }
    result
}

async fn watch_connection(
    bus: &gio::DBusConnection,
    events: &channel::Sender<Event>,
) -> Result<(), glib::Error> {
    let (tx, rx) = async_channel::unbounded();
    let mut subscriptions = Subscriptions(bus.clone(), Vec::new());
    let signal = tx.clone();
    subscriptions.1.push(bus.signal_subscribe(
        Some("org.freedesktop.DBus"),
        Some("org.freedesktop.DBus"),
        Some("NameOwnerChanged"),
        Some("/org/freedesktop/DBus"),
        Some(SERVICE),
        gio::DBusSignalFlags::NONE,
        move |_, _, _, _, _, _| {
            let _ = signal.try_send(Signal::OwnerChanged);
        },
    ));
    let signal = tx.clone();
    subscriptions.1.push(bus.signal_subscribe(
        Some(SERVICE),
        Some(MANAGER),
        Some("PrepareForSleep"),
        Some(PATH),
        None,
        gio::DBusSignalFlags::NONE,
        move |_, _, _, _, _, body| {
            if let Some((sleeping,)) = body.get::<(bool,)>() {
                let _ = signal.try_send(Signal::Sleep(sleeping, Instant::now()));
            }
        },
    ));
    let closed = tx.clone();
    bus.connect_closed(move |_, _, _| {
        let _ = closed.try_send(Signal::Closed);
    });
    if bus.is_closed() {
        return Err(invalid_reply("System D-Bus disconnected"));
    }

    // Match subscriptions precede the snapshot. All calls go to the
    // captured unique owner; replacement of logind invalidates the lease.
    let owner = owner(bus).await?;
    // Subscribe only to the session that owns this process. Unlock signals
    // are intentionally ignored: only the current PAM attempt can unlock.
    let pid = (std::process::id(),).to_variant();
    match bus
        .call_future(
            Some(&owner),
            PATH,
            MANAGER,
            "GetSessionByPID",
            Some(&pid),
            None,
            gio::DBusCallFlags::NONE,
            5_000,
        )
        .await
    {
        Ok(reply) => {
            if let Some((path,)) = reply.get::<(glib::variant::ObjectPath,)>() {
                let signal = tx.clone();
                subscriptions.1.push(bus.signal_subscribe(
                    Some(&owner),
                    Some("org.freedesktop.login1.Session"),
                    Some("Lock"),
                    Some(path.as_str()),
                    None,
                    gio::DBusSignalFlags::NONE,
                    move |_, _, _, _, _, _| {
                        let _ = signal.try_send(Signal::LockRequested);
                    },
                ));
            }
        }
        Err(error) => tracing::warn!(%error, "Unable to subscribe to logind session lock"),
    }
    drop(tx);
    let mut budget = preparation_budget(property::<u64>(bus, &owner, "InhibitDelayMaxUSec").await?);
    let mut sleeping = property::<bool>(bus, &owner, "PreparingForSleep").await?;
    let mut inhibitor = if sleeping {
        None
    } else {
        match inhibit(bus, &owner).await {
            Ok(fd) => Some(fd),
            Err(error) => {
                tracing::warn!(%error, "Sleep delay inhibitor unavailable");
                None
            }
        }
    };
    // A sleep may start during acquisition. Re-read the property (uncached).
    sleeping = property::<bool>(bus, &owner, "PreparingForSleep").await?;
    if events
        .send(Event::DelayAvailable(!sleeping && inhibitor.is_some()))
        .is_err()
    {
        return Ok(());
    }
    if sleeping {
        if events
            .send(Event::Preparing {
                inhibitor: inhibitor.take(),
                deadline: Instant::now() + budget,
            })
            .is_err()
        {
            return Ok(());
        }
    } else if events.send(Event::Awake).is_err() {
        return Ok(());
    }

    while let Ok(signal) = rx.recv().await {
        match signal {
            Signal::LockRequested => {
                if events.send(Event::LockRequested).is_err() {
                    return Ok(());
                }
            }
            Signal::OwnerChanged | Signal::Closed => {
                return Err(invalid_reply("logind connection changed"));
            }
            Signal::Sleep(true, received) if !sleeping => {
                sleeping = true;
                if events.send(Event::DelayAvailable(false)).is_err() {
                    return Ok(());
                }
                if events
                    .send(Event::Preparing {
                        inhibitor: inhibitor.take(),
                        deadline: received + budget,
                    })
                    .is_err()
                {
                    return Ok(());
                }
            }
            Signal::Sleep(false, _) if sleeping => {
                sleeping = false;
                if events.send(Event::Awake).is_err() {
                    return Ok(());
                }
                budget =
                    preparation_budget(property::<u64>(bus, &owner, "InhibitDelayMaxUSec").await?);
                inhibitor = match inhibit(bus, &owner).await {
                    Ok(fd) => Some(fd),
                    Err(error) => {
                        tracing::warn!(%error, "Unable to renew sleep inhibitor");
                        None
                    }
                };
                if events
                    .send(Event::DelayAvailable(inhibitor.is_some()))
                    .is_err()
                {
                    return Ok(());
                }
            }
            Signal::Sleep(_, _) => {}
        }
    }
    Err(invalid_reply("logind signal stream closed"))
}

fn watch_resume(events: &channel::Sender<Event>) {
    let context = glib::MainContext::new();
    if let Err(error) = context.with_thread_default(|| {
        context.block_on(async {
            let mut delay = Duration::from_millis(250);
            loop {
                let started = Instant::now();
                match watch_once(events).await {
                    Ok(()) => break,
                    Err(error) => tracing::warn!(%error, "Reconnecting sleep monitor"),
                }
                if events.send(Event::Offline).is_err() {
                    break;
                }
                if started.elapsed() > Duration::from_secs(30) {
                    delay = Duration::from_millis(250);
                }
                glib::timeout_future(delay).await;
                delay = (delay * 2).min(Duration::from_secs(30));
            }
        })
    }) {
        tracing::warn!(%error, "Unable to run sleep monitor");
        let _ = events.send(Event::Offline);
    }
}

fn cancel_timer(state: &mut Session) {
    if let Some(token) = state.sleep.timer.take() {
        state.loop_handle().remove(token);
    }
}

/// Called after backend and capture callbacks have processed the dispatch
/// batch. No waiting, joining or synchronous D-Bus in the compositor.
pub(crate) fn progress(state: &mut Session) {
    if state
        .sleep
        .ready(Instant::now(), state.video_capture.is_some())
    {
        let timed_out = !state.sleep.backend_ready || state.video_capture.is_some();
        cancel_timer(state);
        state.sleep.release();
        if timed_out {
            if let Some(request) = &state.request_redraw {
                request(false, &[], &[]);
            }
            tracing::warn!("Sleep preparation deadline reached; releasing delay inhibitor");
        } else {
            tracing::info!("Sleep preparation complete; releasing delay inhibitor");
        }
    }
}

fn begin(state: &mut Session, inhibitor: Option<OwnedFd>, deadline: Instant) {
    if !state.sleep.begin(inhibitor, deadline) {
        return;
    }
    state.autostart.before_sleep();
    state.save_sleep_windows();
    if state.sleep.native_backend && !state.lock_for_sleep() {
        tracing::error!("Sleep is not protected: native lock unavailable");
    }
    state.lock.invalidate_presentations();
    state.sleep.suspend_offset = Some(suspend_offset_ns());
    tracing::info!("Preparing session for sleep");
    // Native DRM acknowledges after its in-flight frame completes. Nested
    // Winit has no KMS pageflip to drain; rendering is gated independently.
    state.sleep.backend_ready = !state.sleep.native_backend;
    if let Some(recording) = &mut state.video_capture {
        recording.stop();
        state.shell.screenshot.stop = true;
    }
    if state.shell.screenshot.open {
        state.shell.screenshot.open = false;
        state.restore_screenshot_focus();
    }
    state.cancel_window_interaction();
    state.cancel_indicator_request();
    state.shell.dock.reset_pointer();
    state.shell.screenshot.cancel_pointer();
    // Invalidate pending PNG publication to clipboard across a sleep cycle.
    state.screenshot_generation = state.screenshot_generation.wrapping_add(1);
    let handle = state.loop_handle();
    match handle.insert_source(Timer::from_deadline(deadline), |_, _, state| {
        state.sleep.timer = None;
        progress(state);
        TimeoutAction::Drop
    }) {
        Ok(token) => state.sleep.timer = Some(token),
        Err(error) => {
            tracing::warn!(error = %error.error, "Unable to arm sleep deadline");
            state.sleep.release();
        }
    }
    state.dirty = true;
    if let Some(request) = &state.request_redraw {
        request(false, &[], &[]);
    }
}

fn resume(state: &mut Session, logind_completed: bool) {
    cancel_timer(state);
    let offset = state.sleep.suspend_offset.take();
    if state.sleep.awake() {
        state.refresh_power();
        state.restore_sleep_windows();
        // The pre-suspend black frame is not proof that the unlock UI
        // has appeared after resume. Reject input until a fresh page flip.
        state.lock.invalidate_presentations();
        if let Some(before) = offset.filter(|_| logind_completed) {
            let suspended_ms = elapsed_suspend_ms(before, suspend_offset_ns());
            if suspended_ms < 100 {
                tracing::warn!(
                    suspended_ms,
                    epoch = state.sleep.resume_epoch,
                    "Sleep cycle completed without measurable suspended time"
                );
            } else {
                tracing::info!(
                    suspended_ms,
                    epoch = state.sleep.resume_epoch,
                    "Sleep cycle completed; estimated suspended time"
                );
            }
        } else {
            tracing::warn!("Sleep monitor lost; cycle outcome unknown");
        }
        state.refresh_output = true;
        state.dirty = true;
        if let Some(request) = &state.request_redraw {
            request(false, &[], &[]);
        }
    }
}

pub fn attach(
    event_loop: &EventLoop<'static, Session>,
    state: &mut Session,
) -> Result<(), Box<dyn Error>> {
    let (events, updates) = channel::channel();
    event_loop
        .handle()
        .insert_source(updates, |event, _, state| {
            let channel::Event::Msg(event) = event else {
                return;
            };
            match event {
                Event::LockRequested => {
                    state.begin_native_lock();
                }
                Event::DelayAvailable(available) => state.sleep.delay_available = available,
                Event::Offline => {
                    state.sleep.delay_available = false;
                    // The old logind owner can no longer coordinate this cycle.
                    // Do not permanently freeze the desktop if logind is gone.
                    // Authentication/lock state is independent and must never be
                    // cleared by this recovery path.
                    resume(state, false);
                }
                Event::Preparing {
                    inhibitor,
                    deadline,
                } => begin(state, inhibitor, deadline),
                Event::Awake => resume(state, true),
                Event::Result(result) => {
                    state.shell.menu.power_result(result);
                    state.dirty = true;
                }
            }
        })
        .map_err(|error| error.error)?;
    let resume_events = events.clone();
    thread::Builder::new()
        .name("logind-sleep".into())
        .spawn(move || watch_resume(&resume_events))?;
    state.power_events = Some(events);
    state.shell.menu.standalone = true;
    Ok(())
}

pub fn execute(state: &mut Session, action: PowerAction) {
    let Some(events) = state.power_events.clone() else {
        return;
    };
    if !state.shell.menu.begin_power(action) {
        return;
    }
    if action == PowerAction::Suspend && (!state.sleep.delay_available || state.sleep.quiescing()) {
        state.shell.menu.power_result(PowerEvent::Unavailable);
        state.dirty = true;
        return;
    }
    if action == PowerAction::Lock {
        let result = if state.begin_native_lock() {
            PowerEvent::Finished
        } else {
            PowerEvent::Unavailable
        };
        state.shell.menu.power_result(result);
        state.dirty = true;
        return;
    }
    if action == PowerAction::Suspend
        && state.sleep.native_backend
        && !uwu_session_lock::auth::available()
    {
        state.shell.menu.power_result(PowerEvent::Unavailable);
        state.dirty = true;
        return;
    }
    if action == PowerAction::Logout {
        state.stop.stop();
        return;
    }
    if let Err(error) = thread::Builder::new()
        .name("logind-power".into())
        .spawn(move || {
            let result = request(action).unwrap_or_else(|error| {
                tracing::warn!(%error, "logind power action failed");
                PowerEvent::Failed
            });
            let _ = events.send(Event::Result(result));
        })
    {
        tracing::warn!(%error, "Unable to start power request");
        state.shell.menu.power_result(PowerEvent::Failed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn long_sleep_requires_opt_in_and_permission() {
        assert_eq!(
            sleep_method(false, || panic!("unexpected probe")),
            "Suspend"
        );
        for reply in [None, Some("na"), Some("no"), Some("challenge")] {
            assert_eq!(sleep_method(true, || reply.map(String::from)), "Suspend");
        }
        assert_eq!(
            sleep_method(true, || Some("yes".into())),
            "SuspendThenHibernate"
        );
    }

    #[test]
    fn duplicate_prepare_does_not_extend_deadline() {
        let mut sleep = SleepController::default();
        let now = Instant::now();
        assert!(sleep.begin(None, now + Duration::from_secs(1)));
        assert!(!sleep.begin(None, now + Duration::from_secs(10)));
        assert!(!sleep.ready(now, false));
        assert!(sleep.ready(now + Duration::from_secs(1), true));
        sleep.release();
        assert!(sleep.quiescing());
        assert!(sleep.awake());
        assert_eq!(sleep.resume_epoch, 1);
        assert!(!sleep.awake());
    }

    #[test]
    fn readiness_requires_both_backend_and_recording() {
        let mut sleep = SleepController::default();
        let now = Instant::now();
        sleep.begin(None, now + Duration::from_secs(1));
        assert!(!sleep.ready(now, false));
        sleep.backend_ready = true;
        assert!(!sleep.ready(now, true));
        assert!(sleep.ready(now, false));
        sleep.release();
        assert!(!sleep.ready(now, false));
    }

    #[test]
    fn disconnect_releases_old_cycle_and_cannot_extend_next_cycle() {
        let mut sleep = SleepController::default();
        let now = Instant::now();
        sleep.begin(None, now + Duration::from_secs(2));
        sleep.release();
        assert!(sleep.awake());
        assert_eq!(sleep.resume_epoch, 1);
        assert!(sleep.begin(None, now + Duration::from_secs(3)));
        assert!(!sleep.ready(now + Duration::from_secs(2), true));
        assert!(sleep.ready(now + Duration::from_secs(3), true));
    }

    #[test]
    fn suspend_duration_is_clamped_and_excludes_awake_time() {
        assert_eq!(elapsed_suspend_ms(10_000_000, 10_000_000), 0);
        assert_eq!(elapsed_suspend_ms(10_000_000, 9_000_000), 0);
        assert_eq!(elapsed_suspend_ms(10_000_000, 1_510_000_000), 1500);
        assert_eq!(elapsed_suspend_ms(0, 999_999), 0);
    }

    #[test]
    fn delay_is_bounded_and_leaves_margin() {
        assert_eq!(preparation_budget(100_000), Duration::ZERO);
        assert_eq!(preparation_budget(1_000_000), Duration::from_millis(750));
        assert_eq!(preparation_budget(u64::MAX), Duration::from_millis(4750));
    }
}
