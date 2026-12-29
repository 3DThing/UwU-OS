pub mod cursors;
pub mod display;
pub mod panels;
pub mod pointer;
pub mod power;
pub mod shortcuts;
use std::{
    collections::BTreeMap,
    io::{self, Write},
    path::PathBuf,
};

use serde::{Deserialize, Serialize};

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Preferences {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle: Option<power::IdlePolicy>,
    pub power_mode: power::Mode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saver_cpu_percent: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saver_cpu_cores: Option<std::num::NonZeroU32>,
    pub window_animation_ms: Option<u16>,
    pub wallpaper: Option<PathBuf>,
    pub cursor_theme: Option<PathBuf>,
    pub theme: Option<PathBuf>,
    pub keyboard: Option<Keyboard>,
    pub pointer: pointer::Pointer,
    pub locale: LocalePreferences,
    pub notification_timeout: NotificationTimeout,
    pub panels: panels::Panels,
    pub notifications_disabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub night_light: Option<display::NightLight>,
    pub nested_size: Option<NestedSize>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub outputs: BTreeMap<String, OutputPreferences>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationTimeout {
    #[default]
    FiveSeconds,
    TenSeconds,
    ThirtySeconds,
    Never,
    Disabled,
    Seconds(u32),
}

pub const MAX_NOTIFICATION_SECONDS: u32 = 86_400;

/// Per-application UI geometry, separate from session preferences and theme.
#[derive(Clone, Copy)]
pub enum Sidebar {
    Files,
    Settings,
}

impl Sidebar {
    fn path(self) -> io::Result<PathBuf> {
        let file = match self {
            Self::Files => "files-sidebar-width",
            Self::Settings => "settings-sidebar-width",
        };
        Ok(path()?.with_file_name(file))
    }

    pub fn load(self) -> Option<i32> {
        let value: i32 = std::fs::read_to_string(self.path().ok()?)
            .ok()?
            .trim()
            .parse()
            .ok()?;
        (64..=1200).contains(&value).then_some(value)
    }

    pub fn save(self, width: i32) -> io::Result<()> {
        let width = width.clamp(64, 1200);
        let path = self.path()?;
        let directory = path.parent().expect("sidebar configuration directory");
        std::fs::create_dir_all(directory)?;
        let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
        writeln!(temporary, "{width}")?;
        temporary.as_file().sync_all()?;
        temporary.persist(path).map_err(|error| error.error)?;
        Ok(())
    }
}

impl Preferences {
    pub fn notification_seconds(&self) -> u32 {
        match self.notification_timeout {
            NotificationTimeout::FiveSeconds | NotificationTimeout::Disabled => 5,
            NotificationTimeout::TenSeconds => 10,
            NotificationTimeout::ThirtySeconds => 30,
            NotificationTimeout::Never => 0,
            NotificationTimeout::Seconds(value) => value,
        }
    }

    pub fn notifications_are_disabled(&self) -> bool {
        self.notifications_disabled || self.notification_timeout == NotificationTimeout::Disabled
    }

    pub fn effective_notification_timeout(&self) -> NotificationTimeout {
        if self.notifications_are_disabled() {
            NotificationTimeout::Disabled
        } else {
            NotificationTimeout::Seconds(self.notification_seconds())
        }
    }

    fn normalize_notifications(&mut self) -> io::Result<()> {
        if self.notification_seconds() > MAX_NOTIFICATION_SECONDS {
            return Err(io::Error::other("Invalid notification lifetime"));
        }
        if self.notification_timeout == NotificationTimeout::Disabled {
            self.notifications_disabled = true;
            self.notification_timeout = NotificationTimeout::Seconds(5);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct OutputPreferences {
    pub size: Option<NestedSize>,
    pub refresh_millihz: Option<i32>,
    pub scale_percent: Option<u16>,
    pub rotation: Rotation,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Rotation {
    #[default]
    Normal,
    Left,
    Inverted,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NestedSize {
    pub width: u32,
    pub height: u32,
}

impl NestedSize {
    fn validate(self) -> io::Result<()> {
        if !(640..=8192).contains(&self.width) || !(480..=4320).contains(&self.height) {
            return Err(io::Error::other("Invalid nested output size"));
        }
        Ok(())
    }
}

#[derive(Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct LocalePreferences {
    pub language: Option<String>,
    pub regional_format: Option<String>,
}

impl LocalePreferences {
    fn validate(&self) -> io::Result<()> {
        if self
            .language
            .iter()
            .chain(&self.regional_format)
            .any(|locale| {
                locale.is_empty()
                    || locale.len() > 64
                    || !locale
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"_.@-".contains(&c))
            })
        {
            return Err(io::Error::other("Invalid session locale"));
        }
        Ok(())
    }

    pub fn apply(&self, command: &mut std::process::Command) {
        if self.language.is_some() || self.regional_format.is_some() {
            command.env_remove("LC_ALL");
        }
        if let Some(language) = &self.language {
            command
                .env("LANG", language)
                .env("LC_MESSAGES", language)
                .env_remove("LANGUAGE");
        }
        if let Some(region) = &self.regional_format {
            for category in [
                "LC_TIME",
                "LC_NUMERIC",
                "LC_MONETARY",
                "LC_PAPER",
                "LC_MEASUREMENT",
            ] {
                command.env(category, region);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(deny_unknown_fields)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub logo: bool,
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Shortcut {
    #[serde(default)]
    pub symbol: Option<String>,
    pub keycode: u16,
    pub modifiers: Modifiers,
    pub label: String,
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Keyboard {
    /// An edited registry is complete. Missing bindings were removed intentionally.
    #[serde(default)]
    pub explicit_bindings: bool,
    #[serde(default = "shortcuts::defaults")]
    pub bindings: Vec<shortcuts::Binding>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub exceptions: std::collections::BTreeMap<String, Vec<shortcuts::Command>>,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub rules: String,
    pub layouts: String,
    #[serde(default)]
    pub variants: String,
    #[serde(default)]
    pub shortcut: Option<Shortcut>,
    #[serde(default)]
    pub screenshot_shortcut: Option<Shortcut>,
    pub options: String,
    pub repeat_delay_ms: u32,
    pub repeat_rate: u32,
}

impl Keyboard {
    pub fn system_defaults(mut fallback: Self) -> Self {
        let config = ["/etc/default/keyboard", "/etc/vconsole.conf"]
            .into_iter()
            .filter_map(|path| std::fs::read_to_string(path).ok())
            .collect::<Vec<_>>();
        let value = |env, field| {
            std::env::var(env).ok().or_else(|| {
                config.iter().find_map(|file| {
                    file.lines().find_map(|line| {
                        let (key, value) = line.split_once('=')?;
                        (key.trim() == field)
                            .then(|| value.trim().trim_matches(['"', '\'']).to_owned())
                    })
                })
            })
        };
        let mut candidate = fallback.clone();
        if let Some(model) = value("XKB_DEFAULT_MODEL", "XKBMODEL") {
            candidate.model = model;
        }
        if let Some(rules) = value("XKB_DEFAULT_RULES", "XKBRULES") {
            candidate.rules = rules;
        }
        if let Some(layout) = value("XKB_DEFAULT_LAYOUT", "XKBLAYOUT") {
            candidate.layouts = layout;
        }
        if let Some(variant) = value("XKB_DEFAULT_VARIANT", "XKBVARIANT") {
            candidate.variants = variant;
        }
        if let Some(options) = value("XKB_DEFAULT_OPTIONS", "XKBOPTIONS") {
            candidate.options = options;
        }
        if candidate.validate().is_ok() {
            fallback = candidate;
        }
        fallback
    }

    pub fn session_defaults() -> Self {
        let mut keyboard = Self::system_defaults(Self {
            explicit_bindings: false,
            bindings: shortcuts::defaults(),
            exceptions: Default::default(),
            model: String::new(),
            rules: String::new(),
            layouts: "us,ru".into(),
            variants: String::new(),
            options: String::new(),
            shortcut: None,
            screenshot_shortcut: None,
            repeat_delay_ms: 200,
            repeat_rate: 25,
        });
        keyboard.apply_default_layout_shortcut();
        keyboard
    }

    pub fn apply_default_layout_shortcut(&mut self) {
        if !self.explicit_bindings
            && self.shortcut.is_none()
            && !self.options.split(',').any(is_group_switch)
        {
            self.set_layout_shortcut(Some(DEFAULT_LAYOUT_SHORTCUT), None);
        }
    }

    pub fn layout_shortcut_preset(&self) -> Option<LayoutShortcutPreset> {
        if self.shortcut.is_some() {
            return None;
        }
        self.options
            .split(',')
            .find_map(LayoutShortcutPreset::from_option)
    }

    pub fn xkb_options(&self) -> String {
        self.options
            .split(',')
            .filter(|option| LayoutShortcutPreset::from_option(option).is_none())
            .collect::<Vec<_>>()
            .join(",")
    }

    pub fn layout_pairs(&self) -> impl Iterator<Item = (&str, &str)> {
        let mut variants = self.variants.split(',');
        self.layouts
            .split(',')
            .map(move |layout| (layout, variants.next().unwrap_or_default()))
    }

    pub fn replace_layouts<'a>(&mut self, layouts: impl IntoIterator<Item = (&'a str, &'a str)>) {
        let (names, variants): (Vec<_>, Vec<_>) = layouts.into_iter().unzip();
        self.layouts = names.join(",");
        self.variants = variants.join(",");
    }

    pub fn set_layout_shortcut(&mut self, option: Option<&str>, shortcut: Option<Shortcut>) {
        let mut options = self
            .options
            .split(',')
            .filter(|option| !option.is_empty() && !is_group_switch(option))
            .collect::<Vec<_>>();
        options.extend(option);
        self.options = options.join(",");
        self.shortcut = shortcut;
    }

    /// An edited registry already contains all active capture bindings.
    pub fn legacy_screenshot_shortcut(&self) -> Option<Shortcut> {
        (!self.explicit_bindings).then(|| self.screenshot_shortcut())
    }

    pub fn matches_screenshot_shortcut(&self, keycode: u32, modifiers: Modifiers) -> bool {
        if self.explicit_bindings {
            return false;
        }
        if let Some(shortcut) = &self.screenshot_shortcut {
            keycode == u32::from(shortcut.keycode) && modifiers == shortcut.modifiers
        } else {
            keycode == u32::from(SCREENSHOT_KEY) && modifiers == self.default_screenshot_modifiers()
        }
    }

    fn default_screenshot_modifiers(&self) -> Modifiers {
        let primary = Modifiers {
            logo: true,
            shift: true,
            ..Modifiers::default()
        };
        // Existing profiles could already use the physical S key to switch layouts.
        if self.shortcut.as_ref().is_some_and(|layout| {
            layout
                .symbol
                .as_ref()
                .map_or(layout.keycode == SCREENSHOT_KEY, |symbol| {
                    symbol.eq_ignore_ascii_case("s")
                })
                && layout.modifiers == primary
        }) {
            Modifiers {
                alt: true,
                ..primary
            }
        } else {
            primary
        }
    }

    pub fn screenshot_shortcut(&self) -> Shortcut {
        self.screenshot_shortcut.clone().unwrap_or_else(|| {
            let modifiers = self.default_screenshot_modifiers();
            Shortcut {
                symbol: Some("s".into()),
                keycode: SCREENSHOT_KEY,
                modifiers,
                label: if modifiers.alt {
                    "Super+Alt+Shift+S"
                } else {
                    "Super+Shift+S"
                }
                .into(),
            }
        })
    }

    pub fn validate(&self) -> io::Result<()> {
        if self.bindings.len() > 512
            || self.bindings.iter().any(|binding| {
                binding.symbol.is_empty()
                    || binding.symbol.len() > 128
                    || !shortcuts::valid_symbol(&binding.symbol)
            })
        {
            return Err(io::Error::other("Invalid system shortcuts"));
        }
        for (index, binding) in self.bindings.iter().enumerate() {
            if self.shortcut.as_ref().is_some_and(|s| {
                s.modifiers == binding.modifiers
                    && s.symbol
                        .as_ref()
                        .is_some_and(|key| key.eq_ignore_ascii_case(&binding.symbol))
            }) || (self.layout_shortcut_preset() == Some(LayoutShortcutPreset::SuperSpace)
                && binding.symbol == "space"
                && binding.modifiers
                    == (Modifiers {
                        logo: true,
                        ..Default::default()
                    }))
            {
                return Err(io::Error::other("Сочетание занято переключением раскладки"));
            }
            for previous in self.bindings.iter().take(index) {
                let a = binding.command;
                let b = previous.command;
                let same_scope = a.conflicts(b);
                if same_scope
                    && binding.symbol.eq_ignore_ascii_case(&previous.symbol)
                    && binding.modifiers == previous.modifiers
                {
                    return Err(io::Error::other(format!(
                        "Сочетание {} уже назначено: {}",
                        binding.symbol,
                        previous.command.label()
                    )));
                }
            }
        }
        let valid_identifier = |value: &str| {
            value
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b':'))
        };
        let layouts: Vec<_> = self.layouts.split(',').collect();
        if !valid_identifier(&self.model)
            || !valid_identifier(&self.rules)
            || layouts.len() > 4
            || layouts
                .iter()
                .any(|entry| entry.is_empty() || !valid_identifier(entry))
            || self.variants.split(',').count() > layouts.len()
            || !self.variants.split(',').all(valid_identifier)
            || self.shortcut.as_ref().is_some_and(|shortcut| {
                shortcut.keycode < 8 || shortcut.label.is_empty() || shortcut.label.len() > 128
            })
            || self.options.len() > 256
            || !self.options.split(',').all(valid_identifier)
            || !(1..=5000).contains(&self.repeat_delay_ms)
            || self.repeat_rate > 100
        {
            return Err(io::Error::other(
                "Invalid XKB layout, options or repeat values",
            ));
        }
        let Some(capture) = self.legacy_screenshot_shortcut() else {
            return Ok(());
        };
        if capture.keycode < 8 || capture.label.is_empty() || capture.label.len() > 128 {
            return Err(io::Error::other(
                "Некорректное сочетание клавиш для UwU Screenshot",
            ));
        }
        let same_binding = self.shortcut.as_ref().is_some_and(|layout| {
            (match (&layout.symbol, &capture.symbol) {
                (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                _ => layout.keycode == capture.keycode,
            }) && layout.modifiers == capture.modifiers
        });
        let super_space = self.layout_shortcut_preset() == Some(LayoutShortcutPreset::SuperSpace)
            && capture
                .symbol
                .as_ref()
                .map_or(capture.keycode == 65, |symbol| symbol == "space")
            && capture.modifiers
                == (Modifiers {
                    logo: true,
                    ..Modifiers::default()
                });
        let Modifiers {
            ctrl,
            alt,
            logo,
            shift,
        } = capture.modifiers;
        let reserved = capture.symbol.as_ref().is_some_and(|symbol| {
            self.bindings.iter().any(|binding| {
                binding.symbol.eq_ignore_ascii_case(symbol)
                    && binding.modifiers == capture.modifiers
            })
        }) || (capture.symbol.is_none()
            && matches!(
                (capture.keycode, ctrl, alt, logo, shift),
                (38 | 53 | 54 | 55, true, false, false, false)
                    | (75..=76 | 95, false, true, false, false)
                    | (68, false, false, true, false)
                    | (67, false, false, false, false)
                    | (68 | 119, false, false, false, _)
                    | (76, false, false, false, true)
            ));
        if reserved {
            return Err(io::Error::other("Это сочетание уже используется в UwU OS"));
        }
        if same_binding || super_space {
            return Err(io::Error::other(
                "Сочетание UwU Screenshot занято переключением раскладки",
            ));
        }
        Ok(())
    }
}

const SCREENSHOT_KEY: u16 = 39; // Physical S in the XKB evdev keymap.

pub const DEFAULT_LAYOUT_SHORTCUT: &str = "grp:win_space_toggle";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LayoutShortcutPreset {
    AltShift,
    CtrlShift,
    SuperSpace,
}

impl LayoutShortcutPreset {
    fn from_option(option: &str) -> Option<Self> {
        match option {
            "grp:alt_shift_toggle" => Some(Self::AltShift),
            "grp:ctrl_shift_toggle" => Some(Self::CtrlShift),
            DEFAULT_LAYOUT_SHORTCUT => Some(Self::SuperSpace),
            _ => None,
        }
    }
}

pub fn is_group_switch(option: &str) -> bool {
    option.starts_with("grp:") && (option.contains("toggle") || option.contains("switch"))
}

pub fn path() -> io::Result<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|value| value.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .ok_or_else(|| io::Error::other("No user configuration directory"))?;
    Ok(base.join("uwu-os").join("session.json"))
}

impl Preferences {
    fn decode(raw: &[u8]) -> io::Result<Self> {
        let mut preferences: Self = serde_json::from_slice(raw)?;
        if let Some(keyboard) = &mut preferences.keyboard
            && !keyboard.explicit_bindings
        {
            shortcuts::upgrade(&mut keyboard.bindings);
        }
        preferences.normalize_and_validate()?;
        Ok(preferences)
    }

    fn normalize_and_validate(&mut self) -> io::Result<()> {
        self.normalize_notifications()?;
        if let Some(keyboard) = &self.keyboard {
            keyboard.validate()?;
        }
        self.locale.validate()?;
        self.panels.validate()?;
        if let Some(size) = self.nested_size {
            size.validate()?;
        }
        Ok(())
    }

    fn load_path(path: &std::path::Path) -> io::Result<Self> {
        Self::read_profile(path).map(|(profile, _)| profile)
    }

    // Only keep the original bytes when recovery from the backup succeeded.
    fn read_profile(path: &std::path::Path) -> io::Result<(Self, Option<Vec<u8>>)> {
        match std::fs::read(path) {
            Ok(raw) => match Self::decode(&raw) {
                Ok(value) => Ok((value, None)),
                Err(error) => {
                    let backup = std::fs::read(path.with_extension("last-good.json"))
                        .and_then(|raw| Self::decode(&raw));
                    match backup {
                        Ok(value) => {
                            eprintln!("{}: {error}; using last valid preferences", path.display());
                            Ok((value, Some(raw)))
                        }
                        Err(_) => Err(error),
                    }
                }
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok((Self::default(), None)),
            Err(error) => Err(error),
        }
    }

    pub fn load() -> io::Result<Self> {
        Self::load_path(&path()?)
    }

    fn write_path(path: &std::path::Path, preferences: &Self) -> io::Result<()> {
        let directory = path.parent().expect("preferences directory");
        let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
        serde_json::to_writer_pretty(&mut temporary, preferences)?;
        temporary.write_all(b"\n")?;
        temporary.as_file().sync_all()?;
        temporary.persist(path).map_err(|error| error.error)?;
        std::fs::File::open(directory)?.sync_all()
    }

    fn locked_path() -> io::Result<(PathBuf, std::fs::File)> {
        let path = path()?;
        let directory = path.parent().expect("preferences directory");
        std::fs::create_dir_all(directory)?;
        let lock = std::fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(directory.join("session.lock"))?;
        lock.lock()?;
        Ok((path, lock))
    }

    /// Explicit recovery even when both the primary file and its backup are
    /// unreadable as JSON. Preserve their original bytes before replacing either.
    pub fn reset() -> io::Result<Vec<PathBuf>> {
        let (path, _lock) = Self::locked_path()?;
        Self::reset_path(&path)
    }

    fn reset_path(path: &std::path::Path) -> io::Result<Vec<PathBuf>> {
        let directory = path.parent().expect("preferences directory");
        let backup = path.with_extension("last-good.json");
        let mut saved = Vec::new();
        for previous in [path, backup.as_path()] {
            match std::fs::read(previous) {
                Ok(raw) => {
                    let mut file = tempfile::Builder::new()
                        .prefix("session.reset-")
                        .suffix(".json")
                        .tempfile_in(directory)?;
                    file.write_all(&raw)?;
                    file.as_file().sync_all()?;
                    saved.push(file.keep().map_err(|error| error.error)?.1);
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        let defaults = Self::default();
        Self::write_path(path, &defaults)?;
        Self::write_path(&backup, &defaults)?;
        Ok(saved)
    }

    pub fn set_wallpaper(wallpaper: PathBuf) -> io::Result<()> {
        let wallpaper = wallpaper.canonicalize()?;
        Self::edit(move |preferences| {
            preferences.wallpaper = Some(wallpaper);
            Ok(())
        })
    }

    pub fn edit(edit: impl FnOnce(&mut Self) -> io::Result<()>) -> io::Result<()> {
        let (path, _lock) = Self::locked_path()?;
        let (mut preferences, corrupt) = Self::read_profile(&path)?;
        edit(&mut preferences)?;
        preferences.normalize_and_validate()?;
        if let Some(raw) = corrupt {
            let directory = path.parent().expect("preferences directory");
            let mut damaged = tempfile::Builder::new()
                .prefix("session.corrupt-")
                .suffix(".json")
                .tempfile_in(directory)?;
            damaged.write_all(&raw)?;
            damaged.as_file().sync_all()?;
            damaged.keep().map_err(|error| error.error)?;
        }
        Self::write_path(&path, &preferences)?;
        if let Err(error) = Self::write_path(&path.with_extension("last-good.json"), &preferences) {
            eprintln!("Unable to refresh preferences backup: {error}");
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContextPalette {
    pub surface: [u8; 3],
    pub row: [u8; 3],
    pub text: [u8; 3],
    pub muted: [u8; 3],
    pub disabled: [u8; 3],
    pub divider: [u8; 3],
    pub hover: [u8; 3],
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScreenshotPalette {
    pub surface: [u8; 3],
    pub text: [u8; 3],
    pub border: [u8; 3],
    pub accent: [u8; 3],
    pub selection: [u8; 3],
    pub shade: [u8; 3],
}

/// Semantic colors for the trusted session lock. Themes without an
/// explicit lock palette inherit their existing surface and accent tokens.
#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LockPalette {
    pub surface: [u8; 3],
    pub account: [u8; 3],
    pub text: [u8; 3],
    pub muted: [u8; 3],
    pub border: [u8; 3],
    pub accent: [u8; 3],
    pub on_accent: [u8; 3],
    pub shade: [u8; 3],
    #[serde(default)]
    pub error: Option<[u8; 3]>,
}

impl LockPalette {
    pub fn error_color(&self) -> [u8; 3] {
        fn luminance(rgb: [u8; 3]) -> f64 {
            let linear = rgb.map(|c| {
                let c = f64::from(c) / 255.;
                if c <= 0.04045 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            });
            0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2]
        }
        let bg = luminance(self.surface);
        let contrast = |color| {
            let fg = luminance(color);
            (fg.max(bg) + 0.05) / (fg.min(bg) + 0.05)
        };
        if let Some(error) = self.error.filter(|&color| contrast(color) >= 4.5) {
            return error;
        }
        // Select a readable semantic error on light/dark custom surfaces.
        let dark = [124, 0, 24];
        let light = [255, 190, 195];
        let best = if contrast(dark) >= contrast(light) {
            dark
        } else {
            light
        };
        if contrast(best) >= 4.5 {
            best
        } else if contrast([0, 0, 0]) >= contrast([255, 255, 255]) {
            [0, 0, 0]
        } else {
            [255, 255, 255]
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NotificationLayout {
    pub width: i32,
    pub min_height: i32,
    pub margin: i32,
    pub gap: i32,
    pub padding: i32,
    pub radius: i32,
    pub icon_size: i32,
    pub icon_radius: i32,
    pub close_size: i32,
    pub metadata_font: i32,
    pub time_font: i32,
    pub title_font: i32,
    pub body_font: i32,
    pub action_font: i32,
    pub action_height: i32,
    pub action_radius: i32,
    pub content_gap: i32,
    pub action_gap: i32,
    pub max_title_lines: u8,
    pub max_body_lines: u8,
    pub max_action_rows: u8,
    pub shadow_offset: i32,
    pub font_family: String,
}

impl NotificationLayout {
    pub fn validate(&self) -> io::Result<()> {
        if !(180..=640).contains(&self.width)
            || !(64..=240).contains(&self.min_height)
            || !(0..=48).contains(&self.margin)
            || !(4..=32).contains(&self.gap)
            || !(6..=32).contains(&self.padding)
            || !(0..=48).contains(&self.radius)
            || !(24..=64).contains(&self.icon_size)
            || !(0..=self.icon_size / 2).contains(&self.icon_radius)
            || !(16..=40).contains(&self.close_size)
            || [
                self.metadata_font,
                self.time_font,
                self.title_font,
                self.body_font,
                self.action_font,
            ]
            .iter()
            .any(|size| !(9..=28).contains(size))
            || !(24..=64).contains(&self.action_height)
            || !(0..=self.action_height / 2).contains(&self.action_radius)
            || !(4..=24).contains(&self.content_gap)
            || !(2..=24).contains(&self.action_gap)
            || !(1..=3).contains(&self.max_title_lines)
            || !(1..=6).contains(&self.max_body_lines)
            || !(1..=4).contains(&self.max_action_rows)
            || !(0..=8).contains(&self.shadow_offset)
            || self.width
                < self.padding * 2 + self.icon_size + self.content_gap + self.close_size + 32
            || self.font_family.is_empty()
            || self.font_family.len() > 128
            || !self
                .font_family
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, ' ' | ',' | '-'))
        {
            return Err(io::Error::other("Invalid notification layout"));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NotificationPalette {
    pub surface: [u8; 3],
    pub text: [u8; 3],
    pub muted: [u8; 3],
    pub body: [u8; 3],
    pub border: [u8; 3],
    pub icon: [u8; 3],
    pub close: [u8; 3],
    pub action: [u8; 3],
    pub accent: [u8; 3],
    pub success: [u8; 3],
    pub warning: [u8; 3],
    pub error: [u8; 3],
    pub warning_surface: [u8; 3],
    pub error_surface: [u8; 3],
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NotificationStyle {
    pub layout: Option<NotificationLayout>,
    pub palette: Option<NotificationPalette>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Scheme {
    Light,
    Dark,
}

impl Scheme {
    pub fn setting(self) -> &'static str {
        match self {
            Self::Dark => "prefer-dark",
            Self::Light => "prefer-light",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Control {
    Close,
    Maximize,
    Minimize,
}

#[derive(Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct WindowStyle {
    pub title: Option<[u8; 3]>,
    pub hover: Option<[u8; 3]>,
    pub font: Option<String>,
    pub size: Option<u8>,
    pub weight: Option<u16>,
    pub title_font: Option<String>,
    pub title_size: Option<u8>,
    pub title_weight: Option<u16>,
    pub left: bool,
    pub controls: Option<[Control; 3]>,
}

impl WindowStyle {
    /// Physical left-to-right order, shared by rendering and hit testing.
    pub fn order(&self) -> [Control; 3] {
        self.controls
            .unwrap_or([Control::Minimize, Control::Maximize, Control::Close])
    }
    pub fn origin(&self, width: i32, button: i32) -> i32 {
        if self.left { 0 } else { width - 3 * button }
    }
}

impl Theme {
    pub fn scheme(&self) -> Scheme {
        self.scheme.unwrap_or_else(|| {
            let [r, g, b] = self.surface.map(u32::from);
            if 2126 * r + 7152 * g + 722 * b < 1280000 {
                Scheme::Dark
            } else {
                Scheme::Light
            }
        })
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Theme {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheme: Option<Scheme>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<WindowStyle>,
    pub surface: [u8; 3],
    pub on_surface: [u8; 3],
    pub accent: [u8; 3],
    #[serde(rename = "on_accent")]
    pub _on_accent: [u8; 3],
    pub panel_surface: Option<[u8; 3]>,
    pub panel_ink: Option<[u8; 3]>,
    pub context_menu: Option<ContextPalette>,
    pub screenshot: Option<ScreenshotPalette>,
    pub session_lock: Option<LockPalette>,
    pub notifications: Option<NotificationStyle>,
    pub wallpaper: Option<PathBuf>,
    pub cursor_theme: Option<PathBuf>,
    pub desktop_labels: Option<DesktopLabelStyle>,
    #[serde(default = "theme_version")]
    pub version: u32,
    pub name: Option<String>,
}

fn theme_version() -> u32 {
    1
}

/// Readable desktop captions, independent of the wallpaper and UI surface.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DesktopLabelStyle {
    pub text: [u8; 3],
    pub shadow: [u8; 3],
    pub shadow_width: f64,
}
impl Default for DesktopLabelStyle {
    fn default() -> Self {
        Self {
            text: [255; 3],
            shadow: [0; 3],
            shadow_width: 1.25,
        }
    }
}

impl DesktopLabelStyle {
    /// Treat text/shadow as a contrast pair, choosing the clearer orientation
    /// on the actual wallpaper behind the caption.
    pub fn on_background(mut self, background: [u8; 3]) -> Self {
        if contrast_ratio(self.shadow, background) > contrast_ratio(self.text, background) {
            std::mem::swap(&mut self.text, &mut self.shadow);
        }
        self
    }
}

pub fn contrast_ratio(a: [u8; 3], b: [u8; 3]) -> f64 {
    fn luminance(rgb: [u8; 3]) -> f64 {
        let v = rgb.map(|c| {
            let c = f64::from(c) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2]
    }
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

// Readers of appearance must tolerate fields introduced by newer settings.
// Keep the full schema strict for writers so unknown data is never dropped.
fn selected_theme(file: &std::path::Path) -> io::Result<Option<PathBuf>> {
    #[derive(Deserialize)]
    struct Appearance {
        theme: Option<PathBuf>,
    }
    let read = |file: &std::path::Path| -> io::Result<Option<PathBuf>> {
        Ok(serde_json::from_slice::<Appearance>(&std::fs::read(file)?)?.theme)
    };
    match read(file) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => read(&file.with_extension("last-good.json")),
        result => result,
    }
}

/// Preference selection wins over the immutable launch-time fallback.
/// An empty UWU_BASE_THEME explicitly means the built-in theme.
pub fn active_theme_path() -> Option<PathBuf> {
    path()
        .and_then(|file| selected_theme(&file))
        .ok()
        .flatten()
        .or_else(fallback_theme_path)
}

/// Resolve the launch-time fallback without reading preferences a second time.
pub fn fallback_theme_path() -> Option<PathBuf> {
    std::env::var_os("UWU_BASE_THEME")
        .or_else(|| std::env::var_os("UWU_THEME"))
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .map(|path| {
            if path.is_dir() {
                path.join("theme.json")
            } else {
                path
            }
        })
}

impl Theme {
    pub fn builtin() -> Self {
        serde_json::from_str(include_str!("../../../Design/PinkPie/theme.json"))
            .expect("valid bundled theme")
    }

    pub fn active() -> io::Result<Self> {
        active_theme_path()
            .as_deref()
            .map(read_theme)
            .unwrap_or_else(|| Ok(Self::builtin()))
    }

    pub fn desktop_label_style(&self) -> DesktopLabelStyle {
        self.desktop_labels.unwrap_or_default()
    }

    /// Stable semantic palette anchors used by the built-in settings layout.
    /// New components should consume semantic tokens directly.
    pub fn ui_roles(&self) -> [[u8; 3]; 12] {
        let c = self.context_palette();
        let s = self.screenshot_palette();
        [
            self.surface,
            self.on_surface,
            self.accent,
            self._on_accent,
            c.surface,
            c.row,
            c.text,
            c.muted,
            c.divider,
            c.hover,
            s.selection,
            s.border,
        ]
    }

    pub fn notification_palette(&self) -> NotificationPalette {
        let context = self.context_palette();
        let screenshot = self.screenshot_palette();
        let mix = |base: [u8; 3], tint: [u8; 3], percent: u16| -> [u8; 3] {
            std::array::from_fn(|i| {
                ((u16::from(base[i]) * (100 - percent) + u16::from(tint[i]) * percent) / 100) as u8
            })
        };
        self.notifications
            .as_ref()
            .and_then(|style| style.palette)
            .unwrap_or_else(|| {
                let success = mix([49, 142, 92], self.on_surface, 30);
                let warning = mix([184, 126, 48], self.on_surface, 30);
                let error = mix([191, 66, 85], self.on_surface, 30);
                NotificationPalette {
                    surface: screenshot.surface,
                    text: screenshot.text,
                    muted: context.muted,
                    body: context.muted,
                    border: screenshot.border,
                    icon: context.hover,
                    close: context.hover,
                    action: screenshot.selection,
                    accent: screenshot.accent,
                    success,
                    warning,
                    error,
                    warning_surface: mix(screenshot.surface, warning, 9),
                    error_surface: mix(screenshot.surface, error, 12),
                }
            })
    }

    pub fn lock_palette(&self) -> LockPalette {
        let context = self.context_palette();
        self.session_lock.unwrap_or(LockPalette {
            surface: context.surface,
            account: self.surface,
            text: self.panel_ink.unwrap_or(context.text),
            muted: context.muted,
            border: context.divider,
            accent: self.accent,
            on_accent: self._on_accent,
            shade: self.on_surface,
            error: None,
        })
    }

    pub fn screenshot_palette(&self) -> ScreenshotPalette {
        let context = self.context_palette();
        self.screenshot.unwrap_or(ScreenshotPalette {
            surface: context.surface,
            text: context.text,
            border: context.divider,
            accent: self.accent,
            selection: context.hover,
            shade: self.on_surface,
        })
    }

    pub fn context_palette(&self) -> ContextPalette {
        let surface = self.panel_surface.unwrap_or(self.surface);
        let text = self.panel_ink.unwrap_or(self.on_surface);
        let blend = |base: [u8; 3], tint: [u8; 3], weight: u16| {
            std::array::from_fn(|i| {
                ((u16::from(base[i]) * (100 - weight) + u16::from(tint[i]) * weight) / 100) as u8
            })
        };
        self.context_menu.unwrap_or_else(|| ContextPalette {
            surface,
            row: self.surface,
            text,
            muted: blend(text, surface, 18),
            disabled: blend(text, surface, 52),
            divider: blend(surface, text, 20),
            hover: blend(self.surface, self.accent, 24),
        })
    }
}

pub fn read_theme(path: &std::path::Path) -> io::Result<Theme> {
    let mut theme: Theme = serde_json::from_slice(&std::fs::read(path)?)?;
    if let Some(style) = &theme.window {
        for family in [&style.font, &style.title_font].into_iter().flatten() {
            if family.trim().is_empty()
                || family.len() > 128
                || !family
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-'))
            {
                return Err(io::Error::other("Invalid font family"));
            }
        }
        if [style.size, style.title_size]
            .into_iter()
            .flatten()
            .any(|v| !(8..=32).contains(&v))
            || [style.weight, style.title_weight]
                .into_iter()
                .flatten()
                .any(|v| !(100..=900).contains(&v))
            || style
                .controls
                .is_some_and(|[a, b, c]| a == b || b == c || a == c)
        {
            return Err(io::Error::other("Invalid window style"));
        }
    }
    if theme.version != theme_version() {
        return Err(io::Error::other("Unsupported theme version"));
    }
    if let Some(layout) = theme
        .notifications
        .as_ref()
        .and_then(|style| style.layout.as_ref())
    {
        layout.validate()?;
    }
    if let Some(style) = theme.desktop_labels
        && (!(0.8..=2.0).contains(&style.shadow_width)
            || contrast_ratio(style.text, style.shadow) < 4.5)
    {
        return Err(io::Error::other(
            "Desktop labels require contrasting text/shadow and a thin shadow width",
        ));
    }
    if let Some(wallpaper) = &mut theme.wallpaper {
        *wallpaper = path
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .join(&*wallpaper);
    }
    Ok(theme)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_label_defaults_have_strong_contrast() {
        let style = Theme::builtin().desktop_label_style();
        assert!(contrast_ratio(style.text, style.shadow) >= 7.0);
        assert_eq!(style.on_background([255; 3]).text, [0; 3]);
        assert_eq!(style.on_background([0; 3]).text, [255; 3]);
        let encoded = serde_json::to_string(&Theme::builtin()).unwrap();
        let decoded: Theme = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.version, 1);
        assert_eq!(decoded.ui_roles(), Theme::builtin().ui_roles());
    }

    #[test]
    fn notification_preferences_keep_lifetime_when_disabled_and_migrate_legacy() {
        let mut prefs = Preferences::decode(br#"{"notification_timeout":"disabled"}"#).unwrap();
        assert!(prefs.notifications_are_disabled());
        assert_eq!(prefs.notification_seconds(), 5);
        prefs.notifications_disabled = false;
        prefs.notification_timeout = NotificationTimeout::Seconds(17);
        prefs.notifications_disabled = true;
        assert_eq!(
            prefs.effective_notification_timeout(),
            NotificationTimeout::Disabled
        );
        let mut prefs = Preferences::decode(&serde_json::to_vec(&prefs).unwrap()).unwrap();
        assert_eq!(prefs.notification_seconds(), 17);
        prefs.notifications_disabled = false;
        assert_eq!(
            prefs.effective_notification_timeout(),
            NotificationTimeout::Seconds(17)
        );
        assert_eq!(
            Preferences::decode(br#"{"notification_timeout":"never"}"#)
                .unwrap()
                .notification_seconds(),
            0
        );
        assert!(Preferences::decode(br#"{"notification_timeout":{"seconds":86401}}"#).is_err());
    }

    #[test]
    fn built_in_notification_palettes_follow_each_theme() {
        for json in [
            include_str!("../../../Design/PinkPie/theme.json"),
            include_str!("../../../Design/PinkPie/Themes/BlueSea.json"),
            include_str!("../../../Design/PinkPie/Themes/DarkOcean.json"),
            include_str!("../../../Design/PinkPie/Themes/ShadowPink.json"),
        ] {
            let theme: Theme = serde_json::from_str(json).unwrap();
            let palette = theme.notification_palette();
            assert_eq!(
                Some(palette),
                theme.notifications.as_ref().and_then(|style| style.palette)
            );
            assert_ne!(palette.surface, palette.text);
            assert_ne!(palette.surface, palette.body);
            assert_ne!(palette.error_surface, palette.warning_surface);
        }
        let theme: Theme = serde_json::from_str(r#"{"surface":[17,36,57],"on_surface":[178,213,237],"accent":[128,197,243],"on_accent":[17,36,57]}"#).unwrap();
        let palette = theme.notification_palette();
        assert_eq!(palette.surface, theme.surface);
        assert_eq!(palette.text, theme.on_surface);
        assert_eq!(palette.accent, theme.accent);
    }

    #[test]
    fn legacy_layout_binding_keeps_precedence_over_the_screenshot_default() {
        let mut keyboard = Keyboard::session_defaults();
        let original = keyboard.screenshot_shortcut();
        keyboard.set_layout_shortcut(None, Some(original.clone()));
        assert!(keyboard.validate().is_ok());
        assert!(
            !keyboard.matches_screenshot_shortcut(u32::from(original.keycode), original.modifiers)
        );
        let fallback = keyboard.screenshot_shortcut();
        assert!(
            keyboard.matches_screenshot_shortcut(u32::from(fallback.keycode), fallback.modifiers)
        );
        keyboard.screenshot_shortcut = Some(original);
        assert!(keyboard.validate().is_err());
    }

    #[test]
    fn deleted_shortcuts_stay_deleted_after_profile_reload() {
        let mut kb = Keyboard::session_defaults();
        kb.explicit_bindings = true;
        kb.bindings.clear();
        kb.set_layout_shortcut(None, None);
        let raw = serde_json::to_vec(&serde_json::json!({"keyboard": kb})).unwrap();
        let mut loaded = Preferences::decode(&raw).unwrap().keyboard.unwrap();
        loaded.apply_default_layout_shortcut();
        assert!(loaded.bindings.is_empty());
        assert!(loaded.layout_shortcut_preset().is_none());
    }

    #[test]
    fn old_keyboard_config_and_chosen_shortcut_keep_unrelated_options() {
        let mut keyboard: Keyboard = serde_json::from_str(
            r#"{"layouts":"us,ru","options":"terminate:ctrl_alt_bksp,grp:alt_shift_toggle","repeat_delay_ms":200,"repeat_rate":25}"#,
        ).unwrap();
        assert_eq!(
            keyboard.layout_pairs().collect::<Vec<_>>(),
            [("us", ""), ("ru", "")]
        );
        let shortcut = Shortcut {
            symbol: None,
            keycode: 72,
            modifiers: Modifiers {
                ctrl: true,
                ..Default::default()
            },
            label: "Ctrl+F6".into(),
        };
        keyboard.set_layout_shortcut(None, Some(shortcut.clone()));
        assert_eq!(keyboard.options, "terminate:ctrl_alt_bksp");
        assert!(
            keyboard
                .shortcut
                .as_ref()
                .is_some_and(|saved| *saved == shortcut)
        );
        assert!(keyboard.validate().is_ok());
        keyboard.set_layout_shortcut(Some("grp:ctrl_shift_toggle"), None);
        assert_eq!(
            keyboard.options,
            "terminate:ctrl_alt_bksp,grp:ctrl_shift_toggle"
        );
        assert!(keyboard.shortcut.is_none());
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::*;
    #[test]
    fn damaged_preferences_use_valid_backup() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("session.json");
        let preferences = Preferences {
            wallpaper: Some(PathBuf::from("/tmp/wallpaper.png")),
            ..Default::default()
        };
        Preferences::write_path(&path.with_extension("last-good.json"), &preferences).unwrap();
        std::fs::write(&path, b"broken json").unwrap();
        assert_eq!(
            Preferences::load_path(&path).unwrap().wallpaper,
            preferences.wallpaper
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"broken json");
    }
    #[test]
    fn explicit_reset_preserves_invalid_primary_and_backup() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("session.json");
        std::fs::write(&path, b"broken primary").unwrap();
        std::fs::write(path.with_extension("last-good.json"), b"broken backup").unwrap();
        let saved = Preferences::reset_path(&path).unwrap();
        assert_eq!(saved.len(), 2);
        assert_eq!(std::fs::read(&saved[0]).unwrap(), b"broken primary");
        assert_eq!(std::fs::read(&saved[1]).unwrap(), b"broken backup");
        assert!(Preferences::load_path(&path).is_ok());
    }
}

#[test]
fn appearance_survives_schema_changes_and_atomic_switches() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("session.json");
    for name in ["ShadowPink", "BlueSea", "DarkOcean"] {
        let next = dir.path().join("new");
        let json = serde_json::json!({"theme":name,"future":true,"pointer":{"future":1}});
        std::fs::write(&next, json.to_string()).unwrap();
        std::fs::rename(next, &file).unwrap();
        assert_eq!(selected_theme(&file).unwrap(), Some(PathBuf::from(name)));
        assert!(Preferences::decode(json.to_string().as_bytes()).is_err());
    }
    std::fs::copy(&file, file.with_extension("last-good.json")).unwrap();
    std::fs::write(&file, "{").unwrap();
    assert_eq!(
        selected_theme(&file).unwrap(),
        Some(PathBuf::from("DarkOcean"))
    );
    std::fs::write(&file, "{}").unwrap();
    assert_eq!(selected_theme(&file).unwrap(), None);
}

impl Theme {
    /// App-local rules also cover menus detached from their originating combo.
    pub fn controls_css(&self) -> String {
        let c = self.context_palette();
        let mut css = include_str!("controls.css").to_owned();
        for (role, [r, g, b]) in [
            ("PANEL", c.surface),
            ("ROW", c.row),
            ("TEXT", c.text),
            ("MUTED", c.disabled),
            ("LINE", c.divider),
            ("HOVER", c.hover),
            ("ACCENT", self.accent),
        ] {
            css = css.replace(role, &format!("#{r:02x}{g:02x}{b:02x}"));
        }
        css
    }
}
