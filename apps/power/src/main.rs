//! One-shot polkit helper. The caller supplies a mode and optional validated percentage and core count, never paths,
//! frequencies, sysfs values or commands. State is private to root in /run.
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};
use uwu_preferences::power::{DEFAULT_LIMIT, Mode, cpu_target, valid_limit};

mod cores;
type Saved = BTreeMap<PathBuf, String>;
const STATE: &str = "/run/uwu-power.json";
const PPD: &str = "/usr/bin/powerprofilesctl";

fn read(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}
fn number(path: &Path) -> Option<u64> {
    read(path)?.parse().ok()
}
fn entries(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect()
}
fn write(path: &Path, target: &str) -> bool {
    if read(path).as_deref() == Some(target) {
        return true;
    }
    if let Err(e) = fs::write(path, target) {
        eprintln!("{}: {e}", path.display());
        return false;
    }
    if read(path).as_deref() != Some(target) {
        eprintln!(
            "{}: expected {target}, got {:?}",
            path.display(),
            read(path)
        );
        return false;
    }
    true
}

fn ppd(args: &[&str]) -> Option<String> {
    if !Path::new(PPD).is_file() {
        return None;
    }
    // Bound a stalled or restarting system service even after pkexec has
    // changed credentials and the session can no longer signal this child.
    let out = Command::new("/usr/bin/timeout")
        .args(["-s", "KILL", "2", PPD])
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin")
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}
fn set_platform(mode: &str) -> bool {
    ppd(&["get"]).as_deref() == Some(mode)
        || (ppd(&["set", mode]).is_some() && ppd(&["get"]).as_deref() == Some(mode))
}

struct Devices {
    policies: Vec<PathBuf>,
    boosts: Vec<PathBuf>,
    intel: PathBuf,
    lights: Vec<PathBuf>,
}
impl Devices {
    fn detect(sys: &Path) -> Self {
        let cpu = sys.join("devices/system/cpu");
        let freq = cpu.join("cpufreq");
        let intel = cpu.join("intel_pstate");
        let policies: Vec<_> = entries(&freq)
            .into_iter()
            .filter(|p| {
                if fs::read_to_string(p.join("affected_cpus")).is_ok_and(|s| s.trim().is_empty()) {
                    return false;
                }
                p.file_name()
                    .and_then(|v| v.to_str())
                    .and_then(|s| s.strip_prefix("policy"))
                    .is_some_and(|s| s.parse::<u32>().is_ok())
            })
            .collect();
        let mut boosts: Vec<_> = [intel.join("no_turbo"), freq.join("boost")]
            .into_iter()
            .filter(|p| p.exists())
            .collect();
        // Some AMD drivers expose the switch only per policy.
        if !freq.join("boost").exists() {
            boosts.extend(
                policies
                    .iter()
                    .map(|p| p.join("boost"))
                    .filter(|p| p.exists()),
            );
        }
        let mut lights = entries(&sys.join("class/backlight"));
        lights.extend(entries(&sys.join("class/leds")).into_iter().filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .contains("kbd_backlight")
        }));
        Self {
            policies,
            boosts,
            intel,
            lights,
        }
    }

    fn snapshot(&self, saved: &mut Saved, mode: Mode) {
        let mut remember = |p: PathBuf| {
            if !saved.contains_key(&p)
                && let Some(v) = read(&p)
            {
                saved.insert(p, v);
            }
        };
        for p in &self.boosts {
            remember(p.clone());
        }
        remember(self.intel.join("max_perf_pct"));
        remember(self.intel.join("min_perf_pct"));
        for p in &self.policies {
            for name in [
                "scaling_governor",
                "scaling_min_freq",
                "scaling_max_freq",
                "energy_performance_preference",
            ] {
                remember(p.join(name));
            }
        }
        if mode == Mode::PowerSaver {
            for p in &self.lights {
                remember(p.join("brightness"));
            }
        }
    }

    fn lighting(&self, saved: &mut Saved, saver: bool, report: &mut Vec<String>) {
        let mut screen = false;
        let mut keyboard = false;
        for dir in &self.lights {
            let path = dir.join("brightness");
            let kbd = dir.parent().is_some_and(|p| p.ends_with("leds"));
            keyboard |= kbd;
            screen |= !kbd;
            if !saver && !saved.contains_key(&path) {
                continue;
            }
            let result = (|| {
                let original = saved.get(&path)?.parse::<u64>().ok()?;
                let max = number(&dir.join("max_brightness")).filter(|v| *v > 0)?;
                let target = if !saver {
                    original.min(max)
                } else if kbd {
                    0
                } else {
                    // Absolute target from the pre-saver level, never compound on resume.
                    (original.saturating_mul(2) / 3)
                        .min(max / 3)
                        .max((max / 20).max(1))
                        .min(number(&path)?)
                };
                write(&path, &target.to_string()).then_some(())?;
                Some(if kbd {
                    format!("Клавиатура {target}/{max}")
                } else {
                    format!("Экран {}%", target.saturating_mul(100) / max)
                })
            })();
            if result.is_some() && !saver {
                saved.remove(&path);
            }
            report.push(result.unwrap_or_else(|| {
                if kbd {
                    "Подсветка клавиатуры не изменена"
                } else {
                    "Яркость не изменена"
                }
                .into()
            }));
        }
        if saver && !screen {
            report.push("Нет управления экраном".into());
        }
        if saver && !keyboard {
            report.push("Нет управления подсветкой клавиатуры".into());
        }
    }

    fn cpu(&self, mode: Mode, percent: u8, report: &mut Vec<String>) {
        let fast = mode == Mode::Performance;
        let mut ok = true;
        for path in &self.boosts {
            ok &= write(
                path,
                if fast ^ path.ends_with("no_turbo") {
                    "1"
                } else {
                    "0"
                },
            );
        }
        report.push(
            if self.boosts.is_empty() {
                "Turbo: нет переключателя"
            } else if !ok {
                "Turbo: изменение отклонено"
            } else if fast {
                "Turbo разрешён"
            } else {
                "Turbo выключен"
            }
            .into(),
        );
        if self.policies.is_empty() {
            report.push("CPUFreq недоступен".into());
            return;
        }
        let pct = self.intel.join("max_perf_pct");
        let min = self.intel.join("min_perf_pct");
        if min.exists()
            && let Some(floor) = read(&self.intel.join("min_perf_pct"))
        {
            // The driver clamps the requested minimum to its hardware floor.
            let threshold = u64::from(percent.min(DEFAULT_LIMIT));
            if floor.parse::<u64>().is_ok_and(|v| v > threshold) {
                if let Err(err) = fs::write(&min, "0") {
                    eprintln!("{err}");
                }
                if number(&min).is_none_or(|v| v > u64::from(DEFAULT_LIMIT)) {
                    report.push("Высокая нижняя граница CPU".into());
                }
            }
        }
        if pct.exists() && !write(&pct, "100") {
            report.push("Ограничение P-state".into());
        }
        let mut limits = Vec::new();
        let mut failures = 0;
        for p in &self.policies {
            if let Some(limit) = policy(p, mode, percent) {
                limits.push(limit / 1000);
            } else {
                failures += 1;
            }
        }
        limits.sort_unstable();
        if let (Some(lo), Some(hi)) = (limits.first(), limits.last()) {
            let range = if lo == hi {
                lo.to_string()
            } else {
                format!("{lo}–{hi}")
            };
            report.push(format!("Предел CPU {range} МГц"));
        }
        if failures > 0 {
            report.push(format!(
                "Не все параметры CPU применены ({failures}/{})",
                self.policies.len()
            ));
        }
    }
}

fn choose<'a>(list: &str, choices: &'a [&str]) -> Option<&'a str> {
    choices
        .iter()
        .copied()
        .find(|c| list.split_whitespace().any(|v| v == *c))
}
fn policy(p: &Path, mode: Mode, percent: u8) -> Option<u64> {
    let (min, target) = cpu_target(p, mode, percent)?;
    let mut ok = write(&p.join("scaling_min_freq"), &min.to_string());
    let limit = p.join("scaling_max_freq");
    // Discrete-frequency drivers round down to the next supported step.
    if number(&limit) != Some(target) {
        fs::write(&limit, target.to_string()).ok()?;
    }
    let actual = number(&limit)?;
    ok &= actual >= min
        && actual <= target
        && (mode == Mode::PowerSaver
            || actual == target
            || read(&p.join("scaling_available_frequencies")).is_some_and(|s| {
                s.split_whitespace()
                    .filter_map(|v| v.parse::<u64>().ok())
                    .filter(|v| *v <= target)
                    .max()
                    == Some(actual)
            }));
    let governors = read(&p.join("scaling_available_governors"))?;
    let available: &[&str] = match mode {
        Mode::Performance => &["performance", "schedutil", "ondemand"],
        Mode::Balanced => &["schedutil", "ondemand", "powersave", "conservative"],
        Mode::PowerSaver => &["schedutil", "powersave", "conservative", "ondemand"],
    };
    ok &= write(&p.join("scaling_governor"), choose(&governors, available)?);
    let epp = p.join("energy_performance_preference");
    if epp.exists() {
        let prefs = read(&p.join("energy_performance_available_preferences"))?;
        let choices: &[&str] = match mode {
            Mode::PowerSaver => &["power", "balance_power"],
            Mode::Balanced => &["balance_performance", "default", "balance_power"],
            Mode::Performance => &["performance", "balance_performance"],
        };
        ok &= write(&epp, choose(&prefs, choices)?);
    }
    // A governor change may alter a frequency constraint.
    ok &= number(&limit) == Some(actual);
    ok.then_some(actual)
}

fn save(saved: &Saved) -> io::Result<()> {
    let mut f = tempfile::NamedTempFile::new_in("/run")?;
    serde_json::to_writer(&mut f, saved)?;
    f.persist(STATE)?;
    Ok(())
}
fn main() -> io::Result<()> {
    let mut args = std::env::args().skip(1);
    let arg = args.next().unwrap_or_default();
    let mode = Mode::ALL.into_iter().find(|m| m.id() == arg);
    if mode.is_none() && arg != "restore" {
        return Err(io::Error::other("Invalid power mode"));
    }
    let percent = match args.next() {
        None => DEFAULT_LIMIT,
        Some(value) if mode == Some(Mode::PowerSaver) => value
            .parse::<u8>()
            .ok()
            .filter(|v| valid_limit(*v))
            .ok_or_else(|| io::Error::other("Invalid CPU limit"))?,
        _ => return Err(io::Error::other("Unexpected argument")),
    };
    let keep = match args.next() {
        None => None,
        Some(v) if mode == Some(Mode::PowerSaver) && args.next().is_none() => Some(
            v.parse::<std::num::NonZeroU32>()
                .map_err(|_| io::Error::other("Invalid core count"))?,
        ),
        _ => return Err(io::Error::other("Unexpected argument")),
    };
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open("/run/uwu-power.lock")?;
    lock.lock()?;
    let mut saved: Saved = match fs::read(STATE) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Saved::new(),
        Err(e) => return Err(e),
    };
    let mut report = Vec::new();
    if let Err(e) = cores::apply(keep, &mut saved) {
        eprintln!("{e}");
        report.push("Не удалось изменить число активных ядер".into());
    } else if keep.is_some()
        && let Ok(groups) =
            uwu_preferences::power::online_cores(Path::new("/sys/devices/system/cpu"))
    {
        report.push(format!("Активных ядер — {}", groups.len()));
    }
    let dev = Devices::detect(Path::new("/sys"));
    if let Some(mode) = mode {
        dev.snapshot(&mut saved, mode);
        let platform = ppd(&["get"]);
        if let Some(old) = &platform {
            saved.entry(PPD.into()).or_insert_with(|| old.clone());
        }
        save(&saved)?;
        if platform.as_deref().is_some_and(|s| s != mode.id()) && !set_platform(mode.id()) {
            if mode == Mode::Performance {
                set_platform("balanced");
            }
            report.push("Профиль платформы недоступен".into());
        }
        dev.cpu(mode, percent, &mut report);
        dev.lighting(&mut saved, mode == Mode::PowerSaver, &mut report);
    } else {
        if let Some(old) = saved.get(Path::new(PPD))
            && !set_platform(old)
        {
            report.push("Не восстановлен профиль платформы".into());
        } else {
            saved.remove(Path::new(PPD));
        }
        // Restore boost before frequencies, governor before EPP.
        for key in [
            "no_turbo",
            "boost",
            "max_perf_pct",
            "min_perf_pct",
            "scaling_max_freq",
            "scaling_min_freq",
            "scaling_governor",
            "energy_performance_preference",
        ] {
            saved.retain(|p, v| !p.ends_with(key) || !write(p, v));
        }
        dev.lighting(&mut saved, false, &mut report);
    }
    save(&saved)?;
    println!("{}", report.join("  ·  "));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn node(dir: &Path, key: &str, value: &str) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join(key), value).unwrap();
    }
    fn fixture(path: &Path) {
        for (k, v) in [
            ("scaling_governor", "schedutil"),
            (
                "scaling_available_governors",
                "powersave schedutil performance",
            ),
            ("cpuinfo_min_freq", "400000"),
            ("cpuinfo_max_freq", "4000000"),
            ("base_frequency", "3000000"),
            ("scaling_min_freq", "400000"),
            ("scaling_max_freq", "3000000"),
            (
                "energy_performance_available_preferences",
                "default performance balance_performance power",
            ),
            ("energy_performance_preference", "default"),
        ] {
            node(path, k, v);
        }
    }
    #[test]
    fn transitions_are_verified_on_every_policy() {
        let root = tempfile::tempdir().unwrap();
        let cpu = root.path().join("devices/system/cpu");
        let p = cpu.join("cpufreq/policy0");
        let q = cpu.join("cpufreq/policy8");
        fixture(&p);
        fixture(&q);
        node(&q, "base_frequency", "2000000");
        node(&cpu.join("intel_pstate"), "no_turbo", "0");
        let dev = Devices::detect(root.path());
        let mut saved = Saved::new();
        for (m, turbo, max, other, epp) in [
            (Mode::PowerSaver, 1, 1800000, 1200000, "power"),
            (Mode::Performance, 0, 4000000, 4000000, "performance"),
            (Mode::Balanced, 1, 3000000, 2000000, "balance_performance"),
        ] {
            dev.snapshot(&mut saved, m);
            let mut report = vec![];
            dev.cpu(m, DEFAULT_LIMIT, &mut report);
            assert_eq!(report.len(), 2, "{report:?}");
            assert_eq!(number(&cpu.join("intel_pstate/no_turbo")), Some(turbo));
            assert_eq!(number(&p.join("scaling_max_freq")), Some(max));
            assert_eq!(number(&q.join("scaling_max_freq")), Some(other));
            assert_eq!(
                read(&p.join("energy_performance_preference")).as_deref(),
                Some(epp)
            );
        }
        dev.cpu(Mode::PowerSaver, 50, &mut vec![]);
        assert_eq!(number(&p.join("scaling_max_freq")), Some(1500000));
        assert_eq!(number(&q.join("scaling_max_freq")), Some(1000000));
        dev.cpu(
            Mode::PowerSaver,
            uwu_preferences::power::MINIMUM,
            &mut vec![],
        );
        assert_eq!(number(&p.join("scaling_max_freq")), Some(400000));
        assert_eq!(saved[&p.join("energy_performance_preference")], "default");
    }
    #[test]
    fn amd_per_policy_boost_and_no_epp() {
        let root = tempfile::tempdir().unwrap();
        let p = root.path().join("devices/system/cpu/cpufreq/policy4");
        fixture(&p);
        node(&p, "boost", "0");
        fs::remove_file(p.join("energy_performance_preference")).unwrap();
        fs::remove_file(p.join("base_frequency")).unwrap();
        let dev = Devices::detect(root.path());
        dev.cpu(Mode::Performance, DEFAULT_LIMIT, &mut vec![]);
        assert_eq!(number(&p.join("boost")), Some(1));
        assert_eq!(read(&p.join("scaling_governor")).unwrap(), "performance");
        dev.cpu(Mode::PowerSaver, DEFAULT_LIMIT, &mut vec![]);
        assert_eq!(number(&p.join("boost")), Some(0));
        assert_eq!(number(&p.join("scaling_max_freq")), Some(2400000));
    }
    #[test]
    fn dim_once_restore_exactly_and_ignore_unrelated_leds() {
        let root = tempfile::tempdir().unwrap();
        let screen = root.path().join("class/backlight/display");
        let keyboard = root.path().join("class/leds/vendor::kbd_backlight");
        let other = root.path().join("class/leds/input1::capslock");
        for (p, n) in [(&screen, "85"), (&keyboard, "2"), (&other, "1")] {
            node(p, "brightness", n);
            node(p, "max_brightness", "100");
        }
        let dev = Devices::detect(root.path());
        let mut saved = Saved::new();
        for _ in 0..3 {
            dev.snapshot(&mut saved, Mode::PowerSaver);
            dev.lighting(&mut saved, true, &mut vec![]);
            assert_eq!(number(&screen.join("brightness")), Some(33));
            assert_eq!(number(&keyboard.join("brightness")), Some(0));
            assert_eq!(number(&other.join("brightness")), Some(1));
        }
        dev.lighting(&mut saved, false, &mut vec![]);
        assert_eq!(number(&screen.join("brightness")), Some(85));
        assert_eq!(number(&keyboard.join("brightness")), Some(2));
        assert!(saved.is_empty());
    }
    #[test]
    fn missing_drivers_do_not_report_success() {
        let dir = tempfile::tempdir().unwrap();
        let mut report = vec![];
        Devices::detect(dir.path()).cpu(Mode::Performance, DEFAULT_LIMIT, &mut report);
        assert!(report.contains(&"CPUFreq недоступен".into()));
        assert!(report.contains(&"Turbo: нет переключателя".into()));
    }
}
