use std::{
    collections::{HashMap, VecDeque},
    error::Error,
    path::PathBuf,
    sync::{Arc, Weak},
};

use resvg::{tiny_skia, usvg};
use smithay::{
    backend::renderer::{
        element::{
            Kind,
            texture::{TextureBuffer, TextureRenderElement},
        },
        gles::{GlesRenderer, GlesTexture},
    },
    utils::{Logical, Physical, Point, Size},
};

use crate::shell::{
    scaled_texture_element,
    svg::{Color, color},
    svg_texture, upload,
};

use super::{
    App, CLOSE_RADIUS, CREATE_ROWS, Command, HEIGHT, Hit, Item, PREVIEW_HEIGHT, Rect, STEP,
    SUBMENU_ROW, State, context_icons,
};

type IconTexture = Arc<TextureBuffer<GlesTexture>>;

#[derive(PartialEq, Eq)]
enum NameOverlay {
    Edit { id: u64, revision: u64, height: i32 },
    Error(String),
}

#[derive(PartialEq, Eq)]
struct Tile {
    item: Item,
    icon: usize,
    app: Option<App>,
    running: bool,
    active: bool,
    minimized: bool,
}

struct DesktopTile {
    caption: TextureBuffer<GlesTexture>,
    icon: Option<IconTexture>,
    preview: Option<Arc<image::RgbaImage>>,
    style: uwu_preferences::DesktopLabelStyle,
}

#[derive(PartialEq, Eq)]
struct PreviewKey {
    edge: uwu_preferences::panels::Edge,
    width: i32,
    pointer: i32,
    hovered_close: Option<usize>,
    titles: Vec<String>,
}

pub struct Dock {
    icons: Vec<TextureBuffer<GlesTexture>>,
    icon_directory: Option<PathBuf>,
    bar_icons: HashMap<App, Option<IconTexture>>,
    artwork: HashMap<uwu_icons::Icon, Weak<TextureBuffer<GlesTexture>>>,
    recent_artwork: VecDeque<(uwu_icons::Icon, IconTexture)>,
    colors: [Color; 3],
    name_palette: [[u8; 3]; 3],
    options: usvg::Options<'static>,
    hover: TextureBuffer<GlesTexture>,
    status_plates: Vec<TextureBuffer<GlesTexture>>,
    status_dot: TextureBuffer<GlesTexture>,
    separator: TextureBuffer<GlesTexture>,
    background_radius: u8,
    insertion: TextureBuffer<GlesTexture>,
    insertion_vertical: TextureBuffer<GlesTexture>,
    desktop: HashMap<App, DesktopTile>,
    name_overlay: Option<(
        NameOverlay,
        uwu_preferences::DesktopLabelStyle,
        TextureBuffer<GlesTexture>,
    )>,
    drag_plate: TextureBuffer<GlesTexture>,
    selection_fill: TextureBuffer<GlesTexture>,
    selection_edge: TextureBuffer<GlesTexture>,
    drag_caption: Option<(App, DesktopTile)>,
    drop_plate: TextureBuffer<GlesTexture>,
    context: Option<ContextTextures>,
    submenu: Option<ContextTextures>,
    context_palette: uwu_preferences::ContextPalette,
    label_style: uwu_preferences::DesktopLabelStyle,
    key: Option<(u64, Size<i32, Logical>)>,
    desktop_key: Option<((u64, usize), Size<i32, Logical>)>,
    preview_state: Option<PreviewState>,
    bar: Option<(
        i32,
        uwu_preferences::panels::Edge,
        Vec<Tile>,
        TextureBuffer<GlesTexture>,
    )>,
    preview: Option<(PreviewKey, TextureBuffer<GlesTexture>)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ContextRow {
    y: i32,
    height: i32,
    label: &'static str,
    icon: Option<&'static str>,
    shortcut: Option<uwu_preferences::shortcuts::Command>,
    enabled: bool,
    arrow: bool,
}

struct ContextTextures {
    width: i32,
    height: i32,
    desktop: bool,
    shortcuts_revision: u64,
    rows: Vec<ContextRow>,
    menu: TextureBuffer<GlesTexture>,
    hover: TextureBuffer<GlesTexture>,
}

fn label(value: &str, max: usize, suffix: usize) -> String {
    let chars = value.chars().filter(|c| !c.is_control());
    if chars.clone().nth(max).is_none() {
        return crate::shell::svg::escape(chars);
    }
    let tail = chars.clone().rev().take(suffix).collect::<Vec<_>>();
    crate::shell::svg::escape(
        chars
            .take(max - suffix - 1)
            .chain(['…'])
            .chain(tail.into_iter().rev()),
    )
}

impl Dock {
    pub fn new(
        renderer: &mut GlesRenderer,
        icons: &[std::borrow::Cow<'static, str>],
        icon_directory: Option<PathBuf>,
        colors: [[u8; 3]; 3],
        context_palette: uwu_preferences::ContextPalette,
        label_style: uwu_preferences::DesktopLabelStyle,
        fonts: Arc<usvg::fontdb::Database>,
    ) -> Result<Self, Box<dyn Error>> {
        let options = usvg::Options {
            fontdb: fonts,
            ..Default::default()
        };
        let name_palette = colors;
        let colors = colors.map(color);
        let mut textures = Vec::with_capacity(icons.len());
        for icon in icons {
            let tree = usvg::Tree::from_str(icon, &options)?;
            let mut pixmap = tiny_skia::Pixmap::new(48, 48).ok_or("Dock icon allocation failed")?;
            resvg::render(
                &tree,
                tiny_skia::Transform::from_scale(
                    48. / tree.size().width(),
                    48. / tree.size().height(),
                ),
                &mut pixmap.as_mut(),
            );
            let image =
                image::RgbaImage::from_raw(48, 48, pixmap.take()).ok_or("Invalid dock icon")?;
            textures.push(upload(renderer, image)?);
        }
        let accent = &colors[2];
        let hover = Self::shape(renderer, &options, 60, 60, 16, accent, 0.26)?;
        let insertion = Self::shape(renderer, &options, 4, 56, 2, accent, 1.)?;
        let insertion_vertical = Self::shape(renderer, &options, 56, 4, 2, accent, 1.)?;
        let mut status_plates = Vec::with_capacity(4);
        for active in [false, true] {
            for minimized in [false, true] {
                let opacity = if active { 0.24 } else { 0.10 };
                let dash = if minimized { "4 3" } else { "none" };
                let svg = format!(
                    r#"<svg xmlns="http://www.w3.org/2000/svg" width="60" height="60"><rect x=".5" y=".5" width="59" height="59" rx="16" fill="{accent}" fill-opacity="{opacity}" stroke="{accent}" stroke-opacity=".38" stroke-dasharray="{dash}"/></svg>"#
                );
                status_plates.push(svg_texture(renderer, &options, 60, 60, &svg)?);
            }
        }
        let status_dot = Self::shape(renderer, &options, 4, 4, 2, accent, 1.)?;
        let separator = Self::shape(renderer, &options, 1, 1, 0, accent, 0.55)?;
        Ok(Self {
            icons: textures,
            icon_directory,
            bar_icons: HashMap::new(),
            artwork: HashMap::new(),
            recent_artwork: VecDeque::new(),
            hover,
            status_plates,
            status_dot,
            separator,
            background_radius: 24,
            insertion,
            insertion_vertical,
            drag_plate: Self::shape(renderer, &options, 58, 58, 14, &colors[0], 0.96)?,
            selection_fill: Self::shape(renderer, &options, 1, 1, 0, accent, 0.18)?,
            selection_edge: Self::shape(renderer, &options, 1, 1, 0, accent, 0.65)?,
            drop_plate: Self::shape(renderer, &options, 88, 72, 12, accent, 0.34)?,
            desktop: HashMap::new(),
            name_overlay: None,
            drag_caption: None,
            colors,
            name_palette,
            options,
            context: None,
            submenu: None,
            context_palette,
            label_style,
            key: None,
            desktop_key: None,
            preview_state: None,
            bar: None,
            preview: None,
        })
    }

    fn shape(
        renderer: &mut GlesRenderer,
        options: &usvg::Options<'_>,
        w: u32,
        h: u32,
        r: u32,
        fill: &str,
        alpha: f32,
    ) -> Result<TextureBuffer<GlesTexture>, Box<dyn Error>> {
        svg_texture(
            renderer,
            options,
            w,
            h,
            &format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}"><rect width="{w}" height="{h}" rx="{r}" fill="{fill}" opacity="{alpha}"/></svg>"#
            ),
        )
    }

    pub fn update(
        &mut self,
        renderer: &mut GlesRenderer,
        state: &State,
        size: Size<i32, Logical>,
        allow_preview: bool,
        background: impl Fn(Rect) -> [u8; 3],
    ) -> Result<(), Box<dyn Error>> {
        self.update_context(renderer, state, size)?;
        self.update_name_overlay(renderer, state, size)?;
        let desktop_key = (state.desktop_content(), size);
        let desktop_changed = self.desktop_key != Some(desktop_key);
        if desktop_changed {
            self.update_desktop(renderer, state, size, &background)?;
            self.desktop_key = Some(desktop_key);
        }
        let key = (state.bar_revision, size);
        let bar_changed = self.key != Some(key);
        if bar_changed {
            self.rebuild_bar(renderer, state, size)?;
            self.key = Some(key);
        }
        if desktop_changed || bar_changed {
            self.artwork.retain(|_, icon| icon.strong_count() > 0);
        }
        let hovered_close = match state.hovered {
            Some(Hit::PreviewClose(id)) => Some(id),
            _ => None,
        };
        let preview_state = (state.revision, size, allow_preview, hovered_close);
        if self.preview_state != Some(preview_state) {
            self.rebuild_preview(renderer, state, size, allow_preview)?;
            self.preview_state = Some(preview_state);
        }
        if let Some(drag) = state.drag.as_ref().filter(|drag| drag.moved) {
            if !self.desktop.contains_key(&drag.app)
                && self
                    .drag_caption
                    .as_ref()
                    .is_none_or(|(app, _)| app != &drag.app)
            {
                self.drag_caption = Some((
                    drag.app.clone(),
                    self.prepare_desktop_tile(
                        renderer,
                        &drag.app,
                        self.label_style,
                        state.desktop.desktop_preview(&drag.app),
                    )?,
                ));
            }
        } else {
            self.drag_caption = None;
        }
        Ok(())
    }

    pub(crate) fn invalidate_wallpaper(&mut self) {
        self.desktop_key = None;
        self.name_overlay = None;
        self.drag_caption = None;
    }

    fn update_name_overlay(
        &mut self,
        renderer: &mut GlesRenderer,
        state: &State,
        size: Size<i32, Logical>,
    ) -> Result<(), Box<dyn Error>> {
        let overlay = if state.desktop.unavailable {
            NameOverlay::Error("Рабочий стол временно недоступен".into())
        } else if let Some(edit) = &state.desktop.name_edit {
            let Some(rect) = state.desktop.name_editor_rect(size) else {
                self.name_overlay = None;
                return Ok(());
            };
            NameOverlay::Edit {
                id: edit.editor.id,
                revision: edit.editor.revision,
                height: rect.size.h,
            }
        } else if let Some((_, error)) = &state.desktop.name_error {
            NameOverlay::Error(error.clone())
        } else {
            self.name_overlay = None;
            return Ok(());
        };
        let style = self.label_style;
        if self
            .name_overlay
            .as_ref()
            .is_some_and(|(previous, old_style, _)| previous == &overlay && *old_style == style)
        {
            return Ok(());
        }
        let texture = match &overlay {
            NameOverlay::Edit { height, .. } => {
                let editor = &state.desktop.name_edit.as_ref().unwrap().editor;
                upload(renderer, editor.render(*height, self.name_palette)?)?
            }
            NameOverlay::Error(error) => {
                let [surface, ink, accent] = &self.colors;
                let text = label(error, 39, 0);
                let svg = format!(
                    r#"<svg xmlns="http://www.w3.org/2000/svg" width="310" height="23"><rect x="1" y="1" width="308" height="21" rx="5" fill="{surface}" stroke="{accent}"/><text x="8" y="15" font-family="Noto Sans, sans-serif" font-size="12" fill="{ink}">{text}</text></svg>"#
                );
                svg_texture(renderer, &self.options, 310, 23, &svg)?
            }
        };
        self.name_overlay = Some((overlay, style, texture));
        Ok(())
    }

    pub fn desktop_name_element(
        &self,
        state: &State,
        size: Size<i32, Logical>,
    ) -> Option<TextureRenderElement<GlesTexture>> {
        let (overlay, _, texture) = self.name_overlay.as_ref()?;
        let location = match overlay {
            NameOverlay::Edit { .. } => state.desktop.name_editor_rect(size)?.loc,
            NameOverlay::Error(_) if state.desktop.unavailable => (8, 52).into(),
            NameOverlay::Error(_) => {
                let (point, _) = state.desktop.name_error.as_ref()?;
                (
                    point.x.clamp(0, (size.w - 310).max(0)),
                    (point.y + 49).clamp(44, (size.h - 102).max(44)),
                )
                    .into()
            }
        };
        Some(Self::element(location, texture, None))
    }

    fn update_desktop(
        &mut self,
        renderer: &mut GlesRenderer,
        state: &State,
        size: Size<i32, Logical>,
        background: &impl Fn(Rect) -> [u8; 3],
    ) -> Result<(), Box<dyn Error>> {
        let visible: Vec<_> = state.desktop_items(size).collect();
        let visible_apps: std::collections::HashSet<_> =
            visible.iter().map(|(app, _)| *app).collect();
        self.desktop.retain(|app, _| visible_apps.contains(app));
        for (app, rect) in visible {
            let caption_rect = Rect::new(rect.loc + Point::from((0, 49)), (88, 23).into());
            let style = self.label_style.on_background(background(caption_rect));
            let preview = state.desktop.desktop_preview(app);
            if let Some(tile) = self.desktop.get(app)
                && tile.style == style
            {
                let same = match (&tile.preview, preview) {
                    (None, None) => true,
                    (Some(old), Some(new)) => Arc::ptr_eq(old, new),
                    _ => false,
                };
                if !same {
                    let icon = self.desktop_icon(renderer, app, preview)?;
                    let tile = self.desktop.get_mut(app).expect("existing desktop tile");
                    tile.icon = icon;
                    tile.preview = preview.cloned();
                }
                continue;
            }
            let texture = self.prepare_desktop_tile(renderer, app, style, preview)?;
            self.desktop.insert(app.clone(), texture);
        }
        Ok(())
    }

    fn prepare_desktop_tile(
        &mut self,
        renderer: &mut GlesRenderer,
        app: &App,
        style: uwu_preferences::DesktopLabelStyle,
        preview: Option<&Arc<image::RgbaImage>>,
    ) -> Result<DesktopTile, Box<dyn Error>> {
        Ok(DesktopTile {
            caption: self.caption(renderer, app, style)?,
            icon: self.desktop_icon(renderer, app, preview)?,
            preview: preview.cloned(),
            style,
        })
    }

    fn desktop_icon(
        &mut self,
        renderer: &mut GlesRenderer,
        app: &App,
        preview: Option<&Arc<image::RgbaImage>>,
    ) -> Result<Option<IconTexture>, Box<dyn Error>> {
        if let Some(image) = preview {
            return Ok(Some(Arc::new(crate::shell::upload_ref(renderer, image)?)));
        }
        self.render_icon(renderer, app)
    }

    fn render_icon(
        &mut self,
        renderer: &mut GlesRenderer,
        app: &App,
    ) -> Result<Option<IconTexture>, Box<dyn Error>> {
        let artwork = app.artwork();
        if let Some(texture) = self.artwork.get(&artwork).and_then(Weak::upgrade) {
            self.remember_artwork(artwork, texture.clone());
            return Ok(Some(texture));
        }
        let Some(icon) = artwork.render(self.icon_directory.as_deref(), 48) else {
            return Ok(None);
        };
        let mut canvas = image::RgbaImage::new(48, 48);
        let x = (48 - icon.width()) / 2;
        let y = (48 - icon.height()) / 2;
        image::GenericImage::copy_from(&mut canvas, &icon, x, y)?;
        let texture = Arc::new(upload(renderer, canvas)?);
        self.artwork
            .insert(artwork.clone(), Arc::downgrade(&texture));
        self.remember_artwork(artwork, texture.clone());
        tracing::trace!(target: "uwu_session::dock", "icon rasterized and uploaded");
        Ok(Some(texture))
    }

    fn remember_artwork(&mut self, artwork: uwu_icons::Icon, texture: IconTexture) {
        // Bound additional 48x48 RGBA pixel storage to 1.125 MiB.
        const LIMIT: usize = 128;
        if let Some(index) = self
            .recent_artwork
            .iter()
            .position(|(key, _)| key == &artwork)
        {
            self.recent_artwork.remove(index);
        }
        self.recent_artwork.push_back((artwork, texture));
        if self.recent_artwork.len() > LIMIT {
            self.recent_artwork.pop_front();
        }
    }

    fn caption(
        &self,
        renderer: &mut GlesRenderer,
        app: &App,
        style: uwu_preferences::DesktopLabelStyle,
    ) -> Result<TextureBuffer<GlesTexture>, Box<dyn Error>> {
        let editable = matches!(app, App::File(_));
        let applications = crate::system::applications::catalog();
        let name = label(app.label(&applications), 12, if editable { 0 } else { 5 })
            .replace(' ', "&#160;");
        let (x, font, font_size, anchor) = (44, "Noto Sans, sans-serif", 12., "middle");
        let text_color = color(style.text);
        let shadow = color(style.shadow);
        let shadow_width = style.shadow_width;
        svg_texture(
            renderer,
            &self.options,
            88,
            23,
            &format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="88" height="23"><text x="{x}" y="15" font-family="{font}" font-size="{font_size}" text-anchor="{anchor}" fill="{text_color}" stroke="{shadow}" stroke-width="{shadow_width}" stroke-linejoin="round" paint-order="stroke fill" font-weight="500">{name}</text></svg>"#
            ),
        )
    }

    fn update_context(
        &mut self,
        renderer: &mut GlesRenderer,
        state: &State,
        size: Size<i32, Logical>,
    ) -> Result<(), Box<dyn Error>> {
        let Some((context, rect)) = state.context.as_ref().zip(state.context_rect(size)) else {
            return Ok(());
        };
        let background = matches!(context.commands.first(), Some(Command::CreateMenu));
        let row = |(y, height, command): (i32, i32, &Command), shortcuts: bool| ContextRow {
            y,
            height,
            label: command.label(),
            icon: command.icon(),
            shortcut: if shortcuts { command.shortcut() } else { None },
            enabled: state.row_enabled(command),
            arrow: matches!(command, Command::CreateMenu),
        };
        Self::update_context_texture(
            renderer,
            &self.options,
            self.context_palette,
            &mut self.context,
            (rect, context.desktop()),
            (&state.system_bindings, state.system_bindings_revision),
            context
                .rows(size)
                .map(|entry| row(entry, context.desktop() && !background)),
        )?;
        if let Some(rect) = state.submenu_rect(size) {
            Self::update_context_texture(
                renderer,
                &self.options,
                self.context_palette,
                &mut self.submenu,
                (rect, true),
                (&state.system_bindings, state.system_bindings_revision),
                CREATE_ROWS
                    .iter()
                    .enumerate()
                    .map(|(index, command)| row((8 + index as i32 * 44, 44, command), false)),
            )?;
        }
        Ok(())
    }

    fn update_context_texture(
        renderer: &mut GlesRenderer,
        options: &usvg::Options,
        palette: uwu_preferences::ContextPalette,
        cache: &mut Option<ContextTextures>,
        (rect, desktop): (Rect, bool),
        keyboard: (&[uwu_preferences::shortcuts::Binding], u64),
        rows: impl Iterator<Item = ContextRow> + Clone,
    ) -> Result<(), Box<dyn Error>> {
        use std::fmt::Write;
        let (w, h) = (rect.size.w, rect.size.h);
        if cache.as_ref().is_some_and(|cached| {
            cached.width == w
                && cached.height == h
                && cached.desktop == desktop
                && cached.shortcuts_revision == keyboard.1
                && rows.clone().eq(cached.rows.iter().copied())
        }) {
            return Ok(());
        }
        let rows: Vec<_> = rows.collect();
        let [surface, row_fill, ink, muted, disabled, divider, hover] = [
            palette.surface,
            palette.row,
            palette.text,
            palette.muted,
            palette.disabled,
            palette.divider,
            palette.hover,
        ]
        .map(color);
        let inset = if desktop { 8 } else { 6 };
        let mut svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}"><defs><clipPath id="menu"><rect width="{w}" height="{h}" rx="16"/></clipPath></defs><rect width="{w}" height="{h}" rx="16" fill="{surface}"/><g clip-path="url(#menu)" font-family="Noto Sans, sans-serif" font-size="13">"#,
        );
        for row in &rows {
            let ContextRow {
                y,
                height,
                label,
                icon,
                shortcut,
                enabled,
                arrow,
            } = *row;
            let shortcut = shortcut
                .map(|command| uwu_preferences::shortcuts::label(keyboard.0, command))
                .unwrap_or_default();
            let center = y + height / 2;
            if label.is_empty() {
                write!(
                    svg,
                    r#"<rect x="12" y="{center}" width="{}" height="1" fill="{divider}"/>"#,
                    w - 24
                )?;
                continue;
            }
            let foreground = if enabled { &ink } else { &disabled };
            if desktop {
                write!(
                    svg,
                    r#"<rect x="{inset}" y="{y}" width="{}" height="{height}" rx="9" fill="{row_fill}"/>"#,
                    w - inset * 2
                )?;
            }
            if let Some(path) = icon {
                write!(
                    svg,
                    r#"<path transform="translate(22 {})" d="{path}" fill="none" stroke="{foreground}" stroke-width="1.55" stroke-linecap="round" stroke-linejoin="round"/>"#,
                    center - 6
                )?;
            }
            if arrow {
                let path = context_icons::ARROW;
                write!(
                    svg,
                    r#"<path transform="translate({} {})" d="{path}" fill="none" stroke="{foreground}" stroke-width="1.55" stroke-linecap="round"/>"#,
                    w - 30,
                    center - 4
                )?;
            }
            let x = if icon.is_some() {
                44
            } else if desktop {
                24
            } else {
                16
            };
            write!(
                svg,
                r#"<text x="{x}" y="{}" fill="{foreground}" font-weight="600">{label}</text>"#,
                center + 5
            )?;
            if !shortcut.is_empty() && w >= 266 {
                let tint = if enabled { &muted } else { &disabled };
                write!(
                    svg,
                    r#"<text x="{}" y="{}" text-anchor="end" font-size="11" fill="{tint}">{shortcut}</text>"#,
                    w - 18,
                    center + 4
                )?;
            }
        }
        svg.push_str("</g></svg>");
        *cache = Some(ContextTextures {
            shortcuts_revision: keyboard.1,
            width: w,
            height: h,
            desktop,
            menu: svg_texture(renderer, options, w as u32, h as u32, &svg)?,
            hover: Self::shape(
                renderer,
                options,
                (w - inset * 2) as u32,
                rows.iter()
                    .find(|row| !row.label.is_empty())
                    .map_or(36, |row| row.height) as u32,
                9,
                &hover,
                if desktop { 0.60 } else { 0.45 },
            )?,
            rows,
        });
        Ok(())
    }

    pub fn desktop_elements(
        &self,
        state: &State,
        size: Size<i32, Physical>,
    ) -> impl Iterator<Item = TextureRenderElement<GlesTexture>> {
        state
            .desktop_items((size.w, size.h).into())
            .rev()
            .filter_map(move |(app, rect)| {
                let caption = self.desktop.get(app)?;
                let opacity = state
                    .drag
                    .as_ref()
                    .filter(|drag| {
                        drag.moved
                            && drag.from_desktop
                            && (&drag.app == app
                                || (!drag.group.is_empty()
                                    && state.desktop.selection.contains(app)))
                    })
                    .map(|_| 0.35);
                let selected = opacity.is_none() && state.desktop.selection.contains(app);
                let mut tile = self.desktop_tile(app, rect.loc, caption, opacity, selected);
                if state
                    .desktop
                    .name_edit
                    .as_ref()
                    .is_some_and(|edit| &edit.app == app)
                {
                    tile[1] = None;
                }
                Some(tile.into_iter().flatten())
            })
            .flatten()
    }

    pub fn desktop_band_elements(
        &self,
        state: &State,
    ) -> impl Iterator<Item = TextureRenderElement<GlesTexture>> {
        state
            .desktop
            .band
            .as_ref()
            .and_then(|band| band.rect)
            .into_iter()
            .flat_map(|rect| {
                let x = rect.loc.x;
                let y = rect.loc.y;
                let w = rect.size.w;
                let h = rect.size.h;
                [
                    (x, y, w, 1, &self.selection_edge),
                    (x, y + h - 1, w, 1, &self.selection_edge),
                    (x, y, 1, h, &self.selection_edge),
                    (x + w - 1, y, 1, h, &self.selection_edge),
                    (x, y, w, h, &self.selection_fill),
                ]
                .into_iter()
                .map(|(x, y, w, h, texture)| {
                    scaled_texture_element(
                        (f64::from(x), f64::from(y)).into(),
                        texture,
                        None,
                        (1, 1).into(),
                        (w, h).into(),
                    )
                })
            })
    }

    fn desktop_tile(
        &self,
        app: &App,
        location: Point<i32, Logical>,
        tile: &DesktopTile,
        opacity: Option<f32>,
        selected: bool,
    ) -> [Option<TextureRenderElement<GlesTexture>>; 3] {
        [
            Some(Self::element(
                location + Point::from((20, 0)),
                tile.icon.as_deref().unwrap_or(&self.icons[app.icon()]),
                opacity,
            )),
            Some(Self::element(
                location + Point::from((0, 49)),
                &tile.caption,
                opacity,
            )),
            selected.then(|| Self::element(location, &self.drop_plate, None)),
        ]
    }

    pub fn desktop_drag_icon(
        &self,
        app: &App,
        pointer: Point<i32, Logical>,
    ) -> TextureRenderElement<GlesTexture> {
        let icon = self
            .desktop
            .get(app)
            .and_then(|tile| tile.icon.as_deref())
            .unwrap_or(&self.icons[app.icon()]);
        Self::element(pointer - Point::from((24, 24)), icon, None)
    }

    pub fn drag_elements(
        &self,
        state: &State,
    ) -> impl Iterator<Item = TextureRenderElement<GlesTexture>> {
        let Some(drag) = state.drag.as_ref().filter(|drag| drag.moved) else {
            return Vec::new().into_iter();
        };
        let caption = self.desktop.get(&drag.app).or_else(|| {
            self.drag_caption
                .as_ref()
                .filter(|(app, _)| app == &drag.app)
                .map(|(_, texture)| texture)
        });
        if let Some(target) = drag.desktop_target {
            if let Some(source) = drag.source_rect {
                let delta = target.loc - source.loc;
                return drag
                    .group
                    .iter()
                    .filter_map(|(app, rect)| {
                        self.desktop.get(app).map(|caption| {
                            self.desktop_tile(app, rect.loc + delta, caption, None, true)
                        })
                    })
                    .flatten()
                    .flatten()
                    .collect::<Vec<_>>()
                    .into_iter();
            }
            if let Some(caption) = caption {
                return self
                    .desktop_tile(&drag.app, target.loc, caption, None, true)
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .into_iter();
            }
        }
        let icon = caption
            .and_then(|tile| tile.icon.as_deref())
            .or_else(|| self.bar_icons.get(&drag.app).and_then(Option::as_deref))
            .unwrap_or(&self.icons[drag.app.icon()]);
        let mut elements = vec![
            Self::element(drag.position - Point::from((24, 24)), icon, None),
            Self::element(
                drag.position - Point::from((29, 29)),
                &self.drag_plate,
                None,
            ),
        ];
        if let Some(rect) = drag.folder_target {
            elements.push(Self::element(rect.loc, &self.drop_plate, None));
        }
        elements.into_iter()
    }

    fn element(
        loc: Point<i32, Logical>,
        texture: &TextureBuffer<GlesTexture>,
        alpha: Option<f32>,
    ) -> TextureRenderElement<GlesTexture> {
        TextureRenderElement::from_texture_buffer(
            loc.to_f64().to_physical(1.),
            texture,
            alpha,
            None,
            None,
            Kind::Unspecified,
        )
    }

    fn rebuild_bar(
        &mut self,
        renderer: &mut GlesRenderer,
        state: &State,
        size: Size<i32, Logical>,
    ) -> Result<(), Box<dyn Error>> {
        let bar = state.raw_bar(size);
        let w = if bar.rect.size.is_empty() {
            0
        } else {
            bar.count as i32 * STEP + 14
        };
        let edge = bar.placement.dock_edge();
        let (width, height) = if edge.vertical() {
            (HEIGHT, w)
        } else {
            (w, HEIGHT)
        };
        if w <= 0 {
            self.bar = None;
            self.bar_icons.clear();
            self.preview = None;
            return Ok(());
        }
        let tiles: Vec<_> = state
            .bar_items(bar)
            .map(|item| {
                let (icon, running, active, minimized) = match &item {
                    Item::Menu => (0, false, false, false),
                    Item::Trash => (4, false, false, false),
                    Item::Pin(app) | Item::Group(app) => {
                        let mut windows = state.preview_tasks(&item).peekable();
                        let running = windows.peek().is_some();
                        let active = state
                            .active
                            .and_then(|id| state.task(id))
                            .is_some_and(|task| task.app.as_ref() == Some(app));
                        let minimized = running && windows.all(|task| task.minimized);
                        (app.icon(), running, active, minimized)
                    }
                    Item::Window(id) => {
                        let task = state.task(*id).expect("visible dock task");
                        (
                            task.app.as_ref().map_or(0, App::icon),
                            true,
                            state.active == Some(*id),
                            task.minimized,
                        )
                    }
                };
                Tile {
                    app: match &item {
                        Item::Pin(app) | Item::Group(app) => Some(app.clone()),
                        Item::Window(id) => state.task(*id).and_then(|task| task.app.clone()),
                        _ => None,
                    },
                    item,
                    icon,
                    running,
                    active,
                    minimized,
                }
            })
            .collect();
        self.bar_icons
            .retain(|app, _| tiles.iter().any(|tile| tile.app.as_ref() == Some(app)));
        for app in tiles.iter().filter_map(|tile| tile.app.as_ref()) {
            if !self.bar_icons.contains_key(app) {
                let icon = self.render_icon(renderer, app)?;
                self.bar_icons.insert(app.clone(), icon);
            }
        }
        let radius = state.behavior.corner_radius;
        let surface = &self.colors[0];
        if self.background_radius != radius
            || self
                .bar
                .as_ref()
                .is_none_or(|(length, old_edge, _, _)| *length != w || *old_edge != edge)
        {
            let texture = Self::shape(
                renderer,
                &self.options,
                width as u32,
                height as u32,
                u32::from(radius),
                surface,
                1.,
            )?;
            self.background_radius = radius;
            self.bar = Some((w, edge, tiles, texture));
            tracing::trace!(target: "uwu_session::dock", "bar background rebuilt");
        } else if let Some((_, _, previous, _)) = &mut self.bar {
            *previous = tiles;
        }
        Ok(())
    }

    fn rebuild_preview(
        &mut self,
        renderer: &mut GlesRenderer,
        state: &State,
        size: Size<i32, Logical>,
        allow_preview: bool,
    ) -> Result<(), Box<dyn Error>> {
        use std::fmt::Write;
        let bar = state.bar(size);
        let Some(preview) = (allow_preview && !bar.rect.size.is_empty())
            .then(|| state.preview(size, bar))
            .flatten()
        else {
            self.preview = None;
            return Ok(());
        };
        let applications = crate::system::applications::catalog();
        let [surface, ink, _] = &self.colors;
        let w = preview.rect.size.w;
        use uwu_preferences::panels::Edge;
        let edge = preview.edge;
        let pointer = if edge.vertical() {
            (preview.center - preview.rect.loc.y).clamp(22, PREVIEW_HEIGHT - 22)
        } else {
            (preview.center - preview.rect.loc.x).clamp(22, w - 22)
        };
        let hovered_close = match state.hovered {
            Some(Hit::PreviewClose(id)) => {
                preview.ids.iter().position(|&candidate| candidate == id)
            }
            _ => None,
        };
        let key = PreviewKey {
            edge,
            width: w,
            pointer,
            hovered_close,
            titles: preview
                .ids
                .iter()
                .map(|id| {
                    label(
                        state
                            .task(*id)
                            .map_or("Окно", |task| task.caption(&applications)),
                        19,
                        5,
                    )
                })
                .collect(),
        };
        if self
            .preview
            .as_ref()
            .is_none_or(|(old_key, _)| old_key != &key)
        {
            let (width, h) = if edge.vertical() {
                (w + 9, PREVIEW_HEIGHT)
            } else {
                (w, PREVIEW_HEIGHT + 9)
            };
            let body_x = if edge == Edge::Left { 9 } else { 0 };
            let body_y = if edge == Edge::Top { 9 } else { 0 };
            let arrow = pointer - 7;
            let mut svg =
                format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{h}">"#);
            write!(
                svg,
                r#"<rect x="{body_x}" y="{body_y}" width="{w}" height="{PREVIEW_HEIGHT}" rx="22" fill="{surface}"/>"#
            )?;
            let path = match edge {
                Edge::Left => format!("M9 {arrow} v14 l-9 -7 z"),
                Edge::Right => format!("M{w} {arrow} v14 l9 -7 z"),
                Edge::Top => format!("M{arrow} 9 h14 l-7 -9 z"),
                Edge::Bottom => format!("M{arrow} {PREVIEW_HEIGHT} h14 l-7 9 z"),
            };
            write!(
                svg,
                r#"<path d="{path}" fill="{surface}"/><g transform="translate({body_x} {body_y})">"#
            )?;
            for (index, title) in key.titles.iter().enumerate() {
                let center = preview.close_center(index) - preview.rect.loc;
                let (x, y) = (center.x, center.y);
                let fill = if hovered_close == Some(index) {
                    "#f8b8cb"
                } else {
                    "#ffd6e2"
                };
                let card_x = preview.card(index).loc.x - preview.rect.loc.x;
                write!(
                    svg,
                    r##"<svg x="{card_x}" y="10" width="160" height="24" overflow="hidden"><text x="0" y="16" fill="{ink}" font-family="Noto Sans, sans-serif" font-size="12">{title}</text></svg><circle cx="{x}" cy="{y}" r="{CLOSE_RADIUS}" fill="{fill}"/><path d="M{} {} l8 8 m0 -8 l-8 8" stroke="#642c38" stroke-width="1.7" stroke-linecap="round"/>"##,
                    x - 4,
                    y - 4,
                )?;
            }
            svg.push_str("</g></svg>");
            self.preview = Some((
                key,
                svg_texture(renderer, &self.options, width as u32, h as u32, &svg)?,
            ));
        }
        Ok(())
    }

    pub fn context_elements(
        &self,
        state: &State,
        size: Size<i32, Physical>,
    ) -> Vec<TextureRenderElement<GlesTexture>> {
        let size = (size.w, size.h).into();
        let mut elements = Vec::new();
        let hovered = state.focused_context().or(match state.hovered {
            Some(Hit::Context(row)) => Some(row),
            _ => None,
        });
        for (cache, rect, offset) in [
            (&self.submenu, state.submenu_rect(size), SUBMENU_ROW),
            (&self.context, state.context_rect(size), 0),
        ] {
            if let Some((cached, rect)) = cache.as_ref().zip(rect) {
                if let Some(row) = hovered
                    .and_then(|row| row.checked_sub(offset))
                    .and_then(|row| cached.rows.get(row))
                {
                    elements.push(Self::element(
                        rect.loc + Point::from((if cached.desktop { 8 } else { 6 }, row.y)),
                        &cached.hover,
                        None,
                    ));
                }
                elements.push(Self::element(rect.loc, &cached.menu, None));
            }
        }
        elements
    }

    pub fn elements(
        &self,
        state: &State,
        size: Size<i32, Physical>,
    ) -> Vec<TextureRenderElement<GlesTexture>> {
        let size = (size.w, size.h).into();
        let bar = state.bar(size);
        let mut elements = Vec::new();
        let mut push = |loc: Point<i32, Logical>,
                        texture,
                        scaling: Option<(Size<i32, Logical>, Size<i32, Logical>)>,
                        alpha| {
            elements.push(match scaling {
                Some((source, destination)) => scaled_texture_element(
                    loc.to_f64().to_physical(1.),
                    texture,
                    alpha,
                    source,
                    destination,
                ),
                None => Self::element(loc, texture, alpha),
            });
        };
        if let Some((_, texture)) = &self.preview
            && let Some(preview) = state.preview(size, bar)
        {
            let origin = preview.rect.loc
                - Point::from((
                    if preview.edge == uwu_preferences::panels::Edge::Left {
                        9
                    } else {
                        0
                    },
                    if preview.edge == uwu_preferences::panels::Edge::Top {
                        9
                    } else {
                        0
                    },
                ));
            push(origin, texture, None, None);
        }
        if let Some((source_length, edge, tiles, texture)) = &self.bar
            && !bar.rect.size.is_empty()
        {
            let p = bar.placement;
            let slot = state.drag.as_ref().and_then(|drag| drag.slot);
            let index = slot.unwrap_or_default() as i32 + 1 - bar.offset as i32;
            let along = (5 + index * STEP).clamp(0, (*source_length - 4).max(0));
            let (source, destination, insertion) = if bar.vertical() {
                (
                    (56, 4),
                    (p.scale_x(56), p.scale_y(4)),
                    &self.insertion_vertical,
                )
            } else {
                ((4, 56), (p.scale_x(4), p.scale_y(56)), &self.insertion)
            };
            push(
                bar.point(along, 12),
                insertion,
                Some((source.into(), destination.into())),
                Some(if slot.is_some() { 1. } else { 0. }),
            );
            let mut highlighted = None;
            for (index, tile) in tiles.iter().enumerate() {
                let loc = bar.tile(index).loc;
                let (factor, lift) = state.icon_effects(index, &tile.item);
                let icon_rect = bar.icon_rect(index, factor, lift, size);
                push(
                    icon_rect.loc,
                    tile.app
                        .as_ref()
                        .and_then(|app| self.bar_icons.get(app))
                        .and_then(Option::as_deref)
                        .unwrap_or(&self.icons[tile.icon]),
                    Some(((48, 48).into(), icon_rect.size)),
                    state
                        .drag
                        .as_ref()
                        .filter(|drag| {
                            drag.moved
                                && drag.from_pin
                                && matches!(&tile.item, Item::Pin(app) if app == &drag.app)
                        })
                        .map(|_| 0.35),
                );
                if matches!(&state.hovered, Some(Hit::Item(item)) if item == &tile.item) {
                    highlighted = Some(loc);
                }
            }
            // Keep the layer present so an opacity change does not move the wallpaper in the damage tracker.
            push(
                highlighted.unwrap_or_else(|| bar.tile(0).loc),
                &self.hover,
                Some(((60, 60).into(), (p.scale_x(60), p.scale_y(60)).into())),
                Some(if highlighted.is_some() { 1. } else { 0. }),
            );
            if state.behavior.show_indicators {
                for (index, tile) in tiles.iter().enumerate().filter(|(_, tile)| tile.running) {
                    let rect = bar.tile(index);
                    let status = usize::from(tile.active) * 2 + usize::from(tile.minimized);
                    push(
                        rect.loc,
                        &self.status_plates[status],
                        Some(((60, 60).into(), rect.size)),
                        None,
                    );
                    let center = 12 + index as i32 * STEP + 30;
                    let across = match edge {
                        uwu_preferences::panels::Edge::Left
                        | uwu_preferences::panels::Edge::Top => 6,
                        _ => 74,
                    };
                    let dot_size = p.scale_x(4).max(1);
                    push(
                        bar.point(center - 2, across - 2),
                        &self.status_dot,
                        Some(((4, 4).into(), (dot_size, dot_size).into())),
                        None,
                    );
                }
            }
            if state.behavior.show_separator {
                for (index, pair) in tiles.windows(2).enumerate() {
                    if matches!(&pair[0].item, Item::Pin(_))
                        && matches!(&pair[1].item, Item::Group(_) | Item::Window(_))
                    {
                        let along = 12 + (index as i32 + 1) * STEP - 5;
                        let thin = p.scale_x(1).max(1);
                        let long = p.scale_x(38).max(1);
                        let extent = if bar.vertical() {
                            (long, thin)
                        } else {
                            (thin, long)
                        };
                        push(
                            bar.point(along, 21),
                            &self.separator,
                            Some(((1, 1).into(), extent.into())),
                            None,
                        );
                    }
                }
            }
            let source = if edge.vertical() {
                (HEIGHT, *source_length)
            } else {
                (*source_length, HEIGHT)
            };
            push(
                bar.rect.loc,
                texture,
                Some((source.into(), bar.rect.size)),
                Some(f32::from(state.behavior.background_opacity) / 100.0),
            );
        }
        elements
    }

    pub fn thumbnails(&self, state: &State, size: Size<i32, Logical>) -> Vec<(u64, Rect)> {
        if self.preview.is_none() {
            return Vec::new();
        }
        let Some(preview) = state.preview(size, state.bar(size)) else {
            return Vec::new();
        };
        preview
            .ids
            .iter()
            .enumerate()
            .map(|(index, id)| {
                (
                    *id,
                    Rect::new(
                        preview.card(index).loc + Point::from((0, 26)),
                        (192, 104).into(),
                    ),
                )
            })
            .collect()
    }
}

type PreviewState = (u64, Size<i32, Logical>, bool, Option<u64>);
