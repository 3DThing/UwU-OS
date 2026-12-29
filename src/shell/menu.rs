use super::svg::label as app_label;
use std::{error::Error, path::PathBuf, sync::Arc};
use uwu_icons::Icon;

use resvg::{tiny_skia, usvg};
use smithay::backend::renderer::{
    element::{
        Kind,
        texture::{TextureBuffer, TextureRenderElement},
    },
    gles::{GlesRenderer, GlesTexture},
};

use smithay::utils::{Logical, Rectangle};

use crate::{
    shell::{Action, upload},
    system::{
        applications::{Application, Category, refresh_catalog},
        launch::{FILES_APP_ID, SETTINGS_APP_ID, TERMINAL_APP_ID},
        session_power::{PowerAction, PowerEvent},
    },
};

mod layout;
pub(super) use layout::Layout;
pub const BUILTIN_APPS: [(&str, &str, usize); 3] = [
    ("Лапка", crate::system::launch::FILES_PROGRAM, 0),
    ("Мурмур", crate::system::launch::TERMINAL_PROGRAM, 3),
    ("Настройки", crate::system::launch::SETTINGS_PROGRAM, 3),
];
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum View {
    #[default]
    Home,
    Categories,
    Applications(Option<Category>),
    Session,
    Power(PowerAction),
}

const PINNED: [&str; 3] = [FILES_APP_ID, SETTINGS_APP_ID, TERMINAL_APP_ID];

const HOME_TILES: [(Action, &str, &str, &str); 2] = [
    (
        Action::MenuCategory(None),
        "Все приложения",
        "Список установленных программ",
        "applications-other",
    ),
    (
        Action::MenuCategories,
        "Категории",
        "Приложения по темам",
        "folder-pictures",
    ),
];
const CATEGORIES: [(Category, &str, &str, &str); 14] = [
    (
        Category::Graphics,
        "Картинки и фото",
        "Просмотр и редактирование",
        "folder-pictures",
    ),
    (
        Category::AudioVideo,
        "Музыка и видео",
        "Плееры и звук",
        "folder-music",
    ),
    (
        Category::Network,
        "Интернет и сеть",
        "Браузеры и сетевые приложения",
        "network-wireless-signal-good",
    ),
    (
        Category::Office,
        "Документы",
        "Тексты, таблицы и презентации",
        "x-office-document",
    ),
    (
        Category::System,
        "Система и утилиты",
        "Настройки и инструменты",
        "computer",
    ),
    (
        Category::Settings,
        "Настройки",
        "Параметры системы и приложений",
        "preferences-system",
    ),
    (
        Category::Game,
        "Игры",
        "Установленные игры",
        "applications-other",
    ),
    (
        Category::Education,
        "Образование",
        "Учебные программы",
        "applications-other",
    ),
    (
        Category::Development,
        "Разработка",
        "Редакторы кода и инструменты",
        "utilities-terminal",
    ),
    (
        Category::Science,
        "Наука",
        "Исследования и вычисления",
        "applications-other",
    ),
    (
        Category::HealthFitness,
        "Здоровье и фитнес",
        "Приложения для здоровья",
        "applications-other",
    ),
    (
        Category::Audio,
        "Звук",
        "Запись и обработка звука",
        "folder-music",
    ),
    (
        Category::Video,
        "Видео",
        "Просмотр и обработка видео",
        "folder-videos",
    ),
    (
        Category::Other,
        "Прочее",
        "Приложения без категории",
        "applications-other",
    ),
];

fn app_description(app: &Application) -> &str {
    match app.id.as_str() {
        FILES_APP_ID => "Файлы и папки",
        SETTINGS_APP_ID => "Параметры системы",
        TERMINAL_APP_ID => "Терминал",
        _ => &app.description,
    }
}

type Bounds = [i32; 4];

fn belongs(app: &Application, category: Category) -> bool {
    app.in_category(category)
        || (category == Category::System && app.in_category(Category::Utility))
}

#[derive(PartialEq, Clone)]
pub struct MenuState {
    pub(super) layout: Arc<Layout>,
    pub query: String,
    pub hovered: Option<Action>,
    pub pressed: Option<Action>,
    pub focused: Option<Action>,
    pub view: View,
    pub standalone: bool,
    pending_power: bool,
    power_message: Option<PowerEvent>,
    page: usize,
    pins: [Option<usize>; PINNED.len()],
    category_counts: [usize; CATEGORIES.len()],
    matches: Vec<usize>,
    applications: Arc<Vec<Application>>,
}

impl Default for MenuState {
    fn default() -> Self {
        Self {
            layout: Layout::builtin(),
            query: String::new(),
            hovered: None,
            pressed: None,
            focused: None,
            view: View::Home,
            standalone: false,
            pending_power: false,
            power_message: None,
            page: 0,
            pins: [None; PINNED.len()],
            category_counts: [0; CATEGORIES.len()],
            matches: Vec::new(),
            applications: Arc::default(),
        }
    }
}
impl MenuState {
    pub(super) fn set_layout(&mut self, layout: &Arc<Layout>) {
        if Arc::ptr_eq(&self.layout, layout) {
            return;
        }
        if self.layout.sidebar.is_some() != layout.sidebar.is_some() {
            self.layout = layout.clone();
            self.refresh();
        }
        if self.layout.page_size != layout.page_size {
            self.page = 0;
            if self.list() {
                self.focused = Some(Action::MenuSearch);
            }
        }
        self.layout = layout.clone();
        self.pressed = None;
        self.hovered = None;
    }

    pub fn reset(&mut self) {
        self.query.clear();
        self.hovered = None;
        self.pressed = None;
        self.focused = None;
        self.view = View::Home;
        self.page = 0;
        self.matches.clear();
    }

    pub fn choose_power(&mut self, action: PowerAction) {
        if self.standalone && self.view == View::Session && !self.pending_power {
            self.view = View::Power(action);
            self.focused = Some(Action::PowerCancel);
            self.power_message = None;
        }
    }

    pub fn begin_power(&mut self, action: PowerAction) -> bool {
        if self.view != View::Power(action) || self.pending_power {
            return false;
        }
        self.pending_power = true;
        self.view = View::Session;
        self.focused = Some(Action::MenuReset);
        true
    }

    pub fn power_result(&mut self, result: PowerEvent) {
        self.pending_power = false;
        self.power_message = Some(result);
    }

    pub fn session_screen(&self) -> bool {
        matches!(self.view, View::Session | View::Power(_))
    }

    pub fn open_catalog(&mut self) {
        let catalog = refresh_catalog();
        if !Arc::ptr_eq(&catalog, &self.applications) {
            self.category_counts = CATEGORIES
                .map(|(category, ..)| catalog.iter().filter(|app| belongs(app, category)).count());
            self.pins = PINNED.map(|id| catalog.iter().position(|app| app.id == id));
            self.applications = catalog;
        }
        self.refresh();
    }

    pub fn application(&self, index: usize) -> Option<&Application> {
        self.applications.get(index)
    }

    pub fn refresh(&mut self) {
        self.page = 0;
        self.matches.clear();
        let query = self.query.to_lowercase();
        let terms: Vec<_> = query.split_whitespace().collect();
        if self.home() && self.layout.sidebar.is_none() {
            self.matches.extend(self.pins.iter().flatten().copied());
        } else if self.list() {
            self.matches.extend(
                self.applications
                    .iter()
                    .enumerate()
                    .filter_map(|(index, app)| {
                        let in_category = match self.view {
                            View::Applications(Some(category)) => belongs(app, category),
                            _ => true,
                        };
                        (in_category && terms.iter().all(|term| app.search.contains(term)))
                            .then_some(index)
                    }),
            );
        }
    }

    fn home(&self) -> bool {
        self.view == View::Home && self.query.is_empty()
    }

    fn list(&self) -> bool {
        !self.session_screen()
            && (matches!(self.view, View::Applications(_))
                || !self.query.is_empty()
                || (self.home() && self.layout.sidebar.is_some()))
    }

    fn categories(&self) -> bool {
        self.view == View::Categories && self.query.is_empty()
    }

    pub fn page(&mut self, step: i32) -> bool {
        if !self.can_page(step) {
            return false;
        }
        let previous = Action::MenuPage(step);
        self.page = self.page.saturating_add_signed(step as isize);
        if self.focused == Some(previous) && !self.can_page(step) {
            self.focused = Some(Action::MenuPage(-step));
        }
        if matches!(self.focused, Some(Action::LaunchApp(_))) {
            self.focused = self
                .matches
                .get(self.page * self.layout.page_size)
                .copied()
                .map(Action::LaunchApp);
        }
        self.hovered = None;
        self.pressed = None;
        true
    }

    fn can_page(&self, step: i32) -> bool {
        self.list()
            && match step {
                -1 => self.page > 0,
                1 => (self.page + 1) * self.layout.page_size < self.matches.len(),
                _ => false,
            }
    }

    pub fn entries(&self) -> impl Iterator<Item = (usize, &Application)> + '_ {
        self.matches
            .iter()
            .copied()
            .skip(self.page * self.layout.page_size)
            .take(self.layout.page_size)
            .filter_map(move |index| self.application(index).map(|app| (index, app)))
    }

    fn category_entries(
        &self,
    ) -> impl Iterator<Item = (Category, &'static str, &'static str, usize)> + '_ {
        CATEGORIES.iter().zip(&self.category_counts).filter_map(
            |(&(category, title, _, icon), &count)| {
                let short = match category {
                    Category::Graphics => "Графика",
                    Category::Network => "Интернет",
                    Category::System => "Система",
                    Category::HealthFitness => "Здоровье",
                    Category::AudioVideo => "Мультимедиа",
                    _ => title,
                };
                (count > 0).then_some((category, short, icon, count))
            },
        )
    }

    pub fn back(&self) -> Action {
        match (self.view, self.query.is_empty()) {
            (View::Power(_), _) => Action::MenuSession,
            (_, false) => Action::MenuBack,
            (View::Applications(Some(_)), true) => Action::MenuCategories,
            _ => Action::MenuReset,
        }
    }

    fn heading(&self) -> (&'static str, &'static str) {
        if !self.query.is_empty() {
            return ("Поиск приложений", "Результаты по названию и назначению");
        }
        match self.view {
            View::Categories => ("Категории", "Выберите, чем хотите заняться"),
            View::Applications(None) => ("Все приложения", "Установленные программы"),
            View::Applications(Some(category)) => CATEGORIES
                .iter()
                .find(|entry| entry.0 == category)
                .map_or(("Приложения", ""), |entry| (entry.1, entry.2)),
            View::Session => ("Сеанс и питание", ""),
            View::Power(_) => ("Подтвердите действие", ""),
            View::Home => ("Приложения", ""),
        }
    }

    pub fn size(&self) -> (i32, i32) {
        self.layout.size
    }
    fn search_box(&self) -> &layout::Component {
        if self.home() {
            &self.layout.home_search
        } else {
            &self.layout.search
        }
    }
    fn search_bounds(&self) -> Bounds {
        let mut b = self.search_box().bounds;
        if !self.query.is_empty() {
            b[2] = self.layout.clear.bounds[0] - b[0];
        }
        b
    }
    fn pinned(&self) -> impl Iterator<Item = (usize, &Application)> {
        self.pins
            .iter()
            .flatten()
            .copied()
            .filter_map(|i| self.application(i).map(|app| (i, app)))
    }

    fn targets(&self) -> impl Iterator<Item = (Action, Bounds)> {
        let l = &self.layout;
        let home = self.home();
        let session = self.session_screen();
        let sidebar = l.sidebar.is_some();
        [
            (!home).then(|| (self.back(), l.back.bounds)),
            (!session).then(|| (Action::MenuSearch, self.search_bounds())),
            (!self.query.is_empty()).then(|| (Action::MenuClear, l.clear.bounds)),
        ]
        .into_iter()
        .flatten()
        .chain(self.entries().enumerate().map(move |(row, (index, _))| {
            let bounds = if home && !sidebar {
                l.pin.at(row)
            } else {
                l.application.at(row)
            };
            (Action::LaunchApp(index), bounds)
        }))
        .chain(
            self.pinned()
                .enumerate()
                .filter(move |_| sidebar)
                .map(move |(slot, (i, _))| (Action::LaunchPin(i), l.pin.at(slot))),
        )
        .chain(
            self.categories()
                .then(|| {
                    self.category_entries().enumerate().map(|(row, entry)| {
                        (Action::MenuCategory(Some(entry.0)), l.category.at(row))
                    })
                })
                .into_iter()
                .flatten(),
        )
        .chain(
            PowerAction::ALL
                .into_iter()
                .enumerate()
                .filter(move |_| {
                    self.view == View::Session && self.standalone && !self.pending_power
                })
                .map(|(index, action)| (Action::PowerChoose(action), l.power.at(index))),
        )
        .chain(
            [
                (sidebar || home).then_some((
                    if sidebar {
                        Action::MenuHome
                    } else {
                        HOME_TILES[0].0
                    },
                    l.catalog.bounds,
                )),
                (sidebar || home).then_some((
                    if sidebar {
                        Action::MenuBrowse
                    } else {
                        HOME_TILES[1].0
                    },
                    l.catalog.at(1),
                )),
                (home || (sidebar && !self.session_screen()))
                    .then_some((Action::MenuSession, l.session.bounds)),
                matches!(self.view, View::Power(_))
                    .then_some((Action::PowerCancel, l.cancel.bounds)),
                match self.view {
                    View::Power(action) => Some((Action::PowerConfirm(action), l.confirm.bounds)),
                    _ => None,
                },
                (!self.query.is_empty() && self.matches.is_empty())
                    .then_some((Action::MenuCategory(None), l.show_all.bounds)),
                self.can_page(-1)
                    .then_some((Action::MenuPage(-1), l.previous.bounds)),
                self.can_page(1)
                    .then_some((Action::MenuPage(1), l.next.bounds)),
            ]
            .into_iter()
            .flatten(),
        )
    }

    pub fn navigate(&mut self, dx: i32, dy: i32) {
        let current = self
            .targets()
            .find(|(action, _)| Some(*action) == self.focused);
        let Some((_, [x, y, w, h])) = current else {
            let first = self.targets().next().map(|(action, _)| action);
            self.focused = first;
            return;
        };
        let next = self
            .targets()
            .filter_map(|(action, [a, b, c, d])| {
                let horizontal = 2 * (a - x) + c - w;
                let vertical = 2 * (b - y) + d - h;
                let along = horizontal * dx + vertical * dy;
                let across = (horizontal * dy - vertical * dx).abs();
                if along <= 0 || across > along {
                    return None;
                }
                Some(((along + across, across), action))
            })
            .min_by_key(|item| item.0)
            .map(|item| item.1);
        if let Some(action) = next {
            self.focused = Some(action);
        }
    }

    pub fn tab(&mut self, reverse: bool) {
        let targets: Vec<_> = std::iter::once(Action::Toggle)
            .chain(self.targets().map(|(action, _)| action))
            .collect();
        let next = match targets
            .iter()
            .position(|target| Some(*target) == self.focused)
        {
            Some(index) if reverse => (index + targets.len() - 1) % targets.len(),
            Some(index) => (index + 1) % targets.len(),
            None if reverse => targets.len() - 1,
            None => 1,
        };
        self.focused = Some(targets[next]);
    }

    pub fn button_state(&self, open: bool) -> usize {
        if self.hovered == Some(Action::Toggle) && self.pressed == self.hovered {
            2
        } else if self.focused == Some(Action::Toggle) {
            3
        } else if open || self.hovered == Some(Action::Toggle) {
            1
        } else {
            0
        }
    }

    pub fn hit(&self, x: f64, y: f64) -> Action {
        self.targets()
            .find_map(|(action, [left, top, width, height])| {
                ((f64::from(left)..f64::from(left + width)).contains(&x)
                    && (f64::from(top)..f64::from(top + height)).contains(&y))
                .then_some(action)
            })
            .unwrap_or(Action::Ignore)
    }
}

struct MenuContent {
    applications: Arc<Vec<Application>>,
    total: usize,
    results: Vec<usize>,
    page: usize,
    search_active: bool,
    view: View,
    power: (bool, bool, Option<PowerEvent>),
    texture: TextureBuffer<GlesTexture>,
    tiles: Vec<(Action, [i32; 4])>,
}

struct MenuBase {
    layout: Arc<Layout>,
    view: View,
    searching: bool,
    pixels: tiny_skia::Pixmap,
    icons: Vec<(Icon, i32, i32, i32)>,
}

pub struct Menu {
    base: Option<MenuBase>,
    options: usvg::Options<'static>,
    colors: [[u8; 3]; 4],
    cached: Option<MenuContent>,
    search: Option<(String, TextureBuffer<GlesTexture>)>,
    icons: std::collections::HashMap<(Icon, i32), Option<tiny_skia::Pixmap>>,
    app_icons: std::collections::HashMap<usize, Icon>,
    icon_directory: Option<PathBuf>,
    effects: std::collections::HashMap<(i32, i32), [TextureBuffer<GlesTexture>; 3]>,
    render_revision: u64,
}

impl Menu {
    pub fn new(
        colors: [[u8; 3]; 4],
        fonts: std::sync::Arc<usvg::fontdb::Database>,
        icon_directory: Option<PathBuf>,
    ) -> Self {
        let options = usvg::Options {
            fontdb: fonts,
            ..Default::default()
        };
        Self {
            options,
            colors,
            base: None,
            cached: None,
            search: None,
            effects: Default::default(),
            render_revision: 0,
            icons: Default::default(),
            app_icons: Default::default(),
            icon_directory,
        }
    }

    pub fn reload_icons(&mut self, directory: Option<PathBuf>) {
        self.icon_directory = directory;
        self.icons.clear();
        self.base = None;
        self.cached = None;
    }

    pub fn set_colors(&mut self, colors: [[u8; 3]; 4]) {
        self.colors = colors;
        self.base = None;
        self.cached = None;
        self.search = None;
        self.effects.clear();
    }

    pub(crate) fn release_base(&mut self) {
        self.base = None;
    }

    pub(crate) fn render_revision(&self) -> u64 {
        self.render_revision
    }

    pub fn texture(&self) -> Option<&TextureBuffer<GlesTexture>> {
        self.cached.as_ref().map(|content| &content.texture)
    }

    fn element(
        size: (i32, i32),
        texture: &TextureBuffer<GlesTexture>,
        rect: Rectangle<i32, Logical>,
        [x, y, width, height]: Bounds,
    ) -> TextureRenderElement<GlesTexture> {
        let scale_x =
            |x| (f64::from(x) * f64::from(rect.size.w) / f64::from(size.0)).round() as i32;
        let scale_y =
            |y| (f64::from(y) * f64::from(rect.size.h) / f64::from(size.1)).round() as i32;
        TextureRenderElement::from_texture_buffer(
            (
                f64::from(rect.loc.x + scale_x(x)),
                f64::from(rect.loc.y + scale_y(y)),
            ),
            texture,
            None,
            Some(Rectangle::new(
                (0.0, 0.0).into(),
                (f64::from(width), f64::from(height)).into(),
            )),
            Some(
                (
                    scale_x(x + width) - scale_x(x),
                    scale_y(y + height) - scale_y(y),
                )
                    .into(),
            ),
            Kind::Unspecified,
        )
    }

    pub fn search_element(
        &self,
        state: &MenuState,
        rect: Rectangle<i32, Logical>,
    ) -> Option<TextureRenderElement<GlesTexture>> {
        if state.session_screen() {
            return None;
        }
        let (_, texture) = self.search.as_ref()?;
        let [x, y, _, _] = state.search_box().bounds;
        let [a, b, w, h] = state.layout.query.bounds;
        Some(Self::element(
            state.size(),
            texture,
            rect,
            [x + a, y + b, w, h],
        ))
    }

    pub fn highlights(
        &self,
        state: &MenuState,
        rect: Rectangle<i32, Logical>,
    ) -> impl Iterator<Item = TextureRenderElement<GlesTexture>> {
        // Smithay expects frontmost elements first, so draw focus above the fill.
        [
            (state.focused, 2),
            (state.hovered, usize::from(state.pressed == state.hovered)),
        ]
        .into_iter()
        .filter_map(move |(action, effect)| {
            let action = action?;
            let (_, [x, y, width, height]) = self
                .cached
                .as_ref()?
                .tiles
                .iter()
                .find(|(target, _)| *target == action)?;
            let texture = &self.effects.get(&(*width, *height))?[effect];
            Some(Self::element(
                state.size(),
                texture,
                rect,
                [*x, *y, *width, *height],
            ))
        })
    }

    pub fn update(
        &mut self,
        renderer: &mut GlesRenderer,
        state: &MenuState,
    ) -> Result<(), Box<dyn Error>> {
        let l = &state.layout;
        let search_active = !state.query.is_empty();
        let power = (state.standalone, state.pending_power, state.power_message);
        let same_query = self
            .search
            .as_ref()
            .is_some_and(|(query, _)| query == &state.query);
        let same_catalog = self
            .cached
            .as_ref()
            .is_some_and(|cached| Arc::ptr_eq(&cached.applications, &state.applications));
        if !same_catalog {
            self.icons.clear();
            self.app_icons.clear();
        }
        if same_query
            && same_catalog
            && self.cached.as_ref().is_some_and(|cached| {
                cached.view == state.view && cached.page == state.page && cached.power == power
            })
        {
            return Ok(());
        }
        let results: Vec<_> = state.entries().map(|(index, _)| index).collect();
        let [surface, ink, accent, muted] = self.colors.map(super::svg::color);
        if !same_query {
            let text = if search_active {
                app_label(&state.query, 64)
            } else {
                "Найти приложение".into()
            };
            let color = if search_active { &ink } else { &muted };
            let [_, _, qw, qh] = l.query.bounds.map(|n| n as u32);
            let svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="{qw}" height="{qh}"><text y="{}" fill="{color}" font-family="{}" font-size="{}">{text}</text></svg>"#,
                l.query.baseline, l.font_family, l.query.size
            );
            let tree = usvg::Tree::from_str(&svg, &self.options)?;
            let mut pixmap =
                tiny_skia::Pixmap::new(qw, qh).ok_or("Search texture allocation failed")?;
            resvg::render(
                &tree,
                tiny_skia::Transform::from_translate(
                    (qw as f32 - tree.root().bounding_box().right()).min(0.0),
                    0.0,
                ),
                &mut pixmap.as_mut(),
            );
            let image = image::RgbaImage::from_raw(qw, qh, pixmap.take())
                .ok_or("Invalid search texture")?;
            self.search = Some((state.query.clone(), upload(renderer, image)?));
            self.render_revision = self.render_revision.wrapping_add(1);
        }
        if self.cached.as_ref().is_some_and(|previous| {
            same_catalog
                && previous.total == state.matches.len()
                && previous.results == results
                && previous.page == state.page
                && previous.search_active == search_active
                && previous.view == state.view
                && previous.power == power
        }) {
            return Ok(());
        }

        let (width, height) = l.size;
        let tiles: Vec<_> = state.targets().collect();
        let mut app_icon = |index, app: &Application| {
            self.app_icons
                .entry(index)
                .or_insert_with(|| Icon::application(None, Some(&app.id)))
                .clone()
        };
        let header = || {
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}"><g font-family="{}">"#,
                l.font_family
            )
        };
        if !same_catalog
            || self.base.as_ref().is_none_or(|base| {
                !Arc::ptr_eq(&base.layout, l)
                    || base.view != state.view
                    || base.searching != search_active
            })
        {
            let mut ui = layout::Painter {
                path_width: l.path_width,
                svg: format!(
                    r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}"><rect x=".5" y=".5" width="{}" height="{}" rx="{}" fill="{surface}" stroke="{accent}" stroke-opacity="{}"/><g font-family="{}">"#,
                    width - 1,
                    height - 1,
                    l.radius,
                    l.border_opacity,
                    l.font_family
                ),
                icons: Vec::new(),
                ink: &ink,
                muted: &muted,
                accent: &accent,
            };
            let user = app_label(gio::glib::user_name().to_string_lossy().as_ref(), 13);
            let (title, subtitle) = state.heading();
            if let Some(sidebar) = &l.sidebar {
                ui.draw(sidebar, 0, &[], None);
            }
            if state.home() {
                if l.sidebar.is_some() {
                    ui.draw(
                        &l.home,
                        0,
                        &[
                            "Все приложения",
                            &format!("Всего: {}", state.applications.len()),
                        ],
                        None,
                    );
                } else {
                    ui.draw(&l.home, 0, &[title, "UwU OS"], None);
                }
            } else {
                ui.draw(&l.back, 0, &[], None);
                let session_label;
                let subtitle = if search_active {
                    let scope = match state.view {
                        View::Applications(Some(category)) => CATEGORIES
                            .iter()
                            .find(|entry| entry.0 == category)
                            .map_or("Все приложения", |entry| entry.1),
                        _ => "Все приложения",
                    };
                    session_label = format!("{scope} · Найдено: {}", state.matches.len());
                    &session_label
                } else if state.view == View::Session {
                    session_label = format!("Сеанс пользователя {user}");
                    &session_label
                } else {
                    subtitle
                };
                ui.draw(&l.heading, 0, &[title, subtitle], None);
            }
            if !state.session_screen() {
                ui.draw(state.search_box(), 0, &[], None);
                if search_active {
                    ui.draw(&l.clear, 0, &[], None);
                }
            }
            if state.home() || l.sidebar.is_some() {
                ui.draw(&l.quick_title, 0, &["Быстрый доступ"], None);
                for (slot, (index, app)) in state.pinned().enumerate() {
                    let (title, detail) = match app.id.as_str() {
                        SETTINGS_APP_ID => ("Настройки", "Система"),
                        TERMINAL_APP_ID => ("Мурмур", "Терминал"),
                        _ => ("Лапка", "Файлы и папки"),
                    };
                    ui.draw(&l.pin, slot, &[title, detail], Some(app_icon(index, app)));
                }
                for (index, (_, title, description, icon)) in HOME_TILES.into_iter().enumerate() {
                    let count = if index == 0 {
                        state.applications.len()
                    } else {
                        state.category_entries().count()
                    };
                    let values = [title, description, &count.to_string()];
                    let selected = match state.view {
                        View::Home | View::Applications(None) => index == 0,
                        View::Categories | View::Applications(Some(_)) => index == 1,
                        _ => false,
                    };
                    if l.sidebar.is_some() && selected {
                        ui.draw_with_opacity(
                            &l.catalog,
                            index,
                            &values,
                            Some(Icon::Theme(icon)),
                            l.selected_opacity,
                        );
                    } else {
                        ui.draw(&l.catalog, index, &values, Some(Icon::Theme(icon)));
                    }
                }
                ui.draw(&l.profile, 0, &[&user, "UwU OS"], None);
                if state.session_screen() {
                    ui.draw_with_opacity(
                        &l.session,
                        0,
                        &["Сеанс и питание"],
                        None,
                        l.selected_opacity,
                    );
                } else {
                    ui.draw(&l.session, 0, &["Сеанс и питание"], None);
                }
            }
            ui.svg.push_str("</g></svg>");
            let tree = usvg::Tree::from_str(&ui.svg, &self.options)?;
            let mut pixels = tiny_skia::Pixmap::new(width as u32, height as u32)
                .ok_or("Menu allocation failed")?;
            resvg::render(
                &tree,
                tiny_skia::Transform::identity(),
                &mut pixels.as_mut(),
            );
            self.base = Some(MenuBase {
                layout: l.clone(),
                view: state.view,
                searching: search_active,
                pixels,
                icons: ui.icons,
            });
        }
        let base = self.base.as_ref().unwrap();
        let mut ui = layout::Painter {
            path_width: l.path_width,
            svg: header(),
            icons: Vec::new(),
            ink: &ink,
            muted: &muted,
            accent: &accent,
        };
        if let View::Power(action) = state.view {
            ui.draw(
                &l.confirmation,
                0,
                &[action.label(), action.description()],
                None,
            );
            ui.draw(&l.cancel, 0, &["Отмена"], None);
            ui.draw(&l.confirm, 0, &["Подтвердить"], None);
        } else if state.view == View::Session && state.standalone {
            for (index, action) in PowerAction::ALL.into_iter().enumerate() {
                let detail = match action {
                    PowerAction::Lock => "Потребуется пароль текущего пользователя",
                    PowerAction::Logout => "Вернуться к экрану входа",
                    PowerAction::Suspend => "Продолжить работу после пробуждения",
                    PowerAction::Reboot => "Выключить и снова запустить компьютер",
                    PowerAction::PowerOff => "Завершить работу компьютера",
                };
                ui.draw(&l.power, index, &[action.label(), detail], None);
            }
            let message = if state.pending_power {
                "Ожидаем ответа системы…"
            } else {
                match state.power_message {
                    Some(PowerEvent::Unavailable) => "Действие недоступно для этого сеанса.",
                    Some(PowerEvent::Failed) => "Действие отменено или отклонено системой.",
                    _ => "",
                }
            };
            ui.draw(&l.message, 0, &[message], None);
        } else if state.view == View::Session {
            for (index, (title, detail)) in [
                ("Заблокировать экран", "Пока недоступно"),
                ("Выйти из сеанса", "Закройте окно UwU OS, чтобы выйти"),
                (
                    "Выключить или перезагрузить",
                    "Управление питанием пока недоступно",
                ),
            ]
            .into_iter()
            .enumerate()
            {
                ui.draw(&l.power, index, &[title, detail], None);
            }
        } else if state.categories() {
            for (slot, (_, title, icon, count)) in state.category_entries().enumerate() {
                ui.draw(
                    &l.category,
                    slot,
                    &[title, &count.to_string()],
                    Some(Icon::Theme(icon)),
                );
            }
            if state.category_entries().next().is_none() {
                ui.draw(&l.empty, 0, &["Нет установленных приложений"], None);
            }
        } else if state.list() {
            for (slot, (index, app)) in state.entries().enumerate() {
                ui.draw(
                    &l.application,
                    slot,
                    &[
                        &app_label(&app.name, l.application.max_chars.unwrap_or(42)),
                        &app_label(app_description(app), 48),
                    ],
                    Some(app_icon(index, app)),
                );
            }
            if results.is_empty() {
                ui.draw(
                    &l.empty,
                    0,
                    &[
                        "Приложения не найдены",
                        if search_active {
                            "Проверьте название или измените запрос"
                        } else {
                            ""
                        },
                    ],
                    None,
                );
                if search_active {
                    ui.draw(&l.show_all, 0, &["Открыть все приложения"], None);
                }
            }
        }
        if state.can_page(-1) || state.can_page(1) {
            if state.can_page(-1) {
                ui.draw(&l.previous, 0, &["Назад"], None);
            }
            if state.can_page(1) {
                ui.draw(&l.next, 0, &["Далее"], None);
            }
            ui.draw(
                &l.page,
                0,
                &[&format!(
                    "{} из {}",
                    state.page + 1,
                    state.matches.len().div_ceil(l.page_size)
                )],
                None,
            );
        }
        let layout::Painter { mut svg, icons, .. } = ui;
        svg.push_str("</g></svg>");
        let tree = usvg::Tree::from_str(&svg, &self.options)?;
        let mut canvas = base.pixels.clone();
        resvg::render(
            &tree,
            tiny_skia::Transform::identity(),
            &mut canvas.as_mut(),
        );
        for (icon, x, y, size) in base.icons.iter().cloned().chain(icons) {
            let directory = self.icon_directory.as_deref();
            let pixmap = self
                .icons
                .entry((icon, size))
                .or_insert_with_key(|(icon, _)| {
                    let image = icon.render(directory, size as u32)?;
                    let extent = tiny_skia::IntSize::from_wh(image.width(), image.height())?;
                    tiny_skia::Pixmap::from_vec(image.into_raw(), extent)
                });
            if let Some(pixmap) = pixmap {
                canvas.draw_pixmap(
                    x + (size - pixmap.width() as i32) / 2,
                    y + (size - pixmap.height() as i32) / 2,
                    pixmap.as_ref(),
                    &tiny_skia::PixmapPaint::default(),
                    tiny_skia::Transform::identity(),
                    None,
                );
            }
        }
        let image = image::RgbaImage::from_raw(width as u32, height as u32, canvas.take())
            .ok_or("Invalid menu texture")?;
        for &(_, [_, _, width, height]) in &tiles {
            if let std::collections::hash_map::Entry::Vacant(entry) =
                self.effects.entry((width, height))
            {
                let stroke_width = i32::from(l.focus_width);
                let inset = stroke_width as f32 / 2.;
                let radius = l.focus_radius;
                let mut render_effect = |opacity, stroke| -> Result<_, Box<dyn Error>> {
                    let svg = format!(
                        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}"><rect x="{inset}" y="{inset}" width="{}" height="{}" rx="{radius}" fill="{accent}" fill-opacity="{opacity}" stroke="{stroke}" stroke-width="{stroke_width}"/></svg>"#,
                        width - stroke_width,
                        height - stroke_width,
                    );
                    let tree = usvg::Tree::from_str(&svg, &self.options)?;
                    let (width, height) = (width as u32, height as u32);
                    let mut pixmap = tiny_skia::Pixmap::new(width, height)
                        .ok_or("Highlight allocation failed")?;
                    resvg::render(
                        &tree,
                        tiny_skia::Transform::identity(),
                        &mut pixmap.as_mut(),
                    );
                    let image = image::RgbaImage::from_raw(width, height, pixmap.take())
                        .ok_or("Invalid highlight texture")?;
                    upload(renderer, image)
                };
                entry.insert([
                    render_effect(l.hover_opacity, "none")?,
                    render_effect(l.pressed_opacity, "none")?,
                    render_effect(0.0, &accent)?,
                ]);
            }
        }
        self.render_revision = self.render_revision.wrapping_add(1);
        self.cached = Some(MenuContent {
            applications: state.applications.clone(),
            total: state.matches.len(),
            results,
            page: state.page,
            search_active,
            power,
            view: state.view,
            texture: upload(renderer, image)?,
            tiles,
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Action, MenuState, PowerAction, PowerEvent, View};

    #[test]
    fn power_requires_standalone_confirmation_and_prevents_duplicate_requests() {
        let mut menu = MenuState {
            view: View::Session,
            ..MenuState::default()
        };
        menu.choose_power(PowerAction::Suspend);
        assert!(menu.view == View::Session);
        assert!(!menu.begin_power(PowerAction::Suspend));

        menu.standalone = true;
        menu.choose_power(PowerAction::Suspend);
        assert!(menu.focused == Some(Action::PowerCancel));
        assert!(!menu.begin_power(PowerAction::PowerOff));
        assert!(menu.begin_power(PowerAction::Suspend));
        menu.reset();
        menu.view = View::Session;
        menu.choose_power(PowerAction::Reboot);
        assert!(menu.view == View::Session);

        menu.power_result(PowerEvent::Finished);
        menu.choose_power(PowerAction::Reboot);
        assert!(menu.begin_power(PowerAction::Reboot));
    }
}
