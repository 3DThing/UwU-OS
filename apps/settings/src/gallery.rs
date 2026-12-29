//! Appearance libraries share one responsive grid with the bundled choices.
use super::{
    App, Hit, Model,
    design::{Id, Rect, Result},
    scene::Scene,
    system,
};
use crate::themes;
use gtk::{cairo, gdk_pixbuf::Pixbuf, gio, glib, prelude::*};
use std::{
    fs, io,
    path::{Path, PathBuf},
    rc::Rc,
};
use uwu_preferences::{Preferences, cursors};
pub const THEMES: Id = 2806;
pub const WALLS: Id = 2958;
pub const SETS: Id = 3061;
#[path = "browser.rs"]
pub(crate) mod browser;
const FIRST: Id = 4_200_000_000;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Theme,
    Wallpaper,
    Icons,
    Cursor,
}
#[derive(Clone)]
enum Action {
    Add(Kind),
    Undo,
    Theme(PathBuf),
    Wallpaper(PathBuf),
    Icons(String),
    Cursor(Option<PathBuf>),
}
enum Preview {
    Palette([[u8; 3]; 12]),
    Image(Pixbuf),
    Icons(Vec<Pixbuf>),
    Button,
}
struct Tile {
    label: String,
    action: Action,
    preview: Preview,
    rect: Rect,
    selected: bool,
}
#[derive(Default)]
pub struct Gallery {
    page: Id,
    tiles: Vec<Tile>,
    headings: Vec<(String, Rect)>,
    pub height: i32,
}

fn name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}
fn theme_dir() -> io::Result<PathBuf> {
    Ok(uwu_preferences::path()?
        .parent()
        .ok_or_else(|| io::Error::other("Нет каталога настроек"))?
        .join("themes"))
}
fn entries(dir: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    paths.sort();
    paths
}
pub(crate) fn icon_settings() -> Option<gio::Settings> {
    let schema =
        gio::SettingsSchemaSource::default()?.lookup("org.gnome.desktop.interface", true)?;
    Some(gio::Settings::new_full(
        &schema,
        gio::SettingsBackend::NONE,
        None,
    ))
}
fn cursor_preview(path: &Path) -> Option<Pixbuf> {
    let path = ["left_ptr", "default"]
        .into_iter()
        .map(|n| path.join("cursors").join(n))
        .find(|p| p.is_file())?;
    if path.metadata().ok()?.len() > 16 * 1024 * 1024 {
        return None;
    }
    let mut img = cursors::parse(&fs::read(path).ok()?)
        .ok()?
        .into_iter()
        .min_by_key(|i| i.width.abs_diff(48))?;
    for p in img.pixels_rgba.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
    }
    Some(Pixbuf::from_bytes(
        &glib::Bytes::from_owned(img.pixels_rgba),
        gtk::gdk_pixbuf::Colorspace::Rgb,
        true,
        8,
        img.width as i32,
        img.height as i32,
        img.width as i32 * 4,
    ))
}
fn icon_set(path: &Path) -> bool {
    fs::read_to_string(path.join("index.theme")).is_ok_and(|s| {
        s.lines()
            .any(|l| l.starts_with("Directories=") && l.len() > 12)
    })
}
pub(crate) fn standard_set(label: &str) -> bool {
    matches!(
        label,
        "DarkBluePie"
            | "BluePie"
            | "PinkPie"
            | "Colloid-Pastel-cursors-light"
            | "Colloid-Pastel-cursors-dark"
    )
}
fn icon_paths() -> Vec<PathBuf> {
    let roots = [
        glib::user_data_dir().join("icons"),
        glib::home_dir().join(".icons"),
        PathBuf::from("/usr/share/icons"),
    ];
    let mut seen = std::collections::HashSet::new();
    roots
        .iter()
        .flat_map(|p| entries(p))
        .filter(|p| {
            p.is_dir()
                && (if p.starts_with("/usr/share/icons") {
                    standard_set(&name(p))
                } else {
                    name(p) != cursors::BUILTIN
                })
                && seen.insert(name(p))
        })
        .collect()
}
fn same(a: &Path, b: &Path) -> bool {
    a == b
        || a.canonicalize()
            .is_ok_and(|p| p == b || b.canonicalize().is_ok_and(|q| q == p))
}
impl Gallery {
    fn push(&mut self, label: impl Into<String>, action: Action, preview: Preview) {
        self.tiles.push(Tile {
            label: label.into(),
            action,
            preview,
            rect: Rect::default(),
            selected: false,
        });
    }
    fn section(&mut self, label: &str, kind: Kind) {
        self.headings.push((label.into(), Rect::default()));
        self.push("+ Добавить", Action::Add(kind), Preview::Button);
    }
    pub fn load(page: Id, root: &Path) -> Self {
        if !matches!(page, THEMES | WALLS | SETS) {
            return Self::default();
        }
        let mut g = Self {
            page,
            ..Self::default()
        };
        let prefs = Preferences::load().unwrap_or_default();
        match page {
            THEMES => {
                g.section("Темы оформления", Kind::Theme);
                let base = root.join("theme.json");
                let mut paths = vec![base.clone()];
                paths.extend(entries(&root.join("Themes")));
                if let Ok(dir) = theme_dir() {
                    paths.extend(entries(&dir));
                }
                paths.extend(entries(&glib::user_data_dir().join("uwu-os/themes")));
                paths.extend(themes::installed());
                if themes::can_undo() {
                    g.push("Отменить смену темы", Action::Undo, Preview::Button);
                }
                if let Some(path) = prefs.theme.as_deref().map(themes::selected) {
                    if let Ok(relative) = path.strip_prefix("/usr/share/uwu-os/Design/PinkPie")
                        && let Some(slot) = paths.iter_mut().find(|p| **p == root.join(relative))
                    {
                        *slot = path;
                    } else {
                        paths.push(path);
                    }
                }
                let mut seen = std::collections::HashSet::new();
                for (index, mut path) in paths.into_iter().enumerate() {
                    if path.is_dir() {
                        path = path.join("theme.json");
                    }
                    if path.extension().is_none_or(|x| x != "json") {
                        continue;
                    }
                    let Ok(path) = path.canonicalize() else {
                        continue;
                    };
                    if !seen.insert(path.clone()) {
                        continue;
                    }
                    if let Ok(t) = themes::preview(&path) {
                        let title = t.name.clone().unwrap_or_else(|| {
                            if index == 0 {
                                "PinkPie".into()
                            } else {
                                path.file_stem()
                                    .unwrap_or_default()
                                    .to_string_lossy()
                                    .into_owned()
                            }
                        });
                        let mode = if t.scheme() == uwu_preferences::Scheme::Dark {
                            "Тёмная"
                        } else {
                            "Светлая"
                        };
                        let title = if themes::is_package(&path) {
                            format!("{title} · {mode} · {:.6}", name(path.parent().unwrap()))
                        } else {
                            format!("{title} · {mode}")
                        };
                        g.push(title, Action::Theme(path), Preview::Palette(t.ui_roles()));
                    }
                }
            }
            WALLS => {
                g.section("Обои рабочего стола", Kind::Wallpaper);
                let mut paths = entries(&root.join("WallPaper"));
                paths.extend(system::wallpapers());
                for package in themes::installed() {
                    paths.extend(
                        entries(&package.with_file_name("wallpapers"))
                            .into_iter()
                            .filter(|p| p.is_file()),
                    );
                }
                if let Some(p) = prefs.wallpaper.clone()
                    && !paths.iter().any(|q| same(q, &p))
                    && !g.tiles.iter().any(|t| t.matches(&prefs, "", root, None))
                {
                    paths.push(p);
                }
                for p in paths {
                    if let Ok(image) = Pixbuf::from_file_at_scale(&p, 340, 190, true) {
                        let stem = p.file_stem().unwrap_or_default().to_string_lossy();
                        let title = stem
                            .rsplit_once('-')
                            .filter(|(_, hash)| {
                                hash.len() == 16 && hash.chars().all(|c| c.is_ascii_hexdigit())
                            })
                            .map_or(stem.as_ref(), |(label, _)| label)
                            .to_owned();
                        let title = match title.as_str() {
                            "pinkpie-nya-cel-centered" => "PinkPie",
                            "Shadowpink" => "ShadowPink",
                            "DarkBlue" => "DarkOcean",
                            "whitblue-v2" => "BlueSea",
                            _ => &title,
                        }
                        .to_owned();
                        g.push(title, Action::Wallpaper(p), Preview::Image(image));
                    }
                }
            }
            SETS => {
                let paths = icon_paths();
                g.section("Значки приложений", Kind::Icons);
                for p in &paths {
                    let label = name(p);
                    if !icon_set(p) || matches!(label.as_str(), "hicolor" | "locolor") {
                        continue;
                    }
                    let theme = gtk::IconTheme::new();
                    theme.set_custom_theme(Some(&label));
                    let icons = ["folder", "utilities-terminal", "user-trash"]
                        .iter()
                        .filter_map(|n| {
                            theme
                                .load_icon(n, 40, gtk::IconLookupFlags::FORCE_SIZE)
                                .ok()
                                .flatten()
                        })
                        .collect();
                    g.push(label.clone(), Action::Icons(label), Preview::Icons(icons));
                }
                g.section("Курсоры", Kind::Cursor);
                for p in paths {
                    if name(&p) != cursors::BUILTIN
                        && let Some(image) = cursor_preview(&p)
                    {
                        g.push(name(&p), Action::Cursor(Some(p)), Preview::Image(image));
                    }
                }
            }
            _ => return Self::default(),
        }
        g.sync(&prefs, root);
        g
    }
    pub fn sync(&mut self, prefs: &Preferences, root: &Path) {
        let icons = if self.page == SETS {
            icon_settings()
                .map(|s| s.string("icon-theme").to_string())
                .unwrap_or_default()
        } else {
            String::new()
        };
        let selected = prefs.theme.as_deref().map(themes::selected);
        for t in &mut self.tiles {
            t.selected = t.matches(prefs, &icons, root, selected.as_deref());
        }
    }
    pub fn layout(&mut self, sidebar: f64, width: f64) {
        if self.tiles.is_empty() {
            return;
        }
        let span = (width - sidebar - 48.).clamp(320., 704.);
        let left = sidebar + (width - sidebar - span) / 2.;
        let cols = ((span + 12.) / 165.).floor() as usize;
        let w = (span + 12.) / cols as f64 - 12.;
        let mut y = 178.;
        let mut i = 0usize;
        let mut headings = self.headings.iter_mut();
        for tile in &mut self.tiles {
            if matches!(tile.action, Action::Add(_)) {
                y += if i == 0 {
                    0.
                } else {
                    i.div_ceil(cols) as f64 * 148. + 12.
                };
                if let Some((_, r)) = headings.next() {
                    *r = Rect {
                        x: left,
                        y,
                        w: span - 146.,
                        h: 36.,
                    };
                }
                tile.rect = Rect {
                    x: left + span - 132.,
                    y,
                    w: 132.,
                    h: 36.,
                };
                y += 46.;
                i = 0;
            } else {
                tile.rect = Rect {
                    x: left + (i % cols) as f64 * (w + 12.),
                    y: y + (i / cols) as f64 * 148.,
                    w,
                    h: 136.,
                };
                i += 1;
            }
        }
        self.height = (y + i.div_ceil(cols) as f64 * 148. + 12.).ceil() as i32;
    }
    pub(super) fn hits(&self, hits: &mut Vec<Hit>) {
        hits.extend(self.tiles.iter().enumerate().map(|(i, t)| Hit {
            id: FIRST + i as Id,
            rect: t.rect,
        }));
    }
    fn action(&self, id: Id) -> Option<Action> {
        self.tiles
            .get(id.checked_sub(FIRST)? as usize)
            .map(|t| t.action.clone())
    }
}
impl Tile {
    fn matches(&self, p: &Preferences, icons: &str, root: &Path, selected: Option<&Path>) -> bool {
        match &self.action {
            Action::Theme(path) => {
                selected.map_or_else(|| path == &root.join("theme.json"), |a| same(path, a))
            }
            Action::Wallpaper(path) => p.wallpaper.as_ref().is_some_and(|a| same(path, a)),
            Action::Cursor(path) => {
                path == &p.cursor_theme
                    || (path.is_none()
                        && p.cursor_theme
                            .as_deref()
                            .is_some_and(|p| name(p) == cursors::BUILTIN))
            }
            Action::Icons(n) => n == icons,
            _ => false,
        }
    }
}
fn rgb(cr: &cairo::Context, c: [u8; 3], alpha: f64) {
    let [r, g, b] = c.map(|v| f64::from(v) / 255.);
    cr.set_source_rgba(r, g, b, alpha);
}
fn round(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    cr.new_path();
    for (i, (cx, cy)) in [
        (x + w - r, y + r),
        (x + w - r, y + h - r),
        (x + r, y + h - r),
        (x + r, y + r),
    ]
    .into_iter()
    .enumerate()
    {
        let a = std::f64::consts::FRAC_PI_2;
        cr.arc(cx, cy, r, (i as f64 - 1.) * a, i as f64 * a);
    }
    cr.close_path();
}
fn bitmap(cr: &cairo::Context, img: &Pixbuf, x: f64, y: f64, w: f64, h: f64, cover: bool) {
    let (a, b) = (img.width() as f64, img.height() as f64);
    let s = if cover {
        (w / a).max(h / b)
    } else {
        (w / a).min(h / b)
    };
    let _ = cr.save();
    cr.translate(x + (w - s * a) / 2., y + (h - s * b) / 2.);
    cr.scale(s, s);
    cr.set_source_pixbuf(img, 0., 0.);
    let _ = cr.paint();
    let _ = cr.restore();
}
impl Gallery {
    pub fn draw(&self, scene: &Scene, page: Id) {
        if page != self.page {
            return;
        }
        let Some(p) = &scene.state.palette else {
            return;
        };
        let cr = scene.cr;
        let colors = p.to;
        let label = |text: &str, r: Rect, size: f64, center: bool| {
            use gtk::{glib::translate::ToGlibPtr, pango};
            let layout = scene.widget.create_pango_layout(Some(text));
            let mut font = pango::FontDescription::from_string("Noto Sans Semi-Bold");
            font.set_absolute_size(size * pango::SCALE as f64);
            layout.set_font_description(Some(&font));
            layout.set_width((r.w * pango::SCALE as f64) as i32);
            layout.set_height(-2);
            layout.set_ellipsize(pango::EllipsizeMode::End);
            layout.set_wrap(pango::WrapMode::WordChar);
            if center {
                layout.set_alignment(pango::Alignment::Center);
            }
            rgb(cr, colors[6], 1.);
            cr.move_to(r.x, r.y + (r.h - layout.pixel_size().1 as f64) / 2.);
            unsafe {
                crate::scene::pango_cairo_show_layout(cr.to_raw_none(), layout.to_glib_none().0)
            }
        };
        let _ = cr.save();
        for (text, r) in &self.headings {
            label(text, *r, 15., false);
        }
        let (_, top, _, bottom) = cr.clip_extents().unwrap_or((0., 0., 0., f64::MAX));
        for tile in &self.tiles {
            let r = tile.rect;
            if r.y + r.h < top || r.y > bottom {
                continue;
            }
            let _ = cr.save();
            cr.translate(r.x, r.y);
            round(cr, 1., 1., r.w - 2., r.h - 2., 15.);
            crate::dashboard::fill(
                cr,
                if matches!(tile.preview, Preview::Button) {
                    crate::dashboard::Surface::Active
                } else {
                    crate::dashboard::Surface::Card
                },
                p,
            );
            if tile.selected {
                rgb(cr, colors[2], 1.);
                cr.set_line_width(2.);
                let _ = cr.stroke();
            }
            cr.new_path();
            let (w, h) = (r.w - 16., 80.);
            if !matches!(tile.preview, Preview::Button) {
                let _ = cr.save();
                cr.translate(8., 8.);
                round(cr, 0., 0., w, h, 10.);
                cr.clip();
                rgb(cr, colors[2], 0.09);
                let _ = cr.paint();
                match &tile.preview {
                    Preview::Palette(c) => {
                        rgb(cr, c[0], 1.);
                        let _ = cr.paint();
                        rgb(cr, c[4], 1.);
                        round(cr, 12., 10., w - 24., 60., 9.);
                        let _ = cr.fill();
                        rgb(cr, c[2], 0.25);
                        round(cr, 17., 15., w * 0.23, 50., 6.);
                        let _ = cr.fill();
                        rgb(cr, c[6], 1.);
                        round(cr, w * 0.4, 22., w * 0.4, 4., 2.);
                        let _ = cr.fill();
                        rgb(cr, c[7], 1.);
                        round(cr, w * 0.4, 33., w * 0.28, 3., 1.5);
                        let _ = cr.fill();
                        rgb(cr, c[2], 1.);
                        round(cr, w - 57., 48., 36., 11., 5.);
                        let _ = cr.fill();
                    }
                    Preview::Image(img) => {
                        if matches!(tile.action, Action::Cursor(_)) {
                            bitmap(cr, img, 0., 10., w, 60., false)
                        } else {
                            bitmap(cr, img, 0., 0., w, h, true)
                        }
                    }
                    Preview::Icons(imgs) => {
                        let step = w / (imgs.len().max(1) as f64);
                        for (i, img) in imgs.iter().enumerate() {
                            bitmap(cr, img, i as f64 * step + 3., 16., step - 6., 48., false);
                        }
                    }
                    Preview::Button => {}
                }
                let _ = cr.restore();
                if tile.selected {
                    rgb(cr, colors[2], 1.);
                    cr.arc(r.w - 20., 20., 11., 0., std::f64::consts::TAU);
                    let _ = cr.fill();
                    rgb(cr, colors[3], 1.);
                    cr.move_to(r.w - 25., 20.);
                    cr.rel_line_to(4., 4.);
                    cr.rel_line_to(6., -8.);
                    let _ = cr.stroke();
                }
            }
            let y = if matches!(tile.preview, Preview::Button) {
                0.
            } else {
                88.
            };
            label(
                &tile.label,
                Rect {
                    x: 8.,
                    y,
                    w,
                    h: r.h - y,
                },
                12.5,
                true,
            );
            let _ = cr.restore();
        }
        let _ = cr.restore();
    }
}

fn remember_theme(path: &Path) -> Result<()> {
    let path = path.canonicalize()?;
    uwu_preferences::read_theme(&path)?;
    let dir = theme_dir()?;
    fs::create_dir_all(&dir)?;
    if path.starts_with(&dir) {
        return Ok(());
    }
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut hash);
    let target = dir.join(format!("{:016x}.json", hash.finish()));
    if target.canonicalize().ok().as_ref() != Some(&path) {
        std::os::unix::fs::symlink(path, target)?;
    }
    Ok(())
}
fn apply_icons(label: &str) -> Result<()> {
    themes::change_icons(label)?;
    if let Some(gtk) = gtk::Settings::default() {
        gtk.set_property("gtk-icon-theme-name", label);
    }
    Ok(())
}
fn apply_cursor(path: Option<PathBuf>) -> Result<()> {
    themes::change_cursor(path)
}
fn import(kind: Kind, path: &Path) -> Result<()> {
    if matches!(kind, Kind::Icons | Kind::Cursor) {
        let label = name(&path.canonicalize()?);
        if standard_set(&label)
            || matches!(label.as_str(), "hicolor" | "locolor" | cursors::BUILTIN)
        {
            return Err("Это имя зарезервировано для системного набора".into());
        }
    }
    match kind {
        Kind::Theme => {
            if path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("uwutheme"))
            {
                let output = std::process::Command::new("/usr/bin/prlimit")
                    .args(["--as=1073741824", "--cpu=90", "--"])
                    .arg(std::env::current_exe()?)
                    .arg("--install-theme")
                    .arg(path)
                    .output()?;
                if !output.status.success() {
                    let detail = String::from_utf8_lossy(&output.stderr);
                    return Err(format!(
                        "Ошибка установки темы ({}) {}",
                        output.status,
                        detail.trim()
                    )
                    .into());
                }
                Ok(())
            } else {
                remember_theme(path)
            }
        }
        Kind::Wallpaper => system::import_wallpaper(path),
        Kind::Cursor => apply_cursor(Some(cursors::install(path)?)),
        Kind::Icons => {
            let source = path.canonicalize()?;
            if !icon_set(&source) {
                return Err("Выберите папку набора значков с файлом index.theme".into());
            }
            let dir = cursors::directory()?;
            fs::create_dir_all(&dir)?;
            let label = name(&source);
            let dest = dir.join(&label);
            if dest.canonicalize().ok().as_ref() != Some(&source) {
                std::os::unix::fs::symlink(source, dest)?;
            }
            apply_icons(&label)
        }
    }
}
fn removal_target(path: &Path) -> Option<PathBuf> {
    let parent = path.parent()?;
    if standard_set(&name(path)) || name(path) == cursors::BUILTIN {
        return None;
    }
    let local = parent == cursors::directory().ok()? || parent == glib::home_dir().join(".icons");
    if local || parent == uwu_preferences::path().ok()?.with_file_name("wallpapers") {
        if local
            && path.is_symlink()
            && let Ok(dest) = path.canonicalize()
            && let Some(pkg) = package_owner(&dest)
        {
            return Some(pkg);
        }
        return Some(path.to_owned());
    }
    package_owner(path)
}
fn package_owner(path: &Path) -> Option<PathBuf> {
    let manifest = path.parent()?.parent()?.join("theme.json");
    (themes::is_package(&manifest) && manifest.is_file()).then_some(manifest)
}
fn legacy_link(path: &Path) -> Option<PathBuf> {
    for dir in [
        theme_dir().ok()?,
        glib::user_data_dir().join("uwu-os/themes"),
    ] {
        if let Some(file) = entries(&dir)
            .into_iter()
            .find(|p| p.extension().is_some_and(|x| x == "json") && same(p, path))
        {
            return Some(file);
        }
    }
    None
}
impl App {
    fn asset_choice(self: &Rc<Self>, action: Action, path: PathBuf, target: PathBuf) {
        let dialog = crate::prompt::Prompt::new(&self.window, &format!("«{}»", name(&path)));
        let packaged = themes::is_package(&target);
        if packaged {
            dialog.set_secondary_text(Some(
                "Ресурс входит в пакет. Удаление затронет всю установленную тему и её ресурсы.",
            ));
        } else {
            dialog.set_secondary_text(Some(
                "При удалении установленная копия или ссылка переместится в корзину.",
            ));
        }
        dialog.add_button(
            if packaged {
                "Удалить тему…"
            } else {
                "Удалить"
            },
            gtk::ResponseType::Reject,
        );
        dialog.add_button("Отмена", gtk::ResponseType::Cancel);
        dialog.add_button("Применить", gtk::ResponseType::Yes);

        let weak = Rc::downgrade(self);
        dialog.connect_response(move |d, r| {
            if r != gtk::ResponseType::DeleteEvent {
                d.close()
            }
            let Some(app) = weak.upgrade() else { return };
            if r == gtk::ResponseType::Yes {
                app.apply_asset(action.clone())
            }
            if r == gtk::ResponseType::Reject {
                let target = target.clone();
                if packaged {
                    app.choose_theme(target)
                } else {
                    app.theme_job(move || {
                        if removal_target(&target).as_ref() != Some(&target) {
                            return Err("Ресурс изменился".into());
                        }
                        themes::trash_asset(&target)
                    })
                }
            }
        });
        dialog.show_all();
    }
    pub fn gallery_action(self: &Rc<Self>, id: Id) -> bool {
        let action = self.model.borrow().state.gallery.action(id);
        let Some(action) = action else { return false };
        let asset = match &action {
            Action::Wallpaper(path) | Action::Cursor(Some(path)) => Some(path.clone()),
            Action::Icons(label) => icon_paths().into_iter().find(|p| name(p) == *label),
            _ => None,
        };
        if let Some(path) = asset
            && let Some(target) = removal_target(&path)
        {
            self.asset_choice(action, path, target);
            return true;
        }
        self.apply_asset(action);
        true
    }
    fn apply_asset(self: &Rc<Self>, action: Action) {
        match action {
            Action::Add(kind) => self.pick_asset(kind),
            Action::Theme(path) => self.choose_theme(path),
            Action::Undo => self.theme_job(themes::undo),
            Action::Wallpaper(path) => self.theme_job(move || system::set_wallpaper(&path)),
            Action::Cursor(path) => self.theme_job(move || apply_cursor(path)),
            Action::Icons(label) => self.theme_job(move || themes::change_icons(&label)),
        }
    }
    fn theme_job(self: &Rc<Self>, job: impl FnOnce() -> Result<()> + Send + 'static) {
        if self.busy.replace(true) {
            return;
        }
        let app = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let result = gio::spawn_blocking(move || job().map_err(|e| e.to_string())).await;
            app.busy.set(false);
            match result {
                Ok(Ok(())) => {
                    if let (Some(gtk), Some(s)) = (gtk::Settings::default(), icon_settings()) {
                        gtk.set_property("gtk-icon-theme-name", s.string("icon-theme").as_str());
                        gtk.set_property(
                            "gtk-application-prefer-dark-theme",
                            s.string("color-scheme") == "prefer-dark",
                        );
                    }
                    let frame = app.model.borrow().frame;
                    if matches!(frame, THEMES | WALLS | SETS) {
                        app.navigate(frame)
                    }
                    app.refresh();
                }
                Ok(Err(e)) => app.message(&e, true),
                Err(_) => app.message("Ошибка применения оформления", true),
            }
        });
    }
    pub(super) fn choose_theme(self: &Rc<Self>, path: PathBuf) {
        let Ok(theme) = themes::preview(&path) else {
            self.message("Не удалось прочитать тему", true);
            return;
        };
        let mode = if theme.scheme() == uwu_preferences::Scheme::Dark {
            "тёмный"
        } else {
            "светлый"
        };
        let title = theme.name.unwrap_or_else(|| {
            if path.ends_with("theme.json") {
                name(path.parent().unwrap())
            } else {
                path.file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            }
        });
        let dialog = crate::prompt::Prompt::new(&self.window, &format!("Как применить «{title}»?"));
        let details = themes::description(&path);
        dialog.set_secondary_text(Some(&format!("{details}\n\n«Только окна» сохранит оформление рабочего стола. В обоих случаях приложения получат {mode} режим.")));
        let legacy = legacy_link(&path).filter(|_| !path.starts_with(&self.root));
        if themes::is_package(&path) || legacy.is_some() {
            dialog.add_button("Удалить…", gtk::ResponseType::Reject);
        }
        dialog.add_button("Отмена", gtk::ResponseType::Cancel);
        dialog.add_button("Только окна", gtk::ResponseType::No);
        dialog.add_button("Применить целиком", gtk::ResponseType::Yes);
        let weak = Rc::downgrade(self);
        dialog.connect_response(move |dialog, response| {
            if response != gtk::ResponseType::DeleteEvent {
                dialog.close();
            }
            let Some(app) = weak.upgrade() else { return };
            let path = path.clone();
            match response {
                gtk::ResponseType::Yes | gtk::ResponseType::No => {
                    app.theme_job(move || themes::apply(&path, response == gtk::ResponseType::Yes))
                }
                gtk::ResponseType::Reject => {
                    let legacy = legacy.clone();
                    let confirm = crate::prompt::Prompt::new(
                        &app.window,
                        if legacy.is_some() {
                            "Удалить тему из галереи?"
                        } else {
                            "Удалить установленную тему и её ресурсы?"
                        },
                    );
                    let app = app.clone();
                    confirm.add_button("Отмена", gtk::ResponseType::Cancel);
                    confirm.add_button("Удалить", gtk::ResponseType::Yes);
                    confirm.connect_response(move |d, r| {
                        if r != gtk::ResponseType::DeleteEvent {
                            d.close();
                        }
                        if r == gtk::ResponseType::Yes {
                            let path = path.clone();
                            let legacy = legacy.clone();
                            app.theme_job(move || {
                                if let Some(link) = legacy {
                                    themes::trash_asset(&link)
                                } else {
                                    themes::remove(&path)
                                }
                            })
                        }
                    });
                    confirm.show_all();
                }
                _ => {}
            }
        });
        dialog.show_all();
    }
    fn pick_asset(self: &Rc<Self>, kind: Kind) {
        let pane = gtk::Box::new(gtk::Orientation::Vertical, 12);
        pane.style_context().add_class("uwu-sheet");
        let back = gtk::Button::with_label("Отмена");
        let add = gtk::Button::with_label(if kind == Kind::Theme {
            "Установить"
        } else {
            "Добавить и применить"
        });
        let message = gtk::Label::new(None);
        message.set_line_wrap(true);
        let file = browser::build(&pane, kind, &add, &back, &message);
        let model = self.model.borrow();
        match kind {
            Kind::Theme => add.set_tooltip_text(Some(&model.config.theme_title)),
            Kind::Wallpaper => add.set_tooltip_text(Some(&model.config.wallpaper_title)),
            _ => {}
        }
        drop(model);
        let weak = Rc::downgrade(self);
        back.connect_clicked(move |_| {
            if let Some(app) = weak.upgrade() {
                app.close_picker();
            }
        });
        let weak = Rc::downgrade(self);
        add.connect_clicked(move |_| {
            let Some(app) = weak.upgrade() else { return };
            let Some(path) = file.borrow().clone() else {
                message.set_text("Сначала выберите файл или папку");
                return;
            };
            if app.busy.replace(true) {
                return;
            }

            let message = message.clone();
            let pane = app.stack.child_by_name("pick").unwrap();
            pane.set_sensitive(false);
            message.set_text("Добавляем в библиотеку…");
            glib::MainContext::default().spawn_local(async move {
                let result = if kind == Kind::Icons {
                    import(kind, &path).map_err(|e| e.to_string())
                } else {
                    gio::spawn_blocking(move || import(kind, &path).map_err(|e| e.to_string()))
                        .await
                        .unwrap_or_else(|_| Err("Ошибка загрузки".into()))
                };
                app.busy.set(false);
                pane.set_sensitive(true);
                if app.stack.child_by_name("pick") != Some(pane) {
                    return;
                }
                match result {
                    Ok(()) => {
                        app.close_picker();
                        let frame = app.model.borrow().frame;
                        app.navigate(frame);
                        let model = app.model.borrow();
                        let selected = model
                            .state
                            .gallery
                            .tiles
                            .iter()
                            .find(|t| {
                                t.selected
                                    && matches!(
                                        (&t.action, kind),
                                        (Action::Theme(_), Kind::Theme)
                                            | (Action::Wallpaper(_), Kind::Wallpaper)
                                            | (Action::Cursor(_), Kind::Cursor)
                                            | (Action::Icons(_), Kind::Icons)
                                    )
                            })
                            .map(|t| t.rect);
                        drop(model);
                        if let Some(r) = selected {
                            let scroll = app.scroll.clone();
                            glib::idle_add_local_once(move || {
                                scroll.vadjustment().clamp_page(r.y - 66., r.y + r.h + 8.)
                            });
                        }
                    }
                    Err(e) => message.set_text(&e.to_string()),
                }
            });
        });
        self.stack.add_named(&pane, "pick");
        pane.show_all();
        self.stack.set_visible_child(&pane);
    }
    pub fn close_picker(&self) {
        if self.busy.get() {
            return;
        }
        if let Some(child) = self.stack.child_by_name("pick") {
            self.stack.set_visible_child(&self.scroll);
            self.stack.remove(&child);
        }
    }
}

pub fn prepare(m: &mut Model) {
    for page in [THEMES, WALLS, SETS] {
        for &id in &m.config.window_layout[&page].center {
            let n = &m.design.nodes[&id];
            if n.name != "Оформление" && !n.name.starts_with("Вкладки ") {
                m.state.hidden.insert(id);
            }
        }
    }
    for id in [3198, 3204, 3213, 3222] {
        m.state.artwork.insert(id);
    }
}

#[test]
fn gallery_reflows_and_maps_each_action() {
    let mut gallery = Gallery::default();
    for kind in [Kind::Icons, Kind::Cursor] {
        gallery.section("Раздел", kind);
        for n in 0..9 {
            gallery.push(
                format!("Набор {n}"),
                Action::Icons(n.to_string()),
                Preview::Icons(Vec::new()),
            );
        }
    }
    for width in [680., 1000., 1440.] {
        gallery.layout(260., width);
        let mut hits = Vec::new();
        gallery.hits(&mut hits);
        assert_eq!(hits.len(), 20);
        for (i, hit) in hits.iter().enumerate() {
            let r = hit.rect;
            assert!(r.x >= 260. && r.x + r.w <= width && r.y + r.h <= gallery.height as f64);
            assert!(gallery.action(hit.id).is_some());
            for other in &hits[..i] {
                let b = other.rect;
                assert!(
                    r.x + r.w <= b.x || b.x + b.w <= r.x || r.y + r.h <= b.y || b.y + b.h <= r.y
                );
            }
        }
    }
}

#[test]
fn standard_resources_are_protected() {
    for label in [
        "BluePie",
        "DarkBluePie",
        "PinkPie",
        "Colloid-Pastel-cursors-light",
        "Colloid-Pastel-cursors-dark",
    ] {
        let path = Path::new("/usr/share/icons").join(label);
        assert!(removal_target(&path).is_none());
        assert!(themes::trash_asset(&path).is_err());
    }
    let root = crate::root();
    for file in entries(&root.join("WallPaper")) {
        assert!(removal_target(&file).is_none());
        assert!(themes::trash_asset(&file).is_err());
    }
}

#[test]
#[ignore = "requires installed standard sets, GTK and an isolated XDG profile"]
fn standard_gallery() {
    gtk::init().unwrap();
    let root = crate::root().canonicalize().unwrap();
    for (page, expected) in [(THEMES, 4), (WALLS, 4), (SETS, 5)] {
        let gallery = Gallery::load(page, &root);
        let labels: Vec<_> = gallery
            .tiles
            .iter()
            .filter(|t| !matches!(t.action, Action::Add(_) | Action::Undo))
            .map(|t| &t.label)
            .collect();
        assert_eq!(labels.len(), expected, "{labels:?}");
    }
}
