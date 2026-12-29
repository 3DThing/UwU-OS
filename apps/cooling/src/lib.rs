//! Shared read-only discovery and control law. Only the system service writes sysfs.
pub mod curves;
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

pub const TEMPS: [u32; 6] = [30, 45, 60, 70, 80, 90];
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Profile {
    Standard,
    Manual(u32),
    Curve([u32; 6]),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Fan {
    pub id: String,
    pub label: String,
    pub mode: PathBuf,
    pub target: PathBuf,
    pub tach: PathBuf,
    pub min: u32,
    pub max: u32,
    pub trip: u32,
    pwm_max: Option<u32>,

    inode: u64,
    sensors: Vec<PathBuf>,
}

/// Shared unprivileged entry point. The helper validates the hardware again.
pub fn apply_profile(id: &str, profile: Profile) -> Result<(), &'static str> {
    const APPLY: &str = "/usr/lib/uwu-os/uwu-cooling-apply";
    const MANUAL: &str = "/usr/lib/uwu-os/uwu-cooling-manual";
    let run = |helper: &str, data: &str| {
        std::process::Command::new("/usr/bin/pkexec")
            .args(["--disable-internal-agent", helper, id, data])
            .status()
    };
    if let Profile::Manual(speed) = profile
        && Path::new(MANUAL).is_file()
    {
        match run(MANUAL, &speed.to_string()) {
            Ok(s) if s.success() => return Ok(()),
            Ok(s) if s.code() == Some(75) => (),
            _ => return Err("Не удалось изменить скорость вентилятора"),
        }
    }
    if !Path::new(APPLY).is_file() {
        return Err("Не установлен компонент охлаждения");
    }
    let data = serde_json::to_string(&profile).map_err(|_| "Ошибка профиля")?;
    match run(APPLY, &data) {
        Ok(s) if s.success() => Ok(()),
        Ok(s) if s.code() == Some(126) => Err("Отменено"),
        Ok(s) if s.code() == Some(127) => Err("Нет разрешения"),
        _ => Err("Не применено. Проверьте датчики и службу"),
    }
}

pub fn read(path: &Path) -> io::Result<u32> {
    let mut buf = [0; 32];
    use std::io::Read;
    let n = fs::File::open(path)?.read(&mut buf)?;
    std::str::from_utf8(&buf[..n])
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .ok_or_else(|| io::Error::other(format!("Некорректное значение {}", path.display())))
}
pub fn state_path(id: &str, ext: &str) -> PathBuf {
    PathBuf::from(format!("/run/uwu-cooling-{id}.{ext}"))
}
impl Fan {
    // A previous controller may adjust the minimum while the editor is open.
    // The worker re-reads both bounds after releasing it.
    pub fn matches(&self, other: &Self) -> bool {
        self.mode == other.mode && self.inode == other.inode && self.id == other.id
    }
    pub fn unit(&self) -> &'static str {
        if self.pwm_max.is_some() {
            "%"
        } else {
            "об/мин"
        }
    }
    pub fn automatic(&self) -> u32 {
        if self.pwm_max.is_some() { 2 } else { 0 }
    }
    pub fn output(&self, value: u32) -> u32 {
        self.pwm_max
            .map_or(value, |scale| (value * scale).div_ceil(100))
    }
    pub fn is_smc(&self) -> bool {
        self.mode.ends_with("fan1_manual")
    }
    pub fn same_device(&self) -> bool {
        fs::metadata(&self.mode).is_ok_and(|m| m.ino() == self.inode)
    }
    pub fn current(&self) -> io::Result<Profile> {
        let mode = read(&self.mode)?;
        if mode == self.automatic() {
            return Ok(Profile::Standard);
        }
        if mode == 1
            && let Ok(data) = fs::read(state_path(&self.id, "owner"))
            && let Ok((fan, profile)) = serde_json::from_slice::<(Fan, Profile)>(&data)
            && self.matches(&fan)
        {
            return Ok(profile);
        }
        Err(io::Error::other("Управление занято другим контроллером"))
    }
    pub fn sample(&self) -> io::Result<(u32, u32)> {
        let mut hot = 0;
        for sensor in &self.sensors {
            let t = read(sensor)?;
            if !(1000..=130000).contains(&t) {
                return Err(io::Error::other("Ошибка термодатчика"));
            }
            hot = hot.max(t);
        }
        Ok((hot.div_ceil(1000), read(&self.tach)?))
    }
    pub fn valid(&self, p: Profile) -> bool {
        self.valid_from(p, self.min)
    }
    pub fn valid_from(&self, p: Profile, min: u32) -> bool {
        let in_range = |v: &u32| (min..=self.max).contains(v);
        match p {
            Profile::Standard => true,
            Profile::Manual(v) => in_range(&v),
            Profile::Curve(points) => points.is_sorted() && points.iter().all(in_range),
        }
    }
    pub fn defaults(&self) -> [u32; 6] {
        [0, 10, 30, 55, 80, 100].map(|v| self.min + (self.max - self.min) * v / 100)
    }
    pub fn request(&self, p: Profile, t: u32) -> io::Result<u32> {
        if t >= self.trip {
            return Err(io::Error::other("Достигнут температурный предел"));
        }
        let v = match p {
            Profile::Manual(v) => v,
            Profile::Curve(points) => {
                let i = TEMPS.partition_point(|&x| x <= t);
                match i {
                    0 => points[0],
                    6 => points[5],
                    _ => {
                        points[i - 1]
                            + (points[i] - points[i - 1]) * (t - TEMPS[i - 1])
                                / (TEMPS[i] - TEMPS[i - 1])
                    }
                }
            }
            Profile::Standard => return Err(io::Error::other("Штатный режим")),
        };
        // At five degrees below the cutoff always demand maximum cooling.
        let ramp = (t + 20).saturating_sub(self.trip).min(15);
        Ok(v.max(self.min + (self.max - self.min) * ramp / 15))
    }
}

fn name(dir: &Path) -> Option<String> {
    fs::read_to_string(dir.join("name"))
        .ok()
        .map(|s| s.trim().to_owned())
}
fn writable(p: &Path) -> bool {
    fs::metadata(p).is_ok_and(|m| m.is_file() && m.mode() & 0o200 != 0)
}
fn sensors(dir: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for file in fs::read_dir(dir).into_iter().flatten().flatten() {
        let n = file.file_name();
        let s = n.to_string_lossy();
        if s.starts_with("temp") && s.ends_with("_input") {
            paths.push(file.path())
        }
    }
    paths.sort();
    paths
}
pub fn detect() -> Vec<Fan> {
    discover(Path::new("/sys/class/hwmon"))
}
// Navigation depends on the control interfaces, never on a live sensor
// reading, the current owner, or the controller's temporary limits.
pub fn has_controller() -> bool {
    controller_present(Path::new("/sys/class/hwmon"))
}

fn controller_present(root: &Path) -> bool {
    inventory(root, false).1.iter().any(|(_, dir, gpu)| {
        if *gpu {
            (writable(&dir.join("fan1_enable")) && writable(&dir.join("fan1_target")))
                || (writable(&dir.join("pwm1_enable")) && writable(&dir.join("pwm1")))
        } else {
            (1..=10).any(|n| {
                writable(&dir.join(format!("fan{n}_manual")))
                    && writable(&dir.join(format!("fan{n}_output")))
            })
        }
    })
}

type Device = (u32, PathBuf, bool);
fn inventory(root: &Path, include_sensors: bool) -> (Vec<PathBuf>, Vec<Device>) {
    let mut cpu = Vec::new();
    let mut devices = Vec::new();
    for e in fs::read_dir(root).into_iter().flatten().flatten() {
        let Some(index) = e
            .file_name()
            .to_str()
            .and_then(|n| n.strip_prefix("hwmon")?.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(mut dir) = e.path().canonicalize() else {
            continue;
        };
        if !dir.join("name").exists() {
            let Ok(device) = dir.join("device").canonicalize() else {
                continue;
            };
            dir = device;
        }
        match name(&dir).as_deref() {
            Some("coretemp" | "k10temp" | "zenpower") if include_sensors => {
                cpu.extend(sensors(&dir))
            }
            Some("applesmc") => devices.push((index, dir, false)),
            Some("amdgpu" | "nouveau") => devices.push((index, dir, true)),
            _ => {}
        }
    }
    (cpu, devices)
}

fn discover(root: &Path) -> Vec<Fan> {
    scan(root, |fan, _, _, _| fan)
}

/// Reuse discovery's validated measurements rather than sampling hwmon twice.
pub fn readings<T>(map: impl FnMut(Fan, Profile, u32, u32) -> T) -> Vec<T> {
    scan(Path::new("/sys/class/hwmon"), map)
}
fn scan<T>(root: &Path, mut map: impl FnMut(Fan, Profile, u32, u32) -> T) -> Vec<T> {
    let (mut cpu, devices) = inventory(root, true);
    cpu.sort();
    let mut fans = Vec::new();
    for (index, dir, gpu) in devices {
        let inputs = if gpu { sensors(&dir) } else { cpu.clone() };
        if inputs.is_empty() {
            continue;
        }
        let mut trip = if gpu { 90 } else { 95 };
        for path in &inputs {
            let crit = path.with_file_name(
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .replace("_input", "_crit"),
            );
            if let Ok(limit) = read(&crit) {
                trip = trip.min((limit / 1000).saturating_sub(5))
            }
        }
        if trip < 55 {
            continue;
        }
        for n in 1..=if gpu { 1 } else { 10 } {
            let file = |s: &str| dir.join(format!("fan{n}_{s}"));
            let tach = file("input");
            if !tach.exists() {
                continue;
            }
            let mut mode = file(if gpu { "enable" } else { "manual" });
            let mut target = file(if gpu { "target" } else { "output" });
            let driver = name(&dir).unwrap_or_default();
            let rpm = read(&file("min"))
                .ok()
                .zip(read(&file("max")).ok())
                .filter(|&(min, max)| {
                    writable(&mode)
                        && writable(&target)
                        && (500..=60000).contains(&max)
                        && min < max
                });
            let (min, max, pwm_max) = if let Some((min, max)) = rpm {
                (if gpu { min.max(max.div_ceil(4)) } else { min }, max, None)
            } else if gpu {
                mode = dir.join("pwm1_enable");
                target = dir.join("pwm1");
                if !writable(&mode) || !writable(&target) {
                    continue;
                }
                // Nouveau exposes percent, AMD the full 8-bit PWM scale.
                let scale = if driver == "nouveau" { 100 } else { 255 };
                let Ok(current) = read(&target) else { continue };
                if current > scale {
                    continue;
                }
                let floor = read(&dir.join("pwm1_min")).unwrap_or(0);
                if floor >= scale {
                    continue;
                }
                ((floor * 100).div_ceil(scale).max(35), 100, Some(scale))
            } else {
                continue;
            };
            let Ok(meta) = fs::metadata(&mode) else {
                continue;
            };
            if min == 0 || min >= max {
                continue;
            }
            let fan = Fan {
                id: format!("{index}_{n}_{}", meta.ino()),
                pwm_max,
                label: if gpu {
                    format!("Видеокарта · {driver} · №{index}")
                } else {
                    format!("Процессор · Apple SMC · №{n}")
                },
                mode,
                target,
                tach,
                min,
                max,
                trip,
                inode: meta.ino(),
                sensors: inputs.clone(),
            };
            if let Ok(profile) = fan.current()
                && let Ok((temp, rpm)) = fan.sample()
            {
                fans.push((fan, profile, temp, rpm))
            }
        }
    }
    fans.sort_by(|a, b| a.0.id.cmp(&b.0.id));
    fans.into_iter()
        .map(|(fan, profile, temp, rpm)| map(fan, profile, temp, rpm))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn device(root: &Path, index: u32, fields: &[(&str, &str)]) -> PathBuf {
        let dir = root.join(format!("hwmon{index}"));
        fs::create_dir(&dir).unwrap();
        for (file, value) in fields {
            fs::write(dir.join(file), value).unwrap()
        }
        dir
    }
    #[test]
    fn controller_presence_survives_temporary_unavailability() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let gpu = device(
            root,
            0,
            &[
                ("name", "amdgpu"),
                ("temp1_input", "45000"),
                ("fan1_input", "1000"),
            ],
        );
        assert!(!controller_present(root));
        fs::write(gpu.join("pwm1_enable"), "2").unwrap();
        fs::write(gpu.join("pwm1"), "80").unwrap();
        assert!(controller_present(root));
        assert_eq!(discover(root).len(), 1);
        fs::write(gpu.join("fan1_input"), "unavailable").unwrap();
        assert!(controller_present(root));
        assert!(discover(root).is_empty());
        fs::write(gpu.join("fan1_input"), "1100").unwrap();
        assert_eq!(discover(root).len(), 1);
        fs::remove_dir_all(gpu).unwrap();
        assert!(!controller_present(root));
    }
    #[test]
    fn smc_requires_automatic_mode_and_a_working_sensor() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        assert!(!controller_present(root));
        let smc = device(
            root,
            1,
            &[
                ("name", "applesmc"),
                ("fan1_manual", "0"),
                ("fan1_min", "1200"),
                ("fan1_max", "6500"),
                ("fan1_input", "1234"),
                ("fan1_output", "1200"),
            ],
        );
        assert!(controller_present(root));
        assert!(discover(root).is_empty());
        let sensor = device(
            root,
            2,
            &[
                ("name", "coretemp"),
                ("temp1_input", "40000"),
                ("temp2_input", "45100"),
                ("temp1_crit", "98000"),
            ],
        );
        let fan = discover(root).pop().unwrap();
        assert_eq!(fan.sample().unwrap(), (46, 1234));
        assert_eq!(fan.trip, 93);
        assert!(fan.valid(Profile::Curve(fan.defaults())));
        assert!(!fan.valid(Profile::Curve([1200, 1300, 1400, 1300, 1500, 6500])));
        assert!(!fan.valid(Profile::Manual(1199)));
        assert!(!fan.valid(Profile::Manual(6501)));
        let p = Profile::Curve([1200, 2700, 4200, 5000, 5500, 6500]);
        for (t, rpm) in [(12, 1200), (31, 1300), (45, 2700), (65, 4600), (89, 6500)] {
            assert_eq!(fan.request(p, t).unwrap(), rpm)
        }
        assert_eq!(fan.request(Profile::Manual(1200), 88).unwrap(), 6500);
        assert!(fan.request(p, 93).is_err());
        fs::write(smc.join("fan1_manual"), "1").unwrap();
        assert!(controller_present(root));
        assert!(discover(root).is_empty());
        fs::write(smc.join("fan1_manual"), "0").unwrap();
        fs::write(sensor.join("temp1_input"), "-1").unwrap();
        assert!(fan.sample().is_err());
        assert!(controller_present(root));
        assert!(discover(root).is_empty());
    }
    #[test]
    fn gpu_uses_local_sensor_and_never_mixes_rpm_and_pwm() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        device(root, 0, &[("name", "coretemp"), ("temp1_input", "80000")]);
        let gpu = device(
            root,
            1,
            &[
                ("name", "amdgpu"),
                ("temp1_input", "49000"),
                ("fan1_enable", "0"),
                ("fan1_target", "0"),
                ("fan1_min", "0"),
                ("fan1_max", "4000"),
                ("fan1_input", "0"),
                ("pwm1", "80"),
                ("pwm1_enable", "2"),
            ],
        );
        assert!(controller_present(root));
        let f = discover(root).pop().unwrap();
        assert_eq!(f.sample().unwrap(), (49, 0));
        assert_eq!(f.output(2050), 2050);
        assert_eq!(f.min, 1000);
        fs::remove_file(gpu.join("fan1_target")).unwrap();
        assert!(controller_present(root));
        let f = discover(root).pop().unwrap();
        assert_eq!(f.automatic(), 2);
        assert_eq!(f.output(50), 128);
        fs::write(gpu.join("name"), "nouveau").unwrap();
        assert_eq!(discover(root).pop().unwrap().output(50), 50);
        fs::write(gpu.join("name"), "unknown").unwrap();
        assert!(!controller_present(root));
        assert!(discover(root).is_empty());
    }
}
