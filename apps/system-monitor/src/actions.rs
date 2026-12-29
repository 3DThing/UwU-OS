use crate::collect::{Key, read_task};
use std::{
    io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
};
fn session_component(name: &str) -> bool {
    [
        "uwu-session",
        "uwu-lock",
        "uwu-polkit",
        "gnome-session",
        "gnome-shell",
        "kwin_",
        "plasma-workspace",
        "xdg-desktop-",
        "xdg-document-",
        "polkit-",
        "dbus-",
        "systemd",
        "pipewire",
        "wireplumber",
        "pulseaudio",
        "xfce4-session",
        "mate-session",
        "xfsettingsd",
        "ksmserver",
        "kscreenlocker",
        "gpg-agent",
        "gnome-keyring",
        "ssh-agent",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
        || matches!(
            name,
            "Xorg"
                | "Xwayland"
                | "sway"
                | "Hyprland"
                | "weston"
                | "niri"
                | "labwc"
                | "xfwm4"
                | "plasmashell"
                | "cinnamon"
                | "mutter"
                | "openbox"
                | "wayfire"
        )
}
pub fn protected(task: &crate::collect::Task) -> Option<&'static str> {
    if task.key.0 <= 1 || task.uid == 0 || task.parent == 2 {
        Some("Система")
    } else if task.uid != unsafe { libc::getuid() } {
        Some("Другой пользователь")
    } else if task.key.0 == std::process::id() as i32 {
        Some("Монитор")
    } else if session_component(&task.name)
        || task.executable.as_deref().is_some_and(session_component)
    {
        Some("Сеанс")
    } else if matches!(task.state, 'Z' | 'X') {
        Some("Завершён")
    } else if task.executable.is_none() {
        Some("Не удалось проверить программу")
    } else {
        None
    }
}
pub fn signal(key: Key, signal: i32) -> Result<(), String> {
    let pid = key.0;
    if pid <= 1 || pid == std::process::id() as i32 {
        return Err("Защищённый процесс".into());
    }
    // Keep the kernel reference alive across validation and signal delivery.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0u32) };
    if fd < 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd as i32) };
    let p = read_task(pid)
        .filter(|p| p.key == key)
        .ok_or("Процесс уже завершён")?;
    let exe = std::fs::read_link(format!("/proc/{pid}/exe")).map_err(|e| e.to_string())?;
    let name = exe.file_name().and_then(|s| s.to_str()).unwrap_or("");
    if protected(&p).is_some() || name.is_empty() || session_component(name) {
        return Err("Системный или чужой процесс".into());
    }
    if unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            fd.as_raw_fd(),
            signal,
            std::ptr::null::<libc::siginfo_t>(),
            0u32,
        )
    } < 0
    {
        return Err(io::Error::last_os_error().to_string());
    }
    Ok(())
}
pub fn observe(key: Key, sig: i32) -> Result<String, String> {
    signal(key, sig)?;
    for _ in 0..10 {
        std::thread::sleep(std::time::Duration::from_millis(150));
        match read_task(key.0) {
            Some(p) if p.key != key || matches!(p.state, 'Z' | 'X') => {
                return Ok(format!("PID {} завершён", key.0));
            }
            Some(p) if sig == libc::SIGSTOP && matches!(p.state, 'T' | 't') => {
                return Ok("Процесс приостановлен".into());
            }
            Some(p) if sig == libc::SIGCONT && !matches!(p.state, 'T' | 't') => {
                return Ok("Процесс продолжил работу".into());
            }
            None if !std::path::Path::new(&format!("/proc/{}", key.0)).exists() => {
                return Ok(format!("PID {} больше не наблюдается", key.0));
            }
            _ => {}
        }
    }
    Ok("Сигнал отправлен. Изменение состояния пока не подтверждено.".into())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn session_names() {
        for name in [
            "uwu-session",
            "uwu-polkit-agen",
            "pipewire-pulse",
            "Xwayland",
            "gnome-shell",
            "dbus-broker",
        ] {
            assert!(session_component(name));
        }
        assert!(!session_component("firefox"));
    }
    #[test]
    fn child_only() {
        let mut c = std::process::Command::new("sleep")
            .arg("3")
            .spawn()
            .unwrap();
        let key = read_task(c.id() as i32).unwrap().key;
        assert!(signal((key.0, key.1 + 1), libc::SIGTERM).is_err());
        assert!(c.try_wait().unwrap().is_none());
        let result = signal(key, libc::SIGTERM);
        let status = c.wait().unwrap();
        result.unwrap();
        assert!(!status.success());
    }
}
