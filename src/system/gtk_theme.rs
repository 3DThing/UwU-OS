use std::{fmt::Write as _, fs, io, path::PathBuf, process::Command};

use tempfile::{NamedTempFile, TempDir};
use uwu_preferences::Theme;

const NAME: &str = "UwU-Session";

/// Module installed next to the session binaries; it raises the generated
/// palette above host user CSS. Optional: without it applications still get
/// the palette through GTK_THEME.
fn gtk_module_path() -> Option<PathBuf> {
    let path = std::env::current_exe()
        .ok()?
        .parent()?
        .join("libuwu-gtk-theme.so");
    path.is_file().then_some(path)
}

pub struct GtkTheme {
    prefix: TempDir,
    palette: Option<(
        [[u8; 3]; 12],
        uwu_preferences::Scheme,
        Option<uwu_preferences::WindowStyle>,
    )>,
}

impl GtkTheme {
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            prefix: tempfile::Builder::new()
                .prefix("uwu-gtk-")
                .tempdir_in(gio::glib::user_runtime_dir())?,
            palette: None,
        })
    }

    pub fn update(&mut self, theme: &Theme) -> io::Result<()> {
        let palette = theme.ui_roles();
        let key = (palette, theme.scheme(), theme.window.clone());
        if self.palette.as_ref() == Some(&key) {
            return Ok(());
        }
        let dark = theme.scheme() == uwu_preferences::Scheme::Dark;
        let mut colors = String::new();
        for (names, [red, green, blue]) in [
            (
                &[
                    "theme_bg_color",
                    "theme_base_color",
                    "window_bg_color",
                    "view_bg_color",
                    "headerbar_bg_color",
                    "popover_bg_color",
                    "dialog_bg_color",
                ][..],
                theme.surface,
            ),
            (
                &[
                    "theme_fg_color",
                    "theme_text_color",
                    "window_fg_color",
                    "view_fg_color",
                    "headerbar_fg_color",
                    "popover_fg_color",
                    "dialog_fg_color",
                ][..],
                theme.on_surface,
            ),
            (
                &["theme_selected_bg_color", "accent_bg_color", "accent_color"][..],
                theme.accent,
            ),
            (
                &["theme_selected_fg_color", "accent_fg_color"][..],
                theme._on_accent,
            ),
        ] {
            for name in names {
                writeln!(
                    colors,
                    "@define-color {name} #{red:02x}{green:02x}{blue:02x};"
                )
                .expect("writing to a String");
            }
        }
        colors.push_str(
            "
            .background, headerbar, .titlebar, popover.background, .view, textview > text, entry {
                background-color: @theme_bg_color;
                color: @theme_fg_color;
            }
            headerbar, .titlebar { background-image: none; }
            window.background:backdrop {
                background-color: @theme_bg_color;
                color: @theme_fg_color;
            }
            headerbar:backdrop, .titlebar:backdrop {
                background-color: mix(@theme_bg_color, @theme_fg_color, 0.10);
                background-image: none;
                color: mix(@theme_fg_color, @theme_bg_color, 0.24);
                box-shadow: none;
            }
            headerbar:backdrop button, .titlebar:backdrop button {
                color: mix(@theme_fg_color, @theme_bg_color, 0.24);
            }
            selection, .view:selected, row:selected {
                background-color: @theme_selected_bg_color;
                color: @theme_selected_fg_color;
            }
            ",
        );
        if let Some(style) = &theme.window {
            if let Some([r, g, b]) = style.hover {
                let _ = writeln!(
                    colors,
                    "button:hover {{ background-image: none; background-color: #{r:02x}{g:02x}{b:02x}; }}"
                );
            }
            if let Some([r, g, b]) = style.title {
                let _ = writeln!(
                    colors,
                    "headerbar .title {{ color: #{r:02x}{g:02x}{b:02x}; }}"
                );
            }
            for (selector, family, size, weight) in [
                ("window", &style.font, style.size, style.weight),
                (
                    "headerbar .title",
                    &style.title_font,
                    style.title_size,
                    style.title_weight,
                ),
            ] {
                if let Some(f) = family {
                    let _ = writeln!(colors, "{selector} {{ font-family: \"{f}\"; }}");
                }
                if let Some(n) = size {
                    let _ = writeln!(colors, "{selector} {{ font-size: {n}px; }}");
                }
                if let Some(n) = weight {
                    let _ = writeln!(colors, "{selector} {{ font-weight: {n}; }}");
                }
            }
        }
        let theme_dir = self.prefix.path().join("share/themes").join(NAME);
        for (version, resource, variant) in [
            // GTK3 picks the dark variant only for applications that request it,
            // so the palette file itself selects the matching stylesheet.
            (
                "gtk-3.0",
                "Adwaita",
                if dark { "gtk-dark.css" } else { "gtk.css" },
            ),
            // The GTK4 default stylesheets dispatch on prefers-color-scheme, which
            // the session does not control; import the concrete variant.
            (
                "gtk-4.0",
                "Default",
                if dark {
                    "Default-dark.css"
                } else {
                    "Default-light.css"
                },
            ),
        ] {
            let directory = theme_dir.join(version);
            fs::create_dir_all(&directory)?;
            let mut file = NamedTempFile::new_in(&directory)?;
            use io::Write as _;
            // GTK3 popup windows are transparent outside the menu's own
            // rounded node. The generic .background palette must not paint
            // the enclosing popup or its decoration behind the menu.
            let popup_css = if version == "gtk-3.0" {
                "window.background.popup, window.background.popup:backdrop { background: transparent; border: 0; box-shadow: none; outline: none; }\nwindow.csd.popup decoration, window.csd.popup decoration:backdrop, window.popup decoration, window.popup decoration:backdrop { background: transparent; border: 0; box-shadow: none; outline: none; }\nmenu, .menu { box-shadow: none; }"
            } else {
                ""
            };
            writeln!(
                file,
                "@import url(\"resource:///org/gtk/libgtk/theme/{resource}/{variant}\");\n{colors}\n{popup_css}"
            )?;
            file.persist(directory.join("gtk.css"))?;
            if version == "gtk-3.0" {
                // In-tree apps own their chrome and do not import a GTK base theme.
                self.publish(
                    "uwu.css",
                    &format!("{colors}\n{popup_css}\n{}", theme.controls_css()),
                )?;
            }
        }
        self.palette = Some(key);
        Ok(())
    }

    pub fn update_cursor(&self, name: &str) -> io::Result<()> {
        self.publish("cursor.theme", name)
    }
    pub fn publish(&self, filename: &str, name: &str) -> io::Result<()> {
        let directory = self
            .prefix
            .path()
            .join("share/themes")
            .join(NAME)
            .join("gtk-3.0");
        fs::create_dir_all(&directory)?;
        let mut file = NamedTempFile::new_in(&directory)?;
        use io::Write as _;
        writeln!(file, "{name}")?;
        file.persist(directory.join(filename))?;
        Ok(())
    }

    pub fn apply(&self, command: &mut Command) {
        let program = std::path::Path::new(command.get_program())
            .file_name()
            .and_then(|v| v.to_str());
        let native = matches!(
            program,
            Some(
                "uwu-files"
                    | "uwu-settings"
                    | "uwu-viewer"
                    | "uwu-terminal"
                    | "uwu-system-monitor"
                    | "uwu-file-chooser"
            )
        );
        if native {
            command
                .env_remove("GTK_THEME")
                .env_remove("GTK_DATA_PREFIX");
        } else {
            command
                .env("GTK_DATA_PREFIX", self.prefix.path())
                .env("GTK_THEME", NAME);
        }
        // The module raises the generated palette above any host user CSS.
        // Applications must also learn where the palette file lives.
        command.env(
            "UWU_POWER_STATUS",
            self.prefix
                .path()
                .join("share/themes")
                .join(NAME)
                .join("gtk-3.0/power.status"),
        );
        if let Some(module) = gtk_module_path() {
            let palette = self
                .prefix
                .path()
                .join("share/themes")
                .join(NAME)
                .join(if native {
                    "gtk-3.0/uwu.css"
                } else {
                    "gtk-3.0/gtk.css"
                });
            command.env("UWU_GTK_CSS", palette);
            let modules = match std::env::var_os("GTK_MODULES") {
                Some(existing) => std::env::join_paths(
                    std::env::split_paths(&existing).chain(std::iter::once(module)),
                )
                .expect("joining module paths"),
                None => module.into_os_string(),
            };
            command.env("GTK_MODULES", modules);
        }
    }
}

#[test]
fn own_apps_use_native_palette_without_gtk_theme() {
    let mut t = GtkTheme::new().unwrap();
    t.update(&Theme::builtin()).unwrap();
    let dir = t.prefix.path().join("share/themes/UwU-Session/gtk-3.0");
    let native = fs::read_to_string(dir.join("uwu.css")).unwrap();
    assert!(native.contains("combobox button"));
    assert!(!native.contains("@import"));
    assert!(
        fs::read_to_string(dir.join("gtk.css"))
            .unwrap()
            .contains("@import")
    );
    for program in [
        "uwu-files",
        "uwu-settings",
        "uwu-viewer",
        "uwu-terminal",
        "uwu-system-monitor",
        "uwu-file-chooser",
        "external",
    ] {
        let mut command = Command::new(program);
        t.apply(&mut command);
        let theme = command
            .get_envs()
            .find(|(k, _)| *k == "GTK_THEME")
            .unwrap()
            .1;
        assert_eq!(theme.is_some(), program == "external");
    }
}
