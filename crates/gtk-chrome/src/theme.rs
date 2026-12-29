use std::{
    cell::RefCell,
    fs,
    path::{Path, PathBuf},
};

use gtk::{gdk, glib, prelude::*};

const CSS: &str = include_str!("../../../Design/PinkPie/file-manager.css");
// Structural chrome is not a palette override. Keep this last even when
// loading a theme saved with an older copy of file-manager.css.
const POPUP_FRAME: &str = include_str!("popup-frame.css");
const PALETTE: &str = include_str!("../../../Design/PinkPie/file-manager-palette.css");
const LAYOUT: &str = include_str!("../../../Design/PinkPie/file-manager.json");

#[derive(serde::Deserialize)]
pub struct Layout {
    pub window_width: i32,
    pub window_height: i32,
    pub window_horizontal_reserve: i32,
    pub window_vertical_reserve: i32,
    pub tile_width: i32,
    pub tile_padding: i32,
    pub tile_gap: i32,
    pub tile_row_gap: i32,
    pub tile_icon_size: i32,
    pub tile_icon_slot_height: i32,
    pub sidebar_icon_size: i32,
    pub control_gap: i32,
    pub sidebar_icon_gap: i32,
    pub address_width_chars: i32,
}

fn palette_css(palette: &uwu_preferences::Theme) -> String {
    use std::fmt::Write;
    let context = palette.context_palette();
    let mut css = String::new();
    let [ram, disk, network, gpu, danger] = match palette.scheme() {
        uwu_preferences::Scheme::Light => [
            [117, 76, 165],
            [164, 84, 25],
            [18, 116, 100],
            [43, 102, 168],
            [170, 39, 65],
        ],
        uwu_preferences::Scheme::Dark => [
            [203, 172, 255],
            [255, 184, 121],
            [114, 221, 192],
            [136, 194, 255],
            [255, 148, 165],
        ],
    };
    let readable = |color| {
        if uwu_preferences::contrast_ratio(color, palette.surface) >= 3.0 {
            color
        } else {
            palette.on_surface
        }
    };
    for (name, [r, g, b]) in [
        ("chart_cpu", readable(palette.accent)),
        ("chart_ram", readable(ram)),
        ("chart_disk", readable(disk)),
        ("chart_network", readable(network)),
        ("chart_gpu", readable(gpu)),
        ("danger", readable(danger)),
        ("surface", palette.surface),
        ("chrome", palette.panel_surface.unwrap_or(palette.surface)),
        ("ink", palette.on_surface),
        ("accent", palette.accent),
        ("on_accent", palette._on_accent),
        ("menu_surface", context.surface),
        ("menu_row", context.row),
        ("menu_text", context.text),
        ("menu_muted", context.muted),
        ("menu_disabled", context.disabled),
        ("menu_divider", context.divider),
        ("menu_hover", context.hover),
    ] {
        writeln!(css, "@define-color files_{name} #{r:02x}{g:02x}{b:02x};").unwrap();
    }
    css.push_str(&palette.controls_css());
    css
}

fn optional_file(directory: &Path, name: &str) -> std::io::Result<Option<String>> {
    match fs::read_to_string(directory.join(name)) {
        Ok(content) => Ok(Some(content)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn candidate(path: &Path) -> Result<String, Box<dyn std::error::Error>> {
    let directory = path.parent().unwrap_or_else(|| Path::new("."));
    let palette = uwu_preferences::read_theme(path)?;
    // The distributed stylesheet is a baseline, not a user color override.
    let overrides = optional_file(directory, "file-manager.css")?
        .filter(|css| css.trim() != CSS.trim())
        .unwrap_or_default();
    Ok(format!(
        "{CSS}\n{}\n{PALETTE}\n{overrides}",
        palette_css(&palette)
    ))
}

pub fn active_path() -> Option<PathBuf> {
    uwu_preferences::active_theme_path()
}

pub fn layout(path: Option<&Path>) -> Layout {
    if let Some(directory) = path.and_then(Path::parent) {
        let custom = optional_file(directory, "file-manager.json")
            .map_err(Box::<dyn std::error::Error>::from)
            .and_then(|text| {
                text.map(|text| serde_json::from_str::<Layout>(&text))
                    .transpose()
                    .map_err(Into::into)
            });
        match custom {
            Ok(Some(layout))
                if [
                    layout.window_width,
                    layout.window_height,
                    layout.tile_width,
                    layout.tile_icon_size,
                    layout.tile_icon_slot_height,
                    layout.sidebar_icon_size,
                ]
                .iter()
                .all(|value| (1..=4096).contains(value))
                    && (1..=128).contains(&layout.address_width_chars)
                    && (0..=512).contains(&layout.window_horizontal_reserve)
                    && (0..=512).contains(&layout.window_vertical_reserve)
                    && [
                        layout.tile_padding,
                        layout.tile_gap,
                        layout.tile_row_gap,
                        layout.control_gap,
                        layout.sidebar_icon_gap,
                    ]
                    .iter()
                    .all(|value| (0..=128).contains(value)) =>
            {
                return layout;
            }
            Ok(None) => {}
            Ok(Some(_)) => eprintln!("Размеры оформления Лапки выходят за допустимые пределы"),
            Err(error) => eprintln!("Размеры оформления Лапки: {error}"),
        }
    }
    serde_json::from_str(LAYOUT).expect("Invalid built-in file manager layout")
}

pub struct Theme {
    screen: gdk::Screen,
    provider: RefCell<Option<gtk::CssProvider>>,
}

impl Theme {
    fn apply(&self, css: &str) -> Result<(), glib::Error> {
        let provider = gtk::CssProvider::new();
        let css = format!("{css}\n{POPUP_FRAME}");
        provider.load_from_data(css.as_bytes())?;
        if let Some(previous) = self.provider.replace(Some(provider.clone())) {
            gtk::StyleContext::remove_provider_for_screen(&self.screen, &previous);
        }
        gtk::StyleContext::add_provider_for_screen(
            &self.screen,
            &provider,
            // The DE-selected stylesheet also takes precedence over the host user theme.
            gtk::STYLE_PROVIDER_PRIORITY_USER + 2,
        );
        Ok(())
    }

    fn reload(&self, path: &Path) {
        if let Err(error) = candidate(path).and_then(|css| self.apply(&css).map_err(Into::into)) {
            eprintln!("Оформление Лапки {}: {error}", path.display());
        }
    }
}

pub struct Monitor {
    _watch: std::rc::Rc<uwu_gtk_shortcuts::appearance::Watch>,
    pub icons: IconCallback,
}

pub fn install(path: Option<PathBuf>) -> Monitor {
    let theme = Theme {
        screen: gdk::Screen::default().expect("No GTK screen"),
        provider: RefCell::new(None),
    };
    let builtin = uwu_preferences::Theme::builtin();
    theme
        .apply(&format!("{CSS}\n{}\n{PALETTE}", palette_css(&builtin)))
        .expect("Invalid built-in file manager CSS");
    if let Some(path) = path.as_deref() {
        theme.reload(path);
    }
    let icons: IconCallback = Default::default();
    let callback = icons.clone();
    let watch = uwu_gtk_shortcuts::appearance::Watch::new(move |path| {
        if let Some(update) = callback.borrow().as_ref() {
            update(path);
        }
        if let Some(path) = path {
            theme.reload(path);
        } else if let Err(error) = theme.apply(&format!(
            "{CSS}\n{}\n{PALETTE}",
            palette_css(&uwu_preferences::Theme::builtin())
        )) {
            eprintln!("Оформление Лапки: {error}");
        }
    });
    Monitor {
        _watch: watch,
        icons,
    }
}

#[test]
#[ignore = "requires GTK display"]
fn file_manager_replaces_palette() {
    gtk::init().unwrap();
    let theme = Theme {
        screen: gdk::Screen::default().unwrap(),
        provider: RefCell::new(None),
    };
    let widget = gtk::Label::new(None);
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Design/PinkPie");
    for name in [
        "Themes/ShadowPink.json",
        "theme.json",
        "Themes/DarkOcean.json",
        "Themes/BlueSea.json",
    ] {
        let path = root.join(name);
        let expected = uwu_preferences::read_theme(&path).unwrap();
        theme.reload(&path);
        for (key, rgb) in [
            ("files_surface", expected.surface),
            ("files_ink", expected.on_surface),
        ] {
            let color = widget.style_context().lookup_color(key).unwrap();
            assert_eq!(
                [color.red(), color.green(), color.blue()].map(|v| (v * 255.).round() as u8),
                rgb
            );
        }
        // The inline editor must cover the original caption painted by GTK.
        let window = gtk::OffscreenWindow::new();
        window.style_context().add_class("files-window");
        let entry = gtk::Entry::new();
        entry.set_has_frame(false);
        entry.style_context().add_class("files-name-entry");
        entry.style_context().add_class("files-cell-name");
        entry.style_context().add_class("files-grid-name");
        window.add(&entry);
        let context = entry.style_context();
        let selected = context.lookup_color("files_selected").unwrap();
        for state in [gtk::StateFlags::NORMAL, gtk::StateFlags::FOCUSED] {
            context.set_state(state);
            let mut surface =
                gtk::cairo::ImageSurface::create(gtk::cairo::Format::ARgb32, 1, 1).unwrap();
            let cr = gtk::cairo::Context::new(&surface).unwrap();
            gtk::render_background(&context, &cr, 0., 0., 1., 1.);
            drop(cr);
            let pixel = u32::from_ne_bytes(surface.data().unwrap()[..4].try_into().unwrap());
            assert_eq!(pixel >> 24, 255, "{name}: {state:?}");
            for (shift, channel) in [
                (16, selected.red()),
                (8, selected.green()),
                (0, selected.blue()),
            ] {
                let actual = ((pixel >> shift) & 255) as i32;
                assert!(
                    (actual - (channel * 255.).round() as i32).abs() <= 1,
                    "{name}: {state:?}"
                );
            }
        }
    }
}

pub type IconCallback = std::rc::Rc<RefCell<Option<Box<dyn Fn(Option<&Path>)>>>>;
