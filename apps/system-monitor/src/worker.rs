use crate::{
    collect::{Collector, Snapshot},
    groups,
    meters::Demand,
    pages,
    telemetry::Unit,
};
use std::{
    collections::VecDeque,
    sync::mpsc,
    time::{Duration, Instant},
};
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Tasks(Demand),
    History,
    Users,
    Other,
}
pub enum Event {
    Select(Page),
    Pause(bool),
    Catalog,
    Columns(
        bool,
        Option<(crate::tasks::Column, bool)>,
        async_channel::Sender<String>,
    ),
    Stop,
}
pub type Samples = VecDeque<(Instant, [Option<f64>; 5], Unit)>;
pub struct Frame {
    pub tasks_visible: bool,
    pub snapshot: Snapshot,
    pub groups: Vec<groups::Application>,
    pub history: Samples,
    pub report: Option<Vec<Vec<String>>>,
    pub users: Option<Vec<Vec<String>>>,
    pub time: Instant,
}
pub fn start() -> WorkerChannels {
    let (send, events) = mpsc::channel();
    let (tx, frames) = async_channel::bounded(1);
    let (icons, images) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let mut collector = Collector::default();
        let mut usage = pages::Usage::default();
        let mut history = Samples::new();
        let mut page = Page::Tasks(Default::default());
        let diagnostics = std::env::var_os("UWU_MONITOR_STATS").is_some();
        let mut samples = 0u64;
        let mut pauses = 0u64;
        let mut paused = false;
        let mut reload = true;
        let mut catalog = groups::Catalog::new();
        let mut deadline = Instant::now();
        loop {
            let event = if paused {
                match events.recv() {
                    Ok(e) => Some(e),
                    Err(_) => break,
                }
            } else {
                match events.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                    Ok(e) => Some(e),
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    _ => None,
                }
            };
            match event {
                Some(Event::Stop) => break,
                Some(Event::Pause(p)) => {
                    if p == paused {
                        continue;
                    }
                    pauses += u64::from(p);
                    if diagnostics {
                        eprintln!("monitor paused={p} pauses={pauses} samples={samples}");
                    }
                    paused = p;
                    if p {
                        collector = Collector::default();
                    } else {
                        deadline = Instant::now();
                    }
                    continue;
                }
                Some(Event::Select(p)) => {
                    page = p;
                    continue;
                }
                Some(Event::Columns(mode, change, errors)) => {
                    if let Err(e) = crate::columns::save(mode, change) {
                        let _ = errors.force_send(e.to_string());
                    }
                    continue;
                }
                Some(Event::Catalog) => {
                    reload = true;
                    continue;
                }
                None => {}
            }
            if reload {
                let (apps, map) = groups::catalog();
                catalog = apps;
                let _ = icons.force_send(map);
                reload = false;
            }
            let now = Instant::now();
            deadline = now + Duration::from_secs(1);
            let demand = if let Page::Tasks(d) = page {
                d
            } else {
                Demand::default()
            };
            samples += 1;
            if diagnostics {
                eprintln!("monitor samples={samples} pauses={pauses}");
            }
            let result = collector.collect(demand).map(|s| {
                usage.record(now, &s);
                history.retain(|(t, _, _)| now.duration_since(*t).as_secs() < 60);
                if history.back().is_some_and(|x| x.2 != s.gpu_unit) {
                    for point in &mut history {
                        point.1[crate::Resource::Gpu as usize] = None
                    }
                }
                history.push_back((now, s.values, s.gpu_unit));
                Frame {
                    tasks_visible: matches!(page, Page::Tasks(_)),
                    groups: if matches!(page, Page::Tasks(_)) {
                        groups::applications(&s.tasks, &catalog, unsafe { libc::getuid() })
                    } else {
                        Vec::new()
                    },
                    report: (page == Page::History).then(|| usage.report()),
                    users: (page == Page::Users).then(|| pages::users(&s)),
                    snapshot: s,
                    history: history.clone(),
                    time: now,
                }
            });
            if result.is_err() {
                collector = Collector::default();
            }
            if tx.force_send(result).is_err() {
                break;
            }
        }
    });
    (send, frames, images)
}

pub type WorkerChannels = (
    mpsc::Sender<Event>,
    async_channel::Receiver<std::io::Result<Frame>>,
    async_channel::Receiver<std::collections::HashMap<String, String>>,
);
