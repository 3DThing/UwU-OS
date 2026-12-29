use super::*;
use gtk::cairo::{Context, LinearGradient};

pub fn contains([x, y, w, h]: Rect, (u, v): Point) -> bool {
    u >= x && v >= y && u < x + w && v < y + h
}
pub fn tool(name: &str) -> Option<Tool> {
    match name {
        "pen" => Some(Tool::Pen),
        "eraser" => Some(Tool::Eraser),
        "blur" => Some(Tool::Blur),
        "pixel" => Some(Tool::Pixel),
        "crop" => Some(Tool::Crop),
        _ => None,
    }
}
pub fn ratio(name: &str) -> Option<f64> {
    match name {
        "free" => Some(0.),
        "square" => Some(1.),
        "classic" => Some(4. / 3.),
        "wide" => Some(16. / 9.),
        _ => None,
    }
}
pub fn preset(name: &str) -> Option<f64> {
    match name {
        "fit" => Some(0.),
        "half" => Some(0.5),
        "three_quarters" => Some(0.75),
        "actual" => Some(1.),
        _ => None,
    }
}
impl State {
    pub fn panel(&self) -> &[Item] {
        &self.design.panels[if self.editor.is_some() {
            "editor"
        } else {
            "viewer"
        }]
    }
    pub fn layout(&self) -> (f64, f64, f64) {
        let [_, _, w, h] = self.panel()[0].rect;
        let scale = (self.size.0 / w).min(1.).min(self.size.1 / (h / 2.));
        (scale, self.size.0 / scale - w, self.size.1 / scale - h)
    }
    fn selected(&self, name: &str) -> bool {
        if name == "loading" {
            return self.loading && self.image.is_none();
        }
        if name == "empty" {
            return self.image.is_none() && !self.loading;
        }
        if name == "maximized" {
            return self.maximized;
        }
        if name == "normal" {
            return !self.maximized;
        }
        if let Some(t) = tool(name) {
            return t == self.tool;
        }
        if let Some(z) = preset(name) {
            return self.zoom == z;
        }
        if let Some(r) = ratio(name) {
            return self.ratio == r;
        }
        name.starts_with("swatch") && self.design.palette.get(name) == Some(&rgb(self.hsv))
    }
    fn visible(&self, item: &Item) -> bool {
        item.when.is_empty() || self.selected(&item.when)
    }
    pub fn control(&self, action: &str) -> Rect {
        let (_, dx, dy) = self.layout();
        self.panel()
            .iter()
            .find(|i| i.action == action)
            .map(|i| i.place(dx, dy))
            .unwrap_or_default()
    }
    pub fn popup_pos(&self) -> Point {
        let (s, _, _) = self.layout();
        let [_, _, w, h] = self.design.panels[&self.popup][0].rect;
        let [x, y, a, b] = self.control(&self.popup);
        match self.popup.as_str() {
            "file" | "view" => (x, y + b),
            "options" => (x + a - w, y - h),
            _ => ((self.size.0 / s - w) / 2., (self.size.1 / s - h) / 2.),
        }
    }
    pub fn input(&self) -> Option<Rect> {
        let item = self
            .design
            .panels
            .get(&self.popup)?
            .iter()
            .find(|i| i.text == "$entry")?;
        let (x, y) = self.popup_pos();
        let [a, b, w, h] = item.rect;
        let (s, _, _) = self.layout();
        Some([(x + a) * s, (y + b) * s, w * s, h * s])
    }
    pub fn hit(&self, p: Point) -> (&str, Rect) {
        let (_, dx, dy) = self.layout();
        if !self.popup.is_empty() {
            let (x, y) = self.popup_pos();
            let items = &self.design.panels[&self.popup];
            for i in items
                .iter()
                .rev()
                .filter(|i| !i.action.is_empty() && self.visible(i))
            {
                let [a, b, w, h] = i.rect;
                let rect = [x + a, y + b, w, h];
                let pad = if matches!(i.action.as_str(), "width" | "strength" | "hue") {
                    10.
                } else {
                    0.
                };
                if contains([x + a, y + b - pad, w, h + 2. * pad], p) {
                    return (&i.action, rect);
                }
            }
            return (
                if contains(items[0].rect, (p.0 - x, p.1 - y)) {
                    ""
                } else {
                    "outside"
                },
                [0.; 4],
            );
        }
        for i in self
            .panel()
            .iter()
            .rev()
            .filter(|i| !i.action.is_empty() && self.visible(i))
        {
            let r = i.place(dx, dy);
            if contains(r, p) {
                return (&i.action, r);
            }
        }
        ("", [0.; 4])
    }
    pub fn transform(&self) -> (f64, f64, f64) {
        let [x, y, w, h] = self.control("canvas");
        let Some(im) = &self.image else {
            return (0., 0., 1.);
        };
        let (a, b) = (im.width() as f64, im.height() as f64);
        let pad = if self.editor.is_some() {
            self.design.editor_padding
        } else {
            self.design.padding
        } * 2.;
        let zoom = if self.zoom == 0. {
            None
        } else {
            Some(self.zoom / self.layout().0)
        };
        image_transform([x, y, w, h], (a, b), pad, zoom, self.pan)
    }
    fn text(&self, key: &str) -> String {
        let (w, h) = self
            .image
            .as_ref()
            .map(|im| (im.width(), im.height()))
            .unwrap_or_default();
        let t = &self.design.tools[&self.tool];
        match key {
            "$name" => self
                .path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or("UwU Viewer".into()),
            "$meta" if w == 0 => String::new(),
            "$meta" => format!("{w} × {h}  ·  {}", self.format),
            "$size" => format!("{w} × {h} px"),
            "$format" => self.format.clone(),
            "$color" => if self.alpha { "RGBA" } else { "RGB" }.into(),
            "$zoom" => format!("{:.0}%", self.transform().2 * self.layout().0 * 100.),
            "$tool" => t.name.clone(),
            "$hex" => hex(rgb(self.hsv)),
            "$width" => format!("{} px", t.width),
            "$strength" => format!("{} px", t.strength),
            "$destination" => format!(
                "{}  ·  PNG{}",
                self.destination()
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy(),
                if self.animated {
                    "  ·  текущий кадр"
                } else {
                    ""
                }
            ),
            "$entry" => String::new(),
            _ => key.into(),
        }
    }
    fn draw_image(&self, c: &Context, r: Rect) -> Result<(), cairo::Error> {
        let Some(im) = &self.image else { return Ok(()) };
        c.save()?;
        rounded(c, r, 0.);
        c.clip();
        let (x, y, z) = self.transform();
        c.translate(x, y);
        c.scale(z, z);
        c.rectangle(0., 0., im.width() as f64, im.height() as f64);
        c.clip();
        c.set_operator(cairo::Operator::Over);
        if let Some(e) = &self.editor {
            e.render(c, im)?;
            if let Some([x, y, w, h]) = e.crop {
                c.rectangle(0., 0., im.width() as f64, im.height() as f64);
                c.rectangle(x, y, w, h);
                c.set_fill_rule(cairo::FillRule::EvenOdd);
                c.set_source_rgba(0., 0., 0., 0.48);
                c.fill()?;
                c.set_line_width(1. / z);
                source(c, self.design.palette["accent"]);
                c.rectangle(x, y, w, h);
                for k in [1. / 3., 2. / 3.] {
                    c.move_to(x + k * w, y);
                    c.line_to(x + k * w, y + h);
                    c.move_to(x, y + k * h);
                    c.line_to(x + w, y + k * h)
                }
                c.stroke()?;
            }
        } else {
            let rendered = self.vector.as_ref().unwrap_or(im);
            c.scale(
                im.width() as f64 / rendered.width() as f64,
                im.height() as f64 / rendered.height() as f64,
            );
            c.set_source_surface(rendered, 0., 0.)?;
            c.source().set_extend(cairo::Extend::Pad);
            c.paint()?
        }
        c.restore()
    }
    pub fn draw(&self, c: &Context, area: &gtk::DrawingArea) -> Result<(), cairo::Error> {
        let (s, dx, dy) = self.layout();
        c.set_operator(cairo::Operator::Source);
        c.set_source_rgba(0., 0., 0., 0.);
        c.paint()?;
        c.set_operator(cairo::Operator::Over);
        c.scale(s, s);
        c.set_line_cap(cairo::LineCap::Round);
        c.set_line_join(cairo::LineJoin::Round);
        let r = [0., 0., self.size.0 / s, self.size.1 / s];
        let root = &self.panel()[0];
        let radius = if self.maximized { 0. } else { root.radius };
        rounded(c, r, radius);
        c.clip();
        self.draw_panel(c, area, self.panel(), dx, dy)?;
        if !root.stroke.is_empty() {
            rounded(c, r, radius);
            source(c, self.design.palette[&root.stroke]);
            c.set_line_width(root.weight * 2.);
            c.stroke()?
        }
        if !self.popup.is_empty() {
            let (x, y) = self.popup_pos();
            c.translate(x, y);
            self.draw_panel(c, area, &self.design.panels[&self.popup], 0., 0.)?
        }
        Ok(())
    }
    fn draw_panel(
        &self,
        c: &Context,
        area: &gtk::DrawingArea,
        items: &[Item],
        dx: f64,
        dy: f64,
    ) -> Result<(), cairo::Error> {
        let palette = &self.design.palette;
        let color = |k: &str| {
            if k == "brush" {
                rgb(self.hsv)
            } else {
                palette[k]
            }
        };
        let (left, top, right, bottom) = c.clip_extents()?;
        let mut track = [0.; 4];
        let mut value = 0.;
        for (index, i) in items.iter().enumerate() {
            if !self.visible(i) {
                continue;
            }
            let mut r = i.place(dx, dy);
            if index == 0 {
                r[2] += dx;
                r[3] += dy
            }
            let a = i.action.as_str();
            if i.marker.is_empty()
                && !matches!(a, "width" | "strength" | "hue" | "sv")
                && (r[0] > right + 2.
                    || r[1] > bottom + 2.
                    || r[0] + r[2] < left - 2.
                    || r[1] + r[3] < top - 2.)
            {
                continue;
            }
            if !i.text.is_empty() {
                if i.text != "$entry" {
                    source(c, color(&i.fill));
                    i.label(c, area, &self.design.font, &self.text(&i.text), r)
                }
                continue;
            }
            let settings = &self.design.tools[&self.tool];
            match a {
                "width" => {
                    track = r;
                    value = (settings.width - 1) as f64 / (settings.maximum_width - 1) as f64
                }
                "strength" => {
                    track = r;
                    value = (settings.strength - 1) as f64 / (settings.maximum_strength - 1) as f64
                }
                "sv" | "hue" => track = r,
                _ => (),
            }
            match i.marker.as_str() {
                "sv" => {
                    r[0] = track[0] + self.hsv.1 * track[2] - r[2] / 2.;
                    r[1] = track[1] + (1. - self.hsv.2) * track[3] - r[3] / 2.
                }
                "hue" => r[0] = track[0] + self.hsv.0 * track[2] - r[2] / 2.,
                "widthbar" | "strengthbar" => r[2] = track[2] * value,
                "widthknob" | "strengthknob" => r[0] = track[0] + track[2] * value - r[2] / 2.,
                _ => (),
            }
            if matches!(a, "sv" | "hue") {
                gradient(c, r, i.radius, a, self.hsv.0)?;
                continue;
            }
            if a == "canvas" && self.image.is_some() {
                // Composite onto the canvas. Keep source and export alpha intact.
                rounded(c, r, 0.);
                source(c, color(&i.fill));
                c.fill()?;
                self.draw_image(c, r)?;
                continue;
            }
            i.shape(c, r);
            if self.selected(a)
                || (!a.is_empty()
                    && a == self.hover
                    && i.fill != "accent"
                    && !matches!(a, "drag" | "canvas"))
            {
                source(c, palette["selected"]);
                c.fill_preserve()?
            } else if !i.fill.is_empty() {
                source(c, color(&i.fill));
                c.fill_preserve()?
            }
            if !i.stroke.is_empty() {
                source(c, color(&i.stroke));
                c.set_line_width(i.weight);
                c.stroke()?
            }
            c.new_path()
        }
        Ok(())
    }
}
fn gradient(
    c: &Context,
    [x, y, w, h]: Rect,
    r: f64,
    action: &str,
    hue: f64,
) -> Result<(), cairo::Error> {
    let g = LinearGradient::new(x, y, x + w, y);
    if action == "hue" {
        for i in 0..=6 {
            let t = i as f64 / 6.;
            let [r, gc, b] = rgb((t, 1., 1.)).map(|v| v as f64 / 255.);
            g.add_color_stop_rgb(t, r, gc, b)
        }
    } else {
        let [r, gc, b] = rgb((hue, 1., 1.)).map(|v| v as f64 / 255.);
        g.add_color_stop_rgb(0., 1., 1., 1.);
        g.add_color_stop_rgb(1., r, gc, b)
    }
    rounded(c, [x, y, w, h], r);
    c.set_source(&g)?;
    c.fill_preserve()?;
    if action == "sv" {
        let shade = LinearGradient::new(x, y, x, y + h);
        shade.add_color_stop_rgba(0., 0., 0., 0., 0.);
        shade.add_color_stop_rgb(1., 0., 0., 0.);
        c.set_source(&shade)?;
        c.fill()?
    }
    c.new_path();
    Ok(())
}

pub(super) fn image_transform(
    [x, y, w, h]: Rect,
    (a, b): Point,
    pad: f64,
    zoom: Option<f64>,
    pan: Point,
) -> (f64, f64, f64) {
    let z = zoom.unwrap_or_else(|| ((w - pad).max(1.) / a).min((h - pad).max(1.) / b).min(1.));
    (
        x + (w - a * z) / 2. + pan.0,
        y + (h - b * z) / 2. + pan.1,
        z,
    )
}
