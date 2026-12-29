//! Additional settings pages built from the shared settings templates.
use crate::{
    design::{
        Action, Design, Id, Interaction, Network, Node, Rect, Region, Result, Segment, State,
        Trigger, Vertex,
    },
    system::{Config, Operation, WindowLayout},
};
use gtk::prelude::*;
use std::{cell::Cell, collections::HashMap};

use crate::cooling::PAGE as COOLING;
use crate::pointer::{MOUSE, PAD};
const CATEGORIES: [(Id, &str, &str); 4] = [
    (MOUSE, "Мышь", "Скорость и кнопки"),
    (PAD, "Тачпад", "Касания и прокрутка"),
    (NOTIFICATIONS, "Уведомления", "Показ и длительность"),
    (PANELS, "Панели оболочки", "Меню, трей и DockBar"),
];
const PAGE: Id = 4_000_000_000;
pub const NOTIFICATIONS: Id = PAGE + 1;
pub const PANELS: Id = PAGE + 10;
pub const MENU_PANEL: Id = PAGE + 11;
pub const TRAY_PANEL: Id = PAGE + 12;
pub const DOCK_PANEL: Id = PAGE + 13;
pub const fn panel_row(page: Id, index: u32) -> Id {
    4_100_000_000 + (page - PANELS) * 100 + index
}
const TIME_ROW: Id = PAGE + 2;
const DISABLED_ROW: Id = PAGE + 3;
const TEST_ROW: Id = PAGE + 4;
const TILE_TEMPLATE: Id = 2758;
const ACTIVE_NAV: Id = 2726;
const INACTIVE_NAV: Id = 2750;
const OVERVIEW_NAV: Id = 2810;
const TITLE_TEMPLATE: Id = 2753;
const SUBTITLE_TEMPLATE: Id = 2757;
const LABEL_TEMPLATE: Id = 2761;
const DETAIL_TEMPLATE: Id = 2762;

struct Builder<'a> {
    design: &'a mut Design,
    config: &'a mut Config,
    next: Id,
}
impl Builder<'_> {
    fn insert(&mut self, node: Node) -> Result<()> {
        if self.design.nodes.contains_key(&node.id) {
            return Err(std::io::Error::other("System settings layer collision").into());
        }
        self.design.nodes.insert(node.id, node);
        Ok(())
    }
    fn copy(&mut self, source: Id, forced: Option<Id>, map: &mut HashMap<Id, Id>) -> Result<Id> {
        let mut node = self.design.nodes.get(&source).cloned().ok_or_else(|| {
            std::io::Error::other(format!("Missing system settings template {source}"))
        })?;
        let id = forced.unwrap_or_else(|| {
            let id = self.next;
            self.next += 1;
            id
        });
        map.insert(source, id);
        node.id = id;
        node.children = node
            .children
            .iter()
            .map(|child| self.copy(*child, None, map))
            .collect::<Result<Vec<_>>>()?;
        self.insert(node)?;
        if let Some(action) = self.config.actions.get(&source).cloned() {
            self.config.actions.insert(id, action);
        }
        Ok(id)
    }
    fn clone(&mut self, source: Id) -> Result<Id> {
        self.copy(source, None, &mut HashMap::new())
    }
    fn nav(&mut self, id: Id, dest: Id) {
        self.design.nodes.get_mut(&id).unwrap().interactions = vec![Interaction {
            trigger: Trigger {
                kind: "onClick".into(),
            },
            actions: vec![Action::Navigate { dest }],
        }];
    }
    fn label(&mut self, id: Id, value: &str) {
        let node = self.design.nodes.get_mut(&id).unwrap();
        node.name = value.into();
        node.characters = Some(value.into());
        node.bound.remove("characters");
    }
    fn icon(&mut self, id: Id, dest: Id) {
        let node = self.design.nodes.get_mut(&id).unwrap();
        let (w, h) = (node.width, node.height);
        node.transform[4] += (w - 16.0) / 2.0;
        node.transform[5] += (h - 16.0) / 2.0;
        node.width = 16.0;
        node.height = 16.0;
        let mut contours: Vec<Vec<(f64, f64)>> = Vec::new();
        if dest == COOLING {
            for i in 0..4 {
                let (s, c) = (i as f64 * std::f64::consts::FRAC_PI_2).sin_cos();
                contours.push(
                    [
                        (0., -1.),
                        (-2., -3.),
                        (-2., -6.),
                        (0., -7.5),
                        (3., -7.),
                        (5., -5.),
                        (2., -4.),
                    ]
                    .into_iter()
                    .map(|(x, y)| (8. + x * c - y * s, 8. + x * s + y * c))
                    .collect(),
                );
            }
        } else if dest == PAD {
            contours.push(vec![(0., 2.), (16., 2.), (16., 14.), (0., 14.)]);
            contours.push(vec![(1.5, 3.5), (14.5, 3.5), (14.5, 9.), (1.5, 9.)]);
            for x in [1.5, 8.75] {
                contours.push(vec![
                    (x, 10.5),
                    (x + 5.75, 10.5),
                    (x + 5.75, 12.5),
                    (x, 12.5),
                ]);
            }
        } else if dest == MOUSE {
            contours.push(vec![
                (2., 7.),
                (7., 7.),
                (7., 0.5),
                (5., 1.),
                (3., 3.),
                (2., 5.),
            ]);
            contours.push(vec![
                (9., 7.),
                (14., 7.),
                (14., 5.),
                (13., 3.),
                (11., 1.),
                (9., 0.5),
            ]);
            contours.push(vec![
                (2., 8.5),
                (14., 8.5),
                (14., 10.),
                (13., 13.),
                (11., 15.),
                (8., 16.),
                (5., 15.),
                (3., 13.),
                (2., 10.),
            ]);
        } else if dest == NOTIFICATIONS {
            contours.push(vec![
                (2.0, 12.0),
                (3.5, 10.0),
                (3.5, 6.0),
                (4.5, 3.8),
                (6.0, 2.4),
                (7.0, 2.0),
                (7.0, 1.0),
                (9.0, 1.0),
                (9.0, 2.0),
                (10.0, 2.4),
                (11.5, 3.8),
                (12.5, 6.0),
                (12.5, 10.0),
                (14.0, 12.0),
            ]);
            contours.push(vec![(6.0, 13.2), (10.0, 13.2), (9.2, 15.0), (6.8, 15.0)]);
        } else {
            contours.push(
                (0..32)
                    .map(|i| {
                        let a = f64::from(i) * std::f64::consts::TAU / 32.0;
                        let r = if i % 4 < 2 { 7.5 } else { 5.8 };
                        (8.0 + r * a.cos(), 8.0 + r * a.sin())
                    })
                    .collect(),
            );
            contours.push(
                (0..20)
                    .map(|i| {
                        let a = f64::from(i) * std::f64::consts::TAU / 20.0;
                        (8.0 + 2.7 * a.cos(), 8.0 + 2.7 * a.sin())
                    })
                    .collect(),
            );
        }
        let mut vertices = Vec::new();
        let mut segments = Vec::new();
        let mut loops = Vec::new();
        for points in contours {
            let start = vertices.len();
            let count = points.len();
            let first = segments.len();
            vertices.extend(points.into_iter().map(|(x, y)| Vertex { x, y }));
            for i in 0..count {
                segments.push(Segment {
                    a: start + i,
                    b: start + (i + 1) % count,
                    ta: [0.0; 2],
                    tb: [0.0; 2],
                });
            }
            loops.push((first..segments.len()).collect());
        }
        node.network = Some(Network {
            vertices,
            segments,
            regions: vec![Region {
                loops,
                winding: "evenOdd".into(),
            }],
        });
        // Existing template vectors already carry the native icon paint.
    }
    fn sidebar(&mut self, active: bool, dest: Id, title: &str) -> Result<Id> {
        let id = self.clone(if active { ACTIVE_NAV } else { INACTIVE_NAV })?;
        let children = self.design.nodes[&id].children.clone();
        let node = self.design.nodes.get_mut(&id).unwrap();
        node.name = format!("Раздел · {title}");
        node.bound.remove("y");
        for child in children {
            match self.design.nodes[&child].kind.as_str() {
                "text" => self.label(child, title),
                "vector" => self.icon(child, dest),
                _ => {}
            }
        }
        self.nav(id, dest);
        Ok(id)
    }
    fn tile(&mut self, title: &str, detail: &str, y: f64, dest: Id) -> Result<Id> {
        let id = self.clone(TILE_TEMPLATE)?;
        let children = self.design.nodes[&id].children.clone();
        let node = self.design.nodes.get_mut(&id).unwrap();
        node.name = format!("Раздел · {title}");
        node.transform[5] = y;
        node.bound.remove("y");
        self.icon(children[1], dest);
        self.label(children[2], title);
        self.label(children[3], detail);
        self.nav(id, dest);
        Ok(id)
    }
    fn text(&mut self, template: Id, value: &str, x: f64, y: f64, w: f64, h: f64) -> Result<Id> {
        let id = self.clone(template)?;
        self.label(id, value);
        let node = self.design.nodes.get_mut(&id).unwrap();
        node.transform[4] = x;
        node.transform[5] = y;
        node.width = w;
        node.height = h;
        // Keep the template's adaptive x binding for top-level content.
        node.bound.remove("y");
        node.bound.remove("width");
        node.bound.remove("height");
        Ok(id)
    }
    fn row(
        &mut self,
        id: Id,
        y: f64,
        title: &str,
        detail: &str,
        action: Option<Operation>,
    ) -> Result<Id> {
        let mut node = self.design.nodes[&TILE_TEMPLATE].clone();
        node.id = id;
        node.name = title.into();
        node.width = 704.0;
        node.height = 82.0;
        node.transform[5] = y;
        node.bound.remove("y");
        node.bound.remove("width");
        node.interactions.clear();
        let label = self.text(LABEL_TEMPLATE, title, 16.0, 16.0, 420.0, 23.0)?;
        let hint = self.text(DETAIL_TEMPLATE, detail, 16.0, 44.0, 420.0, 23.0)?;
        for child in [label, hint] {
            self.design.nodes.get_mut(&child).unwrap().bound.remove("x");
        }
        node.children = vec![label, hint];
        self.insert(node)?;
        if let Some(action) = action {
            self.config.actions.insert(id, action);
        }
        Ok(id)
    }
    fn frame(
        &mut self,
        id: Id,
        title: &str,
        content: Vec<Id>,
        base: &Node,
        layout: &WindowLayout,
    ) -> Result<()> {
        let mut map = HashMap::new();
        let mut children = Vec::new();
        // Sidebar navigation rows are siblings of the sidebar backgrounds,
        // not listed in WindowLayout.sidebar (which only resizes backgrounds).
        for &source in &base.children {
            if layout.center.contains(&source) {
                continue;
            }
            let template = if source == ACTIVE_NAV {
                OVERVIEW_NAV
            } else {
                source
            };
            let child = self.copy(template, None, &mut map)?;
            map.insert(source, child);
            children.push(child);
        }
        children.extend(content.iter().copied());
        let mut root = base.clone();
        root.id = id;
        root.name = title.into();
        root.children = children;
        root.transform[4] = 0.0;
        root.transform[5] = 0.0;
        root.height = content
            .iter()
            .map(|id| {
                let n = &self.design.nodes[id];
                n.transform[5] + n.height + 24.0
            })
            .fold(root.height, f64::max);
        self.insert(root)?;
        let remap = |ids: &[Id]| -> Vec<Id> { ids.iter().map(|id| map[id]).collect() };
        self.config.window_layout.insert(
            id,
            WindowLayout {
                header: map[&layout.header],
                sidebar: remap(&layout.sidebar),
                right: remap(&layout.right),
                center: content,
                top: remap(&layout.top),
                left: remap(&layout.left),
                search: map[&layout.search],
            },
        );
        self.design.frames.push(id);
        Ok(())
    }
}

pub fn install(design: &mut Design, config: &mut Config) -> Result<()> {
    let cooling = uwu_cooling::has_controller();
    let mut categories = CATEGORIES.to_vec();
    if cooling {
        categories.push((COOLING, "Охлаждение", "Обороты и нагрев"));
    }
    let overview = config.overview;
    let base = design.nodes[&overview].clone();
    let layout = config.window_layout[&overview].clone();
    let mut b = Builder {
        design,
        config,
        next: PAGE + 100,
    };
    let mut center = layout.center.clone();
    let about = center.pop().unwrap();
    let users = *center.last().unwrap();
    let slots = [
        b.design.nodes[&users].clone(),
        b.design.nodes[&about].clone(),
    ];
    let step = slots[0].transform[5] - b.design.nodes[&center[center.len() - 3]].transform[5];
    for (page, name, description) in categories.iter().copied() {
        let tile = b.tile(name, description, 0., page)?;
        center.push(tile);
        b.design
            .nodes
            .get_mut(&overview)
            .unwrap()
            .children
            .push(tile);
    }
    center.push(about);
    for (i, id) in center
        .iter()
        .rev()
        .take(categories.len() + 1)
        .rev()
        .enumerate()
    {
        let slot = &slots[(i + 1) % 2];
        let node = b.design.nodes.get_mut(id).unwrap();
        node.transform[4] = slot.transform[4];
        node.transform[5] = slot.transform[5] + i.div_ceil(2) as f64 * step;
        node.bound.remove("y");
        node.bound.remove("x");
        if let Some(x) = slot.bound.get("x") {
            node.bound.insert("x".into(), x.clone());
        }
    }
    if cooling
        && let Some(power) = center
            .iter()
            .position(|id| b.design.nodes[id].name == "Раздел · Питание")
    {
        let tile = center.remove(center.len() - 2);
        center.insert(power + 1, tile);
    }
    b.config.window_layout.get_mut(&overview).unwrap().center = center;
    b.design.nodes.get_mut(&overview).unwrap().height = base.height.max(750.);
    for (page, name, _) in CATEGORIES.into_iter().take(2) {
        let title = b.text(TITLE_TEMPLATE, name, 264., 75., 500., 37.)?;
        let subtitle = b.text(
            SUBTITLE_TEMPLATE,
            "Изменения применяются сразу",
            264.,
            114.,
            704.,
            20.,
        )?;
        let mut content = vec![title, subtitle];
        for (index, field) in crate::pointer::fields(page).enumerate() {
            let (label, hint) = field.caption();
            content.push(b.row(
                panel_row(page, index as u32),
                150. + 94. * index as f64,
                label,
                hint,
                None,
            )?);
        }
        b.frame(page, &format!("PinkPie · {name}"), content, &base, &layout)?;
    }
    let title = b.text(TITLE_TEMPLATE, "Уведомления", 264.0, 75.0, 500.0, 37.0)?;
    let back = b.text(SUBTITLE_TEMPLATE, "‹ Обзор", 264.0, 114.0, 400.0, 20.0)?;
    b.nav(back, overview);
    b.row(
        DISABLED_ROW,
        150.0,
        "Уведомления",
        "Показывать текущие и новые уведомления",
        Some(Operation::ToggleNotifications),
    )?;
    b.row(
        TIME_ROW,
        244.0,
        "Время показа",
        "0 — не закрывать",
        Some(Operation::FocusNotificationTimeout),
    )?;
    b.row(
        TEST_ROW,
        338.0,
        "Тестовое уведомление",
        "Нажмите, чтобы проверить отображение",
        Some(Operation::TestNotification),
    )?;
    b.frame(
        NOTIFICATIONS,
        "PinkPie · Уведомления",
        vec![title, back, DISABLED_ROW, TIME_ROW, TEST_ROW],
        &base,
        &layout,
    )?;
    let title = b.text(TITLE_TEMPLATE, "Панели оболочки", 264.0, 75.0, 500.0, 37.0)?;
    let back = b.text(SUBTITLE_TEMPLATE, "‹ Обзор", 264.0, 114.0, 400.0, 20.0)?;
    b.nav(back, overview);
    let mut content = vec![title, back];
    for (index, (page, name, description)) in [
        (MENU_PANEL, "Системное меню", "Название и расположение"),
        (TRAY_PANEL, "Системный трей", "Индикаторы и расположение"),
        (DOCK_PANEL, "DockBar", "Размер и расположение"),
    ]
    .into_iter()
    .enumerate()
    {
        content.push(b.tile(name, description, 138.0 + 113.0 * index as f64, page)?);
    }
    b.frame(PANELS, "PinkPie · Панели оболочки", content, &base, &layout)?;
    for (page, name) in [
        (MENU_PANEL, "Системное меню"),
        (TRAY_PANEL, "Системный трей"),
        (DOCK_PANEL, "DockBar"),
    ] {
        let title = b.text(TITLE_TEMPLATE, name, 264.0, 75.0, 500.0, 37.0)?;
        let back = b.text(
            SUBTITLE_TEMPLATE,
            "‹ Панели оболочки",
            264.0,
            114.0,
            400.0,
            20.0,
        )?;
        b.nav(back, PANELS);
        let mut content = vec![title, back];
        let mut rows = vec![
            ("Автоскрытие", "Появление при наведении"),
            ("По горизонтали", "0% — слева, 100% — справа"),
            ("По вертикали", "0% — сверху, 100% — снизу"),
            ("Масштаб", "50–150% · сохраняет пропорции"),
        ];
        if page == DOCK_PANEL {
            rows[1] = ("Сторона экрана", "Расположение и ориентация DockBar");
            rows[2] = ("Положение вдоль края", "0% — начало, 100% — конец");
            rows.extend([
                (
                    "Превью при наведении",
                    "Живые миниатюры только в открытом списке",
                ),
                ("Задержка превью", "0–2000 мс"),
                ("Клик сворачивает окно", "Повторный клик по активному окну"),
                (
                    "Клик по группе",
                    "Показать окна вместо последнего активного",
                ),
                ("Средняя кнопка", "Открыть новое окно вместо сворачивания"),
                (
                    "Умное скрытие",
                    "Скрывать при перекрытии окном · приоритет над автоскрытием",
                ),
                ("Анимации", "Плавное появление и скрытие"),
                ("Адаптивный масштаб", "Уменьшать элементы при переполнении"),
                ("Минимальный масштаб", "50–150% · нижний предел адаптации"),
                ("Корзина", "Показывать на панели"),
                (
                    "Индикаторы окон",
                    "Показывать состояние запущенных приложений",
                ),
                ("Разделитель", "Между закреплёнными и запущенными"),
                ("Непрозрачность фона", "20–100%"),
                ("Радиус фона", "0–32 логических пикселя"),
                (
                    "Увеличение иконок (macOS)",
                    "Плавное увеличение под курсором и рядом с ним",
                ),
                ("Сила увеличения", "110–160% от обычного размера"),
                (
                    "Подпрыгивание при запуске",
                    "Короткая анимация запуска приложения",
                ),
            ]);
        }
        if page == MENU_PANEL {
            rows.push(("Название", "Подпись кнопки приложений"));
        }
        if page == TRAY_PANEL {
            rows.push(("Значки приложений", "StatusNotifierItem"));
            rows.extend(std::iter::repeat_n(
                ("Индикатор", "Показать · порядок"),
                uwu_preferences::panels::TrayModule::ALL.len(),
            ));
            rows.push(("Значки приложений", "Индивидуальные правила и порядок"));
        }
        if page == MENU_PANEL || page == TRAY_PANEL {
            rows.push((
                "Умное скрытие",
                "Скрывать при перекрытии окном · приоритет над автоскрытием",
            ));
            rows.push(("Непрозрачность фона", "0–100% · текст и значки не меняются"));
            rows.push(("Радиус фона", "0–32 · ограничен половиной высоты панели"));
        }
        rows.push(("Сбросить панель", "Восстановить исходные параметры"));
        for (index, (title, detail)) in rows.into_iter().enumerate() {
            let id = panel_row(page, index as u32);
            b.row(id, 150.0 + 94.0 * index as f64, title, detail, None)?;
            content.push(id);
        }
        b.frame(page, name, content, &base, &layout)?;
    }
    if cooling {
        let title = b.text(TITLE_TEMPLATE, "Охлаждение", 264., 75., 704., 37.)?;
        b.frame(COOLING, "PinkPie · Охлаждение", vec![title], &base, &layout)?;
    }
    for frame in b.config.window_layout.keys().copied().collect::<Vec<_>>() {
        let mut children = b.design.nodes[&frame].children.clone();
        let about = children
            .iter()
            .position(|id| {
                b.design.nodes[id].name == "Раздел · О системе"
                    && b.design.nodes[id].transform[4] == 12.
            })
            .unwrap_or(children.len());
        let category = match frame {
            MENU_PANEL | TRAY_PANEL | DOCK_PANEL => PANELS,
            _ => frame,
        };
        for (i, (dest, name, _)) in categories.iter().copied().enumerate() {
            let position = if dest == COOLING {
                children
                    .iter()
                    .position(|id| {
                        let node = &b.design.nodes[id];
                        node.name == "Раздел · Питание" && node.transform[4] == 12.
                    })
                    .map_or(about + i, |power| power + 1)
            } else {
                about + i
            };
            children.insert(position, b.sidebar(category == dest, dest, name)?);
        }
        let mut y = 72.;
        for id in &children {
            let node = b.design.nodes.get_mut(id).unwrap();
            if node.name.starts_with("Раздел · ") && node.transform[4] == 12. {
                node.transform[5] = y;
                node.bound.remove("y");
                y += 41.;
            }
        }
        let page = b.design.nodes.get_mut(&frame).unwrap();
        page.children = children;
        page.height = page.height.max(y + 5.);
    }
    Ok(())
}

// Use the session's named GTK palette, including when the theme changes.
const MATERIAL_CONTROLS_CSS: &str = r#"
switch.uwu-notification-switch {
    background-image: none;
    background-color: mix(@theme_bg_color, @theme_fg_color, 0.12);
    border: 1px solid mix(@theme_bg_color, @theme_fg_color, 0.25);
    border-radius: 999px;
    box-shadow: none;
    min-width: 40px;
    min-height: 22px;
    padding: 1px;
    color: transparent;
}
switch.uwu-notification-switch:checked {
    background-color: @theme_selected_bg_color;
    border-color: @theme_selected_bg_color;
}
switch.uwu-notification-switch slider {
    background-image: none;
    background-color: mix(@theme_bg_color, @theme_fg_color, 0.72);
    border: none;
    border-radius: 999px;
    box-shadow: none;
    min-width: 18px;
    min-height: 18px;
    margin: 2px;
}
switch.uwu-notification-switch:checked slider {
    background-color: @theme_selected_fg_color;
}
switch.uwu-notification-switch image {
    color: transparent;
    -gtk-icon-shadow: none;
}
switch.uwu-notification-switch:focus {
    box-shadow: 0 0 0 2px @theme_selected_bg_color;
}
"#;

// Native, keyboard-editable GTK widgets in the drawing area's coordinate space.
// They are only visible on the notifications subpage and never cover sticky chrome.
pub struct Controls {
    pub seconds: gtk::Scale,
    pub enabled: gtk::Switch,
    pub syncing: Cell<bool>,
}
impl Controls {
    pub fn new(overlay: &gtk::Overlay) -> Self {
        let seconds = crate::slider::timeout();
        seconds.set_tooltip_text(Some(
            "Время показа в секундах · 0 — не закрывать автоматически",
        ));
        let enabled = gtk::Switch::new();
        enabled.set_tooltip_text(Some("Показывать уведомления"));
        enabled.set_size_request(44, 26);
        enabled.style_context().add_class("uwu-notification-switch");
        let provider = gtk::CssProvider::new();
        match provider.load_from_data(MATERIAL_CONTROLS_CSS.as_bytes()) {
            Ok(()) => {
                if let Some(screen) = gtk::prelude::WidgetExt::screen(overlay) {
                    // Scope these rules to settings widgets, above the session palette.
                    gtk::StyleContext::add_provider_for_screen(
                        &screen,
                        &provider,
                        gtk::STYLE_PROVIDER_PRIORITY_USER + 2,
                    );
                }
            }
            Err(error) => eprintln!("Cannot style notification controls: {error}"),
        }
        for widget in [
            seconds.clone().upcast::<gtk::Widget>(),
            enabled.clone().upcast(),
        ] {
            widget.set_halign(gtk::Align::Start);
            widget.set_valign(gtk::Align::Start);
            widget.set_no_show_all(true);
            overlay.add_overlay(&widget);
        }
        Self {
            seconds,
            enabled,
            syncing: Cell::new(false),
        }
    }
    pub fn place(
        &self,
        design: &Design,
        state: &mut State,
        frame: Id,
        overlay: bool,
        view: Rect,
        values: (u32, bool),
    ) {
        let show = frame == NOTIFICATIONS && !overlay;
        if !show {
            self.seconds.hide();
            self.enabled.hide();
            return;
        }
        self.syncing.set(true);
        if crate::slider::seconds(self.seconds.value()) != values.0 {
            crate::slider::sync(&self.seconds, crate::slider::position(values.0));
        }
        if self.enabled.is_active() == values.1 {
            self.enabled.set_active(!values.1);
        }
        self.syncing.set(false);
        for (widget, id, min_width) in [
            (self.seconds.clone().upcast::<gtk::Widget>(), TIME_ROW, 144),
            (self.enabled.clone().upcast(), DISABLED_ROW, 44),
        ] {
            let r = design.rect(state, &design.nodes[&id]);
            let center = r.y + r.h / 2.0;
            let min_height = if id == DISABLED_ROW { 26 } else { 36 };
            let half = f64::from(min_height) / 2.0;
            if center - half < view.y + 58.0 || center + half > view.y + view.h {
                widget.hide();
                continue;
            }
            // GTK returns zero preferred size for hidden widgets and includes
            // existing placement margins in its public preferred-size queries.
            widget.show();
            let (_, width) = widget.preferred_width();
            let (_, height) = widget.preferred_height();
            let width =
                f64::from((width - widget.margin_start() - widget.margin_end()).max(min_width));
            let height =
                f64::from((height - widget.margin_top() - widget.margin_bottom()).max(min_height));
            let x = (r.x + r.w - width - 16.0).max(0.0).round() as i32;
            let y = (r.y + (r.h - height) / 2.0).max(0.0).round() as i32;
            for child in &design.nodes[&id].children {
                let mut rect = design.rect(state, &design.nodes[child]);
                rect.w = (f64::from(x) - r.x - rect.x - 8.).max(0.);
                state.reflow.insert(*child, rect);
            }
            if widget.margin_start() != x {
                widget.set_margin_start(x);
            }
            if widget.margin_top() != y {
                widget.set_margin_top(y);
            }
            widget.set_visible(
                f64::from(y) >= view.y + 58.0 && f64::from(y) + height <= view.y + view.h,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn category_preserves_navigation_and_subpage() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Design/PinkPie");
        let mut config = Config::load(&root.join("settings.json")).unwrap();
        let mut design = Design::load_structure(config.page, config.overview).unwrap();
        install(&mut design, &mut config).unwrap();
        config.validate(&design).unwrap();
        assert!(!design.frames.contains(&PAGE));
        for (&id, layout) in &config.window_layout {
            let frame = &design.nodes[&id];
            for (dest, name, _) in CATEGORIES {
                let label = format!("Раздел · {name}");
                assert!(design.frames.contains(&dest));
                assert_eq!(
                    frame
                        .children
                        .iter()
                        .filter(|child| design.nodes[child].name == label
                            && design.nodes[child].transform[4] == 12.)
                        .count(),
                    1,
                    "{id} {name}"
                );
                if id == config.overview {
                    assert!(
                        layout
                            .center
                            .iter()
                            .any(|child| design.nodes[child].name == label)
                    );
                }
            }
        }
        assert!(design.nodes[&NOTIFICATIONS].children.contains(&TIME_ROW));
        assert!(design.nodes[&TRAY_PANEL].height > 1000.);
    }
}
