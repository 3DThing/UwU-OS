pub(crate) mod design;
mod desktop;
pub(crate) mod dock;
mod indicators;
mod menu;
pub(crate) use menu::View as MenuView;
pub(crate) mod notifications;
pub(crate) mod osd;
pub(crate) mod panel;
mod panel_motion;
pub(crate) mod screenshot;
pub(crate) mod session_lock;
mod svg;
mod theme;
pub(crate) mod tray;
mod wallpaper;
mod window_frame;

use std::{borrow::Cow, error::Error, ffi::OsString, path::Path, sync::Arc};

use image::RgbaImage;
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            element::{
                Kind,
                texture::{TextureBuffer, TextureRenderElement},
            },
            gles::{GlesRenderer, GlesTexture},
        },
    },
    utils::{Logical, Physical, Point, Rectangle, Size, Transform},
};

use crate::shell::panel::{Panel, PanelLayout};

use theme::{Theme, load_theme, load_wallpaper, read_theme};

const MONTHS_GENITIVE: [&str; 12] = [
    "января",
    "февраля",
    "марта",
    "апреля",
    "мая",
    "июня",
    "июля",
    "августа",
    "сентября",
    "октября",
    "ноября",
    "декабря",
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    System(uwu_preferences::shortcuts::Command),
    Toggle,
    Close,
    Launch,
    LaunchApp(usize),
    LaunchPin(usize),
    MenuHome,
    MenuBrowse,
    MenuCategories,
    MenuCategory(Option<crate::system::applications::Category>),
    MenuPage(i32),
    MenuSession,
    PowerChoose(crate::system::session_power::PowerAction),
    PowerConfirm(crate::system::session_power::PowerAction),
    PowerCancel,
    LockSession,
    MenuClear,
    MenuBack,
    MenuReset,
    MenuSearch,
    MenuTab(bool),
    MenuNavigate(i32, i32),
    MenuType(char),
    MenuBackspace,
    TrayToggle(tray::Item),
    TrayClose,
    Indicator(u64),
    IndicatorPage,
    TrayRow(usize),
    TrayMonth(i32),
    TrayScroll(i32),
    TrayFocus(i32),
    TraySubmit,
    TrayCancel,
    TrayPassword(Option<char>),
    TrayVolume(i32),
    TrayFan(i32),
    LayoutCycle,
    Screenshot,
    Ignore,
    DockDismiss,
    DesktopName(dock::NameKey),
    DesktopMenu,
    ContextStep(i32),
    ContextDirection(bool),
    ContextActivate,
    DesktopCopy(bool),
    DesktopPaste,
    DesktopFiles(dock::DesktopFileAction),
    WindowMinimize,
    WindowMaximize,
    WindowFullscreen,
}

pub struct Shell {
    pub(crate) window_style: uwu_preferences::WindowStyle,
    pub open: bool,
    pub menu: crate::shell::menu::MenuState,
    pub tray: tray::Tray,
    pub dock: dock::State,
    pub screenshot: screenshot::Screenshot,
    pub(crate) notification_view: notifications::View,
    pub indicators: indicators::Items,
    command: Vec<OsString>,
}

impl Shell {
    pub fn new(command: Vec<OsString>) -> Self {
        Self {
            window_style: Default::default(),
            open: false,
            menu: Default::default(),
            tray: Default::default(),
            dock: {
                let mut dock = dock::State::default();
                if let Ok(preferences) = uwu_preferences::Preferences::load() {
                    dock.set_placement(preferences.panels.dock);
                    dock.set_behavior(
                        preferences
                            .power_mode
                            .panels(preferences.panels)
                            .dock_behavior,
                    );
                }
                dock
            },
            screenshot: {
                let mut state = screenshot::Screenshot::default();
                state.restore_options();
                state
            },
            notification_view: Default::default(),
            indicators: {
                let mut items = indicators::Items::default();
                items.configure(
                    &uwu_preferences::Preferences::load()
                        .unwrap_or_default()
                        .panels,
                );
                items
            },
            command,
        }
    }

    pub(crate) fn update_panel_visibility(
        &mut self,
        layout: &PanelLayout,
        size: Size<i32, Logical>,
        point: Option<Point<f64, Logical>>,
    ) -> bool {
        layout.set_viewport(size);
        let indicators = self.indicators.reveal_area(layout, size.w);
        let panels =
            layout.update_visibility(size, point, self.open, self.tray.open.is_some(), indicators);
        let dock = self.dock.update_visibility(size, point);
        panels || dock
    }

    pub fn hit(
        &self,
        layout: &PanelLayout,
        position: Point<f64, Logical>,
        size: Size<i32, Logical>,
    ) -> Option<Action> {
        // Popups render in front of panel controls. Hit-testing follows the same z-order.
        if self.tray.open.is_some()
            && let Some(bar) = layout.tray_rect()
        {
            let rect = self.tray.rect(bar, size);
            if rect.size.w >= 120 && rect.size.h >= 50 && rect.to_f64().contains(position) {
                let local = position - rect.loc.to_f64();
                return Some(self.tray.hit(local, rect).unwrap_or(Action::Ignore));
            }
        }
        if layout.button_rect().to_f64().contains(position) {
            Some(Action::Toggle)
        } else if let Some(action) = self.indicators.hit(layout, size.w, position) {
            Some(action)
        } else if let Some(action) = layout.tray_hit(position) {
            Some(action)
        } else if self.tray.open.is_some() {
            Some(Action::TrayClose)
        } else if self.open {
            let rect = layout.menu_rect(size, self.menu.size());
            if rect.to_f64().contains(position) {
                let local = position - rect.loc.to_f64();
                let (width, height) = self.menu.size();
                Some(self.menu.hit(
                    local.x * f64::from(width) / f64::from(rect.size.w),
                    local.y * f64::from(height) / f64::from(rect.size.h),
                ))
            } else {
                Some(Action::Close)
            }
        } else {
            None
        }
    }

    pub fn has_launch_command(&self) -> bool {
        !self.command.is_empty()
    }

    pub fn launch(
        &self,
        launcher: &mut crate::system::launch::Launcher,
        socket: &Path,
        app: Option<usize>,
    ) {
        if let Some(index) = app {
            if let Some((_, program, _)) = menu::BUILTIN_APPS.get(index) {
                launcher.launch_builtin(socket, program, &[]);
            }
        } else if let Some((program, args)) = self.command.split_first() {
            launcher.launch(socket, program, args);
        }
    }
}

struct DesignAssets {
    windows: Option<Theme>,
    title_fonts: Option<Arc<resvg::usvg::fontdb::Database>>,
    menu_layout: Arc<menu::Layout>,
    theme: Theme,
    panel: Cow<'static, str>,
    panel_template: PanelLayout,
    panels: uwu_preferences::panels::Panels,
    notification_layout: uwu_preferences::NotificationLayout,
    logo: Cow<'static, str>,
    dock: Vec<Cow<'static, str>>,
    icon_directory: Option<std::path::PathBuf>,
    icon_files:
        std::collections::BTreeMap<std::ffi::OsString, (u64, Option<std::time::SystemTime>)>,
}

impl DesignAssets {
    fn new(
        theme: Theme,
        directory: Option<&Path>,
        selected_theme: Option<&Path>,
        panels: uwu_preferences::panels::Panels,
    ) -> Result<Self, Box<dyn Error>> {
        let snapshot = selected_theme
            .and_then(Path::parent)
            .filter(|dir| dir.join("source.json").is_file() && dir.join("shell.json").is_file());
        let (theme, windows) = match snapshot {
            Some(dir) => (read_theme(&dir.join("shell.json"))?, Some(theme)),
            None => (theme, None),
        };
        let title_fonts = snapshot
            .map(|dir| dir.join("Fonts"))
            .filter(|dir| dir.is_dir())
            .map(|dir| {
                let mut fonts = resvg::usvg::fontdb::Database::new();
                fonts.load_fonts_dir(dir);
                fonts.load_system_fonts();
                Arc::new(fonts)
            });
        let read = |file: &str, builtin: &'static str| -> std::io::Result<Cow<'static, str>> {
            match snapshot
                .filter(|dir| dir.join(file).is_file())
                .or(directory)
            {
                Some(dir) => std::fs::read_to_string(dir.join(file)).map(Into::into),
                None => Ok(builtin.into()),
            }
        };
        let theme_directory = std::env::var_os("UWU_THEME")
            .and_then(|path| Path::new(&path).parent().map(Path::to_path_buf));
        let selected_directory = selected_theme.and_then(Path::parent);
        let icon_directory = selected_directory
            .filter(|dir| dir.join("Icons").is_dir())
            .or(directory)
            .or(theme_directory.as_deref())
            .map(|dir| dir.join("Icons"));
        let icon_files = icon_directory
            .as_deref()
            .and_then(|directory| std::fs::read_dir(directory).ok())
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .filter(|entry| {
                matches!(
                    entry.path().extension().and_then(|ext| ext.to_str()),
                    Some("svg" | "png")
                )
            })
            .filter_map(|entry| {
                let info = entry.metadata().ok()?;
                Some((entry.file_name(), (info.len(), info.modified().ok())))
            })
            .collect();
        let notification_layout = if let Some(layout) = theme
            .notifications
            .as_ref()
            .and_then(|style| style.layout.clone())
        {
            layout
        } else {
            let mut json = None;
            for dir in selected_directory
                .into_iter()
                .chain(directory)
                .chain(theme_directory.as_deref())
            {
                match std::fs::read_to_string(dir.join("notifications.json")) {
                    Ok(value) => {
                        json = Some(value);
                        break;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
            serde_json::from_str(
                json.as_deref()
                    .unwrap_or(include_str!("../../Design/PinkPie/notifications.json")),
            )?
        };
        notification_layout.validate()?;
        panels.validate()?;
        let panel = read(
            "panel.json",
            include_str!("../../Design/PinkPie/panel.json"),
        )?;
        let panel_template = PanelLayout::template(&panel)?;
        Ok(Self {
            theme,
            windows,
            title_fonts,
            menu_layout: menu::Layout::load(
                selected_directory
                    .into_iter()
                    .chain(directory)
                    .chain(theme_directory.as_deref()),
            )?,
            notification_layout,
            panels,
            panel,
            panel_template,
            logo: read(
                "Icons/uwu-os.svg",
                include_str!("../../Design/PinkPie/Icons/uwu-os.svg"),
            )?,
            dock: dock::read_icons(icon_directory.as_deref())?,
            icon_directory,
            icon_files,
        })
    }

    fn panel_colors(&self) -> [[u8; 3]; 3] {
        let theme = &self.theme;
        [
            theme.panel_surface.unwrap_or(theme.surface),
            theme.panel_ink.unwrap_or(theme.on_surface),
            theme.accent,
        ]
    }

    fn menu_colors(&self) -> [[u8; 3]; 3] {
        [self.theme.surface, self.theme.on_surface, self.theme.accent]
    }

    fn application_menu_colors(&self) -> [[u8; 3]; 4] {
        let palette = self.theme.context_palette();
        [
            palette.surface,
            palette.text,
            self.theme.accent,
            palette.muted,
        ]
    }

    fn render_panel(
        &self,
        renderer: &mut GlesRenderer,
        fonts: Arc<resvg::usvg::fontdb::Database>,
    ) -> Result<Panel, Box<dyn Error>> {
        let [surface, ink, accent] = self.panel_colors();
        Panel::new(
            renderer,
            surface,
            ink,
            self.panel_template.clone().configure(self.panels.clone()),
            &self.logo,
            accent,
            fonts,
        )
    }
}

pub enum ScreenshotElement {
    Texture(TextureRenderElement<GlesTexture>),
    Solid(smithay::backend::renderer::element::solid::SolidColorRenderElement),
}

pub struct ShellTextures {
    assets: DesignAssets,
    fonts: Arc<resvg::usvg::fontdb::Database>,
    wallpaper: wallpaper::DesktopWallpaper,
    user_wallpaper: Option<std::path::PathBuf>,
    wallpaper_stamp: Option<WallpaperStamp>,
    pub menu: crate::shell::menu::Menu,
    pub panel: Panel,
    pub tray: tray::Popup,
    pub indicators: indicators::Textures,
    pub dock: crate::shell::dock::Dock,
    screenshot: screenshot::Overlay,
    notifications: notifications::Renderer,
    osd: osd::Cache,
    notification_icon_generation: u64,
    lock_screen: session_lock::Screen,
    window_frames: window_frame::Frames,
}

// Include inode and change time to detect atomic replacement even if mtime is preserved.
#[derive(Clone, Copy, PartialEq, Eq)]
struct WallpaperStamp {
    device: u64,
    inode: u64,
    len: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

fn wallpaper_stamp(path: Option<&Path>) -> std::io::Result<Option<WallpaperStamp>> {
    use std::os::unix::fs::MetadataExt;
    path.map(|path| {
        let metadata = std::fs::metadata(path)?;
        Ok(WallpaperStamp {
            device: metadata.dev(),
            inode: metadata.ino(),
            len: metadata.len(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        })
    })
    .transpose()
}

impl ShellTextures {
    pub fn new(
        renderer: &mut GlesRenderer,
        design: Option<&Path>,
        panels: uwu_preferences::panels::Panels,
    ) -> Result<Self, Box<dyn Error>> {
        let (theme, wallpaper) = if let Some(dir) = design {
            let theme = read_theme(&dir.join("theme.json"))?;
            let wallpaper = load_wallpaper(theme.wallpaper.as_deref())?;
            (theme, wallpaper)
        } else {
            load_theme()?
        };
        let wallpaper_stamp = wallpaper_stamp(theme.wallpaper.as_deref())?;
        let assets = DesignAssets::new(theme, design, None, panels)?;
        let mut fonts = resvg::usvg::fontdb::Database::new();
        fonts.load_system_fonts();
        let fonts = Arc::new(fonts);
        Ok(Self {
            dock: dock::Dock::new(
                renderer,
                &assets.dock,
                assets.icon_directory.clone(),
                assets.panel_colors(),
                assets.theme.context_palette(),
                assets.theme.desktop_label_style(),
                fonts.clone(),
            )?,
            panel: assets.render_panel(renderer, fonts.clone())?,
            menu: menu::Menu::new(
                assets.application_menu_colors(),
                fonts.clone(),
                assets.icon_directory.clone(),
            ),
            tray: tray::Popup::new(assets.menu_colors(), fonts.clone()),
            indicators: indicators::Textures::new(assets.panel_colors()),
            wallpaper: wallpaper::DesktopWallpaper::new(wallpaper),
            user_wallpaper: None,
            wallpaper_stamp,
            screenshot: Default::default(),
            notifications: Default::default(),
            osd: Default::default(),
            notification_icon_generation: 0,
            lock_screen: Default::default(),
            window_frames: Default::default(),
            assets,
            fonts,
        })
    }

    pub fn sync_menu(&self, state: &mut menu::MenuState) {
        state.set_layout(&self.assets.menu_layout);
    }

    pub fn theme(&self) -> &Theme {
        self.assets.windows.as_ref().unwrap_or(&self.assets.theme)
    }

    pub(crate) fn prune_window_frames(&mut self) {
        self.window_frames.prune();
    }

    pub(crate) fn x11_frame(
        &mut self,
        renderer: &mut GlesRenderer,
        window: &smithay::desktop::Window,
        bar: Rectangle<i32, Logical>,
    ) -> Result<window_frame::FrameElements, Box<dyn Error>> {
        self.window_frames.elements(
            renderer,
            self.assets.title_fonts.as_ref().unwrap_or(&self.fonts),
            self.assets.windows.as_ref().unwrap_or(&self.assets.theme),
            window,
            bar,
        )
    }

    /// Geometry/visibility/rules update without reloading wallpaper, cursors
    /// or icons. Re-rasterize only when the label or module content changes.
    pub(crate) fn apply_panel_preferences(
        &mut self,
        renderer: &mut GlesRenderer,
        panels: &uwu_preferences::panels::Panels,
    ) -> Result<(), Box<dyn Error>> {
        panels.validate()?;
        if self.assets.panels == *panels {
            return Ok(());
        }
        if self.assets.panels.menu_label != panels.menu_label
            || self.assets.panels.tray_modules != panels.tray_modules
            || self.assets.panels.battery_percent != panels.battery_percent
            || self.assets.panels.cooling_icon != panels.cooling_icon
            || self.assets.panels.menu_appearance.corner_radius
                != panels.menu_appearance.corner_radius
            || self.assets.panels.tray_appearance.corner_radius
                != panels.tray_appearance.corner_radius
        {
            let [surface, ink, accent] = self.assets.panel_colors();
            let layout = self.assets.panel_template.clone().configure(panels.clone());
            self.panel = Panel::new(
                renderer,
                surface,
                ink,
                layout,
                &self.assets.logo,
                accent,
                self.fonts.clone(),
            )?;
        } else {
            self.panel.layout.set_preferences(panels.clone());
        }
        self.assets.panels.clone_from(panels);
        Ok(())
    }

    pub fn reload(
        &mut self,
        renderer: &mut GlesRenderer,
        directory: Option<&Path>,
        user: &crate::system::preferences::Appearance,
    ) -> Result<(), Box<dyn Error>> {
        let prepared = design::prepare(directory, user, self.wallpaper_key())?;
        self.apply_design(renderer, prepared)
    }

    fn wallpaper_key(&self) -> design::WallpaperKey {
        (
            self.user_wallpaper
                .clone()
                .or_else(|| self.assets.theme.wallpaper.clone()),
            self.wallpaper_stamp,
        )
    }

    pub(crate) fn apply_design(
        &mut self,
        renderer: &mut GlesRenderer,
        prepared: design::Prepared,
    ) -> Result<(), Box<dyn Error>> {
        let design::Prepared {
            mut assets,
            user_wallpaper,
            stamp,
            wallpaper,
        } = prepared;
        // Panel preferences may have changed while the worker was loading.
        assets.panels.clone_from(&self.assets.panels);
        let colors = assets.panel_colors();
        let previous = self.assets.panel_colors();
        let panel = (colors != previous
            || assets.panel != self.assets.panel
            || assets.logo != self.assets.logo)
            .then(|| assets.render_panel(renderer, self.fonts.clone()))
            .transpose()?;
        let icons_changed = assets.icon_directory != self.assets.icon_directory
            || assets.icon_files != self.assets.icon_files
            || assets.dock != self.assets.dock;
        let dock = (colors != previous
            || icons_changed
            || assets.theme.context_palette() != self.assets.theme.context_palette()
            || assets.theme.desktop_label_style() != self.assets.theme.desktop_label_style())
        .then(|| {
            dock::Dock::new(
                renderer,
                &assets.dock,
                assets.icon_directory.clone(),
                colors,
                assets.theme.context_palette(),
                assets.theme.desktop_label_style(),
                self.fonts.clone(),
            )
        })
        .transpose()?;
        // Apply only after all changed resources have been validated and uploaded.
        if let Some(panel) = panel {
            self.panel = panel;
        }
        if let Some(dock) = dock {
            self.dock = dock;
        }
        if let Some(wallpaper) = wallpaper {
            self.wallpaper = wallpaper::DesktopWallpaper::from_prepared(wallpaper);
            self.dock.invalidate_wallpaper();
        }
        let menu_changed = assets.menu_layout != self.assets.menu_layout
            || assets.application_menu_colors() != self.assets.application_menu_colors();
        if menu_changed || icons_changed {
            self.menu.reload_icons(assets.icon_directory.clone());
        }
        if menu_changed {
            self.menu.set_colors(assets.application_menu_colors());
        }
        if assets.menu_colors() != self.assets.menu_colors() {
            self.tray = tray::Popup::new(assets.menu_colors(), self.fonts.clone());
        }
        if colors != previous {
            self.indicators = indicators::Textures::new(colors);
        }
        if icons_changed {
            self.notification_icon_generation = self.notification_icon_generation.wrapping_add(1);
        }
        self.user_wallpaper = user_wallpaper;
        self.wallpaper_stamp = stamp;
        self.assets = assets;
        Ok(())
    }

    pub(crate) fn tray_elements(
        &self,
        shell: &Shell,
        size: Size<i32, Physical>,
    ) -> impl Iterator<Item = TextureRenderElement<GlesTexture>> {
        self.panel
            .layout
            .tray_rect()
            .into_iter()
            .flat_map(move |bar| {
                let rect = shell.tray.rect(bar, (size.w, size.h).into());
                self.tray
                    .elements(&shell.tray, rect, shell.menu.hovered, shell.menu.pressed)
            })
    }

    pub(crate) fn indicator_elements(
        &self,
        shell: &Shell,
        size: Size<i32, Physical>,
    ) -> impl Iterator<Item = TextureRenderElement<GlesTexture>> {
        self.indicators.elements(
            &shell.indicators,
            &self.panel.layout,
            size.w,
            shell.menu.hovered,
            shell.menu.pressed,
        )
    }

    pub(crate) fn panel_elements(
        &self,
        shell: &Shell,
    ) -> impl Iterator<Item = TextureRenderElement<GlesTexture>> {
        self.panel
            .tray_markers(shell.tray.open, shell.menu.hovered, shell.menu.pressed)
            .chain(self.panel.elements(shell.menu.button_state(shell.open)))
    }

    pub(crate) fn menu_elements(
        &self,
        shell: &Shell,
        size: Size<i32, Physical>,
    ) -> impl Iterator<Item = TextureRenderElement<GlesTexture>> {
        let state = &shell.menu;
        let menu_rect = self
            .panel
            .layout
            .menu_rect((size.w, size.h).into(), state.size());
        let visible = shell.open && menu_rect.size.w > 0 && menu_rect.size.h > 0;
        let menu = self.menu.texture().filter(|_| visible).map(|texture| {
            TextureRenderElement::from_texture_buffer(
                menu_rect.loc.to_physical(1).to_f64(),
                texture,
                None,
                Some(Rectangle::new(
                    (0.0, 0.0).into(),
                    (f64::from(state.size().0), f64::from(state.size().1)).into(),
                )),
                Some(menu_rect.size),
                Kind::Unspecified,
            )
        });
        visible
            .then(|| self.menu.search_element(state, menu_rect))
            .flatten()
            .into_iter()
            .chain(
                visible
                    .then(|| self.menu.highlights(state, menu_rect))
                    .into_iter()
                    .flatten(),
            )
            .chain(menu)
    }

    pub fn screenshot_elements(
        &mut self,
        renderer: &mut GlesRenderer,
        shell: &Shell,
        size: Size<i32, Logical>,
    ) -> Result<impl Iterator<Item = ScreenshotElement>, Box<dyn Error>> {
        let (textures, solids) = self.screenshot.elements(
            renderer,
            self.fonts.clone(),
            &self.assets.theme,
            &shell.screenshot,
            size,
        )?;
        Ok(textures
            .into_iter()
            .map(ScreenshotElement::Texture)
            .chain(solids.into_iter().map(ScreenshotElement::Solid)))
    }

    pub(crate) fn notification_elements(
        &mut self,
        renderer: &mut GlesRenderer,
        center: &crate::system::notifications::Center,
        viewport: Rectangle<i32, Logical>,
        dock_top: i32,
        indicators: &indicators::Items,
    ) -> (Vec<TextureRenderElement<GlesTexture>>, notifications::View) {
        center.set_icon_theme(
            self.assets
                .icon_directory
                .as_deref()
                .and_then(Path::to_str)
                .unwrap_or_default(),
            self.notification_icon_generation,
        );
        let layout = &self.panel.layout;
        layout.set_viewport(viewport.size);
        let indicator_area = indicators.reveal_area(layout, viewport.size.w);
        let notification = &self.assets.notification_layout;
        let width = notification
            .width
            .min(viewport.size.w - 2 * notification.margin);
        let right = viewport.size.w - notification.margin;
        let (top, bottom) =
            layout.notification_bounds(viewport.size, indicator_area, (right - width, right));
        self.notifications.elements(
            renderer,
            self.fonts.clone(),
            center,
            (viewport, top, dock_top.min(bottom)),
            &self.assets.notification_layout,
            self.assets.theme.notification_palette(),
        )
    }

    pub(crate) fn lock_elements(
        &mut self,
        renderer: &mut GlesRenderer,
        view: &session_lock::View,
        layout: &str,
        output: Size<i32, Physical>,
        interaction: session_lock::Interaction,
    ) -> Result<Vec<TextureRenderElement<GlesTexture>>, Box<dyn Error>> {
        let user = gio::glib::user_name();
        let mut elements = self.lock_screen.elements(
            renderer,
            self.fonts.clone(),
            self.assets.theme.lock_palette(),
            (&self.assets.logo, &user.to_string_lossy(), layout),
            view,
            (output, interaction),
        )?;
        elements.push(self.wallpaper(renderer, output)?);
        Ok(elements)
    }

    pub(crate) fn update_dock(
        &mut self,
        renderer: &mut GlesRenderer,
        state: &dock::State,
        size: Size<i32, Physical>,
        allow_preview: bool,
    ) -> Result<(), Box<dyn Error>> {
        let wallpaper = &self.wallpaper;
        self.dock.update(
            renderer,
            state,
            (size.w, size.h).into(),
            allow_preview,
            |rect| {
                wallpaper.sample(
                    (size.w, size.h),
                    (rect.loc.x, rect.loc.y, rect.size.w, rect.size.h),
                )
            },
        )
    }

    pub fn wallpaper(
        &mut self,
        renderer: &mut GlesRenderer,
        output: Size<i32, Physical>,
    ) -> Result<TextureRenderElement<GlesTexture>, Box<dyn Error>> {
        self.wallpaper.element(renderer, output)
    }
}

/// Scale the complete shell texture rather than sampling a destination-sized
/// subrectangle. Smithay 0.7 defaults an omitted source to the destination
/// size, which crops smaller panels and stretches edge pixels for larger ones.
pub(crate) fn scaled_texture_element(
    location: Point<f64, Physical>,
    texture: &TextureBuffer<GlesTexture>,
    alpha: Option<f32>,
    source: Size<i32, Logical>,
    destination: Size<i32, Logical>,
) -> TextureRenderElement<GlesTexture> {
    TextureRenderElement::from_texture_buffer(
        location,
        texture,
        alpha,
        Some(Rectangle::from_size(source.to_f64())),
        Some(destination),
        Kind::Unspecified,
    )
}

pub(crate) fn svg_texture(
    renderer: &mut GlesRenderer,
    options: &resvg::usvg::Options<'_>,
    width: u32,
    height: u32,
    svg: &str,
) -> Result<TextureBuffer<GlesTexture>, Box<dyn Error>> {
    let tree = resvg::usvg::Tree::from_str(svg, options)?;
    let mut pixmap =
        resvg::tiny_skia::Pixmap::new(width, height).ok_or("Unable to allocate shell texture")?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::identity(),
        &mut pixmap.as_mut(),
    );
    let image = RgbaImage::from_raw(width, height, pixmap.take()).ok_or("Invalid shell texture")?;
    upload(renderer, image)
}

fn highlight(
    renderer: &mut GlesRenderer,
    options: &resvg::usvg::Options<'_>,
    size: (u32, u32),
    radius: u32,
    accent: &str,
    effect: (f32, bool),
) -> Result<TextureBuffer<GlesTexture>, Box<dyn Error>> {
    let (width, height) = size;
    let (opacity, outline) = effect;
    let stroke = if outline { accent } else { "none" };
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}"><rect x="1" y="1" width="{}" height="{}" rx="{radius}" fill="{accent}" fill-opacity="{opacity}" stroke="{stroke}" stroke-width="2"/></svg>"#,
        width - 2,
        height - 2,
    );
    svg_texture(renderer, options, width, height, &svg)
}

pub(crate) fn upload(
    renderer: &mut GlesRenderer,
    image: RgbaImage,
) -> Result<TextureBuffer<GlesTexture>, Box<dyn Error>> {
    upload_ref(renderer, &image)
}

fn upload_ref(
    renderer: &mut GlesRenderer,
    image: &RgbaImage,
) -> Result<TextureBuffer<GlesTexture>, Box<dyn Error>> {
    let size = (image.width() as i32, image.height() as i32).into();
    let opaque = image.pixels().all(|pixel| pixel[3] == 255);
    Ok(TextureBuffer::from_memory(
        renderer,
        image.as_raw(),
        Fourcc::Abgr8888,
        size,
        false,
        1,
        Transform::Normal,
        opaque.then(|| vec![Rectangle::from_size(size)]),
    )?)
}

#[cfg(test)]
mod wallpaper_tests {
    use super::*;

    #[test]
    fn wallpaper_stamp_detects_same_path_replacement() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("wallpaper.png");
        let replacement = directory.path().join("replacement.png");
        std::fs::write(&path, b"old").unwrap();
        let old = wallpaper_stamp(Some(&path)).unwrap();
        std::fs::write(&replacement, b"new").unwrap();
        std::fs::rename(replacement, &path).unwrap();
        assert!(old != wallpaper_stamp(Some(&path)).unwrap());
        std::fs::remove_file(&path).unwrap();
        assert!(wallpaper_stamp(Some(&path)).is_err());
    }
}
