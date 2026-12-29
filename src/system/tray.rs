pub mod cooling;
mod pairing;

pub use pairing::Prompt as PairingPrompt;

use std::{
    collections::{HashMap, HashSet},
    io::{BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use serde_json::Value;
use smithay::reexports::calloop::channel;
use zbus::{
    blocking::{Connection, MessageIterator, Proxy, connection::Builder},
    zvariant::{ObjectPath, OwnedObjectPath, OwnedValue},
};

const NM: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const BLUEZ: &str = "org.bluez";
const UPOWER: &str = "org.freedesktop.UPower";
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Service {
    Network,
    Bluetooth,
    Sound,
    Power,
    Cooling,
}

const SERVICES: [Service; 4] = [
    Service::Network,
    Service::Bluetooth,
    Service::Sound,
    Service::Power,
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccessPoint {
    pub bssid: String,
    pub name: String,
    pub signal: u8,
    pub security: String,
    pub active: bool,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Network {
    pub wifi: Option<bool>,
    pub wired: bool,
    pub active_signal: Option<u8>,
    pub details_epoch: Option<u64>,
    pub points: Vec<AccessPoint>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct BluetoothDevice {
    pub path: String,
    pub name: String,
    pub connected: bool,
    pub paired: bool,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Bluetooth {
    pub adapter: Option<String>,
    pub powered: bool,
    pub discovering: bool,
    pub connected: bool,
    pub details_epoch: Option<u64>,
    pub devices: Vec<BluetoothDevice>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Sink {
    pub id: String,
    pub name: String,
    pub volume: u32,
    pub muted: bool,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Sound {
    pub output: Option<String>,
    pub sinks: Vec<Sink>,
}

impl Sound {
    pub fn current(&self) -> Option<&Sink> {
        self.sinks
            .iter()
            .find(|sink| Some(&sink.id) == self.output.as_ref())
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Battery {
    pub percentage: u32,
    pub state: u32,
    pub seconds: i64,
    pub health: Option<u32>,
    pub draw_tenths: Option<u32>,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Power {
    pub available: bool,
    pub battery: Option<Battery>,
}

#[derive(Default)]
pub struct Status {
    pub network: Network,
    pub bluetooth: Bluetooth,
    pub sound: Sound,
    pub power: Power,
}

pub enum Update {
    PowerSourceChanged,
    Cooling(u64, Vec<cooling::FanView>),
    Network(Network),
    Bluetooth(Bluetooth),
    Sound(Sound),
    Power(Power),
    Done(Service, Result<(), String>),
    Pairing(Option<PairingPrompt>),
}

// Compare snapshots on the service worker before waking the compositor.
#[derive(PartialEq, Eq)]
enum Snapshot {
    Network(Network),
    Bluetooth(Bluetooth),
    Sound(Sound),
    Power(Power),
}

impl Snapshot {
    fn details_epoch(&self) -> Option<u64> {
        match self {
            Self::Network(value) => value.details_epoch,
            Self::Bluetooth(value) => value.details_epoch,
            _ => None,
        }
    }

    fn retain_details(&mut self, epoch: Option<u64>) {
        match self {
            Self::Network(value) if value.details_epoch != epoch => {
                value.details_epoch = None;
                value.points = Vec::new();
            }
            Self::Bluetooth(value) if value.details_epoch != epoch => {
                value.details_epoch = None;
                value.devices = Vec::new();
            }
            _ => {}
        }
    }

    fn update(&self) -> Update {
        match self {
            Self::Network(value) => Update::Network(value.clone()),
            Self::Bluetooth(value) => Update::Bluetooth(value.clone()),
            Self::Sound(value) => Update::Sound(value.clone()),
            Self::Power(value) => Update::Power(value.clone()),
        }
    }
}

fn publish_snapshot(
    backend: &mut Backend,
    service: Service,
    last: &mut Option<Snapshot>,
    updates: &channel::Sender<Update>,
    watch: &Watch,
) -> bool {
    let mut next = backend.snapshot(service, watch);
    // A popup can close or reopen while a D-Bus request is in flight.
    next.retain_details(watch.epoch(service));
    if last.as_ref() == Some(&next) {
        return true;
    }
    if updates.send(next.update()).is_err() {
        return false;
    }
    *last = Some(next);
    true
}

pub enum Operation {
    Wifi(bool),
    Scan,
    ConnectWifi(String, Option<String>),
    ConnectEnterprise(AccessPoint),
    Radio(String, bool),
    Discover(String, bool),
    Device(BluetoothDevice),
    Volume(u32),
    Mute,
    Output(String),
    Profile(uwu_preferences::power::Mode),
    BatteryPercent(bool),
    Cooling(String, uwu_cooling::Profile),
}

impl Operation {
    pub fn service(&self) -> Service {
        match self {
            Self::Wifi(_) | Self::Scan | Self::ConnectWifi(..) | Self::ConnectEnterprise(_) => {
                Service::Network
            }
            Self::Radio(..) | Self::Discover(..) | Self::Device(..) => Service::Bluetooth,
            Self::Volume(_) | Self::Mute | Self::Output(_) => Service::Sound,
            Self::Cooling(..) => Service::Cooling,
            Self::Profile(_) | Self::BatteryPercent(_) => Service::Power,
        }
    }
}

enum Request {
    Refresh,
    ViewChanged,
    Perform(Operation),
    Cleanup(Operation),
    Stop,
}

#[derive(Default)]
struct Tracked {
    active_aps: HashSet<String>,
    connected_devices: HashSet<String>,
}

#[derive(Default)]
struct Watch {
    // Low byte: service mask. Upper bits: monotonically changing view epoch.
    view: AtomicU64,
    tracked: Mutex<Tracked>,
}

impl Watch {
    fn epoch(&self, service: Service) -> Option<u64> {
        let view = self.view.load(Ordering::Acquire);
        ((view as u8 & service.mask()) != 0).then_some(view >> 8)
    }

    fn details(&self, service: Service) -> bool {
        self.epoch(service).is_some()
    }

    fn tracked(&self, service: Service, path: &str) -> bool {
        let tracked = self.tracked.lock().unwrap();
        match service {
            Service::Network => tracked.active_aps.contains(path),
            Service::Bluetooth => tracked.connected_devices.contains(path),
            _ => false,
        }
    }
}

#[derive(Clone)]
struct Refresh {
    pending: Arc<AtomicU8>,
    control: [mpsc::Sender<Request>; SERVICES.len()],
}

impl Refresh {
    fn notify(&self, service: Service) -> bool {
        let mask = service.mask();
        self.pending.fetch_or(mask, Ordering::Relaxed) & mask != 0
            || self.control[service as usize]
                .send(Request::Refresh)
                .is_ok()
    }
}

impl Service {
    fn mask(self) -> u8 {
        1 << (self as u8)
    }
}

#[derive(Default)]
struct PulseWatch {
    child: Option<Child>,
    stopped: bool,
}

pub struct TrayServices {
    cooling: Option<cooling::Control>,
    updates: channel::Sender<Update>,
    control: [mpsc::Sender<Request>; SERVICES.len()],
    pulse: Arc<Mutex<PulseWatch>>,
    watch: Arc<Watch>,
}

impl TrayServices {
    pub fn start() -> (Self, channel::Channel<Update>) {
        let channels = SERVICES.map(|_| mpsc::channel());
        let control = channels.each_ref().map(|(sender, _)| sender.clone());
        let (updates, source) = channel::channel();
        let refresh = Refresh {
            pending: Arc::new(AtomicU8::new(0)),
            control: control.clone(),
        };
        let watch = Arc::new(Watch::default());
        let bus_watch = watch.clone();
        let pulse = Arc::new(Mutex::new(PulseWatch::default()));
        let pulse_child = pulse.clone();
        let audio_events = refresh.clone();
        thread::spawn(move || {
            loop {
                let stdout = {
                    let mut watch = pulse_child.lock().unwrap();
                    if watch.stopped {
                        return;
                    }
                    let Ok(mut child) = Command::new("pactl")
                        .arg("subscribe")
                        .env("LC_ALL", "C")
                        .stdin(Stdio::null())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::null())
                        .spawn()
                    else {
                        return;
                    };
                    let stdout = child.stdout.take().expect("piped pactl stdout");
                    watch.child = Some(child);
                    stdout
                };
                if !audio_events.notify(Service::Sound) {
                    return;
                }
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    if (line.contains(" on sink ") || line.contains(" on server "))
                        && !audio_events.notify(Service::Sound)
                    {
                        return;
                    }
                }
                let (child, stopped) = {
                    let mut watch = pulse_child.lock().unwrap();
                    (watch.child.take(), watch.stopped)
                };
                if let Some(mut child) = child {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                if stopped {
                    return;
                }
                if !audio_events.notify(Service::Sound) {
                    return;
                }
                thread::sleep(Duration::from_secs(30));
            }
        });
        let bus_events = refresh.clone();
        let power_events = updates.clone();
        thread::spawn(move || {
            loop {
                if let Ok(connection) = Builder::system()
                    .and_then(|builder| builder.method_timeout(Duration::from_secs(12)).build())
                    && let Ok(messages) = tray_signals(&connection)
                {
                    for service in [Service::Network, Service::Bluetooth, Service::Power] {
                        if !bus_events.notify(service) {
                            return;
                        }
                    }
                    for message in messages {
                        let Ok(message) = message else { break };
                        let Some(service) = changed_service(&message, &bus_watch) else {
                            continue;
                        };
                        if message
                            .header()
                            .path()
                            .is_some_and(|p| p.as_str() == "/org/freedesktop/UPower")
                            && service == Service::Power
                            && message
                                .header()
                                .member()
                                .is_some_and(|m| m.as_str() == "PropertiesChanged")
                        {
                            if power_events.send(Update::PowerSourceChanged).is_err() {
                                return;
                            }
                            continue;
                        }
                        if !bus_events.notify(service) {
                            return;
                        }
                    }
                }
                thread::sleep(Duration::from_secs(30));
            }
        });
        for (service, (_, requests)) in SERVICES.into_iter().zip(channels) {
            let updates = updates.clone();
            let pending = refresh.pending.clone();
            let watch = watch.clone();
            thread::spawn(move || {
                let mut backend = Backend::default();
                let mut last = None;
                if !publish_snapshot(&mut backend, service, &mut last, &updates, &watch) {
                    return;
                }
                while let Ok(request) = requests.recv() {
                    match request {
                        Request::Stop => break,
                        Request::ViewChanged => {
                            // One fresh result per opening. If an ordinary
                            // refresh already fetched this epoch, do not fetch again.
                            if let Some(epoch) = watch.epoch(service) {
                                if last.as_ref().and_then(Snapshot::details_epoch) != Some(epoch)
                                    && !publish_snapshot(
                                        &mut backend,
                                        service,
                                        &mut last,
                                        &updates,
                                        &watch,
                                    )
                                {
                                    return;
                                }
                            } else if let Some(last) = &mut last {
                                // Keep the compact indicator state for deduplication,
                                // but release the detailed list without a bus query.
                                last.retain_details(None);
                            }
                        }
                        Request::Refresh => {
                            // Merge bursts while keeping the request queue bounded.
                            thread::sleep(Duration::from_millis(75));
                            pending.fetch_and(!service.mask(), Ordering::Relaxed);
                            if !publish_snapshot(&mut backend, service, &mut last, &updates, &watch)
                            {
                                return;
                            }
                        }
                        Request::Perform(operation) => {
                            let result = backend.perform(operation, &updates);
                            if !publish_snapshot(&mut backend, service, &mut last, &updates, &watch)
                                || updates.send(Update::Done(service, result)).is_err()
                            {
                                return;
                            }
                        }
                        Request::Cleanup(operation) => {
                            if let Err(error) = backend.perform(operation, &updates) {
                                tracing::debug!(%error, "Tray cleanup failed");
                            }
                            if !publish_snapshot(&mut backend, service, &mut last, &updates, &watch)
                            {
                                return;
                            }
                        }
                    }
                }
            });
        }
        (
            Self {
                cooling: None,
                updates,
                control,
                pulse,
                watch,
            },
            source,
        )
    }

    pub fn set_details(&mut self, service: Option<Service>) -> Option<u64> {
        let mask = service
            .filter(|s| matches!(s, Service::Network | Service::Bluetooth | Service::Cooling))
            .map_or(0, Service::mask);
        // Only the compositor thread changes the selected popup.
        let old = self.watch.view.load(Ordering::Acquire);
        if old as u8 == mask {
            return (mask != 0).then_some(old >> 8);
        }
        let epoch = (old >> 8).wrapping_add(1);
        self.watch
            .view
            .store((epoch << 8) | u64::from(mask), Ordering::Release);
        self.cooling = (service == Some(Service::Cooling))
            .then(|| cooling::open(epoch, self.updates.clone(), self.watch.clone()));
        for service in [Service::Network, Service::Bluetooth] {
            if (old as u8 | mask) & service.mask() != 0 {
                let _ = self.control[service as usize].send(Request::ViewChanged);
            }
        }
        (mask != 0).then_some(epoch)
    }

    pub fn send(&self, operation: Operation) -> bool {
        if let Operation::Cooling(id, profile) = operation {
            return self
                .cooling
                .as_ref()
                .is_some_and(|tx| tx.send((id, profile)).is_ok());
        }
        self.control[operation.service() as usize]
            .send(Request::Perform(operation))
            .is_ok()
    }

    pub fn cleanup(&self, operation: Operation) {
        if let Some(worker) = self.control.get(operation.service() as usize) {
            let _ = worker.send(Request::Cleanup(operation));
        }
    }
}

impl Drop for TrayServices {
    fn drop(&mut self) {
        for worker in &self.control {
            let _ = worker.send(Request::Stop);
        }
        let mut watch = self.pulse.lock().unwrap();
        watch.stopped = true;
        if let Some(mut child) = watch.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

const DBUS: &str = "org.freedesktop.DBus";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";

fn service_names() -> [&'static str; 3] {
    [NM, BLUEZ, UPOWER]
}

fn tray_signals(connection: &Connection) -> zbus::Result<MessageIterator> {
    // Match on the bus, not after waking the local socket reader. Well-known
    // sender names follow service-owner changes automatically.
    let bus = Proxy::new(connection, DBUS, "/org/freedesktop/DBus", DBUS)?;
    for name in service_names() {
        let signal = format!("type='signal',sender='{name}'");
        let owner = format!(
            "type='signal',sender='{DBUS}',interface='{DBUS}',member='NameOwnerChanged',arg0='{name}'"
        );
        for rule in [signal, owner] {
            bus.call::<_, _, ()>("AddMatch", &(rule.as_str(),))?;
        }
    }
    // This dedicated connection receives only its explicitly subscribed
    // signals (plus messages addressed to it). Initial snapshots are queued
    // after registration to cover changes during subscription setup.
    Ok(MessageIterator::from(connection))
}

fn path_service(path: &str) -> Option<Service> {
    let in_namespace = |prefix: &str| {
        path == prefix
            || path
                .strip_prefix(prefix)
                .is_some_and(|tail| tail.starts_with('/'))
    };
    if in_namespace("/org/bluez") {
        Some(Service::Bluetooth)
    } else if in_namespace("/org/freedesktop/NetworkManager") {
        Some(Service::Network)
    } else if in_namespace("/org/freedesktop/UPower") {
        Some(Service::Power)
    } else {
        None
    }
}

// Only properties used by the status/indicator/popup snapshots need to wake
// their workers. For example LastSeen, byte counters and Bluetooth RSSI do not.
fn watched_properties(interface: &str) -> &'static [&'static str] {
    match interface {
        NM => &[
            "Devices",
            "AllDevices",
            "WirelessEnabled",
            "WirelessHardwareEnabled",
            "NetworkingEnabled",
            "ActiveConnections",
        ],
        "org.freedesktop.NetworkManager.Device" => &[
            "State",
            "StateReason",
            "DeviceType",
            "Managed",
            "ActiveConnection",
            "Interface",
        ],
        "org.freedesktop.NetworkManager.Device.Wireless" => &["AccessPoints", "ActiveAccessPoint"],
        "org.freedesktop.NetworkManager.AccessPoint" => &[
            "Ssid",
            "HwAddress",
            "Strength",
            "Flags",
            "WpaFlags",
            "RsnFlags",
        ],
        "org.bluez.Adapter1" => &["Powered", "Discovering"],
        "org.bluez.Device1" => &["Alias", "Name", "Paired", "Connected"],
        UPOWER => &["OnBattery"],
        "org.freedesktop.UPower.Device" => &[
            "IsPresent",
            "Type",
            "PowerSupply",
            "Percentage",
            "State",
            "TimeToFull",
            "TimeToEmpty",
            "EnergyFull",
            "EnergyFullDesign",
            "Capacity",
            "EnergyRate",
        ],
        _ => &[],
    }
}

fn changed_service(message: &zbus::Message, watch: &Watch) -> Option<Service> {
    let header = message.header();
    if header.message_type() != zbus::message::Type::Signal {
        return None;
    }
    let interface = header.interface()?.as_str();
    let member = header.member()?.as_str();
    if interface == DBUS && member == "NameOwnerChanged" {
        let body = message.body();
        let (name, _, _) = body.deserialize::<(&str, &str, &str)>().ok()?;
        return match name {
            NM => Some(Service::Network),
            BLUEZ => Some(Service::Bluetooth),
            UPOWER => Some(Service::Power),
            _ => None,
        };
    }
    if interface == OBJECT_MANAGER {
        let body = message.body();
        let path = match member {
            "InterfacesAdded" => {
                let (path, interfaces): (OwnedObjectPath, HashMap<String, Properties>) =
                    body.deserialize().ok()?;
                let service = path_service(path.as_str())?;
                if !interfaces.iter().any(|(name, props)| {
                    if watched_properties(name).is_empty() {
                        return false;
                    }
                    if watch.details(service) {
                        return true;
                    }
                    match name.as_str() {
                        "org.freedesktop.NetworkManager.AccessPoint" => {
                            watch.tracked(service, path.as_str())
                        }
                        "org.bluez.Device1" => get::<bool>(props, "Connected") == Some(true),
                        _ => true,
                    }
                }) {
                    return None;
                }
                path
            }
            "InterfacesRemoved" => {
                let (path, interfaces): (OwnedObjectPath, Vec<String>) = body.deserialize().ok()?;
                let service = path_service(path.as_str())?;
                if !interfaces.iter().any(|name| {
                    !watched_properties(name).is_empty()
                        && (watch.details(service)
                            || !matches!(
                                name.as_str(),
                                "org.freedesktop.NetworkManager.AccessPoint" | "org.bluez.Device1"
                            )
                            || watch.tracked(service, path.as_str()))
                }) {
                    return None;
                }
                path
            }
            _ => return None,
        };
        // ObjectManager signals originate at the manager path, not the
        // device path. Read the actual affected object from the body.
        return path_service(path.as_str());
    }
    let service = path_service(header.path()?.as_str())?;
    if interface == PROPERTIES && member == "PropertiesChanged" {
        let body = message.body();
        let (changed_interface, changed, invalidated): (String, Properties, Vec<String>) =
            body.deserialize().ok()?;
        let watched = if watch.details(service) {
            watched_properties(&changed_interface)
        } else {
            match changed_interface.as_str() {
                "org.freedesktop.NetworkManager.AccessPoint" => {
                    if !watch.tracked(service, header.path()?.as_str()) {
                        return None;
                    }
                    &["Strength"]
                }
                "org.freedesktop.NetworkManager.Device.Wireless" => &["ActiveAccessPoint"],
                "org.bluez.Device1" => &["Connected"],
                other => watched_properties(other),
            }
        };
        return watched
            .iter()
            .any(|key| {
                changed.contains_key(*key)
                    || invalidated.iter().any(|property| property.as_str() == *key)
            })
            .then_some(service);
    }
    match (service, member) {
        (Service::Network, "DeviceAdded" | "DeviceRemoved" | "StateChanged") => Some(service),
        (Service::Network, "AccessPointAdded" | "AccessPointRemoved") if watch.details(service) => {
            Some(service)
        }
        (Service::Power, "DeviceAdded" | "DeviceRemoved") => Some(service),
        _ => None,
    }
}

#[derive(Default)]
struct Backend {
    bus: Option<Connection>,
}

impl Backend {
    fn bus(&mut self) -> Option<&Connection> {
        if self.bus.is_none() {
            self.bus = Builder::system()
                .and_then(|builder| builder.method_timeout(Duration::from_secs(12)).build())
                .ok();
        }
        self.bus.as_ref()
    }

    fn snapshot(&mut self, service: Service, watch: &Watch) -> Snapshot {
        let epoch = watch.epoch(service);
        match service {
            Service::Network => {
                let (mut value, active) = self
                    .bus()
                    .and_then(|bus| {
                        if epoch.is_some() {
                            network_dbus(bus).or_else(|| {
                                let (status, active) = network_status_dbus(bus)?;
                                let mut detailed = network_cli(true);
                                detailed.active_signal =
                                    status.active_signal.or(detailed.active_signal);
                                Some((detailed, active))
                            })
                        } else {
                            network_status_dbus(bus)
                        }
                    })
                    .unwrap_or_else(|| (network_cli(epoch.is_some()), HashSet::new()));
                watch.tracked.lock().unwrap().active_aps = active;
                value.details_epoch = epoch;
                Snapshot::Network(value)
            }
            Service::Bluetooth => {
                let (mut value, connected) = self
                    .bus()
                    .map(|bus| bluetooth(bus, epoch.is_some()))
                    .unwrap_or_default();
                watch.tracked.lock().unwrap().connected_devices = connected;
                value.details_epoch = epoch;
                Snapshot::Bluetooth(value)
            }
            Service::Sound => Snapshot::Sound(sound()),
            Service::Cooling => unreachable!("popup-owned channel"),
            Service::Power => Snapshot::Power(self.bus().map(power).unwrap_or_default()),
        }
    }

    fn perform(
        &mut self,
        operation: Operation,
        updates: &channel::Sender<Update>,
    ) -> Result<(), String> {
        let bus_error = |error: zbus::Error| error.to_string();
        let call = match operation {
            Operation::Cooling(..) => unreachable!("popup-owned channel"),
            Operation::Profile(mode) => return mode.select().map_err(|e| e.to_string()),
            Operation::BatteryPercent(value) => {
                return uwu_preferences::Preferences::edit(|prefs| {
                    prefs.panels.battery_percent = value;
                    Ok(())
                })
                .map_err(|e| e.to_string());
            }
            Operation::Wifi(enabled) => {
                return nm(&["radio", "wifi", if enabled { "on" } else { "off" }], None).map(drop);
            }
            Operation::Scan => return nm(&["device", "wifi", "rescan"], None).map(drop),
            Operation::ConnectEnterprise(point) => {
                return match uwu_network::connect_saved_enterprise(&point.name, &point.bssid) {
                    Ok(true) => Ok(()),
                    Ok(false) => {
                        Err("Создайте профиль 802.1X через редактор сетей в меню Wi-Fi".into())
                    }
                    Err(error) => Err(error.to_string()),
                };
            }
            Operation::ConnectWifi(bssid, secret) => {
                let mut args = vec!["device", "wifi", "connect", &bssid];
                if secret.is_some() {
                    args.insert(0, "--ask");
                }
                return nm(&args, secret).map(drop);
            }
            Operation::Volume(volume) => {
                return run(
                    "pactl",
                    &["set-sink-volume", "@DEFAULT_SINK@", &format!("{volume}%")],
                    None,
                )
                .map(drop);
            }
            Operation::Mute => {
                return run(
                    "pactl",
                    &["set-sink-mute", "@DEFAULT_SINK@", "toggle"],
                    None,
                )
                .map(drop);
            }
            Operation::Output(id) => {
                return run("pactl", &["set-default-sink", &id], None).map(drop);
            }
            other => other,
        };
        let bus = self.bus().ok_or("Системная шина D-Bus недоступна")?;
        match call {
            Operation::Radio(path, enabled) => {
                let targets = if enabled {
                    vec![path]
                } else {
                    let objects: ManagedObjects =
                        Proxy::new(bus, BLUEZ, "/", "org.freedesktop.DBus.ObjectManager")
                            .and_then(|proxy| proxy.call("GetManagedObjects", &()))
                            .map_err(bus_error)?;
                    objects
                        .iter()
                        .filter_map(|(path, interfaces)| {
                            let props = interfaces.get("org.bluez.Adapter1")?;
                            get::<bool>(props, "Powered")
                                .unwrap_or(false)
                                .then(|| path.to_string())
                        })
                        .collect()
                };
                let mut first_error = None;
                for path in targets {
                    if let Err(error) = Proxy::new(bus, BLUEZ, path.as_str(), "org.bluez.Adapter1")
                        .and_then(|proxy| Ok(proxy.set_property("Powered", enabled)?))
                    {
                        first_error.get_or_insert_with(|| error.to_string());
                    }
                }
                first_error.map_or(Ok(()), Err)
            }
            Operation::Discover(path, enabled) => {
                Proxy::new(bus, BLUEZ, path.as_str(), "org.bluez.Adapter1")
                    .and_then(|proxy| {
                        proxy.call(
                            if enabled {
                                "StartDiscovery"
                            } else {
                                "StopDiscovery"
                            },
                            &(),
                        )
                    })
                    .map_err(bus_error)
            }
            Operation::Device(device) => {
                if !device.paired {
                    return pairing::pair(&device.path, device.name, updates.clone())
                        .map_err(bus_error);
                }
                let proxy = Proxy::new(bus, BLUEZ, device.path.as_str(), "org.bluez.Device1")
                    .map_err(bus_error)?;
                proxy
                    .call(
                        if device.connected {
                            "Disconnect"
                        } else {
                            "Connect"
                        },
                        &(),
                    )
                    .map_err(bus_error)
            }
            _ => unreachable!(),
        }
    }
}

fn run(program: &str, args: &[&str], input: Option<String>) -> Result<String, String> {
    let has_secret = input.is_some();
    let mut child = Command::new("timeout")
        .args(["--kill-after=2s", "25s", program])
        .args(args)
        .env("LC_ALL", "C")
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(if has_secret {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .spawn()
        .map_err(|error| error.to_string())?;
    if let Some(secret) = input
        && let Some(mut stdin) = child.stdin.take()
    {
        let _ = writeln!(stdin, "{secret}");
    }
    let out = child
        .wait_with_output()
        .map_err(|error| error.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else if out.status.code() == Some(124) {
        Err("Истекло время ожидания".into())
    } else if has_secret {
        Err("Не удалось подключиться. Проверьте пароль и доступность сети".into())
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr);
        Err(if stderr.trim().is_empty() {
            format!("{program}: {}", out.status)
        } else {
            stderr.trim().to_owned()
        })
    }
}

fn nm(args: &[&str], input: Option<String>) -> Result<String, String> {
    let mut command = vec!["--wait", "20"];
    command.extend_from_slice(args);
    run("nmcli", &command, input)
}

use uwu_network::fields;

fn network_cli(details: bool) -> Network {
    let status = nm(&["-t", "-f", "TYPE,STATE", "device", "status"], None).unwrap_or_default();
    let wired = status.lines().any(|line| {
        matches!(
            line,
            "ethernet:connected" | "ethernet:connected (externally)"
        )
    });
    let wifi = status
        .lines()
        .any(|line| line.starts_with("wifi:"))
        .then(|| {
            nm(&["radio", "wifi"], None)
                .ok()
                .map(|value| value.trim() == "enabled")
        })
        .flatten();
    let mut points = Vec::new();
    if details
        && wifi == Some(true)
        && let Ok(list) = nm(
            &[
                "-t",
                "-f",
                "IN-USE,BSSID,SSID,SIGNAL,SECURITY",
                "device",
                "wifi",
                "list",
                "--rescan",
                "no",
            ],
            None,
        )
    {
        for line in list.lines() {
            let fields = fields(line);
            if let [active, bssid, name, signal, security] = fields.as_slice()
                && !name.is_empty()
                && !bssid.is_empty()
            {
                points.push(AccessPoint {
                    bssid: bssid.clone(),
                    name: name.clone(),
                    signal: signal.parse::<u8>().unwrap_or_default().min(100),
                    security: security.clone(),
                    active: active == "*",
                });
            }
        }
        sort_access_points(&mut points);
    }
    Network {
        wifi,
        wired,
        active_signal: points
            .iter()
            .find(|point| point.active)
            .map(|point| point.signal),
        details_epoch: None,
        points,
    }
}

type Properties = HashMap<String, OwnedValue>;
type ManagedObjects = HashMap<OwnedObjectPath, HashMap<String, Properties>>;

fn sort_access_points(points: &mut Vec<AccessPoint>) {
    points.sort_by(|a, b| {
        (!a.active, std::cmp::Reverse(a.signal), &a.bssid).cmp(&(
            !b.active,
            std::cmp::Reverse(b.signal),
            &b.bssid,
        ))
    });
    let mut seen = HashSet::new();
    points.retain(|point| seen.insert((point.name.clone(), point.security.clone())));
}

// NM80211ApFlags and NM80211ApSecurityFlags, as exposed by the D-Bus API.
// Preserve the labels used by the existing nmcli-based connection UI,
// in particular the distinction between an open AP, OWE and a password AP.
fn ap_security(flags: u32, wpa: u32, rsn: u32) -> Option<String> {
    const PRIVACY: u32 = 0x1;
    const PSK: u32 = 0x100;
    const EAP: u32 = 0x200;
    const SAE: u32 = 0x400;
    const OWE: u32 = 0x800;
    const OWE_TM: u32 = 0x1000;
    const SUITE_B_192: u32 = 0x2000;
    if wpa == 0 && rsn == 0 {
        return Some(if flags & PRIVACY != 0 { "WEP" } else { "" }.into());
    }
    let mut labels = Vec::new();
    if wpa != 0 {
        labels.push("WPA1");
    }
    if rsn & (PSK | EAP) != 0 {
        labels.push("WPA2");
    }
    if rsn & SAE != 0 {
        labels.push("WPA3");
    }
    if rsn & OWE != 0 {
        labels.push("OWE");
    } else if rsn & OWE_TM != 0 {
        labels.push("OWE-TM");
    }
    if (wpa | rsn) & EAP != 0 {
        labels.push("802.1X");
    }
    if (wpa | rsn) & SUITE_B_192 != 0 {
        labels.push("WPA-EAP-SUITE-B-192");
    }
    // Never misclassify an unknown secured network as an open network.
    (!labels.is_empty()).then(|| labels.join(" "))
}

// Closed Wi-Fi popup: query just device state, radio and the active AP's
// strength. Never request AccessPoints/GetManagedObjects or scan here.
fn network_status_dbus(bus: &Connection) -> Option<(Network, HashSet<String>)> {
    const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
    const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
    const AP: &str = "org.freedesktop.NetworkManager.AccessPoint";
    let get_property = |path: &str, interface: &str, property: &str| -> Option<OwnedValue> {
        Proxy::new(bus, NM, path, PROPERTIES)
            .ok()?
            .call("Get", &(interface, property))
            .ok()
    };
    let manager = Proxy::new(bus, NM, NM_PATH, NM).ok()?;
    let devices: Vec<OwnedObjectPath> = manager.call("GetDevices", &()).ok()?;
    let radio = bool::try_from(get_property(NM_PATH, NM, "WirelessEnabled")?).ok()?;
    let mut network = Network::default();
    let mut active = HashSet::new();
    for device in devices {
        let props: Properties = Proxy::new(bus, NM, device.as_str(), PROPERTIES)
            .ok()?
            .call("GetAll", &(DEVICE,))
            .ok()?;
        match get::<u32>(&props, "DeviceType")? {
            1 => network.wired |= get::<u32>(&props, "State")? == 100,
            2 => {
                network.wifi = Some(radio);
                if radio {
                    let path = OwnedObjectPath::try_from(get_property(
                        device.as_str(),
                        WIRELESS,
                        "ActiveAccessPoint",
                    )?)
                    .ok()?;
                    if path.as_str() != "/" {
                        active.insert(path.to_string());
                        if let Some(strength) = get_property(path.as_str(), AP, "Strength")
                            .and_then(|v| u8::try_from(v).ok())
                        {
                            network.active_signal =
                                Some(network.active_signal.unwrap_or(0).max(strength.min(100)));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Some((network, active))
}

fn network_dbus(bus: &Connection) -> Option<(Network, HashSet<String>)> {
    // NetworkManager exports its complete object tree through ObjectManager
    // at /org/freedesktop. One method call replaces the status/radio/list
    // subprocesses; it reads existing AP data without requesting a scan.
    let objects: ManagedObjects = Proxy::new(bus, NM, "/org/freedesktop", OBJECT_MANAGER)
        .and_then(|proxy| proxy.call("GetManagedObjects", &()))
        .ok()?;
    network_from_objects(&objects)
}

fn network_from_objects(objects: &ManagedObjects) -> Option<(Network, HashSet<String>)> {
    const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
    const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
    const AP: &str = "org.freedesktop.NetworkManager.AccessPoint";
    const ETHERNET: u32 = 1;
    const WIFI: u32 = 2;
    const ACTIVATED: u32 = 100;

    let manager = objects
        .iter()
        .find(|(path, _)| path.as_str() == NM_PATH)?
        .1
        .get(NM)?;
    let wireless_enabled = get::<bool>(manager, "WirelessEnabled")?;
    let mut network = Network::default();
    let mut access_points = HashSet::new();
    let mut active_points = HashSet::new();

    for interfaces in objects.values() {
        let Some(device) = interfaces.get(DEVICE) else {
            continue;
        };
        match get::<u32>(device, "DeviceType")? {
            ETHERNET => network.wired |= get::<u32>(device, "State")? == ACTIVATED,
            WIFI => {
                network.wifi = Some(wireless_enabled);
                if wireless_enabled {
                    let wireless = interfaces.get(WIRELESS)?;
                    let paths = Vec::<OwnedObjectPath>::try_from(
                        wireless.get("AccessPoints")?.try_clone().ok()?,
                    )
                    .ok()?;
                    access_points.extend(paths);
                    if let Some(active) = get::<&ObjectPath<'_>>(wireless, "ActiveAccessPoint")
                        && active.as_str() != "/"
                    {
                        active_points.insert(active.as_str());
                    }
                }
            }
            _ => {}
        }
    }

    for path in access_points {
        let props = objects.get(&path)?.get(AP)?;
        let bytes = Vec::<u8>::try_from(props.get("Ssid")?.try_clone().ok()?).ok()?;
        // nmcli has legacy-locale SSID conversion. Retain that real
        // compatibility path for an SSID not representable as UTF-8.
        let name = String::from_utf8(bytes).ok()?;
        let bssid = get::<&str>(props, "HwAddress")?;
        if name.is_empty() || bssid.is_empty() {
            continue;
        }
        let security = ap_security(
            get::<u32>(props, "Flags")?,
            get::<u32>(props, "WpaFlags")?,
            get::<u32>(props, "RsnFlags")?,
        )?;
        network.points.push(AccessPoint {
            bssid: bssid.into(),
            name,
            signal: get::<u8>(props, "Strength")?.min(100),
            security,
            active: active_points.contains(path.as_str()),
        });
    }
    sort_access_points(&mut network.points);
    network.active_signal = network
        .points
        .iter()
        .filter(|point| point.active)
        .map(|point| point.signal)
        .max();
    Some((
        network,
        active_points.into_iter().map(str::to_owned).collect(),
    ))
}

fn get<'a, T: TryFrom<&'a OwnedValue>>(properties: &'a Properties, key: &str) -> Option<T> {
    properties
        .get(key)
        .and_then(|value| T::try_from(value).ok())
}

fn bluetooth(bus: &Connection, details: bool) -> (Bluetooth, HashSet<String>) {
    let objects: zbus::Result<ManagedObjects> =
        Proxy::new(bus, BLUEZ, "/", "org.freedesktop.DBus.ObjectManager")
            .and_then(|proxy| proxy.call("GetManagedObjects", &()));
    let Ok(objects) = objects else {
        return (Bluetooth::default(), HashSet::new());
    };
    let Some((adapter, properties)) = objects
        .iter()
        .filter_map(|(path, interfaces)| Some((path, interfaces.get("org.bluez.Adapter1")?)))
        .min_by_key(|(path, properties)| {
            (
                !get::<bool>(properties, "Powered").unwrap_or(false),
                path.as_str(),
            )
        })
    else {
        return (Bluetooth::default(), HashSet::new());
    };
    let mut connected = HashSet::new();
    let mut devices: Vec<_> = objects
        .iter()
        .filter_map(|(path, interfaces)| {
            let props = interfaces.get("org.bluez.Device1")?;
            let is_connected = get::<bool>(props, "Connected").unwrap_or(false);
            if is_connected {
                connected.insert(path.to_string());
            }
            if !details {
                return None;
            }
            let name = get::<&str>(props, "Alias")?;
            Some(BluetoothDevice {
                path: path.to_string(),
                name: name.into(),
                connected: is_connected,
                paired: get(props, "Paired").unwrap_or(false),
            })
        })
        .collect();
    devices.sort_by(|a, b| {
        (!a.paired, !a.connected, &a.name, &a.path).cmp(&(
            !b.paired,
            !b.connected,
            &b.name,
            &b.path,
        ))
    });
    (
        Bluetooth {
            adapter: Some(adapter.to_string()),
            powered: get(properties, "Powered").unwrap_or(false),
            discovering: get(properties, "Discovering").unwrap_or(false),
            connected: !connected.is_empty(),
            details_epoch: None,
            devices,
        },
        connected,
    )
}

fn sound() -> Sound {
    let Ok(default) = run("pactl", &["get-default-sink"], None) else {
        return Sound::default();
    };
    let Ok(data) = run("pactl", &["-f", "json", "list", "sinks"], None) else {
        return Sound::default();
    };
    let Ok(sinks) = serde_json::from_str::<Vec<Value>>(&data) else {
        return Sound::default();
    };
    let sinks = sinks
        .iter()
        .filter_map(|sink| {
            let id = sink["name"].as_str()?;
            let volume = sink["volume"]
                .as_object()?
                .values()
                .filter_map(|channel| {
                    channel["value_percent"]
                        .as_str()?
                        .strip_suffix('%')?
                        .parse()
                        .ok()
                })
                .max()
                .unwrap_or_default();
            Some(Sink {
                id: id.into(),
                name: sink["description"].as_str().unwrap_or(id).into(),
                volume,
                muted: sink["mute"].as_bool().unwrap_or(false),
            })
        })
        .collect();
    Sound {
        output: Some(default.trim().into()),
        sinks,
    }
}

fn battery_properties(bus: &Connection, path: &str) -> zbus::Result<Properties> {
    Proxy::new(bus, UPOWER, path, "org.freedesktop.DBus.Properties")?
        .call("GetAll", &("org.freedesktop.UPower.Device",))
}

fn battery_health(bus: &Connection) -> Option<u32> {
    let paths: Vec<OwnedObjectPath> = Proxy::new(bus, UPOWER, "/org/freedesktop/UPower", UPOWER)
        .and_then(|proxy| proxy.call("EnumerateDevices", &()))
        .ok()?;
    let batteries = paths
        .into_iter()
        .filter_map(|path| battery_properties(bus, path.as_str()).ok())
        .filter(|props| {
            get::<u32>(props, "Type") == Some(2)
                && get::<bool>(props, "PowerSupply") == Some(true)
                && get::<bool>(props, "IsPresent") == Some(true)
        });
    let (full, design, capacity, count) = batteries.fold(
        (0.0, 0.0, 0.0, 0),
        |(full, design, capacity, count), props| {
            let energy: f64 = get(&props, "EnergyFull").unwrap_or_default();
            let original: f64 = get(&props, "EnergyFullDesign").unwrap_or_default();
            let percent: f64 = get(&props, "Capacity").unwrap_or_default();
            if energy > 0.0 && original > 0.0 {
                (full + energy, design + original, capacity, count)
            } else if percent > 0.0 {
                (full, design, capacity + percent, count + 1)
            } else {
                (full, design, capacity, count)
            }
        },
    );
    if design > 0.0 {
        Some((100.0 * full / design).round() as u32)
    } else {
        (count > 0).then(|| (capacity / f64::from(count)).round() as u32)
    }
}

fn power(bus: &Connection) -> Power {
    let mut power = Power::default();
    let props = battery_properties(bus, "/org/freedesktop/UPower/devices/DisplayDevice");
    let Ok(props) = props else { return power };
    power.available = true;
    if !get::<bool>(&props, "IsPresent").unwrap_or(false) {
        return power;
    }
    let state: u32 = get(&props, "State").unwrap_or_default();
    let full: f64 = get(&props, "EnergyFull").unwrap_or_default();
    let design: f64 = get(&props, "EnergyFullDesign").unwrap_or_default();
    let rate: f64 = get(&props, "EnergyRate").unwrap_or_default();
    power.battery = Some(Battery {
        percentage: get::<f64>(&props, "Percentage")
            .unwrap_or_default()
            .round()
            .clamp(0.0, 100.0) as u32,
        state,
        seconds: get(
            &props,
            if state == 1 {
                "TimeToFull"
            } else {
                "TimeToEmpty"
            },
        )
        .unwrap_or_default(),
        health: (design > 0.0 && full > 0.0)
            .then(|| (100.0 * full / design).round() as u32)
            .or_else(|| battery_health(bus)),
        draw_tenths: (rate > 0.0).then(|| (rate * 10.0).round() as u32),
    });
    power
}

#[cfg(test)]
mod tests {
    use super::{
        ManagedObjects, NM, NM_PATH, Properties, Service, ap_security, fields,
        network_from_objects, path_service, watched_properties,
    };
    use zbus::zvariant::{Array, ObjectPath, OwnedObjectPath, OwnedValue, Value};

    #[test]
    fn network_snapshot_reads_active_wifi_and_ethernet_from_managed_objects() {
        const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
        const WIFI: &str = "org.freedesktop.NetworkManager.Device.Wireless";
        const AP: &str = "org.freedesktop.NetworkManager.AccessPoint";
        let ap1 = "/org/freedesktop/NetworkManager/AccessPoint/1";
        let ap2 = "/org/freedesktop/NetworkManager/AccessPoint/2";
        let path = |value: &str| OwnedObjectPath::try_from(value.to_owned()).unwrap();
        let properties = |pairs: &[(&str, OwnedValue)]| -> Properties {
            pairs
                .iter()
                .map(|(key, value)| ((*key).to_owned(), value.try_clone().unwrap()))
                .collect()
        };
        let mut objects = ManagedObjects::new();
        objects.insert(
            path(NM_PATH),
            [(NM.into(), properties(&[("WirelessEnabled", true.into())]))].into(),
        );
        objects.insert(
            path("/org/freedesktop/NetworkManager/Devices/1"),
            [(
                DEVICE.into(),
                properties(&[("DeviceType", 1u32.into()), ("State", 100u32.into())]),
            )]
            .into(),
        );
        objects.insert(
            path("/org/freedesktop/NetworkManager/Devices/2"),
            [
                (DEVICE.into(), properties(&[("DeviceType", 2u32.into())])),
                (
                    WIFI.into(),
                    properties(&[
                        (
                            "AccessPoints",
                            OwnedValue::try_from(Array::from(vec![
                                ObjectPath::try_from(ap1).unwrap(),
                                ObjectPath::try_from(ap2).unwrap(),
                            ]))
                            .unwrap(),
                        ),
                        (
                            "ActiveAccessPoint",
                            ObjectPath::try_from(ap1).unwrap().into(),
                        ),
                    ]),
                ),
            ]
            .into(),
        );
        for (ap, bssid, strength) in [
            (ap1, "00:00:00:00:00:01", 42u8),
            (ap2, "00:00:00:00:00:02", 90u8),
        ] {
            objects.insert(
                path(ap),
                [(
                    AP.into(),
                    properties(&[
                        (
                            "Ssid",
                            OwnedValue::try_from(Array::from(b"Test Wi-Fi".to_vec())).unwrap(),
                        ),
                        (
                            "HwAddress",
                            OwnedValue::try_from(Value::from(bssid)).unwrap(),
                        ),
                        ("Strength", strength.into()),
                        ("Flags", 1u32.into()),
                        ("WpaFlags", 0u32.into()),
                        ("RsnFlags", 0x100u32.into()),
                    ]),
                )]
                .into(),
            );
        }
        let (network, active) = network_from_objects(&objects).expect("valid NM object tree");
        assert_eq!(network.active_signal, Some(42));
        assert!(active.contains(ap1));
        assert_eq!(network.wifi, Some(true));
        assert!(network.wired);
        assert_eq!(network.points.len(), 1);
        assert!(network.points[0].active);
        assert_eq!(network.points[0].signal, 42);
        assert_eq!(network.points[0].name, "Test Wi-Fi");
        assert_eq!(network.points[0].security, "WPA2");

        objects
            .get_mut(&path(NM_PATH))
            .unwrap()
            .get_mut(NM)
            .unwrap()
            .insert("WirelessEnabled".into(), false.into());
        let (disabled, active) = network_from_objects(&objects).unwrap();
        assert!(active.is_empty());
        assert_eq!(disabled.wifi, Some(false));
        assert!(disabled.points.is_empty());
        assert!(disabled.wired);
    }

    #[test]
    fn access_point_security_preserves_connection_semantics() {
        assert_eq!(ap_security(0, 0, 0).as_deref(), Some(""));
        assert_eq!(ap_security(1, 0, 0).as_deref(), Some("WEP"));
        assert_eq!(ap_security(1, 0, 0x100).as_deref(), Some("WPA2"));
        assert_eq!(ap_security(1, 0, 0x500).as_deref(), Some("WPA2 WPA3"));
        assert_eq!(ap_security(1, 0, 0x800).as_deref(), Some("OWE"));
        assert_eq!(ap_security(1, 0, 0x200).as_deref(), Some("WPA2 802.1X"));
        assert_eq!(ap_security(1, 0, 0x8000), None);
    }

    #[test]
    fn tray_matches_real_object_namespaces_and_relevant_properties() {
        assert_eq!(path_service("/org/bluez/hci0"), Some(Service::Bluetooth));
        assert_eq!(
            path_service("/org/freedesktop/NetworkManager"),
            Some(Service::Network)
        );
        assert_eq!(path_service("/org/freedesktop/NetworkManagerOther"), None);
        assert!(
            watched_properties("org.freedesktop.NetworkManager.AccessPoint").contains(&"Strength")
        );
        assert!(
            !watched_properties("org.freedesktop.NetworkManager.AccessPoint").contains(&"LastSeen")
        );
        assert!(!watched_properties("org.bluez.Device1").contains(&"RSSI"));
    }

    #[test]
    fn nmcli_terse_output_preserves_escaped_delimiters() {
        assert_eq!(
            fields(r"*:10\:20\:30\:40\:50\:60:Гости\: этаж\\2:91:WPA2"),
            ["*", "10:20:30:40:50:60", "Гости: этаж\\2", "91", "WPA2"]
        );
    }
}
