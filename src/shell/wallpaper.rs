//! One shared texture, with a separate centre crop for each output.
use image::RgbaImage;
use smithay::{
    backend::renderer::{
        element::{
            Kind,
            texture::{TextureBuffer, TextureRenderElement},
        },
        gles::{GlesRenderer, GlesTexture},
    },
    utils::{Physical, Size},
};
use std::error::Error;

pub(super) struct DesktopWallpaper {
    source: Option<RgbaImage>,
    samples: RgbaImage,
    size: (u32, u32),
    texture: Option<TextureBuffer<GlesTexture>>,
}
pub(super) struct PreparedWallpaper {
    source: RgbaImage,
    samples: RgbaImage,
}

impl PreparedWallpaper {
    pub(super) fn new(source: RgbaImage) -> Self {
        // Keep only a small colour map on the CPU after the first upload.
        // Avoid oversized GPU allocations for panoramic photos and 8K assets.
        let source =
            if source.width().max(source.height()) > 4096 || source.len() > 32 * 1024 * 1024 {
                let ratio = (4096. / source.width().max(source.height()) as f64)
                    .min((33554432. / source.len() as f64).sqrt());
                image::imageops::resize(
                    &source,
                    ((source.width() as f64 * ratio) as u32).max(1),
                    ((source.height() as f64 * ratio) as u32).max(1),
                    image::imageops::FilterType::Triangle,
                )
            } else {
                source
            };
        let size = source.dimensions();
        let samples = RgbaImage::from_fn(256, 144, |x, y| {
            *source.get_pixel((2 * x + 1) * size.0 / 512, (2 * y + 1) * size.1 / 288)
        });
        Self { source, samples }
    }
}

impl DesktopWallpaper {
    pub(super) fn new(source: RgbaImage) -> Self {
        Self::from_prepared(PreparedWallpaper::new(source))
    }

    pub(super) fn from_prepared(prepared: PreparedWallpaper) -> Self {
        let PreparedWallpaper { source, samples } = prepared;
        Self {
            size: source.dimensions(),
            source: Some(source),
            samples,
            texture: None,
        }
    }

    /// Sample the wallpaper under a logical caption using the exact same crop
    /// as the rendered background. No window dimensions enter this calculation.
    pub(super) fn sample(&self, output: (i32, i32), rect: (i32, i32, i32, i32)) -> [u8; 3] {
        let (w, h) = (output.0.max(1) as u32, output.1.max(1) as u32);
        let (x, y, cw, ch) = crop_rect(self.size, w, h);
        let (rx, ry, rw, rh) = rect;
        let mut sum = [0u32; 3];
        const COLS: i32 = 7;
        const ROWS: i32 = 3;
        for row in 0..ROWS {
            for col in 0..COLS {
                let px = (rx + (2 * col + 1) * rw / (2 * COLS)).clamp(0, w as i32 - 1) as u64;
                let py = (ry + (2 * row + 1) * rh / (2 * ROWS)).clamp(0, h as i32 - 1) as u64;
                let sx = x + (px * u64::from(cw) / u64::from(w)) as u32;
                let sy = y + (py * u64::from(ch) / u64::from(h)) as u32;
                let pixel = self
                    .samples
                    .get_pixel(sx * 256 / self.size.0, sy * 144 / self.size.1);
                for i in 0..3 {
                    sum[i] += u32::from(pixel[i]);
                }
            }
        }
        sum.map(|v| (v / (COLS * ROWS) as u32) as u8)
    }

    pub(super) fn element(
        &mut self,
        renderer: &mut GlesRenderer,
        extent: Size<i32, Physical>,
    ) -> Result<TextureRenderElement<GlesTexture>, Box<dyn Error>> {
        let key = (extent.w, extent.h);
        if key.0 <= 0 || key.1 <= 0 {
            return Err("Invalid wallpaper output extent".into());
        }
        if let Some(image) = &self.source {
            let texture = super::upload_ref(renderer, image)?;
            self.texture = Some(texture);
            self.source = None;
        }
        let (x, y, w, h) = crop_rect(self.size, key.0 as u32, key.1 as u32);
        let crop = smithay::utils::Rectangle::new(
            (x as f64, y as f64).into(),
            (w as f64, h as f64).into(),
        );
        Ok(TextureRenderElement::from_texture_buffer(
            (0., 0.),
            self.texture.as_ref().expect("uploaded wallpaper"),
            None,
            Some(crop),
            Some(key.into()),
            Kind::Unspecified,
        ))
    }
}

fn crop_rect((sw, sh): (u32, u32), width: u32, height: u32) -> (u32, u32, u32, u32) {
    let (cw, ch) = if u64::from(sw) * u64::from(height) > u64::from(sh) * u64::from(width) {
        (
            ((u64::from(sh) * u64::from(width) / u64::from(height)) as u32).max(1),
            sh,
        )
    } else {
        (
            sw,
            ((u64::from(sw) * u64::from(height) / u64::from(width)) as u32).max(1),
        )
    };
    ((sw - cw) / 2, (sh - ch) / 2, cw, ch)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cover_always_fills_output_and_preserves_center() {
        assert_eq!(crop_rect((8, 4), 4, 4), (2, 0, 4, 4));
        assert_eq!(crop_rect((8, 4), 16, 9), (0, 0, 7, 4));
        let wallpaper = DesktopWallpaper::new(RgbaImage::from_fn(200, 100, |x, _| {
            image::Rgba(if x < 100 { [0, 0, 0, 255] } else { [255; 4] })
        }));
        assert_eq!(wallpaper.sample((200, 100), (0, 0, 80, 20)), [0; 3]);
        assert_eq!(wallpaper.sample((200, 100), (120, 0, 80, 20)), [255; 3]);
    }
}
