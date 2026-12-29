//! Text layout and editing for the inline desktop filename field.
use super::{App, Desktop, DesktopNameEdit, Logical, Point, Rect, Size};
use pango::prelude::*;
use std::{
    ops::Range,
    sync::atomic::{AtomicU64, Ordering},
};
use unicode_segmentation::UnicodeSegmentation;

pub(super) const WIDTH: i32 = 88;
const PADDING: i32 = 4;
const SCALE: i32 = pango::SCALE;
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Movement {
    Left,
    Right,
    Up,
    Down,
    Start,
    End,
    WordLeft,
    WordRight,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameKey {
    Accept,
    Cancel,
    SelectAll,
    Move(Movement, bool),
    Delete(bool, bool),
    Insert(char),
    Copy,
    Cut,
    Paste,
}

impl NameKey {
    pub fn repeatable(self) -> bool {
        matches!(self, Self::Move(..) | Self::Delete(..) | Self::Insert(_))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Caret {
    index: i32,
    trailing: i32,
}

pub(in crate::shell) struct Editor {
    pub text: String,
    layout: pango::Layout,
    caret: Caret,
    anchor: usize,
    preferred_x: Option<i32>,
    pub id: u64,
    pub revision: u64,
}

impl Editor {
    pub fn new(text: String) -> Self {
        // Keep font resources scoped to this editor; idle desktop needs no text layout.
        let map = pangocairo::FontMap::new();
        let layout = pango::Layout::new(&map.create_context());
        let mut font = pango::FontDescription::from_string("Noto Sans");
        font.set_absolute_size(12. * f64::from(SCALE));
        layout.set_font_description(Some(&font));
        layout.set_width((WIDTH - PADDING * 2) * SCALE);
        layout.set_wrap(pango::WrapMode::WordChar);
        layout.set_alignment(pango::Alignment::Center);
        layout.set_text(&text);
        Self {
            caret: Caret {
                index: text.len() as i32,
                trailing: 0,
            },
            anchor: 0,
            text,
            layout,
            preferred_x: None,
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            revision: 0,
        }
    }

    fn byte(&self, caret: Caret) -> usize {
        if caret.index < 0 {
            return 0;
        }
        let index = (caret.index as usize).min(self.text.len());
        if caret.trailing <= 0 {
            return index;
        }
        index
            + self.text[index..]
                .chars()
                .take(caret.trailing as usize)
                .map(char::len_utf8)
                .sum::<usize>()
    }

    fn cursor(&self) -> usize {
        self.byte(self.caret)
    }

    fn selection(&self) -> Range<usize> {
        let cursor = self.cursor();
        self.anchor.min(cursor)..self.anchor.max(cursor)
    }

    pub fn selected_text(&self) -> &str {
        &self.text[self.selection()]
    }

    fn set_cursor(&mut self, byte: usize, extend: bool) {
        self.set_caret(
            Caret {
                index: byte as i32,
                trailing: 0,
            },
            extend,
        );
    }

    fn set_caret(&mut self, caret: Caret, extend: bool) {
        let anchor = if extend {
            self.anchor
        } else {
            self.byte(caret)
        };
        if self.caret != caret || self.anchor != anchor {
            self.caret = caret;
            self.anchor = anchor;
            self.revision += 1;
        }
    }

    fn previous_grapheme(&self, cursor: usize) -> usize {
        self.text
            .grapheme_indices(true)
            .map(|(index, _)| index)
            .take_while(|&index| index < cursor)
            .last()
            .unwrap_or(0)
    }

    fn next_grapheme(&self, cursor: usize) -> usize {
        self.text
            .grapheme_indices(true)
            .map(|(index, _)| index)
            .find(|&index| index > cursor)
            .unwrap_or(self.text.len())
    }

    fn word_left(&self, cursor: usize) -> usize {
        self.text
            .unicode_word_indices()
            .map(|(index, _)| index)
            .take_while(|&index| index < cursor)
            .last()
            .unwrap_or(0)
    }

    fn word_right(&self, cursor: usize) -> usize {
        self.text
            .unicode_word_indices()
            .map(|(index, word)| index + word.len())
            .find(|&index| index > cursor)
            .unwrap_or(self.text.len())
    }

    fn caret_rect(&self) -> pango::Rectangle {
        let byte = self.cursor() as i32;
        let (mut rect, _) = self.layout.cursor_pos(byte);
        // A trailing hit at a wrapped line's boundary belongs to that line.
        if self.caret.trailing > 0 {
            let (line, x) = self.layout.index_to_line_x(self.caret.index, true);
            let (next_line, _) = self.layout.index_to_line_x(byte, false);
            if line != next_line {
                let mut iter = self.layout.iter();
                for _ in 0..line {
                    iter.next_line();
                }
                let (_, logical) = iter.line_extents();
                // index_to_line_x is relative to the line's left edge.
                rect = pango::Rectangle::new(logical.x() + x, logical.y(), 0, logical.height());
            }
        }
        rect
    }

    pub fn height(&self, max_height: i32) -> i32 {
        (self.layout.pixel_size().1 + PADDING * 2)
            .max(23)
            .min(max_height.max(1))
    }

    fn scroll(&self, height: i32) -> i32 {
        let available = (height - PADDING * 2).max(1);
        let caret = self.caret_rect();
        let bottom = (caret.y() + caret.height() + SCALE - 1) / SCALE;
        (bottom - available)
            .max(0)
            .min((self.layout.pixel_size().1 - available).max(0))
    }

    fn hit(&self, x: f64, y: f64) -> Caret {
        let (_, index, trailing) = self.layout.xy_to_index(
            (x * f64::from(SCALE)).round() as i32,
            (y * f64::from(SCALE)).round() as i32,
        );
        Caret { index, trailing }
    }

    pub fn point(&mut self, x: f64, y: f64, height: i32, extend: bool) {
        self.preferred_x = None;
        let caret = self.hit(
            x - f64::from(PADDING),
            y - f64::from(PADDING) + f64::from(self.scroll(height)),
        );
        self.set_caret(caret, extend);
    }

    fn select_range(&mut self, range: Range<usize>) {
        let caret = Caret {
            index: range.end as i32,
            trailing: 0,
        };
        if self.anchor != range.start || self.caret != caret {
            self.anchor = range.start;
            self.caret = caret;
            self.revision += 1;
        }
    }

    pub fn select_word(&mut self) {
        let cursor = self.cursor();
        let range = self
            .text
            .unicode_word_indices()
            .find_map(|(start, word)| {
                let end = start + word.len();
                (start <= cursor && cursor <= end).then_some(start..end)
            })
            .unwrap_or_else(|| {
                let start = if cursor == self.text.len() {
                    self.previous_grapheme(cursor)
                } else {
                    cursor
                };
                start..self.next_grapheme(start)
            });
        self.select_range(range);
    }

    pub fn insert(&mut self, text: &str) {
        let range = self.selection();
        if text.is_empty() && range.is_empty() {
            return;
        }
        let cursor = range.start + text.len();
        self.text.replace_range(range, text);
        self.layout.set_text(&self.text);
        self.caret = Caret {
            index: cursor as i32,
            trailing: 0,
        };
        self.anchor = cursor;
        self.preferred_x = None;
        self.revision += 1;
    }

    pub fn key(&mut self, key: NameKey) {
        match key {
            NameKey::SelectAll => {
                self.preferred_x = None;
                self.select_range(0..self.text.len());
            }
            NameKey::Move(movement, extend) => self.move_cursor(movement, extend),
            NameKey::Insert(character) => self.insert(character.encode_utf8(&mut [0; 4])),
            NameKey::Delete(backwards, word) => {
                if self.selection().is_empty() {
                    let cursor = self.cursor();
                    self.anchor = match (backwards, word) {
                        (true, true) => self.word_left(cursor),
                        (false, true) => self.word_right(cursor),
                        (true, false) => self.previous_grapheme(cursor),
                        (false, false) => self.next_grapheme(cursor),
                    };
                }
                self.insert("");
            }
            _ => {}
        }
    }

    fn move_cursor(&mut self, movement: Movement, extend: bool) {
        use Movement::*;
        let selection = self.selection();
        if !matches!(movement, Up | Down) {
            self.preferred_x = None;
        }
        if !extend && !selection.is_empty() && matches!(movement, Left | Right) {
            self.set_cursor(
                if movement == Left {
                    selection.start
                } else {
                    selection.end
                },
                false,
            );
            return;
        }
        let cursor = self.cursor();
        match movement {
            Left | Right => {
                let direction = if movement == Left { -1 } else { 1 };
                let (index, trailing) = self.layout.move_cursor_visually(
                    true,
                    self.caret.index,
                    self.caret.trailing,
                    direction,
                );
                if index < 0 {
                    self.set_cursor(0, extend);
                } else if index == i32::MAX {
                    self.set_cursor(self.text.len(), extend);
                } else {
                    self.set_caret(Caret { index, trailing }, extend);
                }
            }
            Up | Down => {
                let rect = self.caret_rect();
                let x = *self.preferred_x.get_or_insert(rect.x());
                let y = if movement == Up {
                    rect.y() - rect.height() / 2
                } else {
                    rect.y() + rect.height() * 3 / 2
                };
                let caret = self.hit(
                    f64::from(x) / f64::from(SCALE),
                    f64::from(y) / f64::from(SCALE),
                );
                self.set_caret(caret, extend);
            }
            Start => self.set_cursor(0, extend),
            End => self.set_cursor(self.text.len(), extend),
            WordLeft => self.set_cursor(self.word_left(cursor), extend),
            WordRight => self.set_cursor(self.word_right(cursor), extend),
        }
    }

    pub fn render(
        &self,
        height: i32,
        palette: [[u8; 3]; 3],
    ) -> Result<image::RgbaImage, Box<dyn std::error::Error>> {
        let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, WIDTH, height)?;
        let cr = cairo::Context::new(&surface)?;
        let [background, ink, accent] = palette;
        let rgb = |color: [u8; 3]| color.map(|v| f64::from(v) / 255.);
        let [r, g, b] = rgb(background);
        cr.set_source_rgb(r, g, b);
        cr.paint()?;
        let [r, g, b] = rgb(accent);
        cr.set_source_rgba(r, g, b, 0.8);
        cr.set_line_width(1.);
        cr.rectangle(0.5, 0.5, f64::from(WIDTH) - 1., f64::from(height) - 1.);
        cr.stroke()?;
        cr.rectangle(
            f64::from(PADDING),
            2.,
            f64::from(WIDTH - 2 * PADDING),
            f64::from((height - 4).max(0)),
        );
        cr.clip();
        cr.translate(f64::from(PADDING), f64::from(PADDING - self.scroll(height)));
        let unit = |v: i32| f64::from(v) / f64::from(SCALE);
        let selection = self.selection();
        if !selection.is_empty() {
            let mut iter = self.layout.iter();
            loop {
                if let Some(line) = iter.line_readonly() {
                    let (top, bottom) = iter.line_yrange();
                    let start = (selection.start as i32).max(line.start_index());
                    let end = (selection.end as i32).min(line.start_index() + line.length());
                    if start < end {
                        // Pango x-ranges are relative to the layout's origin.
                        for range in line.x_ranges(start, end).as_chunks::<2>().0 {
                            cr.rectangle(
                                unit(range[0]),
                                unit(top),
                                unit(range[1] - range[0]),
                                unit(bottom - top),
                            );
                        }
                    }
                }
                if !iter.next_line() {
                    break;
                }
            }
            cr.set_source_rgba(r, g, b, 0.3);
            cr.fill()?;
        }
        let [r, g, b] = rgb(ink);
        cr.set_source_rgb(r, g, b);
        cr.move_to(0., 0.);
        pangocairo::functions::show_layout(&cr, &self.layout);
        let caret = self.caret_rect();
        cr.set_line_width(1.);
        cr.move_to(
            unit(caret.x()).clamp(0.5, f64::from(WIDTH - 2 * PADDING) - 0.5),
            unit(caret.y()),
        );
        cr.rel_line_to(0., unit(caret.height()));
        cr.stroke()?;
        drop(cr);
        let stride = surface.stride() as usize;
        let data = surface.data()?;
        let mut pixels = Vec::with_capacity(WIDTH as usize * height as usize * 4);
        for row in data.chunks_exact(stride).take(height as usize) {
            for pixel in row[..WIDTH as usize * 4].as_chunks::<4>().0 {
                let [b, g, r, a] = u32::from_ne_bytes(*pixel).to_le_bytes();
                pixels.extend_from_slice(&[r, g, b, a]);
            }
        }
        Ok(
            image::RgbaImage::from_raw(WIDTH as u32, height as u32, pixels)
                .expect("valid name texture"),
        )
    }
}

impl Desktop {
    pub fn editing_name(&self) -> bool {
        self.name_edit.is_some()
    }

    pub fn name_overlay_active(&self) -> bool {
        self.unavailable || self.name_edit.is_some() || self.name_error.is_some()
    }

    pub fn dismiss_name_error(&mut self) -> bool {
        self.name_error.take().is_some()
    }

    pub(in crate::shell) fn name_editor_rect(&self, size: Size<i32, Logical>) -> Option<Rect> {
        let edit = self.name_edit.as_ref()?;
        let (_, tile) = self
            .desktop_items(size)
            .find(|(app, _)| **app == edit.app)?;
        let height = edit.editor.height((size.h - 52).max(1));
        Some(Rect::new(
            (
                tile.loc.x,
                (tile.loc.y + 49).min((size.h - height - 8).max(0)),
            )
                .into(),
            (WIDTH, height).into(),
        ))
    }

    pub fn name_editor_hit(&self, size: Size<i32, Logical>, position: Point<f64, Logical>) -> bool {
        self.name_editor_rect(size)
            .is_some_and(|rect| rect.to_f64().contains(position))
    }

    pub fn select_name_word(&mut self) {
        if let Some(edit) = &mut self.name_edit {
            edit.editor.select_word();
        }
    }

    pub fn click_name_editor(
        &mut self,
        size: Size<i32, Logical>,
        position: Point<f64, Logical>,
        extend: bool,
    ) -> bool {
        let Some(rect) = self
            .name_editor_rect(size)
            .filter(|rect| rect.to_f64().contains(position))
        else {
            return false;
        };
        let point = position - rect.loc.to_f64();
        self.name_edit
            .as_mut()
            .unwrap()
            .editor
            .point(point.x, point.y, rect.size.h, extend);
        true
    }

    pub fn drag_name_editor(
        &mut self,
        size: Size<i32, Logical>,
        position: Point<f64, Logical>,
    ) -> bool {
        let Some(rect) = self.name_editor_rect(size) else {
            return false;
        };
        let point = position - rect.loc.to_f64();
        let editor = &mut self.name_edit.as_mut().unwrap().editor;
        let before = editor.revision;
        editor.point(point.x, point.y, rect.size.h, true);
        before != editor.revision
    }

    pub fn name_editor_id(&self) -> Option<u64> {
        self.name_edit.as_ref().map(|edit| edit.editor.id)
    }

    pub fn name_editor_stamp(&self) -> Option<(u64, u64)> {
        self.name_edit
            .as_ref()
            .map(|edit| (edit.editor.id, edit.editor.revision))
    }

    pub fn selected_name_text(&self) -> Option<String> {
        let text = self.name_edit.as_ref()?.editor.selected_text();
        (!text.is_empty()).then(|| text.to_owned())
    }

    pub fn paste_name_text(&mut self, id: u64, text: &str) -> bool {
        let Some(edit) = self.name_edit.as_mut().filter(|edit| edit.editor.id == id) else {
            return false;
        };
        let text: String = text
            .chars()
            .filter_map(|ch| match ch {
                '\r' | '\n' | '\t' => Some(' '),
                ch if ch.is_control() => None,
                ch => Some(ch),
            })
            .collect();
        if text.is_empty() {
            return false;
        }
        edit.editor.insert(&text);
        true
    }

    pub(in crate::shell) fn begin_name_edit(
        &mut self,
        entry: crate::system::desktop::Entry,
        kind: Option<uwu_file_names::Kind>,
    ) -> Option<App> {
        let name = entry.path.file_name()?;
        let original = name.to_string_lossy().into_owned();
        let editor = Editor::new(original.clone());
        let operation = uwu_file_names::NameEdit {
            file: gio::File::for_path(&entry.path),
            original,
            kind,
        };
        let app = App::File(entry);
        if kind.is_some() && !self.files.contains(&app) {
            self.files.push(app.clone());
        }
        self.selection.clear();
        self.selection.insert(app.clone());
        self.anchor = Some(app.clone());
        self.name_error = None;
        self.name_edit = Some(DesktopNameEdit {
            app: app.clone(),
            operation,
            editor,
        });
        Some(app)
    }

    pub fn show_name_error(&mut self, position: Point<i32, Logical>, error: &gio::glib::Error) {
        self.name_error = Some((position, uwu_file_names::error_message(error).to_owned()));
    }

    pub(in crate::shell) fn name_key(
        &mut self,
        key: NameKey,
        size: Size<i32, Logical>,
    ) -> Option<(App, App, Point<i32, Logical>)> {
        use gio::prelude::*;
        if self.unavailable && matches!(key, NameKey::Accept) {
            return None;
        }
        if matches!(key, NameKey::Accept | NameKey::Cancel) {
            let edit = self.name_edit.take()?;
            let position = self
                .desktop_items(size)
                .find(|(app, _)| **app == edit.app)
                .map_or(Point::from((4, 44)), |(_, rect)| rect.loc);
            let App::File(entry) = &edit.app else {
                return None;
            };
            let name = (key == NameKey::Accept).then_some(edit.editor.text);
            match edit.operation.finish(name.as_deref()) {
                Ok(target) if !target.equal(&edit.operation.file) => {
                    let path = target.path()?;
                    let replacement = App::File(crate::system::desktop::Entry {
                        path,
                        directory: entry.directory,
                    });
                    if let Some(app) = self.files.iter_mut().find(|app| **app == edit.app) {
                        *app = replacement.clone();
                    }
                    self.shortcuts.retain(|shortcut| shortcut.app != edit.app);
                    self.selection.remove(&edit.app);
                    self.selection.insert(replacement.clone());
                    self.anchor = Some(replacement.clone());
                    return Some((edit.app, replacement, position));
                }
                Ok(_) => {}
                Err(error) => self.show_name_error(position, &error),
            }
            return None;
        }
        self.name_edit.as_mut()?.editor.key(key);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_name_is_wrapped_and_initial_caret_is_at_end() {
        let text = "Длинное название файла с пробелами и расширением.png";
        let mut editor = Editor::new(text.into());
        assert_eq!(editor.selected_text(), text);
        assert_eq!(editor.cursor(), text.len());
        assert!(editor.layout.line_count() > 2);
        assert_eq!(editor.layout.text(), text);
        let height = editor.height(900);
        assert!(height > 23);
        let image = editor
            .render(height, [[42, 30, 45], [243, 211, 228], [232, 136, 179]])
            .unwrap();
        assert_eq!(image.dimensions(), (WIDTH as u32, height as u32));
        assert_eq!(editor.scroll(height), 0);
        editor.key(NameKey::Move(Movement::Right, false));
        assert_eq!(editor.cursor(), text.len());
        assert!(editor.selected_text().is_empty());
        for _ in 0..5 {
            editor.key(NameKey::Move(Movement::Left, false));
        }
        assert!(editor.cursor() < text.len());
        editor.key(NameKey::Move(Movement::Start, false));
        assert_eq!(editor.cursor(), 0);
        editor.key(NameKey::Move(Movement::End, false));
        assert_eq!(editor.cursor(), text.len());
    }

    #[test]
    fn pointer_and_keyboard_share_wrapped_layout() {
        let mut editor = Editor::new("пример длинного имени с пробелами.txt".into());
        let height = editor.height(900);
        editor.key(NameKey::Move(Movement::Start, false));
        let first = editor.cursor();
        editor.key(NameKey::Move(Movement::Down, false));
        let second = editor.cursor();
        assert!(second > first);
        editor.key(NameKey::Move(Movement::Up, true));
        assert!(!editor.selected_text().is_empty());
        let caret = editor.caret_rect();
        let x = f64::from(caret.x()) / f64::from(SCALE) + f64::from(PADDING);
        let y = f64::from(caret.y() + caret.height() / 2) / f64::from(SCALE) + f64::from(PADDING);
        let expected = editor.cursor();
        editor.point(x, y, height, false);
        assert_eq!(editor.cursor(), expected);
        assert!(editor.selected_text().is_empty());
    }

    #[test]
    fn editing_preserves_unicode_graphemes_and_supports_words() {
        let mut editor = Editor::new("a e\u{301}🙂.txt".into());
        editor.key(NameKey::Move(Movement::Start, false));
        editor.key(NameKey::Move(Movement::WordRight, false));
        assert_eq!(editor.cursor(), 1);
        editor.key(NameKey::Move(Movement::End, false));
        editor.key(NameKey::Delete(true, true));
        assert_eq!(editor.text, "a e\u{301}🙂.");
        editor.key(NameKey::Delete(true, false));
        editor.key(NameKey::Delete(true, false));
        editor.key(NameKey::Delete(true, false));
        assert_eq!(editor.text, "a ");
        editor.key(NameKey::SelectAll);
        editor.insert("Обои.png");
        assert_eq!(editor.text, "Обои.png");
    }
}
