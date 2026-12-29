//! Use the panel clock and UPower events, without an idle polling thread.
use super::{
    notifications::{Kind, Request, Source},
    session_power::{PowerAction, execute},
};
use crate::wayland::Session;
use std::time::Instant;
use uwu_preferences::power::IdlePolicy;

#[derive(Default)]
pub struct Idle {
    policy: IdlePolicy,
    last: Option<Instant>,
    warned: bool,
    critical: bool,
    suspended: bool,
}
impl Idle {
    pub fn configure(&mut self, policy: IdlePolicy) {
        if self.policy != policy {
            *self = Self {
                policy,
                ..Default::default()
            };
            self.activity();
        }
    }
    pub fn activity(&mut self) {
        if self.policy.lock_minutes != [0; 2] || self.policy.suspend_minutes != [0; 2] {
            self.last = Some(Instant::now());
            self.suspended = false;
        }
    }
}
fn elapsed(minutes: u16, secs: u64) -> bool {
    minutes != 0 && secs >= u64::from(minutes) * 60
}
pub fn tick(state: &mut Session) {
    if state.outputs_control.is_none() || !state.native_seat_active || state.sleep.quiescing() {
        return;
    }
    let battery = state
        .shell
        .tray
        .status
        .power
        .battery
        .as_ref()
        .filter(|b| b.state == 2);
    let source = usize::from(battery.is_some());
    let idle = &mut state.idle;
    let p = idle.policy;
    let charge = battery.map_or(101, |b| b.percentage);
    let low = p.warning_percent > 0 && charge <= u32::from(p.warning_percent.min(100));
    if low
        && !idle.warned
        && let Some(center) = &state.notifications
    {
        center.submit(Request {
            source: Source::Internal(None),
            app_name: "Питание".into(),
            app_icon: "battery-low".into(),
            media: Default::default(),
            summary: "Низкий заряд батареи".into(),
            body: format!("Осталось {charge} %. Подключите питание."),
            kind: Kind::Warning,
            timeout: -1,
            actions: Vec::new(),
            resident: false,
            dismissible: true,
        });
    }
    idle.warned = low;
    let critical = p.suspend_critical && charge <= 5;
    let first = critical && !idle.critical;
    idle.critical = critical;
    let seconds = idle.last.map_or(0, |t| t.elapsed().as_secs());
    if first || (!idle.suspended && elapsed(p.suspend_minutes[source], seconds)) {
        idle.suspended = true;
        execute(state, PowerAction::Suspend);
    } else if !state.lock.locked() && elapsed(p.lock_minutes[source], seconds) {
        state.begin_native_lock();
    }
}
#[test]
fn timer_boundaries() {
    assert!(!elapsed(0, u64::MAX));
    assert!(!elapsed(3, 179));
    assert!(elapsed(3, 180));
}
