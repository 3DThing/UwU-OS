//! Decode untrusted notification media outside the compositor thread.
use super::model::{Media, Notification, clean};
use image::{Rgba, RgbaImage};
use std::{collections::HashMap, path::Path, sync::Arc};
use zbus::zvariant::OwnedValue;

const SIZE: u32 = 64;
const MAX_DIM: usize = 1024;
const MAX_BYTES: usize = 4 * 1024 * 1024;
const CACHE_CAPACITY: usize = 64;
type RawImage = (i32, i32, i32, bool, i32, i32, Vec<u8>);

pub(super) fn bounded_reference(value: &str) -> String {
    // Reject rather than truncate a path or icon name into a different reference.
    if value.len() > 4096 || value.chars().any(char::is_control) {
        String::new()
    } else {
        value.to_owned()
    }
}

fn string_hint(hints: &HashMap<String, OwnedValue>, names: &[&str]) -> String {
    names
        .iter()
        .filter_map(|name| hints.get(*name))
        .filter_map(|value| <&str>::try_from(value).ok())
        .map(bounded_reference)
        .find(|value| !value.is_empty())
        .unwrap_or_default()
}

fn decode_raw(
    (width, height, stride, alpha, bits, channels, bytes): RawImage,
) -> Option<RgbaImage> {
    let (w, h, stride, channels) = (
        usize::try_from(width).ok()?,
        usize::try_from(height).ok()?,
        usize::try_from(stride).ok()?,
        usize::try_from(channels).ok()?,
    );
    if w == 0
        || h == 0
        || w > MAX_DIM
        || h > MAX_DIM
        || bits != 8
        || channels != if alpha { 4 } else { 3 }
        || bytes.len() > MAX_BYTES
    {
        return None;
    }
    let row = w.checked_mul(channels)?;
    let needed = (h - 1).checked_mul(stride)?.checked_add(row)?;
    if stride < row || needed > bytes.len() {
        return None;
    }
    let mut rgba = RgbaImage::new(w as u32, h as u32);
    for y in 0..h {
        for (x, pixel) in bytes[y * stride..y * stride + row]
            .chunks_exact(channels)
            .enumerate()
        {
            rgba.put_pixel(
                x as u32,
                y as u32,
                Rgba([
                    pixel[0],
                    pixel[1],
                    pixel[2],
                    if alpha { pixel[3] } else { 255 },
                ]),
            );
        }
    }
    Some(uwu_icons::fit(rgba, SIZE))
}

fn raw_hint(hints: &mut HashMap<String, OwnedValue>, keys: &[&str]) -> Option<Arc<RgbaImage>> {
    keys.iter()
        .filter_map(|key| hints.remove(*key))
        .filter_map(|value| RawImage::try_from(value).ok())
        .find_map(decode_raw)
        .map(Arc::new)
}

pub(super) fn from_hints(hints: &mut HashMap<String, OwnedValue>) -> Media {
    Media {
        desktop_entry: string_hint(hints, &["desktop-entry"]),
        origin: clean(&string_hint(hints, &["x-kde-origin-name"]), 128),
        image_path: string_hint(hints, &["image-path", "image_path"]),
        image: raw_hint(hints, &["image-data", "image_data"]),
        legacy_image: raw_hint(hints, &["icon_data"]),
    }
}

pub(super) fn has_media(data: &Notification) -> bool {
    !data.app_icon.is_empty()
        || !data.media.desktop_entry.is_empty()
        || (!data.app_name.is_empty() && data.app_name != "notify-send")
        || !data.media.image_path.is_empty()
        || data.media.image.is_some()
        || data.media.legacy_image.is_some()
}

fn local_reference(value: &str) -> Option<String> {
    if value.is_empty() {
        return None;
    }
    if value.starts_with("file:///") || value.starts_with("file://localhost/") {
        let (path, _) = gio::glib::filename_from_uri(value).ok()?;
        if !path.is_absolute() {
            return None;
        }
        return path.to_str().map(str::to_owned);
    }
    if value.contains("://") || (!Path::new(value).is_absolute() && value.contains('/')) {
        return None;
    }
    Some(value.to_owned())
}

fn desktop_icon(id: &str) -> Option<String> {
    if id.is_empty() || id.len() > 255 || id.contains('/') || id.contains('\\') {
        return None;
    }
    let id = id.strip_suffix(".desktop").unwrap_or(id);
    gio::DesktopAppInfo::new(&format!("{id}.desktop"))?
        .string("Icon")
        .map(|s| s.to_string())
}

#[derive(Default)]
pub(super) struct IconCache {
    named: HashMap<(String, String), Option<Arc<RgbaImage>>>,
}

impl IconCache {
    fn load(&mut self, value: &str, theme: &str) -> Option<Arc<RgbaImage>> {
        let reference = local_reference(value)?;
        // Temporary files/avatars may change at the same path. Never cache them.
        if Path::new(&reference).is_absolute() {
            return uwu_icons::named_icon(&reference, theme, SIZE).map(Arc::new);
        }
        let key = (theme.to_owned(), reference.clone());
        if let Some(icon) = self.named.get(&key) {
            return icon.clone();
        }
        let icon = uwu_icons::named_icon(&reference, theme, SIZE).map(Arc::new);
        if self.named.len() >= CACHE_CAPACITY {
            self.named.clear();
        }
        self.named.insert(key, icon.clone());
        icon
    }

    fn load_name(&mut self, value: &str, theme: &str) -> Option<Arc<RgbaImage>> {
        if value.contains('/') || value.contains('\\') || value.chars().any(char::is_control) {
            return None;
        }
        self.load(value, theme)
    }

    pub fn resolve(&mut self, data: &Notification, theme: &str) -> Option<RgbaImage> {
        let app = self
            .load(&data.app_icon, theme)
            .or_else(|| {
                desktop_icon(&data.media.desktop_entry).and_then(|name| self.load(&name, theme))
            })
            .or_else(|| {
                self.load_name(
                    data.media
                        .desktop_entry
                        .strip_suffix(".desktop")
                        .unwrap_or(&data.media.desktop_entry),
                    theme,
                )
            })
            .or_else(|| desktop_icon(&data.app_name).and_then(|name| self.load(&name, theme)))
            .or_else(|| self.load_name(&data.app_name.to_ascii_lowercase(), theme));
        let picture = data
            .media
            .image
            .clone()
            .or_else(|| self.load(&data.media.image_path, theme))
            .or_else(|| data.media.legacy_image.clone());
        match (picture, app) {
            (Some(picture), Some(app)) if picture != app => Some(with_badge(&picture, &app)),
            (Some(picture), _) => Some(square(&picture)),
            (None, Some(app)) => Some(square(&app)),
            _ => None,
        }
    }
}

fn square(image: &RgbaImage) -> RgbaImage {
    let mut canvas = RgbaImage::new(SIZE, SIZE);
    image::imageops::replace(
        &mut canvas,
        image,
        i64::from((SIZE - image.width()) / 2),
        i64::from((SIZE - image.height()) / 2),
    );
    canvas
}

/// Both input images already use premultiplied alpha. Composite the application
/// badge onto the supplied site/avatar image without a second GPU texture.
fn with_badge(picture: &RgbaImage, app: &RgbaImage) -> RgbaImage {
    let mut canvas = square(picture);
    let extent = SIZE * 3 / 8;
    let app = square(app);
    let badge =
        image::imageops::resize(&app, extent, extent, image::imageops::FilterType::Triangle);
    for (x, y, src) in badge.enumerate_pixels() {
        let dst = canvas.get_pixel_mut(SIZE - extent + x, SIZE - extent + y);
        let inverse = 255 - u16::from(src[3]);
        for i in 0..4 {
            dst[i] = (u16::from(src[i]) + u16::from(dst[i]) * inverse / 255).min(255) as u8;
        }
    }
    canvas
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn raw_rgb_accepts_padded_rows_without_final_padding() {
        let image = decode_raw((1, 2, 4, false, 8, 3, vec![255, 0, 0, 99, 0, 255, 0])).unwrap();
        assert_eq!(image.dimensions(), (32, 64));
        assert_eq!(*image.get_pixel(0, 0), Rgba([255, 0, 0, 255]));
        assert_eq!(*image.get_pixel(0, 63), Rgba([0, 255, 0, 255]));
    }
    #[test]
    fn raw_rgba_is_premultiplied() {
        let image = decode_raw((1, 1, 4, true, 8, 4, vec![200, 100, 50, 128])).unwrap();
        assert_eq!(*image.get_pixel(0, 0), Rgba([100, 50, 25, 128]));
    }
    #[test]
    fn malformed_images_are_rejected() {
        for raw in [
            (2, 2, 3, false, 8, 3, vec![0; 12]),
            (1, 1, 4, true, 8, 3, vec![0; 4]),
            (1025, 1, 4100, true, 8, 4, vec![0; 4100]),
            (2, 2, 8, true, 8, 4, vec![0; 15]),
            (1, 1, 4, true, 16, 4, vec![0; 4]),
            (1, 1, -1, true, 8, 4, vec![0; 4]),
        ] {
            assert!(decode_raw(raw).is_none());
        }
    }
    #[test]
    fn only_local_paths_and_theme_names_are_accepted() {
        assert_eq!(
            local_reference("file:///tmp/site%20icon.png").as_deref(),
            Some("/tmp/site icon.png")
        );
        assert_eq!(local_reference("telegram").as_deref(), Some("telegram"));
        assert!(local_reference("https://example.com/avatar.png").is_none());
        assert!(local_reference("file://remote/tmp/icon.png").is_none());
        assert!(local_reference("../icon.png").is_none());
        assert!(bounded_reference(&"x".repeat(4097)).is_empty());
    }
    #[test]
    fn badge_preserves_square_and_premultiplication() {
        let picture = RgbaImage::from_pixel(SIZE, SIZE, Rgba([255, 0, 0, 255]));
        let app = RgbaImage::from_pixel(SIZE, SIZE, Rgba([0, 0, 255, 255]));
        let result = with_badge(&picture, &app);
        assert_eq!(*result.get_pixel(0, 0), Rgba([255, 0, 0, 255]));
        assert_eq!(
            *result.get_pixel(SIZE - 1, SIZE - 1),
            Rgba([0, 0, 255, 255])
        );
    }
}
