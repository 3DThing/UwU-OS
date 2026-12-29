pub(crate) mod application_bus;
pub(crate) mod applications;
pub(crate) mod autostart;
mod command;
pub(crate) mod desktop;
mod file_manager;
mod gtk_theme;
mod happ;
pub(crate) mod launch;
pub(crate) mod levels;
pub(crate) mod notifications;

mod icons;
pub(crate) mod idle;
pub(crate) mod indicators;
pub(crate) mod tray;

pub(crate) mod power;
pub mod preferences;

pub(crate) mod session_power;

pub(crate) mod shortcuts;

pub(crate) mod codex_resume;
pub(crate) mod volumes;

/// Coalesce retries while a watcher is unavailable. The timer never holds the loop alive.
fn retry_timer<'l>(
    event_loop: &smithay::reexports::calloop::EventLoop<'l, crate::wayland::Session>,
    ping: smithay::reexports::calloop::ping::Ping,
) -> impl Fn(u64) -> bool + use<'l> {
    use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
    let handle = event_loop.handle().downgrade();
    let scheduled = std::rc::Rc::new(std::cell::Cell::new(false));
    move |seconds| {
        let Some(handle) = handle.upgrade() else {
            return false;
        };
        if scheduled.replace(true) {
            return false;
        }
        let guard = scheduled.clone();
        let ping = ping.clone();
        let timer = Timer::from_duration(std::time::Duration::from_secs(seconds));
        if handle
            .insert_source(timer, move |_, _, _| {
                guard.set(false);
                ping.ping();
                TimeoutAction::Drop
            })
            .is_err()
        {
            scheduled.set(false);
            return false;
        }
        true
    }
}
