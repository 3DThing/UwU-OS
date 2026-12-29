//! Only regular, validated resources are published. Never extract into a live theme.
use super::*;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::{Read, Seek, Write};
use zip::{CompressionMethod, ZipArchive};

const MB: u64 = 1024 * 1024;

fn svg(bytes: &[u8]) -> Result<()> {
    let source = std::str::from_utf8(bytes)?;
    let tree = roxmltree::Document::parse(source)?;
    if !tree.root_element().has_tag_name("svg") {
        return Err("Ожидается SVG".into());
    }
    for node in tree.descendants().filter(|n| n.is_element()) {
        if matches!(
            node.tag_name().name(),
            "script" | "foreignObject" | "image" | "a" | "animate" | "set"
        ) || node.attributes().any(|a| {
            a.name().starts_with("on") || a.name() == "href" && !a.value().starts_with('#')
        }) {
            return Err("Внешние ссылки или активное содержимое SVG".into());
        }
    }
    let lower = source.to_ascii_lowercase();
    if lower.contains("@import")
        || lower
            .split("url(")
            .skip(1)
            .any(|s| !s.trim().starts_with('#'))
    {
        return Err("Внешняя ссылка SVG".into());
    }
    Ok(())
}

pub(super) fn resource(path: &Path, bytes: &[u8]) -> Result<()> {
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
    if path == Path::new("theme.json") && bytes.len() <= 2 * MB as usize {
        return Ok(());
    }
    if path.starts_with("cursors")
        && path.components().count() == 4
        && path.parent().unwrap().ends_with("cursors")
    {
        let frames = cursors::parse(bytes)?;
        if frames.is_empty() || frames.iter().any(|f| f.width > 512 || f.height > 512) {
            return Err("Размер курсора".into());
        }
        return Ok(());
    }
    if path.starts_with("fonts") && matches!(ext, "ttf" | "otf") {
        let mut db = fontdb::Database::new();
        db.load_font_data(bytes.to_vec());
        if db.faces().next().is_none() {
            return Err("Повреждённый шрифт".into());
        }
        return Ok(());
    }
    if path.starts_with("icons") || path.starts_with("cursors") {
        if path.ends_with("index.theme") && path.components().count() == 3 {
            let text = std::str::from_utf8(bytes)?;
            if !text.contains("[Icon Theme]")
                || text.contains("..")
                || text.contains('\\')
                || text.lines().any(|l| {
                    l.split_once('=').is_some_and(|(k, v)| {
                        matches!(k.trim(), "Directories" | "ScaledDirectories" | "Inherits")
                            && v.split(',').any(|s| s.trim().starts_with('/'))
                    })
                })
            {
                return Err("Некорректный index.theme".into());
            }
            return Ok(());
        }
        if ext == "txt" {
            return Ok(());
        }
    }
    if path.starts_with("icons") || path.starts_with("custom") || path.starts_with("wallpapers") {
        if ext == "png" {
            let reader =
                image::ImageReader::with_format(io::Cursor::new(bytes), image::ImageFormat::Png);
            let (w, h) = reader.into_dimensions()?;
            if u64::from(w) * u64::from(h) > 40_000_000 {
                return Err("Слишком большое изображение".into());
            }
            image::load_from_memory_with_format(bytes, image::ImageFormat::Png)?;
            return Ok(());
        }
        if ext == "svg" && !path.starts_with("wallpapers") && bytes.len() <= 2 * MB as usize {
            return svg(bytes);
        }
    }
    Err("Недопустимый ресурс или размер файла".into())
}

fn unpack(input: fs::File, root: &Path) -> Result<()> {
    let mut zip = ZipArchive::new(input)?;
    if zip.len() > 30000 {
        return Err("Более 30 000 записей".into());
    }
    let mut seen = HashSet::new();
    let mut remaining = 1024 * MB;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
        let name = std::str::from_utf8(entry.name_raw())?.to_owned();
        let dir = entry.is_dir();
        let key = name.strip_suffix('/').unwrap_or(&name);
        if key.contains('\\')
            || key.contains(':')
            || key.chars().any(char::is_control)
            || key.split('/').any(|s| s.is_empty() || s.starts_with('.'))
            || key.split('/').count() > 16
            || !seen.insert(key.to_owned())
            || !matches!(
                entry.compression(),
                CompressionMethod::Stored | CompressionMethod::Deflated
            )
            || entry
                .unix_mode()
                .is_some_and(|m| !matches!(m & 0o170000, 0 | 0o100000 | 0o040000))
        {
            return Err(format!("Недопустимая запись: {name}").into());
        }
        let path = Path::new(key);
        let target = root.join(path);
        if dir {
            fs::create_dir_all(target)?;
            continue;
        }
        let limit = remaining.min(if key == "theme.json" { 2 * MB } else { 64 * MB });
        if entry.size() > limit {
            return Err(format!("Слишком большой файл: {name}").into());
        }
        let mut bytes = Vec::new();
        (&mut entry).take(limit + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != entry.size() {
            return Err("Несовпадение размера ZIP".into());
        }
        remaining -= bytes.len() as u64;
        resource(path, &bytes).map_err(|e| format!("{name}: {e}"))?;
        fs::create_dir_all(target.parent().unwrap())?;
        fs::File::create_new(target)?.write_all(&bytes)?;
    }
    Ok(())
}

pub fn install(path: &Path) -> Result<()> {
    let data = library()?;
    fs::create_dir_all(&data)?;
    let mut input = tempfile::tempfile_in(&data)?;
    let mut hash = Sha256::new();
    let mut source = fs::File::open(path)?.take(256 * MB + 1);
    let mut buf = [0; 65536];
    loop {
        let n = source.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        input.write_all(&buf[..n])?;
    }
    if input.stream_position()? > 256 * MB {
        return Err("Архив превышает 256 МиБ".into());
    }
    input.rewind()?;
    let id = format!("{:x}", hash.finalize());
    let target = data.join(&id);
    let stage = tempfile::Builder::new()
        .prefix(".import-")
        .tempdir_in(&data)?;
    unpack(input, stage.path())?;
    let patch = Patch::load(&stage.path().join("theme.json"))?;
    let mut prefs = Preferences::default();
    let mut preview = resolve(&patch, &Theme::builtin(), &mut prefs, true)?;
    preview.wallpaper = None;
    preview.cursor_theme = None;
    let preview_file = stage.path().join("preview.json");
    write(&preview_file, &preview)?;
    uwu_preferences::read_theme(&preview_file)?;
    let icons = cursors::directory()?;
    fs::create_dir_all(&icons)?;
    let mut links = vec![];
    for kind in ["icons", "cursors"] {
        for set in children(&stage.path().join(kind)) {
            let name = set.file_name().unwrap().to_str().ok_or("Имя набора")?;
            if !set.is_dir() || !safe_name(name) {
                return Err("Недопустимое имя набора".into());
            }
            if kind == "icons"
                && !fs::read_to_string(set.join("index.theme"))?
                    .lines()
                    .any(|l| l.starts_with("Directories=") && l.len() > 12)
            {
                return Err("Нет Directories в index.theme".into());
            }
            if kind == "icons" {
                // A flat, private lookup directory avoids walking a GTK theme on each paint.
                let flat = stage.path().join("lookup").join(name);
                fs::create_dir_all(&flat)?;
                index_icons(&set, &flat)?;
            }
            if kind == "cursors" {
                if !["left_ptr", "default"]
                    .iter()
                    .any(|n| set.join("cursors").join(n).is_file())
                {
                    return Err("Нет курсора left_ptr или default".into());
                }
                fs::write(
                    set.join("index.theme"),
                    format!("[Icon Theme]\nName={name}\nInherits=default\n"),
                )?;
            }
            let dest = icons.join(label(&id, kind, name));
            let src = target.join(kind).join(name);
            if dest.symlink_metadata().is_ok() {
                if fs::read_link(&dest)? != src {
                    return Err("Конфликт имён ресурсов".into());
                }
            } else {
                links.push((src, dest))
            }
        }
    }
    let _lock = activation::lock()?;
    let fresh = !target.exists();
    if fresh {
        fs::rename(stage.path(), &target)?
    }
    for (i, (src, dest)) in links.iter().enumerate() {
        if let Err(e) = std::os::unix::fs::symlink(src, dest) {
            for (_, p) in &links[..i] {
                let _ = fs::remove_file(p);
            }
            if fresh {
                let _ = fs::rename(&target, stage.path());
            }
            return Err(e.into());
        }
    }
    Ok(())
}

fn index_icons(dir: &Path, flat: &Path) -> Result<()> {
    for child in children(dir) {
        if child.is_dir() {
            index_icons(&child, flat)?
        } else if matches!(
            child.extension().and_then(|e| e.to_str()),
            Some("svg" | "png")
        ) {
            let dest = flat.join(child.file_name().unwrap());
            if !dest.exists() {
                fs::hard_link(child, dest)?
            }
        }
    }
    Ok(())
}
