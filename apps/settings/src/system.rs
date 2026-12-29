use std::{collections::HashMap, ffi::OsStr, io, path::Path};

use gtk::glib;
use serde::Deserialize;

use crate::design::{Id, Result, State};

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Endpoint {
    Output,
    Input,
}

impl Endpoint {
    fn target(self) -> &'static str {
        match self {
            Self::Output => "@DEFAULT_SINK@",
            Self::Input => "@DEFAULT_SOURCE@",
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Self::Output => "sink",
            Self::Input => "source",
        }
    }
}

#[derive(Clone, Deserialize)]
#[serde(tag = "field", content = "value", rename_all = "snake_case")]
pub enum KeyboardChange {
    AddLayout(String, #[serde(default)] String),
    RemoveIndex(usize),
    Options(String),
    Shortcut(uwu_preferences::Shortcut),
    ScreenshotShortcut(Option<uwu_preferences::Shortcut>),
    Delay(u32),
    Repeat(u32),
}
#[derive(Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Operation {
    Close,
    Minimize,
    Maximize,
    #[serde(alias = "choose_wallpaper")]
    Wallpaper,
    ImportTheme,
    RenderWallpaper {
        layer: Id,
    },
    Theme {
        path: std::path::PathBuf,
    },
    BuiltinWallpaper {
        path: std::path::PathBuf,
    },
    Balance,
    Volume {
        endpoint: Endpoint,
    },
    Mute {
        endpoint: Endpoint,
        muted: bool,
    },
    AudioDevice {
        endpoint: Endpoint,
    },
    Wifi,
    WifiDevices,
    NetworkRow {
        row: Id,
    },
    Bluetooth,
    BluetoothDevices,
    StreamVolume {
        index: u64,
    },
    Search,
    FocusNotificationTimeout,
    ToggleNotifications,
    TestNotification,
    AddLayout,
    ManageLayouts,
    CaptureShortcut,
    StageSize {
        width: u32,
        height: u32,
    },
    SaveSize,
    CancelSize,
    Locale {
        locale: String,
        region: bool,
    },
    Keyboard {
        change: KeyboardChange,
    },
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fact {
    Hostname,
    Architecture,
    Cpu,
    Memory,
    Kernel,
    User,
    RealName,
    UserInitial,
    SessionVersion,
    OsName,
    Desktop,
    Disk,
    Theme,
    Display,
    Refresh,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Probe {
    Wifi,
    Bluetooth,
    Ethernet,
    Battery,
    AudioStreams,
}

#[derive(Clone, Deserialize)]
pub struct ProbeBinding {
    pub page: Id,
    pub source: Probe,
    pub labels: Vec<Id>,
    #[serde(default)]
    pub values: HashMap<String, String>,
    pub collection: Option<String>,
}

#[derive(Clone, Deserialize)]
pub struct StreamBinding {
    pub row: Id,
    pub name: Id,
    pub slider: Id,
    pub track: Id,
    pub fill: Id,
    pub marker: Id,
    pub level: Id,
}

pub struct Stream {
    pub index: u64,
    pub name: String,
    pub percent: u32,
}

pub async fn streams() -> Result<Vec<Stream>> {
    let output = command("pactl", &["--format=json", "list", "sink-inputs"]).await?;
    let list: Vec<serde_json::Value> = serde_json::from_str(&output)?;
    Ok(list
        .into_iter()
        .filter_map(|entry| {
            let properties = &entry["properties"];
            let name = properties["application.name"]
                .as_str()
                .or_else(|| properties["media.name"].as_str())?;
            let channels: Vec<u32> = entry["volume"]
                .as_object()?
                .values()
                .filter_map(|channel| {
                    channel["value_percent"]
                        .as_str()?
                        .strip_suffix('%')?
                        .parse()
                        .ok()
                })
                .collect();
            if channels.is_empty() {
                return None;
            }
            Some(Stream {
                index: entry["index"].as_u64()?,
                name: name.into(),
                percent: channels.iter().sum::<u32>() / channels.len() as u32,
            })
        })
        .collect())
}

pub async fn probe(source: &Probe) -> Result<Vec<String>> {
    Ok(match source {
        Probe::Wifi => vec![command("nmcli", &["radio", "wifi"]).await?],
        Probe::Bluetooth => vec![
            if crate::network::bluetooth_power().await? {
                "yes"
            } else {
                "no"
            }
            .into(),
        ],
        Probe::Ethernet => {
            let devices = command(
                "nmcli",
                &["-t", "-f", "TYPE,DEVICE,STATE", "device", "status"],
            )
            .await?;
            let wired = devices
                .lines()
                .filter_map(|line| line.strip_prefix("ethernet:")?.split_once(':'))
                .max_by_key(|(_, state)| *state == "connected");
            if let Some((device, state)) = wired {
                let speed = first_line(&format!("/sys/class/net/{device}/speed"))
                    .and_then(|v| v.parse::<u32>().ok())
                    .map(|v| format!("{v} Мбит/с"))
                    .unwrap_or_default();
                let info = command(
                    "nmcli",
                    &[
                        "-t",
                        "--escape",
                        "no",
                        "-f",
                        "IP4.ADDRESS,IP4.DNS",
                        "device",
                        "show",
                        device,
                    ],
                )
                .await
                .unwrap_or_default();
                let field = |key: &str| {
                    info.lines()
                        .filter_map(|line| {
                            line.strip_prefix(key)?
                                .split_once(':')
                                .map(|(_, value)| value)
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                vec![state.into(), speed, field("IP4.ADDRESS"), field("IP4.DNS")]
            } else {
                Vec::new()
            }
        }
        Probe::Battery => {
            let path = std::fs::read_dir("/sys/class/power_supply")?
                .flatten()
                .map(|entry| entry.path())
                .find(|path| {
                    std::fs::read_to_string(path.join("type"))
                        .is_ok_and(|value| value.trim() == "Battery")
                });
            path.map(|path| {
                let read = |file| {
                    std::fs::read_to_string(path.join(file))
                        .unwrap_or_default()
                        .trim()
                        .to_owned()
                };
                let capacity = read("capacity");
                vec![
                    read("status"),
                    if capacity.is_empty() {
                        capacity
                    } else {
                        format!("{capacity}%")
                    },
                ]
            })
            .unwrap_or_default()
        }
        Probe::AudioStreams => Vec::new(),
    })
}

#[derive(Clone, Deserialize)]
pub struct FactBinding {
    pub fact: Fact,
    #[serde(default)]
    pub prefix: String,
}

#[derive(Clone, Deserialize)]
pub struct AudioBinding {
    pub page: Id,
    pub endpoint: Endpoint,
    pub device: Id,
    pub fill: Id,
    pub marker: Id,
    pub track: Id,
    pub percent: Id,
    pub muted_percent: Id,
    pub collection: String,
    pub normal_mode: String,
    pub muted_mode: String,
}

#[derive(Clone, Deserialize)]
pub struct NetworkRow {
    pub row: Id,
    pub name: Id,
    pub detail: Id,
    pub button: Option<Id>,
    pub group: crate::network::Group,
}

#[derive(Clone, Deserialize)]
pub struct NetworkPage {
    pub page: Id,
    pub kind: crate::network::Kind,
    pub rows: Vec<NetworkRow>,
}
#[derive(Clone, Deserialize)]
pub struct WindowLayout {
    pub header: Id,
    pub sidebar: Vec<Id>,
    pub right: Vec<Id>,
    pub center: Vec<Id>,
    pub top: Vec<Id>,
    pub left: Vec<Id>,
    pub search: Id,
}

#[derive(Deserialize)]
pub struct Config {
    pub page: Id,
    pub overview: Id,
    pub desktop: Option<Id>,
    pub header: Id,
    pub window_layout: HashMap<Id, WindowLayout>,
    pub minimum_window_width: i32,
    pub keyboard_defaults: uwu_preferences::Keyboard,
    pub keyboard_slots: crate::keyboard::Slots,
    pub local_collections: Vec<String>,
    pub actions: HashMap<Id, Operation>,
    pub facts: HashMap<Id, FactBinding>,
    pub audio: Vec<AudioBinding>,
    pub probes: Vec<ProbeBinding>,
    pub network_pages: Vec<NetworkPage>,
    pub paired: String,
    pub open_network: String,
    pub disconnect: String,
    pub pair: String,
    pub streams: Vec<StreamBinding>,
    pub hide: Vec<Id>,
    pub unavailable: String,
    pub error_title: String,
    pub done: String,
    pub wallpaper_title: String,
    pub theme_title: String,
    pub connect: String,
    pub cancel: String,
    pub password: String,
    pub connected: String,
    pub search_title: String,
    pub no_data: String,
    pub locale_missing: String,
    pub display_size_label: Id,
    pub display_page: Id,
    pub size_confirmation: Id,
    pub size_confirmation_text: Id,
    pub resize_confirmation: String,
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        Ok(serde_json::from_slice(&std::fs::read(path)?)?)
    }

    pub fn validate(&self, design: &crate::design::Design) -> Result<()> {
        let known = |id| {
            if design.nodes.contains_key(&id) {
                Ok(())
            } else {
                Err(io::Error::other(format!("Missing settings layer {id}")))
            }
        };
        known(self.header)?;
        if let Some(desktop) = self.desktop
            && !design.frames.contains(&desktop)
        {
            return Err(
                io::Error::other(format!("Missing desktop settings frame {desktop}")).into(),
            );
        }
        known(self.display_size_label)?;
        known(self.display_page)?;
        known(self.size_confirmation)?;
        known(self.size_confirmation_text)?;
        for (&frame, layout) in &self.window_layout {
            known(frame)?;
            known(layout.header)?;
            known(layout.search)?;
            for &id in layout
                .sidebar
                .iter()
                .chain(&layout.right)
                .chain(&layout.center)
                .chain(&layout.top)
                .chain(&layout.left)
            {
                known(id)?;
            }
        }
        self.keyboard_defaults.validate()?;
        let slots = &self.keyboard_slots;
        if slots.rows.len() != slots.codes.len() || slots.rows.len() != slots.names.len() {
            return Err(io::Error::other("Mismatched keyboard layout slots").into());
        }
        for &id in slots
            .rows
            .iter()
            .chain(&slots.codes)
            .chain(&slots.names)
            .chain(&slots.shortcut_labels)
        {
            known(id)?;
        }
        known(slots.delay_label)?;
        known(slots.rate_label)?;
        for &id in self
            .actions
            .keys()
            .chain(self.facts.keys())
            .chain(&self.hide)
        {
            known(id)?;
        }
        for audio in &self.audio {
            for id in [
                audio.page,
                audio.device,
                audio.track,
                audio.fill,
                audio.marker,
                audio.percent,
                audio.muted_percent,
            ] {
                known(id)?;
            }
        }
        for page in &self.network_pages {
            known(page.page)?;
            for row in &page.rows {
                for id in [row.row, row.name, row.detail]
                    .into_iter()
                    .chain(row.button)
                {
                    known(id)?;
                }
            }
        }
        for probe in &self.probes {
            known(probe.page)?;
            for &id in &probe.labels {
                known(id)?;
            }
        }
        for stream in &self.streams {
            for id in [
                stream.row,
                stream.name,
                stream.slider,
                stream.track,
                stream.fill,
                stream.marker,
                stream.level,
            ] {
                known(id)?;
            }
        }
        for action in self.actions.values() {
            if let Operation::RenderWallpaper { layer } = action {
                known(*layer)?;
            }
        }
        Ok(())
    }
}

pub async fn command(program: &str, args: &[&str]) -> Result<String> {
    command_input(program, args, None).await
}

pub async fn command_input(program: &str, args: &[&str], input: Option<String>) -> Result<String> {
    let args: Vec<_> = std::iter::once(OsStr::new(program))
        .chain(args.iter().map(OsStr::new))
        .collect();
    let mut flags = gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_PIPE;
    if input.is_some() {
        flags |= gio::SubprocessFlags::STDIN_PIPE;
    }
    let launcher = gio::SubprocessLauncher::new(flags);
    launcher.setenv("LC_ALL", "C", true);
    let command = launcher.spawn(&args)?;
    let handle = command.clone();
    let timed_out = std::rc::Rc::new(std::cell::Cell::new(false));
    let expired = timed_out.clone();
    let deadline = glib::timeout_add_seconds_local_once(25, move || {
        expired.set(true);
        handle.force_exit();
    });
    let result = command.communicate_utf8_future(input).await;
    if !timed_out.get() {
        deadline.remove();
    }
    let (stdout, stderr) = result?;
    if command.is_successful() {
        Ok(stdout.unwrap_or_default().trim().to_owned())
    } else {
        let message = stderr.unwrap_or_default();
        Err(io::Error::other(if message.trim().is_empty() {
            program
        } else {
            message.trim()
        })
        .into())
    }
}

impl Operation {
    pub async fn apply(
        &self,
        fraction: f64,
        root: &Path,
        keyboard_defaults: impl FnOnce() -> uwu_preferences::Keyboard,
    ) -> Result<()> {
        match self {
            Self::Balance => {
                let output = AudioSnapshot::read(Endpoint::Output).await?;
                let [left, right] = output
                    .stereo
                    .ok_or_else(|| io::Error::other("Требуется стереовыход"))?;
                let [l, r] = balanced(left.max(right), fraction);
                command(
                    "pactl",
                    &[
                        "set-sink-volume",
                        &output.device,
                        &format!("{l}%"),
                        &format!("{r}%"),
                    ],
                )
                .await?;
            }
            Self::Volume { endpoint } => {
                let value = format!("{:.0}%", fraction.clamp(0.0, 1.0) * 100.0);
                command(
                    "pactl",
                    &[
                        &format!("set-{}-volume", endpoint.noun()),
                        endpoint.target(),
                        &value,
                    ],
                )
                .await?;
            }
            Self::StreamVolume { index } => {
                let percent = format!("{:.0}%", fraction.clamp(0.0, 1.0) * 100.0);
                command(
                    "pactl",
                    &["set-sink-input-volume", &index.to_string(), &percent],
                )
                .await?;
            }
            Self::Mute { endpoint, muted } => {
                command(
                    "pactl",
                    &[
                        &format!("set-{}-mute", endpoint.noun()),
                        endpoint.target(),
                        if *muted { "1" } else { "0" },
                    ],
                )
                .await?;
            }
            Self::Wifi => {
                let enabled = command("nmcli", &["radio", "wifi"]).await? == "enabled";
                command(
                    "nmcli",
                    &["radio", "wifi", if enabled { "off" } else { "on" }],
                )
                .await?;
            }
            Self::Bluetooth => {
                crate::network::toggle_bluetooth().await?;
            }
            Self::Keyboard { change } => edit_keyboard(keyboard_defaults(), change.clone()).await?,
            Self::BuiltinWallpaper { path } => {
                let path = root.join(path);
                gio::spawn_blocking(move || set_wallpaper(&path).map_err(|e| e.to_string()))
                    .await
                    .map_err(|_| io::Error::other("Запись прервана"))??;
            }
            _ => return Err(io::Error::other("Invalid system operation").into()),
        }
        Ok(())
    }
}

pub fn same_locale(a: &str, b: &str) -> bool {
    fn normalize(locale: &str) -> String {
        locale
            .chars()
            .filter(|c| *c != '-')
            .flat_map(char::to_lowercase)
            .collect()
    }
    normalize(a) == normalize(b)
}

pub async fn set_locale(locale: &str, region: bool) -> Result<bool> {
    let output = command("locale", &["-a"]).await?;
    let Some(installed) = output.lines().find(|line| same_locale(line, locale)) else {
        return Ok(false);
    };
    let installed = installed.to_owned();
    gio::spawn_blocking(move || {
        uwu_preferences::Preferences::edit(|prefs| {
            if region {
                prefs.locale.regional_format = Some(installed);
            } else {
                prefs.locale.language = Some(installed);
            }
            Ok(())
        })
    })
    .await
    .map_err(|_| io::Error::other("Запись прервана"))??;
    Ok(true)
}

fn update_layouts(
    keyboard: &mut uwu_preferences::Keyboard,
    edit: impl FnOnce(&mut Vec<(String, String)>) -> bool,
) {
    let mut entries = keyboard
        .layout_pairs()
        .map(|(name, variant)| (name.to_owned(), variant.to_owned()))
        .collect();
    if !edit(&mut entries) {
        return;
    }
    keyboard.replace_layouts(
        entries
            .iter()
            .map(|(name, variant)| (name.as_str(), variant.as_str())),
    );
}

pub async fn edit_keyboard(
    defaults: uwu_preferences::Keyboard,
    change: KeyboardChange,
) -> Result<()> {
    gio::spawn_blocking(move || {
        uwu_preferences::Preferences::edit(|preferences| {
            let keyboard = preferences.keyboard.get_or_insert(defaults);
            match change {
                KeyboardChange::AddLayout(name, variant) => {
                    update_layouts(keyboard, |entries| {
                        let pair = (name, variant);
                        if entries.contains(&pair) {
                            return false;
                        }
                        entries.push(pair);
                        true
                    });
                }
                KeyboardChange::RemoveIndex(index) => {
                    update_layouts(keyboard, |entries| {
                        if entries.len() <= 1 || index >= entries.len() {
                            return false;
                        }
                        entries.remove(index);
                        true
                    });
                }
                KeyboardChange::Options(option) => {
                    keyboard.set_layout_shortcut(Some(&option), None)
                }
                KeyboardChange::Shortcut(shortcut) => {
                    if keyboard.matches_screenshot_shortcut(
                        u32::from(shortcut.keycode),
                        shortcut.modifiers,
                    ) {
                        return Err(io::Error::other(
                            "Это сочетание уже назначено UwU Screenshot",
                        ));
                    }
                    keyboard.set_layout_shortcut(None, Some(shortcut));
                }
                KeyboardChange::ScreenshotShortcut(shortcut) => {
                    keyboard.screenshot_shortcut = shortcut;
                }
                KeyboardChange::Delay(delay) => keyboard.repeat_delay_ms = delay,
                KeyboardChange::Repeat(rate) => keyboard.repeat_rate = rate,
            }
            Ok(())
        })
    })
    .await
    .map_err(|_| io::Error::other("Запись прервана"))??;
    Ok(())
}

pub(crate) fn validate_wallpaper(path: &Path) -> Result<()> {
    use std::io::Read;
    // The shell decodes PNG. Validate the same format before committing the preference.
    let mut stream = std::fs::File::open(path)?;
    let mut signature = [0; 8];
    stream.read_exact(&mut signature)?;
    if signature != *b"\x89PNG\r\n\x1a\n" {
        return Err(io::Error::other("Expected a PNG image").into());
    }
    gtk::gdk_pixbuf::Pixbuf::from_file(path)?;
    Ok(())
}

pub fn set_wallpaper(path: &Path) -> Result<()> {
    validate_wallpaper(path)?;
    uwu_preferences::Preferences::set_wallpaper(path.to_path_buf())?;
    Ok(())
}

/// Store an independent, canonical PNG in the user's wallpaper library.
fn wallpaper_directory() -> Result<std::path::PathBuf> {
    let path = uwu_preferences::path()?;
    Ok(path
        .parent()
        .ok_or_else(|| io::Error::other("Missing configuration directory"))?
        .join("wallpapers"))
}

pub fn wallpapers() -> Vec<std::path::PathBuf> {
    let mut paths: Vec<_> = wallpaper_directory()
        .ok()
        .and_then(|path| std::fs::read_dir(path).ok())
        .into_iter()
        .flatten()
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && path.extension().is_some_and(|ext| ext == "png"))
        .collect();
    paths.sort();
    paths
}

pub fn import_wallpaper(path: &Path) -> Result<()> {
    use std::{
        hash::{Hash, Hasher},
        io::Write,
    };
    let original = gtk::gdk_pixbuf::Pixbuf::from_file(path)?;
    let pixbuf = original.apply_embedded_orientation().unwrap_or(original);
    let png = pixbuf.save_to_bufferv("png", &[])?;
    let directory = wallpaper_directory()?;
    std::fs::create_dir_all(&directory)?;
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    png.hash(&mut hash);
    let stem: String = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        .take(48)
        .collect();
    let destination = directory.join(format!("{}-{:016x}.png", stem, hash.finish()));
    if !destination.is_file() {
        let mut temporary = tempfile::NamedTempFile::new_in(&directory)?;
        temporary.write_all(&png)?;
        temporary.as_file().sync_all()?;
        temporary
            .persist(&destination)
            .map_err(|error| error.error)?;
    }
    set_wallpaper(&destination)
}

pub async fn devices(endpoint: Endpoint) -> Result<Vec<(String, String)>> {
    let output = command(
        "pactl",
        &["--format=json", "list", &format!("{}s", endpoint.noun())],
    )
    .await?;
    let list: Vec<serde_json::Value> = serde_json::from_str(&output)?;
    Ok(list
        .into_iter()
        .filter_map(|entry| {
            let name = entry["name"].as_str()?;
            if matches!(endpoint, Endpoint::Input) && name.ends_with(".monitor") {
                return None;
            }
            Some((
                name.to_owned(),
                entry["description"].as_str().unwrap_or(name).to_owned(),
            ))
        })
        .collect())
}

pub async fn set_device(endpoint: Endpoint, name: &str) -> Result<()> {
    command(
        "pactl",
        &[&format!("set-default-{}", endpoint.noun()), name],
    )
    .await?;
    Ok(())
}

fn balanced(volume: u32, position: f64) -> [u32; 2] {
    let right = (position * 2.).clamp(0., 2.);
    [2. - right, right].map(|v| (v.min(1.) * f64::from(volume)).round() as u32)
}
#[test]
fn balance_preserves_loudest_channel() {
    assert_eq!(balanced(80, 0.), [80, 0]);
    assert_eq!(balanced(80, 0.5), [80, 80]);
    assert_eq!(balanced(80, 0.75), [40, 80]);
}

pub struct AudioSnapshot {
    device: String,
    stereo: Option<[u32; 2]>,
    name: String,
    volume: u32,
    muted: bool,
}

impl AudioSnapshot {
    pub fn balance(&self) -> Option<f64> {
        let [l, r] = self.stereo?;
        Some(0.5 + (f64::from(r) - f64::from(l)) / (2. * f64::from(l.max(r).max(1))))
    }
    pub async fn read(endpoint: Endpoint) -> Result<Self> {
        let noun = endpoint.noun();
        let name = command("pactl", &[&format!("get-default-{noun}")]).await?;
        let description = devices(endpoint)
            .await
            .ok()
            .and_then(|devices| {
                devices
                    .into_iter()
                    .find(|(device, _)| device == &name)
                    .map(|(_, label)| label)
            })
            .unwrap_or_else(|| name.clone());
        let volume = command("pactl", &[&format!("get-{noun}-volume"), &name]).await?;
        let channels: Vec<u32> = volume
            .split_whitespace()
            .filter_map(|part| {
                part.strip_suffix('%')
                    .and_then(|percent| percent.parse().ok())
            })
            .collect();
        if channels.is_empty() {
            return Err(io::Error::other("No audio channels").into());
        }
        let muted = command("pactl", &[&format!("get-{noun}-mute"), &name])
            .await?
            .ends_with("yes");
        Ok(Self {
            device: name,
            stereo: channels.as_slice().try_into().ok(),
            name: description,
            volume: channels.iter().copied().max().unwrap_or_default(),
            muted,
        })
    }

    pub fn update(
        self,
        binding: &AudioBinding,
        state: &mut State,
        track: crate::design::Rect,
        marker_width: f64,
    ) {
        let percent = format!("{}%", self.volume);
        state.labels.insert(binding.device, self.name);
        state.labels.insert(binding.percent, percent.clone());

        let fraction = f64::from(self.volume.min(100)) / 100.0;
        state.widths.insert(binding.fill, fraction * track.w);
        state.positions.insert(
            binding.marker,
            track.x + fraction * track.w - marker_width / 2.0,
        );
        state.modes.insert(
            binding.collection.clone(),
            if self.muted {
                binding.muted_mode.clone()
            } else {
                binding.normal_mode.clone()
            },
        );
    }
}

fn first_line(path: &str) -> Option<String> {
    Some(
        std::fs::read_to_string(path)
            .ok()?
            .lines()
            .next()?
            .trim()
            .into(),
    )
}

pub fn fact(
    kind: &Fact,
    widget: &gtk::DrawingArea,
    preferences: Option<&uwu_preferences::Preferences>,
) -> Option<String> {
    use gtk::prelude::*;
    match kind {
        Fact::Hostname => first_line("/proc/sys/kernel/hostname"),
        Fact::Kernel => first_line("/proc/sys/kernel/osrelease"),
        Fact::Architecture => Some(std::env::consts::ARCH.into()),
        Fact::Cpu => Some(std::thread::available_parallelism().ok()?.to_string()),
        Fact::Memory => {
            let raw = std::fs::read_to_string("/proc/meminfo").ok()?;
            let kib: f64 = raw
                .lines()
                .find(|line| line.starts_with("MemTotal:"))?
                .split_whitespace()
                .nth(1)?
                .parse()
                .ok()?;
            Some(format!("{:.1} GiB", kib / (1024.0 * 1024.0)))
        }
        Fact::User => Some(glib::user_name().to_string_lossy().into_owned()),
        Fact::RealName => Some(glib::real_name().to_string_lossy().into_owned()),
        Fact::UserInitial => Some(
            glib::real_name()
                .to_string_lossy()
                .chars()
                .next()?
                .to_uppercase()
                .collect(),
        ),
        Fact::SessionVersion => Some(env!("CARGO_PKG_VERSION").into()),
        Fact::OsName => Some("UwU OS".into()),
        Fact::Desktop => Some("Paw Desktop".into()),
        Fact::Disk => {
            let info = gio::File::for_path("/")
                .query_filesystem_info("filesystem::size", gio::Cancellable::NONE)
                .ok()?;
            Some(format!(
                "{:.1} GiB",
                info.attribute_uint64("filesystem::size") as f64 / (1024.0 * 1024.0 * 1024.0)
            ))
        }
        Fact::Theme => {
            let path = match preferences {
                Some(prefs) => prefs
                    .theme
                    .clone()
                    .or_else(uwu_preferences::fallback_theme_path),
                None => uwu_preferences::active_theme_path(),
            }?;
            let path = crate::themes::selected(&path);
            if crate::themes::is_package(&path) {
                return crate::themes::preview(&path).ok()?.name;
            }
            let stem = path.file_stem()?;
            if stem == "theme" {
                Some(path.parent()?.file_name()?.to_string_lossy().into_owned())
            } else {
                Some(stem.to_string_lossy().into_owned())
            }
        }
        Fact::Display | Fact::Refresh => {
            let display = widget.display();
            let monitor = display.monitor_at_window(&widget.window()?)?;
            let size = monitor.geometry();
            if matches!(kind, Fact::Display) {
                Some(format!("{} × {}", size.width(), size.height()))
            } else {
                Some(format!("{} Hz", f64::from(monitor.refresh_rate()) / 1000.0))
            }
        }
    }
}
