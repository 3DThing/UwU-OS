use std::{collections::HashMap, error::Error};

use smithay::{
    backend::renderer::{
        element::{
            Kind,
            solid::{SolidColorBuffer, SolidColorRenderElement},
            texture::{TextureBuffer, TextureRenderElement},
        },
        gles::{GlesRenderer, GlesTexture},
    },
    desktop::Window,
    utils::{IsAlive, Logical, Rectangle},
};
use uwu_preferences::Theme;

use crate::wayland::windows::{X11_CONTROL_WIDTH, X11_TITLE_HEIGHT};

#[derive(Default)]
pub(super) struct Frames(HashMap<Window, Frame>);

struct Frame {
    bar: Option<(Bar, TextureBuffer<GlesTexture>)>,
    borders: [SolidColorBuffer; 3],
}

impl Default for Frame {
    fn default() -> Self {
        Self {
            bar: None,
            borders: std::array::from_fn(|_| SolidColorBuffer::default()),
        }
    }
}

#[derive(PartialEq, Eq)]
struct Bar {
    style: uwu_preferences::WindowStyle,
    title: String,
    width: i32,
    active: bool,
    maximized: bool,
    palette: [[u8; 3]; 3],
}

impl Frames {
    pub(super) fn prune(&mut self) {
        self.0.retain(|window, _| window.alive());
    }

    pub(super) fn elements(
        &mut self,
        renderer: &mut GlesRenderer,
        fonts: &std::sync::Arc<resvg::usvg::fontdb::Database>,
        theme: &Theme,
        window: &Window,
        rect: Rectangle<i32, Logical>,
    ) -> Result<FrameElements, Box<dyn Error>> {
        let surface = window.x11_surface().ok_or("Missing X11 window")?;
        let key = Bar {
            style: theme.window.clone().unwrap_or_default(),
            title: surface.title(),
            // Reserve a strip for the right controls. Crop the caption independently
            // so resizing within a bucket only changes source rectangles.
            width: atlas_width(rect.size.w),
            active: surface.is_activated(),
            maximized: surface.is_maximized(),
            palette: [theme.surface, theme.on_surface, theme.accent],
        };
        let frame = self.0.entry(window.clone()).or_default();
        if frame
            .bar
            .as_ref()
            .is_none_or(|(previous, _)| *previous != key)
        {
            let options = resvg::usvg::Options {
                fontdb: fonts.clone(),
                ..Default::default()
            };
            let texture = super::svg_texture(
                renderer,
                &options,
                key.width as u32,
                X11_TITLE_HEIGHT as u32,
                &key.svg(),
            )?;
            frame.bar = Some((key, texture));
        }
        let (bar, texture) = frame.bar.as_ref().expect("titlebar texture");
        let width = rect.size.w;
        let controls = if bar.width == width {
            0
        } else {
            3 * X11_CONTROL_WIDTH + 8
        };
        let strip = |src: i32, dst: i32, w: i32| {
            let mut pos = rect.loc;
            pos.x += dst;
            TextureRenderElement::from_texture_buffer(
                pos.to_f64().to_physical(1.),
                texture,
                None,
                Some(Rectangle::new(
                    (src as f64, 0.).into(),
                    (w as f64, X11_TITLE_HEIGHT as f64).into(),
                )),
                Some((w, X11_TITLE_HEIGHT).into()),
                Kind::Unspecified,
            )
        };
        let title = [
            Some(strip(0, 0, width - controls)),
            (controls > 0).then(|| strip(bar.width - controls, width - controls, controls)),
        ];
        let body_height = window.geometry().size.h;
        let bottom = rect.loc.y + rect.size.h + body_height;
        let body_top = rect.loc.y + rect.size.h;
        let sides = [
            Rectangle::new((rect.loc.x - 1, body_top).into(), (1, body_height).into()),
            Rectangle::new(
                (rect.loc.x + rect.size.w, body_top).into(),
                (1, body_height).into(),
            ),
            Rectangle::new((rect.loc.x - 1, bottom).into(), (rect.size.w + 2, 1).into()),
        ];
        let [r, g, b] = if bar.active {
            theme.accent
        } else {
            theme.on_surface
        };
        let color = [
            f32::from(r) / 255.0,
            f32::from(g) / 255.0,
            f32::from(b) / 255.0,
            1.0,
        ];
        let borders = if bar.maximized {
            [None, None, None]
        } else {
            std::array::from_fn(|index| {
                let side = sides[index];
                let buffer = &mut frame.borders[index];
                buffer.update(side.size, color);
                Some(SolidColorRenderElement::from_buffer(
                    buffer,
                    side.loc.to_physical(1),
                    1.0,
                    1.0,
                    Kind::Unspecified,
                ))
            })
        };
        Ok((title, borders))
    }
}

fn atlas_width(width: i32) -> i32 {
    if !(3 * X11_CONTROL_WIDTH + 24..=4096).contains(&width) {
        width
    } else {
        (width + 255) / 256 * 256
    }
}

impl Bar {
    fn svg(&self) -> String {
        use std::fmt::Write;

        use super::svg::color;
        let [surface, on_surface, theme_accent] = self.palette;
        let bg = color(surface);
        let ink = color(on_surface);
        let accent = color(if self.active {
            theme_accent
        } else {
            on_surface
        });
        let width = self.width;
        let height = X11_TITLE_HEIGHT;
        let button = (width / 3).min(X11_CONTROL_WIDTH);
        let caption_width = (width - 3 * button - 18).max(0);
        let radius = if self.maximized { 0 } else { 12 };
        let text_x = if self.style.left { 3 * button + 10 } else { 10 };
        let title_ink = color(self.style.title.unwrap_or(on_surface));
        let family = self
            .style
            .title_font
            .as_ref()
            .or(self.style.font.as_ref())
            .map_or("Noto Sans", String::as_str);
        let size = self.style.title_size.or(self.style.size).unwrap_or(13);
        let weight = self.style.title_weight.or(self.style.weight).unwrap_or(400);
        let mut svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}"><defs><clipPath id="title"><rect x="{text_x}" width="{caption_width}" height="{height}"/></clipPath></defs><rect x=".5" y=".5" width="{w}" height="{h}" rx="{radius}" fill="{bg}" stroke="{accent}"/><rect y="{bottom}" width="{width}" height="1" fill="{accent}"/>"#,
            w = width - 1,
            h = height - 1,
            bottom = height - 1,
        );
        let caption =
            super::svg::escape(self.title.chars().filter(|ch| !ch.is_control()).take(160));
        let _ = write!(
            svg,
            r#"<text x="{text_x}" y="26" clip-path="url(#title)" font-family="{family}" font-size="{size}" font-weight="{weight}" fill="{title_ink}">{caption}</text>"#,
        );
        let maximize = if self.maximized {
            "M-3 -2H2V3H-3Z M-1 -4H4V1"
        } else {
            "M-4 -4H4V4H-4Z"
        };
        if button >= 12 {
            let radius = (button - 4).min(31) as f32 / 2.0;
            let cy = height / 2;
            for (index, control) in self.style.order().into_iter().enumerate() {
                use uwu_preferences::Control;
                let path = match control {
                    Control::Close => "M-4 -4L4 4M4 -4L-4 4",
                    Control::Maximize => maximize,
                    Control::Minimize => "M-4 1H4",
                };
                let x = self.style.origin(width, button) + button * index as i32 + (button + 1) / 2;
                let _ = write!(
                    svg,
                    r#"<g transform="translate({x} {cy})"><circle r="{radius}" fill="{accent}" fill-opacity=".16"/><path d="{path}" fill="none" stroke="{ink}" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></g>"#,
                );
            }
        }
        svg.push_str("</svg>");
        svg
    }
}

pub(crate) type FrameElements = (
    [Option<TextureRenderElement<GlesTexture>>; 2],
    [Option<SolidColorRenderElement>; 3],
);

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resize_preserves_button_strip_and_reuses_atlas() {
        assert_eq!(atlas_width(80), 80);
        assert_eq!(atlas_width(810), atlas_width(960));
        for width in 1..=4096 {
            let atlas = atlas_width(width);
            assert!(atlas >= width && atlas - width < 256);
            if atlas != width {
                assert!(width - 3 * X11_CONTROL_WIDTH - 8 >= 12);
            }
        }
    }

    #[test]
    fn frame_palette_is_part_of_cache_key_and_title_is_escaped() {
        let mut bar = Bar {
            style: Default::default(),
            title: "<a & b>".into(),
            width: 400,
            active: true,
            maximized: false,
            palette: [[255, 240, 246], [50, 20, 40], [200, 80, 140]],
        };
        let svg = bar.svg();
        assert!(svg.contains("&lt;a &amp; b&gt;"));
        assert!(svg.contains("r=\"15.5\""));
        bar.palette[0] = [20, 30, 40];
        assert_ne!(svg, bar.svg());
        bar.maximized = true;
        assert!(bar.svg().contains("rx=\"0\""));
    }
}
