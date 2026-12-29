use std::{
    fs,
    path::{Path, PathBuf},
};

use gtk::{gdk, glib, prelude::*};
use serde::{Deserialize, Serialize};

const THEME: &str = include_str!("../../../Design/PinkPie/terminal.json");
const CSS: &str = include_str!("../../../Design/PinkPie/terminal.css");

#[derive(Clone, Deserialize)]
pub struct Theme {
    pub width: i32,
    pub height: i32,
    pub horizontal_reserve: i32,
    pub vertical_reserve: i32,
    pub tab_strip_width: i32,
    pub font: String,
    pub name: String,
    pub cursor_blink: bool,
    chrome: String,
    surface: String,
    control: String,
    active_tab: String,
    ink: String,
    close: String,
    action: String,
    on_action: String,
    muted: String,
    field: String,
    outline: String,
    divider: String,
    serial_input: String,
    text: String,
    background: String,
    cursor: String,
    selection: String,
    ansi: [String; 16],
}

fn optional(dir: Option<&Path>, file: &str) -> std::io::Result<Option<String>> {
    match dir.map(|dir| fs::read_to_string(dir.join(file))) {
        Some(Ok(text)) => Ok(Some(text)),
        Some(Err(error)) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(None),
    }
}

impl Theme {
    pub fn load(
        path: Option<&Path>,
    ) -> Result<(Self, gtk::CssProvider), Box<dyn std::error::Error>> {
        use serde_json::{Map, Value};

        let dir = path.and_then(Path::parent);
        let controls;
        let mut values: Map<String, Value> = serde_json::from_str(THEME)?;
        {
            let p = path
                .map(uwu_preferences::read_theme)
                .transpose()?
                .unwrap_or_else(uwu_preferences::Theme::builtin);
            controls = p.controls_css();
            let css = |[r, g, b]: [u8; 3]| Value::String(format!("#{r:02x}{g:02x}{b:02x}"));
            let tint = |weight| {
                std::array::from_fn(|i| {
                    ((u16::from(p.surface[i]) * (100 - weight) + u16::from(p.accent[i]) * weight)
                        / 100) as u8
                })
            };
            for (name, value) in [
                ("surface", p.surface),
                ("background", p.surface),
                ("chrome", p.panel_surface.unwrap_or(p.surface)),
                ("ink", p.on_surface),
                ("text", p.on_surface),
                ("cursor", p.accent),
                ("control", tint(12)),
                ("active_tab", tint(24)),
                ("selection", tint(24)),
                ("close", tint(18)),
                ("action", p.accent),
                ("on_action", p._on_accent),
                ("muted", p.on_surface),
                ("field", tint(7)),
                ("outline", tint(28)),
                ("divider", tint(28)),
                ("serial_input", tint(20)),
            ] {
                values.insert(name.into(), css(value));
            }
        }
        if let Some(name) = path
            .and_then(|file| {
                if file.file_name()? == "theme.json" {
                    dir?.file_name()
                } else {
                    file.file_stem()
                }
            })
            .and_then(|name| name.to_str())
        {
            values.insert("name".into(), Value::String(name.into()));
        }
        if let Some(data) = optional(dir, "terminal.json")?
            && data.trim() != THEME.trim()
        {
            let overrides: Map<String, Value> = serde_json::from_str(&data)?;
            values.extend(overrides);
        }
        let theme: Self = serde_json::from_value(Value::Object(values))?;
        if !(320..=8192).contains(&theme.width)
            || !(200..=8192).contains(&theme.height)
            || !(0..=1024).contains(&theme.horizontal_reserve)
            || !(0..=1024).contains(&theme.vertical_reserve)
            || !(80..=4096).contains(&theme.tab_strip_width)
            || theme.font.trim().is_empty()
            || theme.font.contains('\0')
        {
            return Err(std::io::Error::other("Недопустимый размер окна или шрифт").into());
        }
        let mut css = String::new();
        for (name, value) in [
            ("surface", &theme.surface),
            ("chrome", &theme.chrome),
            ("control", &theme.control),
            ("active_tab", &theme.active_tab),
            ("ink", &theme.ink),
            ("close", &theme.close),
            ("action", &theme.action),
            ("on_action", &theme.on_action),
            ("muted", &theme.muted),
            ("field", &theme.field),
            ("outline", &theme.outline),
            ("divider", &theme.divider),
            ("serial_input", &theme.serial_input),
        ] {
            let rgba = gdk::RGBA::parse(value)?;
            css.push_str(&format!("@define-color murmur_{name} {rgba};\n"));
        }
        for color in theme.colors() {
            gdk::RGBA::parse(color)?;
        }
        let custom_css = optional(dir, "terminal.css")?;
        if custom_css
            .as_deref()
            .is_some_and(|css| css.trim().is_empty())
        {
            return Err(std::io::Error::other("Пустой файл terminal.css").into());
        }
        css.push_str(custom_css.as_deref().unwrap_or(CSS));
        css.push_str(&controls);
        let provider = gtk::CssProvider::new();
        provider.load_from_data(css.as_bytes())?;
        Ok((theme, provider))
    }

    pub fn settings_icon(
        dir: Option<&Path>,
    ) -> Result<gtk::gdk_pixbuf::Pixbuf, Box<dyn std::error::Error>> {
        let custom = optional(dir, "terminal-settings.svg")?;
        let svg = custom.as_deref().unwrap_or(include_str!(
            "../../../Design/PinkPie/terminal-settings.svg"
        ));
        let loader = gtk::gdk_pixbuf::PixbufLoader::with_type("svg")?;
        loader.write(svg.as_bytes())?;
        loader.close()?;
        loader
            .pixbuf()
            .ok_or_else(|| std::io::Error::other("Пустой значок настроек").into())
    }

    pub fn colors(&self) -> impl Iterator<Item = &str> {
        [&self.text, &self.background, &self.cursor, &self.selection]
            .into_iter()
            .chain(self.ansi.iter())
            .map(String::as_str)
    }
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct Settings {
    pub font: Option<String>,
    pub history: u32,
    pub cursor: i32,
    pub colors: [Option<String>; 20],
    pub uart_baud: u32,
    pub uart_timestamps: bool,
    pub ssh_accept_new: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            font: None,
            history: 10_000,
            cursor: 0,
            colors: Default::default(),
            uart_baud: 115_200,
            uart_timestamps: false,
            ssh_accept_new: false,
        }
    }
}

impl Settings {
    pub fn font<'a>(&'a self, theme: &'a Theme) -> &'a str {
        self.font
            .as_deref()
            .filter(|font| !font.trim().is_empty() && !font.contains('\0'))
            .unwrap_or(&theme.font)
    }

    pub fn colors(&self, theme: &Theme) -> [gdk::RGBA; 20] {
        let mut colors = theme.colors().zip(&self.colors).map(|(default, color)| {
            color
                .as_ref()
                .and_then(|value| gdk::RGBA::parse(value).ok())
                .unwrap_or_else(|| gdk::RGBA::parse(default).expect("validated theme color"))
        });
        std::array::from_fn(|_| colors.next().expect("20 terminal colors"))
    }
}

type ConfigError = Box<dyn std::error::Error>;

fn read<T: Default + for<'de> Deserialize<'de>>(file: &Path) -> Result<T, ConfigError> {
    match fs::read(file) {
        Ok(data) => Ok(serde_json::from_slice(&data)?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(error.into()),
    }
}

pub fn load<T: Default + for<'de> Deserialize<'de>>(file: &str) -> T {
    let path = path(file);
    read(&path).unwrap_or_else(|error| {
        eprintln!("{}: {error}", path.display());
        T::default()
    })
}

pub fn update<T: Default + Serialize + for<'de> Deserialize<'de>>(
    file: &str,
    edit: impl FnOnce(&mut T) -> std::io::Result<()>,
) -> Result<(), ConfigError> {
    let file_path = path(file);
    let dir = file_path.parent().expect("config directory");
    fs::create_dir_all(dir)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(file_path.with_extension("lock"))?;
    lock.try_lock()?;
    let mut value = read(&file_path)?;
    edit(&mut value)?;
    save(file, &value)
}

pub fn save(file: &str, value: &impl Serialize) -> Result<(), Box<dyn std::error::Error>> {
    let path = path(file);
    let dir = path.parent().expect("config directory");
    fs::create_dir_all(dir)?;
    let mut temporary = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(temporary.as_file_mut(), value)?;
    temporary.as_file().sync_all()?;
    temporary.persist(path)?;
    Ok(())
}

fn path(file: &str) -> PathBuf {
    glib::user_config_dir().join("uwuos/murmur").join(file)
}

#[test]
#[ignore = "requires GTK display"]
fn terminal_follows_system_palette() {
    gtk::init().unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Design/PinkPie");
    for file in [
        "Themes/ShadowPink.json",
        "theme.json",
        "Themes/DarkOcean.json",
        "Themes/BlueSea.json",
    ] {
        let path = root.join(file);
        let expected = uwu_preferences::read_theme(&path).unwrap();
        let (theme, _) = Theme::load(Some(&path)).unwrap();
        let colors = Settings::default().colors(&theme);
        for (color, rgb) in
            colors
                .iter()
                .zip([expected.on_surface, expected.surface, expected.accent])
        {
            assert_eq!(
                [color.red(), color.green(), color.blue()].map(|v| (v * 255.).round() as u8),
                rgb
            );
        }
    }
}
