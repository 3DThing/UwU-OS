mod popup;
use crate::system::tray::cooling::FanView;
use uwu_cooling::Profile;

pub use popup::Popup;

use chrono::{Datelike, Local, NaiveDate};
use smithay::{
    input::keyboard::Layout,
    utils::{Logical, Point, Rectangle, Size},
};

use crate::system::tray::{AccessPoint, Operation, PairingPrompt, Service, Status, Update};

const WIDTH: i32 = 330;
const TITLE: i32 = 50;
const ROW: i32 = 35;
const PAD: i32 = 12;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Item {
    Layout,
    Network,
    Bluetooth,
    Sound,
    Power,
    Calendar,
    Cooling,
    Application(u64),
}

impl Item {
    pub const ALL: [Self; 6] = [
        Self::Layout,
        Self::Network,
        Self::Bluetooth,
        Self::Sound,
        Self::Power,
        Self::Calendar,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::Layout => "Раскладка клавиатуры",
            Self::Network => "Wi-Fi",
            Self::Bluetooth => "Bluetooth",
            Self::Sound => "Звук",
            Self::Power => "Батарея",
            Self::Calendar => "Календарь",
            Self::Cooling => "Охлаждение",
            Self::Application(_) => "Приложение",
        }
    }

    pub fn service(self) -> Option<Service> {
        match self {
            Self::Network => Some(Service::Network),
            Self::Bluetooth => Some(Service::Bluetooth),
            Self::Sound => Some(Service::Sound),
            Self::Power => Some(Service::Power),
            Self::Cooling => Some(Service::Cooling),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Activate {
    Layout(Layout),
    Wifi,
    Scan,
    AccessPoint(usize),
    NetworkEditor,
    Submit,
    Cancel,
    Radio,
    Discovery,
    Device(usize),
    PairReply(bool),
    AppMenu(i32, bool),
    Volume,
    Mute,
    Output(usize),
    Profile(Mode),
    BatteryPercent,
    FanMode(usize, Profile),
    FanSlider(usize),
}

struct Row {
    label: String,
    detail: String,
    action: Option<Activate>,
}

impl Row {
    fn new(label: impl Into<String>, detail: impl Into<String>, action: Option<Activate>) -> Self {
        Self {
            label: label.into(),
            detail: detail.into(),
            action,
        }
    }
}

pub enum Effect {
    None,
    Layout(Layout),
    AppMenu(u64, i32, bool),
    NetworkEditor,
    System(Operation),
}

#[derive(PartialEq, Eq)]
struct Indicators {
    wired: bool,
    wifi: Option<u8>,
    bluetooth_powered: bool,
    bluetooth_connected: bool,
    audible: bool,
    battery: Option<(u32, bool)>,
}

use uwu_preferences::power::Mode;
pub struct Tray {
    pub power_mode: Mode,
    pub battery_percent: bool,
    power_report: String,
    pub open: Option<Item>,
    pub status: Status,
    layouts: Vec<(Layout, String, String)>,
    active_layout: Layout,
    rows: Vec<Row>,
    pub focused: Option<usize>,
    offset: usize,
    pub revision: u64,
    pub indicator_revision: u64,
    pub month: NaiveDate,
    today: NaiveDate,
    password: Option<(AccessPoint, String)>,
    pairing: Option<(PairingPrompt, String)>,
    fans: Option<Vec<FanView>>,
    preview: Option<(usize, u32)>,
    pending: [bool; 5],
    notices: [Option<String>; 5],
    owns_discovery: Option<String>,
    detail_epoch: Option<u64>,
    app_menu: Option<(String, Vec<crate::system::indicators::MenuEntry>)>,
    app_history: Vec<i32>,
}

impl Default for Tray {
    fn default() -> Self {
        let today = Local::now().date_naive();
        Self {
            power_mode: Mode::default(),
            battery_percent: false,
            power_report: String::new(),
            open: None,
            status: Status::default(),
            layouts: Vec::new(),
            active_layout: Layout::default(),
            rows: Vec::new(),
            focused: None,
            offset: 0,
            revision: 0,
            indicator_revision: 0,
            month: today.with_day(1).unwrap(),
            today,
            password: None,
            pairing: None,
            fans: None,
            preview: None,
            pending: [false; 5],
            notices: Default::default(),
            owns_discovery: None,
            detail_epoch: None,
            app_menu: None,
            app_history: Vec::new(),
        }
    }
}

impl Tray {
    pub fn power_settings(&mut self, mode: Mode, percent: bool) {
        if (self.power_mode, self.battery_percent) != (mode, percent) {
            self.power_mode = mode;
            self.battery_percent = percent;
            self.indicator_revision += 1;
            if self.open == Some(Item::Power) {
                self.rebuild();
            }
        }
    }
    pub fn power_report(&mut self, text: String) {
        self.power_report = text;
        if self.open == Some(Item::Power) {
            self.rebuild();
        }
    }

    pub fn set_layouts(&mut self, layouts: Vec<(Layout, String, String)>, active: Layout) {
        self.layouts = layouts;
        self.active_layout = active;
        self.indicator_revision += 1;
        if self.open == Some(Item::Layout) {
            self.rebuild();
        }
    }

    pub fn set_active_layout(&mut self, active: Layout) -> bool {
        if self.active_layout == active {
            return false;
        }
        self.active_layout = active;
        self.indicator_revision += 1;
        if self.open == Some(Item::Layout) {
            self.rebuild();
        }
        true
    }

    pub fn layout_code(&self) -> &str {
        self.layouts
            .iter()
            .find(|(index, _, _)| *index == self.active_layout)
            .map_or("—", |(_, _, code)| code)
    }

    pub fn toggle(&mut self, item: Item) -> Option<Operation> {
        let same = self.open == Some(item);
        let cleanup = self.close();
        if !same {
            self.open = Some(item);
            self.month = self.today.with_day(1).unwrap();
            self.rebuild();
        }
        cleanup
    }

    pub fn close(&mut self) -> Option<Operation> {
        let closed = self.open.take()?;
        self.detail_epoch = None;
        self.fans = None;
        self.preview = None;
        match closed {
            Item::Network => {
                self.status.network.points = Vec::new();
                self.status.network.details_epoch = None;
            }
            Item::Bluetooth => {
                self.status.bluetooth.devices = Vec::new();
                self.status.bluetooth.details_epoch = None;
            }
            _ => {}
        }
        self.rows = Vec::new();
        self.app_menu = None;
        self.app_history.clear();
        self.focused = None;
        self.offset = 0;
        self.password = None;
        self.reply_to_pairing(false);
        self.revision += 1;
        self.owns_discovery
            .take()
            .map(|path| Operation::Discover(path, false))
    }

    pub fn set_detail_epoch(&mut self, epoch: Option<u64>) {
        self.detail_epoch = epoch;
    }

    pub fn app_menu(
        &mut self,
        id: u64,
        parent: i32,
        title: String,
        entries: Vec<crate::system::indicators::MenuEntry>,
    ) {
        self.open = Some(Item::Application(id));
        if self.app_history.last() != Some(&parent) {
            self.app_history.push(parent);
        }
        self.app_menu = Some((title, entries));
        self.focused = None;
        self.offset = 0;
        self.rebuild();
    }

    fn app_title(&self) -> Option<&str> {
        self.app_menu.as_ref().map(|(title, _)| title.as_str())
    }

    pub fn refresh_date(&mut self) {
        let now = Local::now().date_naive();
        if now != self.today {
            if self.month == self.today.with_day(1).unwrap() {
                self.month = now.with_day(1).unwrap();
            }
            self.today = now;
            self.revision += 1;
        }
    }

    fn indicators(&self) -> Indicators {
        let network = &self.status.network;
        let signal = network.active_signal.map(|signal| match signal {
            0 => 0,
            1..=34 => 1,
            35..=69 => 2,
            _ => 3,
        });
        let bluetooth = &self.status.bluetooth;
        let audible = self
            .status
            .sound
            .current()
            .is_some_and(|sink| !sink.muted && sink.volume > 0);
        let battery = self.status.power.battery.as_ref().map(|battery| {
            (
                if self.battery_percent {
                    battery.percentage
                } else {
                    battery.percentage * 18 / 100
                },
                battery.state == 1,
            )
        });
        Indicators {
            wired: network.wired,
            wifi: signal,
            bluetooth_powered: bluetooth.powered,
            bluetooth_connected: bluetooth.connected,
            audible,
            battery,
        }
    }

    pub fn update(&mut self, update: Update) -> bool {
        let before = self.indicators();
        let (service, changed) = match update {
            Update::Network(mut value) => {
                if self.open != Some(Item::Network) || value.details_epoch != self.detail_epoch {
                    value.points = Vec::new();
                    value.details_epoch = None;
                }
                (Service::Network, replace(&mut self.status.network, value))
            }
            Update::Bluetooth(mut value) => {
                if self.open != Some(Item::Bluetooth) || value.details_epoch != self.detail_epoch {
                    value.devices = Vec::new();
                    value.details_epoch = None;
                }
                (
                    Service::Bluetooth,
                    replace(&mut self.status.bluetooth, value),
                )
            }
            Update::Sound(value) => (Service::Sound, replace(&mut self.status.sound, value)),
            Update::Cooling(epoch, fans) => {
                if self.open != Some(Item::Cooling) || self.detail_epoch != Some(epoch) {
                    return false;
                }
                if self.preview.is_some()
                    && self.fans.as_ref().is_some_and(|old| {
                        old.len() == fans.len()
                            && old.iter().zip(&fans).all(|(a, b)| {
                                a.id == b.id
                                    && a.profile == b.profile
                                    && a.min == b.min
                                    && a.max == b.max
                            })
                    })
                {
                    return false;
                }
                self.preview = None;
                self.fans = Some(fans);
                (Service::Cooling, true)
            }
            Update::PowerSourceChanged => return false,
            Update::Power(value) => (Service::Power, replace(&mut self.status.power, value)),
            Update::Pairing(prompt) => {
                self.reply_to_pairing(false);
                if self.open == Some(Item::Bluetooth) {
                    self.pairing = prompt.map(|prompt| (prompt, String::new()));
                    self.focused = None;
                    self.offset = 0;
                    self.rebuild();
                    return true;
                }
                if let Some(prompt) = prompt {
                    prompt.respond(None);
                }
                return false;
            }
            Update::Done(service, result) => {
                if service == Service::Bluetooth {
                    self.reply_to_pairing(false);
                    if !self.status.bluetooth.discovering {
                        self.owns_discovery = None;
                    }
                }
                self.pending[service as usize] = false;
                self.notices[service as usize] = result.err();
                (service, true)
            }
        };
        if !changed {
            return false;
        }
        let visible = before != self.indicators();
        self.indicator_revision += u64::from(visible);
        let popup = self.open.and_then(Item::service) == Some(service);
        if popup {
            self.rebuild();
        }
        visible || popup
    }

    pub fn begin(&mut self, service: Service) -> bool {
        if self.pending[service as usize] {
            return false;
        }
        self.pending[service as usize] = true;
        self.notices[service as usize] = None;
        self.rebuild();
        true
    }

    pub fn month_by(&mut self, delta: i32) {
        let month = if delta < 0 {
            self.month.checked_sub_months(chrono::Months::new(1))
        } else {
            self.month.checked_add_months(chrono::Months::new(1))
        };
        if let Some(month) = month {
            self.month = month;
            self.revision += 1;
        }
    }

    pub fn password_open(&self) -> bool {
        self.password.is_some()
            || self
                .pairing
                .as_ref()
                .is_some_and(|(prompt, _)| prompt.input.is_some())
    }

    pub fn password_key(&mut self, character: Option<char>) {
        let entry = if let Some((_, password)) = &mut self.password {
            Some((password, 64))
        } else {
            self.pairing
                .as_mut()
                .and_then(|(prompt, pin)| Some((pin, prompt.input?)))
        };
        if let Some((secret, max)) = entry {
            match character {
                Some(character) if secret.len() + character.len_utf8() <= max => {
                    secret.push(character)
                }
                None => {
                    secret.pop();
                }
                _ => {}
            }
            self.rebuild();
        }
    }

    pub fn cancel_password(&mut self) {
        self.password = None;
        self.reply_to_pairing(false);
        self.focused = None;
        self.rebuild();
    }

    fn reply_to_pairing(&mut self, accept: bool) {
        if let Some((prompt, entry)) = self.pairing.take() {
            prompt.respond(accept.then_some(entry));
        }
    }

    pub fn activate(&mut self, index: usize, volume: Option<u32>) -> Effect {
        let Some(action) = self.rows.get(index).and_then(|row| row.action) else {
            return Effect::None;
        };
        if let Activate::PairReply(accept) = action {
            self.reply_to_pairing(accept);
            self.focused = None;
            self.rebuild();
            return Effect::None;
        }
        if self
            .open
            .and_then(Item::service)
            .is_some_and(|service| self.pending[service as usize])
        {
            return Effect::None;
        }
        Effect::System(match action {
            Activate::Layout(layout) => return Effect::Layout(layout),
            Activate::Wifi => Operation::Wifi(self.status.network.wifi == Some(false)),
            Activate::Scan => Operation::Scan,
            Activate::AccessPoint(index) => {
                let Some(point) = self.status.network.points.get(index) else {
                    return Effect::None;
                };
                if uwu_network::security(&point.security) == uwu_network::Security::Enterprise {
                    return Effect::System(Operation::ConnectEnterprise(point.clone()));
                }
                if uwu_network::security(&point.security) == uwu_network::Security::Unsupported {
                    return Effect::NetworkEditor;
                }
                if uwu_network::security(&point.security) == uwu_network::Security::Personal {
                    self.password = Some((point.clone(), String::new()));
                    self.offset = 0;
                    self.focused = None;
                    self.rebuild();
                    return Effect::None;
                }
                Operation::ConnectWifi(point.bssid.clone(), None)
            }
            Activate::NetworkEditor => return Effect::NetworkEditor,
            Activate::Submit => {
                let Some((point, secret)) = self.password.take() else {
                    return Effect::None;
                };
                Operation::ConnectWifi(point.bssid, (!secret.is_empty()).then_some(secret))
            }
            Activate::Cancel => {
                self.cancel_password();
                return Effect::None;
            }
            Activate::Radio => {
                let Some(path) = self.status.bluetooth.adapter.clone() else {
                    return Effect::None;
                };
                Operation::Radio(path, !self.status.bluetooth.powered)
            }
            Activate::Discovery => {
                let Some(path) = self.status.bluetooth.adapter.clone() else {
                    return Effect::None;
                };
                let enable = self.owns_discovery.is_none();
                self.owns_discovery = enable.then(|| path.clone());
                Operation::Discover(path, enable)
            }
            Activate::Device(index) => {
                let Some(device) = self.status.bluetooth.devices.get(index) else {
                    return Effect::None;
                };
                Operation::Device(device.clone())
            }
            Activate::AppMenu(entry, submenu) => {
                if let Some(Item::Application(id)) = self.open {
                    if submenu
                        && self.app_history.len() > 1
                        && self.app_history.iter().rev().nth(1) == Some(&entry)
                    {
                        self.app_history.pop();
                    }
                    return Effect::AppMenu(id, entry, submenu);
                }
                return Effect::None;
            }
            Activate::PairReply(_) => unreachable!(),
            Activate::FanMode(i, profile) => {
                let Some(fan) = self.fans.as_ref().and_then(|fans| fans.get(i)) else {
                    return Effect::None;
                };
                Operation::Cooling(fan.id.clone(), profile)
            }
            Activate::FanSlider(i) => {
                let (Some(level), Some(fan)) =
                    (volume, self.fans.as_ref().and_then(|fans| fans.get(i)))
                else {
                    return Effect::None;
                };
                Operation::Cooling(fan.id.clone(), Profile::Manual(fan.target(level)))
            }
            Activate::Volume => {
                let Some(volume) = volume else {
                    return Effect::None;
                };
                Operation::Volume(volume)
            }
            Activate::Mute => Operation::Mute,
            Activate::Output(index) => {
                let Some(sink) = self.status.sound.sinks.get(index) else {
                    return Effect::None;
                };
                Operation::Output(sink.id.clone())
            }
            Activate::Profile(mode) => Operation::Profile(mode),
            Activate::BatteryPercent => Operation::BatteryPercent(!self.battery_percent),
        })
    }

    pub fn submit(&mut self) -> Effect {
        self.rows
            .iter()
            .position(|row| {
                matches!(
                    row.action,
                    Some(Activate::Submit | Activate::PairReply(true))
                )
            })
            .map_or(Effect::None, |index| self.activate(index, None))
    }

    pub fn set_volume(&self, delta: i32) -> Effect {
        self.status.sound.current().map_or(Effect::None, |sink| {
            Effect::System(Operation::Volume(
                sink.volume.saturating_add_signed(delta).min(100),
            ))
        })
    }

    pub fn move_focus(&mut self, delta: i32, available: usize) {
        let candidates: Vec<_> = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| row.action.map(|_| index))
            .collect();
        if candidates.is_empty() {
            return;
        }
        let current = self
            .focused
            .and_then(|focus| candidates.iter().position(|index| *index == focus));
        let next = current.map_or(if delta < 0 { candidates.len() - 1 } else { 0 }, |index| {
            (index as i32 + delta).rem_euclid(candidates.len() as i32) as usize
        });
        let index = candidates[next];
        self.focused = Some(index);
        let offset = self.visible_offset(available);
        let next_offset = if index < offset {
            index
        } else if index >= offset + available {
            index.saturating_sub(available.saturating_sub(1))
        } else {
            offset
        };
        if self.offset != next_offset {
            self.offset = next_offset;
            self.revision += 1;
        }
    }

    pub fn scroll(&mut self, step: i32, available: usize) -> bool {
        let offset = self
            .visible_offset(available)
            .saturating_add_signed(step as isize)
            .min(self.rows.len().saturating_sub(available));
        if offset == self.offset {
            return false;
        }
        self.offset = offset;
        self.focused = None;
        self.revision += 1;
        true
    }

    fn visible_offset(&self, available: usize) -> usize {
        self.offset.min(self.rows.len().saturating_sub(available))
    }

    fn rebuild(&mut self) {
        let Some(open) = self.open else { return };
        let mut rows = Vec::new();
        let mut row =
            |label: &str, detail: &str, action| rows.push(Row::new(label, detail, action));
        match open {
            Item::Layout => {
                for (id, name, code) in &self.layouts {
                    row(
                        name,
                        &format!(
                            "{code}{}",
                            if *id == self.active_layout {
                                "  ✓"
                            } else {
                                ""
                            }
                        ),
                        Some(Activate::Layout(*id)),
                    );
                }
            }
            Item::Network => {
                let network = &self.status.network;
                if let Some((point, secret)) = &self.password {
                    row(&point.name, "Защищённая сеть", None);
                    row("Пароль", &"•".repeat(secret.chars().count().min(20)), None);
                    row("Подключиться", "", Some(Activate::Submit));
                    row("Отмена", "", Some(Activate::Cancel));
                } else {
                    if network.wired {
                        row("Ethernet", "Подключено", None);
                    }
                    match network.wifi {
                        Some(enabled) => {
                            row("Беспроводная сеть", on_off(enabled), Some(Activate::Wifi))
                        }
                        None => row("Wi-Fi недоступен", "", None),
                    }
                    if network.wifi == Some(true) {
                        row("Доступные сети", "Обновить ↻", Some(Activate::Scan));
                        row("Редактор сетей", "802.1X", Some(Activate::NetworkEditor));
                        if network.details_epoch.is_none() {
                            row("Получение списка сетей…", "", None);
                        } else if network.points.is_empty() {
                            row("Сети не найдены", "", None);
                        }
                        for (index, point) in network.points.iter().enumerate() {
                            let detail = if point.active {
                                "Подключено ✓".into()
                            } else if point.security.is_empty() || point.security == "--" {
                                format!("{}%", point.signal)
                            } else {
                                format!("{}% · защищена", point.signal)
                            };
                            row(
                                &point.name,
                                &detail,
                                (!point.active).then_some(Activate::AccessPoint(index)),
                            );
                        }
                    }
                }
            }
            Item::Bluetooth => {
                let bluetooth = &self.status.bluetooth;
                if let Some((prompt, entry)) = &self.pairing {
                    row(&prompt.name, "", None);
                    row(&prompt.message, "", None);
                    if let Some(code) = &prompt.code {
                        row("Код сопряжения", code, None);
                    }
                    if prompt.input.is_some() {
                        row("Код устройства", entry, None);
                    }
                    if prompt.can_accept() {
                        row("Подтвердить", "", Some(Activate::PairReply(true)));
                        row("Отмена", "", Some(Activate::PairReply(false)));
                    }
                } else if bluetooth.adapter.is_none() {
                    row("Адаптер Bluetooth недоступен", "", None);
                } else {
                    row(
                        "Bluetooth",
                        on_off(bluetooth.powered),
                        Some(Activate::Radio),
                    );
                    if bluetooth.powered {
                        let discovering = self.owns_discovery.is_some();
                        row(
                            "Добавить устройство",
                            if discovering {
                                "Остановить поиск"
                            } else {
                                "Поиск ›"
                            },
                            Some(Activate::Discovery),
                        );
                        if bluetooth.details_epoch.is_none() {
                            row("Получение списка устройств…", "", None);
                        }
                        for (index, device) in bluetooth.devices.iter().enumerate() {
                            if device.paired || discovering {
                                let detail = if device.connected {
                                    "Подключено"
                                } else if device.paired {
                                    "Сопряжено"
                                } else {
                                    "Сопрячь ›"
                                };
                                row(&device.name, detail, Some(Activate::Device(index)));
                            }
                        }
                    }
                }
            }
            Item::Sound => {
                let sound = &self.status.sound;
                if let Some(sink) = sound.current() {
                    row(
                        "Громкость",
                        &format!("{}%", sink.volume),
                        Some(Activate::Volume),
                    );
                    row(
                        if sink.muted {
                            "Включить звук"
                        } else {
                            "Выключить звук"
                        },
                        "",
                        Some(Activate::Mute),
                    );
                    row("Устройство вывода", "", None);
                    for (index, output) in sound.sinks.iter().enumerate() {
                        row(
                            &output.name,
                            if output.id == sink.id { "✓" } else { "" },
                            Some(Activate::Output(index)),
                        );
                    }
                } else {
                    row("Устройство вывода недоступно", "", None);
                }
            }
            Item::Cooling => match self.fans.as_deref() {
                None => row("Чтение датчиков…", "", None),
                Some([]) => row("Контроллер временно недоступен", "", None),
                Some(fans) => {
                    for (i, fan) in fans.iter().enumerate() {
                        row(&fan.label, "", None);
                        row(
                            &format!("{} °C", fan.temperature),
                            &format!("{} об/мин", fan.rpm),
                            None,
                        );
                        let manual = if fan.pwm {
                            fan.target(50)
                        } else {
                            fan.rpm.clamp(fan.min, fan.max)
                        };
                        let active = matches!(fan.profile, Profile::Manual(_));
                        row(
                            "Стандартный",
                            if fan.profile == Profile::Standard {
                                "✓"
                            } else {
                                ""
                            },
                            Some(Activate::FanMode(i, Profile::Standard)),
                        );
                        row(
                            "По графику",
                            if matches!(fan.profile, Profile::Curve(_)) {
                                "✓"
                            } else {
                                ""
                            },
                            Some(Activate::FanMode(i, Profile::Curve(fan.curve))),
                        );
                        row(
                            "Ручной",
                            if active { "✓" } else { "" },
                            (!active).then_some(Activate::FanMode(i, Profile::Manual(manual))),
                        );
                        if active {
                            let level = self.fan_level(i);
                            let value = match fan.profile {
                                Profile::Manual(v)
                                    if self.preview.is_none_or(|(index, _)| i != index) =>
                                {
                                    v
                                }
                                _ => fan.target(level),
                            };
                            row(
                                if fan.pwm {
                                    "Мощность"
                                } else {
                                    "Об/мин"
                                },
                                &format!("{value}{}", if fan.pwm { "%" } else { "" }),
                                Some(Activate::FanSlider(i)),
                            );
                        }
                    }
                }
            },
            Item::Power => {
                row("Режим питания", "", None);
                for mode in Mode::ALL {
                    row(
                        mode.title(),
                        if mode == self.power_mode { "✓" } else { "" },
                        Some(Activate::Profile(mode)),
                    );
                }
                row(
                    "Процент рядом",
                    if self.battery_percent {
                        "Вкл."
                    } else {
                        "Выкл."
                    },
                    Some(Activate::BatteryPercent),
                );
                let power = &self.status.power;
                if let Some(battery) = &power.battery {
                    let state = match battery.state {
                        1 => "Заряжается",
                        2 => "Разряжается",
                        3 => "Разряжена",
                        4 => "Заряжена",
                        5 => "Ожидает зарядки",
                        6 => "Ожидает разрядки",
                        _ => "Состояние неизвестно",
                    };
                    row("Заряд батареи", &format!("{}%", battery.percentage), None);
                    row("Состояние аккумулятора", state, None);
                    if battery.seconds > 0 {
                        let minutes = (battery.seconds + 59) / 60;
                        row(
                            if battery.state == 1 {
                                "До окончания зарядки"
                            } else {
                                "Осталось"
                            },
                            &format!("{} ч {} мин", minutes / 60, minutes % 60),
                            None,
                        );
                    }
                    if let Some(health) = battery.health {
                        row(
                            "Ресурс аккумулятора",
                            &format!("{health}% от исходной"),
                            None,
                        );
                    }
                    if let Some(draw) = battery.draw_tenths {
                        row(
                            if battery.state == 1 {
                                "Мощность зарядки"
                            } else {
                                "Потребление сейчас"
                            },
                            &format!("{},{} Вт", draw / 10, draw % 10),
                            None,
                        );
                    }
                } else {
                    row(
                        if power.available {
                            "Батарея отсутствует"
                        } else {
                            "Данные о батарее недоступны"
                        },
                        "",
                        None,
                    );
                }
                for detail in self.power_report.split("  ·  ").filter(|s| !s.is_empty()) {
                    row(detail, "", None);
                }
            }
            Item::Application(_) => {
                if self.app_history.len() > 1 {
                    row(
                        "‹ Назад",
                        "",
                        self.app_history
                            .iter()
                            .rev()
                            .nth(1)
                            .map(|id| Activate::AppMenu(*id, true)),
                    );
                }
                if let Some((_, entries)) = &self.app_menu {
                    for entry in entries {
                        row(
                            &entry.label,
                            if entry.submenu { "›" } else { "" },
                            entry
                                .enabled
                                .then_some(Activate::AppMenu(entry.id, entry.submenu)),
                        );
                    }
                    if entries.is_empty() {
                        row("Меню пусто", "", None);
                    }
                }
            }
            Item::Calendar => {}
        }
        self.focused = self.focused.filter(|&index| {
            self.rows
                .get(index)
                .zip(rows.get(index))
                .is_some_and(|(previous, next)| {
                    next.action.is_some()
                        && previous.label == next.label
                        && previous.action == next.action
                })
        });
        self.rows = rows;
        self.revision += 1;
    }

    pub fn rect(
        &self,
        bar: Rectangle<i32, Logical>,
        size: Size<i32, Logical>,
    ) -> Rectangle<i32, Logical> {
        let width = WIDTH.min(size.w);
        let x = (bar.loc.x + bar.size.w - width).clamp(0, size.w - width);
        let above = (bar.loc.y - 16).max(0);
        let below = (size.h - bar.loc.y - bar.size.h - 16).max(0);
        let down = below >= above;
        let desired = if self.open == Some(Item::Calendar) {
            358
        } else {
            TITLE + ROW * self.rows.len().min(9) as i32 + 31
        };
        let height = (if down { below } else { above }).min(desired);
        let y = if down {
            bar.loc.y + bar.size.h + 8
        } else {
            bar.loc.y - height - 8
        };
        Rectangle::new((x, y).into(), (width, height).into())
    }

    pub fn available(&self, rect: Rectangle<i32, Logical>) -> usize {
        ((rect.size.h - TITLE - 31).max(0) / ROW) as usize
    }

    pub fn hit(
        &self,
        local: Point<f64, Logical>,
        rect: Rectangle<i32, Logical>,
    ) -> Option<super::Action> {
        use super::Action;
        if self.open == Some(Item::Calendar) {
            if (53.0..91.0).contains(&local.y) && local.x >= f64::from(rect.size.w - 88) {
                return Some(Action::TrayMonth(
                    if local.x < f64::from(rect.size.w - 48) {
                        -1
                    } else {
                        1
                    },
                ));
            }
            return None;
        }
        let available = self.available(rect);
        let slot = (local.y as i32 - TITLE).div_euclid(ROW);
        if (0..available as i32).contains(&slot)
            && local.x >= f64::from(PAD)
            && local.x < f64::from(rect.size.w - PAD)
        {
            let index = self.visible_offset(available) + slot as usize;
            return self
                .rows
                .get(index)
                .and_then(|row| row.action)
                .map(|_| Action::TrayRow(index));
        }
        if local.y >= f64::from(rect.size.h - 30) && local.x >= f64::from(rect.size.w - 72) {
            let offset = self.visible_offset(available);
            if local.x < f64::from(rect.size.w - 40) {
                return (offset > 0).then_some(Action::TrayScroll(-1));
            }
            return (offset + available < self.rows.len()).then_some(Action::TrayScroll(1));
        }
        None
    }

    pub fn adjust_fan(&mut self, delta: i32) -> Effect {
        let Some(index) = self.focused else {
            return Effect::None;
        };
        let Some(Activate::FanSlider(i)) = self.rows.get(index).and_then(|r| r.action) else {
            return Effect::None;
        };
        let level = self.fan_level(i).saturating_add_signed(delta).min(100);
        self.activate(index, Some(level))
    }
    fn fan_level(&self, i: usize) -> u32 {
        self.preview.filter(|(fan, _)| *fan == i).map_or_else(
            || self.fans.as_ref().unwrap()[i].level(),
            |(_, value)| value,
        )
    }
    pub fn preview_fan(&mut self, index: usize, x: f64, width: i32) -> bool {
        let Some(Activate::FanSlider(i)) = self.rows.get(index).and_then(|r| r.action) else {
            return false;
        };
        let Some(level) = self.slider_value(index, x, width) else {
            return false;
        };
        if self.pending[Service::Cooling as usize] || self.preview == Some((i, level)) {
            return false;
        }
        self.preview = Some((i, level));
        let fan = &self.fans.as_ref().unwrap()[i];
        self.rows[index].detail =
            format!("{}{}", fan.target(level), if fan.pwm { "%" } else { "" });
        self.revision += 1;
        true
    }
    pub fn end_preview(&mut self) {
        if self.preview.take().is_some() {
            self.rebuild();
        }
    }
    pub fn slider_value(&self, index: usize, x: f64, width: i32) -> Option<u32> {
        matches!(
            self.rows.get(index)?.action,
            Some(Activate::Volume | Activate::FanSlider(_))
        )
        .then(|| {
            ((x - 110.0) * 100.0 / f64::from((width - 166).max(1)))
                .round()
                .clamp(0.0, 100.0) as u32
        })
    }
}

fn on_off(enabled: bool) -> &'static str {
    if enabled {
        "Включено"
    } else {
        "Выключено"
    }
}

fn replace<T: PartialEq>(current: &mut T, value: T) -> bool {
    if *current == value {
        return false;
    }
    *current = value;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::tray::{Network, Sink, Sound};

    #[test]
    fn cooling_actions_use_live_device_and_expire_on_close() {
        let mut tray = Tray::default();
        tray.toggle(Item::Cooling);
        tray.set_detail_epoch(Some(8));
        let fan = FanView {
            id: "3_1_22".into(),
            label: "GPU".into(),
            profile: Profile::Manual(60),
            curve: [35, 40, 55, 65, 90, 100],
            min: 35,
            max: 100,
            temperature: 52,
            rpm: 1270,
            pwm: true,
        };
        assert!(!tray.update(Update::Cooling(7, vec![fan.clone()])));
        assert!(tray.update(Update::Cooling(8, vec![fan.clone()])));
        let slider = tray
            .rows
            .iter()
            .position(|row| row.action == Some(Activate::FanSlider(0)))
            .unwrap();
        assert_eq!(tray.slider_value(slider, 110., 330), Some(0));
        assert_eq!(tray.slider_value(slider, 274., 330), Some(100));
        tray.focused = Some(slider);
        assert!(matches!(
            tray.adjust_fan(5),
            Effect::System(Operation::Cooling(_, Profile::Manual(63)))
        ));
        assert!(tray.preview_fan(slider, 192., 330));
        assert_eq!(tray.rows[slider].detail, "68%");
        assert_eq!(tray.fans.as_ref().unwrap()[0].profile, Profile::Manual(60));
        tray.end_preview();
        assert!(
            matches!(tray.activate(slider,Some(0)),Effect::System(Operation::Cooling(id,Profile::Manual(35))) if id==fan.id)
        );
        assert!(matches!(
            tray.activate(slider, Some(100)),
            Effect::System(Operation::Cooling(_, Profile::Manual(100)))
        ));
        assert!(
            matches!(tray.activate(3,None),Effect::System(Operation::Cooling(_,Profile::Curve(p))) if p==fan.curve)
        );
        assert!(matches!(
            tray.activate(2, None),
            Effect::System(Operation::Cooling(_, Profile::Standard))
        ));
        assert!(tray.close().is_none());
        assert!(tray.fans.is_none());
        assert!(!tray.update(Update::Cooling(8, vec![fan])));
        assert!(tray.rows.is_empty());
    }
    #[test]
    fn power_controls_available_without_battery_or_daemon() {
        let mut tray = Tray::default();
        tray.toggle(Item::Power);
        for mode in Mode::ALL {
            let i = tray
                .rows
                .iter()
                .position(|row| row.action == Some(Activate::Profile(mode)))
                .unwrap();
            assert!(
                matches!(tray.activate(i,None),Effect::System(Operation::Profile(selected)) if selected==mode)
            );
            tray.power_settings(mode, true);
            assert_eq!(tray.rows[i].detail, "✓");
        }
        let i = tray
            .rows
            .iter()
            .position(|row| row.action == Some(Activate::BatteryPercent))
            .unwrap();
        assert!(matches!(
            tray.activate(i, None),
            Effect::System(Operation::BatteryPercent(false))
        ));
    }
    #[test]
    fn sink_volume_only_redraws_when_visible() {
        let mut tray = Tray::default();
        let sound = |volume| {
            Update::Sound(Sound {
                output: Some("main".into()),
                sinks: vec![Sink {
                    id: "main".into(),
                    name: "Output".into(),
                    volume,
                    muted: false,
                }],
            })
        };
        assert!(tray.update(sound(20)));
        assert!(!tray.update(sound(25)));
        tray.toggle(Item::Sound);
        assert!(tray.update(sound(35)));
    }

    #[test]
    fn wifi_list_updates_do_not_draw_the_closed_popup() {
        let mut tray = Tray::default();
        let network = |signal, active: bool| {
            Update::Network(Network {
                wifi: Some(true),
                wired: false,
                active_signal: active.then_some(signal),
                details_epoch: Some(1),
                points: vec![AccessPoint {
                    bssid: "00:00:00:00:00:00".into(),
                    name: "Test".into(),
                    signal,
                    security: "WPA2".into(),
                    active,
                }],
            })
        };
        assert!(!tray.update(network(80, false)));
        assert!(tray.update(network(80, true)));
        assert!(!tray.update(network(82, true)));
        assert!(tray.status.network.points.is_empty());
        tray.toggle(Item::Network);
        tray.set_detail_epoch(Some(1));
        assert!(tray.update(network(83, true)));
        assert_eq!(tray.status.network.points.len(), 1);
        tray.close();
        assert!(tray.status.network.points.is_empty());
        assert_eq!(tray.status.network.active_signal, Some(83));
        tray.toggle(Item::Network);
        tray.set_detail_epoch(Some(2));
        tray.update(network(84, true));
        assert!(
            tray.status.network.points.is_empty(),
            "old popup epoch must not restore its list"
        );
        assert_eq!(tray.status.network.active_signal, Some(84));
    }

    #[test]
    fn bluetooth_indicator_does_not_depend_on_the_device_list() {
        use crate::system::tray::{Bluetooth, BluetoothDevice};
        let mut tray = Tray::default();
        let detailed = || {
            Update::Bluetooth(Bluetooth {
                adapter: Some("/org/bluez/hci0".into()),
                powered: true,
                discovering: false,
                connected: true,
                details_epoch: Some(3),
                devices: vec![BluetoothDevice {
                    path: "/org/bluez/hci0/dev_00_00_00_00_00_00".into(),
                    name: "Headphones".into(),
                    connected: true,
                    paired: true,
                }],
            })
        };
        assert!(tray.update(detailed()));
        assert!(tray.status.bluetooth.devices.is_empty());
        assert!(tray.status.bluetooth.connected);
        tray.toggle(Item::Bluetooth);
        tray.set_detail_epoch(Some(3));
        assert!(tray.update(detailed()));
        assert_eq!(tray.status.bluetooth.devices.len(), 1);
        tray.close();
        assert!(tray.status.bluetooth.devices.is_empty());
        assert!(tray.status.bluetooth.connected);
    }

    #[test]
    fn calendar_navigation_keeps_the_first_day_across_years() {
        let mut tray = Tray {
            month: NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
            ..Default::default()
        };
        tray.month_by(1);
        assert_eq!(tray.month, NaiveDate::from_ymd_opt(2027, 1, 1).unwrap());
        tray.month_by(-1);
        assert_eq!(tray.month, NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
    }
}
