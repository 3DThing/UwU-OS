//! Native controls over the settings rows. All edits use the same
//! atomic session preferences transaction as the other system pages.
use crate::{
    design::{Design, Id, Rect, State},
    system_page::{DOCK_PANEL, MENU_PANEL, TRAY_PANEL, panel_row},
};
use gtk::{glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use uwu_preferences::{
    Preferences,
    panels::{Edge, Panels, Placement, TrayModule},
};

#[derive(Clone, Copy)]
enum Field {
    AutoHide,
    X,
    Y,
    Along,
    Scale,
}
fn placement(panels: &mut Panels, page: Id) -> &mut Placement {
    match page {
        MENU_PANEL => &mut panels.menu,
        TRAY_PANEL => &mut panels.tray,
        _ => &mut panels.dock,
    }
}
fn value(p: Placement, field: Field) -> u8 {
    match field {
        Field::X => p.x,
        Field::Y => p.y,
        Field::Along => p.along(),
        Field::Scale => p.scale_percent,
        Field::AutoHide => u8::from(p.auto_hide),
    }
}
fn change(p: &mut Placement, field: Field, value: u8) {
    match field {
        Field::X => p.x = value,
        Field::Y => p.y = value,
        Field::Along => {
            if p.dock_edge().vertical() {
                p.y = value
            } else {
                p.x = value
            }
        }
        Field::Scale => p.scale_percent = value,
        Field::AutoHide => p.auto_hide = value != 0,
    }
}
fn ordered(panels: &Panels) -> Vec<TrayModule> {
    let mut list = panels.tray_modules.clone();
    list.extend(
        TrayModule::ALL
            .into_iter()
            .filter(|module| !panels.tray_modules.contains(module)),
    );
    list
}

enum Editor {
    Pointer(crate::pointer::Field),
    Toggle(gtk::Switch, Field),
    Number(gtk::Scale, Field),
    Edge(gtk::ComboBoxText),
    Name(gtk::Entry),
    Applications(gtk::Switch),
    SmartHide(gtk::Switch),
    Appearance(gtk::Scale, bool), // true = radius, false = opacity
    DockToggle(gtk::Switch, u32),
    DockNumber(gtk::Scale, u32),
    Manage(gtk::Button),
    Reset(gtk::Button),
    Module {
        index: usize,
        enable: gtk::Switch,
        up: gtk::Button,
        down: gtk::Button,
    },
}
struct Row {
    page: Id,
    id: Id,
    widget: gtk::Widget,
    editor: Editor,
}
pub struct Controls {
    rows: Vec<Row>,
    syncing: Rc<Cell<bool>>,
    current: Rc<RefCell<Panels>>,
}

const CSS: &str = r#"
.uwu-panel-control entry, .uwu-panel-control button {
    background-image: none; background-color: mix(@theme_bg_color, @theme_selected_bg_color, 0.13);
    color: @theme_fg_color; border: 1px solid mix(@theme_bg_color, @theme_selected_bg_color, 0.28);
    border-radius: 18px; box-shadow: none; padding: 3px 7px;
}
scale.uwu-slider { padding: 2px 10px; }
scale.uwu-slider value { color: @theme_fg_color; font-weight: bold; }
scale.uwu-slider trough, scale.uwu-slider highlight {
    background: mix(@theme_bg_color, @theme_selected_bg_color, 0.23);
    min-height: 6px; border: none; border-radius: 6px; box-shadow: none;
}
scale.uwu-slider highlight, scale.uwu-slider slider { background: @theme_selected_bg_color; }
scale.uwu-slider slider { min-width: 18px; min-height: 18px; margin: -6px; border-radius: 50%; border: none; box-shadow: none; }
scale.uwu-slider:focus slider, scale.uwu-slider slider:hover { box-shadow: 0 0 0 5px alpha(@theme_selected_bg_color, 0.2); }
scale.uwu-slider:disabled { opacity: 0.45; }
.uwu-panel-control switch {
    background-image: none; background-color: mix(@theme_bg_color, @theme_fg_color, 0.12);
    border: 1px solid mix(@theme_bg_color, @theme_fg_color, 0.25); border-radius: 999px;
    min-width: 40px; min-height: 22px; padding: 1px; box-shadow: none; color: transparent;
}
.uwu-panel-control switch image { color: transparent; -gtk-icon-shadow: none; }
.uwu-panel-control switch:focus { box-shadow: 0 0 0 2px @theme_selected_bg_color; }
.uwu-panel-control switch:checked { background-color: @theme_selected_bg_color; border-color: @theme_selected_bg_color; }
.uwu-panel-control switch slider {
    background-image: none; background-color: mix(@theme_bg_color, @theme_fg_color, 0.78);
    border: none; border-radius: 999px; box-shadow: none;
    min-width: 18px; min-height: 18px; margin: 1px;
}
.uwu-panel-control switch:checked slider { background-color: @theme_selected_fg_color; }
.uwu-panel-control combobox button { padding: 5px 10px; }
.uwu-panel-control button:disabled { opacity: 0.4; }
.uwu-panel-control list { background-color: transparent; }
.uwu-panel-control row, .uwu-panel-control .uwu-indicator-row { background-color: mix(@theme_bg_color, @theme_selected_bg_color, 0.10); border-radius: 18px; padding: 10px; }
.uwu-panel-control button:hover { background-color: mix(@theme_bg_color, @theme_selected_bg_color, 0.24); }
.uwu-sheet {
 background-color: @theme_bg_color; color: @theme_fg_color;
 border-radius: 22px; padding: 18px 24px 24px;
}
.uwu-sheet .heading { font-size: 125%; font-weight: bold; }
.uwu-sheet list, .uwu-sheet viewport { background: transparent; }
.uwu-sheet row, .uwu-sheet button, .uwu-sheet entry {
 background: mix(@theme_bg_color, @theme_selected_bg_color, 0.10);
 color: @theme_fg_color; border: 1px solid transparent;
 border-radius: 16px; padding: 8px 16px; box-shadow: none;
}
.uwu-sheet row { margin: 3px 0; min-height: 32px; }
.uwu-sheet row:hover, .uwu-sheet button:hover, .uwu-sheet row:selected {
 background: mix(@theme_bg_color, @theme_selected_bg_color, 0.23);
}
.uwu-sheet entry:focus, .uwu-sheet row:focus, .uwu-sheet button:focus {
 border-color: @theme_selected_bg_color;
}
.uwu-sheet button.suggested-action { background: @theme_selected_bg_color; color: @theme_selected_fg_color; }
.uwu-sheet button:disabled { opacity: 0.48; }
.lapka { padding: 18px 22px; }
.lapka viewport, .lapka flowbox { background: transparent; }
.lapka button { background: transparent; padding: 5px 8px; border-radius: 12px; }
.lapka button:hover, .lapka button.current, .lapka button:checked { background: mix(@theme_bg_color, @theme_selected_bg_color, 0.19); }
.lapka flowboxchild { padding: 8px 8px 12px; border: 2px solid transparent; border-radius: 18px; background: mix(@theme_bg_color, @theme_fg_color, 0.055); color: @theme_fg_color; }
.lapka flowboxchild:hover { background: mix(@theme_bg_color, @theme_selected_bg_color, 0.15); }
.lapka flowboxchild:selected { border-color: @theme_selected_bg_color; background: mix(@theme_bg_color, @theme_selected_bg_color, 0.23); }
.lapka .footer { padding-top: 12px; border-top: 1px solid alpha(@theme_fg_color, 0.12); }
.lapka .footer button { padding: 7px 16px; }
.lapka .footer button.suggested-action { background: @theme_selected_bg_color; color: @theme_selected_fg_color; font-weight: bold; }
"#;

impl Controls {
    pub fn new(overlay: &gtk::Overlay) -> Self {
        let provider = gtk::CssProvider::new();
        if provider.load_from_data(CSS.as_bytes()).is_ok()
            && let Some(screen) = gtk::prelude::WidgetExt::screen(overlay)
        {
            gtk::StyleContext::add_provider_for_screen(
                &screen,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_USER + 2,
            );
        }
        let syncing = Rc::new(Cell::new(false));
        let current = Rc::new(RefCell::new(Preferences::load().unwrap_or_default().panels));
        let mut rows = Vec::new();
        for page in [MENU_PANEL, TRAY_PANEL, DOCK_PANEL] {
            for (index, mut field) in [Field::AutoHide, Field::X, Field::Y, Field::Scale]
                .into_iter()
                .enumerate()
            {
                if page == DOCK_PANEL && index == 2 {
                    field = Field::Along;
                }
                let (widget, editor) = if page == DOCK_PANEL && index == 1 {
                    let combo = gtk::ComboBoxText::new();
                    for edge in Edge::ALL {
                        combo.append_text(edge.label());
                    }
                    combo.set_size_request(120, 36);
                    (combo.clone().upcast::<gtk::Widget>(), Editor::Edge(combo))
                } else if index == 0 {
                    let toggle = gtk::Switch::new();
                    toggle.set_size_request(44, 26);
                    (
                        toggle.clone().upcast::<gtk::Widget>(),
                        Editor::Toggle(toggle, field),
                    )
                } else {
                    let (min, max) = if index >= 3 { (50., 150.) } else { (0., 100.) };
                    let scale = crate::slider::new(min, max, 1.);
                    (scale.clone().upcast(), Editor::Number(scale, field))
                };
                rows.push(Row {
                    page,
                    id: panel_row(page, index as u32),
                    widget,
                    editor,
                });
            }
            if page == MENU_PANEL {
                let entry = gtk::Entry::new();
                entry.set_max_length(48);
                entry.set_width_chars(12);
                entry.set_placeholder_text(Some("Без подписи"));
                rows.push(Row {
                    page,
                    id: panel_row(page, 4),
                    widget: entry.clone().upcast(),
                    editor: Editor::Name(entry),
                });
            }
            if page == TRAY_PANEL {
                let toggle = gtk::Switch::new();
                toggle.set_size_request(44, 26);
                rows.push(Row {
                    page,
                    id: panel_row(page, 4),
                    widget: toggle.clone().upcast(),
                    editor: Editor::Applications(toggle),
                });
                for index in 0..TrayModule::ALL.len() {
                    let container = gtk::Box::new(gtk::Orientation::Horizontal, 5);
                    let enable = gtk::Switch::new();
                    enable.set_valign(gtk::Align::Center);
                    let up =
                        gtk::Button::from_icon_name(Some("go-up-symbolic"), gtk::IconSize::Button);
                    let down = gtk::Button::from_icon_name(
                        Some("go-down-symbolic"),
                        gtk::IconSize::Button,
                    );
                    up.set_tooltip_text(Some("Переместить выше"));
                    down.set_tooltip_text(Some("Переместить ниже"));
                    container.pack_start(&enable, false, false, 0);
                    container.pack_start(&up, false, false, 0);
                    container.pack_start(&down, false, false, 0);
                    rows.push(Row {
                        page,
                        id: panel_row(page, 5 + index as u32),
                        widget: container.upcast(),
                        editor: Editor::Module {
                            index,
                            enable,
                            up,
                            down,
                        },
                    });
                }
                let button = gtk::Button::with_label("Настроить");
                rows.push(Row {
                    page,
                    id: panel_row(page, 5 + TrayModule::ALL.len() as u32),
                    widget: button.clone().upcast(),
                    editor: Editor::Manage(button),
                });
            }
            if page == DOCK_PANEL {
                for index in [4, 6, 7, 8, 9, 10, 11, 13, 14, 15, 18, 20] {
                    let toggle = gtk::Switch::new();
                    toggle.set_size_request(44, 26);
                    rows.push(Row {
                        page,
                        id: panel_row(page, index),
                        widget: toggle.clone().upcast(),
                        editor: Editor::DockToggle(toggle, index),
                    });
                }
                for (index, min, max, step) in [
                    (5, 0., 2000., 50.),
                    (12, 50., 150., 1.),
                    (16, 20., 100., 1.),
                    (17, 0., 32., 1.),
                    (19, 110., 160., 5.),
                ] {
                    let scale = crate::slider::new(min, max, step);
                    rows.push(Row {
                        page,
                        id: panel_row(page, index),
                        widget: scale.clone().upcast(),
                        editor: Editor::DockNumber(scale, index),
                    });
                }
            }
            if page == MENU_PANEL || page == TRAY_PANEL {
                let index = if page == MENU_PANEL {
                    5
                } else {
                    6 + TrayModule::ALL.len() as u32
                };
                let toggle = gtk::Switch::new();
                toggle.set_size_request(44, 26);
                rows.push(Row {
                    page,
                    id: panel_row(page, index),
                    widget: toggle.clone().upcast(),
                    editor: Editor::SmartHide(toggle),
                });
                for (offset, radius, max) in [(1, false, 100.), (2, true, 32.)] {
                    let scale = crate::slider::new(0., max, 1.);
                    rows.push(Row {
                        page,
                        id: panel_row(page, index + offset),
                        widget: scale.clone().upcast(),
                        editor: Editor::Appearance(scale, radius),
                    });
                }
            }
            let reset_index = match page {
                MENU_PANEL => 8,
                TRAY_PANEL => 9 + TrayModule::ALL.len() as u32,
                _ => 21,
            };
            let button = gtk::Button::with_label("Сбросить");
            rows.push(Row {
                page,
                id: panel_row(page, reset_index),
                widget: button.clone().upcast(),
                editor: Editor::Reset(button),
            });
        }
        for page in [crate::pointer::MOUSE, crate::pointer::PAD] {
            for (i, field) in crate::pointer::fields(page).enumerate() {
                rows.push(Row {
                    page,
                    id: panel_row(page, i as u32),
                    widget: field.widget(),
                    editor: Editor::Pointer(field),
                });
            }
        }
        for row in &rows {
            let outer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            outer.style_context().add_class("uwu-panel-control");
            outer.pack_start(&row.widget, false, false, 0);
            outer.set_halign(gtk::Align::Start);
            outer.set_valign(gtk::Align::Start);
            outer.show_all();
            outer.set_no_show_all(true);
            outer.hide();
            overlay.add_overlay(&outer);
        }
        Self {
            rows,
            syncing,
            current,
        }
    }

    pub fn connect(
        &self,
        parent: &gtk::Stack,
        edit: impl Fn(Option<usize>, Box<dyn FnOnce(&mut Panels) + Send>) + 'static,
        pointer: impl Fn(Option<usize>, Box<dyn FnOnce(&mut uwu_preferences::pointer::Pointer) + Send>)
        + 'static,
    ) {
        let pointer = Rc::new(pointer);
        let edit = Rc::new(edit);
        for row in &self.rows {
            let page = row.page;
            let syncing = self.syncing.clone();
            let key = (!matches!(row.editor, Editor::Module { .. } | Editor::Reset(_)))
                .then_some(row.widget.as_ptr() as usize);
            let dispatch = edit.clone();
            let edit =
                Rc::new(move |change: Box<dyn FnOnce(&mut Panels) + Send>| dispatch(key, change));
            match &row.editor {
                Editor::Pointer(field) => {
                    let pointer = pointer.clone();
                    field.connect(page, &row.widget, move |change| {
                        if !syncing.get() {
                            pointer(key, change)
                        }
                    });
                }
                Editor::Toggle(toggle, field) => {
                    let field = *field;
                    toggle.connect_active_notify(move |widget| {
                        if !syncing.get() {
                            let v = u8::from(widget.is_active());
                            edit(Box::new(move |p| change(placement(p, page), field, v)));
                        }
                    });
                }
                Editor::Edge(combo) => {
                    combo.connect_changed(move |combo| {
                        if syncing.get() {
                            return;
                        }
                        if let Some(edge) = combo
                            .active()
                            .and_then(|index| Edge::ALL.get(index as usize))
                            .copied()
                        {
                            edit(Box::new(move |p| p.dock.set_edge(edge)));
                        }
                    });
                }
                Editor::Number(scale, field) => {
                    let field = *field;
                    crate::slider::connect(scale, move |widget| {
                        if !syncing.get() {
                            let v = widget.value().round() as u8;
                            edit(Box::new(move |p| change(placement(p, page), field, v)));
                        }
                    });
                }
                Editor::Name(entry) => {
                    entry.connect_changed(move |entry| {
                        if syncing.get() {
                            return;
                        }
                        let name = entry.text().to_string();
                        edit(Box::new(move |p| p.menu_label = name));
                    });
                }
                Editor::Applications(toggle) => {
                    toggle.connect_active_notify(move |widget| {
                        if !syncing.get() {
                            let active = widget.is_active();
                            edit(Box::new(move |p| p.application_indicators = active));
                        }
                    });
                }
                Editor::SmartHide(toggle) => {
                    toggle.connect_active_notify(move |widget| {
                        if syncing.get() {
                            return;
                        }
                        let active = widget.is_active();
                        edit(Box::new(move |p| {
                            if page == MENU_PANEL {
                                p.menu_smart_hide = active;
                            } else {
                                p.tray_smart_hide = active;
                            }
                        }));
                    });
                }
                Editor::Appearance(scale, radius) => {
                    let radius = *radius;
                    crate::slider::connect(scale, move |widget| {
                        if syncing.get() {
                            return;
                        }
                        let v = widget.value().round() as u8;
                        edit(Box::new(move |p| {
                            let appearance = if page == MENU_PANEL {
                                &mut p.menu_appearance
                            } else {
                                &mut p.tray_appearance
                            };
                            if radius {
                                appearance.corner_radius = v;
                            } else {
                                appearance.background_opacity = v;
                            }
                        }));
                    });
                }
                Editor::DockToggle(toggle, index) => {
                    let index = *index;
                    toggle.connect_active_notify(move |widget| {
                        if syncing.get() {
                            return;
                        }
                        let active = widget.is_active();
                        edit(Box::new(move |p| match index {
                            4 => p.dock_behavior.hover_preview = active,
                            6 => p.dock_behavior.click_minimizes = active,
                            7 => p.dock_behavior.group_click_preview = active,
                            8 => p.dock_behavior.middle_click_new_window = active,
                            9 => p.dock_behavior.smart_hide = active,
                            10 => p.dock_behavior.animations = active,
                            11 => p.dock_behavior.adaptive_scale = active,
                            13 => p.dock_behavior.show_trash = active,
                            14 => p.dock_behavior.show_indicators = active,
                            15 => p.dock_behavior.show_separator = active,
                            18 => p.dock_behavior.magnification = active,
                            20 => p.dock_behavior.launch_bounce = active,
                            _ => {}
                        }));
                    });
                }
                Editor::DockNumber(scale, index) => {
                    let index = *index;
                    crate::slider::connect(scale, move |widget| {
                        if syncing.get() {
                            return;
                        }
                        let v = widget.value().round() as u16;
                        edit(Box::new(move |p| match index {
                            5 => p.dock_behavior.preview_delay_ms = v,
                            12 => p.dock_behavior.minimum_scale = v as u8,
                            16 => p.dock_behavior.background_opacity = v as u8,
                            17 => p.dock_behavior.corner_radius = v as u8,
                            19 => p.dock_behavior.magnification_percent = v as u8,
                            _ => {}
                        }));
                    });
                }
                Editor::Manage(button) => {
                    let parent = parent.downgrade();
                    button.connect_clicked(move |_| {
                        if let Some(parent) = parent.upgrade() {
                            show_indicators(&parent);
                        }
                    });
                }
                Editor::Reset(button) => {
                    button.connect_clicked(move |_| {
                        edit(Box::new(move |p| {
                            let defaults = Panels::default();
                            match page {
                                MENU_PANEL => {
                                    p.menu = defaults.menu;
                                    p.menu_label = defaults.menu_label;
                                    p.menu_smart_hide = defaults.menu_smart_hide;
                                    p.menu_appearance = defaults.menu_appearance;
                                }
                                TRAY_PANEL => {
                                    p.tray = defaults.tray;
                                    p.tray_modules = defaults.tray_modules;
                                    p.tray_smart_hide = defaults.tray_smart_hide;
                                    p.tray_appearance = defaults.tray_appearance;
                                    p.application_indicators = defaults.application_indicators;
                                    p.indicator_rules.clear();
                                }
                                _ => {
                                    p.dock = defaults.dock;
                                    p.dock_behavior = defaults.dock_behavior;
                                }
                            }
                        }))
                    });
                }
                Editor::Module {
                    index,
                    enable,
                    up,
                    down,
                } => {
                    let index = *index;
                    let current = self.current.clone();
                    let modify = edit.clone();
                    let guard = syncing.clone();
                    enable.connect_active_notify(move |widget| {
                        if guard.get() {
                            return;
                        }
                        let module = ordered(&current.borrow())[index];
                        let active = widget.is_active();
                        modify(Box::new(move |p| {
                            p.tray_modules.retain(|candidate| *candidate != module);
                            if active {
                                p.tray_modules.push(module);
                            }
                        }));
                    });
                    for (button, delta) in [(up, -1isize), (down, 1)] {
                        let current = self.current.clone();
                        let edit = edit.clone();
                        button.connect_clicked(move |_| {
                            let module = ordered(&current.borrow())[index];
                            edit(Box::new(move |p| {
                                if let Some(from) = p
                                    .tray_modules
                                    .iter()
                                    .position(|candidate| *candidate == module)
                                {
                                    let to = from
                                        .saturating_add_signed(delta)
                                        .min(p.tray_modules.len() - 1);
                                    p.tray_modules.swap(from, to);
                                }
                            }));
                        });
                    }
                }
            }
        }
    }

    pub fn sync(&self, prefs: &Preferences) {
        let panels = &prefs.panels;
        self.current.replace(panels.clone());
        self.syncing.set(true);
        let mut copy = panels.clone();
        let modules = ordered(panels);
        for row in &self.rows {
            let p = *placement(&mut copy, row.page);
            match &row.editor {
                Editor::Pointer(field) => field.sync(row.page, &row.widget, &prefs.pointer),
                Editor::Toggle(toggle, field) => toggle.set_active(value(p, *field) != 0),
                Editor::Number(scale, field) => {
                    if scale.value() != f64::from(value(p, *field)) {
                        crate::slider::sync(scale, f64::from(value(p, *field)));
                    }
                }
                Editor::Edge(combo) => combo.set_active(
                    Edge::ALL
                        .iter()
                        .position(|edge| *edge == p.dock_edge())
                        .map(|index| index as u32),
                ),
                Editor::Name(entry) => {
                    if !entry.has_focus() && entry.text().as_str() != panels.menu_label {
                        entry.set_text(&panels.menu_label);
                    }
                }
                Editor::Applications(toggle) => toggle.set_active(panels.application_indicators),
                Editor::SmartHide(toggle) => toggle.set_active(if row.page == MENU_PANEL {
                    panels.menu_smart_hide
                } else {
                    panels.tray_smart_hide
                }),
                Editor::Appearance(scale, radius) => {
                    let appearance = if row.page == MENU_PANEL {
                        panels.menu_appearance
                    } else {
                        panels.tray_appearance
                    };
                    let v = if *radius {
                        appearance.corner_radius
                    } else {
                        appearance.background_opacity
                    };
                    if scale.value() != f64::from(v) {
                        crate::slider::sync(scale, f64::from(v));
                    }
                }
                Editor::DockToggle(toggle, index) => toggle.set_active(match *index {
                    4 => panels.dock_behavior.hover_preview,
                    6 => panels.dock_behavior.click_minimizes,
                    7 => panels.dock_behavior.group_click_preview,
                    8 => panels.dock_behavior.middle_click_new_window,
                    9 => panels.dock_behavior.smart_hide,
                    10 => panels.dock_behavior.animations,
                    11 => panels.dock_behavior.adaptive_scale,
                    13 => panels.dock_behavior.show_trash,
                    14 => panels.dock_behavior.show_indicators,
                    15 => panels.dock_behavior.show_separator,
                    18 => panels.dock_behavior.magnification,
                    20 => panels.dock_behavior.launch_bounce,
                    _ => false,
                }),
                Editor::DockNumber(scale, index) => {
                    let v = match *index {
                        5 => panels.dock_behavior.preview_delay_ms,
                        12 => u16::from(panels.dock_behavior.minimum_scale),
                        16 => u16::from(panels.dock_behavior.background_opacity),
                        17 => u16::from(panels.dock_behavior.corner_radius),
                        19 => u16::from(panels.dock_behavior.magnification_percent),
                        _ => 0,
                    };
                    if scale.value() != f64::from(v) {
                        crate::slider::sync(scale, f64::from(v));
                    }
                    if *index == 19 {
                        scale.set_sensitive(panels.dock_behavior.magnification);
                    }
                }
                Editor::Manage(_) | Editor::Reset(_) => {}
                Editor::Module {
                    index,
                    enable,
                    up,
                    down,
                } => {
                    let active = panels.tray_modules.contains(&modules[*index]);
                    enable.set_active(active);
                    up.set_sensitive(active && *index > 0);
                    down.set_sensitive(active && *index + 1 < panels.tray_modules.len());
                }
            }
        }
        self.syncing.set(false);
    }

    pub fn labels(&self, design: &Design, state: &mut State) {
        let current = self.current.borrow();
        for (index, module) in ordered(&current).into_iter().enumerate() {
            if let Some(row) = design.nodes.get(&panel_row(TRAY_PANEL, 5 + index as u32))
                && let Some(&label) = row.children.first()
            {
                state.labels.insert(label, module.label().into());
            }
        }
    }

    pub fn place(&self, design: &Design, state: &mut State, page: Id, overlay: bool, view: Rect) {
        for row in &self.rows {
            let Some(container) = row.widget.parent() else {
                continue;
            };
            if row.page != page || overlay {
                container.hide();
                continue;
            }
            let r = design.rect(state, &design.nodes[&row.id]);
            let (_, natural_w) = row.widget.preferred_width();
            let (_, natural_h) = row.widget.preferred_height();
            let minimum = match &row.editor {
                Editor::Pointer(_) => 0,
                Editor::Toggle(..)
                | Editor::Applications(..)
                | Editor::SmartHide(..)
                | Editor::DockToggle(..) => 44,
                Editor::Edge(..) => 120,
                Editor::Number(..) | Editor::Appearance(..) | Editor::DockNumber(..) => 112,
                Editor::Name(..) => 140,
                Editor::Module { .. } => 148,
                _ => 90,
            };
            let w = f64::from(natural_w.max(minimum));
            let h = f64::from(natural_h.max(
                if row.widget.is::<gtk::Switch>()
                    || matches!(
                        &row.editor,
                        Editor::Toggle(..)
                            | Editor::Applications(..)
                            | Editor::SmartHide(..)
                            | Editor::DockToggle(..)
                    )
                {
                    26
                } else {
                    36
                },
            ));
            let x = (r.x + r.w - w - 12.0).max(r.x).round();
            let y = (r.y + (r.h - h) / 2.0).round();
            let visible = y >= view.y + 58.0 && y + h <= view.y + view.h && r.w >= w + 12.0;
            if visible {
                // Keep labels clear of the actual native control at every window
                // width. The cloned design's large label box is not a minimum.
                for child in &design.nodes[&row.id].children {
                    let mut rect = design.rect(state, &design.nodes[child]);
                    rect.w = (x - r.x - rect.x - 10.0).max(0.0);
                    state.reflow.insert(*child, rect);
                }
                if container.margin_start() != x as i32 {
                    container.set_margin_start(x as i32);
                }
                if container.margin_top() != y as i32 {
                    container.set_margin_top(y as i32);
                }
                container.show();
            } else {
                container.hide();
            }
        }
    }

    pub fn has_focus(&self) -> bool {
        self.rows.iter().any(|row| match &row.editor {
            Editor::Toggle(w, _)
            | Editor::Applications(w)
            | Editor::SmartHide(w)
            | Editor::DockToggle(w, _) => w.has_focus(),
            Editor::Number(w, _) | Editor::Appearance(w, _) | Editor::DockNumber(w, _) => {
                w.has_focus()
            }
            Editor::Pointer(_) => row.widget.has_focus(),
            Editor::Edge(w) => w.has_focus(),
            Editor::Name(w) => w.has_focus(),
            Editor::Manage(w) | Editor::Reset(w) => w.has_focus(),
            Editor::Module {
                enable, up, down, ..
            } => enable.has_focus() || up.has_focus() || down.has_focus(),
        })
    }
}

fn show_indicators(parent: &gtk::Stack) {
    let content = super::sheet::Sheet::new(parent, "Значки приложений", None).body;
    content.style_context().add_class("uwu-panel-control");
    content.set_spacing(12);
    content.set_margin_start(16);
    content.set_margin_end(16);
    content.set_margin_top(16);
    content.set_margin_bottom(16);
    let intro = gtk::Label::new(Some(
        "Управление значками приложений, которые зарегистрированы в системном трее. Изменения применяются сразу.",
    ));
    intro.set_line_wrap(true);
    intro.set_xalign(0.0);
    content.pack_start(&intro, false, false, 0);
    let scroll = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    let list = gtk::Box::new(gtk::Orientation::Vertical, 8);
    scroll.add(&list);
    content.pack_start(&scroll, true, true, 0);
    let refresh = gtk::Button::with_label("Обновить список");
    content.pack_start(&refresh, false, false, 0);
    let weak_list = list.downgrade();
    refresh.connect_clicked(move |_| {
        if let Some(list) = weak_list.upgrade() {
            rebuild_indicator_list(&list);
        }
    });

    rebuild_indicator_list(&list);
    content.show_all();
}

fn rebuild_indicator_list(list: &gtk::Box) {
    for child in list.children() {
        list.remove(&child);
    }
    let rules = match Preferences::load().and_then(|prefs| {
        let catalog = uwu_preferences::panels::available_indicators()?;
        Ok(prefs.panels.rules_with_catalog(&catalog))
    }) {
        Ok(rules) => rules,
        Err(error) => {
            let label = gtk::Label::new(Some(&error.to_string()));
            label.set_line_wrap(true);
            list.pack_start(&label, false, false, 0);
            list.show_all();
            return;
        }
    };
    if rules.is_empty() {
        let label = gtk::Label::new(Some(
            "Нет зарегистрированных значков. Запустите приложение с поддержкой системного трея.",
        ));
        label.set_line_wrap(true);
        list.pack_start(&label, false, false, 0);
    }
    for (index, rule) in rules.iter().enumerate() {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.style_context().add_class("uwu-indicator-row");
        let label = gtk::Label::new(Some(&rule.item.title));
        label.set_xalign(0.0);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.set_tooltip_text(Some(&rule.item.key));
        row.pack_start(&label, true, true, 0);
        let toggle = gtk::Switch::new();
        toggle.set_valign(gtk::Align::Center);
        toggle.set_active(rule.visible);
        row.pack_start(&toggle, false, false, 0);
        let key = rule.item.key.clone();
        let weak = list.downgrade();
        toggle.connect_active_notify(move |toggle| {
            let key = key.clone();
            let visible = toggle.is_active();
            edit_indicator(&weak, move |rules| {
                if let Some(rule) = rules.iter_mut().find(|rule| rule.item.key == key) {
                    rule.visible = visible;
                }
            });
        });
        for (icon, delta, enabled) in [
            ("go-up-symbolic", -1isize, index > 0),
            ("go-down-symbolic", 1, index + 1 < rules.len()),
        ] {
            let button = gtk::Button::from_icon_name(Some(icon), gtk::IconSize::Button);
            button.set_sensitive(enabled);
            let key = rule.item.key.clone();
            let weak = list.downgrade();
            button.connect_clicked(move |_| {
                let key = key.clone();
                edit_indicator(&weak, move |rules| {
                    if let Some(from) = rules.iter().position(|rule| rule.item.key == key) {
                        let to = from.saturating_add_signed(delta).min(rules.len() - 1);
                        rules.swap(from, to);
                    }
                });
            });
            row.pack_start(&button, false, false, 0);
        }
        list.pack_start(&row, false, false, 0);
    }
    list.show_all();
}

fn edit_indicator(
    list: &glib::WeakRef<gtk::Box>,
    edit: impl FnOnce(&mut Vec<uwu_preferences::panels::IndicatorRule>) + Send + 'static,
) {
    let weak = list.clone();
    glib::MainContext::default().spawn_local(async move {
        let result = gio::spawn_blocking(move || {
            Preferences::edit(|prefs| {
                let catalog = uwu_preferences::panels::available_indicators()?;
                let mut rules = prefs.panels.rules_with_catalog(&catalog);
                edit(&mut rules);
                prefs.panels.indicator_rules = rules;
                Ok(())
            })
        })
        .await
        .unwrap_or_else(|_| Err(std::io::Error::other("Запись прервана")));
        if let Some(list) = weak.upgrade() {
            rebuild_indicator_list(&list);
            if let Err(error) = result {
                let label = gtk::Label::new(Some(&format!("Не удалось сохранить: {error}")));
                label.set_line_wrap(true);
                list.pack_start(&label, false, false, 0);
                label.show();
            }
        }
    });
}
