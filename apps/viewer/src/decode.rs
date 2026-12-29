//! Glycin 2. Objects stay on the worker. Only owned, premultiplied pixels cross threads.
use gtk::glib::{self, translate::*};
use std::{
    ffi::{CStr, c_char},
    path::Path,
    ptr,
};
type Obj = *mut glib::gobject_ffi::GObject;
type ErrPtr = *mut glib::ffi::GError;
#[link(name = "glycin-2")]
unsafe extern "C" {
    fn gly_loader_new(file: *mut gio::ffi::GFile) -> Obj;
    fn gly_loader_set_accepted_memory_formats(loader: Obj, formats: u32);
    fn gly_loader_load(loader: Obj, error: *mut ErrPtr) -> Obj;
    fn gly_image_get_mime_type(image: Obj) -> *const c_char;
    fn gly_image_get_width(image: Obj) -> u32;
    fn gly_image_get_height(image: Obj) -> u32;
    fn gly_frame_request_new() -> Obj;
    fn gly_frame_request_set_scale(request: Obj, width: u32, height: u32);
    fn gly_image_get_specific_frame(image: Obj, request: Obj, error: *mut ErrPtr) -> Obj;
    fn gly_image_next_frame(image: Obj, error: *mut ErrPtr) -> Obj;
    fn gly_frame_get_delay(frame: Obj) -> i64;
    fn gly_frame_get_width(frame: Obj) -> u32;
    fn gly_frame_get_height(frame: Obj) -> u32;
    fn gly_frame_get_stride(frame: Obj) -> u32;
    fn gly_frame_get_buf_bytes(frame: Obj) -> *mut glib::ffi::GBytes;
}
pub struct Frame {
    pub data: Vec<u8>,
    pub alpha: bool,
    pub width: i32,
    pub height: i32,
    pub stride: i32,
    pub delay: u64,
    pub format: String,
}
fn check(raw: Obj, error: ErrPtr) -> Result<glib::Object, String> {
    if !error.is_null() {
        let e: glib::Error = unsafe { from_glib_full(error) };
        return Err(e.to_string());
    }
    if raw.is_null() {
        return Err("Нет данных изображения".into());
    }
    // Both load and next_frame transfer full ownership.
    Ok(unsafe { from_glib_full(raw) })
}
pub fn stream(
    path: &Path,
    tx: &async_channel::Sender<Result<Frame, String>>,
) -> Result<(), String> {
    decode(path, tx, None)
}
pub fn scaled_svg(path: &Path, size: (u32, u32)) -> Result<Frame, String> {
    let (tx, rx) = async_channel::bounded(1);
    decode(path, &tx, Some(size))?;
    rx.try_recv().map_err(|e| e.to_string())?
}
fn decode(
    path: &Path,
    tx: &async_channel::Sender<Result<Frame, String>>,
    size: Option<(u32, u32)>,
) -> Result<(), String> {
    let file = gio::File::for_path(path);
    // All borrowed pointers below are scoped to their owning GObject.
    unsafe {
        let loader: glib::Object = from_glib_full(gly_loader_new(file.to_glib_none().0));
        // Native Cairo ARGB32, GLY_MEMORY_SELECTION_*_PREMULTIPLIED.
        gly_loader_set_accepted_memory_formats(
            loader.to_glib_none().0,
            if cfg!(target_endian = "little") { 1 } else { 2 },
        );
        let mut err = ptr::null_mut();
        let image = check(gly_loader_load(loader.to_glib_none().0, &mut err), err)?;
        let im = image.to_glib_none().0;
        let mime = CStr::from_ptr(gly_image_get_mime_type(im)).to_string_lossy();
        let format = if mime.starts_with("image/svg") {
            "SVG".into()
        } else {
            mime.trim_start_matches("image/")
                .trim_end_matches("+xml")
                .to_uppercase()
        };
        if u64::from(gly_image_get_width(im)) * u64::from(gly_image_get_height(im)) > 100_000_000 {
            return Err("Слишком большое изображение".into());
        }
        let mut first = true;
        loop {
            if tx.is_closed() {
                break;
            }
            let frame = if let Some((w, h)) = size {
                if format != "SVG" {
                    return Err("Изменился формат файла".into());
                }
                let request: glib::Object = from_glib_full(gly_frame_request_new());
                gly_frame_request_set_scale(request.to_glib_none().0, w, h);
                check(
                    gly_image_get_specific_frame(im, request.to_glib_none().0, &mut err),
                    err,
                )?
            } else {
                check(gly_image_next_frame(im, &mut err), err)?
            };
            let f = frame.to_glib_none().0;
            let (width, height, stride) = (
                gly_frame_get_width(f) as i32,
                gly_frame_get_height(f) as i32,
                gly_frame_get_stride(f) as i32,
            );
            let bytes: glib::Bytes = from_glib_none(gly_frame_get_buf_bytes(f));
            if width <= 0
                || height <= 0
                || i64::from(stride) < 4 * i64::from(width)
                || i64::from(stride) * i64::from(height) > bytes.len() as i64
            {
                return Err("Некорректный кадр".into());
            }
            let delay = gly_frame_get_delay(f).max(0) as u64;
            let alpha = first
                && size.is_none()
                && bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|p| p[if cfg!(target_endian = "little") { 3 } else { 0 }] != 255);
            first = false;
            let data = bytes.to_vec();
            drop(bytes);
            drop(frame);
            if tx
                .send_blocking(Ok(Frame {
                    data,
                    alpha,
                    width,
                    height,
                    stride,
                    delay,
                    format: format.clone(),
                }))
                .is_err()
                || delay == 0
                || size.is_some()
            {
                break;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn png() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample.png");
        image::RgbaImage::from_pixel(17, 11, image::Rgba([120, 80, 40, 255]))
            .save(&path)
            .unwrap();
        let (tx, rx) = async_channel::bounded(1);
        stream(&path, &tx).unwrap();
        let f = rx.recv_blocking().unwrap().unwrap();
        assert_eq!((f.width, f.height, f.delay), (17, 11, 0));
        assert_eq!(f.format, "PNG");
        assert!(!f.alpha);
        let expected = if cfg!(target_endian = "little") {
            [40, 80, 120, 255]
        } else {
            [255, 120, 80, 40]
        };
        assert_eq!(&f.data[..4], &expected);
    }
}
#[cfg(test)]
mod playback {
    use super::*;
    #[test]
    fn gif_frames_and_timing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("two.gif");
        let mut bytes = b"GIF89a\x01\0\x01\0\x80\0\0\xff\0\0\0\0\xff".to_vec();
        for (index, delay) in [(0, 5), (1, 8)] {
            bytes.extend_from_slice(&[
                33,
                249,
                4,
                0,
                delay,
                0,
                0,
                0,
                44,
                0,
                0,
                0,
                0,
                1,
                0,
                1,
                0,
                0,
                2,
                2,
                68 + index * 8,
                1,
                0,
            ]);
        }
        bytes.push(59);
        std::fs::write(&path, bytes).unwrap();
        let (tx, rx) = async_channel::bounded(1);
        let worker = std::thread::spawn(move || stream(&path, &tx));
        let a = rx.recv_blocking().unwrap().unwrap();
        let b = rx.recv_blocking().unwrap().unwrap();
        rx.close();
        worker.join().unwrap().unwrap();
        assert_ne!(a.data, b.data);
        assert_eq!((a.delay, b.delay), (50_000, 80_000));
    }
    #[test]
    fn svg_alpha() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("alpha.svg");
        std::fs::write(&path,r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect width="2" height="4" fill="red" opacity=".5"/></svg>"#).unwrap();
        let (tx, rx) = async_channel::bounded(1);
        stream(&path, &tx).unwrap();
        let f = rx.recv_blocking().unwrap().unwrap();
        assert_eq!(f.width, 4);
        assert!(f.alpha);
        let large = scaled_svg(&path, (40, 40)).unwrap();
        assert_eq!((large.width, large.height), (40, 40));
        assert_eq!(&f.data[0..4], &[0, 0, 128, 128]);
        assert_eq!(&f.data[8..12], &[0; 4]);
    }
}
