//! One instance per active fan. systemd runs restore even after SIGKILL or watchdog expiry.
use std::{
    ffi::{CStr, CString, c_char, c_void},
    fs, io,
    path::Path,
    thread::sleep,
    time::Duration,
};
use uwu_cooling::{Fan, Profile, detect, read, state_path};

#[link(name = "systemd")]
unsafe extern "C" {
    fn sd_session_get_state(session: *const c_char, state: *mut *mut c_char) -> i32;
    fn free(ptr: *mut c_void);
    fn sd_notify(unset: i32, state: *const std::ffi::c_char) -> i32;
}
// Switching VTs leaves an online session alive. Logout enters closing
// even when background processes keep the session scope around.
fn session_alive(state: &[u8]) -> bool {
    matches!(state, b"active" | b"online")
}

fn logged_in(session: &CStr) -> bool {
    let mut state = std::ptr::null_mut();
    // SAFETY: libsystemd allocates a C string on success. Free it once.
    unsafe {
        if sd_session_get_state(session.as_ptr(), &mut state) < 0 {
            return false;
        }
        let alive = session_alive(CStr::from_ptr(state).to_bytes());
        free(state.cast());
        alive
    }
}
fn notify(msg: &std::ffi::CStr) -> io::Result<()> {
    if unsafe { sd_notify(0, msg.as_ptr()) } <= 0 {
        return Err(io::Error::other("systemd недоступен"));
    }
    Ok(())
}
fn set(path: &Path, v: u32) -> io::Result<()> {
    fs::write(path, format!("{v}\n"))
}
fn restore(fan: &Fan) -> io::Result<()> {
    if !fan.same_device() {
        return Err(io::Error::other("Контроллер сменился"));
    }
    for _ in 0..3 {
        if set(&fan.mode, fan.automatic()).is_ok() && read(&fan.mode).ok() == Some(fan.automatic())
        {
            return Ok(());
        }
        sleep(Duration::from_millis(150));
    }
    // Still in manual mode: request full speed and leave the recovery record.
    if fan.same_device() && read(&fan.mode).ok() == Some(1) {
        set(&fan.target, fan.output(fan.max))?
    }
    Err(io::Error::other("Ошибка возврата штатного режима"))
}
#[derive(Default)]
struct Control {
    last: u32,
    stalled: u8,
}
impl Control {
    fn tick(&mut self, fan: &Fan, profile: Profile) -> io::Result<()> {
        if !fan.same_device() || read(&fan.mode)? != 1 {
            return Err(io::Error::other("Изменился режим вентилятора"));
        }
        let (temp, rpm) = fan.sample()?;
        let demand = fan.request(profile, temp)?;
        self.stalled = if rpm < 100 || (fan.automatic() == 0 && rpm < demand / 2) {
            self.stalled + 1
        } else {
            0
        };
        if self.stalled >= 5 {
            return Err(io::Error::other("Вентилятор не запускается"));
        }
        // Follow increases immediately. Suppress small downward fluctuations.
        if demand > self.last
            || self.last - demand > fan.max / 100
            || (demand == fan.min && demand != self.last)
        {
            set(&fan.target, fan.output(demand))?;
            self.last = demand;
        }
        Ok(())
    }
}
const LEGACY: &str = "cpu-cooling.service";
fn systemctl(args: &[&str]) -> io::Result<()> {
    let output = std::process::Command::new("/usr/bin/systemctl")
        .env_clear()
        .args(args)
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).to_string(),
        ));
    }
    Ok(())
}
fn active(units: &[&str]) -> io::Result<bool> {
    let status = std::process::Command::new("/usr/bin/systemctl")
        .env_clear()
        .args(["is-active", "--quiet"])
        .args(units)
        .status()?;
    match status.code() {
        Some(0) => Ok(true),
        Some(3 | 4) => Ok(false), // inactive or not installed
        _ => Err(io::Error::other("Не удалось проверить службы охлаждения")),
    }
}
// Stop only the known Apple SMC minimum-speed controller. Record the obligation
// before stopping it so ExecStopPost can recover even during failed startup.
fn release_previous(fan: &Fan, resume: &Path) -> io::Result<()> {
    if active(&["fancontrol.service"])?
        || (fan.mode.to_string_lossy().ends_with("_manual")
            && active(&["mbpfan.service", "macfanctld.service"])?)
    {
        return Err(io::Error::other("Уже работает другая служба охлаждения"));
    }
    if !fan.is_smc() {
        return Ok(());
    }
    if active(&[LEGACY])? {
        let spec = std::process::Command::new("/usr/bin/systemctl")
            .env_clear()
            .args(["show", "-p", "ExecStart", "--value", LEGACY])
            .output()?;
        if !spec.status.success()
            || !String::from_utf8_lossy(&spec.stdout)
                .contains("/usr/local/lib/cpu-cooling/controller.py ")
        {
            return Err(io::Error::other("Неизвестный контроллер CPU"));
        }
        fs::write(resume, b"")?;
        systemctl(&["stop", LEGACY])?;
    }
    Ok(())
}
fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [action, id] = args.as_slice() else {
        return Err(io::Error::other("Неверные параметры"));
    };
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit() || b == b'_') {
        return Err(io::Error::other("Неверное устройство"));
    }
    let owner = state_path(id, "owner");
    let resume = state_path(id, "resume");
    if action == "restore" {
        if owner.try_exists()? {
            let (fan, _): (Fan, Profile) = serde_json::from_slice(&fs::read(&owner)?)?;
            restore(&fan)?;
            fs::remove_file(owner)?;
        }
        if resume.try_exists()? {
            // Never replace a pending shutdown transaction.
            systemctl(&["--job-mode=fail", "start", LEGACY])?;
            fs::remove_file(resume)?;
        }
        return Ok(());
    }
    let data = fs::read(state_path(id, "profile"))?;
    let (fan, mut profile, session): (Fan, Profile, Option<String>) =
        serde_json::from_slice(&data)?;
    let mut session = session.map(CString::new).transpose()?;
    if matches!(profile, Profile::Manual(_)) != session.is_some() {
        return Err(io::Error::other("Недопустимый сеанс охлаждения"));
    }
    if action != "run"
        || &fan.id != id
        || resume.try_exists()?
        || !fan.same_device()
        || owner.try_exists()?
        || fan.current()? != Profile::Standard
    {
        return Err(io::Error::other("Не удалось проверить устройство"));
    }
    release_previous(&fan, &resume)?;
    let fan = detect()
        .into_iter()
        .find(|f| f.matches(&fan) && f.valid(profile))
        .ok_or_else(|| io::Error::other("Профиль не соответствует устройству"))?;
    fan.request(profile, fan.sample()?.0)?;
    let tmp = state_path(id, "pending");
    fs::write(&tmp, serde_json::to_vec(&(&fan, profile))?)?;
    fs::rename(&tmp, &owner)?;
    set(&fan.mode, 1)?;
    let mut control = Control::default();
    control.tick(&fan, profile)?;
    notify(c"READY=1")?;
    loop {
        sleep(Duration::from_secs(1));
        if session.as_deref().is_some_and(|id| !logged_in(id)) {
            // Standard is restored by ExecStopPost. Only active curves
            // may take over directly, without restarting the controller.
            let Some(points) = uwu_cooling::curves::Curves::load()?.get(&fan) else {
                return Ok(());
            };
            profile = Profile::Curve(points);
            if !fan.valid(profile) {
                return Err(io::Error::other("График вне диапазона контроллера"));
            }
            control = Control::default();
            control.tick(&fan, profile)?;
            fs::write(&tmp, serde_json::to_vec(&(&fan, profile))?)?;
            fs::rename(&tmp, &owner)?;
            session = None;
        } else {
            control.tick(&fan, profile)?;
        }
        notify(c"WATCHDOG=1")?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logout_ends_manual_override_but_vt_switch_does_not() {
        assert!(session_alive(b"active"));
        assert!(session_alive(b"online"));
        assert!(!session_alive(b"closing"));
        assert!(!session_alive(b""));
        assert!(!logged_in(c"invalid-session-id"));
    }
}
