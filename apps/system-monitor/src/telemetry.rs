use std::{collections::BTreeMap, fs, path::Path, time::Instant};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Resource {
    Cpu,
    Ram,
    Disk,
    Network,
    Gpu,
}
impl Resource {
    pub fn unit(self, gpu: Unit) -> Unit {
        match self {
            Self::Cpu | Self::Ram => Unit::Percent,
            Self::Network | Self::Disk => Unit::Speed,
            Self::Gpu => gpu,
        }
    }
}
#[derive(Default, Clone, Copy, PartialEq, Debug)]
pub enum Unit {
    #[default]
    Percent,
    Speed,
    MHz,
}
impl Unit {
    pub fn format(self, v: Option<f64>) -> String {
        let Some(n) = v else { return "—".into() };
        match self {
            Self::Percent => format!("{n:.1}%"),
            Self::MHz => format!("{n:.0} МГц"),
            Self::Speed => {
                let (v, u) = if n >= 1073741824. {
                    (n / 1073741824., "ГиБ/с")
                } else if n >= 1048576. {
                    (n / 1048576., "МиБ/с")
                } else if n >= 1024. {
                    (n / 1024., "КиБ/с")
                } else {
                    (n, "Б/с")
                };
                if v >= 100. || n < 1024. {
                    format!("{v:.0} {u}")
                } else {
                    format!("{v:.1} {u}")
                }
            }
        }
    }
}
pub enum Throughput {
    Disk,
    Network,
}
type Counters = BTreeMap<String, [u64; 2]>;
#[derive(Default)]
pub struct Rates(Option<(Instant, Counters)>);
impl Rates {
    fn update(&mut self, now: Instant, current: Counters) -> Option<[f64; 2]> {
        let (then, old) = self.0.replace((now, current))?;
        let dt = now.duration_since(then).as_secs_f64();
        if dt == 0. {
            return None;
        }
        let mut total = None;
        for (id, new) in &self.0.as_ref()?.1 {
            if let Some(prev) = old.get(id)
                && let (Some(a), Some(b)) =
                    (new[0].checked_sub(prev[0]), new[1].checked_sub(prev[1]))
            {
                let sum = total.get_or_insert([0., 0.]);
                sum[0] += a as f64 / dt;
                sum[1] += b as f64 / dt;
            }
        }
        total
    }
    pub fn sample(&mut self, source: Throughput) -> (Option<f64>, String) {
        let mut current = Counters::new();
        if matches!(source, Throughput::Disk) {
            for entry in devices("/sys/block") {
                let p = entry.path();
                if !p.join("device").exists() {
                    continue;
                }
                if let Ok(stat) = fs::read_to_string(p.join("stat")) {
                    let mut fields = stat.split_whitespace();
                    if let (Some(a), Some(b)) = (
                        fields.nth(2).and_then(sectors),
                        fields.nth(3).and_then(sectors),
                    ) {
                        current.insert(entry.file_name().to_string_lossy().into_owned(), [a, b]);
                    }
                }
            }
        } else if let Ok(net) = fs::read_to_string("/proc/net/dev") {
            for line in net.lines() {
                if let Some((name, data)) = line.rsplit_once(':') {
                    let id = name.trim();
                    if id == "lo" {
                        continue;
                    }
                    let mut fields = data.split_whitespace();
                    if let (Some(a), Some(b)) = (
                        fields.next().and_then(|v| v.parse().ok()),
                        fields.nth(7).and_then(|v| v.parse().ok()),
                    ) {
                        current.insert(id.into(), [a, b]);
                    }
                }
            }
            // Prefer hardware counters so bridges, tunnels and VPNs don't duplicate traffic.
            if current.keys().any(|id| physical(id)) {
                current.retain(|id, _| physical(id));
            }
        }
        let count = current.len();
        let names = current.keys().cloned().collect::<Vec<_>>().join(", ");
        let (a, b, kind) = if matches!(source, Throughput::Disk) {
            ("Чтение", "Запись", "Диски sysfs с device")
        } else {
            (
                "Приём",
                "Передача",
                "Сеть без lo · приоритет аппаратных интерфейсов",
            )
        };
        match self.update(Instant::now(), current) {
            Some([x, y]) => (
                Some(x + y),
                format!(
                    "{a}   {}      {b}   {}\n{kind}   {count} · {names}",
                    Unit::Speed.format(Some(x)),
                    Unit::Speed.format(Some(y))
                ),
            ),
            None if count == 0 => (None, "Нет доступных счётчиков".into()),
            None => (None, "Измеряем скорость…".into()),
        }
    }
}
fn physical(id: &str) -> bool {
    Path::new("/sys/class/net").join(id).join("device").exists()
}
fn sectors(v: &str) -> Option<u64> {
    v.parse::<u64>().ok()?.checked_mul(512)
}
fn devices(path: impl AsRef<Path>) -> impl Iterator<Item = fs::DirEntry> {
    fs::read_dir(path).into_iter().flatten().flatten()
}
fn number(p: &Path, key: &str) -> Option<u64> {
    fs::read_to_string(p.join(key)).ok()?.trim().parse().ok()
}
#[derive(Default)]
pub struct Graphics {
    lib: std::cell::RefCell<Option<nvml_wrapper::Nvml>>,
    retry: std::cell::Cell<Option<Instant>>,
}
impl Graphics {
    pub fn sample(&self) -> (Option<f64>, Unit, String, String) {
        self.read(
            Path::new("/sys/class/drm"),
            Path::new("/dev/nvidiactl").exists(),
        )
    }
    fn read(&self, drm: &Path, mut nv: bool) -> (Option<f64>, Unit, String, String) {
        let mut cards = Vec::new();
        for e in devices(drm) {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name
                .strip_prefix("card")
                .is_some_and(|s| s.parse::<u32>().is_ok())
            {
                continue;
            }
            let p = e.path();
            let dev = p.join("device");
            let driver = fs::read_link(dev.join("driver"))
                .ok()
                .and_then(|d| Some(d.file_name()?.to_string_lossy().into_owned()))
                .unwrap_or_default();
            if driver == "nvidia" {
                nv = true;
                continue;
            }
            let label = match driver.as_str() {
                "i915" | "xe" => "Intel".to_owned(),
                "amdgpu" | "radeon" => "AMD".to_owned(),
                "nouveau" => "NVIDIA".to_owned(),
                "" => "Графический адаптер".to_owned(),
                _ => driver,
            };
            let mut extra = String::new();
            if let (Some(used), Some(total)) = (
                number(&dev, "mem_info_vram_used"),
                number(&dev, "mem_info_vram_total"),
            ) {
                extra = format!(
                    "   ·   Видеопамять {} из {}",
                    crate::memory(used),
                    crate::memory(total)
                );
            }
            let busy = number(&dev, "gpu_busy_percent").filter(|v| *v <= 100);
            let freq = number(&p, "gt_act_freq_mhz").or_else(|| {
                devices(&dev)
                    .filter(|e| e.file_name().to_string_lossy().starts_with("tile"))
                    .flat_map(|tile| devices(tile.path()))
                    .filter_map(|gt| number(&gt.path(), "freq0/act_freq"))
                    .max()
            });
            cards.push((label, busy, freq, extra));
        }
        let other_cards = cards.len();
        if nv
            && self.lib.borrow().is_none()
            && self.retry.get().is_none_or(|t| t.elapsed().as_secs() >= 30)
        {
            self.retry.set(Some(Instant::now()));
            self.lib.replace(nvml_wrapper::Nvml::init().ok());
        }
        if nv && let Some(lib) = self.lib.borrow().as_ref() {
            for i in 0..lib.device_count().unwrap_or(0) {
                if let Ok(d) = lib.device_by_index(i) {
                    let extra = d
                        .memory_info()
                        .map(|m| {
                            format!(
                                "   ·   Видеопамять {} из {}",
                                crate::memory(m.used),
                                crate::memory(m.total)
                            )
                        })
                        .unwrap_or_default();
                    cards.push((
                        d.name().unwrap_or_else(|_| format!("NVIDIA {i}")),
                        d.utilization_rates().ok().map(|v| u64::from(v.gpu)),
                        None,
                        extra,
                    ));
                }
            }
        }
        if nv && cards.len() == other_cards {
            self.lib.take();
            cards.push(("NVIDIA · NVML недоступна".into(), None, None, String::new()));
        }
        cards.sort();
        let percent = cards.iter().any(|c| c.1.is_some());
        let unit = if percent { Unit::Percent } else { Unit::MHz };
        let peak = cards
            .iter()
            .filter_map(|c| if percent { c.1 } else { c.2 })
            .max()
            .map(|v| v as f64);
        let mut rows = Vec::new();
        for (name, busy, freq, extra) in cards {
            let metric = if let Some(v) = busy {
                format!("Загрузка {v}%")
            } else if let Some(v) = freq {
                format!("Частота {v} МГц")
            } else {
                "Нет данных о загрузке".into()
            };
            rows.push(format!("{name}   ·   {metric}{extra}"));
        }
        let caption = match (peak, percent, rows.len() > 1) {
            (None, _, _) => "Драйвер не сообщает загрузку или частоту",
            (_, true, true) => "Максимальная загрузка среди ГП",
            (_, false, true) => "Максимальная частота среди ГП",
            (_, false, _) => "Частота ГП",
            _ => "Загрузка ГП",
        };
        (peak, unit, caption.into(), rows.join("\n"))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mixed_graphics() {
        let root = tempfile::tempdir().unwrap();
        let p = root.path();
        let g = Graphics::default();
        assert_eq!(g.read(p, false).0, None);
        let intel = p.join("card7/device/tile1/gt0/freq0");
        fs::create_dir_all(&intel).unwrap();
        fs::write(intel.join("act_freq"), "550\n").unwrap();
        let (v, u, _, _) = g.read(p, false);
        assert_eq!((v, u), (Some(550.), Unit::MHz));
        let amd = p.join("card2/device");
        fs::create_dir_all(&amd).unwrap();
        fs::write(amd.join("gpu_busy_percent"), "72").unwrap();
        let (v, u, _, text) = g.read(p, false);
        assert_eq!((v, u), (Some(72.), Unit::Percent));
        assert!(text.contains("550 МГц") && text.contains("72%"));
        fs::write(amd.join("gpu_busy_percent"), "101").unwrap();
        assert_eq!(g.read(p, false).1, Unit::MHz);
    }
    #[test]
    fn changing_devices() {
        let mut r = Rates::default();
        let t = Instant::now();
        let sample = |a, b| Counters::from([("a".into(), a), ("b".into(), b)]);
        assert_eq!(r.update(t, sample([1, 4], [100, 100])), None);
        assert_eq!(
            r.update(
                t + std::time::Duration::from_secs(2),
                sample([5, 10], [0, 0])
            ),
            Some([2., 3.])
        );
        assert_eq!(
            r.update(
                t + std::time::Duration::from_secs(3),
                Counters::from([("c".into(), [900, 900])])
            ),
            None
        );
    }
}
