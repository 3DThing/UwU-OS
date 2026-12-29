//! Unprivileged migration across upgrades. The installed polkit helper
//! discovers the device and validates each profile again before writing.
use std::{io, process::Command};
use uwu_cooling::{Profile, curves::Curves, detect};

fn main() -> io::Result<()> {
    let fans = detect();
    let action = std::env::args().nth(1);
    match action.as_deref() {
        Some("export") => {
            let active = Curves::from_active(&fans)?;
            if active.count() == 0 {
                return Err(io::Error::other("Нет активных графиков"));
            }
            serde_json::to_writer_pretty(io::stdout(), &active)?;
        }
        Some("check" | "import") => {
            let saved: Curves = serde_json::from_reader(io::stdin())?;
            let matches: Vec<_> = fans
                .iter()
                .filter_map(|fan| Some((fan, saved.get(fan)?)))
                .collect();
            if matches.is_empty() || matches.len() != saved.count() {
                return Err(io::Error::other("Контроллеры или диапазоны не совпадают"));
            }
            for (fan, points) in matches {
                println!("{}: {points:?} {}", fan.label, fan.unit());
                if action.as_deref() == Some("import")
                    && !Command::new("/usr/bin/pkexec")
                        .args([
                            "--disable-internal-agent",
                            "/usr/lib/uwu-os/uwu-cooling-apply",
                            &fan.id,
                            &serde_json::to_string(&Profile::Curve(points))?,
                        ])
                        .status()?
                        .success()
                {
                    return Err(io::Error::other("Не удалось применить график"));
                }
            }
        }
        _ => {
            return Err(io::Error::other(
                "uwu-cooling-curves export | check | import",
            ));
        }
    }
    Ok(())
}
