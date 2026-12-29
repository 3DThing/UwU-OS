pub(super) mod session;
use std::{fs, io, process::Command};
use uwu_cooling::{Fan, Profile, curves::Curves, state_path};

pub(super) fn apply(fan: &Fan, p: Profile, saved: Option<Curves>) -> io::Result<()> {
    let id = &fan.id;
    if !fan.valid_from(p, if fan.is_smc() { 1 } else { fan.min }) {
        return Err(io::Error::other("Недопустимый профиль"));
    }
    if p != Profile::Standard && fan.sample()?.0 >= fan.trip {
        return Err(io::Error::other("Высокая температура"));
    }
    let session = if matches!(p, Profile::Manual(_)) {
        Some(
            session::current()
                .ok_or_else(|| io::Error::other("Нет активного локального сеанса"))?
                .1,
        )
    } else {
        None
    };
    let unit = format!("uwu-cooling@{id}.service");
    let run = |cmd: &str| -> io::Result<()> {
        if !Command::new("/usr/bin/systemctl")
            .env_clear()
            .args(["--job-mode=fail", cmd, &unit])
            .status()?
            .success()
        {
            return Err(io::Error::other("Ошибка службы охлаждения"));
        }
        Ok(())
    };
    run("stop")?;
    if state_path(id, "owner").exists() || state_path(id, "resume").exists() {
        let status = Command::new("/usr/lib/uwu-os/uwu-cooling-worker")
            .env_clear()
            .args(["restore", id])
            .status()?;
        if !status.success() {
            return Err(io::Error::other("Не удалось восстановить профиль"));
        }
    }
    if state_path(id, "owner").exists() || fan.current()? != Profile::Standard {
        return Err(io::Error::other(
            "Не удалось вернуть автоматическое управление",
        ));
    }
    if p != Profile::Standard {
        let path = state_path(id, "profile");
        fs::write(&path, serde_json::to_vec(&(fan, p, session))?)?;
        let result = run("start");
        fs::remove_file(path)?;
        result?;
    }
    if let Some(mut saved) = saved
        && let Err(e) = saved.update(fan, p)
    {
        run("stop")?;
        return Err(e);
    }
    Ok(())
}
