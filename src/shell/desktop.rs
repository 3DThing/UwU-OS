//! Desktop placement and selection. No renderer or dock instance is needed.
pub(super) mod name_editor;
use super::dock::App;
use smithay::utils::{Logical, Point, Rectangle, Size};
use std::collections::HashSet;
use std::path::PathBuf;

type Rect = Rectangle<i32, Logical>;

pub(super) const DESKTOP_GRID_X: i32 = 4;
pub(super) const DESKTOP_GRID_Y: i32 = 44;
pub(super) const DESKTOP_GRID_WIDTH: i32 = 96;
pub(super) const DESKTOP_GRID_HEIGHT: i32 = 80;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct DesktopShortcut {
    pub(super) app: App,
    pub(super) x: i32,
    pub(super) y: i32,
}

impl DesktopShortcut {
    pub(super) fn rect(&self, size: Size<i32, Logical>) -> Rect {
        Self::clamp_rect(size, self.x, self.y)
    }

    pub(super) fn clamp_rect(size: Size<i32, Logical>, x: i32, y: i32) -> Rect {
        Rect::new(
            (
                x.clamp(0, (size.w - 88).max(0)),
                y.clamp(44, (size.h - 164).max(44)),
            )
                .into(),
            (88, 72).into(),
        )
    }
}

pub(super) struct DesktopBand {
    origin: Point<i32, Logical>,
    pub(super) rect: Option<Rect>,
    previous: HashSet<App>,
    extend: bool,
}

#[derive(Clone, Copy)]
enum DesktopIndex {
    File(usize),
    Shortcut(usize),
}

struct DesktopGrid {
    key: (usize, Size<i32, Logical>),
    last: usize,
    items: std::rc::Rc<Vec<(DesktopIndex, Rect)>>,
}

pub(super) struct DesktopNameEdit {
    pub(super) app: App,
    operation: uwu_file_names::NameEdit,
    pub(super) editor: name_editor::Editor,
}

#[derive(Default)]
pub(crate) struct Desktop {
    pub(crate) unavailable: bool,
    pub(super) content_revision: u64,
    desktop_previews: crate::system::desktop::previews::Queue,
    desktop_preview_key: Option<(usize, Size<i32, Logical>)>,
    pub(super) name_edit: Option<DesktopNameEdit>,
    pub(super) name_error: Option<(Point<i32, Logical>, String)>,

    grid: std::cell::RefCell<Option<DesktopGrid>>,
    pub(super) shortcuts: Vec<DesktopShortcut>,
    pub(super) files: Vec<App>,
    pub(super) page: usize,
    pub(super) selection: HashSet<App>,
    pub(super) anchor: Option<App>,
    pub(super) click: Option<(App, u32, Point<f64, Logical>)>,
    pub(super) band: Option<DesktopBand>,
}

impl Desktop {
    pub(super) fn new(shortcuts: Vec<DesktopShortcut>) -> Self {
        Self {
            shortcuts,
            ..Default::default()
        }
    }

    pub(super) fn invalidate_grid(&mut self) {
        self.grid.get_mut().take();
        self.desktop_preview_key = None;
    }

    pub(super) fn replace_files(&mut self, files: Vec<App>) -> bool {
        if self.files == files {
            return false;
        }
        self.invalidate_grid();
        self.files = files;
        if self
            .name_edit
            .as_ref()
            .is_some_and(|edit| !self.files.contains(&edit.app))
        {
            self.name_edit = None;
        }

        self.click = None;

        // A single selection needs only a scan. For a group, avoid scanning
        // the entire directory for each selected item and saved band member.
        let multiple = self.selection.len() > 1
            || self
                .band
                .as_ref()
                .is_some_and(|band| band.previous.len() > 1);
        let index = multiple.then(|| self.files.iter().collect::<HashSet<_>>());
        let exists = |app: &App| {
            !matches!(app, App::File(_) | App::Volume(_))
                || index
                    .as_ref()
                    .map_or_else(|| self.files.contains(app), |set| set.contains(app))
        };
        self.selection.retain(|app| exists(app));
        if let Some(band) = &mut self.band {
            band.previous.retain(|app| exists(app));
        }
        if self.anchor.as_ref().is_some_and(|app| !exists(app)) {
            self.anchor = None;
        }
        true
    }

    pub(super) fn desktop_grid(size: Size<i32, Logical>) -> (usize, usize) {
        let rows = ((size.h - 164 - DESKTOP_GRID_Y) / DESKTOP_GRID_HEIGHT + 1).max(1) as usize;
        (rows, rows * (size.w / DESKTOP_GRID_WIDTH).max(1) as usize)
    }

    fn desktop_grid_layout(&self, size: Size<i32, Logical>) -> std::cell::Ref<'_, DesktopGrid> {
        // Preview pixels change independently of the positions and file indices.
        let key = (self.page, size);
        if self
            .grid
            .borrow()
            .as_ref()
            .is_none_or(|grid| grid.key != key)
        {
            let (rows, capacity) = Self::desktop_grid(size);
            let placed: std::collections::HashSet<_> =
                self.shortcuts.iter().map(|s| &s.app).collect();
            let files: HashSet<_> = if self.shortcuts.iter().any(|s| matches!(s.app, App::File(_)))
            {
                self.files.iter().collect()
            } else {
                HashSet::new()
            };
            let mut items: Vec<_> = self
                .shortcuts
                .iter()
                .enumerate()
                .filter(|(_, s)| match &s.app {
                    App::File(_) => files.contains(&s.app),
                    App::Volume(_) => false,
                    _ => true,
                })
                .map(|(i, s)| (DesktopIndex::Shortcut(i), s.rect(size)))
                .collect();
            let last;
            if matches!(self.files.first(), Some(App::Volume(_))) {
                let cells = || (0..capacity).map(|i| Self::grid_rect(rows, i));
                let mut slots: Vec<_> = cells()
                    .filter(|r| !items.iter().any(|(_, p)| p.overlaps(*r)))
                    .collect();
                if slots.is_empty() {
                    slots.extend(cells());
                }
                let automatic = self
                    .files
                    .iter()
                    .enumerate()
                    .filter(|(_, app)| !placed.contains(*app));
                last = automatic.clone().count().saturating_sub(1) / slots.len();
                items.extend(
                    automatic
                        .skip(self.page.min(last) * slots.len())
                        .zip(slots)
                        .map(|((i, _), rect)| (DesktopIndex::File(i), rect)),
                );
            } else {
                last = self.files.len().saturating_sub(1) / capacity;
                let start = self.page.min(last) * capacity;
                let manual = items.len();
                items.extend(
                    self.files
                        .iter()
                        .skip(start)
                        .take(capacity)
                        .enumerate()
                        .filter(|(_, app)| !placed.contains(*app))
                        .map(|(i, _)| (DesktopIndex::File(start + i), Self::grid_rect(rows, i))),
                );
                items.rotate_left(manual);
            }
            self.grid.replace(Some(DesktopGrid {
                key,
                last,
                items: items.into(),
            }));
        }
        std::cell::Ref::map(self.grid.borrow(), |grid| grid.as_ref().unwrap())
    }

    fn grid_rect(rows: usize, index: usize) -> Rect {
        Rect::new(
            (
                DESKTOP_GRID_X + (index / rows) as i32 * DESKTOP_GRID_WIDTH,
                DESKTOP_GRID_Y + (index % rows) as i32 * DESKTOP_GRID_HEIGHT,
            )
                .into(),
            (88, 72).into(),
        )
    }

    pub(super) fn snap_grid_axis(value: i32, min: i32, max: i32, origin: i32, spacing: i32) -> i32 {
        let first = (min - origin + spacing - 1).div_euclid(spacing);
        let last = (max - origin).div_euclid(spacing);
        if first > last {
            return value.clamp(min, max);
        }
        origin
            + (value - origin + spacing / 2)
                .div_euclid(spacing)
                .clamp(first, last)
                * spacing
    }

    pub(super) fn scroll_desktop(&mut self, size: Size<i32, Logical>, step: isize) -> bool {
        let last = self.desktop_grid_layout(size).last;
        let page = self.page.min(last).saturating_add_signed(step).min(last);
        if page == self.page {
            return false;
        }
        self.page = page;
        self.clear_desktop_selection();
        true
    }

    pub(super) fn desktop_items(
        &self,
        size: Size<i32, Logical>,
    ) -> impl DoubleEndedIterator<Item = (&App, Rect)> {
        let items = self.desktop_grid_layout(size).items.clone();
        (0..items.len()).map(move |i| {
            let (index, rect) = items[i];
            let app = match index {
                DesktopIndex::File(index) => &self.files[index],
                DesktopIndex::Shortcut(index) => &self.shortcuts[index].app,
            };
            (app, rect)
        })
    }

    pub(super) fn click_desktop(
        &mut self,
        size: Size<i32, Logical>,
        app: &App,
        position: Point<f64, Logical>,
        time: u32,
        toggle: bool,
        extend: bool,
    ) -> bool {
        if extend {
            let items: Vec<_> = self.desktop_items(size).map(|(app, _)| app).collect();
            let anchor = self
                .anchor
                .as_ref()
                .and_then(|anchor| items.iter().position(|app| *app == anchor));
            let end = items.iter().position(|item| *item == app);
            let range = anchor.zip(end).map_or_else(
                || vec![app.clone()],
                |(a, b)| {
                    items[a.min(b)..=a.max(b)]
                        .iter()
                        .map(|app| (*app).clone())
                        .collect()
                },
            );
            if !toggle {
                self.selection.clear();
            }
            self.selection.extend(range);
        } else {
            self.anchor = Some(app.clone());
            if toggle {
                if !self.selection.remove(app) {
                    self.selection.insert(app.clone());
                }
            } else {
                self.selection.clear();
                self.selection.insert(app.clone());
            }
        }
        let activate = !toggle
            && !extend
            && self
                .click
                .as_ref()
                .is_some_and(|(previous_app, previous, location)| {
                    let delta = position - *location;
                    previous_app == app
                        && time.wrapping_sub(*previous) <= 400
                        && delta.x.hypot(delta.y) <= 8.
                });
        self.click = (!activate && !toggle && !extend).then(|| (app.clone(), time, position));
        activate
    }

    pub(super) fn clear_desktop_selection(&mut self) -> bool {
        self.click = None;
        self.anchor = None;
        let changed = !self.selection.is_empty();
        self.selection.clear();
        changed
    }

    pub(super) fn select_desktop_page(&mut self, size: Size<i32, Logical>) -> bool {
        let selection = self
            .desktop_items(size)
            .map(|(app, _)| app.clone())
            .collect();
        self.click = None;
        self.anchor = None;
        let changed = self.selection != selection;
        self.selection = selection;
        changed
    }

    pub(super) fn begin_desktop_band(&mut self, position: Point<f64, Logical>, extend: bool) {
        let previous = if extend {
            self.selection.clone()
        } else {
            std::mem::take(&mut self.selection)
        };
        self.click = None;
        self.band = Some(DesktopBand {
            origin: position.to_i32_round(),
            rect: None,
            previous,
            extend,
        });
    }

    pub(super) fn desktop_band_active(&self) -> bool {
        self.band.is_some()
    }

    pub(super) fn update_desktop_band(
        &mut self,
        size: Size<i32, Logical>,
        position: Point<f64, Logical>,
    ) -> bool {
        let Some(band) = self.band.as_ref() else {
            return false;
        };
        let end = position.to_i32_round();
        let delta = end - band.origin;
        let rect = (band.rect.is_some() || delta.x.abs().max(delta.y.abs()) >= 4).then(|| {
            Rect::new(
                (band.origin.x.min(end.x), band.origin.y.min(end.y)).into(),
                (delta.x.abs().max(1), delta.y.abs().max(1)).into(),
            )
        });
        if band.rect == rect {
            return false;
        }
        let mut selected = if band.extend {
            band.previous.clone()
        } else {
            HashSet::new()
        };
        if let Some(rect) = rect {
            selected.extend(
                self.desktop_items(size)
                    .filter(|(_, tile)| tile.overlaps(rect))
                    .map(|(app, _)| app.clone()),
            );
        }
        self.selection = selected;
        self.band.as_mut().unwrap().rect = rect;
        true
    }

    pub(super) fn finish_desktop_band(&mut self, cancel: bool) -> bool {
        let Some(band) = self.band.take() else {
            return false;
        };
        if cancel {
            self.selection = band.previous;
        } else if !band.extend {
            self.anchor = None;
        }
        true
    }
}

impl Desktop {
    pub(crate) fn attach_desktop_previews(
        &mut self,
        sender: smithay::reexports::calloop::channel::Sender<
            crate::system::desktop::previews::Result,
        >,
    ) {
        self.desktop_previews.attach(sender);
    }

    pub(crate) fn sync_desktop_previews(
        &mut self,
        stamps: std::collections::HashMap<PathBuf, crate::system::desktop::previews::Stamp>,
    ) -> bool {
        let changed = self.desktop_previews.sync(stamps);
        if changed {
            self.content_revision += 1;
        }
        changed
    }

    pub(crate) fn finish_desktop_preview(
        &mut self,
        result: crate::system::desktop::previews::Result,
    ) -> bool {
        let changed = self.desktop_previews.finish(result);
        if changed {
            self.content_revision += 1;
        }
        changed
    }

    pub(crate) fn prepare_desktop_previews(&mut self, size: Size<i32, Logical>) {
        let key = (self.page, size);
        if self.desktop_preview_key == Some(key) {
            return;
        }
        self.desktop_preview_key = Some(key);
        let paths = self
            .desktop_items(size)
            .filter_map(|(app, _)| match app {
                App::File(entry) if !entry.directory => Some(entry.path.clone()),
                _ => None,
            })
            .collect();
        self.desktop_previews.set_visible(paths);
    }

    pub(super) fn desktop_preview(&self, app: &App) -> Option<&std::sync::Arc<image::RgbaImage>> {
        match app {
            App::File(entry) if !entry.directory => self.desktop_previews.image(&entry.path),
            _ => None,
        }
    }
}
