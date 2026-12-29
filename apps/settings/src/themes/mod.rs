//! Package schema and sparse composition. Legacy Theme remains a fully resolved palette.
mod activation;
mod archive;
use crate::design::Result;
pub use activation::{
    apply, can_undo, change_cursor, change_icons, recover, remove, selected, trash_asset, undo,
};
pub use archive::install;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};
use uwu_preferences::{Preferences, Scheme, Theme, cursors};
pub fn library() -> io::Result<PathBuf> {
    Ok(cursors::directory()?
        .with_file_name("uwu-os")
        .join("theme-packages"))
}
fn snapshots() -> io::Result<PathBuf> {
    Ok(library()?.with_file_name("appearance"))
}
pub fn children(dir: &Path) -> Vec<PathBuf> {
    let mut list: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .map(|e| e.path())
        .collect();
    list.sort();
    list
}
pub fn installed() -> Vec<PathBuf> {
    library()
        .map(|dir| {
            children(&dir)
                .into_iter()
                .map(|d| d.join("theme.json"))
                .filter(|p| p.is_file())
                .collect()
        })
        .unwrap_or_default()
}
pub fn is_package(path: &Path) -> bool {
    library().is_ok_and(|dir| path.parent().and_then(Path::parent) == Some(&dir))
}
pub fn preview(path: &Path) -> io::Result<Theme> {
    if is_package(path) {
        uwu_preferences::read_theme(&path.with_file_name("preview.json"))
    } else {
        uwu_preferences::read_theme(path)
    }
}
pub fn description(path: &Path) -> String {
    let mut parts = vec![];
    if is_package(path) {
        if let Ok(p) = Patch::load(path) {
            if !p.colors.is_empty() {
                parts.push("цвета")
            }
            if !p.fonts.is_empty() {
                parts.push("шрифты")
            }
            if p.panels.is_some() {
                parts.push("панели")
            }
            if !p.layout.is_empty() {
                parts.push("расположение элементов")
            }
            if p.notifications.is_some() {
                parts.push("уведомления")
            }
            if p.wallpaper.is_some() {
                parts.push("обои")
            }
            if p.icons.set.is_some() || !p.icons.overrides.is_empty() {
                parts.push("значки")
            }
            if p.cursor.set.is_some() {
                parts.push("курсоры")
            }
        }
    } else if let Ok(t) = preview(path) {
        parts.push("цвета");
        if activation::standard_icons(path).is_some() {
            parts.push("значки")
        }
        if t.wallpaper.is_some() {
            parts.push("обои")
        }
        if t.cursor_theme.is_some() {
            parts.push("курсоры")
        }
    }
    if parts.is_empty() {
        "Тема задаёт только режим интерфейса.".into()
    } else {
        format!("При полном применении изменятся {}.", parts.join(", "))
    }
}
fn label(id: &str, kind: &str, name: &str) -> String {
    format!("UwU-{}-{kind}-{name}", &id[..12.min(id.len())])
}
fn safe_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 96
        && !s.starts_with('.')
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ' '))
}
fn write(path: &Path, value: &impl Serialize) -> Result<()> {
    fs::write(path, serde_json::to_vec_pretty(value)?)?;
    Ok(())
}
fn merge(base: &mut Value, patch: &Value) {
    if let Value::Object(map) = patch {
        if !base.is_object() {
            *base = json!({})
        }
        for (k, v) in map {
            merge(&mut base[k], v)
        }
    } else {
        *base = patch.clone()
    }
}
fn rgb(v: &mut Value) -> Result<()> {
    match v {
        Value::Object(m) => {
            for child in m.values_mut() {
                rgb(child)?
            }
        }
        Value::String(s) => {
            if !s.starts_with('#') || s.len() != 7 || !s.is_ascii() {
                return Err("Ожидается цвет #RRGGBB".into());
            }
            *v = json!([
                u8::from_str_radix(&s[1..3], 16)?,
                u8::from_str_radix(&s[3..5], 16)?,
                u8::from_str_radix(&s[5..7], 16)?
            ])
        }
        _ => {}
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wallpaper {
    file: PathBuf,
    fit: Option<String>,
}
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Icons {
    set: Option<String>,
    #[serde(default)]
    overrides: BTreeMap<String, PathBuf>,
}
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Cursor {
    set: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Font {
    family: Option<String>,
    file: Option<PathBuf>,
    size_px: Option<u8>,
    weight: Option<u16>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Patch {
    name: String,
    scheme: Scheme,
    version: Option<u32>,
    #[serde(default)]
    colors: BTreeMap<String, Value>,
    #[serde(default)]
    fonts: BTreeMap<String, Font>,
    wallpaper: Option<Wallpaper>,
    #[serde(default)]
    icons: Icons,
    #[serde(default)]
    cursor: Cursor,
    panels: Option<Value>,
    notifications: Option<Value>,
    #[serde(default)]
    layout: BTreeMap<String, Value>,
    #[serde(skip)]
    root: PathBuf,
}
// serde_json::Value normally discards duplicate nested keys. Reject them
// before merging sparse properties, including keys inside arrays.
struct UniqueFields;
impl<'de> Deserialize<'de> for UniqueFields {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        d.deserialize_any(UniqueFields)
    }
}
impl<'de> serde::de::Visitor<'de> for UniqueFields {
    type Value = UniqueFields;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("значение свойства темы, кроме null")
    }
    fn visit_map<A: serde::de::MapAccess<'de>>(
        self,
        mut map: A,
    ) -> std::result::Result<Self, A::Error> {
        let mut keys = std::collections::HashSet::new();
        while let Some(k) = map.next_key::<String>()? {
            if !keys.insert(k.clone()) {
                return Err(serde::de::Error::custom(format!("Повтор свойства {k}")));
            }
            map.next_value::<Self>()?;
        }
        Ok(self)
    }
    fn visit_seq<A: serde::de::SeqAccess<'de>>(
        self,
        mut seq: A,
    ) -> std::result::Result<Self, A::Error> {
        while seq.next_element::<Self>()?.is_some() {}
        Ok(self)
    }
    fn visit_bool<E>(self, _: bool) -> std::result::Result<Self, E> {
        Ok(self)
    }
    fn visit_str<E>(self, _: &str) -> std::result::Result<Self, E> {
        Ok(self)
    }
    fn visit_i64<E>(self, _: i64) -> std::result::Result<Self, E> {
        Ok(self)
    }
    fn visit_u64<E>(self, _: u64) -> std::result::Result<Self, E> {
        Ok(self)
    }
    fn visit_f64<E>(self, _: f64) -> std::result::Result<Self, E> {
        Ok(self)
    }
}
impl Patch {
    fn load(path: &Path) -> Result<Self> {
        let raw = fs::read(path).map_err(|e| format!("theme.json: {e}"))?;
        let mut p: Self = serde_json::from_slice(&raw)
            .map_err(|e| format!("theme.json (обязательны name и scheme: dark/light): {e}"))?;
        serde_json::from_slice::<UniqueFields>(&raw)?;
        if p.name.trim().is_empty()
            || p.name.len() > 160
            || p.name.chars().any(char::is_control)
            || p.version.unwrap_or(1) != 1
        {
            return Err("Проверьте имя, версию и отсутствие null в theme.json".into());
        }
        p.root = path.parent().unwrap().to_owned();
        for (kind, set) in [("icons", &mut p.icons.set), ("cursors", &mut p.cursor.set)] {
            let dir = p.root.join(kind);
            if set.is_none()
                && let [one] = children(&dir).as_slice()
            {
                *set = Some(one.file_name().unwrap().to_string_lossy().into_owned())
            }
            if let Some(name) = set
                && (!safe_name(name) || !dir.join(&*name).is_dir())
            {
                return Err(format!("Нет набора {kind}/{name}").into());
            }
        }
        if p.wallpaper.is_none()
            && let [file] = children(&p.root.join("wallpapers")).as_slice()
            && file.is_file()
        {
            p.wallpaper = Some(Wallpaper {
                file: file.strip_prefix(&p.root)?.into(),
                fit: None,
            })
        }
        if let Some(w) = &p.wallpaper {
            p.asset(&w.file, "wallpapers")?;
            if w.fit.as_deref().is_some_and(|s| s != "cover") {
                return Err("Поддерживается wallpaper.fit = cover".into());
            }
        }
        for (name, file) in &p.icons.overrides {
            p.asset(file, "custom")?;
            if !safe_name(name)
                || name == "shell.menu" && file.extension().is_none_or(|x| x != "svg")
            {
                return Err(format!("Неверная замена значка {name}").into());
            }
        }
        for (role, font) in &mut p.fonts {
            if !matches!(role.as_str(), "interface" | "window.title") {
                return Err(format!("Неизвестная роль шрифта {role}").into());
            }
            if let Some(file) = &font.file {
                let file = asset(&p.root, file, "fonts")?;
                if font.family.is_some() {
                    return Err("Укажите file или family".into());
                }
                let mut db = fontdb::Database::new();
                db.load_font_file(file)?;
                font.family = Some(
                    db.faces()
                        .next()
                        .and_then(|f| f.families.first())
                        .ok_or("Нет имени шрифта")?
                        .0
                        .clone(),
                );
            }
        }
        Ok(p)
    }
    fn asset(&self, file: &Path, kind: &str) -> Result<PathBuf> {
        asset(&self.root, file, kind)
    }
    fn id(&self) -> &str {
        self.root.file_name().unwrap().to_str().unwrap()
    }
}
fn asset(root: &Path, file: &Path, kind: &str) -> Result<PathBuf> {
    if !file.starts_with(kind)
        || file
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
        || !root.join(file).is_file()
    {
        return Err(format!("Недопустимый путь или нет файла {}", file.display()).into());
    }
    Ok(root.join(file))
}

fn resolve(p: &Patch, base: &Theme, prefs: &mut Preferences, full: bool) -> Result<Theme> {
    let mut result = serde_json::to_value(base)?;
    result["name"] = json!(p.name);
    result["scheme"] = json!(p.scheme);
    // A replacement surface/text pair defines a new UI palette. Resolve its
    // anchors before merging optional overrides, independent of key order.
    let replace = p.colors.contains_key("surface") && p.colors.contains_key("on_surface");
    if replace {
        for key in [
            "surface",
            "on_surface",
            "accent",
            "on_accent",
            "panel_surface",
            "panel_ink",
        ] {
            result[key] = p.colors.get(key).cloned().unwrap_or_else(|| {
                if key.starts_with("panel_") {
                    Value::Null
                } else {
                    result[key].clone()
                }
            });
            if !result[key].is_null() {
                rgb(&mut result[key])?;
            }
        }
        for key in ["context_menu", "screenshot", "session_lock"] {
            result[key] = Value::Null;
        }
    }
    let derived: Theme = serde_json::from_value(result.clone())?;
    for (k, v) in &p.colors {
        let mut v = v.clone();
        rgb(&mut v)?;
        match k.as_str() {
            "window.title" => result["window"]["title"] = v,
            "button.hover.background" => result["window"]["hover"] = v,
            "surface" | "on_surface" | "accent" | "on_accent" => result[k] = v,
            "panel_surface" | "panel_ink" | "context_menu" | "session_lock" | "screenshot"
            | "desktop_labels" => {
                if !full && !(replace && matches!(k.as_str(), "context_menu" | "screenshot")) {
                    continue;
                }
                if result[k].is_null() {
                    result[k] = match k.as_str() {
                        "context_menu" => json!(derived.context_palette()),
                        "session_lock" => json!(derived.lock_palette()),
                        "screenshot" => json!(derived.screenshot_palette()),
                        "desktop_labels" => json!(base.desktop_label_style()),
                        _ => Value::Null,
                    }
                }
                merge(&mut result[k], &v)
            }
            _ => return Err(format!("Неизвестный цвет {k}").into()),
        }
    }
    for (role, font) in &p.fonts {
        let prefix = if role == "interface" { "" } else { "title_" };
        for (k, v) in [
            ("font", json!(font.family)),
            ("size", json!(font.size_px)),
            ("weight", json!(font.weight)),
        ] {
            if !v.is_null() {
                result["window"][format!("{prefix}{k}")] = v
            }
        }
    }
    for (role, node) in &p.layout {
        if role == "panel.menu" {
            panel_layout(node)?;
            continue;
        }
        if role != "window.header" {
            return Err(format!("Неизвестная область {role}").into());
        }
        let map = node.as_object().ok_or("window.header")?;
        if map
            .keys()
            .any(|s| !matches!(s.as_str(), "start" | "end" | "center"))
            || map.get("center").is_some_and(|v| v != &json!(["title"]))
            || map.contains_key("start") == map.contains_key("end")
        {
            return Err("window.header требует start или end с тремя кнопками".into());
        }
        result["window"]["left"] = json!(map.contains_key("start"));
        result["window"]["controls"] = map.get("start").or(map.get("end")).unwrap().clone();
    }
    if full {
        if let Some(n) = &p.notifications {
            if n.get("palette").is_some() && result["notifications"]["palette"].is_null() {
                result["notifications"]["palette"] = json!(derived.notification_palette())
            }
            merge(&mut result["notifications"], n)
        }
        if let Some(w) = &p.wallpaper {
            prefs.wallpaper = Some(p.asset(&w.file, "wallpapers")?);
            result["wallpaper"] = json!(prefs.wallpaper)
        }
        if let Some(set) = &p.cursor.set {
            prefs.cursor_theme = Some(cursors::directory()?.join(label(p.id(), "cursors", set)));
            result["cursor_theme"] = json!(prefs.cursor_theme)
        }
        if let Some(patch) = &p.panels {
            if patch.as_object().ok_or("panels")?.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "menu"
                        | "tray"
                        | "dock"
                        | "menu_smart_hide"
                        | "tray_smart_hide"
                        | "menu_appearance"
                        | "tray_appearance"
                        | "dock_behavior"
                )
            }) {
                return Err("Недопустимое свойство панели".into());
            }
            let mut panels = serde_json::to_value(&prefs.panels)?;
            merge(&mut panels, patch);
            prefs.panels = serde_json::from_value(panels)?;
            prefs.panels.validate()?;
            use uwu_preferences::panels::Edge;
            for (key, placement) in [
                ("menu", &mut prefs.panels.menu),
                ("tray", &mut prefs.panels.tray),
                ("dock", &mut prefs.panels.dock),
            ] {
                if patch[key].get("edge").is_some() {
                    match placement.edge {
                        Some(Edge::Top) => placement.y = 0,
                        Some(Edge::Bottom) => placement.y = 100,
                        Some(Edge::Left) => placement.x = 0,
                        Some(Edge::Right) => placement.x = 100,
                        None => {}
                    }
                }
            }
        }
    }
    Ok(serde_json::from_value(result)?)
}

fn panel_layout(node: &Value) -> Result<Value> {
    let mut panel: Value =
        serde_json::from_str(include_str!("../../../../Design/PinkPie/panel.json"))?;
    let fields = node.as_object().ok_or("panel.menu")?;
    for (k, v) in fields {
        match k.as_str() {
            "start" if v == &json!(["launcher"]) => {}
            "gap_px" if v.as_u64().is_some_and(|n| n <= 48) => {
                panel["label_x"] = json!(
                    panel["logo_x"].as_u64().unwrap()
                        + panel["logo_size"].as_u64().unwrap()
                        + v.as_u64().unwrap()
                )
            }
            _ => return Err(format!("Недопустимое свойство panel.menu.{k}").into()),
        }
    }
    Ok(panel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gio::prelude::*;
    use std::io::Write;

    fn package(path: &Path, entries: &[(&str, &str)]) {
        let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
        for (key, value) in entries {
            zip.start_file(*key, zip::write::FileOptions::default())
                .unwrap();
            zip.write_all(value.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }
    #[test]
    fn roundtrip() {
        if std::env::var_os("UWU_TEST_PRIVATE_PROFILE").is_none() {
            let temp = tempfile::tempdir_in(gtk::glib::home_dir()).unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "themes::tests::roundtrip", "--nocapture"])
                .env("UWU_TEST_PRIVATE_PROFILE", "1")
                .env("XDG_CONFIG_HOME", temp.path().join("config"))
                .env("XDG_DATA_HOME", temp.path().join("data"))
                .env_remove("UWU_BASE_THEME")
                .env_remove("UWU_THEME")
                .env("GSETTINGS_BACKEND", "memory")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let dir = uwu_preferences::path()
            .unwrap()
            .with_file_name("wallpapers");
        fs::create_dir_all(&dir).unwrap();
        let link = dir.join("link.png");
        let original = temp.path().join("original.png");
        fs::write(&original, b"original").unwrap();
        std::os::unix::fs::symlink(&original, &link).unwrap();
        trash_asset(&link).unwrap();
        assert!(!link.is_symlink() && original.is_file());
        let file = temp.path().join("test.uwutheme");
        for bad in [
            r#"{"name":"A"}"#,
            r#"{"scheme":"dark"}"#,
            r#"{"name":"A","scheme":"light","panels":{"dock":{"x":1,"x":2}}}"#,
            r#"{"name":"A","scheme":"light","colors":{"accent":null}}"#,
            r#"{"name":"A","scheme":"other"}"#,
            r#"{"name":"A","scheme":"dark","panels":{"dock":{"x":200}}}"#,
            r#"{"name":"A","scheme":"dark","wallpaper":{"file":"wallpapers/../theme.json"}}"#,
        ] {
            package(&file, &[("theme.json", bad)]);
            assert!(install(&file).is_err(), "{bad}");
        }
        let good = r##"{"name":"A","scheme":"dark","colors":{"accent":"#ff0033"},"panels":{"dock":{"edge":"left"}},"layout":{"window.header":{"start":["close","minimize","maximize"]}}}"##;
        for key in ["../theme.json", "/etc/test", "theme.json", "bad.css"] {
            package(&file, &[("theme.json", good), (key, good)]);
            assert!(install(&file).is_err())
        }
        assert!(installed().is_empty());
        package(&file, &[("theme.json", good)]);
        install(&file).unwrap();
        install(&file).unwrap();
        fs::remove_file(&file).unwrap();
        let list = installed();
        assert_eq!(list.len(), 1);
        let source = &list[0];
        let before = Preferences::load().unwrap();
        assert!(before.theme.is_none());
        apply(source, false).unwrap();
        let p = Preferences::load().unwrap();
        assert_eq!(p.panels, before.panels);
        assert_eq!(Theme::active().unwrap().accent, [255, 0, 51]);
        assert_eq!(
            uwu_preferences::read_theme(&p.theme.unwrap().with_file_name("shell.json"))
                .unwrap()
                .accent,
            Theme::builtin().accent
        );
        assert_eq!(
            crate::gallery::icon_settings()
                .unwrap()
                .string("color-scheme"),
            "prefer-dark"
        );
        apply(source, true).unwrap();
        assert_eq!(
            Preferences::load().unwrap().panels.dock.edge,
            Some(uwu_preferences::panels::Edge::Left)
        );
        assert!(remove(source).is_err());
        undo().unwrap();
        assert_eq!(Preferences::load().unwrap().panels, before.panels);
        package(
            &file,
            &[("theme.json", r#"{"name":"Мягкий свет","scheme":"light"}"#)],
        );
        install(&file).unwrap();
        let other = installed().into_iter().find(|f| f != source).unwrap();
        apply(&other, true).unwrap();
        assert_eq!(Theme::active().unwrap().accent, [255, 0, 51]);
        assert_eq!(
            crate::gallery::icon_settings()
                .unwrap()
                .string("color-scheme"),
            "prefer-light"
        );
        undo().unwrap();
        remove(&other).unwrap();
        assert!(!other.exists());
        if let Some(example) = std::env::var_os("UWU_THEME_FIXTURE") {
            install(Path::new(&example)).unwrap();
            let pkg = installed().into_iter().find(|f| f != source).unwrap();
            use gio::prelude::*;
            let gs = crate::gallery::icon_settings().unwrap();
            for initial in [None, Some("UserCursor")] {
                if let Some(name) = initial {
                    gs.set_string("cursor-theme", name).unwrap();
                } else {
                    gs.reset("cursor-theme");
                }
                apply(&pkg, true).unwrap();
                undo().unwrap();
                assert_eq!(
                    gs.user_value("cursor-theme")
                        .and_then(|v| v.get::<String>())
                        .as_deref(),
                    initial
                );
            }
            apply(&pkg, true).unwrap();
            activation::simulate_next_boot().unwrap();
            assert!(
                fs::read_dir(snapshots().unwrap())
                    .unwrap()
                    .flatten()
                    .filter(|e| e.file_type().unwrap().is_dir())
                    .count()
                    <= 2
            );
            let p = Preferences::load().unwrap();
            assert!(
                p.theme
                    .as_ref()
                    .unwrap()
                    .with_file_name("Icons/Set")
                    .is_dir()
            );
            assert!(p.wallpaper.unwrap().is_file());
            assert!(p.cursor_theme.unwrap().join("cursors/left_ptr").is_file());
            assert!(
                p.theme
                    .unwrap()
                    .with_file_name("Icons/uwu-os.svg")
                    .is_file()
            );
            assert!(
                crate::gallery::icon_settings()
                    .unwrap()
                    .string("icon-theme")
                    .starts_with("UwU-")
            );
        }
    }
}

#[test]
fn shadowpink_replaces_light_ui_roles_in_both_modes() {
    let dark: Theme = serde_json::from_str(include_str!(
        "../../../../Design/PinkPie/Themes/ShadowPink.json"
    ))
    .unwrap();
    let mut patch: Patch = serde_json::from_value(json!({
        "name":"ShadowPink", "scheme":"dark", "colors":{
            "surface":"#2F2030", "on_surface":"#EFCBDF", "accent":"#EFA8CE",
            "on_accent":"#2F2030", "panel_surface":"#372337", "panel_ink":"#EFCBDF"
        }
    }))
    .unwrap();
    for full in [false, true] {
        let theme = resolve(&patch, &Theme::builtin(), &mut Preferences::default(), full).unwrap();
        assert_eq!(theme.ui_roles(), dark.ui_roles());
    }
    patch
        .colors
        .insert("context_menu".into(), json!({"row":"#010203"}));
    let theme = resolve(&patch, &Theme::builtin(), &mut Preferences::default(), true).unwrap();
    assert_eq!(theme.context_palette().row, [1, 2, 3]);
    assert_eq!(theme.context_palette().text, dark.context_palette().text);
}
