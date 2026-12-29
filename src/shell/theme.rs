use image::RgbaImage;
use std::{error::Error, path::Path};

pub(super) use uwu_preferences::{Theme, read_theme};

fn builtin_wallpaper() -> Result<RgbaImage, image::ImageError> {
    image::load_from_memory(include_bytes!(
        "../../Design/PinkPie/WallPaper/pinkpie-nya-cel-centered.png"
    ))
    .map(|image| image.into_rgba8())
}

pub(super) fn load_wallpaper(path: Option<&Path>) -> Result<RgbaImage, image::ImageError> {
    match path {
        Some(path) => image::open(path).map(|image| image.into_rgba8()),
        None => builtin_wallpaper(),
    }
}

pub(super) fn base_theme() -> Result<Theme, Box<dyn Error>> {
    if let Some(path) = std::env::var_os("UWU_THEME") {
        return Ok(read_theme(Path::new(&path))?);
    }
    let mut theme: Theme = serde_json::from_str(include_str!("../../Design/PinkPie/theme.json"))?;
    theme.wallpaper = None;
    Ok(theme)
}

pub(super) fn load_theme() -> Result<(Theme, RgbaImage), Box<dyn Error>> {
    if let Some(path) = std::env::var_os("UWU_THEME") {
        let path = Path::new(&path);
        match read_theme(path)
            .map_err(Box::<dyn Error>::from)
            .and_then(|theme| Ok((load_wallpaper(theme.wallpaper.as_deref())?, theme)))
        {
            Ok((wallpaper, theme)) => return Ok((theme, wallpaper)),
            Err(error) => eprintln!("Theme {} rejected: {error}. Using PinkPie.", path.display()),
        }
    }
    let mut theme: Theme = serde_json::from_str(include_str!("../../Design/PinkPie/theme.json"))?;
    theme.wallpaper = None;
    Ok((theme, builtin_wallpaper()?))
}
