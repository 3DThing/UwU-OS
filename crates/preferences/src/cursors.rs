use std::{
    io,
    path::{Path, PathBuf},
};

pub fn directory() -> io::Result<PathBuf> {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .ok_or_else(|| io::Error::other("Missing data directory"))?;
    Ok(data.join("icons"))
}
/// Install a standard Xcursor directory without executing theme-supplied code.
pub fn install(source: &Path) -> io::Result<PathBuf> {
    install_into(source, &directory()?)
}
fn install_into(source: &Path, parent: &Path) -> io::Result<PathBuf> {
    let source = source.canonicalize()?;
    let cursors = source.join("cursors");
    let name = source
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| {
            !name.starts_with('.')
                && name.len() <= 128
                && !name
                    .chars()
                    .any(|ch| ch.is_control() || matches!(ch, '[' | ']'))
        })
        .ok_or_else(|| io::Error::other("Некорректное имя темы"))?;
    let target = parent.join(name);
    if target.exists() {
        return Err(io::Error::other("Тема с таким именем уже установлена"));
    }
    std::fs::create_dir_all(parent)?;
    let temporary = tempfile::tempdir_in(parent)?;
    std::fs::create_dir(temporary.path().join("cursors"))?;
    let mut total = 0u64;
    let mut count = 0;
    for entry in std::fs::read_dir(&cursors)? {
        let entry = entry?;
        let path = entry.path().canonicalize()?;
        if !path.starts_with(&source) || !path.is_file() {
            return Err(io::Error::other("Ссылка курсора выходит за пределы темы"));
        }
        total += path.metadata()?.len();
        count += 1;
        if total > 64 * 1024 * 1024 || count > 2048 {
            return Err(io::Error::other("Тема курсоров слишком велика"));
        }
        let bytes = std::fs::read(path)?;
        let images = parse(&bytes)?;
        if images.is_empty()
            || images
                .iter()
                .any(|image| image.width > 512 || image.height > 512)
        {
            return Err(io::Error::other("Некорректный размер курсора"));
        }
        std::fs::write(
            temporary.path().join("cursors").join(entry.file_name()),
            bytes,
        )?;
    }
    if !temporary.path().join("cursors/left_ptr").is_file()
        && !temporary.path().join("cursors/default").is_file()
    {
        return Err(io::Error::other(
            "Тема должна содержать default или left_ptr",
        ));
    }
    std::fs::write(
        temporary.path().join("index.theme"),
        format!("[Icon Theme]\nName={name}\nInherits=default\n"),
    )?;
    std::fs::rename(temporary.path(), &target)?;
    Ok(target)
}

/// Check allocation bounds before handing untrusted theme data to the parser.
pub fn parse(bytes: &[u8]) -> io::Result<Vec<xcursor::parser::Image>> {
    let invalid = || io::Error::other("Некорректный или слишком большой Xcursor");
    let word = |offset: usize| -> io::Result<u32> {
        Ok(u32::from_le_bytes(
            bytes
                .get(offset..offset + 4)
                .ok_or_else(invalid)?
                .try_into()
                .map_err(|_| invalid())?,
        ))
    };
    if bytes.len() > 16 * 1024 * 1024 || bytes.get(..4) != Some(b"Xcur") {
        return Err(invalid());
    }
    let header = word(4)? as usize;
    let count = word(12)? as usize;
    if header < 16
        || count > 256
        || header
            .checked_add(count * 12)
            .is_none_or(|end| end > bytes.len())
    {
        return Err(invalid());
    }
    let mut decoded = 0usize;
    for index in 0..count {
        let entry = header + index * 12;
        if word(entry)? != 0xfffd0002 {
            continue;
        }
        let offset = word(entry + 8)? as usize;
        let width = word(offset + 16)? as usize;
        let height = word(offset + 20)? as usize;
        if width == 0 || height == 0 || width > 512 || height > 512 {
            return Err(invalid());
        }
        let size = width * height * 4;
        decoded += size;
        if decoded > 32 * 1024 * 1024
            || offset
                .checked_add(36 + size)
                .is_none_or(|end| end > bytes.len())
        {
            return Err(invalid());
        }
    }
    let images = xcursor::parser::parse_xcursor(bytes).ok_or_else(invalid)?;
    if images.is_empty() {
        return Err(invalid());
    }
    Ok(images)
}

pub const BUILTIN: &str = "UwU-PinkPie";
/// Encode one premultiplied RGBA frame as a standard little-endian Xcursor.
pub fn encode(width: u32, height: u32, hotspot: (u32, u32), rgba: &[u8]) -> io::Result<Vec<u8>> {
    if width == 0
        || height == 0
        || width > 512
        || height > 512
        || hotspot.0 >= width
        || hotspot.1 >= height
        || rgba.len() != (width * height * 4) as usize
    {
        return Err(io::Error::other("Invalid cursor frame"));
    }
    let mut bytes = b"Xcur".to_vec();
    for word in [
        16, 0x10000, 1, 0xfffd0002, width, 28, 36, 0xfffd0002, width, 1, width, height, hotspot.0,
        hotspot.1, 100,
    ] {
        bytes.extend(word.to_le_bytes());
    }
    for pixel in rgba.as_chunks::<4>().0 {
        bytes.extend([pixel[2], pixel[1], pixel[0], pixel[3]]);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn cursor(width: u32) -> Vec<u8> {
        let mut bytes = b"Xcur".to_vec();
        for word in [
            16, 0x10000, 1, 0xfffd0002, 32, 28, 36, 0xfffd0002, 32, 1, width, 1, 0, 0, 100,
            0xff123456,
        ] {
            bytes.extend(word.to_le_bytes());
        }
        bytes
    }
    #[test]
    fn validates_pixels_before_parser_allocations() {
        assert_eq!(parse(&cursor(1)).unwrap()[0].width, 1);
        assert!(parse(&cursor(32767)).is_err());
        assert!(parse(&cursor(512)).is_err());
        assert!(parse(b"Xcur").is_err());
    }
    #[test]
    fn installs_aliases_as_independent_files_and_rejects_escape() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("Theme");
        std::fs::create_dir_all(source.join("cursors")).unwrap();
        let bytes = encode(1, 1, (0, 0), &[0x12, 0x34, 0x56, 255]).unwrap();
        std::fs::write(source.join("cursors/default"), &bytes).unwrap();
        std::os::unix::fs::symlink("default", source.join("cursors/left_ptr")).unwrap();
        let target = install_into(&source, &root.path().join("icons")).unwrap();
        assert_eq!(
            std::fs::read(target.join("cursors/left_ptr")).unwrap(),
            bytes
        );
        assert!(!target.join("cursors/left_ptr").is_symlink());
        assert!(install_into(&source, &root.path().join("icons")).is_err());
        std::fs::write(root.path().join("outside"), &bytes).unwrap();
        std::os::unix::fs::symlink(root.path().join("outside"), source.join("cursors/text"))
            .unwrap();
        assert!(install_into(&source, &root.path().join("other-icons")).is_err());
        assert!(!root.path().join("other-icons/Theme").exists());
    }
}
