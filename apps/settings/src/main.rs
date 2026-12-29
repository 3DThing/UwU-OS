mod accounts;
mod cooling;
mod dashboard;
mod design;
mod details;
mod displays;
mod energy;
mod gallery;
mod hotkeys;
mod keyboard;
mod layout;
mod network;
mod panel_controls;
mod pointer;
mod power;
mod prompt;
mod scene;
mod sheet;
mod slider;
mod system;
mod system_page;
mod themes;
mod writes;

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

use design::{Action, Design, Id, Rect, Result, State};
use gtk::{gdk, gio, glib, prelude::*};
use system::{Config, Operation};

const APP_ID: &str = "org.uwuos.Settings";
const CONFIG: &str = "settings.json";

struct Overlay {
    id: Id,
    outside: bool,
}

#[derive(Clone, Copy)]
struct Hit {
    id: Id,
    rect: Rect,
}

struct Model {
    design: Design,
    config: Config,
    state: State,
    frame: Id,
    overlay: Option<Overlay>,
    output_size: Option<uwu_preferences::NestedSize>,
    actual_size: Option<String>,
    hits: Vec<Hit>,
    focus: Option<Id>,
    hover: Option<Id>,
    view: Rect,
    network_rows: std::collections::HashMap<Id, network::Device>,
    runtime_actions: std::collections::HashMap<Id, Operation>,
    notification_values: (u32, bool),
    sidebar_width: Option<f64>,
    sidebar_edge: f64,
    sidebar_compact: bool,
}

impl Model {
    fn load(root: &std::path::Path) -> Result<Self> {
        let mut config = Config::load(&root.join(CONFIG))?;
        config.keyboard_defaults =
            uwu_preferences::Keyboard::system_defaults(config.keyboard_defaults);
        let mut design = Design::load(config.page, config.overview)?;
        system_page::install(&mut design, &mut config)?;
        config.validate(&design)?;
        let frame = config.overview;
        let mut model = Self {
            design,
            config,
            state: State::default(),
            frame,
            overlay: None,
            output_size: None,
            actual_size: None,
            hits: Vec::new(),
            focus: None,
            hover: None,
            view: Rect {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
            },
            runtime_actions: Default::default(),
            notification_values: (5, false),
            sidebar_width: uwu_preferences::Sidebar::Settings.load().map(f64::from),
            sidebar_edge: 0.0,
            sidebar_compact: false,
            network_rows: Default::default(),
        };
        model.state.hidden.extend(model.config.hide.iter().copied());
        // Keep prototype tabs and replace sample shortcut rows and power cards.
        model.state.hidden.extend([
            6489, 5274, 5740, 5741, 5764, 5773, 5990, 5940, 6815, 6824, 6825, 6832, 4888, 4897,
            6493, 6494, 5712, 5713, 5735,
        ]);
        if std::env::var_os("UWU_DISPLAY_CONTROL").is_some() {
            model.state.hidden.extend([4860, 4867, 4885]);
        } else {
            model.state.hidden.extend([4873, 4877, 4881]);
        }
        model.runtime_actions.insert(5268, Operation::Balance);
        model.state.labels.insert(3688, "Адрес IPv4".into());
        model.state.labels.insert(3691, "DNS".into());
        for probe in &mut model.config.probes {
            if probe.page == 3453 {
                probe.labels = vec![3685, 3695, 3689, 3692];
            }
        }
        model.state.palette = Some(design::PaletteMap::new(
            &uwu_preferences::Theme::active().unwrap_or_else(|_| uwu_preferences::Theme::builtin()),
        ));
        for operation in model.config.actions.values() {
            if let Operation::RenderWallpaper { layer } = operation {
                model.state.artwork.insert(*layer);
            }
        }
        gallery::prepare(&mut model);
        let preferences = uwu_preferences::Preferences::load().unwrap_or_default();
        model.notification_values = (
            preferences.notification_seconds(),
            preferences.notifications_are_disabled(),
        );
        dashboard::prepare(&mut model);
        Ok(model)
    }

    fn design_actions(&self, id: Id) -> impl Iterator<Item = &Action> {
        self.design.nodes[&id]
            .interactions
            .iter()
            .filter(|interaction| interaction.trigger.kind == "onClick")
            .flat_map(|interaction| &interaction.actions)
    }

    fn rebuild(&mut self, view: Rect, width: f64, height: f64) {
        self.view = view;
        self.state.viewport = view;
        let frame = &self.design.nodes[&self.frame];
        self.state.reflow.clear();
        self.state.sidebar_hidden.clear();
        let width = width.max(1.0);
        let height = height.max(frame.height);
        self.state.widths.insert(self.frame, width);
        self.state.heights.insert(self.frame, height);
        if let Some(layout) = self.config.window_layout.get(&self.frame) {
            let frame_width = self.design.nodes[&self.frame].width;
            let visible = if view.w > 0.0 { view.w } else { width };
            self.state.positions.insert(layout.header, view.x);
            self.state.widths.insert(layout.header, visible);
            let header_height = self.design.nodes[&layout.header].height;
            for &id in &layout.sidebar {
                self.state
                    .heights
                    .insert(id, (height - header_height).max(0.0));
            }
            for &id in &layout.top {
                let base = self.design.nodes[&id].transform[5];
                self.state.vertical.insert(id, base + view.y);
            }
            for &id in &layout.right {
                self.state.positions.insert(
                    id,
                    self.design.nodes[&id].transform[4] + view.x + visible - frame_width,
                );
            }
            for &id in &layout.left {
                self.state
                    .positions
                    .insert(id, self.design.nodes[&id].transform[4] + view.x);
            }
            let search = &self.design.nodes[&layout.search];
            let right_edge = layout
                .right
                .iter()
                .map(|id| self.design.nodes[id].transform[4] + visible - frame_width)
                .reduce(f64::min)
                .unwrap_or(visible);
            let left_edge = layout
                .left
                .iter()
                .map(|id| {
                    let node = &self.design.nodes[id];
                    node.transform[4] + node.width
                })
                .fold(0.0, f64::max);
            let search_x = (search.transform[4] + (visible - frame_width) / 2.0).max(left_edge);
            if search_x + search.width <= right_edge {
                self.state.hidden.remove(&layout.search);
                self.state
                    .positions
                    .insert(layout.search, view.x + search_x);
            } else {
                self.state.hidden.insert(layout.search);
            }
            // Use the prototype coordinates once, independently of previous window sizes.
            for &id in &layout.center {
                self.state.positions.remove(&id);
            }
        }
        let visible_width = if view.w > 0.0 {
            width.min(view.w)
        } else {
            width
        };
        self.reflow_sidebar(visible_width);
        if self.frame == self.config.overview {
            dashboard::arrange(self, visible_width);
        } else {
            self.reflow_content(visible_width);
        }
        self.state.gallery.layout(self.sidebar_edge, visible_width);
        let (id, x, y) = if let Some(overlay) = &self.overlay {
            let at = scene::overlay_rect(view, &self.design.nodes[&overlay.id]);
            (overlay.id, at.x, at.y)
        } else {
            (self.frame, 0.0, 0.0)
        };
        let mut hits = Vec::new();
        self.collect(id, x, y, true, &mut hits);
        if self.overlay.is_none() {
            self.state.gallery.hits(&mut hits);
        }
        self.hits = hits;
        self.focus = self
            .focus
            .filter(|id| self.hits.iter().any(|hit| hit.id == *id));
        self.hover = self
            .hover
            .filter(|id| self.hits.iter().any(|hit| hit.id == *id));
    }

    fn sidebar_row(&self, id: Id) -> bool {
        let Some(node) = self.design.nodes.get(&id) else {
            return false;
        };
        node.name.starts_with("Раздел · ") && (node.transform[4] - 12.0).abs() < 0.1
    }

    fn sidebar_handle_at(&self, x: f64, y: f64) -> bool {
        self.overlay.is_none()
            && self.sidebar_edge > 0.0
            && (x - self.sidebar_edge).abs() <= 5.0
            && self
                .config
                .window_layout
                .get(&self.frame)
                .is_some_and(|layout| y >= self.view.y + self.design.nodes[&layout.header].height)
    }

    fn reflow_sidebar(&mut self, width: f64) {
        self.sidebar_edge = 0.0;
        self.sidebar_compact = false;
        let Some(layout) = self.config.window_layout.get(&self.frame) else {
            return;
        };
        let backgrounds = layout.sidebar.clone();
        let rows: Vec<_> = self.design.nodes[&self.frame]
            .children
            .iter()
            .copied()
            .filter(|&id| self.sidebar_row(id))
            .collect();
        let edge = backgrounds
            .iter()
            .map(|id| {
                let r = self.design.rect(&self.state, &self.design.nodes[id]);
                r.x + r.w
            })
            .fold(0.0, f64::max);
        if edge <= 0.0 {
            return;
        }
        let max_width = (width - 420.0).clamp(64.0, 360.0);
        let target = self.sidebar_width.unwrap_or(edge).clamp(64.0, max_width);
        self.sidebar_edge = target;
        self.sidebar_compact = target <= 88.0;
        let delta = target - edge;
        for id in backgrounds {
            let mut r = self.design.rect(&self.state, &self.design.nodes[&id]);
            if r.x > edge / 2.0 && r.w < edge / 2.0 {
                r.x += delta;
            } else {
                r.w = (r.w + delta).max(0.0);
            }
            self.state.reflow.insert(id, r);
        }
        let rail_height = 77. + 41. * rows.len() as f64;
        for id in rows {
            let node = &self.design.nodes[&id];
            let mut r = self.design.rect(&self.state, node);
            // Keep navigation stationary when the entire rail fits in the viewport.
            r.y += (self.view.y - (rail_height - self.view.h).max(0.)).max(0.);
            r.w = (target - r.x - 12.0).max(32.0);
            let children = node.children.clone();
            self.state.reflow.insert(id, r);
            for child in children {
                let node = &self.design.nodes[&child];
                let mut cr = self.design.rect(&self.state, node);
                if node.kind == "text" {
                    if self.sidebar_compact {
                        self.state.sidebar_hidden.insert(child);
                    } else {
                        cr.w = (r.w - cr.x - 8.0).max(0.0);
                        self.state.reflow.insert(child, cr);
                    }
                } else if self.sidebar_compact && matches!(node.kind.as_str(), "vector" | "ellipse")
                {
                    cr.x = ((r.w - cr.w) / 2.0).max(0.0);
                    self.state.reflow.insert(child, cr);
                }
            }
        }
    }

    fn reflow_content(&mut self, width: f64) {
        let Some(window) = self.config.window_layout.get(&self.frame) else {
            return;
        };
        // One common content column for all categories. The overview's two-card
        // grid establishes its natural width; wider pages may use more space.
        let overview = &self.config.window_layout[&self.config.overview];
        let reference = layout::horizontal_bounds(overview.center.iter().filter_map(|id| {
            let node = &self.design.nodes[id];
            (node.kind != "text").then_some(Rect {
                x: node.transform[4],
                y: 0.0,
                w: node.width,
                h: 0.0,
            })
        }))
        .map_or(0.0, |(left, right)| right - left);
        let center = window.center.clone();
        let bounds = layout::horizontal_bounds(center.iter().filter_map(|id| {
            let node = &self.design.nodes[id];
            (node.kind != "text" && self.design.visible(&self.state, *id))
                .then(|| self.design.rect(&self.state, node))
        }))
        .or_else(|| {
            layout::horizontal_bounds(
                center
                    .iter()
                    .filter(|id| self.design.visible(&self.state, **id))
                    .map(|id| self.design.rect(&self.state, &self.design.nodes[id])),
            )
        });
        let Some((left, right)) = bounds else { return };
        let column = layout::ContentColumn::new(left, right, reference, self.sidebar_edge, width);
        for id in center {
            let node = &self.design.nodes[&id];
            let mut rect = self.design.rect(&self.state, node);
            rect.x = column.map_x(rect.x);
            if node.kind == "text" {
                // Titles share the card column's left edge; oversized prototype
                // text boxes must not influence centering or overflow the column.
                let scale = if matches!(id, 6641 | 6738) {
                    1.0
                } else {
                    column.scale
                };
                rect.w = (rect.w * scale).min((column.right() - rect.x).max(0.0));
                self.state.reflow.insert(id, rect);
            } else if matches!(id, 6803 | 6809) {
                // Both profile tabs fit at their natural width even with the widest sidebar.
                rect.w = column.right() - rect.x;
                self.state.reflow.insert(id, rect);
            } else if column.scale < 1.0 {
                self.reflow(id, rect, column.scale);
            } else {
                self.state.reflow.insert(id, rect);
            }
        }
    }

    fn reflow(&mut self, id: Id, mut rect: Rect, factor: f64) {
        let node = &self.design.nodes[&id];
        let keep_size = matches!(node.kind.as_str(), "vector" | "ellipse");
        if !keep_size {
            rect.w *= factor;
        }
        self.state.reflow.insert(id, rect);
        if !keep_size {
            let children = node.children.clone();
            for child in children {
                let mut rect = self.design.rect(&self.state, &self.design.nodes[&child]);
                let fixed = matches!(
                    self.design.nodes[&child].kind.as_str(),
                    "vector" | "ellipse"
                );
                rect.x = if fixed {
                    ((rect.x + rect.w / 2.0) * factor - rect.w / 2.0).max(0.0)
                } else {
                    rect.x * factor
                };
                self.reflow(child, rect, factor);
            }
        }
    }

    fn collect(&self, id: Id, x: f64, y: f64, root: bool, hits: &mut Vec<Hit>) {
        if !self.design.visible(&self.state, id) {
            return;
        }
        let node = &self.design.nodes[&id];
        let mut rect = self.design.rect(&self.state, node);
        rect.x = x + if root { 0.0 } else { rect.x };
        rect.y = y + if root { 0.0 } else { rect.y };
        if self.runtime_actions.contains_key(&id)
            || self.config.actions.contains_key(&id)
            || self
                .design_actions(id)
                .any(|action| !matches!(action, Action::Unknown))
        {
            hits.push(Hit { id, rect });
        }
        for &child in &node.children {
            self.collect(child, rect.x, rect.y, false, hits);
        }
    }

    fn sync_locale(&mut self, locale: &uwu_preferences::LocalePreferences) {
        let changes: Vec<_> = self
            .config
            .actions
            .iter()
            .filter_map(|(&id, operation)| {
                let Operation::Locale {
                    locale: choice,
                    region,
                } = operation
                else {
                    return None;
                };
                let current = if *region {
                    &locale.regional_format
                } else {
                    &locale.language
                };
                current
                    .as_ref()
                    .is_some_and(|active| system::same_locale(active, choice))
                    .then_some(id)
            })
            .flat_map(|id| {
                self.design_actions(id).filter_map(|action| {
                    if let Action::SetVariable { variable, value } = action {
                        Some((variable.clone(), value.clone()))
                    } else {
                        None
                    }
                })
            })
            .collect();
        self.state.values.extend(changes);
    }

    fn sync_appearance(
        &mut self,
        root: &std::path::Path,
        preferences: &uwu_preferences::Preferences,
    ) {
        self.state.gallery.sync(preferences, root);
    }

    fn restore_size_label(&mut self) {
        self.output_size = None;
        let label = self.config.display_size_label;
        if let Some(actual) = &self.actual_size {
            self.state.labels.insert(label, actual.clone());
        }
    }

    fn at(&self, x: f64, y: f64) -> Option<Hit> {
        let header = self.config.window_layout.get(&self.frame).filter(|layout| {
            self.overlay.is_none() && y < self.view.y + self.design.nodes[&layout.header].height
        });
        self.hits.iter().rev().copied().find(|hit| {
            hit.rect.contains(x, y) && header.is_none_or(|layout| layout.top.contains(&hit.id))
        })
    }
}

struct App {
    writer: writes::Writer,
    hotkeys: hotkeys::Panel,
    cooling: cooling::Panel,
    details: details::Panel,
    power: power::Panel,
    stack: gtk::Stack,
    asset_error: gtk::Label,
    root: PathBuf,
    window: gtk::ApplicationWindow,
    canvas: gtk::DrawingArea,
    scroll: gtk::ScrolledWindow,
    model: RefCell<Model>,
    busy: Cell<bool>,
    sidebar_drag: Cell<Option<f64>>,
    sidebar_resize_hover: Cell<bool>,
    sidebar_hint: Cell<Option<Id>>,
    sidebar_hint_hide: RefCell<Option<glib::SourceId>>,
    sidebar_palette: Cell<uwu_preferences::ContextPalette>,
    revision: Cell<u64>,
    layouts: Vec<keyboard::Layout>,
    network_update: RefCell<Option<glib::SourceId>>,
    notification_controls: system_page::Controls,
    panel_controls: panel_controls::Controls,
}

impl App {
    fn save_sidebar_width(&self) {
        if let Some(width) = self.model.borrow().sidebar_width
            && let Err(error) = uwu_preferences::Sidebar::Settings.save(width.round() as i32)
        {
            eprintln!("Не удалось сохранить ширину боковой панели: {error}");
        }
    }

    fn redraw(&self) {
        let horizontal = self.scroll.hadjustment();
        let vertical = self.scroll.vadjustment();
        let view = Rect {
            x: horizontal.value(),
            y: vertical.value(),
            w: horizontal.page_size(),
            h: vertical.page_size(),
        };
        let size = self.canvas.allocation();
        self.model
            .borrow_mut()
            .rebuild(view, size.width().into(), size.height().into());
        let gallery_height = self.model.borrow().state.gallery.height;
        if gallery_height > 0 && self.canvas.height_request() != gallery_height.max(610) {
            self.canvas.set_height_request(gallery_height.max(610));
        }
        self.details.place(&self.model.borrow());
        self.power.place(&self.model.borrow());
        self.cooling.place(&self.model.borrow());
        self.hotkeys.place(&self.model.borrow());
        self.place_notification_controls();
        self.place_panel_controls();
        self.canvas.queue_draw();
    }

    fn clear_sidebar_hint(&self) {
        if let Some(source) = self.sidebar_hint_hide.borrow_mut().take() {
            source.remove();
        }
        if self.sidebar_hint.take().is_some() {
            self.canvas.queue_draw();
        }
    }

    fn set_sidebar_hint(self: &Rc<Self>, target: Option<Id>) {
        if let Some(id) = target {
            if let Some(source) = self.sidebar_hint_hide.borrow_mut().take() {
                source.remove();
            }
            if self.sidebar_hint.replace(Some(id)) != Some(id) {
                self.canvas.queue_draw();
            }
        } else if self.sidebar_hint.get().is_some() && self.sidebar_hint_hide.borrow().is_none() {
            let weak = Rc::downgrade(self);
            let source = glib::timeout_add_local_once(Duration::from_millis(300), move || {
                if let Some(app) = weak.upgrade() {
                    app.sidebar_hint_hide.borrow_mut().take();
                    app.clear_sidebar_hint();
                }
            });
            self.sidebar_hint_hide.replace(Some(source));
        }
    }

    fn place_notification_controls(&self) {
        let mut model = self.model.borrow_mut();
        let Model {
            design,
            state,
            frame,
            overlay,
            view,
            notification_values,
            ..
        } = &mut *model;
        self.notification_controls.place(
            design,
            state,
            *frame,
            overlay.is_some(),
            *view,
            *notification_values,
        );
    }

    fn place_panel_controls(&self) {
        let mut model = self.model.borrow_mut();
        let Model {
            design,
            state,
            frame,
            overlay,
            view,
            ..
        } = &mut *model;
        self.panel_controls.labels(design, state);
        self.panel_controls
            .place(design, state, *frame, overlay.is_some(), *view);
    }

    fn change_controls(
        self: &Rc<Self>,
        key: Option<usize>,
        edit: impl FnOnce(&mut uwu_preferences::Preferences) + Send + 'static,
    ) {
        self.write(
            key,
            move |p| {
                edit(p);
                Ok(())
            },
            |_| {},
        );
    }
    fn change_notification_values(self: &Rc<Self>, seconds: Option<u32>, disabled: Option<bool>) {
        if let Some(value) = seconds {
            self.change_controls(Some(1), move |p| {
                p.notification_timeout = uwu_preferences::NotificationTimeout::Seconds(value)
            });
        }
        if let Some(value) = disabled {
            self.change_controls(Some(2), move |p| p.notifications_disabled = value);
        }
    }
    fn draw(&self, cr: &gtk::cairo::Context) {
        let model = self.model.borrow();
        let _ = cr.save();
        let fill_window = self.window.is_maximized()
            || self
                .window
                .window()
                .is_some_and(|window| window.state().contains(gdk::WindowState::FULLSCREEN));
        let frame = model.frame;
        let scene = scene::Scene {
            design: &model.design,
            state: &model.state,
            widget: &self.canvas,
            cr,
            square: fill_window,
            front: model
                .config
                .window_layout
                .get(&frame)
                .map_or(&[], |layout| layout.top.as_slice()),
        };
        // GTK may reuse pixels from the previous scroll position in the corners.
        let _ = cr.save();
        cr.set_operator(gtk::cairo::Operator::Clear);
        let _ = cr.paint();
        let _ = cr.restore();
        scene.draw(frame, true);
        dashboard::grip(
            cr,
            &model,
            self.sidebar_resize_hover.get() || self.sidebar_drag.get().is_some(),
        );
        if let Some(overlay) = &model.overlay {
            let at = scene::overlay_rect(model.view, &model.design.nodes[&overlay.id]);
            cr.translate(at.x, at.y);
            scene::Scene {
                square: false,
                front: &[],
                ..scene
            }
            .draw(overlay.id, true);
            cr.translate(-at.x, -at.y);
        }
        // Material state layers follow the shape of the control, not its hit box.
        let accent = model.state.palette.as_ref().map(|palette| palette.to[2]);
        let fallback = model.design.nodes[&frame]
            .strokes
            .first()
            .and_then(|paint| {
                if let design::PaintKind::Solid { color } = paint.kind {
                    Some(color)
                } else {
                    None
                }
            });
        for (target, focused) in [(model.hover, false), (model.focus, true)] {
            let Some(hit) = model.hits.iter().find(|hit| Some(hit.id) == target) else {
                continue;
            };
            if let Some([r, g, b]) = accent {
                cr.set_source_rgba(
                    f64::from(r) / 255.,
                    f64::from(g) / 255.,
                    f64::from(b) / 255.,
                    if focused { 0.95 } else { 0.10 },
                );
            } else if let Some(color) = fallback {
                color.apply(cr, if focused { 1.0 } else { 0.30 });
            } else {
                continue;
            }
            scene::highlight_path(
                cr,
                model
                    .design
                    .nodes
                    .get(&hit.id)
                    .unwrap_or(&model.design.nodes[&2892]),
                hit.rect,
            );
            if focused {
                cr.set_line_width(2.0);
                let _ = cr.stroke();
            } else {
                let _ = cr.fill();
            }
        }
        if model.sidebar_compact
            && model.overlay.is_none()
            && let Some(id) = self.sidebar_hint.get()
            && let Some(hit) = model.hits.iter().find(|hit| hit.id == id)
            && model.sidebar_row(id)
            && let Some(label) = model.design.nodes[&id]
                .children
                .iter()
                .find(|child| model.design.nodes[child].kind == "text")
        {
            scene::sidebar_caption(
                cr,
                &self.canvas,
                hit.rect,
                model.view,
                model.sidebar_edge,
                model.design.label(&model.state, *label),
                self.sidebar_palette.get(),
            );
        }
        let _ = cr.restore();
    }

    fn message(&self, detail: &str, error: bool) {
        let heading = {
            let model = self.model.borrow();
            if error {
                model.config.error_title.clone()
            } else {
                model.config.done.clone()
            }
        };
        self.asset_error.set_text(&format!("{heading} · {detail}"));
        self.asset_error.show();
    }

    fn navigate(self: &Rc<Self>, dest: Id) {
        let mut model = self.model.borrow_mut();
        if !model.design.frames.contains(&dest) {
            return;
        }
        model.restore_size_label();
        self.clear_sidebar_hint();
        model.hover = None;
        self.asset_error.hide();
        model.frame = dest;
        model.state.gallery = gallery::Gallery::load(dest, &self.root);
        model.overlay = None;
        model.focus = None;
        let height = model.design.nodes[&dest].height.ceil() as i32;
        let width = model.config.minimum_window_width;
        drop(model);
        self.details.switch(self, dest);
        self.cooling.switch(dest);
        self.hotkeys.switch(self, dest);
        self.canvas.set_size_request(width, height);
        self.scroll.vadjustment().set_value(0.0);
        self.redraw();
        self.refresh();
        self.refresh_network(self.revision.get(), true);
    }

    fn activate(self: &Rc<Self>, hit: Hit, x: f64) {
        if self.busy.get() {
            return;
        }
        if matches!(hit.id, 6470 | 6472) {
            use uwu_preferences::panels::TrayModule::Layout;
            self.write(
                Some(6470),
                move |p| {
                    p.panels.tray_modules.retain(|v| *v != Layout);
                    if hit.id == 6472 {
                        p.panels.tray_modules.push(Layout);
                    }
                    Ok(())
                },
                |app| app.refresh(),
            );
            return;
        }
        if self.gallery_action(hit.id) {
            return;
        }
        let (command, actions) = {
            let model = self.model.borrow();
            (
                model
                    .runtime_actions
                    .get(&hit.id)
                    .or_else(|| model.config.actions.get(&hit.id))
                    .cloned(),
                model.design_actions(hit.id).cloned().collect::<Vec<_>>(),
            )
        };
        match command {
            Some(Operation::Close) => self.window.close(),
            Some(Operation::Minimize) => self.window.iconify(),
            Some(Operation::Maximize) => {
                if self.window.is_maximized() {
                    self.window.unmaximize()
                } else {
                    self.window.maximize()
                }
            }
            Some(Operation::StageSize { width, height }) => {
                let mut model = self.model.borrow_mut();
                model.output_size = Some(uwu_preferences::NestedSize { width, height });
                let label = model.config.display_size_label;
                model
                    .state
                    .labels
                    .insert(label, format!("{width} × {height}"));
                model.overlay = None;
                drop(model);
                self.redraw();
            }
            Some(Operation::CancelSize) => {
                self.model.borrow_mut().restore_size_label();
                self.apply_actions(&[Action::CloseOverlay], true);
            }
            Some(Operation::SaveSize) => {
                let size = self.model.borrow().output_size;
                if let Some(size) = size {
                    self.write(
                        Some(3),
                        move |prefs| {
                            prefs.nested_size = Some(size);
                            Ok(())
                        },
                        move |app| {
                            app.model.borrow_mut().output_size = None;
                            app.apply_actions(&actions, true);
                        },
                    );
                } else {
                    self.apply_actions(&actions, true);
                }
            }
            Some(Operation::Locale { locale, region }) => {
                let app = self.clone();
                app.busy.set(true);
                glib::MainContext::default().spawn_local(async move {
                    let result = system::set_locale(&locale, region).await;
                    app.busy.set(false);
                    match result {
                        Ok(true) => {
                            app.apply_actions(&actions, true);
                            app.refresh();
                        }
                        Ok(false) => {
                            let missing = app.model.borrow().config.locale_missing.clone();
                            app.message(&format!("{missing} {locale}"), true);
                        }
                        Err(error) => app.message(&error.to_string(), true),
                    }
                });
            }
            Some(Operation::FocusNotificationTimeout) => {
                self.notification_controls.seconds.grab_focus();
            }
            Some(Operation::ToggleNotifications) => {
                let disabled = self.model.borrow().notification_values.1;
                self.change_notification_values(None, Some(!disabled));
            }
            Some(Operation::TestNotification) => match uwu_preferences::Preferences::load() {
                Ok(prefs) if prefs.notifications_are_disabled() => {
                    self.message("Уведомления отключены. Снимите флажок для проверки.", false)
                }
                Ok(_) => {
                    let app = self.clone();
                    glib::MainContext::default().spawn_local(async move {
                        if let Err(error) = system::command(
                            "notify-send",
                            &[
                                "-a",
                                "UwU Settings",
                                "-i",
                                "preferences-system",
                                "Проверка уведомлений",
                                "Уведомления используют текущую тему UwU OS.",
                            ],
                        )
                        .await
                        {
                            app.message(&error.to_string(), true);
                        }
                    });
                }
                Err(error) => self.message(&error.to_string(), true),
            },
            Some(Operation::Search) => self.search(),
            Some(Operation::AddLayout) => self.choose_layout(false),
            Some(Operation::ManageLayouts) => self.choose_layout(true),
            Some(Operation::CaptureShortcut) => self.navigate(hotkeys::PAGE),
            Some(Operation::WifiDevices) => self.network_devices(network::Kind::Wifi),
            Some(Operation::BluetoothDevices) => self.network_devices(network::Kind::Bluetooth),
            Some(Operation::NetworkRow { row }) => {
                let device = self.model.borrow().network_rows.get(&row).cloned();
                if let Some(device) = device {
                    self.activate_device(device);
                }
            }
            Some(Operation::Wallpaper) => self.navigate(gallery::WALLS),
            Some(Operation::Theme { path }) => self.choose_theme(self.root.join(path)),
            Some(Operation::ImportTheme) => self.navigate(gallery::THEMES),
            Some(Operation::RenderWallpaper { layer }) => match self.render_wallpaper(layer) {
                Ok(()) => self.apply_actions(&actions, true),
                Err(error) => self.message(&error.to_string(), true),
            },
            Some(Operation::AudioDevice { endpoint }) => self.audio_device(endpoint),
            Some(operation) => {
                let app = self.clone();
                let fraction = (x - hit.rect.x) / hit.rect.w.max(1.0);
                app.busy.set(true);
                glib::MainContext::default().spawn_local(async move {
                    let result = operation
                        .apply(fraction, &app.root, || app.keyboard_defaults())
                        .await;
                    app.busy.set(false);
                    match result {
                        Ok(()) => {
                            app.apply_actions(&actions, true);
                            app.refresh();
                        }
                        Err(error) => app.message(&error.to_string(), true),
                    }
                });
            }
            None => self.apply_actions(&actions, false),
        }
    }

    fn apply_actions(self: &Rc<Self>, actions: &[Action], applied: bool) {
        let mut model = self.model.borrow_mut();
        let mut unavailable = false;
        let mut navigate = None;
        for action in actions {
            match action {
                Action::Navigate { dest } => navigate = Some(*dest),
                Action::OpenOverlay {
                    dest,
                    close_on_outside,
                } if model.design.frames.contains(dest) => {
                    if *dest == model.config.size_confirmation {
                        if model.output_size.is_none() {
                            continue;
                        }
                        let layer = model.config.size_confirmation_text;
                        let text = model.config.resize_confirmation.clone();
                        model.state.labels.insert(layer, text);
                    }
                    model.overlay = Some(Overlay {
                        id: *dest,
                        outside: *close_on_outside,
                    });
                }
                Action::SwapOverlay { dest } if model.design.frames.contains(dest) => {
                    model.overlay = Some(Overlay {
                        id: *dest,
                        outside: true,
                    });
                }
                Action::CloseOverlay => model.overlay = None,
                Action::SetVariableMode { collection, mode }
                    if applied || model.config.local_collections.contains(collection) =>
                {
                    model.state.modes.insert(collection.clone(), mode.clone());
                }
                Action::SetVariable { variable, value } if applied => {
                    model.state.values.insert(variable.clone(), value.clone());
                }
                Action::SetVariableMode { .. } | Action::SetVariable { .. } => unavailable = true,
                _ => {}
            }
        }
        let message = unavailable.then(|| model.config.unavailable.clone());
        drop(model);
        if let Some(dest) = navigate {
            self.navigate(dest)
        } else {
            self.redraw()
        }
        if let Some(message) = message {
            self.message(&message, true)
        }
    }

    fn keyboard_defaults(&self) -> uwu_preferences::Keyboard {
        self.model.borrow().config.keyboard_defaults.clone()
    }

    fn current_keyboard(&self) -> uwu_preferences::Keyboard {
        uwu_preferences::Preferences::load()
            .ok()
            .and_then(|preferences| preferences.keyboard)
            .unwrap_or_else(|| self.keyboard_defaults())
    }

    fn change_keyboard(self: &Rc<Self>, change: system::KeyboardChange) {
        let defaults = self.keyboard_defaults();
        let app = self.clone();
        glib::MainContext::default().spawn_local(async move {
            match system::edit_keyboard(defaults, change).await {
                Ok(()) => app.refresh(),
                Err(error) => app.message(&error.to_string(), true),
            }
        });
    }
    fn choose_layout(self: &Rc<Self>, remove: bool) {
        let current = self.current_keyboard();
        let pairs = current.layout_pairs().collect::<Vec<_>>();
        let (title, limit) = {
            let model = self.model.borrow();
            let slots = &model.config.keyboard_slots;
            (
                if remove {
                    slots.remove_title.clone()
                } else {
                    slots.layout_title.clone()
                },
                slots.limit.clone(),
            )
        };
        if (!remove && pairs.len() >= 4) || (remove && pairs.len() <= 1) {
            self.message(&limit, false);
            return;
        }
        let app = self.clone();
        if remove {
            let labels = pairs
                .iter()
                .map(|&(code, variant)| self.layout_name(code, variant))
                .collect();
            self.choose(&title, labels, move |index| {
                app.change_keyboard(system::KeyboardChange::RemoveIndex(index))
            });
        } else {
            let available = self
                .layouts
                .iter()
                .filter(|layout| !pairs.contains(&(layout.code.as_str(), layout.variant.as_str())))
                .cloned()
                .collect::<Vec<_>>();
            let labels = available
                .iter()
                .map(|layout| format!("{} · {}", layout.name, layout.code))
                .collect();
            self.choose(&title, labels, move |index| {
                if let Some(layout) = available.get(index) {
                    app.change_keyboard(system::KeyboardChange::AddLayout(
                        layout.code.clone(),
                        layout.variant.clone(),
                    ));
                }
            });
        }
    }

    fn layout_name(&self, code: &str, variant: &str) -> String {
        self.layouts
            .iter()
            .find(|layout| layout.code == code && layout.variant == variant)
            .map_or_else(
                || {
                    if variant.is_empty() {
                        code.into()
                    } else {
                        format!("{code} ({variant})")
                    }
                },
                |layout| layout.name.clone(),
            )
    }

    fn show_keyboard(&self, model: &mut Model, current: Option<&uwu_preferences::Keyboard>) {
        let current = current.unwrap_or(&model.config.keyboard_defaults);
        let slots = &model.config.keyboard_slots;
        let mut entries = current.layout_pairs();
        for ((&row, &code), &name) in slots.rows.iter().zip(&slots.codes).zip(&slots.names) {
            if let Some((layout, variant)) = entries.next() {
                model.state.hidden.remove(&row);
                model.state.labels.insert(code, layout.to_uppercase());
                model
                    .state
                    .labels
                    .insert(name, self.layout_name(layout, variant));
            } else {
                model.state.hidden.insert(row);
            }
        }
        let extra = current.layouts.split(',').nth(2).is_some();
        model
            .state
            .values
            .insert(slots.extra_visible.clone(), extra.into());
        for (variable, compact, expanded) in &slots.positions {
            model.state.values.insert(
                variable.clone(),
                if extra { *expanded } else { *compact }.into(),
            );
        }
        let shortcut = if current.explicit_bindings && current.layout_shortcut_preset().is_none() {
            let name = uwu_preferences::shortcuts::label(
                &current.bindings,
                uwu_preferences::shortcuts::Command::NextLayout,
            );
            Some(if name.is_empty() {
                "Не назначено".into()
            } else {
                name
            })
        } else {
            keyboard::shortcut_name(current, &slots.presets)
        }
        .unwrap_or_else(|| current.options.clone());
        for &id in &slots.shortcut_labels {
            model.state.labels.insert(id, shortcut.clone());
        }
        model.state.labels.insert(
            slots.delay_label,
            format!("{} {}", current.repeat_delay_ms, slots.delay_unit),
        );
        model.state.labels.insert(
            slots.rate_label,
            format!("{} {}", current.repeat_rate, slots.rate_unit),
        );
        model.state.modes.insert(
            slots.repeat_collection.clone(),
            if current.repeat_rate == 0 {
                slots.repeat_off.clone()
            } else {
                slots.repeat_on.clone()
            },
        );
    }

    fn refresh(self: &Rc<Self>) {
        self.revision.set(self.revision.get().wrapping_add(1));
        let revision = self.revision.get();
        let profile = uwu_preferences::Preferences::load().ok();
        let audio = {
            let mut model = self.model.borrow_mut();
            if let Some(preferences) = &profile {
                model.sync_appearance(&self.root, preferences);
                model.sync_locale(&preferences.locale);
                let layout = preferences
                    .panels
                    .tray_modules
                    .contains(&uwu_preferences::panels::TrayModule::Layout);
                model.state.modes.insert(
                    "VariableCollectionId:13".into(),
                    format!("VariableCollectionId:13/mode{}", if layout { 1 } else { 2 }),
                );
                model.notification_values = (
                    preferences.notification_seconds(),
                    preferences.notifications_are_disabled(),
                );
                self.panel_controls.sync(preferences);
            }
            let labels: Vec<_> = model
                .config
                .facts
                .iter()
                .map(|(&id, binding)| {
                    let value = system::fact(&binding.fact, &self.canvas, profile.as_ref());
                    (
                        id,
                        value.map_or_else(
                            || model.config.no_data.clone(),
                            |value| format!("{}{value}", binding.prefix),
                        ),
                    )
                })
                .collect();
            let size_label = model.config.display_size_label;
            model.actual_size = labels
                .iter()
                .find(|(id, _)| *id == size_label)
                .map(|(_, label)| label.clone());
            let pending = model.output_size;
            model.state.labels.extend(labels);
            if let Some(size) = pending {
                model
                    .state
                    .labels
                    .insert(size_label, format!("{} × {}", size.width, size.height));
            }
            self.show_keyboard(
                &mut model,
                profile.as_ref().and_then(|prefs| prefs.keyboard.as_ref()),
            );
            model
                .config
                .audio
                .iter()
                .find(|binding| binding.page == model.frame)
                .cloned()
        };
        let probes: Vec<_> = {
            let model = self.model.borrow();
            model
                .config
                .probes
                .iter()
                .filter(|binding| binding.page == model.frame)
                .cloned()
                .collect()
        };
        self.refresh_network(revision, false);
        for binding in probes {
            let app = self.clone();
            glib::MainContext::default().spawn_local(async move {
                if matches!(binding.source, system::Probe::AudioStreams) {
                    let streams = system::streams().await.unwrap_or_default();
                    if app.revision.get() == revision {
                        app.show_streams(streams);
                    }
                    return;
                }
                let values = system::probe(&binding.source).await.unwrap_or_default();
                if app.revision.get() != revision {
                    return;
                }
                let mut model = app.model.borrow_mut();
                for (index, id) in binding.labels.iter().enumerate() {
                    let value = values
                        .get(index)
                        .filter(|value| !value.is_empty())
                        .map(|value| binding.values.get(value).unwrap_or(value).clone())
                        .unwrap_or_else(|| model.config.no_data.clone());
                    model.state.labels.insert(*id, value);
                }
                if let Some(collection) = &binding.collection
                    && let Some(mode) = values.first().and_then(|value| binding.values.get(value))
                {
                    model.state.modes.insert(collection.clone(), mode.clone());
                }
                drop(model);
                app.redraw();
            });
        }
        self.redraw();
        if let Some(binding) = audio {
            let app = self.clone();
            glib::MainContext::default().spawn_local(async move {
                let result = system::AudioSnapshot::read(binding.endpoint).await;
                if app.revision.get() != revision {
                    return;
                }
                let mut model = app.model.borrow_mut();
                match result {
                    Ok(snapshot) => {
                        let track = model
                            .design
                            .rect(&model.state, &model.design.nodes[&binding.track]);
                        let width = model.design.nodes[&binding.marker].width;
                        if matches!(binding.endpoint, system::Endpoint::Output) {
                            let track = model.design.rect(&model.state, &model.design.nodes[&5269]);
                            if let Some(position) = snapshot.balance() {
                                model.state.hidden.remove(&5266);
                                model.state.widths.insert(5270, track.w * position);
                                model
                                    .state
                                    .positions
                                    .insert(5271, track.x + track.w * position - 8.);
                            } else {
                                model.state.hidden.insert(5266);
                            }
                        }
                        snapshot.update(&binding, &mut model.state, track, width);
                    }
                    Err(_) => {
                        let missing = model.config.no_data.clone();
                        for id in [binding.device, binding.percent, binding.muted_percent] {
                            model.state.labels.insert(id, missing.clone());
                        }
                        if matches!(binding.endpoint, system::Endpoint::Output) {
                            model.state.hidden.insert(5266);
                        }
                        model.state.widths.insert(binding.fill, 0.0);
                    }
                }
                drop(model);
                app.redraw();
            });
        }
    }

    fn show_streams(&self, streams: Vec<system::Stream>) {
        let mut model = self.model.borrow_mut();
        let bindings = model.config.streams.clone();
        for (index, binding) in bindings.into_iter().enumerate() {
            if let Some(stream) = streams.get(index) {
                let track = model
                    .design
                    .rect(&model.state, &model.design.nodes[&binding.track]);
                let marker = model.design.nodes[&binding.marker].width;
                let width = track.w * f64::from(stream.percent.min(100)) / 100.0;
                model.state.hidden.remove(&binding.row);
                model.state.labels.insert(binding.name, stream.name.clone());
                model
                    .state
                    .labels
                    .insert(binding.level, format!("{}%", stream.percent));
                model.state.widths.insert(binding.fill, width);
                model
                    .state
                    .positions
                    .insert(binding.marker, track.x + width - marker / 2.0);
                model.runtime_actions.insert(
                    binding.slider,
                    Operation::StreamVolume {
                        index: stream.index,
                    },
                );
            } else {
                model.state.hidden.insert(binding.row);
                model.runtime_actions.remove(&binding.slider);
            }
        }
        drop(model);
        self.redraw();
    }

    fn watch_network(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::MainContext::default().spawn_local(async move {
            let Ok(bus) = gio::bus_get_future(gio::BusType::System).await else {
                return;
            };
            let Some(app) = weak.upgrade() else { return };
            let mut subscriptions = Vec::new();
            for (sender, kind) in [
                ("org.freedesktop.NetworkManager", network::Kind::Wifi),
                ("org.bluez", network::Kind::Bluetooth),
            ] {
                let weak = Rc::downgrade(&app);
                subscriptions.push(bus.signal_subscribe(
                    Some(sender),
                    None,
                    None,
                    None,
                    None,
                    gio::DBusSignalFlags::NONE,
                    move |_, _, _, _, member, parameters| {
                        if !network::changes_devices(member, parameters) {
                            return;
                        }
                        let Some(app) = weak.upgrade() else {
                            return;
                        };
                        let current = {
                            let model = app.model.borrow();
                            model
                                .config
                                .network_pages
                                .iter()
                                .any(|page| page.page == model.frame && page.kind == kind)
                        };
                        if !current || app.network_update.borrow().is_some() {
                            return;
                        }
                        let weak = Rc::downgrade(&app);
                        let timer =
                            glib::timeout_add_local_once(Duration::from_millis(250), move || {
                                if let Some(app) = weak.upgrade() {
                                    app.network_update.borrow_mut().take();
                                    app.refresh();
                                }
                            });
                        *app.network_update.borrow_mut() = Some(timer);
                    },
                ));
            }
            let subscriptions = RefCell::new(subscriptions);
            app.window.connect_destroy(move |_| {
                for subscription in subscriptions.borrow_mut().drain(..) {
                    bus.signal_unsubscribe(subscription);
                }
            });
        });
    }

    fn refresh_network(self: &Rc<Self>, revision: u64, rescan: bool) {
        let page = {
            let model = self.model.borrow();
            model
                .config
                .network_pages
                .iter()
                .find(|page| page.page == model.frame)
                .cloned()
        };
        let Some(page) = page else { return };
        let app = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let result = network::devices(page.kind, rescan).await;
            if app.revision.get() != revision {
                return;
            }
            match result {
                Ok(devices) => app.show_network(&page, &devices),
                // Keep the last list if an explicit scan failed.
                Err(_) if rescan => {}
                Err(_) => app.show_network(&page, &[]),
            }
        });
    }

    fn show_network(&self, page: &system::NetworkPage, devices: &[network::Device]) {
        use network::Group;
        let mut active = devices
            .iter()
            .filter(|device| device.group == Group::Connected);
        let mut available = devices
            .iter()
            .filter(|device| device.group == Group::Available);
        let mut model = self.model.borrow_mut();
        let mut connected = devices
            .iter()
            .filter(|device| device.group != Group::Available);
        for row in &page.rows {
            let device = if page.kind == network::Kind::Bluetooth && row.group == Group::Paired {
                connected.next()
            } else {
                if row.group == Group::Connected {
                    active.next()
                } else {
                    available.next()
                }
            };
            model.network_rows.remove(&row.row);
            model.runtime_actions.remove(&row.row);
            if let Some(device) = device {
                let detail = match device.group {
                    Group::Connected if device.detail.is_empty() => model.config.connected.clone(),
                    Group::Connected => format!("{} · {}", model.config.connected, device.detail),
                    Group::Paired => model.config.paired.clone(),
                    Group::Available if page.kind == network::Kind::Bluetooth => {
                        model.config.pair.clone()
                    }
                    Group::Available if device.detail.is_empty() => {
                        model.config.open_network.clone()
                    }
                    Group::Available => device.detail.clone(),
                };
                if let Some(id) = row.button {
                    let label = match (page.kind, device.group) {
                        (network::Kind::Bluetooth, Group::Available) => model.config.pair.clone(),
                        (_, Group::Connected) => model.config.disconnect.clone(),
                        _ => model.config.connect.clone(),
                    };
                    model.state.labels.insert(id, label);
                }
                model.state.hidden.remove(&row.row);
                model.state.labels.insert(row.name, device.label.clone());
                model.state.labels.insert(row.detail, detail);
                model.network_rows.insert(row.row, device.clone());
                model
                    .runtime_actions
                    .insert(row.row, Operation::NetworkRow { row: row.row });
            } else {
                model.state.hidden.insert(row.row);
            }
        }
        drop(model);
        self.redraw();
    }

    fn network_devices(self: &Rc<Self>, kind: network::Kind) {
        let app = self.clone();
        self.busy.set(true);
        glib::MainContext::default().spawn_local(async move {
            let result = network::devices(kind, true).await;
            app.busy.set(false);
            match result {
                Ok(devices) if !devices.is_empty() => {
                    let (title, connected, page) = {
                        let model = app.model.borrow();
                        (
                            model.design.nodes[&model.frame].name.clone(),
                            model.config.connected.clone(),
                            model
                                .config
                                .network_pages
                                .iter()
                                .find(|page| page.kind == kind && page.page == model.frame)
                                .cloned(),
                        )
                    };
                    if let Some(page) = page {
                        app.show_network(&page, &devices);
                    }
                    let labels = devices
                        .iter()
                        .map(|device| {
                            if device.group == network::Group::Connected {
                                format!("{} · {connected}", device.label)
                            } else {
                                device.label.clone()
                            }
                        })
                        .collect();
                    let callback = app.clone();
                    app.choose(&title, labels, move |index| {
                        if let Some(device) = devices.get(index).cloned() {
                            callback.activate_device(device);
                        }
                    });
                }
                Ok(_) => {
                    let detail = app.model.borrow().config.no_data.clone();
                    app.message(&detail, false);
                }
                Err(error) => app.message(&error.to_string(), true),
            }
        });
    }

    fn activate_device(self: &Rc<Self>, device: network::Device) {
        if device.is_current_wifi() {
            self.connect_device(device, None);
        } else if device.password {
            self.network_password(device);
        } else {
            self.connect_device(device, None);
        }
    }

    fn network_password(self: &Rc<Self>, device: network::Device) {
        let (connect, _cancel, password) = {
            let model = self.model.borrow();
            (
                model.config.connect.clone(),
                model.config.cancel.clone(),
                model.config.password.clone(),
            )
        };
        let page = sheet::Sheet::new(&self.stack, &device.label, Some(&connect));
        let entry = gtk::Entry::new();
        entry.set_visibility(false);
        entry.set_input_purpose(gtk::InputPurpose::Password);
        entry.set_placeholder_text(Some(&password));
        let save = page.save.downgrade();
        entry.connect_activate(move |_| {
            if let Some(save) = save.upgrade() {
                save.emit_clicked();
            }
        });
        page.body.add(&entry);
        let app = self.clone();

        page.body.show_all();
        entry.grab_focus();
        page.save.set_sensitive(false);
        let weak = page.save.downgrade();
        entry.connect_changed(move |field| {
            if let Some(save) = weak.upgrade() {
                save.set_sensitive(!field.text().is_empty());
            }
        });
        page.save.connect_clicked(move |button| {
            let password = entry.text().to_string();
            entry.set_text("");
            sheet::close(button);
            app.connect_device(device.clone(), Some(password));
        });
    }

    fn connect_device(self: &Rc<Self>, device: network::Device, password: Option<String>) {
        let app = self.clone();
        app.busy.set(true);
        glib::MainContext::default().spawn_local(async move {
            let result = device.connect(password).await;
            app.busy.set(false);
            if let Err(error) = result {
                app.message(&error.to_string(), true);
            }
            app.refresh();
        });
    }

    fn render_wallpaper(&self, layer: Id) -> Result<()> {
        let model = self.model.borrow();
        let node = &model.design.nodes[&layer];
        // Export intrinsic artwork, never the settings window or its responsive state.
        // Render vector previews at wallpaper quality, preserving their aspect ratio.
        let scale = (2048.0 / node.width.max(node.height).max(1.0)).max(1.0);
        let width = ((node.width * scale).ceil() as i32).clamp(1, 8192);
        let height = ((node.height * scale).ceil() as i32).clamp(1, 8192);
        let artwork_state = State::default();
        let image = gtk::cairo::ImageSurface::create(gtk::cairo::Format::Rgb24, width, height)?;
        let cr = gtk::cairo::Context::new(&image)?;
        cr.scale(
            f64::from(width) / node.width.max(1.0),
            f64::from(height) / node.height.max(1.0),
        );
        scene::Scene {
            design: &model.design,
            state: &artwork_state,
            widget: &self.canvas,
            cr: &cr,
            square: true,
            front: &[],
        }
        .draw(layer, true);
        let preferences = uwu_preferences::path()?;
        let directory = preferences.parent().expect("preferences directory");
        std::fs::create_dir_all(directory)?;
        let mut bytes = Vec::new();
        image.write_to_png(&mut bytes)?;
        use std::{
            hash::{Hash, Hasher},
            io::Write,
        };
        let mut hasher = std::hash::DefaultHasher::new();
        bytes.hash(&mut hasher);
        let path = directory.join(format!("wallpaper-{layer}-{:016x}.png", hasher.finish()));
        if !path.is_file() {
            let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
            temporary.write_all(&bytes)?;
            temporary.as_file().sync_all()?;
            temporary.persist(&path).map_err(|error| error.error)?;
        }
        uwu_preferences::Preferences::set_wallpaper(path)?;
        Ok(())
    }

    fn keyboard_model(self: &Rc<Self>) {
        let models = match keyboard::models() {
            Ok(models) => models,
            Err(error) => {
                self.message(&error.to_string(), true);
                return;
            }
        };
        let mut labels = vec!["Системная модель (автоматически)".to_owned()];
        labels.extend(models.iter().map(|(code, name)| format!("{name} · {code}")));
        let target = self.clone();
        self.choose("Модель клавиатуры", labels, move |index| {
            let mut keyboard = target.current_keyboard();
            keyboard.model = if index == 0 {
                String::new()
            } else {
                models[index - 1].0.clone()
            };
            target.write(
                Some(4),
                move |p| {
                    let model = keyboard.model.clone();
                    p.keyboard.get_or_insert(keyboard).model = model;
                    Ok(())
                },
                |app| {
                    if app.model.borrow().frame == hotkeys::PAGE {
                        app.navigate(hotkeys::PAGE);
                    }
                },
            );
        });
    }

    fn audio_device(self: &Rc<Self>, endpoint: system::Endpoint) {
        let app = self.clone();
        self.busy.set(true);
        glib::MainContext::default().spawn_local(async move {
            let devices = system::devices(endpoint).await;
            app.busy.set(false);
            match devices {
                Ok(devices) => {
                    let labels = devices.iter().map(|(_, label)| label.clone()).collect();
                    let callback = app.clone();
                    let title = app.model.borrow().design.title.clone();
                    app.choose(&title, labels, move |index| {
                        if let Some((id, _)) = devices.get(index) {
                            let name = id.clone();
                            let app = callback.clone();
                            app.busy.set(true);
                            glib::MainContext::default().spawn_local(async move {
                                let result = system::set_device(endpoint, &name).await;
                                app.busy.set(false);
                                if let Err(error) = result {
                                    app.message(&error.to_string(), true)
                                }
                                app.refresh();
                            });
                        }
                    });
                }
                Err(error) => app.message(&error.to_string(), true),
            }
        });
    }

    fn close_sheet(&self) {
        if let Some(page) = self.stack.child_by_name("sheet") {
            self.stack.set_visible_child_name("settings");
            self.stack.remove(&page);
        }
    }

    fn choose(&self, title: &str, labels: Vec<String>, selected: impl Fn(usize) + 'static) {
        self.picker(title, labels, None, selected)
    }

    fn picker(
        &self,
        title: &str,
        labels: Vec<String>,
        keywords: Option<Vec<String>>,
        selected: impl Fn(usize) + 'static,
    ) {
        let page = sheet::Sheet::new(&self.stack, title, None);
        let search = gtk::SearchEntry::new();
        let list = gtk::ListBox::new();
        let scroller = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
        scroller.set_min_content_height(240);
        scroller.add(&list);
        for label in &labels {
            let row = gtk::Label::new(Some(label));
            row.set_xalign(0.0);
            row.set_ellipsize(gtk::pango::EllipsizeMode::End);
            row.set_margin_start(12);
            row.set_margin_end(12);
            row.set_margin_top(6);
            row.set_margin_bottom(6);
            list.add(&row);
        }
        let keywords_enabled = keywords.is_some();
        let labels: Vec<_> = keywords
            .unwrap_or(labels)
            .into_iter()
            .map(|label| normalize(&label))
            .collect();
        search.set_placeholder_text(Some("Поиск по списку"));
        page.body.set_border_width(12);
        page.body.set_spacing(8);

        list.set_placeholder(Some(&gtk::Label::new(Some(
            "Ничего не найдено. Попробуйте другое слово",
        ))));
        let query = Rc::new(RefCell::new(Vec::<String>::new()));
        let filter = query.clone();
        list.set_filter_func(Some(Box::new(move |row| {
            labels
                .get(row.index() as usize)
                .is_some_and(|label| filter.borrow().iter().all(|word| label.contains(word)))
        })));
        let results = list.clone();
        search.connect_changed(move |entry| {
            *query.borrow_mut() = entry.text().split_whitespace().map(normalize).collect();
            results.invalidate_filter();
        });
        let results = list.clone();
        if keywords_enabled {
            search.connect_activate(move |_| {
                if let Some(row) = results
                    .children()
                    .into_iter()
                    .find(|row| row.is_child_visible())
                {
                    row.activate();
                }
            });
        }
        let target = page.body.downgrade();
        list.connect_row_activated(move |_, row| {
            let index = row.index() as usize;
            if let Some(dialog) = target.upgrade() {
                sheet::close(&dialog)
            }
            selected(index);
        });
        page.body.pack_start(&search, false, false, 0);
        page.body.pack_start(&scroller, true, true, 0);

        page.body.show_all();
        search.grab_focus();
    }

    fn search(self: &Rc<Self>) {
        let model = self.model.borrow();
        let mut ids: Vec<_> = model
            .design
            .frames
            .iter()
            .copied()
            .filter(|id| model.config.window_layout.contains_key(id))
            .collect();
        ids.sort_by_key(|id| (*id != model.config.overview, &model.design.nodes[id].name));
        let labels: Vec<String> = ids
            .iter()
            .map(|id| {
                let name = &model.design.nodes[id].name;
                name.split_once(" · ")
                    .map_or(name.as_str(), |(_, label)| label)
                    .to_owned()
            })
            .collect();
        let app = self.clone();
        let title = model.config.search_title.clone();
        let keywords: Vec<String> = {
            ids.iter()
                .map(|id| {
                    let mut words = model.design.nodes[id]
                        .name
                        .trim_start_matches("PinkPie · ")
                        .to_owned();
                    if *id == model.config.overview {
                        return words;
                    }
                    if *id==power::PAGE { words.push_str(" энергосбережение батарея процент производительность турбо сбалансированный CPU"); }
                    if *id == cooling::PAGE {
                        words.push_str(" вентилятор температура обороты график процессор видеокарта cpu gpu fan rpm");
                    }
                    if *id == pointer::MOUSE {
                        words.push_str(" мышка mouse курсор");
                    }
                    if *id == pointer::PAD {
                        words.push_str(" сенсорная панель touchpad курсор");
                    }
                    for child in &model.config.window_layout[id].center {
                        let node = &model.design.nodes[child];
                        if !node.name.starts_with("Вкладки")
                            && model.design.visible(&model.state, *child)
                        {
                            words.push(' ');
                            words.push_str(&node.name);
                            for &part in &node.children {
                                let item = &model.design.nodes[&part];
                                if item.kind == "text" && model.design.visible(&model.state, part) {
                                    words.push(' ');
                                    words.push_str(model.design.label(&model.state, part));
                                }
                            }
                        }
                    }
                    words
                })
                .collect()
        };
        drop(model);
        self.picker(&title, labels, Some(keywords), move |index| {
            app.navigate(ids[index])
        });
    }

    fn watch_display(self: &Rc<Self>) {
        let display = self.canvas.display();
        let Some(monitor) = self
            .canvas
            .window()
            .and_then(|window| display.monitor_at_window(&window))
            .or_else(|| display.monitor(0))
        else {
            return;
        };
        let weak = Rc::downgrade(self);
        let subscription = monitor.connect_geometry_notify(move |_| {
            let Some(app) = weak.upgrade() else { return };
            let on_display_page = {
                let model = app.model.borrow();
                model.frame == model.config.display_page
            };
            if on_display_page {
                app.refresh();
            }
        });
        let subscription = RefCell::new(Some(subscription));
        self.window.connect_destroy(move |_| {
            if let Some(subscription) = subscription.borrow_mut().take() {
                monitor.disconnect(subscription);
            }
        });
    }

    fn connect(self: &Rc<Self>, application: &gtk::Application) {
        self.window.connect_delete_event(
            glib::clone!(@weak self as app=>@default-return glib::Propagation::Proceed,move |_,_|{
                if app.defer_close(){glib::Propagation::Stop}else{glib::Propagation::Proceed}
            }),
        );
        let weak = Rc::downgrade(self);
        let pointer_app = weak.clone();
        self.panel_controls.connect(
            &self.stack,
            move |key, edit| {
                if let Some(app) = weak.upgrade() {
                    app.change_controls(key, move |prefs| edit(&mut prefs.panels));
                }
            },
            move |key, edit| {
                if let Some(app) = pointer_app.upgrade() {
                    app.change_controls(key, move |prefs| edit(&mut prefs.pointer));
                }
            },
        );
        let app = Rc::downgrade(self);
        let weak = Rc::downgrade(self);
        slider::connect(&self.notification_controls.seconds, move |scale| {
            if let Some(app) = weak.upgrade() {
                if app.notification_controls.syncing.get() {
                    return;
                }
                let seconds = slider::seconds(scale.value());
                if app.model.borrow().notification_values.0 != seconds {
                    app.change_notification_values(Some(seconds), None);
                }
            }
        });
        let weak = Rc::downgrade(self);
        self.notification_controls
            .enabled
            .connect_active_notify(move |switch| {
                if let Some(app) = weak.upgrade() {
                    if app.notification_controls.syncing.get() {
                        return;
                    }
                    let disabled = !switch.is_active();
                    if app.model.borrow().notification_values.1 != disabled {
                        app.change_notification_values(None, Some(disabled));
                    }
                }
            });
        self.canvas.connect_draw(move |_, cr| {
            if let Some(app) = app.upgrade() {
                app.draw(cr);
            }
            glib::Propagation::Proceed
        });
        let weak = Rc::downgrade(self);
        self.canvas.connect_size_allocate(move |_, _| {
            if let Some(app) = weak.upgrade() {
                app.redraw();
            }
        });
        for adjustment in [self.scroll.hadjustment(), self.scroll.vadjustment()] {
            let weak = Rc::downgrade(self);
            adjustment.connect_value_changed(move |_| {
                if let Some(app) = weak.upgrade() {
                    app.redraw();
                }
            });
            let weak = Rc::downgrade(self);
            adjustment.connect_changed(move |_| {
                if let Some(app) = weak.upgrade() {
                    app.redraw();
                }
            });
        }
        self.canvas.add_events(
            gdk::EventMask::BUTTON_PRESS_MASK
                | gdk::EventMask::BUTTON_RELEASE_MASK
                | gdk::EventMask::POINTER_MOTION_MASK
                | gdk::EventMask::LEAVE_NOTIFY_MASK,
        );
        let app = Rc::downgrade(self);
        self.canvas.connect_button_press_event(move |_, event| {
            let Some(app) = app.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if event.button() != 1 {
                return glib::Propagation::Proceed;
            }
            let (x, y) = event.position();
            app.clear_sidebar_hint();
            if app.model.borrow().sidebar_handle_at(x, y) {
                app.sidebar_drag
                    .set(Some(x - app.model.borrow().sidebar_edge));
                return glib::Propagation::Stop;
            }
            let hit = app.model.borrow().at(x, y);
            if let Some(hit) = hit {
                app.activate(hit, x);
            } else {
                let mut model = app.model.borrow_mut();
                if let Some(overlay) = &model.overlay {
                    let bounds = scene::overlay_rect(model.view, &model.design.nodes[&overlay.id]);
                    if overlay.outside && !bounds.contains(x, y) {
                        model.overlay = None;
                        drop(model);
                        app.redraw();
                    }
                } else if model
                    .design
                    .nodes
                    .get(&model.config.header)
                    .is_some_and(|node| y >= model.view.y && y < model.view.y + node.height)
                {
                    drop(model);
                    let (rx, ry) = event.root();
                    app.window
                        .begin_move_drag(1, rx as i32, ry as i32, event.time());
                }
            }
            glib::Propagation::Stop
        });
        let app = Rc::downgrade(self);
        self.canvas.connect_button_release_event(move |_, event| {
            if let Some(app) = app.upgrade()
                && event.button() == 1
                && app.sidebar_drag.take().is_some()
            {
                app.save_sidebar_width();
                let (x, y) = event.position();
                app.sidebar_resize_hover
                    .set(app.model.borrow().sidebar_handle_at(x, y));
                app.canvas.queue_draw();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        let app = Rc::downgrade(self);
        self.canvas
            .connect_motion_notify_event(move |canvas, event| {
                let Some(app) = app.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                let (x, y) = event.position();
                if let Some(offset) = app.sidebar_drag.get() {
                    if event.state().contains(gdk::ModifierType::BUTTON1_MASK) {
                        let mut model = app.model.borrow_mut();
                        let limit =
                            (f64::from(canvas.allocation().width()) - 420.0).clamp(64.0, 360.0);
                        let target = (x - offset).clamp(64.0, limit).round();
                        if (target - model.sidebar_edge).abs() >= 1.0 {
                            model.sidebar_width = Some(target);
                            drop(model);
                            app.redraw();
                        }
                        return glib::Propagation::Stop;
                    }
                    app.sidebar_drag.set(None);
                    app.save_sidebar_width();
                }
                let mut model = app.model.borrow_mut();
                let handle = model.sidebar_handle_at(x, y);
                let hover = if handle {
                    None
                } else {
                    model.at(x, y).map(|hit| hit.id)
                };
                let changed = hover != model.hover;
                let handle_changed = app.sidebar_resize_hover.replace(handle) != handle;
                model.hover = hover;
                let compact_hint = if model.sidebar_compact && model.overlay.is_none() {
                    hover.filter(|&id| model.sidebar_row(id))
                } else {
                    None
                };
                drop(model);
                app.set_sidebar_hint(compact_hint);
                if changed || handle_changed {
                    if let Some(window) = canvas.window() {
                        let cursor = if handle {
                            Some("col-resize")
                        } else {
                            hover.map(|_| "pointer")
                        };
                        window.set_cursor(
                            cursor
                                .and_then(|name| gdk::Cursor::from_name(&canvas.display(), name))
                                .as_ref(),
                        );
                    }
                    canvas.queue_draw();
                }
                glib::Propagation::Proceed
            });
        let app = Rc::downgrade(self);
        self.canvas.connect_leave_notify_event(move |canvas, _| {
            let Some(app) = app.upgrade() else {
                return glib::Propagation::Proceed;
            };
            app.set_sidebar_hint(None);
            let was_handle = app.sidebar_resize_hover.replace(false);
            if let Some(window) = canvas.window() {
                window.set_cursor(None);
            }
            let changed = app.model.borrow_mut().hover.take().is_some();
            if changed || was_handle {
                canvas.queue_draw()
            }
            glib::Propagation::Proceed
        });
        let app = Rc::downgrade(self);
        self.window.connect_key_press_event(move |_, event| {
            let Some(app) = app.upgrade() else {
                return glib::Propagation::Proceed;
            };
            use gdk::keys::constants as key;
            if app.stack.child_by_name("sheet").is_some() {
                if event.keyval() == key::Escape {
                    app.close_sheet();
                    return glib::Propagation::Stop;
                }
                return glib::Propagation::Proceed;
            }
            if app.stack.child_by_name("pick").is_some() {
                if event.keyval() == key::Escape {
                    app.close_picker();
                    return glib::Propagation::Stop;
                }
                return glib::Propagation::Proceed;
            }
            if app.hotkeys.handles(&app.window, event) {
                return glib::Propagation::Proceed;
            }
            if matches!(event.keyval(), key::f | key::F)
                && event.state().contains(gdk::ModifierType::CONTROL_MASK)
            {
                app.search();
                return glib::Propagation::Stop;
            }
            if app.notification_controls.seconds.has_focus()
                || app.notification_controls.enabled.has_focus()
                || app.details.focused(&app.window)
                || app.power.focused(&app.window)
                || app.cooling.focused(&app.window)
                || app.panel_controls.has_focus()
            {
                return glib::Propagation::Proceed;
            }
            match event.keyval() {
                key::Escape => {
                    let closed = app.model.borrow_mut().overlay.take().is_some();
                    if closed {
                        app.redraw()
                    }
                }
                key::Tab | key::ISO_Left_Tab => {
                    let mut model = app.model.borrow_mut();
                    let len = model.hits.len();
                    if len > 0 {
                        let index = model
                            .hits
                            .iter()
                            .position(|hit| Some(hit.id) == model.focus);
                        let reverse = event.state().contains(gdk::ModifierType::SHIFT_MASK);
                        let next = if reverse {
                            index.unwrap_or(0) + len - 1
                        } else {
                            index.map_or(0, |i| i + 1)
                        };
                        let hit = model.hits[next % len];
                        model.focus = Some(hit.id);
                        let scroll = model.overlay.is_none()
                            && !(model.view.h >= 610. && model.sidebar_row(hit.id))
                            && model
                                .config
                                .window_layout
                                .get(&model.frame)
                                .is_some_and(|layout| !layout.top.contains(&hit.id));
                        drop(model);
                        if scroll {
                            app.scroll
                                .vadjustment()
                                .clamp_page(hit.rect.y - 66., hit.rect.y + hit.rect.h + 8.);
                        }
                        app.canvas.queue_draw();
                    }
                }
                key::Return | key::space => {
                    let hit = {
                        let model = app.model.borrow();
                        model
                            .hits
                            .iter()
                            .copied()
                            .find(|hit| Some(hit.id) == model.focus)
                    };
                    if let Some(hit) = hit {
                        app.activate(hit, hit.rect.x + hit.rect.w / 2.0)
                    }
                }
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        application.connect_shutdown(move |_| {
            if let Some(app) = weak.upgrade() {
                app.revision.set(app.revision.get().wrapping_add(1))
            }
        });
    }

    fn watch_preferences(self: &Rc<Self>) -> Result<()> {
        let path = uwu_preferences::path()?;
        let directory = path.parent().ok_or("Missing preferences directory")?;
        std::fs::create_dir_all(directory)?;
        let monitor = gio::File::for_path(directory)
            .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)?;
        let weak = Rc::downgrade(self);
        monitor.connect_changed(move |_, file, other, _| {
            let relevant = |file: &gio::File| file.path().as_deref() == Some(path.as_path());
            if !relevant(file) && !other.is_some_and(relevant) {
                return;
            }
            let Some(app) = weak.upgrade() else {
                return;
            };
            if let Ok(preferences) = uwu_preferences::Preferences::load() {
                let mut model = app.model.borrow_mut();
                model.sync_appearance(&app.root, &preferences);
                model.notification_values = (
                    preferences.notification_seconds(),
                    preferences.notifications_are_disabled(),
                );
                drop(model);
                app.power.sync(&preferences);
                app.cooling.sync(&preferences);
                app.panel_controls.sync(&preferences);
                app.place_notification_controls();
                app.place_panel_controls();
                app.canvas.queue_draw();
            }
        });
        self.window.connect_destroy(move |_| {
            monitor.cancel();
        });
        Ok(())
    }

    fn watch(self: &Rc<Self>) -> Result<()> {
        let directory = gio::File::for_path(&self.root);
        let monitor = directory
            .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)?;
        let pending: Rc<RefCell<Option<glib::SourceId>>> = Rc::default();
        let weak = Rc::downgrade(self);
        monitor.connect_changed(move |_, file, other, _| {
            let Some(app) = weak.upgrade() else { return };
            let relevant = |file: &gio::File| {
                file.path()
                    .is_some_and(|path| path == app.root.join(CONFIG))
            };
            if !relevant(file) && !other.is_some_and(relevant) {
                return;
            }
            if let Some(source) = pending.borrow_mut().take() {
                source.remove()
            }
            let pending_clone = pending.clone();
            let weak = Rc::downgrade(&app);
            *pending.borrow_mut() = Some(glib::timeout_add_local_once(
                Duration::from_millis(150),
                move || {
                    pending_clone.borrow_mut().take();
                    let Some(app) = weak.upgrade() else { return };
                    match Model::load(&app.root) {
                        Ok(mut model) => {
                            let mut old = app.model.borrow_mut();
                            if model.design.frames.contains(&old.frame) {
                                model.frame = old.frame
                            }
                            model.state.gallery = gallery::Gallery::load(model.frame, &app.root);
                            model.sidebar_width = old.sidebar_width;
                            model.state.modes = std::mem::take(&mut old.state.modes);
                            model.state.values = std::mem::take(&mut old.state.values);
                            *old = model;
                            let height = old.design.nodes[&old.frame].height.ceil() as i32;
                            let width = old.config.minimum_window_width;
                            drop(old);
                            app.canvas.set_size_request(width, height);
                            app.refresh();
                            eprintln!("Settings design reloaded");
                        }
                        Err(error) => eprintln!("Settings design rejected: {error}"),
                    }
                },
            ));
        });
        self.window.connect_destroy(move |_| {
            monitor.cancel();
        });
        Ok(())
    }
}

fn normalize(text: &str) -> String {
    text.to_lowercase()
        .replace(['-', '‑', '–'], "")
        .replace('ё', "е")
}

#[test]
fn search_accepts_common_spellings() {
    assert_eq!(normalize("Wi‑Fi"), normalize("wifi"));
    assert_eq!(normalize("Учётные"), normalize("учетные"));
}

fn root() -> PathBuf {
    if let Some(path) = std::env::var_os("UWU_SETTINGS_DESIGN") {
        let path = PathBuf::from(path);
        if path.is_dir() {
            return path;
        }
        if let Some(parent) = path.parent()
            && parent.join(CONFIG).is_file()
        {
            return parent.to_path_buf();
        }
    }
    let installed = PathBuf::from("/usr/share/uwu-os/Design/PinkPie");
    if installed.join(CONFIG).is_file() {
        return installed;
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../Design/PinkPie")
}

fn build_window(application: &gtk::Application, model: Model, root: &std::path::Path) -> Rc<App> {
    let window = gtk::ApplicationWindow::new(application);
    window.set_title(&model.design.title);
    window.set_icon_name(Some("preferences-system"));
    window.set_decorated(false);
    window.set_app_paintable(true);
    let frame = &model.design.nodes[&model.frame];
    window.set_default_size(frame.width.round() as i32, frame.height.round() as i32);
    if let Some(visual) =
        gtk::prelude::WidgetExt::screen(&window).and_then(|screen| screen.rgba_visual())
    {
        window.set_visual(Some(&visual));
    }
    let canvas = gtk::DrawingArea::new();
    canvas.set_size_request(
        model.config.minimum_window_width,
        frame.height.ceil() as i32,
    );
    window.set_size_request(model.config.minimum_window_width, -1);
    let scroll = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.set_overlay_scrolling(true);
    let overlay = gtk::Overlay::new();
    overlay.add(&canvas);
    let notification_controls = system_page::Controls::new(&overlay);
    let panel_controls = panel_controls::Controls::new(&overlay);
    scroll.add(&overlay);
    let stack = gtk::Stack::new();
    stack.set_homogeneous(false);
    stack.add_named(&scroll, "settings");
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let asset_error = gtk::Label::new(None);
    asset_error.set_line_wrap(true);
    asset_error.set_no_show_all(true);
    body.pack_start(&stack, true, true, 0);
    let notice = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    notice.style_context().add_class("uwu-sheet");
    notice.set_no_show_all(true);
    let dismiss = gtk::Button::with_label("Закрыть");
    let weak = asset_error.downgrade();
    dismiss.connect_clicked(move |_| {
        if let Some(label) = weak.upgrade() {
            label.hide();
        }
    });
    notice.pack_start(&asset_error, true, true, 0);
    notice.pack_end(&dismiss, false, false, 0);
    dismiss.show();
    asset_error
        .bind_property("visible", &notice, "visible")
        .sync_create()
        .build();
    body.pack_end(&notice, false, false, 0);
    window.add(&body);
    let sidebar_palette = uwu_preferences::Theme::active()
        .unwrap_or_else(|_| uwu_preferences::Theme::builtin())
        .context_palette();
    let app = Rc::new(App {
        writer: Default::default(),
        cooling: cooling::Panel::new(&overlay),
        details: details::Panel::new(&overlay),
        power: power::Panel::new(&overlay),
        hotkeys: hotkeys::Panel::new(&overlay),
        stack,
        asset_error,
        root: root.to_owned(),
        window,
        canvas,
        scroll,
        model: RefCell::new(model),
        busy: Cell::new(false),
        sidebar_drag: Cell::new(None),
        sidebar_resize_hover: Cell::new(false),
        sidebar_hint: Cell::new(None),
        sidebar_hint_hide: RefCell::new(None),
        sidebar_palette: Cell::new(sidebar_palette),
        revision: Cell::new(0),
        network_update: RefCell::new(None),
        notification_controls,
        panel_controls,
        layouts: keyboard::catalog().unwrap_or_else(|error| {
            eprintln!("XKB: {error}");
            Vec::new()
        }),
    });
    app.power.connect(&app);
    app.cooling.connect(&app);
    app
}

#[test]
#[ignore = "GTK display, isolated session and mock network commands"]
fn settings_pages() {
    gtk::init().unwrap();
    let application = gtk::Application::new(None, gio::ApplicationFlags::NON_UNIQUE);
    application.register(gio::Cancellable::NONE).unwrap();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../Design/PinkPie");
    let model = Model::load(&root).unwrap();
    let mut ids = model
        .config
        .window_layout
        .keys()
        .copied()
        .collect::<Vec<_>>();
    ids.sort_unstable();
    let app = build_window(&application, model, &root);
    app.connect(&application);
    app.window.show_all();
    let context = glib::MainContext::default();
    for frame in ids {
        // Never initiate a scan against the host in this test.
        if [3362, 3453, 3544].contains(&frame) && std::env::var_os("UWU_MOCK_NETWORK").is_none() {
            continue;
        }
        app.navigate(frame);
        context.block_on(glib::timeout_future(Duration::from_millis(95)));
        let m = app.model.borrow();
        assert_eq!(m.frame, frame);
        assert!(!m.hits.is_empty(), "{frame}");
        app.details.verify(&m);
        println!("{} {}", frame, m.design.nodes[&frame].name);
    }
    app.window.close();
}

fn main() -> glib::ExitCode {
    // A separate, resource-limited importer never initializes GTK or joins
    // the running Settings instance.
    let mut args = std::env::args_os().skip(1);
    let operation = args.next();
    if operation.as_deref() == Some(std::ffi::OsStr::new("--apply-standard-theme")) {
        let root = root().canonicalize().unwrap_or_else(|_| root());
        let source = match args.next().and_then(|s| s.into_string().ok()).as_deref() {
            Some("PinkPie") => root.join("theme.json"),
            Some(n @ ("BlueSea" | "DarkOcean" | "ShadowPink")) => {
                root.join("Themes").join(format!("{n}.json"))
            }
            _ => return glib::ExitCode::FAILURE,
        };
        return match themes::recover().and_then(|_| themes::apply(&source, true)) {
            Ok(()) => glib::ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{e}");
                glib::ExitCode::FAILURE
            }
        };
    }
    if operation.is_some_and(|s| s == "--install-theme") {
        let Some(file) = args.next() else {
            return glib::ExitCode::FAILURE;
        };
        return match themes::install(std::path::Path::new(&file)) {
            Ok(()) => glib::ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{e}");
                glib::ExitCode::FAILURE
            }
        };
    }
    if let Err(e) = themes::recover() {
        eprintln!("Theme recovery: {e}")
    }
    glib::set_prgname(Some(APP_ID));
    let root = root();
    let root = root.canonicalize().unwrap_or(root);
    let application =
        gtk::Application::new(Some(APP_ID), gio::ApplicationFlags::HANDLES_COMMAND_LINE);
    application.connect_command_line(|application, command| {
        let arguments = command.arguments();
        let desktop = match arguments.get(1..) {
            Some([]) => false,
            Some([argument]) if argument == "--desktop" => true,
            _ => {
                eprintln!("Usage: uwu-settings [--desktop]");
                return 2;
            }
        };
        application.activate();
        if desktop {
            application.activate_action("desktop", None);
        }
        0
    });
    let failed = Rc::new(Cell::new(false));
    let startup_failed = failed.clone();
    application.connect_activate(move |application| {
        if let Some(window) = application.active_window() {
            window.present();
            return;
        }
        let model = match Model::load(&root) {
            Ok(model) => model,
            Err(error) => {
                eprintln!("Cannot load settings: {error}");
                startup_failed.set(true);
                application.quit();
                return;
            }
        };
        let app = build_window(application, model, &root);
        let desktop = gio::SimpleAction::new("desktop", None);
        desktop.connect_activate(glib::clone!(@weak app => move |_, _| {
            let frame = { app.model.borrow().config.desktop };
            if let Some(frame) = frame {
                app.navigate(frame);
            }
        }));
        application.add_action(&desktop);
        app.connect(application);
        app.watch_network();
        let weak = Rc::downgrade(&app);
        let appearance = uwu_gtk_shortcuts::appearance::Watch::new(move |path| {
            let Some(app) = weak.upgrade() else {
                return;
            };
            let theme = path
                .map(uwu_preferences::read_theme)
                .unwrap_or_else(|| Ok(uwu_preferences::Theme::builtin()));
            match theme {
                Ok(theme) => {
                    app.sidebar_palette.set(theme.context_palette());
                    app.hotkeys.theme(&theme);
                    app.model.borrow_mut().state.palette = Some(design::PaletteMap::new(&theme));
                    app.canvas.queue_draw();
                }
                Err(error) => eprintln!("Settings theme rejected: {error}"),
            }
        });
        app.window.connect_destroy(move |_| {
            let _keep_appearance = &appearance;
        });
        if let Err(error) = app.watch_preferences() {
            eprintln!("Cannot watch notification preferences: {error}");
        }
        if let Err(error) = app.watch() {
            eprintln!("Cannot watch settings design: {error}");
        }
        let window = app.window.clone();
        let lifetime = Rc::new(RefCell::new(Some(app.clone())));
        window.connect_destroy(move |_| {
            if let Some(app) = lifetime.borrow_mut().take() {
                app.clear_sidebar_hint();
                app.save_sidebar_width();
            }
        });
        window.show_all();
        app.watch_display();
        app.refresh();
    });
    let code = application.run();
    if failed.get() {
        glib::ExitCode::FAILURE
    } else {
        code
    }
}

// GDK's keyboard seat grab uses the standard Wayland shortcuts-inhibit protocol.
