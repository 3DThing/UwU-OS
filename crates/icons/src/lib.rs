pub mod thumbnails;
use image::RgbaImage;

pub fn fit(image: RgbaImage, size: u32) -> RgbaImage {
    let scale = f64::from(size) / f64::from(image.width().max(image.height()));
    let mut image = image::imageops::resize(
        &image,
        (f64::from(image.width()) * scale).round().max(1.0) as u32,
        (f64::from(image.height()) * scale).round().max(1.0) as u32,
        image::imageops::FilterType::Triangle,
    );
    for pixel in image.pixels_mut() {
        let alpha = u16::from(pixel[3]);
        for channel in &mut pixel.0[..3] {
            *channel = (u16::from(*channel) * alpha / 255) as u8;
        }
    }
    image
}

pub fn named_icon(name: &str, theme: &str, size: u32) -> Option<RgbaImage> {
    use std::{
        fs,
        path::{Path, PathBuf},
    };
    if name.is_empty() {
        return None;
    }
    let mut candidates = Vec::new();
    if Path::new(name).is_absolute() {
        candidates.push(PathBuf::from(name));
    } else if !name.contains('/') && name.len() < 256 {
        let names = ["png", "svg"].map(|extension| format!("{name}.{extension}"));
        let dirs = std::env::var_os("XDG_DATA_DIRS")
            .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        let home = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share"))
            });
        for base in home.into_iter().chain(std::env::split_paths(&dirs)) {
            for file in &names {
                candidates.push(base.join("pixmaps").join(file));
            }
            for collection in ["hicolor", "Adwaita", "Papirus"] {
                for directory_size in [
                    "24x24", "22x22", "32x32", "48x48", "16x16", "scalable", "symbolic", "64x64",
                    "128x128", "256x256", "512x512",
                ] {
                    for category in ["apps", "status", "actions", "devices"] {
                        for file in &names {
                            candidates.push(
                                base.join("icons")
                                    .join(collection)
                                    .join(directory_size)
                                    .join(category)
                                    .join(file),
                            );
                        }
                    }
                }
            }
        }
        if Path::new(theme).is_absolute() {
            for dir in [Path::new(theme).join("Set"), PathBuf::from(theme)] {
                for file in names.iter().rev() {
                    candidates.insert(0, dir.join(file));
                }
            }
        }
    }
    for path in candidates {
        if !fs::metadata(&path).is_ok_and(|info| info.is_file() && info.len() <= 2_000_000) {
            continue;
        }
        match path.extension().and_then(|ext| ext.to_str()) {
            Some("svg") => {
                let Ok(data) = fs::read(&path) else { continue };
                if let Some(icon) = render_svg(&data, size) {
                    return Some(icon);
                }
            }
            Some("png") => {
                let Ok(mut reader) = image::ImageReader::open(&path) else {
                    continue;
                };
                reader.set_format(image::ImageFormat::Png);
                let mut limits = image::Limits::default();
                limits.max_image_width = Some(1024);
                limits.max_image_height = Some(1024);
                reader.limits(limits);
                if let Ok(image) = reader.decode() {
                    return Some(fit(image.into_rgba8(), size));
                }
            }
            _ => {}
        }
    }
    None
}

use std::path::Path;

use gio::{
    glib::translate::{ToGlibPtr, from_glib_full},
    prelude::*,
};

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum Icon {
    Theme(&'static str),
    FileType(String),
    Installed(String),
}

impl Icon {
    pub fn file(file: &gio::File, directory: bool) -> Self {
        let path = file.path();
        if directory {
            use gio::glib::UserDirectory::{Desktop, Music, Pictures, Videos};
            if path.as_deref() == Some(Path::new("/")) {
                return Self::Theme("drive-harddisk");
            }
            if path.as_deref() == Some(gio::glib::home_dir().as_path()) {
                return Self::Theme("uwu-os");
            }
            let icon = [
                (Desktop, "computer"),
                (Music, "folder-music"),
                (Pictures, "folder-pictures"),
                (Videos, "folder-videos"),
            ]
            .into_iter()
            .find_map(|(kind, name)| {
                gio::glib::user_special_dir(kind)
                    .filter(|directory| directory != &gio::glib::home_dir())
                    .filter(|directory| path.as_ref() == Some(directory))
                    .map(|_| name)
            })
            .unwrap_or("folder");
            return Self::Theme(icon);
        }
        let name = path.or_else(|| file.basename());
        if name
            .as_deref()
            .and_then(Path::extension)
            .is_some_and(|ext| ext == "desktop")
        {
            return Self::application(file.path().as_deref(), None);
        }
        let Some(name) = name.as_deref() else {
            return Self::Theme("text-plain");
        };
        // GIO interprets a non-null empty buffer as the contents of an empty file.
        // Pass a null data pointer to guess from the filename without reading it.
        let mime: gio::glib::GString = unsafe {
            from_glib_full(gio::ffi::g_content_type_guess(
                name.to_glib_none().0,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
            ))
        };
        Self::FileType(mime.replace('/', "-"))
    }

    pub fn application(path: Option<&Path>, id: Option<&str>) -> Self {
        let entry = if let Some(path) = path {
            gio::DesktopAppInfo::from_filename(path)
        } else {
            id.and_then(|id| gio::DesktopAppInfo::new(&format!("{id}.desktop")))
        };
        let entry_id = entry.as_ref().and_then(|entry| entry.id());
        let id = id
            .or(entry_id.as_deref())
            .or_else(|| {
                path.and_then(Path::file_name)
                    .and_then(|name| name.to_str())
            })
            .unwrap_or_default();
        let icon = match id
            .strip_suffix(".desktop")
            .unwrap_or(id)
            .to_ascii_lowercase()
            .as_str()
        {
            "org.uwuos.viewer" | "uwu-viewer" => Some("image-viewer"),
            "org.uwuos.files" | "uwu-files" => Some("folder"),
            "org.uwuos.terminal" | "uwu-terminal" => Some("utilities-terminal"),
            "org.uwuos.settings" | "uwu-settings" => Some("preferences-system"),
            _ => None,
        };
        if let Some(icon) = icon {
            return Self::Theme(icon);
        }
        entry
            .and_then(|entry| entry.string("Icon"))
            .map_or(Self::Theme("applications-other"), |name| {
                Self::Installed(name.into())
            })
    }

    /// The rendered pixels use premultiplied alpha, as required by the compositor.
    pub fn render(&self, theme: Option<&Path>, size: u32) -> Option<RgbaImage> {
        let (name, fallback) = match self {
            Self::Theme(name) => (*name, *name),
            Self::FileType(name) => (name.as_str(), file_type_artwork(name)),
            Self::Installed(name) => (name.as_str(), "applications-other"),
        };
        theme_override(theme, name, size)
            .or_else(|| {
                if matches!(self, Self::Installed(_)) {
                    builtin(name)
                        .and_then(|data| render_svg(data, size))
                        .or_else(|| named_icon(name, "", size))
                } else {
                    None
                }
            })
            .or_else(|| {
                (name != fallback)
                    .then(|| theme_override(theme, fallback, size))
                    .flatten()
            })
            .or_else(|| render_svg(builtin(fallback)?, size))
    }
}

fn file_type_artwork(name: &str) -> &'static str {
    match name {
        "application-pdf" => "application-pdf",
        "application-json"
        | "application-xml"
        | "application-javascript"
        | "text-javascript"
        | "text-html"
        | "text-css"
        | "text-x-python"
        | "text-x-rust"
        | "application-x-shellscript" => "text-x-script",
        "text-csv"
        | "application-vnd.ms-excel"
        | "application-vnd.oasis.opendocument.spreadsheet"
        | "application-vnd.openxmlformats-officedocument.spreadsheetml.sheet" => {
            "x-office-spreadsheet"
        }
        "application-msword"
        | "application-vnd.oasis.opendocument.text"
        | "application-vnd.openxmlformats-officedocument.wordprocessingml.document" => {
            "x-office-document"
        }
        name if name.starts_with("audio-") => "audio-x-generic",
        name if name.starts_with("video-") => "video-x-generic",
        name if name.starts_with("image-") => "image-x-generic",
        name if name.contains("zip")
            || name.ends_with("-tar")
            || name.ends_with("-rar")
            || name.ends_with("-zstd")
            || name.ends_with("-lzip") =>
        {
            "package-x-generic"
        }
        _ => "text-plain",
    }
}

fn theme_override(directory: Option<&Path>, name: &str, size: u32) -> Option<RgbaImage> {
    let directory = directory?;
    if name.is_empty() || name.contains('/') || name.len() >= 256 {
        return None;
    }
    for subdir in ["", "Set"] {
        for extension in ["svg", "png"] {
            let path = directory.join(subdir).join(format!("{name}.{extension}"));
            if path.is_file()
                && let Some(icon) = path.to_str().and_then(|path| named_icon(path, "", size))
            {
                return Some(icon);
            }
        }
    }
    None
}

fn render_svg(data: &[u8], size: u32) -> Option<RgbaImage> {
    let tree = resvg::usvg::Tree::from_data(data, &Default::default()).ok()?;
    let scale = size as f32 / tree.size().width().max(tree.size().height());
    let width = (tree.size().width() * scale).round().max(1.0) as u32;
    let height = (tree.size().height() * scale).round().max(1.0) as u32;
    let mut image = resvg::tiny_skia::Pixmap::new(width, height)?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut image.as_mut(),
    );
    RgbaImage::from_raw(width, height, image.take())
}

pub fn builtin(name: &str) -> Option<&'static [u8]> {
    macro_rules! pinkpie {
        ($($name:literal),+ $(,)?) => {
            match name {
                $($name => Some(include_bytes!(concat!("../../../Design/PinkPie/Icons/", $name, ".svg"))),)+
                _ => None,
            }
        };
    }
    pinkpie!(
        "application-pdf",
        "audio-x-generic",
        "video-x-generic",
        "image-viewer",
        "archive-manager",
        "web-browser",
        "applications-other",
        "computer",
        "drive-harddisk",
        "drive-removable-media",
        "folder",
        "folder-music",
        "folder-pictures",
        "folder-videos",
        "image-x-generic",
        "package-x-generic",
        "preferences-system",
        "system-users",
        "text-plain",
        "text-x-script",
        "user-trash",
        "user-trash-full",
        "utilities-terminal",
        "uwu-os",
        "x-office-document",
        "x-office-spreadsheet",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filename_guess_keeps_image_and_json_types_without_file_contents() {
        for (filename, artwork) in [
            ("image.png", "image-x-generic"),
            ("data.json", "text-x-script"),
        ] {
            let file = gio::File::for_path(filename);
            assert_eq!(
                Icon::file(&file, false).render(None, 48),
                Icon::Theme(artwork).render(None, 48)
            );
            assert_ne!(
                Icon::file(&file, false).render(None, 48),
                Icon::Theme("text-plain").render(None, 48)
            );
        }
    }
}
