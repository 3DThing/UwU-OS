//! A view owns its telemetry receiver. Dropping the sender stops the view,
//! never the systemd fan controller or an already submitted operation.
use super::{Duration, Service, Update, channel, mpsc, thread};
use uwu_cooling::{Profile, curves::Curves};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FanView {
    pub id: String,
    pub label: String,
    pub profile: Profile,
    pub curve: [u32; 6],
    pub min: u32,
    pub max: u32,
    pub temperature: u32,
    pub rpm: u32,
    pub pwm: bool,
}
impl FanView {
    pub fn target(&self, percent: u32) -> u32 {
        self.min + ((self.max - self.min) * percent.min(100) + 50) / 100
    }
    pub fn level(&self) -> u32 {
        let Profile::Manual(value) = self.profile else {
            return 0;
        };
        (value.saturating_sub(self.min) * 100 + (self.max - self.min) / 2) / (self.max - self.min)
    }
}
fn read() -> Vec<FanView> {
    let presets = std::cell::LazyCell::new(|| Curves::load().ok());
    uwu_cooling::readings(|fan, profile, temperature, rpm| {
        let curve = match profile {
            Profile::Curve(points) => points,
            _ => presets
                .as_ref()
                .and_then(|p| p.preset(&fan))
                .unwrap_or_else(|| fan.defaults()),
        };
        FanView {
            profile,
            temperature,
            rpm,
            curve,
            min: fan.min,
            max: fan.max,
            pwm: fan.unit() == "%",
            id: fan.id,
            label: fan.label,
        }
    })
}
pub type Control = mpsc::Sender<(String, Profile)>;
pub(super) fn open(
    epoch: u64,
    updates: channel::Sender<Update>,
    watch: super::Arc<super::Watch>,
) -> Control {
    let (tx, rx) = mpsc::channel::<(String, Profile)>();
    thread::spawn(move || {
        let mut last = None;
        let mut result = None;
        loop {
            if watch.epoch(Service::Cooling) == Some(epoch) {
                let fans = read();
                if last.as_ref() != Some(&fans) {
                    if updates.send(Update::Cooling(epoch, fans.clone())).is_err() {
                        return;
                    }
                    last = Some(fans);
                }
            }
            if let Some(done) = result.take()
                && updates.send(Update::Done(Service::Cooling, done)).is_err()
            {
                return;
            }
            match rx.recv_timeout(Duration::from_secs(4)) {
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
                Err(mpsc::RecvTimeoutError::Timeout) => (),
                Ok((id, p)) => {
                    result = Some(uwu_cooling::apply_profile(&id, p).map_err(str::to_owned));
                }
            }
        }
    });
    tx
}

#[test]
fn dropping_popup_releases_worker_without_another_timer_tick() {
    use std::{
        sync::{Arc, atomic::Ordering},
        time::Instant,
    };
    let (updates, source) = channel::channel();
    let watch = Arc::new(super::Watch::default());
    watch.view.store(
        (1 << 8) | u64::from(Service::Cooling.mask()),
        Ordering::Release,
    );
    let control = open(1, updates, watch.clone());
    let start = Instant::now();
    loop {
        if let Ok(Update::Cooling(1, views)) = source.try_recv() {
            eprintln!("Initial sample {:?}, {} fans", start.elapsed(), views.len());
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(3));
        thread::sleep(Duration::from_millis(1));
    }
    let close = Instant::now();
    watch.view.store(0, Ordering::Release);
    drop(control);
    while Arc::strong_count(&watch) > 1 {
        assert!(close.elapsed() < Duration::from_secs(1));
        thread::sleep(Duration::from_millis(1));
    }
    eprintln!("Released {:?}", close.elapsed());
    assert!(source.try_recv().is_err());
}
