use super::desktop::{
    DESKTOP_GRID_HEIGHT, DESKTOP_GRID_WIDTH, DESKTOP_GRID_X, DESKTOP_GRID_Y, Desktop,
    DesktopShortcut,
};
use super::panel_motion::Slide;
use crate::shell::menu::BUILTIN_APPS;
mod icon_motion;
pub use super::desktop::name_editor::{Movement as NameMovement, NameKey};
use icon_motion::Magnification;
use smithay::utils::{Logical, Point, Rectangle, Size};
use std::time::{Duration, Instant};
use std::{
    collections::HashSet,
    error::Error,
    path::{Path, PathBuf},
};
use uwu_preferences::panels::{Edge, SIDE_TOP_INSET, TOP_CONTROL_INSET};

pub const ICONS: [&str; 8] = [
    "applications-other",
    "folder",
    "utilities-terminal",
    "preferences-system",
    "user-trash",
    "folder-pictures",
    "folder-videos",
    "text-plain",
];
pub fn read_icons(
    directory: Option<&Path>,
) -> std::io::Result<Vec<std::borrow::Cow<'static, str>>> {
    ICONS
        .iter()
        .map(|name| {
            let file = format!("{name}.svg");
            for dir in directory
                .into_iter()
                .flat_map(|dir| [dir.to_owned(), dir.join("Set")])
            {
                match std::fs::read_to_string(dir.join(&file)) {
                    Ok(svg) => return Ok(svg.into()),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                }
            }
            Ok(
                std::str::from_utf8(uwu_icons::builtin(name).expect("built-in dock icon"))
                    .expect("built-in icons are UTF-8 SVG")
                    .into(),
            )
        })
        .collect()
}

const HEIGHT: i32 = 80;
const STEP: i32 = 70;
const MARGIN: i32 = 12;
const PREVIEW_HEIGHT: i32 = 150;
const CARD_STEP: i32 = 198;
const CLOSE_RADIUS: i32 = 11;
type Rect = Rectangle<i32, Logical>;

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Deserialize, serde::Serialize)]
pub enum App {
    Builtin(usize),
    Desktop(String),
    File(crate::system::desktop::Entry),
    Volume(uwu_volumes::Volume),
}

impl App {
    pub(crate) fn session_id(&self) -> Option<&str> {
        use crate::system::launch::*;
        match self {
            Self::Builtin(0) => Some(FILES_APP_ID),
            Self::Builtin(1) => Some(TERMINAL_APP_ID),
            Self::Builtin(2) => Some(SETTINGS_APP_ID),
            Self::Desktop(id) => Some(id),
            _ => None,
        }
    }
    pub fn from_id(id: &str) -> Option<Self> {
        let id = id.strip_suffix(".desktop").unwrap_or(id);
        if id.is_empty() || id.len() > 247 || id.contains('/') || id.chars().any(char::is_control) {
            return None;
        }
        let lower = id.to_ascii_lowercase();
        let name = match lower.as_str() {
            "org.uwuos.files" => crate::system::launch::FILES_PROGRAM,
            "org.uwuos.terminal" => crate::system::launch::TERMINAL_PROGRAM,
            "org.uwuos.settings" => crate::system::launch::SETTINGS_PROGRAM,
            other => other,
        };
        Some(
            BUILTIN_APPS
                .iter()
                .position(|app| app.1 == name)
                .map_or_else(|| Self::Desktop(id.into()), Self::Builtin),
        )
    }

    fn label<'a>(&'a self, catalog: &'a [crate::system::applications::Application]) -> &'a str {
        match self {
            Self::Builtin(index) => BUILTIN_APPS[*index].0,
            Self::Volume(volume) => &volume.name,
            Self::File(entry) => entry
                .path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("Файл"),
            Self::Desktop(id) => catalog.iter().find(|app| &app.id == id).map_or_else(
                || id.rsplit('.').next().unwrap_or(id),
                |app| app.name.as_str(),
            ),
        }
    }

    pub(super) fn artwork(&self) -> uwu_icons::Icon {
        use uwu_icons::Icon;
        match self {
            Self::Builtin(index) => Icon::application(None, Some(BUILTIN_APPS[*index].1)),
            Self::Desktop(id) => Icon::application(None, Some(id)),
            Self::File(entry) => Icon::file(&gio::File::for_path(&entry.path), entry.directory),
            Self::Volume(_) => Icon::Theme("drive-removable-media"),
        }
    }

    fn icon(&self) -> usize {
        match self {
            Self::Builtin(0) => 1,
            Self::Builtin(1) => 2,
            Self::Builtin(2) => 3,
            Self::File(entry) if entry.directory => 1,
            Self::File(entry) if entry.path.extension().is_some_and(|ext| ext == "desktop") => 0,
            Self::File(_) => 7,
            _ => 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    Menu,
    Pin(App),
    Group(App),
    Window(u64),
    Trash,
}

/// Semantic destination of a file drag, distinct from pin reordering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileDropTarget {
    Trash,
    Terminal,
    Files,
    Application(String),
    Folder(PathBuf),
}

impl FileDropTarget {
    fn for_app(app: &App) -> Option<Self> {
        use crate::system::launch::{FILES_APP_ID, SETTINGS_APP_ID, TERMINAL_APP_ID};
        match app {
            App::Builtin(0) => Some(Self::Files),
            App::Builtin(1) => Some(Self::Terminal),
            App::Desktop(id) if id == FILES_APP_ID => Some(Self::Files),
            App::Desktop(id) if id == TERMINAL_APP_ID => Some(Self::Terminal),
            App::Desktop(id) if id != SETTINGS_APP_ID && id != uwu_screenshot::DESKTOP_ID => {
                Some(Self::Application(id.clone()))
            }
            App::File(entry) if entry.directory => Some(Self::Folder(entry.path.clone())),
            _ => None,
        }
    }

    pub(crate) fn moves_files(&self) -> bool {
        matches!(self, Self::Trash | Self::Folder(_))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hit {
    Body,
    Item(Item),
    Preview(u64),
    PreviewClose(u64),
    Context(usize),
    Desktop(App),
}

#[derive(Clone)]
pub enum Command {
    NewWindow(App),
    Pin(App),
    MinimizeWindows(Item),
    CloseWindows(Item, bool),
    Trash,
    EmptyTrash,
    Menu,
    Remove(App),
    OpenDesktop(App),
    EjectVolume(uwu_volumes::Key),
    CreateMenu,
    CreateDesktopFolder,
    CreateDesktopDocument,
    CreateDesktopFile,
    CopyDesktop(Vec<crate::system::desktop::Entry>),
    CutDesktop(Vec<crate::system::desktop::Entry>),
    PasteDesktop(Option<PathBuf>),
    OpenTerminal(Option<PathBuf>),
    DesktopSettings,
    Separator,
    DesktopFiles(Vec<crate::system::desktop::Entry>, DesktopFileAction),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DesktopFileAction {
    OpenWith,
    Move,
    Archive,
    Send,
    Favorite,
    Properties,
    Rename,
    Trash,
}

impl Command {
    fn icon(&self) -> Option<&'static str> {
        use context_icons as icon;
        Some(match self {
            Self::CreateDesktopFolder => icon::FOLDER,
            Self::CreateDesktopDocument => icon::DOCUMENT,
            Self::CreateDesktopFile => icon::FILE,
            Self::OpenDesktop(_) => icon::OPEN,
            Self::EjectVolume(_) => icon::EJECT,
            Self::OpenTerminal(None) => icon::TERMINAL,
            Self::OpenTerminal(_) => icon::FILE_TERMINAL,
            Self::DesktopSettings => icon::SETTINGS,
            Self::CutDesktop(_) => icon::CUT,
            Self::CopyDesktop(_) => icon::COPY,
            Self::PasteDesktop(_) => icon::PASTE,
            Self::DesktopFiles(_, action) => match action {
                DesktopFileAction::OpenWith => icon::OPEN_WITH,
                DesktopFileAction::Move => icon::MOVE,
                DesktopFileAction::Archive => icon::ARCHIVE,
                DesktopFileAction::Send => icon::SEND,
                DesktopFileAction::Favorite => icon::FAVORITE,
                DesktopFileAction::Properties => icon::PROPERTIES,
                DesktopFileAction::Rename => icon::RENAME,
                DesktopFileAction::Trash => icon::TRASH,
            },
            _ => return None,
        })
    }

    fn shortcut(&self) -> Option<uwu_preferences::shortcuts::Command> {
        use uwu_preferences::shortcuts::Command as C;
        Some(match self {
            Self::CutDesktop(_) => C::Cut,
            Self::CopyDesktop(_) => C::Copy,
            Self::PasteDesktop(_) => C::Paste,
            Self::DesktopFiles(_, DesktopFileAction::Rename) => C::Rename,
            Self::DesktopFiles(_, DesktopFileAction::Trash) => C::Trash,
            Self::DesktopFiles(_, DesktopFileAction::Properties) => C::Properties,
            _ => return None,
        })
    }

    fn label(&self) -> &'static str {
        match self {
            Self::NewWindow(_) => "Открыть новое окно",
            Self::Trash => "Открыть корзину",
            Self::EmptyTrash => "Очистить корзину",
            Self::Menu => "Открыть приложения",
            Self::CloseWindows(_, false) => "Закрыть окно",
            Self::CloseWindows(_, true) => "Закрыть все окна",
            Self::Remove(_) => "Убрать с панели",
            Self::Pin(_) => "Закрепить на панели",
            Self::MinimizeWindows(Item::Window(_)) => "Свернуть окно",
            Self::MinimizeWindows(_) => "Свернуть все окна",
            Self::OpenDesktop(_) => "Открыть",
            Self::EjectVolume(_) => "Безопасно извлечь",
            Self::CreateMenu => "Создать",
            Self::CreateDesktopFolder => "Создать папку",
            Self::CreateDesktopDocument => "Создать документ",
            Self::CreateDesktopFile => "Создать файл",
            Self::CopyDesktop(_) => "Копировать",
            Self::CutDesktop(_) => "Вырезать",
            Self::PasteDesktop(_) => "Вставить",
            Self::OpenTerminal(_) => "Открыть в терминале",
            Self::DesktopSettings => "Параметры рабочего стола",
            Self::Separator => "",
            Self::DesktopFiles(_, DesktopFileAction::OpenWith) => "Открыть с помощью…",
            Self::DesktopFiles(_, DesktopFileAction::Move) => "Переместить в папку…",
            Self::DesktopFiles(_, DesktopFileAction::Archive) => "Создать архив",
            Self::DesktopFiles(_, DesktopFileAction::Send) => "Отправить…",
            Self::DesktopFiles(_, DesktopFileAction::Favorite) => "В избранное",
            Self::DesktopFiles(_, DesktopFileAction::Properties) => "Свойства",
            Self::DesktopFiles(_, DesktopFileAction::Rename) => "Переименовать",
            Self::DesktopFiles(_, DesktopFileAction::Trash) => "Переместить в корзину",
        }
    }
}

const CREATE_ROWS: [Command; 3] = [
    Command::CreateDesktopFolder,
    Command::CreateDesktopDocument,
    Command::CreateDesktopFile,
];
const SUBMENU_ROW: usize = 100;

enum ContextAnchor {
    Dock(Item),
    Desktop(Point<i32, Logical>),
}

struct Context {
    anchor: ContextAnchor,
    commands: Vec<Command>,
    create_open: bool,
    focused: Option<usize>,
}

impl Context {
    fn desktop(&self) -> bool {
        matches!(self.anchor, ContextAnchor::Desktop(_))
    }

    fn rows(&self, size: Size<i32, Logical>) -> impl Iterator<Item = (i32, i32, &Command)> + Clone {
        let desktop = self.desktop();
        let mut top = if desktop { 8 } else { 6 };
        let row_height = if desktop {
            let separators = self
                .commands
                .iter()
                .filter(|command| matches!(command, Command::Separator))
                .count() as i32;
            let rows = self.commands.len() as i32 - separators;
            let extra = if matches!(self.commands.first(), Some(Command::CreateMenu)) {
                9
            } else {
                0
            };
            ((size.h - 52 - 16 - separators * 9 - extra) / rows.max(1)).clamp(22, 44)
        } else {
            36
        };
        self.commands.iter().map(move |command| {
            let height = if desktop && matches!(command, Command::Separator) {
                9
            } else {
                row_height
            };
            let row = (top, height, command);
            top += height;
            if matches!(command, Command::OpenTerminal(None)) {
                top += 9;
            }
            row
        })
    }

    fn height(&self, size: Size<i32, Logical>) -> i32 {
        self.rows(size)
            .last()
            .map_or(16, |(y, h, _)| y + h + if self.desktop() { 8 } else { 6 })
    }
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum Stored {
    Layout {
        pins: Vec<App>,
        desktop: Vec<DesktopShortcut>,
    },
    Pins(Vec<App>),
}

struct Task {
    id: u64,
    app: Option<App>,
    title: String,
    visible: bool,
    minimized: bool,
    last_active: u64,
}

impl Task {
    fn caption<'a>(&'a self, catalog: &'a [crate::system::applications::Application]) -> &'a str {
        if self.title.trim().is_empty() {
            self.app.as_ref().map_or("Окно", |app| app.label(catalog))
        } else {
            &self.title
        }
    }
}

pub struct State {
    pub system_bindings: Vec<uwu_preferences::shortcuts::Binding>,
    pub system_bindings_revision: u64,
    pins: Vec<App>,
    pub(crate) desktop: Desktop,
    placement: uwu_preferences::panels::Placement,
    behavior: uwu_preferences::panels::DockBehavior,
    smart_overlap: bool,
    slide: Slide,
    magnification: Magnification,
    launch_bounce: Option<(App, Instant, f64)>,
    context: Option<Context>,
    pub clipboard_available: bool,
    config: Option<PathBuf>,
    tasks: Vec<Task>,
    running: Vec<Item>,
    next_id: u64,
    revision: u64,
    bar_revision: u64,
    activation_serial: u64,
    active: Option<u64>,
    hovered: Option<Hit>,
    anchor: Option<Item>,
    pending_preview: Option<(Item, Instant)>,
    offset: usize,
    preview_offset: usize,
    drag: Option<Drag>,
    pointer: Option<Pointer>,
}

#[derive(Clone, Copy)]
struct Pointer {
    position: Point<f64, Logical>,
    enabled: bool,
    preview: bool,
    desktop: bool,
    bar: Bar,
}

struct Drag {
    app: App,
    origin: Point<f64, Logical>,
    moved: bool,
    slot: Option<usize>,
    from_desktop: bool,
    from_pin: bool,
    position: Point<i32, Logical>,
    desktop_target: Option<Rect>,
    snap_to_grid: bool,
    group: Vec<(App, Rect)>,
    group_bounds: Option<Rect>,
    source_rect: Option<Rect>,
    folder_target: Option<Rect>,
}

fn config_path() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|p| Path::new(p).is_absolute())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .map(|dir| dir.join("uwu-os/dock.json"))
}

impl Default for State {
    fn default() -> Self {
        let config = config_path();
        let stored = config
            .as_ref()
            .and_then(|path| serde_json::from_slice::<Stored>(&std::fs::read(path).ok()?).ok());
        let (mut pins, mut desktop) = match stored {
            Some(Stored::Layout { pins, desktop }) => (pins, desktop),
            Some(Stored::Pins(pins)) => (pins, Vec::new()),
            None => (
                (0..BUILTIN_APPS.len()).map(App::Builtin).collect(),
                Vec::new(),
            ),
        };
        let valid = |app: &App| match app {
            App::Builtin(index) => *index < BUILTIN_APPS.len(),
            App::Desktop(id) => App::from_id(id).as_ref() == Some(app),
            App::File(entry) => entry.path.is_absolute(),
            App::Volume(_) => false, // hotplug objects are never persisted
        };
        let mut seen = Vec::new();
        pins.retain(|app| {
            if !valid(app) || seen.contains(app) {
                return false;
            }
            seen.push(app.clone());
            true
        });
        desktop.retain(|shortcut| valid(&shortcut.app));
        Self {
            system_bindings: uwu_preferences::shortcuts::defaults(),
            system_bindings_revision: 0,
            pins,
            desktop: Desktop::new(desktop),
            placement: uwu_preferences::panels::Placement::new(50, 100),
            behavior: Default::default(),
            smart_overlap: false,
            slide: Slide::default(),
            magnification: Magnification::default(),
            launch_bounce: None,
            context: None,
            clipboard_available: false,
            config,
            tasks: Vec::new(),
            running: Vec::new(),
            next_id: 0,
            revision: 0,
            bar_revision: 0,
            activation_serial: 0,
            active: None,
            hovered: None,
            anchor: None,
            pending_preview: None,
            offset: 0,
            preview_offset: 0,
            drag: None,
            pointer: None,
        }
    }
}

impl State {
    pub fn register(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.tasks.push(Task {
            id,
            app: None,
            title: String::new(),
            visible: false,
            minimized: false,
            last_active: 0,
        });
        id
    }

    pub fn metadata(&mut self, id: u64, app: Option<App>, title: &str) {
        if let Some(task) = self.tasks.iter_mut().find(|task| task.id == id) {
            let title: String = title.chars().take(120).collect();
            if task.app == app && task.title == title {
                return;
            }
            let regroup = task.visible && task.app != app;
            task.app = app;
            task.title = title;
            // A title change affects only an open preview, never bar artwork.
            if task.visible && (regroup || self.anchor.is_some()) {
                self.revision += 1;
            }
            if regroup {
                self.bar_revision += 1;
                self.rebuild_running();
            }
        }
    }

    pub fn visible(&mut self, id: u64, visible: bool) {
        if let Some(task) = self.tasks.iter_mut().find(|task| task.id == id) {
            if task.visible == visible {
                return;
            }
            task.visible = visible;
            self.revision += 1;
            self.bar_revision += 1;
            self.rebuild_running();
        }
    }

    pub fn remove(&mut self, id: u64) {
        let Some(index) = self.tasks.iter().position(|task| task.id == id) else {
            return;
        };
        let removed = self.tasks.remove(index);
        if removed.visible {
            self.rebuild_running();
            self.revision += 1;
            self.bar_revision += 1;
        }
        if self.active == Some(id) {
            self.active = None;
        }
    }

    pub fn set_minimized(&mut self, id: u64, minimized: bool) {
        if let Some(task) = self.tasks.iter_mut().find(|task| task.id == id) {
            if task.minimized == minimized {
                return;
            }
            task.minimized = minimized;
            if task.visible {
                self.revision += 1;
                self.bar_revision += 1;
            }
        }
    }

    pub fn activate(&mut self, id: Option<u64>) {
        if self.active != id {
            self.active = id;
            if let Some(task) = self.tasks.iter_mut().find(|task| Some(task.id) == id) {
                self.activation_serial += 1;
                task.last_active = self.activation_serial;
            }
            self.revision += 1;
            self.bar_revision += 1;
        }
    }

    pub fn reset_pointer(&mut self) {
        self.context = None;
        self.pointer = None;
        self.hovered = None;
        self.pending_preview = None;
        self.revision += u64::from(self.anchor.take().is_some());
        self.drag = None;
        self.finish_desktop_band(true);
    }

    fn task(&self, id: u64) -> Option<&Task> {
        self.tasks.iter().find(|task| task.id == id && task.visible)
    }

    fn rebuild_running(&mut self) {
        let mut seen: HashSet<_> = self.pins.iter().collect();
        self.running.clear();
        for task in self.tasks.iter().filter(|task| task.visible) {
            match &task.app {
                Some(app) if seen.insert(app) => self.running.push(Item::Group(app.clone())),
                None => self.running.push(Item::Window(task.id)),
                _ => {}
            }
        }
    }

    // Keep system controls at the ends; only app tiles scroll.
    fn bar_items(&self, bar: Bar) -> impl Iterator<Item = Item> + '_ {
        let trash = self.behavior.show_trash && bar.count >= 2;
        let reserved = 1 + usize::from(trash);
        (bar.count > 0)
            .then_some(Item::Menu)
            .into_iter()
            .chain(
                self.pins
                    .iter()
                    .cloned()
                    .map(Item::Pin)
                    .chain(self.running.iter().cloned())
                    .skip(bar.offset)
                    .take(bar.count.saturating_sub(reserved)),
            )
            .chain(trash.then_some(Item::Trash))
    }

    pub(crate) fn set_behavior(&mut self, behavior: uwu_preferences::panels::DockBehavior) {
        if self.behavior == behavior {
            return;
        }
        let was_auto = self.auto_hidden();
        self.behavior = behavior;
        self.magnification = Magnification::default();
        self.launch_bounce = None;
        if was_auto != self.auto_hidden() {
            self.slide = Slide::new(!self.auto_hidden() || behavior.smart_hide);
        }
        self.reset_pointer();
        self.revision += 1;
        self.bar_revision += 1;
    }

    fn auto_hidden(&self) -> bool {
        self.placement.auto_hide || self.behavior.smart_hide
    }

    pub(crate) fn smart_hide_bounds(&self, size: Size<i32, Logical>) -> Option<Rect> {
        self.behavior.smart_hide.then(|| self.raw_bar(size).rect)
    }

    pub(crate) fn set_smart_overlap(&mut self, overlaps: bool) {
        self.smart_overlap = overlaps;
    }

    pub(crate) fn behavior(&self) -> uwu_preferences::panels::DockBehavior {
        self.behavior
    }

    pub(crate) fn is_active(&self, id: u64) -> bool {
        self.active == Some(id)
    }

    pub(crate) fn preview_deadline(&self) -> Option<Instant> {
        self.pending_preview.as_ref().map(|(_, deadline)| *deadline)
    }

    pub(crate) fn advance_preview(
        &mut self,
        now: Instant,
        size: Size<i32, Logical>,
        allowed: bool,
    ) -> bool {
        if !allowed {
            self.pending_preview = None;
            if self.anchor.take().is_some() {
                self.revision += 1;
                return true;
            }
            return false;
        }
        let Some((item, deadline)) = self.pending_preview.as_ref() else {
            return false;
        };
        if now < *deadline {
            return false;
        }
        let item = item.clone();
        self.pending_preview = None;
        if !self.behavior.hover_preview
            || !self.slide.settled_visible()
            || self.hovered.as_ref() != Some(&Hit::Item(item.clone()))
            || self.context.is_some()
            || self.dragging()
        {
            return false;
        }
        self.open_group(item, size)
    }

    pub(crate) fn set_placement(&mut self, placement: uwu_preferences::panels::Placement) -> bool {
        let mut placement = placement;
        placement.set_edge(placement.dock_edge());
        if self.placement == placement {
            return false;
        }
        let was_auto = self.auto_hidden();
        self.placement = placement;
        self.magnification = Magnification::default();
        self.launch_bounce = None;
        if was_auto != self.auto_hidden() {
            self.slide = Slide::new(!self.auto_hidden() || self.behavior.smart_hide);
        }
        self.pending_preview = None;
        self.anchor = None;
        self.bar_revision += 1;
        self.hovered = None;
        self.pointer = None;
        if self
            .context
            .as_ref()
            .is_some_and(|context| matches!(context.anchor, ContextAnchor::Dock(_)))
        {
            self.close_context();
        }
        self.revision += 1;
        true
    }

    pub(crate) fn update_visibility(
        &mut self,
        size: Size<i32, Logical>,
        point: Option<Point<f64, Logical>>,
    ) -> bool {
        self.update_visibility_at(Instant::now(), size, point)
    }

    pub(crate) fn animating(&self) -> bool {
        self.slide.active() || self.magnification.animating() || self.launch_bounce.is_some()
    }

    fn magnification_target(&self, bar: Bar) -> Option<f64> {
        if !self.behavior.magnification
            || !self.slide.settled_visible()
            || self.context.is_some()
            || self.drag.is_some()
            || bar.count == 0
        {
            return None;
        }
        let pointer = self
            .pointer
            .filter(|pointer| pointer.enabled && bar.rect.to_f64().contains(pointer.position))?;
        let along = f64::from(bar.along_at(pointer.position));
        let first = f64::from(bar.placement.scale_x(42));
        let step = f64::from(bar.placement.scale_x(STEP).max(1));
        // Quantize at a small fraction of one tile. Subpixel motion that
        // cannot affect the displayed icons does not wake the compositor.
        Some((((along - first) / step).clamp(0.0, (bar.count - 1) as f64) * 32.0).round() / 32.0)
    }

    pub(crate) fn advance_icon_motion(
        &mut self,
        now: Instant,
        size: Size<i32, Logical>,
        allowed: bool,
    ) -> bool {
        // Launch events start bounce explicitly. An enabled preference alone
        // does not require computing dock geometry on unrelated frames.
        if self.launch_bounce.is_none()
            && !self.magnification.visible()
            && !self.magnification.animating()
            && (!allowed
                || !self.behavior.magnification
                || !self.slide.settled_visible()
                || !self.pointer.is_some_and(|pointer| pointer.enabled))
        {
            return false;
        }
        let bar = self.bar(size);
        if !allowed || bar.count == 0 || !self.slide.settled_visible() {
            let changed = self.magnification.visible()
                || self.magnification.animating()
                || self.launch_bounce.is_some();
            self.magnification = Magnification::default();
            self.launch_bounce = None;
            return changed;
        }
        let target = self.magnification_target(bar);
        let mut changed = self.magnification.update(now, target);
        if let Some((_, start, lift)) = &mut self.launch_bounce {
            if let Some(next) = icon_motion::bounce_lift(*start, now) {
                changed |= *lift != next;
                *lift = next;
            } else {
                self.launch_bounce = None;
                changed = true;
            }
        }
        changed
    }

    pub(crate) fn begin_launch_bounce(&mut self, app: &App) -> bool {
        if !self.behavior.launch_bounce
            || !self.slide.settled_visible()
            || !(self.pins.contains(app) || self.running.contains(&Item::Group(app.clone())))
        {
            return false;
        }
        self.launch_bounce = Some((app.clone(), Instant::now(), 0.0));
        true
    }

    fn icon_effects(&self, index: usize, item: &Item) -> (f64, f64) {
        let scale = self
            .magnification
            .factor(index, self.behavior.magnification_percent);
        let lift = self.launch_bounce.as_ref().filter(|(app, _, _)|
            matches!(item, Item::Pin(candidate) | Item::Group(candidate) if candidate == app))
            .map_or(0.0, |(_, _, lift)| *lift);
        (scale, lift)
    }

    fn update_visibility_at(
        &mut self,
        now: Instant,
        size: Size<i32, Logical>,
        point: Option<Point<f64, Logical>>,
    ) -> bool {
        if !self.auto_hidden() {
            return false;
        }
        let bar = self.raw_bar(size);
        let rect = bar.rect;
        let inside = point.is_some_and(|point| {
            let output = (size.w, size.h);
            let area = (rect.loc.x, rect.loc.y, rect.size.w, rect.size.h);
            let p = (point.x, point.y);
            bar.placement.reveals(output, area, p)
                || (self.slide.targeting_visible() && bar.placement.retains(output, area, p))
                || (self.slide.visible() && self.bar(size).rect.to_f64().contains(point))
                || self.preview(size, bar).is_some_and(|preview| {
                    preview.rect.to_f64().contains(point)
                        || preview.bridge(bar).to_f64().contains(point)
                })
        });
        let context = self
            .context
            .as_ref()
            .is_some_and(|context| matches!(context.anchor, ContextAnchor::Dock(_)));
        let visible = inside
            || context
            || self.dragging()
            || (self.behavior.smart_hide && !self.smart_overlap);
        let was_active = self.slide.active();
        let changed = if self.behavior.animations {
            self.slide.update(now, visible)
        } else {
            let changed = self.slide.targeting_visible() != visible || self.slide.active();
            self.slide = Slide::new(visible);
            if changed {
                self.revision += 1;
            }
            changed
        };
        if !visible && changed {
            self.pending_preview = None;
            self.anchor = None;
            self.hovered = None;
        }
        // Texture content does not change on every animation frame.
        // Invalidate the content revision only at transition boundaries.
        if was_active != self.slide.active() {
            self.revision += 1;
        }
        changed
    }

    pub fn work_area_top(&self, size: Size<i32, Logical>) -> i32 {
        if self.auto_hidden() || self.placement.dock_edge() != Edge::Top {
            return 0;
        }
        let rect = self.raw_bar(size).rect;
        if rect.size.is_empty() {
            0
        } else {
            rect.loc.y + rect.size.h
        }
    }

    pub fn work_area_bottom(&self, size: Size<i32, Logical>) -> i32 {
        if self.auto_hidden() || self.placement.dock_edge() != Edge::Bottom {
            return size.h;
        }
        let rect = self.raw_bar(size).rect;
        if rect.size.is_empty() {
            size.h
        } else {
            rect.loc.y
        }
    }

    pub fn work_area_left(&self, size: Size<i32, Logical>) -> i32 {
        if self.auto_hidden() || self.placement.dock_edge() != Edge::Left {
            return 0;
        }
        let rect = self.raw_bar(size).rect;
        if rect.size.is_empty() {
            0
        } else {
            rect.loc.x + rect.size.w
        }
    }

    pub fn work_area_right(&self, size: Size<i32, Logical>) -> i32 {
        if self.auto_hidden() || self.placement.dock_edge() != Edge::Right {
            return size.w;
        }
        let rect = self.raw_bar(size).rect;
        if rect.size.is_empty() {
            size.w
        } else {
            rect.loc.x
        }
    }

    fn bar(&self, size: Size<i32, Logical>) -> Bar {
        let mut bar = self.raw_bar(size);
        if !self.slide.visible() {
            bar.rect.size = (0, 0).into();
            bar.count = 0;
        } else {
            bar.rect.loc += self.slide.offset(bar.rect, size, bar.placement);
        }
        bar
    }

    fn raw_bar(&self, size: Size<i32, Logical>) -> Bar {
        let mut placement = self.placement;
        // Ordinary auto-hide retains its historical control-safe layout.
        // Smart Hide is an overlay over the user's unmodified dock geometry.
        placement.auto_hide &= !self.behavior.smart_hide;
        let edge = placement.dock_edge();
        placement.set_edge(edge);
        let vertical = edge.vertical();
        let along = if vertical { size.h } else { size.w };
        let across = if vertical { size.w } else { size.h };
        let protected = if placement.auto_hide {
            match edge {
                Edge::Top => 2 * TOP_CONTROL_INSET.min(along.max(0) / 4),
                Edge::Left | Edge::Right => SIDE_TOP_INSET.min(along.max(0) / 4),
                Edge::Bottom => 0,
            }
        } else {
            0
        };
        let room = (along - 2 * MARGIN - protected).max(0);
        let reserved = 1 + usize::from(self.behavior.show_trash);
        let total = self.pins.len() + self.running.len() + reserved;
        if self.behavior.adaptive_scale {
            let minimum = self.behavior.minimum_scale.min(placement.scale_percent);
            let fit = ((i64::from(room) * 100) / (total as i64 * i64::from(STEP) + 14))
                .min(i64::from((across - MARGIN).max(0)) * 100 / i64::from(HEIGHT));
            placement.scale_percent =
                fit.clamp(i64::from(minimum), i64::from(placement.scale_percent)) as u8;
        }
        let step = placement.scale_x(STEP).max(1);
        let padding = placement.scale_x(14);
        let thickness = placement.scale_y(HEIGHT);
        let capacity = ((room - padding) / step).max(0) as usize;
        let count = total.min(capacity);
        let length = if count > 0 && across >= thickness + MARGIN {
            placement.scale_x(count as i32 * STEP + 14)
        } else {
            0
        };
        let extent = if length == 0 {
            (0, 0)
        } else if vertical {
            (thickness, length)
        } else {
            (length, thickness)
        };
        let output = (size.w, size.h);
        let (x, y) = placement.origin(output, extent, (MARGIN, MARGIN));
        let (x, y, w, h) = placement.protect_controls(output, (x, y, extent.0, extent.1));
        let rect = Rect::new((x, y).into(), (w, h).into());
        let max_offset = if count > reserved && length > 0 {
            total - count
        } else {
            0
        };
        Bar {
            rect,
            count: if length == 0 { 0 } else { count },
            offset: self.offset.min(max_offset),
            max_offset,
            placement,
        }
    }

    fn preview_tasks<'a>(&'a self, anchor: &'a Item) -> impl Iterator<Item = &'a Task> {
        let app = match anchor {
            Item::Pin(app) | Item::Group(app) => Some(app),
            _ => None,
        };
        self.tasks.iter().filter(move |task| {
            task.visible
                && (app.is_some_and(|app| task.app.as_ref() == Some(app))
                    || matches!(anchor, Item::Window(id) if task.id == *id))
        })
    }

    pub fn window_count(&self, app: &App) -> usize {
        self.tasks
            .iter()
            .filter(|task| task.visible && task.app.as_ref() == Some(app))
            .count()
    }

    pub fn open_group(&mut self, item: Item, size: Size<i32, Logical>) -> bool {
        self.pending_preview = None;
        let anchor = Some(item);
        if self.anchor != anchor {
            self.anchor = anchor;
            self.preview_offset = 0;
            self.revision += 1;
        }
        if self.preview(size, self.bar(size)).is_some() {
            true
        } else {
            if self.anchor.take().is_some() {
                self.revision += 1;
            }
            false
        }
    }

    pub fn minimize_target(&self, hit: &Hit) -> Option<u64> {
        match hit {
            Hit::Item(Item::Pin(app) | Item::Group(app)) => self
                .tasks
                .iter()
                .filter(|task| task.visible && !task.minimized && task.app.as_ref() == Some(app))
                .max_by_key(|task| (task.last_active, task.id))
                .map(|task| task.id),
            Hit::Item(Item::Window(id)) | Hit::Preview(id) => Some(*id),
            _ => None,
        }
    }

    pub fn pinned_app(&self, index: usize) -> Option<App> {
        self.pins.get(index).cloned()
    }
    pub fn hovered_window(&self) -> Option<u64> {
        match self.hovered.as_ref()? {
            Hit::Item(Item::Window(id)) | Hit::Preview(id) => Some(*id),
            Hit::Item(Item::Pin(app) | Item::Group(app)) => self.preferred(app),
            _ => None,
        }
    }

    pub fn preferred(&self, app: &App) -> Option<u64> {
        self.tasks
            .iter()
            .filter(|task| task.visible && task.app.as_ref() == Some(app))
            .max_by_key(|task| (task.last_active, task.id))
            .map(|task| task.id)
    }

    fn preview(&self, size: Size<i32, Logical>, bar: Bar) -> Option<Preview> {
        if !self.slide.settled_visible() {
            return None;
        }
        let anchor = self.anchor.as_ref()?;
        let index = self.bar_items(bar).position(|item| &item == anchor)?;
        let tile = bar.tile(index);
        let center = if bar.vertical() {
            tile.loc.y + tile.size.h / 2
        } else {
            tile.loc.x + tile.size.w / 2
        };
        let total = self.preview_tasks(anchor).count();
        let edge = bar.placement.dock_edge();
        let available_width = match edge {
            Edge::Left => size.w - bar.rect.loc.x - bar.rect.size.w - 25,
            Edge::Right => bar.rect.loc.x - 25,
            _ => size.w - 16,
        };
        let available_height = match edge {
            Edge::Top => size.h - bar.rect.loc.y - bar.rect.size.h - 25,
            Edge::Bottom => bar.rect.loc.y - 25,
            _ => size.h - 16,
        };
        if total == 0 || available_height < PREVIEW_HEIGHT || available_width < CARD_STEP + 26 {
            return None;
        }
        let count = total.min(((available_width - 26) / CARD_STEP) as usize);
        let width = count as i32 * CARD_STEP + 26;
        let height = PREVIEW_HEIGHT;
        let (x, y) = match edge {
            Edge::Left => (
                bar.rect.loc.x + bar.rect.size.w + 17,
                (center - height / 2).clamp(8, size.h - height - 8),
            ),
            Edge::Right => (
                bar.rect.loc.x - width - 17,
                (center - height / 2).clamp(8, size.h - height - 8),
            ),
            Edge::Top => (
                (center - width / 2).clamp(8, size.w - width - 8),
                bar.rect.loc.y + bar.rect.size.h + 17,
            ),
            Edge::Bottom => (
                (center - width / 2).clamp(8, size.w - width - 8),
                bar.rect.loc.y - height - 17,
            ),
        };
        let rect = Rect::new((x, y).into(), (width, height).into());
        let offset = self.preview_offset.min(total - count);
        let ids = self
            .preview_tasks(anchor)
            .skip(offset)
            .take(count)
            .map(|task| task.id)
            .collect();
        Some(Preview {
            rect,
            edge,
            center,
            ids,
            offset,
            max_offset: total - count,
        })
    }

    pub fn set_desktop_unavailable(&mut self, unavailable: bool) -> bool {
        if self.desktop.unavailable == unavailable {
            return false;
        }
        self.desktop.unavailable = unavailable;
        if unavailable {
            if matches!(
                self.context.as_ref().map(|c| &c.anchor),
                Some(ContextAnchor::Desktop(_))
            ) {
                self.context = None;
            }
            if self
                .drag
                .as_ref()
                .is_some_and(|d| matches!(d.app, App::File(_)))
            {
                self.drag = None;
            }
        }
        self.revision += 1;
        true
    }

    pub fn set_desktop_entries(&mut self, entries: Vec<crate::system::desktop::Entry>) -> bool {
        let files: Vec<_> = self
            .desktop
            .files
            .iter()
            .filter(|app| matches!(app, App::Volume(_)))
            .cloned()
            .chain(entries.into_iter().map(App::File))
            .collect();
        self.set_desktop_items(files)
    }

    pub fn set_removable_volumes(&mut self, volumes: Vec<uwu_volumes::Volume>) -> bool {
        let added = volumes.iter().any(|volume| {
            !self
                .desktop
                .files
                .iter()
                .any(|app| matches!(app, App::Volume(previous) if previous.key == volume.key))
        });
        let files = volumes
            .into_iter()
            .map(App::Volume)
            .chain(
                self.desktop
                    .files
                    .iter()
                    .filter(|app| !matches!(app, App::Volume(_)))
                    .cloned(),
            )
            .collect();
        if added {
            self.desktop.page = 0;
        }
        let changed = self.set_desktop_items(files);
        // A context menu is tied to a device snapshot. Never leave an old
        // removal command armed after the device disappears or changes.
        if changed
            && self.context.as_ref().is_some_and(|context| {
                context
                    .commands
                    .iter()
                    .any(|command| matches!(command, Command::EjectVolume(_)))
            })
        {
            self.context = None;
        }
        changed
    }

    fn set_desktop_items(&mut self, files: Vec<App>) -> bool {
        if !self.desktop.replace_files(files) {
            return false;
        }
        self.desktop.content_revision += 1;
        self.revision += 1;
        true
    }

    pub fn context_position(&self) -> Option<Point<f64, Logical>> {
        match self.context.as_ref()?.anchor {
            ContextAnchor::Desktop(position) => Some(position.to_f64()),
            ContextAnchor::Dock(_) => None,
        }
    }

    pub fn edit_desktop_name(
        &mut self,
        entry: crate::system::desktop::Entry,
        kind: Option<uwu_file_names::Kind>,
        position: Point<f64, Logical>,
    ) {
        if self.desktop.unavailable {
            return;
        }

        let Some(app) = self.desktop.begin_name_edit(entry, kind) else {
            return;
        };
        if kind.is_some() {
            self.place_named_file(app, position.to_i32_round());
        } else {
            self.revision += 1;
        }
    }

    pub fn name_key(&mut self, key: NameKey, size: Size<i32, Logical>) {
        if let Some((old, replacement, position)) = self.desktop.name_key(key, size) {
            for pin in &mut self.pins {
                if *pin == old {
                    *pin = replacement.clone();
                }
            }
            self.place_named_file(replacement, position);
        }
    }

    fn place_named_file(&mut self, app: App, point: Point<i32, Logical>) {
        self.desktop
            .shortcuts
            .retain(|shortcut| shortcut.app != app);
        self.desktop.shortcuts.push(DesktopShortcut {
            app,
            x: point.x,
            y: point.y,
        });
        self.save_layout(true);
    }

    pub fn set_drag_grid_snap(&mut self, size: Size<i32, Logical>, snap: bool) -> bool {
        let Some(drag) = &mut self.drag else {
            return false;
        };
        if drag.snap_to_grid == snap {
            return false;
        }
        drag.snap_to_grid = snap;
        if let Some(pointer) = self.pointer {
            self.motion(
                size,
                pointer.position,
                pointer.enabled,
                pointer.preview,
                pointer.desktop,
            )
            .1
        } else {
            false
        }
    }

    pub fn scroll_desktop(&mut self, size: Size<i32, Logical>, step: isize) -> bool {
        let changed = self.desktop.scroll_desktop(size, step);
        if changed {
            self.revision += 1;
        }
        changed
    }

    fn desktop_items(
        &self,
        size: Size<i32, Logical>,
    ) -> impl DoubleEndedIterator<Item = (&App, Rect)> {
        self.desktop.desktop_items(size)
    }

    pub fn desktop_hit(&self, size: Size<i32, Logical>, pos: Point<f64, Logical>) -> Option<Hit> {
        if self.desktop.unavailable {
            return None;
        }

        self.desktop_items(size)
            .rev()
            .find(|(_, rect)| rect.to_f64().contains(pos))
            .map(|(app, _)| Hit::Desktop(app.clone()))
    }

    pub fn click_desktop(
        &mut self,
        size: Size<i32, Logical>,
        app: &App,
        position: Point<f64, Logical>,
        time: u32,
        toggle: bool,
        extend: bool,
    ) -> bool {
        self.desktop
            .click_desktop(size, app, position, time, toggle, extend)
    }

    pub fn clear_desktop_selection(&mut self) -> bool {
        self.desktop.clear_desktop_selection()
    }

    pub fn select_desktop_page(&mut self, size: Size<i32, Logical>) -> bool {
        self.desktop.select_desktop_page(size)
    }

    pub fn begin_desktop_band(&mut self, position: Point<f64, Logical>, extend: bool) {
        self.desktop.begin_desktop_band(position, extend)
    }

    pub fn desktop_band_active(&self) -> bool {
        self.desktop.desktop_band_active()
    }

    pub fn update_desktop_band(
        &mut self,
        size: Size<i32, Logical>,
        position: Point<f64, Logical>,
    ) -> bool {
        self.desktop.update_desktop_band(size, position)
    }

    pub fn finish_desktop_band(&mut self, cancel: bool) -> bool {
        self.desktop.finish_desktop_band(cancel)
    }

    pub fn desktop_drag_files(
        &self,
        source: &crate::system::desktop::Entry,
    ) -> impl Iterator<Item = &crate::system::desktop::Entry> {
        let from_selection = self
            .desktop
            .selection
            .iter()
            .any(|app| matches!(app, App::File(file) if file == source));
        self.desktop.files.iter().filter_map(move |app| match app {
            App::File(file)
                if !self.desktop.unavailable
                    && (file == source
                        || (from_selection && self.desktop.selection.contains(app))) =>
            {
                Some(file)
            }
            _ => None,
        })
    }

    pub fn file_drop_target(
        &self,
        size: Size<i32, Logical>,
        position: Point<f64, Logical>,
    ) -> Option<FileDropTarget> {
        let bar = self.bar(size);
        if !bar.rect.to_f64().contains(position) || self.context.is_some() {
            return None;
        }
        let (index, item) = self
            .bar_items(bar)
            .enumerate()
            .find(|(index, _)| bar.tile(*index).to_f64().contains(position))?;
        // Reserve the edges of app tiles for the existing insertion gesture.
        // The middle accepts files; the Trash is not a reorderable pin and
        // retains its entire tile as a drop target. Use scaled geometry in
        // the bar's longitudinal axis for both horizontal and vertical docks.
        if !matches!(item, Item::Trash) {
            let tile = bar.tile(index);
            let (along, extent) = if bar.vertical() {
                (position.y - f64::from(tile.loc.y), tile.size.h)
            } else {
                (position.x - f64::from(tile.loc.x), tile.size.w)
            };
            let inset = f64::from(extent) * 0.15;
            if along < inset || along >= f64::from(extent) - inset {
                return None;
            }
        }
        match item {
            Item::Trash => Some(FileDropTarget::Trash),
            Item::Pin(app) | Item::Group(app) => FileDropTarget::for_app(&app),
            Item::Window(id) => self
                .task(id)
                .and_then(|task| task.app.as_ref())
                .and_then(FileDropTarget::for_app),
            Item::Menu => None,
        }
    }

    pub fn desktop_drag_preview(&self) -> bool {
        self.drag
            .as_ref()
            .is_some_and(|drag| drag.desktop_target.is_some() || drag.folder_target.is_some())
    }

    // In these states no pointer-dependent decoration can change without
    // changing the content revision. Interactive layers take the live path.
    pub(crate) fn quiet_bar_revision(&self) -> Option<u64> {
        (!self.animating()
            && !self.magnification.visible()
            && self.context.is_none()
            && self.anchor.is_none()
            && self.drag.is_none()
            && matches!(self.hovered, None | Some(Hit::Body)))
        .then_some(self.revision)
    }

    pub(crate) fn quiet_desktop_revision(&self) -> Option<(u64, usize)> {
        (self.drag.is_none()
            && self.desktop.band.is_none()
            && !self.desktop.editing_name()
            && self.desktop.selection.is_empty())
        .then_some(self.desktop_content())
    }

    fn desktop_content(&self) -> (u64, usize) {
        (self.desktop.content_revision, self.desktop.page)
    }

    pub fn dragging(&self) -> bool {
        self.drag.as_ref().is_some_and(|drag| drag.moved)
    }

    pub fn cancel_drag(&mut self) -> bool {
        self.desktop.click = None;
        self.drag.take().is_some()
    }

    pub(crate) fn may_preview_window(&self, id: u64, size: Size<i32, Logical>) -> bool {
        // No frame scheduling for hidden, unexposed or off-page thumbnails.
        self.anchor.is_some()
            && self
                .preview(size, self.bar(size))
                .is_some_and(|preview| preview.ids.contains(&id))
    }

    pub fn window_ids(&self, item: &Item) -> Vec<u64> {
        self.preview_tasks(item).map(|task| task.id).collect()
    }

    pub fn open_window_menu(&mut self, id: u64, size: Size<i32, Logical>) {
        self.reset_pointer();
        self.context = Some(Context {
            anchor: ContextAnchor::Desktop((size.w / 2 - 140, size.h / 2 - 48).into()),
            commands: vec![
                Command::MinimizeWindows(Item::Window(id)),
                Command::CloseWindows(Item::Window(id), false),
            ],
            create_open: false,
            focused: Some(0),
        });
    }

    pub fn open_context(&mut self, item: Item, size: Size<i32, Logical>) -> bool {
        let app = match &item {
            Item::Pin(app) | Item::Group(app) => Some(app),
            _ => None,
        };
        let mut commands = if let Some(app) = app {
            let mut rows = vec![Command::NewWindow(app.clone())];
            if self.pins.contains(app) {
                rows.push(Command::Remove(app.clone()));
            } else if match app {
                App::Builtin(_) | App::File(_) => true,
                App::Desktop(id) => crate::system::launch::desktop_entry(id).is_some(),
                App::Volume(_) => false,
            } {
                rows.push(Command::Pin(app.clone()));
            }
            rows
        } else {
            match item {
                Item::Trash => vec![Command::Trash, Command::EmptyTrash],
                Item::Menu => vec![Command::Menu],
                Item::Window(_) => Vec::new(),
                _ => return false,
            }
        };
        let windows = self.preview_tasks(&item).count();
        if windows > 0 {
            if self.preview_tasks(&item).any(|task| !task.minimized) {
                commands.push(Command::MinimizeWindows(item.clone()));
            }
            commands.push(Command::CloseWindows(item.clone(), windows > 1));
        }
        if commands.is_empty() {
            return false;
        }
        self.reset_pointer();
        self.context = Some(Context {
            anchor: ContextAnchor::Dock(item),
            commands,
            create_open: false,
            focused: None,
        });
        if self.context_rect(size).is_none() {
            self.context = None;
        }
        self.context.is_some()
    }

    pub fn selected_desktop_files(&self) -> Vec<crate::system::desktop::Entry> {
        if self.desktop.unavailable {
            return Vec::new();
        }

        self.desktop
            .files
            .iter()
            .filter_map(|app| match app {
                App::File(entry) if self.desktop.selection.contains(app) => Some(entry.clone()),
                _ => None,
            })
            .collect()
    }

    pub fn context_open(&self) -> bool {
        self.context.is_some()
    }

    pub fn focus_context(&mut self, step: i32) {
        let Some(context) = self.context.as_ref() else {
            return;
        };
        let rows: Vec<_> =
            if context.create_open && context.focused.is_some_and(|row| row >= SUBMENU_ROW) {
                (SUBMENU_ROW..SUBMENU_ROW + CREATE_ROWS.len()).collect()
            } else {
                context
                    .commands
                    .iter()
                    .enumerate()
                    .filter_map(|(index, command)| self.row_enabled(command).then_some(index))
                    .collect()
            };
        if rows.is_empty() {
            return;
        }
        let current = context
            .focused
            .and_then(|row| rows.iter().position(|candidate| *candidate == row));
        let index = current.map_or_else(
            || if step < 0 { rows.len() - 1 } else { 0 },
            |index| (index as i32 + step).rem_euclid(rows.len() as i32) as usize,
        );
        let context = self.context.as_mut().unwrap();
        context.focused = Some(rows[index]);
        if rows[index] < SUBMENU_ROW
            && !matches!(context.commands[rows[index]], Command::CreateMenu)
        {
            context.create_open = false;
        }
    }

    pub fn focus_context_default(&mut self) {
        if self.focused_context().is_none() {
            if let Some(Hit::Context(row)) = self.hovered
                && let Some(context) = self.context.as_mut()
            {
                context.focused = Some(row);
            } else {
                self.focus_context(1);
            }
        }
    }

    pub fn context_direction(&mut self, open: bool) {
        if open {
            self.focus_context_default();
        }
        let Some(context) = self.context.as_mut() else {
            return;
        };
        if open
            && context
                .focused
                .is_some_and(|row| matches!(context.commands.get(row), Some(Command::CreateMenu)))
        {
            context.create_open = true;
            context.focused = Some(SUBMENU_ROW);
        } else if !open && context.create_open {
            context.create_open = false;
            context.focused = Some(0);
        }
    }

    pub fn focused_context(&self) -> Option<usize> {
        self.context.as_ref()?.focused
    }

    pub fn open_keyboard_context(
        &mut self,
        size: Size<i32, Logical>,
        position: Point<f64, Logical>,
    ) {
        let target = self
            .desktop_items(size)
            .find(|(app, _)| {
                self.desktop.anchor.as_ref() == Some(app) && self.desktop.selection.contains(app)
            })
            .or_else(|| {
                self.desktop_items(size)
                    .find(|(app, _)| self.desktop.selection.contains(app))
            })
            .map(|(app, rect)| {
                (
                    app.clone(),
                    (rect.loc + Point::from((12, rect.size.h))).to_f64(),
                )
            });
        if let Some((app, position)) = target {
            self.open_desktop_context(app, position);
        } else {
            self.open_desktop_background_context(position);
        }
        self.focus_context(1);
    }

    pub fn open_desktop_context(&mut self, app: App, position: Point<f64, Logical>) {
        if self.desktop.unavailable {
            return;
        }

        self.reset_pointer();
        self.desktop.click = None;
        if !self.desktop.selection.contains(&app) {
            self.desktop.selection.clear();
            self.desktop.selection.insert(app.clone());
            self.desktop.anchor = Some(app.clone());
        }
        if let App::Volume(volume) = &app {
            self.desktop.selection.clear();
            self.desktop.selection.insert(app.clone());
            self.desktop.anchor = Some(app.clone());
            self.context = Some(Context {
                anchor: ContextAnchor::Desktop(position.to_i32_round()),
                commands: vec![
                    Command::OpenDesktop(app.clone()),
                    Command::EjectVolume(volume.key.clone()),
                ],
                create_open: false,
                focused: None,
            });
            return;
        }
        let files = self.selected_desktop_files();
        let single = files.len() == 1 && self.desktop.selection.len() == 1;
        let mut commands = Vec::new();
        let operation = |action| Command::DesktopFiles(files.clone(), action);
        if self.desktop.selection.len() == 1 {
            commands.push(Command::OpenDesktop(app));
        }
        if !files.is_empty() {
            if single {
                commands.push(operation(DesktopFileAction::OpenWith));
            }
            let folder = if single && files[0].directory {
                Some(files[0].path.clone())
            } else {
                files[0].path.parent().map(PathBuf::from)
            };
            commands.extend([
                Command::OpenTerminal(folder),
                Command::Separator,
                Command::CutDesktop(files.clone()),
                Command::CopyDesktop(files.clone()),
                Command::PasteDesktop(
                    (single && files[0].directory).then(|| files[0].path.clone()),
                ),
            ]);
            if single {
                commands.push(operation(DesktopFileAction::Rename));
            }
            commands.extend([
                Command::Separator,
                operation(DesktopFileAction::Move),
                operation(DesktopFileAction::Archive),
                operation(DesktopFileAction::Send),
                Command::Separator,
                operation(DesktopFileAction::Favorite),
                Command::Separator,
                operation(DesktopFileAction::Trash),
                operation(DesktopFileAction::Properties),
            ]);
        }
        if !commands.is_empty() {
            self.context = Some(Context {
                anchor: ContextAnchor::Desktop(position.to_i32_round()),
                commands,
                create_open: false,
                focused: None,
            });
        }
    }

    pub fn open_desktop_background_context(&mut self, position: Point<f64, Logical>) {
        if self.desktop.unavailable {
            return;
        }

        self.reset_pointer();
        self.clear_desktop_selection();
        let mut commands = vec![
            Command::CreateMenu,
            Command::PasteDesktop(None),
            Command::Separator,
            Command::OpenTerminal(None),
            Command::DesktopSettings,
        ];
        if crate::system::desktop::directory().is_none() {
            commands.retain(|command| matches!(command, Command::DesktopSettings));
        }
        self.context = Some(Context {
            anchor: ContextAnchor::Desktop(position.to_i32_round()),
            commands,
            create_open: false,
            focused: None,
        });
    }

    pub fn row_enabled(&self, command: &Command) -> bool {
        match command {
            Command::Separator => false,
            Command::PasteDesktop(_) => self.clipboard_available,
            _ => true,
        }
    }

    pub fn desktop_folder_at(
        &self,
        size: Size<i32, Logical>,
        position: Point<f64, Logical>,
    ) -> Option<PathBuf> {
        if self.desktop.unavailable {
            return None;
        }

        match self.desktop_hit(size, position)? {
            Hit::Desktop(App::File(file)) if file.directory => Some(file.path),
            _ => None,
        }
    }

    pub fn desktop_group_contains_folder(&self, folder: &Path) -> bool {
        self.drag.as_ref().is_some_and(|drag| {
            let at_path = |app: &App| matches!(app, App::File(file) if file.path == folder);
            at_path(&drag.app) || drag.group.iter().any(|(app, _)| at_path(app))
        })
    }

    pub fn close_context(&mut self) -> bool {
        let closed = self.context.take().is_some();
        if closed {
            self.hovered = None;
        }
        closed
    }

    pub fn context_contains(
        &self,
        size: Size<i32, Logical>,
        position: Point<f64, Logical>,
    ) -> bool {
        self.context_rect(size)
            .is_some_and(|rect| rect.to_f64().contains(position))
            || self
                .submenu_rect(size)
                .is_some_and(|rect| rect.to_f64().contains(position))
    }

    fn context_rect(&self, size: Size<i32, Logical>) -> Option<Rect> {
        let context = self.context.as_ref()?;
        let bar = self.bar(size);
        let width = match context.anchor {
            ContextAnchor::Dock(_) => 228,
            ContextAnchor::Desktop(_)
                if matches!(context.commands.first(), Some(Command::CreateMenu)) =>
            {
                264
            }
            ContextAnchor::Desktop(_) => 280,
        }
        .min(size.w - 16);
        let height = context.height(size);
        if width < 100 || height > size.h - 52 {
            return None;
        }
        let (x, y) = match &context.anchor {
            ContextAnchor::Dock(anchor) => {
                let index = self.bar_items(bar).position(|item| &item == anchor)?;
                let tile = bar.tile(index);
                match bar.placement.dock_edge() {
                    Edge::Left => (
                        bar.rect.loc.x + bar.rect.size.w + 8,
                        (tile.loc.y + tile.size.h / 2 - height / 2).clamp(8, size.h - height - 8),
                    ),
                    Edge::Right => (
                        bar.rect.loc.x - width - 8,
                        (tile.loc.y + tile.size.h / 2 - height / 2).clamp(8, size.h - height - 8),
                    ),
                    Edge::Top => (
                        tile.loc.x + tile.size.w / 2 - width / 2,
                        (bar.rect.loc.y + bar.rect.size.h + 8).min(size.h - height - 8),
                    ),
                    Edge::Bottom => (
                        tile.loc.x + tile.size.w / 2 - width / 2,
                        (bar.rect.loc.y - height - 8).max(8),
                    ),
                }
            }
            ContextAnchor::Desktop(position) => {
                let y = if position.y + height <= size.h - 8 {
                    position.y
                } else {
                    position.y - height
                };
                (position.x, y.clamp(44, size.h - height - 8))
            }
        };
        Some(Rect::new(
            (x.clamp(8, size.w - width - 8), y).into(),
            (width, height).into(),
        ))
    }

    fn submenu_rect(&self, size: Size<i32, Logical>) -> Option<Rect> {
        let context = self.context.as_ref()?;
        if !context.create_open {
            return None;
        }
        let main = self.context_rect(size)?;
        let width = 250.min(size.w - 16);
        let right = main.loc.x + main.size.w;
        let (x, y) = if right + width + 10 <= size.w - 8 {
            (right + 10, main.loc.y + 8)
        } else if main.loc.x - width - 10 >= 8 {
            (main.loc.x - width - 10, main.loc.y + 8)
        } else {
            (main.loc.x.min(size.w - width - 8), main.loc.y + main.size.h)
        };
        Some(Rect::new(
            (x, y.clamp(44, size.h - 156)).into(),
            (width, 148).into(),
        ))
    }

    pub fn context_command(&mut self, row: usize) -> Option<Command> {
        let context = self.context.as_ref()?;
        let command = if row >= SUBMENU_ROW {
            CREATE_ROWS.get(row - SUBMENU_ROW)?
        } else {
            context.commands.get(row)?
        };
        if !self.row_enabled(command) {
            return None;
        }
        if matches!(command, Command::CreateMenu) {
            let context = self.context.as_mut()?;
            context.create_open = true;
            if context.focused.is_some() {
                context.focused = Some(SUBMENU_ROW);
            }
            return None;
        }
        let command = command.clone();
        self.close_context();
        match &command {
            Command::Remove(app) => {
                self.pins.retain(|pin| pin != app);
                self.save_layout(false);
            }
            Command::Pin(app) if !self.pins.contains(app) => {
                self.pins.push(app.clone());
                self.save_layout(false);
            }
            _ => {}
        }
        Some(command)
    }

    pub fn hit(
        &self,
        size: Size<i32, Logical>,
        pos: Point<f64, Logical>,
        allow_preview: bool,
    ) -> Option<Hit> {
        self.hit_bar(size, self.bar(size), pos, allow_preview)
    }

    fn hit_bar(
        &self,
        size: Size<i32, Logical>,
        bar: Bar,
        pos: Point<f64, Logical>,
        allow_preview: bool,
    ) -> Option<Hit> {
        if let Some(rect) = self.submenu_rect(size)
            && rect.to_f64().contains(pos)
        {
            let row = (pos.y as i32 - rect.loc.y - 8).div_euclid(44);
            return Some(if (0..3).contains(&row) {
                Hit::Context(SUBMENU_ROW + row as usize)
            } else {
                Hit::Body
            });
        }
        if let Some(rect) = self.context_rect(size)
            && rect.to_f64().contains(pos)
            && let Some(context) = &self.context
        {
            let y = pos.y as i32 - rect.loc.y;
            return Some(
                context
                    .rows(size)
                    .enumerate()
                    .find(|(_, (top, height, command))| {
                        self.row_enabled(command) && (*top..*top + *height).contains(&y)
                    })
                    .map_or(Hit::Body, |(row, _)| Hit::Context(row)),
            );
        }
        if bar.rect.to_f64().contains(pos) {
            return Some(
                self.bar_items(bar)
                    .enumerate()
                    .find(|(i, _)| bar.tile(*i).to_f64().contains(pos))
                    .map_or(Hit::Body, |(_, item)| Hit::Item(item)),
            );
        }
        if allow_preview && let Some(preview) = self.preview(size, bar) {
            if preview.rect.to_f64().contains(pos) {
                return Some(
                    preview
                        .ids
                        .iter()
                        .enumerate()
                        .find(|(i, _)| preview.card(*i).to_f64().contains(pos))
                        .map_or(Hit::Body, |(index, id)| {
                            let center = preview.close_center(index).to_f64();
                            let dx = pos.x - center.x;
                            let dy = pos.y - center.y;
                            if dx * dx + dy * dy <= f64::from(CLOSE_RADIUS * CLOSE_RADIUS) {
                                Hit::PreviewClose(*id)
                            } else {
                                Hit::Preview(*id)
                            }
                        }),
                );
            }
            let bridge = preview.bridge(bar);
            if bridge.to_f64().contains(pos) {
                return Some(Hit::Body);
            }
        }
        None
    }

    pub fn refresh_geometry(&mut self, size: Size<i32, Logical>) {
        if let Some(pointer) = self.pointer
            && pointer.bar != self.bar(size)
        {
            self.motion(
                size,
                pointer.position,
                pointer.enabled,
                pointer.preview,
                pointer.desktop,
            );
        }
    }

    pub fn suspend_pointer_over_overlay(
        &mut self,
        size: Size<i32, Logical>,
        position: Point<f64, Logical>,
    ) -> bool {
        if self.pointer.is_some_and(|pointer| pointer.enabled)
            || self.hovered.is_some()
            || self.anchor.is_some()
            || self.pending_preview.is_some()
        {
            self.motion(size, position, false, false, false).1
        } else {
            false
        }
    }

    pub fn motion(
        &mut self,
        size: Size<i32, Logical>,
        pos: Point<f64, Logical>,
        enabled: bool,
        preview: bool,
        desktop: bool,
    ) -> (bool, bool) {
        let bar = self.bar(size);
        let old_magnification = self.magnification_target(bar);
        self.pointer = Some(Pointer {
            position: pos,
            enabled,
            preview,
            desktop,
            bar,
        });
        let hit = enabled
            .then(|| self.hit_bar(size, bar, pos, preview))
            .flatten();
        let on_dock = hit.is_some();
        let mut changed = hit != self.hovered;
        if let Some(context) = self.context.as_mut()
            && hit != self.hovered
        {
            changed |= context.focused.take().is_some();
        }
        if let Some(context) = self.context.as_mut()
            && matches!(context.commands.first(), Some(Command::CreateMenu))
        {
            if hit == Some(Hit::Context(0)) && !context.create_open {
                context.create_open = true;
                changed = true;
            } else if matches!(hit, Some(Hit::Context(1..SUBMENU_ROW))) && context.create_open {
                context.create_open = false;
                changed = true;
            }
        }
        let folder_target = self
            .drag
            .as_ref()
            .filter(|drag| desktop && matches!(drag.app, App::File(_)))
            .and_then(|_| {
                self.desktop_items(size)
                    .rev()
                    .find(|(_, rect)| rect.to_f64().contains(pos))
            })
            .and_then(|(app, rect)| match app {
                App::File(file)
                    if file.directory && !self.desktop_group_contains_folder(&file.path) =>
                {
                    Some(rect)
                }
                _ => None,
            });
        let file_target = self
            .drag
            .as_ref()
            .is_some_and(|drag| drag.from_desktop && matches!(drag.app, App::File(_)))
            && self.file_drop_target(size, pos).is_some();
        if let Some(drag) = &mut self.drag {
            let delta = pos - drag.origin;
            let moved = drag.moved || delta.x.hypot(delta.y) >= 8.;
            let slot =
                (moved && enabled && !file_target && bar.rect.to_f64().contains(pos)).then(|| {
                    let step = bar.placement.scale_x(STEP).max(1);
                    let x = bar.along_at(pos) - bar.placement.scale_x(12);
                    let index = ((x + step / 2).div_euclid(step)).max(0) as usize + bar.offset;
                    index.saturating_sub(1).min(self.pins.len())
                });
            let position: Point<i32, Logical> = pos.to_i32_round();
            let folder_target = folder_target.filter(|_| moved && slot.is_none());
            let desktop_target = (moved
                && folder_target.is_none()
                && slot.is_none()
                && desktop
                && pos.y >= 44.
                && !bar.rect.to_f64().contains(pos)
                && Rect::from_size(size).to_f64().contains(pos))
            .then(|| {
                if let Some((source, bounds)) = drag.source_rect.zip(drag.group_bounds) {
                    let delta = position - drag.origin.to_i32_round::<i32>();
                    let dx = delta.x.clamp(
                        -bounds.loc.x,
                        (size.w - bounds.loc.x - bounds.size.w).max(-bounds.loc.x),
                    );
                    let dy = delta.y.clamp(
                        44 - bounds.loc.y,
                        (size.h - 92 - bounds.loc.y - bounds.size.h).max(44 - bounds.loc.y),
                    );
                    let mut target = source.loc + Point::from((dx, dy));
                    if drag.snap_to_grid {
                        let min_x = source.loc.x - bounds.loc.x;
                        let max_x = min_x + (size.w - bounds.size.w).max(0);
                        let min_y = source.loc.y + DESKTOP_GRID_Y - bounds.loc.y;
                        let max_y = min_y + (size.h - 92 - DESKTOP_GRID_Y - bounds.size.h).max(0);
                        target.x = Desktop::snap_grid_axis(
                            target.x,
                            min_x,
                            max_x,
                            DESKTOP_GRID_X,
                            DESKTOP_GRID_WIDTH,
                        );
                        target.y = Desktop::snap_grid_axis(
                            target.y,
                            min_y,
                            max_y,
                            DESKTOP_GRID_Y,
                            DESKTOP_GRID_HEIGHT,
                        );
                    }
                    Rect::new(target, source.size)
                } else {
                    let mut rect =
                        DesktopShortcut::clamp_rect(size, position.x - 44, position.y - 24);
                    if drag.snap_to_grid {
                        rect.loc.x = Desktop::snap_grid_axis(
                            rect.loc.x,
                            0,
                            (size.w - rect.size.w).max(0),
                            DESKTOP_GRID_X,
                            DESKTOP_GRID_WIDTH,
                        );
                        rect.loc.y = Desktop::snap_grid_axis(
                            rect.loc.y,
                            DESKTOP_GRID_Y,
                            (size.h - 164).max(DESKTOP_GRID_Y),
                            DESKTOP_GRID_Y,
                            DESKTOP_GRID_HEIGHT,
                        );
                    }
                    rect
                }
            });
            changed |= moved != drag.moved
                || (moved
                    && (slot, position, desktop_target, folder_target)
                        != (
                            drag.slot,
                            drag.position,
                            drag.desktop_target,
                            drag.folder_target,
                        ));
            drag.position = position;
            drag.desktop_target = desktop_target;
            drag.folder_target = folder_target;
            drag.moved = moved;
            drag.slot = slot;
        }
        let can_preview =
            preview && self.context.is_none() && self.drag.as_ref().is_none_or(|drag| !drag.moved);
        let candidate = match &hit {
            Some(Hit::Item(item @ (Item::Pin(_) | Item::Group(_) | Item::Window(_))))
                if can_preview =>
            {
                Some(item.clone())
            }
            Some(Hit::Body | Hit::Preview(_) | Hit::PreviewClose(_)) if can_preview => {
                self.anchor.clone()
            }
            _ => None,
        };
        if candidate != self.anchor {
            if self.anchor.take().is_some() {
                self.revision += 1;
                changed = true;
            }
            if let Some(item) = candidate.filter(|item| {
                self.behavior.hover_preview
                    && self.slide.settled_visible()
                    && self.preview_tasks(item).next().is_some()
            }) {
                if self
                    .pending_preview
                    .as_ref()
                    .is_none_or(|(old, _)| old != &item)
                {
                    self.pending_preview = Some((
                        item,
                        Instant::now()
                            + Duration::from_millis(u64::from(self.behavior.preview_delay_ms)),
                    ));
                    changed = true;
                }
            } else {
                self.pending_preview = None;
            }
        } else {
            self.pending_preview = None;
        }
        self.hovered = hit;
        changed |= old_magnification != self.magnification_target(bar);
        (on_dock, changed)
    }

    pub fn start_drag(
        &mut self,
        target: Option<&Hit>,
        menu_app: Option<App>,
        pos: Point<f64, Logical>,
        size: Size<i32, Logical>,
    ) {
        let app = match target {
            Some(Hit::Item(Item::Pin(app) | Item::Group(app)) | Hit::Desktop(app)) => {
                Some(app.clone())
            }
            Some(Hit::Item(Item::Window(id))) => self.task(*id).and_then(|task| task.app.clone()),
            _ => menu_app,
        };
        let from_pin = matches!(target, Some(Hit::Item(Item::Pin(_))));
        let from_desktop = matches!(target, Some(Hit::Desktop(_)));
        self.drag = app
            .filter(|app| {
                !matches!(app, App::Volume(_))
                    && (from_pin
                        || from_desktop
                        || match app {
                            App::Builtin(_) | App::File(_) => true,
                            App::Desktop(id) => crate::system::launch::desktop_entry(id).is_some(),
                            App::Volume(_) => false,
                        })
            })
            .map(|app| {
                let group = if from_desktop
                    && self.desktop.selection.len() > 1
                    && self.desktop.selection.contains(&app)
                {
                    self.desktop_items(size)
                        .filter(|(item, _)| {
                            self.desktop.selection.contains(*item)
                                && !matches!(item, App::Volume(_))
                        })
                        .map(|(item, rect)| (item.clone(), rect))
                        .collect::<Vec<_>>()
                } else {
                    Vec::new()
                };
                let source_rect = group
                    .iter()
                    .find(|(item, _)| item == &app)
                    .map(|(_, rect)| *rect);
                let group_bounds = group.iter().map(|(_, rect)| *rect).reduce(Rect::merge);
                Drag {
                    app,
                    origin: pos,
                    moved: false,
                    slot: None,
                    from_desktop,
                    from_pin,
                    position: pos.to_i32_round(),
                    desktop_target: None,
                    snap_to_grid: false,
                    group,
                    group_bounds,
                    source_rect,
                    folder_target: None,
                }
            });
    }

    pub fn finish_drag(&mut self) -> bool {
        let Some(drag) = self.drag.take().filter(|drag| drag.moved) else {
            return false;
        };
        self.desktop.click = None;
        let mut desktop_changed = false;
        if let Some(mut slot) = drag.slot {
            let apps = drag
                .group
                .is_empty()
                .then_some(drag.app)
                .into_iter()
                .chain(drag.group.into_iter().map(|(app, _)| app));
            for app in apps {
                if let Some(previous) = self.pins.iter().position(|pin| pin == &app) {
                    self.pins.remove(previous);
                    slot -= usize::from(previous < slot);
                }
                if drag.from_desktop && !matches!(app, App::File(_)) {
                    self.desktop
                        .shortcuts
                        .retain(|shortcut| shortcut.app != app);
                    desktop_changed = true;
                    self.desktop.selection.remove(&app);
                    if self.desktop.anchor.as_ref() == Some(&app) {
                        self.desktop.anchor = None;
                    }
                }
                self.pins.insert(slot, app);
                slot += 1;
            }
        } else if let Some(rect) = drag.desktop_target {
            desktop_changed = true;
            if !self.desktop.selection.contains(&drag.app) {
                self.desktop.selection.clear();
                self.desktop.selection.insert(drag.app.clone());
            }
            if drag.from_pin {
                self.pins.retain(|pin| pin != &drag.app);
            }
            if let Some(source) = drag.source_rect {
                let delta = rect.loc - source.loc;
                self.desktop
                    .shortcuts
                    .retain(|shortcut| !drag.group.iter().any(|(app, _)| app == &shortcut.app));
                self.desktop
                    .shortcuts
                    .extend(drag.group.into_iter().map(|(app, rect)| DesktopShortcut {
                        app,
                        x: rect.loc.x + delta.x,
                        y: rect.loc.y + delta.y,
                    }));
            } else {
                self.desktop
                    .shortcuts
                    .retain(|shortcut| shortcut.app != drag.app);
                self.desktop.shortcuts.push(DesktopShortcut {
                    app: drag.app,
                    x: rect.loc.x,
                    y: rect.loc.y,
                });
            }
        } else {
            return true;
        }
        self.save_layout(desktop_changed);
        true
    }

    fn save_layout(&mut self, desktop_changed: bool) {
        self.rebuild_running();
        self.revision += 1;
        self.bar_revision += 1;
        if desktop_changed {
            self.desktop.invalidate_grid();
            self.desktop.content_revision += 1;
        }
        if let Err(error) = self.save() {
            tracing::warn!(%error, "Unable to save DockBar shortcuts");
        }
    }

    fn save(&self) -> Result<(), Box<dyn Error>> {
        use std::io::Write;
        if let Some(path) = &self.config {
            let dir = path.parent().ok_or("Invalid DockBar config path")?;
            std::fs::create_dir_all(dir)?;
            let temp = dir.join(format!(".dock-{}.json", std::process::id()));
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)?;
            let result: Result<(), Box<dyn Error>> = (|| {
                file.write_all(&serde_json::to_vec(
                    &serde_json::json!({ "pins": self.pins, "desktop": self.desktop.shortcuts }),
                )?)?;
                std::fs::rename(&temp, path)?;
                Ok(())
            })();
            if result.is_err() {
                let _ = std::fs::remove_file(temp);
            }
            result?;
        }
        Ok(())
    }

    pub fn scroll(&mut self, size: Size<i32, Logical>, pos: Point<f64, Logical>, step: isize) {
        let previous = (self.offset, self.preview_offset);
        let bar = self.bar(size);
        if let Some(preview) = self.preview(size, bar)
            && preview.rect.to_f64().contains(pos)
        {
            self.preview_offset = preview
                .offset
                .saturating_add_signed(step)
                .min(preview.max_offset);
        } else {
            self.offset = bar.offset.saturating_add_signed(step).min(bar.max_offset);
        }
        self.revision += u64::from(previous != (self.offset, self.preview_offset));
        self.bar_revision += u64::from(previous.0 != self.offset);
        if previous.0 != self.offset {
            self.pending_preview = None;
            self.anchor = None;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Bar {
    rect: Rect,
    count: usize,
    offset: usize,
    max_offset: usize,
    placement: uwu_preferences::panels::Placement,
}

impl Bar {
    fn vertical(self) -> bool {
        self.placement.dock_edge().vertical()
    }
    fn along_at(self, pos: Point<f64, Logical>) -> i32 {
        if self.vertical() {
            pos.y as i32 - self.rect.loc.y
        } else {
            pos.x as i32 - self.rect.loc.x
        }
    }
    fn point(self, along: i32, across: i32) -> Point<i32, Logical> {
        self.rect.loc
            + if self.vertical() {
                Point::from((
                    self.placement.scale_x(across),
                    self.placement.scale_x(along),
                ))
            } else {
                Point::from((
                    self.placement.scale_x(along),
                    self.placement.scale_x(across),
                ))
            }
    }
    fn tile(self, index: usize) -> Rect {
        Rect::new(
            self.point(12 + index as i32 * STEP, 10),
            (self.placement.scale_x(60), self.placement.scale_y(60)).into(),
        )
    }

    // Visual geometry only: hit targets, drag slots and preview anchors stay
    // fixed. Grow toward the workspace for every configured screen edge.
    fn icon_rect(self, index: usize, factor: f64, lift: f64, output: Size<i32, Logical>) -> Rect {
        let tile = self.tile(index);
        let base = self.placement.scale_x(48).min(self.placement.scale_y(48));
        // In the ordinary path preserve the slide's off-screen position
        // exactly. Only the optional effects need an output-edge clamp.
        if factor == 1.0 && lift == 0.0 {
            return Rect::new(
                tile.loc + Point::from(((tile.size.w - base) / 2, (tile.size.h - base) / 2)),
                (base, base).into(),
            );
        }
        let extent =
            ((f64::from(base) * factor).round() as i32).clamp(1, output.w.min(output.h).max(1));
        let inward = (extent - base).max(0) / 2
            + (lift * f64::from(self.placement.scale_percent) / 100.0).round() as i32;
        let (dx, dy) = match self.placement.dock_edge() {
            Edge::Bottom => (0, -inward),
            Edge::Top => (0, inward),
            Edge::Left => (inward, 0),
            Edge::Right => (-inward, 0),
        };
        let x = (tile.loc.x + (tile.size.w - extent) / 2 + dx).clamp(0, (output.w - extent).max(0));
        let y = (tile.loc.y + (tile.size.h - extent) / 2 + dy).clamp(0, (output.h - extent).max(0));
        Rect::new((x, y).into(), (extent, extent).into())
    }
}

struct Preview {
    rect: Rect,
    edge: Edge,
    center: i32,
    ids: Vec<u64>,
    offset: usize,
    max_offset: usize,
}

impl Preview {
    fn bridge(&self, bar: Bar) -> Rect {
        let half = bar.placement.scale_x(60) / 2;
        if self.edge.vertical() {
            let top = self.rect.loc.y.min(self.center - half);
            let bottom = (self.rect.loc.y + self.rect.size.h).max(self.center + half);
            let x = if self.edge == Edge::Left {
                bar.rect.loc.x + bar.rect.size.w
            } else {
                self.rect.loc.x + self.rect.size.w
            };
            Rect::new((x, top).into(), (17, bottom - top).into())
        } else {
            let left = self.rect.loc.x.min(self.center - half);
            let right = (self.rect.loc.x + self.rect.size.w).max(self.center + half);
            let y = if self.edge == Edge::Top {
                bar.rect.loc.y + bar.rect.size.h
            } else {
                self.rect.loc.y + self.rect.size.h
            };
            Rect::new((left, y).into(), (right - left, 17).into())
        }
    }

    fn close_center(&self, index: usize) -> Point<i32, Logical> {
        self.card(index).loc + Point::from((180, 12))
    }

    fn card(&self, index: usize) -> Rect {
        Rect::new(
            (
                self.rect.loc.x + 14 + index as i32 * CARD_STEP,
                self.rect.loc.y + 10,
            )
                .into(),
            (192, 130).into(),
        )
    }
}

mod context_icons;
mod graphics;
pub use graphics::Dock;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_session_apps_get_builtin_slots() {
        for (index, id) in [
            "org.uwuos.Files",
            "org.uwuos.Terminal",
            "org.uwuos.Settings",
        ]
        .iter()
        .enumerate()
        {
            assert_eq!(App::from_id(id), Some(App::Builtin(index)));
        }
        let id = "org.example.Viewer";
        let app = App::from_id(&format!("{id}.desktop")).unwrap();
        assert_eq!(app, App::Desktop(id.into()));
        assert_eq!(
            FileDropTarget::for_app(&app),
            Some(FileDropTarget::Application(id.into()))
        );
    }

    #[test]
    fn dock_reveals_at_its_configured_position_and_reserves_only_when_pinned() {
        let mut state = State::default();
        let mut placement = uwu_preferences::panels::Placement::new(0, 0);
        placement.auto_hide = true;
        placement.scale_percent = 125;
        state.set_placement(placement);
        let size = (1200, 800).into();
        let raw = state.raw_bar(size);
        assert_eq!(raw.rect.size.h, 100);
        assert!(state.bar(size).rect.size.is_empty());
        assert_eq!(state.work_area_top(size), 0);
        let now = Instant::now();
        assert!(state.update_visibility_at(now, size, Some((130.0, 0.0).into())));
        state.update_visibility_at(
            now + std::time::Duration::from_secs(1),
            size,
            Some((20.0, 0.0).into()),
        );
        assert_eq!(state.bar(size).rect, raw.rect);
        assert!(state.update_visibility_at(
            now + std::time::Duration::from_secs(2),
            size,
            Some((1199.0, 799.0).into())
        ));
        state.update_visibility_at(
            now + std::time::Duration::from_secs(3),
            size,
            Some((1199.0, 799.0).into()),
        );
        assert!(state.bar(size).rect.size.is_empty());
        placement.auto_hide = false;
        state.set_placement(placement);
        assert_eq!(
            state.work_area_top(size),
            state.raw_bar(size).rect.loc.y + raw.rect.size.h
        );
    }
    #[test]
    fn vertical_dock_tiles_and_work_area() {
        let mut state = state();
        let mut p = uwu_preferences::panels::Placement::new(50, 100);
        p.set_edge(Edge::Left);
        state.set_placement(p);
        let size = (1440, 900).into();
        let bar = state.raw_bar(size);
        assert_eq!(bar.rect.size.w, 80);
        assert!(bar.tile(1).loc.y > bar.tile(0).loc.y);
        assert_eq!(bar.tile(0).loc.x, bar.tile(1).loc.x);
        assert_eq!(state.work_area_left(size), bar.rect.loc.x + bar.rect.size.w);
        p.set_edge(Edge::Right);
        state.set_placement(p);
        assert_eq!(state.work_area_right(size), state.raw_bar(size).rect.loc.x);
    }
    use crate::system::desktop::Entry;

    fn state() -> State {
        State {
            pins: vec![App::Builtin(0)],
            desktop: Desktop::default(),
            config: None,
            ..State::default()
        }
    }

    #[test]
    fn ordinary_icons_follow_the_bar_even_outside_the_output() {
        let state = state();
        let size = (800, 600).into();
        let mut bar = state.raw_bar(size);
        bar.rect.loc.y = 610;
        let tile = bar.tile(0);
        let icon = bar.icon_rect(0, 1.0, 0.0, size);
        assert!(icon.loc.y >= tile.loc.y);
        assert!(icon.loc.y >= 600);
    }

    #[test]
    fn magnified_icons_grow_inward_without_changing_hit_targets() {
        let mut state = state();
        let size = (800, 600).into();
        let mut behavior = state.behavior();
        behavior.magnification = true;
        state.set_behavior(behavior);
        for edge in Edge::ALL {
            let mut placement = state.placement;
            placement.set_edge(edge);
            state.set_placement(placement);
            let bar = state.bar(size);
            let tile = bar.tile(1);
            let point = tile.loc.to_f64() + Point::from((30., 30.));
            state.motion(size, point, true, true, false);
            let now = Instant::now();
            assert!(state.advance_icon_motion(now, size, true));
            state.advance_icon_motion(now + Duration::from_millis(150), size, true);
            let (factor, lift) = state.icon_effects(1, &Item::Pin(App::Builtin(0)));
            assert!(factor > 1.45);
            assert!(!state.animating());
            let normal = bar.icon_rect(1, 1.0, 0.0, size);
            let grown = bar.icon_rect(1, factor, lift, size);
            assert!(grown.size.w > normal.size.w);
            match edge {
                Edge::Bottom => assert!(grown.loc.y < normal.loc.y),
                Edge::Top => assert!(grown.loc.y + grown.size.h > normal.loc.y + normal.size.h),
                Edge::Left => assert!(grown.loc.x + grown.size.w > normal.loc.x + normal.size.w),
                Edge::Right => assert!(grown.loc.x < normal.loc.x),
            }
            assert_eq!(state.bar(size).tile(1), tile);
            state.reset_pointer();
            state.advance_icon_motion(now + Duration::from_millis(160), size, true);
            state.advance_icon_motion(now + Duration::from_millis(300), size, true);
            assert!(!state.animating());
            assert_eq!(state.icon_effects(1, &Item::Pin(App::Builtin(0))).0, 1.0);
        }
    }

    #[test]
    fn smart_hide_does_not_change_resting_dock_geometry() {
        for size in [(1440, 900).into(), (640, 480).into()] {
            for edge in Edge::ALL {
                let mut state = state();
                state
                    .pins
                    .extend((0..7).map(|i| App::Desktop(format!("test{i}"))));
                let mut placement = state.placement;
                placement.set_edge(edge);
                if edge.vertical() {
                    placement.y = 0;
                } else {
                    placement.x = 100;
                }
                state.set_placement(placement);
                let mut behavior = state.behavior();
                behavior.adaptive_scale = true;
                behavior.animations = false;
                state.set_behavior(behavior);
                let before = state.raw_bar(size);
                behavior.smart_hide = true;
                placement.auto_hide = true;
                state.set_placement(placement);
                state.set_behavior(behavior);
                let smart = state.raw_bar(size);
                assert_eq!(smart.rect, before.rect);
                assert_eq!(smart.count, before.count);
                assert_eq!(smart.max_offset, before.max_offset);
                assert_eq!(
                    smart.placement.scale_percent,
                    before.placement.scale_percent
                );
                let now = Instant::now();
                state.set_smart_overlap(true);
                state.update_visibility_at(now, size, None);
                assert!(state.bar(size).rect.size.is_empty());
                state.set_smart_overlap(false);
                state.update_visibility_at(now, size, None);
                assert_eq!(state.bar(size).rect, before.rect);
            }
        }
    }

    #[test]
    fn smart_hide_is_overlay_and_respects_overlap_without_animation() {
        let mut state = state();
        let size = (800, 600).into();
        let mut behavior = state.behavior();
        behavior.smart_hide = true;
        behavior.animations = false;
        state.set_behavior(behavior);
        assert_eq!(state.work_area_bottom(size), 600);
        assert!(!state.bar(size).rect.size.is_empty());
        state.set_smart_overlap(true);
        assert!(state.update_visibility_at(Instant::now(), size, None));
        assert!(state.bar(size).rect.size.is_empty());
        state.set_smart_overlap(false);
        assert!(state.update_visibility_at(Instant::now(), size, None));
        assert!(!state.bar(size).rect.size.is_empty());
        assert!(!state.animating());
    }

    #[test]
    fn adaptive_scale_and_optional_trash() {
        let mut state = state();
        state
            .pins
            .extend((0..7).map(|i| App::Desktop(format!("test{i}"))));
        let size = (550, 600).into();
        let mut behavior = state.behavior();
        behavior.adaptive_scale = true;
        state.set_behavior(behavior);
        let bar = state.raw_bar(size);
        assert!(bar.placement.scale_percent < 100);
        assert!(bar.placement.scale_percent >= state.behavior.minimum_scale);
        behavior.show_trash = false;
        state.set_behavior(behavior);
        let bar = state.bar(size);
        let items: Vec<_> = state.bar_items(bar).collect();
        assert_eq!(items.len(), bar.count);
        assert!(!items.contains(&Item::Trash));
    }

    #[test]
    fn live_preview_only_includes_the_visible_page() {
        let mut state = state();
        let size = (450, 600).into();
        let app = App::Builtin(0);
        let ids: Vec<_> = (0..5)
            .map(|_| {
                let id = state.register();
                state.metadata(id, Some(app.clone()), "Window");
                state.visible(id, true);
                id
            })
            .collect();
        assert!(!state.may_preview_window(ids[0], size));
        assert!(state.open_group(Item::Pin(app), size));
        assert!(state.may_preview_window(ids[0], size));
        assert!(!state.may_preview_window(ids[4], size));
        let rect = state.preview(size, state.bar(size)).unwrap().rect;
        state.scroll(size, rect.loc.to_f64() + Point::from((20., 20.)), 3);
        assert!(!state.may_preview_window(ids[0], size));
        assert!(state.may_preview_window(ids[4], size));
        state.reset_pointer();
        assert!(!state.may_preview_window(ids[4], size));
    }

    #[test]
    fn hover_preview_waits_and_cancels_on_leave() {
        let mut state = state();
        let size = (800, 600).into();
        let id = state.register();
        state.metadata(id, Some(App::Builtin(0)), "Window");
        state.visible(id, true);
        let point = state.bar(size).tile(1).loc.to_f64() + Point::from((10., 10.));
        state.motion(size, point, true, true, false);
        let deadline = state.preview_deadline().unwrap();
        assert!(!state.may_preview_window(id, size));
        assert!(!state.advance_preview(deadline - Duration::from_millis(1), size, true));
        state.motion(size, (0., 0.).into(), true, true, false);
        assert!(state.preview_deadline().is_none());
        assert!(!state.advance_preview(deadline, size, true));
        state.motion(size, point, true, true, false);
        let deadline = state.preview_deadline().unwrap();
        assert!(state.advance_preview(deadline, size, true));
        assert!(state.may_preview_window(id, size));
        assert!(state.advance_preview(deadline, size, false));
        assert!(!state.may_preview_window(id, size));
    }

    #[test]
    fn file_hover_restores_mru_without_launching() {
        let mut dock = state();
        let app = App::Builtin(0);
        let id = dock.register();
        dock.metadata(id, Some(app.clone()), "Terminal");
        dock.visible(id, true);
        dock.set_minimized(id, true);
        for item in [Item::Pin(app.clone()), Item::Group(app), Item::Window(id)] {
            dock.hovered = Some(Hit::Item(item));
            assert_eq!(dock.hovered_window(), Some(id));
        }
        for item in [Item::Trash, Item::Menu, Item::Pin(App::Builtin(1))] {
            dock.hovered = Some(Hit::Item(item));
            assert_eq!(dock.hovered_window(), None);
        }
    }

    #[test]
    fn mru_and_duplicate_updates() {
        let mut state = state();
        let app = App::Builtin(0);
        let a = state.register();
        let b = state.register();
        for id in [a, b] {
            state.metadata(id, Some(app.clone()), "Window");
            state.visible(id, true);
        }
        state.activate(Some(a));
        state.activate(None);
        assert_eq!(state.preferred(&app), Some(a));
        let before = (state.revision, state.bar_revision);
        state.metadata(a, Some(app.clone()), "Window");
        state.visible(a, true);
        state.set_minimized(a, false);
        assert_eq!((state.revision, state.bar_revision), before);
        state.metadata(a, Some(app), "New title");
        assert_eq!(state.bar_revision, before.1);
    }

    #[test]
    fn overflow_preserves_menu_and_trash() {
        let mut state = state();
        state
            .pins
            .extend((0..10).map(|i| App::Desktop(format!("test{i}"))));
        let size = (450, 600).into();
        let bar = state.bar(size);
        state.scroll(size, bar.rect.loc.to_f64() + Point::from((20., 20.)), 3);
        let bar = state.bar(size);
        let items: Vec<_> = state.bar_items(bar).collect();
        assert_eq!(items.first(), Some(&Item::Menu));
        assert_eq!(items.last(), Some(&Item::Trash));
        assert_eq!(items.len(), bar.count);
        assert_eq!(bar.offset, 3);
    }

    #[test]
    fn removable_icon_is_virtual_and_survives_file_rescan() {
        let mut state = state();
        let volume = uwu_volumes::Volume {
            key: uwu_volumes::Key {
                block: "/block/usb".into(),
                drive: "/drive/usb".into(),
                uuid: "test".into(),
                serial: "serial".into(),
            },
            name: "USB".into(),
            root: None,
        };
        let app = App::Volume(volume.clone());
        assert!(state.set_removable_volumes(vec![volume.clone()]));
        assert!(!state.set_desktop_entries(Vec::new()));
        assert!(state.desktop.files.contains(&app));
        state.desktop.shortcuts.push(DesktopShortcut {
            app: App::Builtin(1),
            x: 4,
            y: 44,
        });
        let size = (1440, 900).into();
        let rect = state
            .desktop_items(size)
            .find(|(item, _)| *item == &app)
            .unwrap()
            .1;
        assert!(!rect.overlaps(state.desktop.shortcuts[0].rect(size)));
        state.open_desktop_context(app.clone(), rect.loc.to_f64());
        let context = state.context.as_ref().unwrap();
        assert_eq!(context.commands.len(), 2);
        assert!(matches!(&context.commands[1], Command::EjectVolume(key) if key == &volume.key));
        assert!(state.selected_desktop_files().is_empty());
        state.start_drag(
            Some(&Hit::Desktop(app)),
            None,
            (80., 80.).into(),
            (1440, 900).into(),
        );
        assert!(state.drag.is_none());
        assert!(state.set_removable_volumes(Vec::new()));
        assert!(state.desktop.files.is_empty());
        assert!(state.context.is_none());
    }

    #[test]
    fn desktop_content_changes_only_with_desktop_items_or_page() {
        let mut state = state();
        let initial = state.quiet_desktop_revision();
        let task = state.register();
        state.visible(task, true);
        state.activate(Some(task));
        assert_eq!(state.quiet_desktop_revision(), initial);

        let entries = ["/tmp/a", "/tmp/b"].map(|path| Entry {
            path: path.into(),
            directory: false,
        });
        assert!(state.set_desktop_entries(entries.to_vec()));
        let populated = state.quiet_desktop_revision();
        assert_ne!(populated, initial);
        assert!(!state.set_desktop_entries(entries.to_vec()));
        state.save_layout(false);
        assert_eq!(state.quiet_desktop_revision(), populated);

        assert!(state.scroll_desktop((96, 208).into(), 1));
        let next_page = state.quiet_desktop_revision();
        assert_ne!(next_page, populated);
        state.place_named_file(App::File(entries[1].clone()), (100, 100).into());
        assert_ne!(state.quiet_desktop_revision(), next_page);
    }

    #[test]
    fn desktop_rename_preserves_position_and_selection() {
        let temp = tempfile::tempdir().unwrap();
        let original = temp.path().join("wallpaper.png");
        std::fs::write(&original, "contents").unwrap();
        let entry = Entry {
            path: original.clone(),
            directory: false,
        };
        let mut state = state();
        let size = (1440, 900).into();
        state.set_desktop_entries(vec![entry.clone()]);
        let app = App::File(entry.clone());
        let position = (180, 240).into();
        state.place_named_file(app.clone(), position);
        state.edit_desktop_name(entry.clone(), None, position.to_f64());
        state.name_key(NameKey::Insert('Я'), size);
        state.name_key(NameKey::Cancel, size);
        assert!(original.exists());

        state.edit_desktop_name(entry, None, position.to_f64());
        for character in "Обои.png".chars() {
            state.name_key(NameKey::Insert(character), size);
        }
        state.name_key(NameKey::Accept, size);
        let path = temp.path().join("Обои.png");
        let renamed = App::File(Entry {
            path: path.clone(),
            directory: false,
        });
        assert!(!state.desktop.editing_name());
        assert!(!original.exists());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "contents");
        assert!(state.desktop.selection.contains(&renamed));
        let (_, tile) = state
            .desktop_items(size)
            .find(|(app, _)| **app == renamed)
            .unwrap();
        assert_eq!(tile.loc, position);
    }

    #[test]
    fn drag_preview_matches_committed_desktop_position() {
        let mut state = state();
        let size = (1280, 720).into();
        let origin = (250., 240.).into();
        state.start_drag(None, Some(App::Builtin(1)), origin, size);
        assert!(!state.motion(size, origin, true, false, false).1);
        assert!(!state.dragging());

        let position = (700., 300.).into();
        state.motion(size, position, true, false, true);
        let target = state.drag.as_ref().unwrap().desktop_target.unwrap();
        assert!(state.finish_drag());
        assert_eq!(state.desktop.shortcuts[0].rect(size), target);
        assert_eq!(
            state.desktop_hit(size, position),
            Some(Hit::Desktop(App::Builtin(1)))
        );
    }

    #[test]
    fn desktop_context_hit_takes_priority_over_dock() {
        let mut state = state();
        let size = (1280, 900).into();
        let mut placement = state.placement;
        placement.set_edge(Edge::Left);
        state.set_placement(placement);
        let bar = state.bar(size);
        state.open_desktop_background_context((bar.rect.loc + Point::from((8, 8))).to_f64());
        let context = state.context_rect(size).unwrap();
        let overlap = context.intersection(bar.rect).unwrap();
        let point = (overlap.loc + Point::from((overlap.size.w / 2, overlap.size.h / 2))).to_f64();
        assert!(state.context_contains(size, point));
        assert!(matches!(
            state.hit(size, point, true),
            Some(Hit::Context(_) | Hit::Body)
        ));
    }

    #[test]
    fn desktop_drag_snaps_only_while_requested() {
        let mut state = state();
        let size = (1280, 720).into();
        let origin = (48., 68.).into();
        let app = App::File(Entry {
            path: "/desktop/a".into(),
            directory: false,
        });
        if let App::File(entry) = &app {
            state.set_desktop_entries(vec![entry.clone()]);
        }
        state.start_drag(Some(&Hit::Desktop(app)), None, origin, size);
        state.motion(size, (500., 300.).into(), true, false, true);
        let free = state.drag.as_ref().unwrap().desktop_target.unwrap();
        assert_eq!(free.loc, (456, 276).into());
        assert!(state.set_drag_grid_snap(size, true));
        let aligned = state.drag.as_ref().unwrap().desktop_target.unwrap();
        assert_eq!(
            (aligned.loc.x - DESKTOP_GRID_X).rem_euclid(DESKTOP_GRID_WIDTH),
            0
        );
        assert_eq!(
            (aligned.loc.y - DESKTOP_GRID_Y).rem_euclid(DESKTOP_GRID_HEIGHT),
            0
        );
        assert!(state.set_drag_grid_snap(size, false));
        assert_eq!(state.drag.as_ref().unwrap().desktop_target, Some(free));
        state.set_drag_grid_snap(size, true);
        assert!(state.finish_drag());
        assert_eq!(state.desktop.shortcuts[0].rect(size), aligned);
    }

    #[test]
    fn select_all_selects_current_desktop_page_and_is_idempotent() {
        let mut state = state();
        let size = (640, 480).into();
        let (_, capacity) = Desktop::desktop_grid(size);
        state.set_desktop_entries(
            (0..capacity + 3)
                .map(|i| Entry {
                    path: Path::new("/desktop").join(format!("file-{i}")),
                    directory: false,
                })
                .collect(),
        );
        let visible: HashSet<_> = state
            .desktop_items(size)
            .map(|(app, _)| app.clone())
            .collect();
        assert!(state.select_desktop_page(size));
        assert_eq!(state.desktop.selection, visible);
        assert_eq!(state.selected_desktop_files().len(), visible.len());
        assert!(!state.select_desktop_page(size));
        assert!(state.desktop.anchor.is_none());
        assert!(state.scroll_desktop(size, 1));
        assert!(state.select_desktop_page(size));
        assert_eq!(
            state.desktop.selection,
            state
                .desktop_items(size)
                .map(|(app, _)| app.clone())
                .collect()
        );
    }

    #[test]
    fn desktop_group_keeps_offsets_when_repositioned() {
        let mut state = state();
        let size = (1280, 720).into();
        let files = ["a", "b", "c"].map(|name| Entry {
            path: Path::new("/desktop").join(name),
            directory: false,
        });
        state.set_desktop_entries(files.to_vec());
        let [first, second, third] = files.map(App::File);
        let origin = (48., 68.).into();
        state.click_desktop(size, &first, origin, 100, false, false);
        state.click_desktop(size, &second, (48., 148.).into(), 200, true, false);
        state.start_drag(Some(&Hit::Desktop(first.clone())), None, origin, size);
        state.motion(size, (480., 200.).into(), true, false, true);
        assert!(state.finish_drag());

        let position = |app| {
            state
                .desktop_items(size)
                .find(|(item, _)| **item == app)
                .unwrap()
                .1
                .loc
        };
        assert_eq!(position(first), (436, 176).into());
        assert_eq!(position(second), (436, 256).into());
        assert_eq!(position(third), (4, 204).into());
        assert_eq!(state.desktop.selection.len(), 2);
    }

    #[test]
    fn pinning_real_item_preserves_source_and_uses_dock_slot() {
        let mut state = state();
        let size = (1280, 720).into();
        let entry = Entry {
            path: "/desktop/file".into(),
            directory: false,
        };
        let app = App::File(entry.clone());
        assert!(state.set_desktop_entries(vec![entry]));
        let origin = (20., 60.).into();
        let source = state.desktop_hit(size, origin).unwrap();
        state.start_drag(Some(&source), None, origin, size);
        let position = state.bar(size).rect.loc.to_f64() + Point::from((82., 20.));
        state.motion(size, position, true, true, false);
        assert!(state.finish_drag());
        assert_eq!(state.pins[0], app);
        assert_eq!(state.desktop_hit(size, origin), Some(source));
        assert!(state.set_desktop_entries(Vec::new()));
        assert!(state.desktop_hit(size, origin).is_none());
    }

    #[test]
    fn file_context_uses_design_geometry_and_fits_a_short_output() {
        let mut state = state();
        let file = Entry {
            path: "/desktop/file".into(),
            directory: false,
        };
        state.set_desktop_entries(vec![file.clone()]);
        state.open_desktop_context(App::File(file), (1420., 890.).into());

        let size = (1440, 900).into();
        let rect = state.context_rect(size).unwrap();
        assert_eq!(rect.size, (280, 624).into());
        assert_eq!(rect.loc.x + rect.size.w, 1432);
        let point = |y| rect.loc.to_f64() + Point::from((30., y));
        assert_eq!(state.hit(size, point(144.), false), Some(Hit::Body));
        assert_eq!(state.hit(size, point(258.), false), Some(Hit::Body));
        state.clipboard_available = true;
        assert_eq!(state.hit(size, point(258.), false), Some(Hit::Context(6)));
        assert!(matches!(
            state.context_command(6),
            Some(Command::PasteDesktop(None))
        ));

        let file = state.selected_desktop_files().remove(0);
        let size = (800, 500).into();
        state.open_desktop_context(App::File(file), (790., 490.).into());
        let rect = state.context_rect(size).unwrap();
        assert!(rect.loc.y >= 44 && rect.loc.y + rect.size.h <= size.h - 8);
        let last = (
            rect.loc.x as f64 + 30.,
            (rect.loc.y + rect.size.h - 14) as f64,
        )
            .into();
        assert!(matches!(
            state.hit(size, last, false),
            Some(Hit::Context(_))
        ));
    }

    #[test]
    fn file_drop_and_pin_insertion_are_disjoint_at_all_edges() {
        let size = (1280, 900).into();
        for edge in Edge::ALL {
            for scale in [75, 100, 150] {
                let mut state = state();
                let mut placement = state.placement;
                placement.set_edge(edge);
                placement.scale_percent = scale;
                state.set_placement(placement);
                let bar = state.bar(size);
                let tile = bar.tile(1);
                let at = |fraction: f64| {
                    let x = if bar.vertical() { 0.5 } else { fraction };
                    let y = if bar.vertical() { fraction } else { 0.5 };
                    (
                        f64::from(tile.loc.x) + f64::from(tile.size.w) * x,
                        f64::from(tile.loc.y) + f64::from(tile.size.h) * y,
                    )
                        .into()
                };
                assert_eq!(state.file_drop_target(size, at(0.05)), None);
                assert_eq!(state.file_drop_target(size, at(0.95)), None);
                assert_eq!(
                    state.file_drop_target(size, at(0.5)),
                    Some(FileDropTarget::Files)
                );
                let entry = Entry {
                    path: "/desktop/file".into(),
                    directory: false,
                };
                state.set_desktop_entries(vec![entry.clone()]);
                let source = Hit::Desktop(App::File(entry));
                state.start_drag(Some(&source), None, (20., 60.).into(), size);
                state.motion(size, at(0.5), true, false, false);
                assert!(state.drag.as_ref().unwrap().slot.is_none());
                state.motion(size, at(0.05), true, false, false);
                assert!(state.drag.as_ref().unwrap().slot.is_some());
                assert!(state.finish_drag());
                assert_eq!(state.pins.len(), 2);
            }
        }
    }

    #[test]
    fn file_drop_targets_follow_visible_tiles_not_insertion_slots() {
        let mut state = state();
        let size = (1280, 720).into();
        state.pins = vec![
            App::Builtin(0),
            App::Builtin(1),
            App::Desktop("libreoffice-writer".into()),
        ];
        state.rebuild_running();
        let bar = state.bar(size);
        let tiles: Vec<_> = state.bar_items(bar).collect();
        for (index, item) in tiles.iter().enumerate() {
            let rect = bar.tile(index);
            let position = (
                f64::from(rect.loc.x + rect.size.w / 2),
                f64::from(rect.loc.y + rect.size.h / 2),
            )
                .into();
            let target = state.file_drop_target(size, position);
            match item {
                Item::Menu => assert_eq!(target, None),
                Item::Trash => assert_eq!(target, Some(FileDropTarget::Trash)),
                Item::Pin(App::Builtin(0)) => assert_eq!(target, Some(FileDropTarget::Files)),
                Item::Pin(App::Builtin(1)) => assert_eq!(target, Some(FileDropTarget::Terminal)),
                Item::Pin(App::Desktop(id)) => {
                    assert_eq!(target, Some(FileDropTarget::Application(id.clone())))
                }
                _ => (),
            }
        }
        assert!(!FileDropTarget::Terminal.moves_files());
        assert!(FileDropTarget::Trash.moves_files());
        assert!(FileDropTarget::Folder("/tmp".into()).moves_files());
    }

    #[test]
    fn invalid_drop_keeps_pin() {
        let mut state = state();
        let size = (1280, 720).into();
        let app = App::Builtin(0);
        let pin = Hit::Item(Item::Pin(app.clone()));
        state.start_drag(Some(&pin), None, (640., 680.).into(), size);
        state.motion(size, (640., 300.).into(), true, true, false);
        assert!(state.finish_drag());
        assert_eq!(state.pins, [app]);
        assert!(state.desktop.shortcuts.is_empty());
    }
}
