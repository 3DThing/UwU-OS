use crate::telemetry::{Resource, Throughput};
use std::{collections::HashMap, fs, io, os::unix::fs::MetadataExt};
pub type Key = (i32, u64);
#[derive(Clone, Debug)]
pub struct Task {
    pub key: Key,
    pub parent: i32,
    pub name: String,
    pub executable: Option<String>,
    pub uid: u32,
    pub state: char,
    pub rss: u64,
    pub cpu: Option<f64>,
    pub extra: crate::meters::Readings,
    pub elapsed_ticks: Option<u64>,
    ticks: u64,
}
#[derive(Default)]
pub struct Snapshot {
    pub tasks: Vec<Task>,
    pub values: [Option<f64>; 5],
    pub info: [String; 5],
    pub gpu_unit: crate::telemetry::Unit,
    pub gpu_title: String,
    pub cores: Vec<(String, Option<f64>)>,
}
pub(crate) fn parse(pid: i32, data: &str, uid: u32, page: u64) -> Option<Task> {
    let (prefix, tail) = data.rsplit_once(')')?;
    let name = prefix.split_once('(')?.1.replace(['\n', '\r', '\t'], " ");
    let mut f = tail.split_whitespace();
    let state = f.next()?.chars().next()?;
    let parent = f.next()?.parse().ok()?;
    let ticks = f
        .nth(9)?
        .parse::<u64>()
        .ok()?
        .checked_add(f.next()?.parse().ok()?)?;
    let start = f.nth(6)?.parse().ok()?;
    let rss = f.nth(1)?.parse::<u64>().ok()?.checked_mul(page)?;
    Some(Task {
        key: (pid, start),
        parent,
        name,
        executable: None,
        uid,
        state,
        rss,
        cpu: None,
        extra: Default::default(),
        elapsed_ticks: None,
        ticks,
    })
}
pub fn read_task(pid: i32) -> Option<Task> {
    let path = format!("/proc/{pid}");
    let uid = fs::metadata(&path).ok()?.uid();
    let data = fs::read(format!("{path}/stat")).ok()?;
    static PAGE: std::sync::LazyLock<u64> =
        std::sync::LazyLock::new(|| unsafe { libc::sysconf(libc::_SC_PAGESIZE) as u64 });
    let mut task = parse(pid, &String::from_utf8_lossy(&data), uid, *PAGE)?;
    if uid == unsafe { libc::getuid() } {
        task.executable = fs::read_link(format!("{path}/exe")).ok().and_then(|path| {
            Some(
                path.file_name()?
                    .to_str()?
                    .trim_end_matches(" (deleted)")
                    .to_string(),
            )
        });
    }
    Some(task)
}
fn percent(n: u64, d: u64) -> Option<f64> {
    (d > 0 && n <= d).then(|| 100. * n as f64 / d as f64)
}
#[derive(Default)]
pub struct Collector {
    cpus: HashMap<String, (u64, u64)>,
    meters: crate::meters::Meters,
    prev: HashMap<Key, u64>,
    net: crate::telemetry::Rates,
    disk: crate::telemetry::Rates,
    gpu: crate::telemetry::Graphics,
}
impl Collector {
    #[cfg(test)]
    pub fn sample(&mut self) -> io::Result<Snapshot> {
        self.collect(Default::default())
    }
    pub fn collect(&mut self, demand: crate::meters::Demand) -> io::Result<Snapshot> {
        let mut s = Snapshot::default();
        let mut cpus = HashMap::new();
        let mut delta = 0;
        for line in fs::read_to_string("/proc/stat")?
            .lines()
            .take_while(|l| l.starts_with("cpu"))
        {
            let mut fields = line.split_whitespace();
            let id = fields.next().unwrap();
            let v: Vec<u64> = fields.take(8).filter_map(|x| x.parse().ok()).collect();
            if v.len() != 8 {
                continue;
            }
            let total = v.iter().sum::<u64>();
            let idle = v[3] + v[4];
            let (old, rest) = self.cpus.get(id).copied().unwrap_or((total, idle));
            let d = total.saturating_sub(old);
            let load = idle
                .checked_sub(rest)
                .and_then(|i| percent(d.checked_sub(i)?, d));
            if id == "cpu" {
                s.values[Resource::Cpu as usize] = load;
                delta = d;
            } else {
                s.cores.push((id[3..].to_string(), load))
            }
            cpus.insert(id.to_owned(), (total, idle));
        }
        if cpus.keys().any(|k| !self.cpus.contains_key(k)) || cpus.len() != self.cpus.len() {
            delta = 0;
            s.values[Resource::Cpu as usize] = None
        }
        self.cpus = cpus;
        let mem = fs::read_to_string("/proc/meminfo")?;
        let field = |key: &str| {
            mem.lines().find_map(|l| {
                l.strip_prefix(key)?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()
            })
        };
        if let (Some(t), Some(a)) = (field("MemTotal:"), field("MemAvailable:")) {
            s.values[Resource::Ram as usize] = percent(t.saturating_sub(a), t);
            s.info[Resource::Ram as usize] = format!(
                "Используется   {}      Доступно   {}\nВсего   {}",
                crate::memory(t.saturating_sub(a) * 1024),
                crate::memory(a * 1024),
                crate::memory(t * 1024)
            );
            if let (Some(total), Some(free)) = (field("SwapTotal:"), field("SwapFree:"))
                && total > 0
            {
                s.info[Resource::Ram as usize] += &format!(
                    "      Подкачка   {} из {}",
                    crate::memory(total.saturating_sub(free) * 1024),
                    crate::memory(total * 1024)
                );
            }
        }
        (
            s.values[Resource::Disk as usize],
            s.info[Resource::Disk as usize],
        ) = self.disk.sample(Throughput::Disk);
        (
            s.values[Resource::Network as usize],
            s.info[Resource::Network as usize],
        ) = self.net.sample(Throughput::Network);
        (
            s.values[Resource::Gpu as usize],
            s.gpu_unit,
            s.gpu_title,
            s.info[Resource::Gpu as usize],
        ) = self.gpu.sample();
        {
            let mut next = HashMap::with_capacity(self.prev.len());
            for e in fs::read_dir("/proc")?.flatten() {
                let Some(pid) = e.file_name().to_str().and_then(|x| x.parse().ok()) else {
                    continue;
                };
                if let Some(mut p) = read_task(pid) {
                    p.elapsed_ticks = self
                        .prev
                        .get(&p.key)
                        .and_then(|old| p.ticks.checked_sub(*old));
                    p.cpu = p.elapsed_ticks.and_then(|n| percent(n, delta));
                    next.insert(p.key, p.ticks);
                    s.tasks.push(p);
                }
            }
            self.meters.update(&mut s.tasks, demand);
            self.prev = next;
            static MODEL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
                let data = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
                data.lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        matches!(name.trim(), "model name" | "Hardware" | "cpu model")
                            .then(|| format!("{}\n", value.trim()))
                    })
                    .unwrap_or_default()
            });
            s.info[Resource::Cpu as usize] = format!(
                "{}Логических процессоров   {}      Процессов   {}",
                MODEL.as_str(),
                s.cores.len(),
                s.tasks.len()
            );
        }
        Ok(s)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stat() {
        let p = parse(
            4,
            "4 (a) b) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21",
            1000,
            4096,
        )
        .unwrap();
        assert_eq!(
            (p.name.as_str(), p.ticks, p.key, p.rss),
            ("a) b", 23, (4, 19), 21 * 4096)
        );
    }
    #[test]
    fn live() {
        let mut c = Collector::default();
        let s = c.sample().unwrap();
        assert!(s.tasks.iter().any(|p| p.key.0 == std::process::id() as i32));
        assert!(s.values[Resource::Ram as usize].is_some());
        assert!(!c.sample().unwrap().tasks.is_empty());
    }
}
