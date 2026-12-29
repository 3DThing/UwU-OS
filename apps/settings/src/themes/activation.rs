use super::*;
use gio::prelude::*;
use gtk::glib;
use std::os::unix::fs::symlink;
use uwu_preferences::panels::Panels;

#[derive(Clone, Deserialize, Serialize, PartialEq)]
struct State {
    // Missing field in v1 journals means infer from the saved profile.
    #[serde(default)]
    cursor_setting: Option<CursorSetting>,
    theme: Option<PathBuf>,
    wallpaper: Option<PathBuf>,
    cursor: Option<PathBuf>,
    panels: Panels,
    icons: String,
    scheme: String,
}
#[derive(Clone, Deserialize, Serialize, PartialEq)]
enum CursorSetting {
    Default,
    Explicit(String),
}
impl CursorSetting {
    fn profile(path: Option<&Path>) -> Self {
        path.and_then(Path::file_name)
            .and_then(|v| v.to_str())
            .map_or(Self::Default, |s| Self::Explicit(s.into()))
    }
}
impl State {
    fn capture(p: &Preferences, s: &gio::Settings) -> Self {
        Self {
            cursor_setting: Some(
                s.user_value("cursor-theme")
                    .and_then(|v| v.get::<String>())
                    .map_or(CursorSetting::Default, CursorSetting::Explicit),
            ),
            theme: p.theme.clone(),
            wallpaper: p.wallpaper.clone(),
            cursor: p.cursor_theme.clone(),
            panels: p.panels.clone(),
            icons: s.string("icon-theme").into(),
            scheme: s.string("color-scheme").into(),
        }
    }
    fn matches(&self, p: &Preferences) -> bool {
        self.theme == p.theme
            && self.wallpaper == p.wallpaper
            && self.cursor == p.cursor_theme
            && self.panels == p.panels
    }
}
fn managed(path: &Path) -> bool {
    snapshots().is_ok_and(|base| path.parent().and_then(Path::parent) == Some(&base))
        && path.ends_with("theme.json")
}
fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
pub fn selected(path: &Path) -> PathBuf {
    if managed(path)
        && let Ok(source) = read(&path.with_file_name("source.json"))
    {
        return source;
    }
    path.to_owned()
}
pub fn can_undo() -> bool {
    Preferences::load()
        .ok()
        .and_then(|p| p.theme)
        .is_some_and(|p| managed(&p) && p.with_file_name("undo.json").is_file())
}
fn settings() -> Result<gio::Settings> {
    crate::gallery::icon_settings()
        .ok_or_else(|| "Недоступна схема org.gnome.desktop.interface".into())
}
fn publish(s: &gio::Settings, next: &State) -> Result<()> {
    s.delay();
    if s.string("color-scheme") != next.scheme {
        s.set_string("color-scheme", &next.scheme)?
    }
    if s.string("icon-theme") != next.icons {
        s.set_string("icon-theme", &next.icons)?
    }
    match next
        .cursor_setting
        .clone()
        .unwrap_or_else(|| CursorSetting::profile(next.cursor.as_deref()))
    {
        CursorSetting::Explicit(name) => s.set_string("cursor-theme", &name)?,
        CursorSetting::Default => s.reset("cursor-theme"),
    }
    s.apply();
    gio::Settings::sync();
    Ok(())
}
fn commit(old: &State, new: &State, s: &gio::Settings) -> Result<()> {
    let journal = snapshots()?.join("pending.json");
    let file = tempfile::NamedTempFile::new_in(snapshots()?)?;
    write(file.path(), &(old, new))?;
    file.as_file().sync_all()?;
    file.persist(&journal)?;
    let result = Preferences::edit(|p| {
        if !old.matches(p) {
            return Err(io::Error::other("Оформление изменилось. Повторите выбор."));
        }
        p.theme = new.theme.clone();
        p.wallpaper = new.wallpaper.clone();
        p.cursor_theme = new.cursor.clone();
        p.panels = new.panels.clone();
        Ok(())
    });
    if let Err(e) = result {
        let _ = fs::remove_file(journal);
        return Err(e.into());
    }
    if let Err(e) = publish(s, new) {
        s.revert();
        Preferences::edit(|p| {
            if new.matches(p) {
                p.theme = old.theme.clone();
                p.wallpaper = old.wallpaper.clone();
                p.cursor_theme = old.cursor.clone();
                p.panels = old.panels.clone()
            }
            Ok(())
        })?;
        let _ = fs::remove_file(journal);
        return Err(e);
    }
    let _ = fs::remove_file(journal);
    Ok(())
}
pub(super) fn lock() -> Result<fs::File> {
    let root = snapshots()?;
    fs::create_dir_all(&root)?;
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join("apply.lock"))?;
    lock.lock()?;
    let journal = root.join("pending.json");
    if journal.exists() {
        let (old, new): (State, State) = read(&journal)?;
        let p = Preferences::load()?;
        if new.matches(&p) {
            publish(&settings()?, &new)?
        } else if old.matches(&p) {
            publish(&settings()?, &old)?
        }
        fs::remove_file(journal)?;
    }
    Ok(lock)
}
fn boot() -> io::Result<String> {
    Ok(fs::read_to_string("/proc/sys/kernel/random/boot_id")?
        .trim()
        .to_owned())
}

// Only collect across a boot boundary. Existing clients can keep resource
// paths even after the profile has changed. Any unreadable root aborts GC.
fn collect(root: &Path, current_boot: &str) -> Result<()> {
    use std::collections::HashSet;
    let mut live = HashSet::new();
    let mut pending = Vec::new();
    let path = uwu_preferences::path()?;
    for profile in [path.clone(), path.with_extension("last-good.json")] {
        if profile.try_exists()? {
            let p: Preferences = read(&profile)?;
            pending.extend(p.theme);
            pending.extend(p.wallpaper);
            pending.extend(p.cursor_theme);
        }
    }
    let journal = root.join("pending.json");
    if journal.try_exists()? {
        let (old, new): (State, State) = read(&journal)?;
        for st in [old, new] {
            pending.extend(st.theme);
            pending.extend(st.cursor);
            pending.extend(st.wallpaper);
        }
    }
    while let Some(path) = pending.pop() {
        let Some(dir) = path.ancestors().find(|p| p.parent() == Some(root)) else {
            continue;
        };
        if !live.insert(dir.to_owned()) {
            continue;
        }
        let undo = dir.join("undo.json");
        if undo.try_exists()? {
            let old: State = read(&undo)?;
            pending.extend(old.theme);
            pending.extend(old.wallpaper);
            pending.extend(old.cursor);
        }
    }
    for item in fs::read_dir(root)? {
        let item = item?;
        let dir = item.path();
        if !item.file_type()?.is_dir()
            || live.contains(&dir)
            || !item
                .file_name()
                .to_string_lossy()
                .starts_with("generation-")
        {
            continue;
        }
        let Ok((owner, created)) = read::<(String, String)>(&dir.join("owner.json")) else {
            continue;
        };
        if owner == "uwu-appearance-v1"
            && !created.is_empty()
            && created != current_boot
            && ["theme.json", "source.json", "assets.json", "shell.json"]
                .iter()
                .all(|f| dir.join(f).is_file())
        {
            fs::remove_dir_all(dir)?;
        }
    }
    Ok(())
}
pub fn recover() -> Result<()> {
    let root = snapshots()?;
    if root.try_exists()? {
        let _lock = lock()?;
        collect(&root, &boot()?)?;
    }
    Ok(())
}
#[cfg(test)]
pub(super) fn simulate_next_boot() -> Result<()> {
    let _lock = lock()?;
    collect(&snapshots()?, "test-next-boot")
}
pub fn undo() -> Result<()> {
    let _lock = lock()?;
    let p = Preferences::load()?;
    let s = settings()?;
    let current = State::capture(&p, &s);
    let path = p
        .theme
        .filter(|p| managed(p))
        .ok_or("Нет предыдущего оформления")?
        .with_file_name("undo.json");
    let old: State = read(&path)?;
    if let Some(theme) = &old.theme {
        uwu_preferences::read_theme(theme)?;
    }
    commit(&current, &old, &s)?;
    let _ = fs::remove_file(path);
    Ok(())
}

#[derive(Default, Serialize, Deserialize)]
struct Assets {
    icons: BTreeMap<String, PathBuf>,
    panel: Option<Value>,
    fonts: BTreeMap<String, PathBuf>,
}
fn current(p: &Preferences) -> Result<Theme> {
    if let Some(path) = p
        .theme
        .as_deref()
        .map(Path::to_owned)
        .or_else(uwu_preferences::active_theme_path)
    {
        return Ok(uwu_preferences::read_theme(&path)?);
    }
    let mut t = Theme::builtin();
    t.wallpaper = None;
    Ok(t)
}
fn resources(dir: &Path, a: &Assets, icons: &str) -> Result<()> {
    let lookup = if matches!(icons, "PinkPie" | "BluePie" | "DarkBluePie") {
        Some(Path::new("/usr/share/icons").join(icons))
    } else if icons.starts_with("UwU-") && !icons.contains('/') {
        fs::read_link(cursors::directory()?.join(icons))
            .ok()
            .and_then(|set| {
                let lookup = set
                    .parent()?
                    .parent()?
                    .join("lookup")
                    .join(set.file_name()?);
                lookup.is_dir().then_some(lookup)
            })
    } else {
        None
    };
    if !a.icons.is_empty() || lookup.is_some() {
        fs::create_dir(dir.join("Icons"))?;
        if let Some(lookup) = lookup {
            if matches!(icons, "PinkPie" | "BluePie" | "DarkBluePie") {
                for file in children(&lookup) {
                    if file.extension().is_some_and(|ext| ext == "svg")
                        && let Some(stem) = file.file_stem().and_then(|n| n.to_str())
                        && !a.icons.contains_key(stem)
                        && !(stem == "uwu-os" && a.icons.contains_key("shell.menu"))
                    {
                        symlink(&file, dir.join("Icons").join(file.file_name().unwrap()))?;
                    }
                }
            }
            symlink(lookup, dir.join("Icons/Set"))?;
        }
        for (role, file) in &a.icons {
            if !safe_name(role) || !file.is_file() {
                return Err(format!("Нет значка {role}").into());
            }
            let name = if role == "shell.menu" { "uwu-os" } else { role };
            let ext = file
                .extension()
                .and_then(|e| e.to_str())
                .ok_or("Формат значка")?;
            symlink(file, dir.join("Icons").join(format!("{name}.{ext}")))?;
        }
    }
    if let Some(panel) = &a.panel {
        write(&dir.join("panel.json"), panel)?
    }
    if !a.fonts.is_empty() {
        fs::create_dir(dir.join("Fonts"))?;
        for (role, file) in &a.fonts {
            if !safe_name(role) || !file.is_file() {
                return Err("Нет шрифта".into());
            }
            symlink(file, dir.join("Fonts").join(format!("{role}.ttf")))?;
        }
    }
    write(&dir.join("assets.json"), a)
}
pub fn apply(source: &Path, full: bool) -> Result<()> {
    compose(Some(source), full, None)
}
pub fn change_cursor(path: Option<PathBuf>) -> Result<()> {
    let _lock = lock()?;
    let settings = settings()?;
    let old = State::capture(&Preferences::load()?, &settings);
    let mut new = old.clone();
    new.cursor_setting = Some(CursorSetting::profile(path.as_deref()));
    new.cursor = path;
    commit(&old, &new, &settings)
}
pub fn change_icons(label: &str) -> Result<()> {
    compose(None, false, Some(label))
}
fn compose(source: Option<&Path>, full: bool, icon_change: Option<&str>) -> Result<()> {
    let _lock = lock()?;
    let mut p = Preferences::load()?;
    let s = settings()?;
    let old = State::capture(&p, &s);
    let base = current(&p)?;
    let previous = p.theme.as_deref().filter(|path| managed(path));
    let mut assets: Assets = if let Some(path) = previous {
        read(&path.with_file_name("assets.json"))?
    } else {
        Assets::default()
    };
    let shell_path = previous.map(|p| p.with_file_name("shell.json"));
    let shell = if let Some(path) = shell_path.as_ref() {
        uwu_preferences::read_theme(path)?
    } else {
        serde_json::from_value(serde_json::to_value(&base)?)?
    };
    let mut icons = old.icons.clone();
    let active = p
        .theme
        .as_deref()
        .map(selected)
        .unwrap_or_else(|| crate::root().join("theme.json"));
    let source = source.unwrap_or(&active);
    let (theme, shell) = if let Some(label) = icon_change {
        icons = label.into();
        assets.icons.clear();
        (base, shell)
    } else if is_package(source) {
        let patch = Patch::load(source)?;
        let window = resolve(&patch, &base, &mut p, full)?;
        let shell = if full {
            if let Some(set) = &patch.icons.set {
                assets.icons.clear();
                icons = label(patch.id(), "icons", set)
            }
            for (role, file) in &patch.icons.overrides {
                assets
                    .icons
                    .insert(role.clone(), patch.asset(file, "custom")?);
            }
            if let Some(node) = patch.layout.get("panel.menu") {
                assets.panel = Some(panel_layout(node)?)
            }
            resolve(&patch, &shell, &mut p, true)?
        } else {
            shell
        };
        for (role, font) in &patch.fonts {
            if let Some(file) = &font.file {
                assets
                    .fonts
                    .insert(role.clone(), patch.asset(file, "fonts")?);
            } else if font.family.is_some() {
                assets.fonts.remove(role);
            }
        }
        (window, shell)
    } else {
        let mut t = uwu_preferences::read_theme(source)?;
        if full {
            if let Some(file) = &t.wallpaper {
                p.wallpaper = Some(file.clone())
            }
            if let Some(file) = &t.cursor_theme {
                p.cursor_theme = Some(file.clone())
            }
            if let Some(set) = standard_icons(source) {
                icons = set.to_owned();
                p.wallpaper = Some(p.wallpaper.as_ref().ok_or("Нет обоев")?.canonicalize()?);
                t.wallpaper = p.wallpaper.clone();
            }
            assets = Assets::default();
            (serde_json::from_value(serde_json::to_value(&t)?)?, t)
        } else {
            t.wallpaper = base.wallpaper;
            t.cursor_theme = base.cursor_theme;
            (t, shell)
        }
    };
    if full && let Some(file) = &p.wallpaper {
        crate::system::validate_wallpaper(file)?
    }
    if full
        && let Some(file) = &p.cursor_theme
        && !file.join("cursors").is_dir()
    {
        return Err("Нет каталога курсоров".into());
    }
    let dir = tempfile::Builder::new()
        .prefix("generation-")
        .tempdir_in(snapshots()?)?;
    let path = dir.path().join("theme.json");
    write(
        &dir.path().join("owner.json"),
        &("uwu-appearance-v1", boot()?),
    )?;
    resources(dir.path(), &assets, &icons)?;
    write(&path, &theme)?;
    write(&dir.path().join("shell.json"), &shell)?;
    write(&dir.path().join("source.json"), &source)?;
    write(&dir.path().join("undo.json"), &old)?;
    uwu_preferences::read_theme(&path)?;
    uwu_preferences::read_theme(&path.with_file_name("shell.json"))?;
    p.theme = Some(path);
    let mut new = State::capture(&p, &s);
    if full && new.cursor.is_some() {
        new.cursor_setting = Some(CursorSetting::profile(new.cursor.as_deref()));
    }
    new.scheme = theme.scheme().setting().into();
    new.icons = icons;
    commit(&old, &new, &s)?;
    let _ = dir.keep();
    if let Some(previous) = old.theme.filter(|p| managed(p)) {
        let _ = fs::remove_file(previous.with_file_name("undo.json"));
    }
    Ok(())
}

pub fn remove(source: &Path) -> Result<()> {
    let _lock = lock()?;
    if !is_package(source) || !source.ends_with("theme.json") {
        return Err("Это не установленный пакет".into());
    }
    let root = source.parent().unwrap();
    let id = root.file_name().unwrap().to_str().unwrap();
    if id.len() != 64 || !id.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("Неверный ID".into());
    }
    let prefix = format!("UwU-{}-", &id[..12]);
    let p = Preferences::load()?;
    let mut states = vec![State::capture(&p, &settings()?)];
    if let Some(path) = &p.theme
        && managed(path)
        && path.with_file_name("undo.json").is_file()
    {
        states.push(read(&path.with_file_name("undo.json"))?)
    }
    for st in states {
        if st.icons.starts_with(&prefix)
            || st.wallpaper.is_some_and(|p| p.starts_with(root))
            || st.cursor.is_some_and(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with(&prefix))
            })
        {
            return Err("Ресурсы нужны текущему или предыдущему оформлению".into());
        }
        if let Some(path) = st.theme
            && managed(&path)
        {
            let a: Assets = read(&path.with_file_name("assets.json"))?;
            if selected(&path) == source
                || a.fonts
                    .values()
                    .chain(a.icons.values())
                    .any(|p| p.starts_with(root))
                || uwu_preferences::read_theme(&path)?
                    .wallpaper
                    .is_some_and(|p| p.starts_with(root))
            {
                return Err("Тема используется в текущем или предыдущем оформлении".into());
            }
        }
    }
    for link in children(&cursors::directory()?) {
        if fs::read_link(&link).is_ok_and(|p| p.starts_with(root)) {
            fs::remove_file(link)?
        }
    }
    fs::remove_dir_all(root)?;
    Ok(())
}

pub(super) fn standard_icons(source: &Path) -> Option<&'static str> {
    let root = crate::root().canonicalize().ok()?;
    match source.strip_prefix(root).ok()?.to_str()? {
        "theme.json" | "Themes/ShadowPink.json" => Some("PinkPie"),
        "Themes/BlueSea.json" => Some("DarkBluePie"),
        "Themes/DarkOcean.json" => Some("BluePie"),
        _ => None,
    }
}
pub fn trash_asset(file: &Path) -> Result<()> {
    let dir = file.parent().ok_or("Некорректный путь")?;
    let config = uwu_preferences::path()?;
    if !(dir == config.with_file_name("wallpapers")
        || dir == config.with_file_name("themes")
        || dir == glib::user_data_dir().join("uwu-os/themes")
        || dir == cursors::directory()?
        || dir == glib::home_dir().join(".icons"))
        || file.file_name().and_then(|s| s.to_str()).is_none_or(|n| {
            crate::gallery::standard_set(n) || matches!(n, "hicolor" | "locolor" | cursors::BUILTIN)
        })
    {
        return Err("Удалять можно только пользовательские ресурсы".into());
    }
    let _lock = lock()?;
    let p = Preferences::load()?;
    let mut states = vec![State::capture(&p, &settings()?)];
    if let Some(path) = &p.theme
        && managed(path)
        && path.with_file_name("undo.json").is_file()
    {
        states.push(read(&path.with_file_name("undo.json"))?);
    }
    let real = file.canonicalize().unwrap_or_else(|_| file.to_owned());
    for st in states {
        let source = st.theme.as_deref().map(selected);
        if file.file_name().is_some_and(|s| s == st.icons.as_str())
            || st
                .wallpaper
                .iter()
                .chain(st.cursor.iter())
                .chain(source.iter())
                .any(|p| p == file || p.canonicalize().is_ok_and(|x| x == real))
        {
            return Err(
                "Ресурс нужен текущему или предыдущему оформлению. Сначала смените тему.".into(),
            );
        }
    }
    gio::File::for_path(file).trash(gio::Cancellable::NONE)?;
    Ok(())
}
