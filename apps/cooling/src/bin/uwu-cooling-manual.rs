//! Separate polkit action. Only a numeric temporary target is accepted.
mod control;
use std::{fs, io};
use uwu_cooling::{Profile, detect};

fn main() -> io::Result<()> {
    // 75 requests a fresh admin authorization. Never create a grant here.
    if !control::session::grant().is_some_and(|path| path.is_file()) {
        std::process::exit(75);
    }
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [id, value] = args.as_slice() else {
        return Err(io::Error::other("Ожидаются вентилятор и скорость"));
    };
    let speed: u32 = serde_json::from_str(value)?;
    let guard = fs::File::create("/run/uwu-cooling.lock")?;
    guard.try_lock()?;
    let fan = detect()
        .into_iter()
        .find(|f| &f.id == id)
        .ok_or_else(|| io::Error::other("Вентилятор недоступен или занят"))?;
    let profile = Profile::Manual(speed);
    if !fan.valid(profile) {
        return Err(io::Error::other("Скорость вне диапазона"));
    }
    control::apply(&fan, profile, None)
}
