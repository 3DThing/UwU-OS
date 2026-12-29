pub mod launcher;
pub mod video;
use std::{
    fs,
    io::{self, Write},
    path::PathBuf,
};

use gio::glib::{self, UserDirectory};
use image::{ImageEncoder, codecs::png::PngEncoder};

pub const DESKTOP_ID: &str = "org.uwuos.Screenshot";

pub fn destination(video: bool) -> io::Result<PathBuf> {
    let directory = if video {
        UserDirectory::Videos
    } else {
        UserDirectory::Pictures
    };
    let path = glib::user_special_dir(directory)
        .unwrap_or_else(glib::home_dir)
        .join("UwU Screenshot");
    fs::create_dir_all(&path)?;
    Ok(path)
}

pub(crate) fn preserve_capture(file: tempfile::NamedTempFile, error: io::Error) -> io::Error {
    if !file.as_file().metadata().is_ok_and(|info| info.len() > 0) {
        return error;
    }
    let _ = file.as_file().sync_all();
    match file.keep() {
        Ok((_, path)) => io::Error::other(format!("{error}; частичные данные: {}", path.display())),
        Err(problem) => io::Error::other(format!(
            "{error}; не удалось сохранить частичные данные: {problem}"
        )),
    }
}

pub fn publish(mut file: tempfile::NamedTempFile, extension: &str) -> io::Result<PathBuf> {
    if let Err(error) = file.as_file_mut().sync_all() {
        return Err(preserve_capture(file, error));
    }
    let directory = file
        .path()
        .parent()
        .expect("capture has a destination")
        .to_owned();
    let stamp = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S").to_string();
    for index in 0.. {
        let name = if index == 0 {
            stamp.clone()
        } else {
            format!("{stamp}-{index}")
        };
        let path = directory.join(format!("{name}.{extension}"));
        match file.persist_noclobber(&path) {
            Ok(_) => return Ok(path),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => file = error.file,
            Err(error) => return Err(preserve_capture(error.file, error.error)),
        }
    }
    unreachable!()
}

pub fn save_png(width: u32, height: u32, rgba: &[u8]) -> io::Result<(PathBuf, Vec<u8>)> {
    let mut file = tempfile::NamedTempFile::new_in(destination(false)?)?;
    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(rgba, width, height, image::ExtendedColorType::Rgba8)
        .map_err(io::Error::other)?;
    file.write_all(&png)?;
    Ok((publish(file, "png")?, png))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failed_capture_keeps_nonempty_data() {
        let root = tempfile::tempdir().unwrap();
        let mut file = tempfile::NamedTempFile::new_in(root.path()).unwrap();
        let path = file.path().to_owned();
        file.write_all(b"partial video").unwrap();
        let error = preserve_capture(file, io::Error::other("encoder failed"));
        assert_eq!(fs::read(&path).unwrap(), b"partial video");
        assert!(error.to_string().contains(&path.display().to_string()));
    }
}
