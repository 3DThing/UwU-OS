use crate::collect::{Key, Task};
use std::{
    collections::{HashMap, HashSet},
    fs,
    process::Command,
    time::Instant,
};

#[derive(Default)]
pub struct Meters {
    last: Option<Instant>,
    disk: HashMap<Key, u64>,
    tcp: Option<HashMap<u64, u64>>,
    graphics: HashMap<String, u64>,
}
fn counter(data: &str, key: &str) -> Option<u64> {
    data.lines()
        .find_map(|s| s.strip_prefix(key)?.trim().parse().ok())
}
fn sockets(data: &str) -> HashMap<u64, u64> {
    data.lines()
        .filter_map(|line| {
            let field = |key: &str| {
                line.split_whitespace()
                    .find_map(|s| s.strip_prefix(key)?.parse::<u64>().ok())
            };
            Some((
                field("ino:")?,
                field("bytes_sent:")
                    .unwrap_or_default()
                    .saturating_add(field("bytes_received:").unwrap_or_default()),
            ))
        })
        .collect()
}
fn engines(data: &str, device: &str) -> Option<(String, u64)> {
    let id = counter(data, "drm-client-id:")?;
    let card = data
        .lines()
        .find_map(|s| s.strip_prefix("drm-pdev:"))
        .unwrap_or(device);
    let mut total = None;
    for line in data.lines().filter(|s| s.starts_with("drm-engine-")) {
        if let Some((_, value)) = line.split_once(':')
            && let Some(n) = value
                .trim()
                .strip_suffix(" ns")
                .and_then(|s| s.parse::<u64>().ok())
        {
            *total.get_or_insert(0) += n;
        }
    }
    Some((format!("{card}/{id}"), total?))
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Demand {
    pub disk: bool,
    pub tcp: bool,
    pub gpu: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reading {
    pub value: Option<f64>,
    pub warming: bool,
    pub partial: bool,
    pub shared: bool,
    pub error: bool,
}
impl Reading {
    fn add(&mut self, value: Option<f64>, owners: usize) {
        self.shared |= owners > 1;
        if let Some(v) = value {
            *self.value.get_or_insert(0.) += v / owners as f64;
        } else {
            self.warming = true;
        }
    }
    pub fn merge(&mut self, other: Self) {
        self.partial |= other.partial || other.value.is_none();
        self.shared |= other.shared;
        self.warming |= other.warming;
        self.error |= other.error;
        if let Some(v) = other.value {
            *self.value.get_or_insert(0.) += v
        }
    }
    pub fn marker(self) -> &'static str {
        match self.value {
            None if self.error => "!",
            None if self.warming => "…",
            None => "—",
            Some(_) if self.error || self.warming || self.partial => "≈",
            Some(_) if self.shared => "⋆",
            _ => "",
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Readings {
    pub disk: Reading,
    pub tcp: Reading,
    pub gpu: Reading,
}

// Nonblocking reads keep both the deadline and the output bound effective,
// including when ss stops writing without closing its pipe.
fn tcp_snapshot() -> Option<HashMap<u64, u64>> {
    use std::{
        io::{ErrorKind, Read},
        os::fd::AsRawFd,
        process::Stdio,
        time::Duration,
    };
    let mut child = Command::new("/usr/bin/ss")
        .arg("-OtinHe")
        .env("LC_ALL", "C")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let result = (|| {
        let mut pipe = child.stdout.take()?;
        if unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
            return None;
        }
        let deadline = Instant::now() + Duration::from_millis(350);
        let mut bytes = Vec::new();
        let mut buf = [0; 16384];
        while Instant::now() < deadline {
            match pipe.read(&mut buf) {
                Ok(0) => {
                    if let Some(status) = child.try_wait().ok()? {
                        return status
                            .success()
                            .then(|| sockets(&String::from_utf8_lossy(&bytes)));
                    }
                }
                Ok(n) => {
                    if bytes.len() + n > 4 * 1024 * 1024 {
                        return None;
                    }
                    bytes.extend_from_slice(&buf[..n]);
                    continue;
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(_) => return None,
            }
            std::thread::sleep(Duration::from_millis(3));
        }
        None
    })();
    if result.is_none() {
        let _ = child.kill();
    }
    let _ = child.wait();
    result
}
impl Meters {
    pub fn update(&mut self, tasks: &mut [Task], d: Demand) {
        if d == Demand::default() {
            *self = Self::default();
            return;
        }
        let now = Instant::now();
        let elapsed = self
            .last
            .map(|t| (now - t).as_secs_f64())
            .filter(|v| *v > 0.);
        let rate = |v: u64, old: Option<&u64>| Some(v.checked_sub(*old?)? as f64 / elapsed?);
        let mut next = Self {
            last: Some(now),
            tcp: d.tcp.then(tcp_snapshot).flatten(),
            ..Self::default()
        };
        let mut sockets = HashMap::<u64, HashSet<usize>>::new();
        let mut clients = HashMap::<String, HashSet<usize>>::new();
        for (i, t) in tasks.iter_mut().enumerate() {
            let dir = format!("/proc/{}", t.key.0);
            let r = &mut t.extra;
            if d.disk {
                if let Ok(io) = fs::read_to_string(format!("{dir}/io"))
                    && let (Some(a), Some(b)) =
                        (counter(&io, "read_bytes:"), counter(&io, "write_bytes:"))
                {
                    let n = a.saturating_add(b);
                    next.disk.insert(t.key, n);
                    r.disk.add(rate(n, self.disk.get(&t.key)), 1);
                } else {
                    r.disk.error = true
                }
            }
            r.tcp.error = d.tcp && next.tcp.is_none();
            if !d.gpu && next.tcp.is_none() {
                continue;
            }
            let Ok(files) = fs::read_dir(format!("{dir}/fd")) else {
                r.tcp.error = d.tcp;
                r.gpu.error = d.gpu;
                continue;
            };
            let mut complete = true;
            for file in files {
                let Ok(f) = file else {
                    complete = false;
                    continue;
                };
                let Ok(path) = fs::read_link(f.path()) else {
                    complete = false;
                    continue;
                };
                let Some(name) = path.to_str() else { continue };
                if let Some(id) = name
                    .strip_prefix("socket:[")
                    .and_then(|s| s.strip_suffix(']'))
                    .and_then(|s| s.parse().ok())
                    && next.tcp.as_ref().is_some_and(|map| map.contains_key(&id))
                {
                    sockets.entry(id).or_default().insert(i);
                } else if d.gpu && name.starts_with("/dev/dri/") {
                    if let Some((key, n)) = fs::read_to_string(format!(
                        "{dir}/fdinfo/{}",
                        f.file_name().to_string_lossy()
                    ))
                    .ok()
                    .and_then(|s| engines(&s, name))
                    {
                        next.graphics.insert(key.clone(), n);
                        clients.entry(key).or_default().insert(i);
                    } else {
                        r.gpu.partial = true
                    }
                }
            }
            r.tcp.partial = !complete;
            r.gpu.partial |= !complete;
            if next.tcp.is_some() {
                r.tcp.warming = self.tcp.is_none();
            }
        }
        if let Some(map) = &next.tcp {
            for (id, owners) in sockets {
                let value = rate(map[&id], self.tcp.as_ref().and_then(|m| m.get(&id)));
                for &i in &owners {
                    tasks[i].extra.tcp.add(value, owners.len())
                }
            }
            for t in tasks.iter_mut() {
                let r = &mut t.extra.tcp;
                if !r.warming && !r.error && !r.partial {
                    r.value.get_or_insert(0.);
                }
                if r.partial && r.value.is_none() {
                    r.error = true
                }
            }
        }
        for (id, owners) in clients {
            let value = rate(next.graphics[&id], self.graphics.get(&id)).map(|n| n / 1e7);
            for &i in &owners {
                tasks[i].extra.gpu.add(value, owners.len())
            }
        }
        *self = next;
    }
}
#[test]
fn kernel_counters() {
    assert_eq!(
        sockets("ESTAB ino:42 bytes_sent:45 bytes_received:10")[&42],
        55
    );
    assert_eq!(
        engines(
            "drm-client-id: 7\ndrm-engine-capacity-video: 2\ndrm-engine-render: 48 ns",
            "card"
        )
        .unwrap()
        .1,
        48
    );
}
