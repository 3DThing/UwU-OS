//! Shared local media previews. Decode off the UI/render threads.
use gdk_pixbuf::{Colorspace, Pixbuf};
use gio::glib;
use std::{
    path::Path,
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Image,
    Video,
}

pub fn kind(path: &Path) -> Option<Kind> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" | "jpg" | "jpeg" | "jpe" | "gif" | "bmp" | "webp" | "tif" | "tiff" | "svg"
        | "svgz" | "ico" | "avif" | "heic" | "heif" | "jxl" => Some(Kind::Image),
        "mp4" | "m4v" | "mkv" | "webm" | "mov" | "avi" | "mpeg" | "mpg" | "wmv" | "ogv" | "flv"
        | "3gp" | "ts" | "m2ts" => Some(Kind::Video),
        _ => None,
    }
}

pub struct Pixels {
    bytes: Vec<u8>,
    alpha: bool,
    width: i32,
    height: i32,
    stride: i32,
}

impl Pixels {
    /// Center the preview in the same premultiplied RGBA canvas as shell icons.
    pub fn into_icon(self, size: u32) -> Option<image::RgbaImage> {
        let w = u32::try_from(self.width).ok()?;
        let h = u32::try_from(self.height).ok()?;
        let stride = usize::try_from(self.stride).ok()?;
        if w == 0 || h == 0 || w > size || h > size {
            return None;
        }
        let channels = if self.alpha { 4 } else { 3 };
        let mut canvas = image::RgbaImage::new(size, size);
        let (left, top) = ((size - w) / 2, (size - h) / 2);
        for y in 0..h {
            let start = (y as usize).checked_mul(stride)?;
            let end = start.checked_add(w as usize * channels)?;
            for (x, pixel) in self
                .bytes
                .get(start..end)?
                .chunks_exact(channels)
                .enumerate()
            {
                let alpha = if self.alpha { pixel[3] } else { 255 };
                let premultiply = |value| (u16::from(value) * u16::from(alpha) / 255) as u8;
                canvas.put_pixel(
                    left + x as u32,
                    top + y,
                    image::Rgba([
                        premultiply(pixel[0]),
                        premultiply(pixel[1]),
                        premultiply(pixel[2]),
                        alpha,
                    ]),
                );
            }
        }
        Some(canvas)
    }

    pub fn pixbuf(self) -> Pixbuf {
        Pixbuf::from_bytes(
            &glib::Bytes::from_owned(self.bytes),
            Colorspace::Rgb,
            self.alpha,
            8,
            self.width,
            self.height,
            self.stride,
        )
    }
}

pub fn decode(
    path: &Path,
    kind: Kind,
    size: i32,
    generation: &AtomicU64,
    revision: u64,
) -> Option<Pixels> {
    if generation.load(Ordering::Relaxed) != revision || !path.metadata().ok()?.is_file() {
        return None;
    }
    let size = size.clamp(16, 128);
    let pixbuf = match kind {
        Kind::Image => {
            let pixbuf = Pixbuf::from_file_at_scale(path, size, size, true).ok()?;
            pixbuf.apply_embedded_orientation().unwrap_or(pixbuf)
        }
        Kind::Video => {
            let output = tempfile::Builder::new().suffix(".png").tempfile().ok()?;
            let mut child = Command::new("ffmpegthumbnailer")
                .arg("-i")
                .arg(path)
                .arg("-o")
                .arg(output.path())
                .arg("-s")
                .arg(size.to_string())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .ok()?;
            let started = Instant::now();
            let success = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break status.success(),
                    Ok(None)
                        if started.elapsed() < Duration::from_secs(8)
                            && generation.load(Ordering::Relaxed) == revision =>
                    {
                        std::thread::sleep(Duration::from_millis(40));
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break false;
                    }
                }
            };
            if !success {
                return None;
            }
            Pixbuf::from_file_at_scale(output.path(), size, size, true).ok()?
        }
    };
    Some(Pixels {
        bytes: pixbuf.read_pixel_bytes().as_ref().to_vec(),
        alpha: pixbuf.has_alpha(),
        width: pixbuf.width(),
        height: pixbuf.height(),
        stride: pixbuf.rowstride(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shell_icon_centers_and_premultiplies_alpha() {
        let pixels = Pixels {
            bytes: vec![200, 100, 50, 128],
            alpha: true,
            width: 1,
            height: 1,
            stride: 4,
        };
        let icon = pixels.into_icon(3).unwrap();
        assert_eq!(icon.get_pixel(1, 1).0, [100, 50, 25, 128]);
        assert_eq!(icon.get_pixel(0, 0).0, [0; 4]);
    }

    #[test]
    fn recognizes_media_case_insensitively() {
        assert_eq!(kind(Path::new("a.JPG")), Some(Kind::Image));
        assert_eq!(kind(Path::new("a.MKV")), Some(Kind::Video));
        assert_eq!(kind(Path::new("a.txt")), None);
    }
}
