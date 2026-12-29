//! Polkit entry point. User input can select a discovered device, never a path or unit.
mod control;
use control::apply;
use std::{fs, io};
use uwu_cooling::{Profile, curves::Curves, detect};

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let guard = fs::File::create("/run/uwu-cooling.lock")?;
    // Coldplug may still be populating the sensor and controller drivers.
    // Wait only before the first attempt. Never retry a failed safety check.
    if args == ["--load-curves"] {
        let curves = Curves::load()?;
        if curves.count() == 0 {
            return Ok(());
        }
        for _ in 0..12 {
            if detect()
                .iter()
                .filter(|fan| curves.get(fan).is_some())
                .count()
                >= curves.count()
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    }
    guard.try_lock()?;
    if args == ["--load-curves"] {
        let saved = Curves::load()?;
        let mut failed = false;
        for fan in detect() {
            if let Some(points) = saved.get(&fan)
                && matches!(fan.current(), Ok(Profile::Standard))
                && let Err(error) = apply(&fan, Profile::Curve(points), None)
            {
                eprintln!("{}: {error}", fan.label);
                failed = true;
            }
        }
        if failed {
            return Err(io::Error::other("Не все кривые применены"));
        }
        return Ok(());
    }
    let [id, value] = args.as_slice() else {
        return Err(io::Error::other("Ожидаются вентилятор и профиль"));
    };
    let p: Profile = serde_json::from_str(value)?;
    let fan = detect()
        .into_iter()
        .find(|f| &f.id == id)
        .ok_or_else(|| io::Error::other("Вентилятор недоступен или занят"))?;
    match p {
        Profile::Manual(_) => {
            apply(&fan, p, None)?;
            if let Some(path) = control::session::grant()
                && let Err(error) = fs::File::create(path)
            {
                eprintln!("Не удалось сохранить разрешение: {error}");
            }
            Ok(())
        }
        Profile::Standard => {
            // A damaged persistent file must never prevent safe release.
            apply(&fan, p, None)?;
            Curves::load()?.update(&fan, p)
        }
        Profile::Curve(_) => apply(&fan, p, Some(Curves::load()?)),
    }
}
