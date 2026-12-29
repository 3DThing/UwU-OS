//! XDG login applications and HAPP tunnel recovery for a real desktop session.
use crate::wayland::Session;
use gio::{DesktopAppInfo, glib};
use smithay::reexports::calloop::{
    channel,
    timer::{TimeoutAction, Timer},
};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

const HAPP: &str = "/opt/happ/bin/Happ";
const TUN: &str = "happ-xray";

#[derive(Default)]
pub(crate) struct Autostart {
    scheduled: Option<u64>,
    started: bool,
    happ: bool,
    previous_tunnel: Option<u32>,
}

impl Autostart {
    pub fn before_sleep(&mut self) {
        // Preserve intent across a second sleep in the middle of recovery.
        if self.happ && self.previous_tunnel.is_none() {
            self.previous_tunnel = tunnel_id();
        }
    }
}

pub(crate) fn tunnel_id() -> Option<u32> {
    let up = fs::read_to_string(format!("/sys/class/net/{TUN}/flags"))
        .ok()
        .and_then(|s| u32::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok())
        .is_some_and(|flags| flags & 1 != 0);
    if !up {
        return None;
    }
    fs::read_to_string(format!("/sys/class/net/{TUN}/ifindex"))
        .ok()?
        .trim()
        .parse()
        .ok()
}

fn enabled(path: &Path) -> bool {
    let k = glib::KeyFile::new();
    k.load_from_file(path, glib::KeyFileFlags::NONE).is_ok() && uwu_autostart::evaluate(&k).is_ok()
}
#[derive(Default)]
struct Entries {
    regular: Vec<PathBuf>,
    happ: bool,
}

fn discover(roots: impl IntoIterator<Item = PathBuf>) -> Entries {
    let files = uwu_autostart::discover(roots);
    let mut entries = Entries::default();
    for (name, paths) in files {
        let Some(path) = paths.into_iter().next() else {
            continue;
        };
        if !path.is_file() || !enabled(&path) {
            continue;
        }
        if name == "Happ.desktop"
            && DesktopAppInfo::from_filename(&path)
                .and_then(|a| a.string("Exec"))
                .is_some_and(|s| s.trim() == "/opt/happ/bin/Happ --autostart")
        {
            entries.happ = true;
        } else {
            entries.regular.push(path);
        }
    }
    entries
}

fn unlocked(state: &Session, epoch: u64) -> bool {
    !state.sleep.quiescing() && !state.lock.locked() && state.sleep.resume_epoch == epoch
}

// Called after KMS presentation or standalone submission. No polling in idle.
pub(crate) fn presented(state: &mut Session) {
    let epoch = state.sleep.resume_epoch;
    if state.autostart.scheduled == Some(epoch) || !unlocked(state, epoch) {
        return;
    }
    let login = state.sleep.native_backend && !state.autostart.started;
    let (tx, rx) = channel::channel::<(Entries, Option<crate::wayland::sleep_windows::Layout>)>();
    if let Err(error) = state
        .loop_handle()
        .insert_source(rx, move |event, _, state| {
            let channel::Event::Msg((Entries { regular, happ }, layout)) = event else {
                return;
            };
            if !unlocked(state, epoch) {
                if state.sleep.resume_epoch == epoch {
                    state.autostart.scheduled = None;
                }
                return;
            }
            // Other clients are frozen by the kernel during suspend and survive it.
            if !state.autostart.started {
                if let Some(layout) = layout {
                    if happ && layout.vpn {
                        happ_command(state, "--autostart");
                        // Linux interface indices are positive. Accept any live tunnel on login.
                        state.autostart.previous_tunnel = Some(0);
                    }
                    state.start_login_windows(layout, &regular);
                }
                for path in regular {
                    state.launcher.launch(
                        &state.socket,
                        "gio".as_ref(),
                        &["launch".into(), path.into()],
                    );
                }
            }
            let previously_started = state.autostart.started && state.autostart.happ;
            state.autostart.started = true;
            state.autostart.happ = happ;
            if !happ {
                state.autostart.previous_tunnel = None;
            } else if let Some(previous) = state.autostart.previous_tunnel {
                recover(state, epoch, previous);
            } else if !previously_started {
                happ_command(state, "--autostart");
            }
        })
    {
        tracing::warn!(error = %error.error, "Cannot register autostart");
        return;
    }
    match std::thread::Builder::new()
        .name("xdg-autostart".into())
        .spawn(move || {
            let roots = std::iter::once(glib::user_config_dir()).chain(glib::system_config_dirs());
            let _ = tx.send((
                discover(roots),
                login.then(Session::read_login_windows).flatten(),
            ));
        }) {
        Ok(_) => state.autostart.scheduled = Some(epoch),
        Err(error) => tracing::warn!(%error, "Cannot scan autostart entries"),
    }
}

fn happ_command(state: &mut Session, arg: &str) {
    state.launcher.launch(
        &state.socket,
        HAPP.as_ref(),
        &["-platform".into(), "wayland".into(), arg.into()],
    );
}

fn network_ready() -> bool {
    fs::read_to_string("/proc/net/route").is_ok_and(|routes| {
        routes.lines().any(|line| {
            let mut fields = line.split_whitespace();
            let Some(dev) = fields.next() else {
                return false;
            };
            dev != TUN
                && fields.next() == Some("00000000")
                && fs::read_to_string(format!("/sys/class/net/{dev}/carrier"))
                    .is_ok_and(|s| s.trim() == "1")
        })
    })
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    Network,
    Disconnect,
    Connect,
}

impl Phase {
    fn advance(&mut self, online: bool, up: bool) -> Option<&'static str> {
        if !online {
            return None;
        }
        match *self {
            Self::Network if up => {
                *self = Self::Disconnect;
                Some("happ://disconnect")
            }
            Self::Network | Self::Disconnect if !up => {
                *self = Self::Connect;
                Some("happ://connect")
            }
            _ => None,
        }
    }
}

// Give the client time to register its URI handler. Retry only while down.
fn login_connect(ticks: u32, up: bool, online: bool) -> Option<&'static str> {
    (!up && online && ticks >= 4 && (ticks - 4).is_multiple_of(10)).then_some("happ://connect")
}

#[test]
fn login_waits_for_happ_and_respects_live_tunnel() {
    assert_eq!(login_connect(1, false, true), None);
    assert_eq!(login_connect(4, false, false), None);
    assert_eq!(login_connect(14, false, true), Some("happ://connect"));
    assert_eq!(login_connect(24, true, true), None);
}

fn recover(state: &mut Session, epoch: u64, previous: u32) {
    let mut phase = Phase::Network;
    let mut ticks = 0;
    let second = Duration::from_secs(1);
    let timer = Timer::from_duration(second);
    if let Err(error) = state
        .loop_handle()
        .insert_source(timer, move |_, _, state| {
            if !unlocked(state, epoch) {
                if state.sleep.resume_epoch == epoch {
                    state.autostart.scheduled = None;
                }
                return TimeoutAction::Drop;
            }
            ticks += 1;
            let current = tunnel_id();
            // The client may have rebuilt its tunnel while the desktop was locked.
            if current.is_some_and(|id| id != previous || phase == Phase::Connect) {
                state.autostart.previous_tunnel = None;
                return TimeoutAction::Drop;
            }
            if ticks > 60 {
                tracing::warn!(?phase, "HAPP tunnel recovery timed out");
                state.autostart.previous_tunnel = None;
                return TimeoutAction::Drop;
            }
            let command = if previous == 0 {
                login_connect(ticks, current.is_some(), network_ready())
            } else {
                phase.advance(network_ready(), current.is_some())
            };
            if let Some(command) = command {
                happ_command(state, command);
            }
            TimeoutAction::ToDuration(second)
        })
    {
        tracing::warn!(error = %error.error, "Cannot schedule HAPP recovery");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overrides_and_session_filters() {
        let temp = tempfile::tempdir().unwrap();
        let roots = ["user", "system"].map(|name| temp.path().join(name));
        for root in &roots {
            fs::create_dir_all(root.join("autostart")).unwrap();
        }
        let write = |idx: usize, name: &str, extra: &str| {
            let path = roots[idx].join("autostart").join(name);
            fs::write(
                &path,
                format!("[Desktop Entry]\nType=Application\nName=Test\nExec=/bin/true\n{extra}\n"),
            )
            .unwrap();
            path
        };
        write(1, "hidden.desktop", "");
        write(0, "hidden.desktop", "Hidden=true");
        write(0, "foreign.desktop", "OnlyShowIn=XFCE;");
        write(1, "excluded.desktop", "NotShowIn=GNOME;Paw;");
        write(0, "disabled.desktop", "X-GNOME-Autostart-enabled=false");
        write(1, "missing.desktop", "TryExec=/nonexistent/uwu-program");
        let visible = write(1, "allowed.desktop", "OnlyShowIn=UwU;\nNoDisplay=true");
        assert_eq!(discover(roots).regular, vec![visible]);
    }

    #[test]
    fn stale_tunnel_waits_for_network_then_for_disconnect() {
        let mut phase = Phase::Network;
        assert_eq!(phase.advance(false, true), None);
        assert_eq!(phase.advance(true, true), Some("happ://disconnect"));
        assert_eq!(phase.advance(true, true), None);
        assert_eq!(phase.advance(false, false), None);
        assert_eq!(phase.advance(true, false), Some("happ://connect"));
        assert_eq!(phase.advance(true, false), None);
        assert_eq!(phase.advance(true, true), None);
    }

    #[test]
    fn lost_tunnel_connects_directly() {
        let mut phase = Phase::Network;
        assert_eq!(phase.advance(true, false), Some("happ://connect"));
        assert_eq!(phase, Phase::Connect);
    }
}

#[test]
#[ignore = "read-only check of the current desktop environment"]
fn inspect_local_autostart() {
    let roots = std::iter::once(glib::user_config_dir()).chain(glib::system_config_dirs());
    let entries = discover(roots);
    eprintln!(
        "regular={}, HAPP={}, tunnel={}, network={}",
        entries.regular.len(),
        entries.happ,
        tunnel_id().is_some(),
        network_ready()
    );
}
