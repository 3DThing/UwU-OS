//! Serialize hardware changes off the compositor thread. Only the active
//! physical session owns the machine. Nested sessions change their own UI.
use crate::wayland::Session;
use smithay::reexports::calloop::{EventLoop, channel};
use std::{io, process::Command, sync::mpsc, thread};
use uwu_preferences::power::Mode;

const HELPER: &str = "/usr/lib/uwu-os/uwu-power-apply";
type Request = (Mode, u8, Option<std::num::NonZeroU32>);
fn apply(id: &str, limit: u8, cores: Option<std::num::NonZeroU32>) -> String {
    let mut command = Command::new("/usr/bin/pkexec");
    command.args(["--disable-internal-agent", HELPER, id]);
    if id == Mode::PowerSaver.id() {
        command.arg(limit.to_string());
        if let Some(n) = cores {
            command.arg(n.to_string());
        }
    }
    match super::command::output(&mut command, std::time::Duration::from_secs(15)) {
        Ok(out) if out.status.success() && (id == "restore" || !out.stdout.is_empty()) => {
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        }
        result => {
            tracing::warn!(?result, "Power helper failed");
            "Нет подтверждения от оборудования".into()
        }
    }
}

pub struct Worker {
    send: mpsc::Sender<Request>,
    thread: thread::JoinHandle<()>,
}
impl Worker {
    pub fn finish(self) {
        drop(self.send);
        if self.thread.join().is_err() {
            tracing::warn!("Power worker stopped unexpectedly");
        }
    }
}
fn profile_request(mode: Mode, limit: u8, cores: Option<std::num::NonZeroU32>) -> Request {
    match mode {
        Mode::PowerSaver => (mode, limit, cores),
        Mode::Balanced | Mode::Performance => (mode, 100, None),
    }
}

#[test]
fn only_saver_limits_cpu() {
    let one = std::num::NonZeroU32::new(1);
    for mode in [Mode::Balanced, Mode::Performance] {
        assert_eq!(profile_request(mode, 30, one), (mode, 100, None));
    }
    assert_eq!(
        profile_request(Mode::PowerSaver, 30, one),
        (Mode::PowerSaver, 30, one)
    );
}

impl Session {
    fn power_request(&self) -> Request {
        profile_request(
            self.shell.tray.power_mode,
            self.saver_limit,
            self.saver_cores,
        )
    }
    fn report_power(&mut self, report: String) {
        self.launcher
            .publish_power(self.shell.tray.power_mode, &report);
        self.shell.tray.power_report(report);
        self.dirty = true;
    }
    pub fn refresh_power(&mut self) {
        if let Some(worker) = &self.power_worker {
            if self.native_seat_active {
                let sent = worker.send.send(self.power_request()).is_ok();
                self.report_power(
                    if sent {
                        "Применение настроек…"
                    } else {
                        "Служба питания остановлена"
                    }
                    .into(),
                );
            }
        } else {
            self.report_power("Вложенный сеанс · только оформление".into());
        }
    }
}
pub fn attach(
    events: &EventLoop<'static, Session>,
    state: &mut Session,
    native: bool,
) -> io::Result<()> {
    if native {
        let (send, recv) = mpsc::channel::<Request>();
        let (tx, rx) = channel::channel::<(Request, String)>();
        events
            .handle()
            .insert_source(rx, |msg, _, session| {
                if let channel::Event::Msg((mode, report)) = msg
                    && mode == session.power_request()
                {
                    session.report_power(report);
                }
            })
            .map_err(|e| e.error)?;
        let thread = thread::Builder::new()
            .name("uwu-power".into())
            .spawn(move || {
                let mut used = false;
                while let Ok(first) = recv.recv() {
                    let next = recv.try_iter().last().unwrap_or(first);
                    used = true;
                    let _ = tx.send((next, apply(next.0.id(), next.1, next.2)));
                }
                if used {
                    apply("restore", uwu_preferences::power::DEFAULT_LIMIT, None);
                }
            })?;
        state.power_worker = Some(Worker { send, thread });
    }
    state.refresh_power();
    Ok(())
}
