//! Responsive overview and common window surfaces.
use super::{
    Model,
    design::{Corners, Rect},
};
use gtk::cairo;

#[derive(Clone, Copy)]
pub enum Surface {
    Window,
    Header,
    Search,
    Card,
    Badge(usize),
    Active,
}

pub fn prepare(m: &mut Model) {
    use Surface::*;
    let nodes = &mut m.design.nodes;
    let surfaces = &mut m.state.surfaces;
    for n in nodes.values() {
        if n.name == "Миниатюра темы" {
            m.state.artwork.insert(n.id);
        }
    }
    for (&frame, l) in &m.config.window_layout {
        // The divider is the only control for collapsing and expanding the rail.
        for id in &l.left {
            let node = nodes.get_mut(id).unwrap();
            if node.name.ends_with("боковую панель") {
                m.state.hidden.insert(*id);
            } else if node.kind == "text" {
                node.transform[4] = 20.;
            }
        }
        surfaces.insert(frame, Window);
        surfaces.insert(l.header, Header);
        surfaces.insert(l.search, Search);
        for &id in &l.sidebar {
            if nodes[&id].width > 2. {
                surfaces.insert(id, Header);
            }
        }
        for id in nodes[&frame].children.clone() {
            let n = nodes.get_mut(&id).unwrap();
            if n.name.starts_with("Раздел · ") && n.transform[4] == 12. {
                if n.fills
                    .iter()
                    .any(|paint| paint.visible && paint.opacity > 0.1)
                {
                    surfaces.insert(id, Active);
                }
                n.corners = Some(Corners { radii: [14.; 4] });
            }
        }
        for &id in &l.center {
            let n = nodes.get_mut(&id).unwrap();
            if n.name.starts_with("Вкладки ") {
                let children = n.children.clone();
                for child in children {
                    let tab = nodes.get_mut(&child).unwrap();
                    if tab.height <= 1. {
                        m.state.hidden.insert(child);
                    } else if tab.kind == "frame" {
                        tab.corners = Some(Corners { radii: [12.; 4] });
                        if tab
                            .fills
                            .iter()
                            .any(|paint| paint.visible && paint.opacity > 0.1)
                        {
                            surfaces.insert(child, Active);
                        } else {
                            surfaces.insert(child, Card);
                        }
                    }
                }
                continue;
            }
            if n.kind == "frame"
                && n.width >= 300.
                && n.height >= 44.
                && !n.fills.is_empty()
                && !m.state.artwork.contains(&id)
                && !n.bound.contains_key("fill")
            {
                n.corners = Some(Corners { radii: [18.; 4] });
                surfaces.insert(id, Card);
            }
        }
        for child in nodes[&l.search].children.clone() {
            if nodes[&child].kind == "text" {
                m.state
                    .labels
                    .insert(child, "Поиск настроек     Ctrl + F".into());
            }
        }
    }
    let overview = m.config.overview;
    let ids = &m.config.window_layout[&overview].center;
    let mut index = 0;
    for &id in ids {
        let n = &nodes[&id];
        if n.kind == "text" {
            m.state.hidden.insert(id);
            continue;
        }
        if let &[badge, icon, title, detail, arrow] = n.children.as_slice() {
            surfaces.insert(id, Card);
            surfaces.insert(badge, Badge(index));
            let caption = match nodes[&title].name.as_str() {
                "Клавиатура и язык" => "Раскладки и сочетания",
                "О системе" => "Версия ОС и устройство",
                "Сеть и Bluetooth" => "Wi-Fi, кабель и устройства",
                _ => &nodes[&detail].name,
            };
            m.state.labels.insert(detail, caption.into());
            index += 1;
            m.state.hidden.insert(arrow);
            nodes.get_mut(&badge).unwrap().corners = Some(Corners { radii: [16.; 4] });
            for i in [title, detail] {
                let t = nodes.get_mut(&i).unwrap();
                t.align_h = Some("center".into());
                if let Some(style) = &mut t.style {
                    style.font_size = if i == title { 15. } else { 12. };
                }
            }
            let v = nodes.get_mut(&icon).unwrap();
            let scale = 22. / v.width.max(v.height);
            v.transform[0] *= scale;
            v.transform[3] *= scale;
        }
    }
}

pub fn arrange(m: &mut Model, width: f64) {
    let area = width - m.sidebar_edge;
    let span = (area - 36.).clamp(280., 820.);
    let left = m.sidebar_edge + (area - span) * 0.5;
    let cols = if span >= 615. { 3 } else { 2 };
    let w = (span - 14. * (cols - 1) as f64) / cols as f64;
    let count = m.config.window_layout[&m.frame]
        .center
        .iter()
        .filter(|id| m.design.nodes[id].children.len() == 5)
        .count();
    let rows = count.div_ceil(cols).max(1) as f64;
    let h = ((m.design.nodes[&m.frame].height - 80.) / rows - 12.).min(if cols == 3 {
        154.
    } else {
        92.
    });
    let mut index = 0;
    for &id in &m.config.window_layout[&m.frame].center {
        let n = &m.design.nodes[&id];
        let positions = &mut m.state.reflow;
        if n.kind == "text" {
            continue;
        }
        let &[badge, icon, title, detail, _] = n.children.as_slice() else {
            continue;
        };
        let x = if index + 1 == count && count % cols == 1 {
            left + (span - w) / 2.
        } else {
            left + (index % cols) as f64 * (w + 14.)
        };
        let y = 80. + (index / cols) as f64 * (h + 12.);
        index += 1;
        positions.insert(id, Rect { x, y, w, h });
        let cy = if cols == 3 { (h - 64.) / 2. } else { 21. };
        let size = if cols == 3 { 50. } else { 34. };
        positions.insert(
            badge,
            Rect {
                x: (w - size) / 2.,
                y: cy - size / 2.,
                w: size,
                h: size,
            },
        );
        let v = &m.design.nodes[&icon];
        positions.insert(
            icon,
            Rect {
                x: (w - v.width * v.transform[0]) / 2.,
                y: cy - v.height * v.transform[3] / 2.,
                w: v.width,
                h: v.height,
            },
        );
        let ty = if cols == 3 { h - 65. } else { 38. };
        positions.insert(
            title,
            Rect {
                x: 5.,
                y: ty,
                w: w - 10.,
                h: 23.,
            },
        );
        positions.insert(
            detail,
            Rect {
                x: 8.,
                y: ty + 24.,
                w: w - 16.,
                h: h - ty - 26.,
            },
        );
    }
}

fn color(cr: &cairo::Context, rgb: [u8; 3], alpha: f64) {
    let [r, g, b] = rgb.map(|v| f64::from(v) / 255.);
    cr.set_source_rgba(r, g, b, alpha);
}

pub fn fill(cr: &cairo::Context, role: Surface, p: &super::design::PaletteMap) {
    use Surface::*;
    let base = match role {
        Window | Search => p.to[0],
        _ => p.to[4],
    };

    let (tone, amount) = match role {
        Window => (2, 0.045),
        Header => (2, 0.025),
        Active => (2, 0.24),
        Search => (2, 0.10),
        Card => (5, 0.45),
        Badge(i) => ([2, 10, 7][i % 3], 0.19),
    };
    let tint = p.to[tone];
    let blended = std::array::from_fn(|i| {
        (f64::from(base[i]) * (1. - amount) + f64::from(tint[i]) * amount).round() as u8
    });
    color(cr, blended, 1.);
    let _ = cr.fill_preserve();
}

pub fn grip(cr: &cairo::Context, model: &Model, active: bool) {
    if model.overlay.is_none() && model.sidebar_edge > 0.0 && model.view.h > 110.0 {
        let Some(p) = &model.state.palette else {
            return;
        };

        let y = model.view.y + (model.view.h + 58.0) / 2.0;
        let _ = cr.save();
        color(cr, p.to[6], if active { 0.8 } else { 0.32 });
        cr.set_line_width(if active { 5.0 } else { 3.0 });
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.move_to(model.sidebar_edge - 0.5, y - 16.0);
        cr.rel_line_to(0.0, 32.0);
        let _ = cr.stroke();
        let _ = cr.restore();
    }
}

#[test]
#[ignore = "requires GTK display"]
fn preview_themes() {
    use crate::{design::PaletteMap, scene::Scene};
    use gtk::gdk;
    gtk::init().unwrap();
    crate::gallery::browser::preview_browser();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Design/PinkPie");
    let mut m = Model::load(&root).unwrap();
    let widget = gtk::DrawingArea::new();
    for frame in m.config.window_layout.keys().copied().collect::<Vec<_>>() {
        m.frame = frame;
        for (width, sidebar) in [(680., 260.), (1000., 64.), (1000., 232.), (1440., 360.)] {
            m.sidebar_width = Some(sidebar);
            let height = m.design.nodes[&frame].height;
            m.rebuild(
                Rect {
                    x: 0.,
                    y: 0.,
                    w: width,
                    h: height,
                },
                width,
                height,
            );
            let layout = &m.config.window_layout[&frame];
            let toggles = layout
                .left
                .iter()
                .filter(|&&id| {
                    m.design.nodes[&id].name.ends_with("боковую панель")
                        && m.design.visible(&m.state, id)
                })
                .count();
            assert_eq!(toggles, 0, "sidebar toggle in {frame}");
            assert!(m.sidebar_handle_at(sidebar, 100.));
            assert_eq!(m.sidebar_compact, sidebar <= 88.);
            assert!(
                !m.hits
                    .iter()
                    .any(|hit| m.design.nodes[&hit.id].name.ends_with("боковую панель"))
            );
            if frame == m.config.overview {
                let mut count = 0;
                for &id in &layout.center {
                    if !matches!(m.state.surfaces.get(&id), Some(Surface::Card)) {
                        continue;
                    }
                    count += 1;
                    let r = m.state.reflow[&id];
                    assert!(r.x >= sidebar && r.x + r.w <= width && r.y + r.h <= height);
                    assert_eq!(
                        m.at(r.x + r.w / 2., r.y + r.h / 2.).map(|hit| hit.id),
                        Some(id)
                    );
                }
                assert_eq!(
                    count,
                    12 + usize::from(m.design.frames.contains(&crate::cooling::PAGE))
                );
            }
        }
    }
    m.frame = m.config.overview;
    m.sidebar_width = Some(232.);
    for y in [0., 75., 150.] {
        m.rebuild(
            Rect {
                x: 0.,
                y,
                w: 1000.,
                h: 560.,
            },
            1000.,
            710.,
        );
        let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 1000, 560).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        cr.translate(0., -y);
        Scene {
            design: &m.design,
            state: &m.state,
            widget: &widget,
            cr: &cr,
            square: false,
            front: &m.config.window_layout[&m.frame].top,
        }
        .draw(m.frame, true);
        drop(cr);
        let pixels = surface.data().unwrap();
        let pixel = |x: usize, y: usize| {
            let at = (y * 1000 + x) * 4;
            u32::from_ne_bytes(pixels[at..at + 4].try_into().unwrap())
        };
        for x in [0, 999] {
            for row in [0, 559] {
                assert_eq!(pixel(x, row), 0, "corner at {x},{row} scroll {y}");
            }
        }
        assert_eq!(pixel(5, 200) >> 24, 255);
        assert_eq!(pixel(5, 200), pixel(300, 20));
    }
    for theme in [
        "theme",
        "Themes/ShadowPink",
        "Themes/DarkOcean",
        "Themes/BlueSea",
    ] {
        let path = root.join(format!("{theme}.json"));
        m.state.palette = Some(PaletteMap::new(
            &uwu_preferences::read_theme(&path).unwrap(),
        ));
        for (frame, width, sidebar) in [
            (m.config.overview, 1000, 232.),
            (m.config.overview, 680, 260.),
            (2806, 1000, 232.),
            (crate::pointer::MOUSE, 680, 232.),
            (crate::pointer::PAD, 1000, 232.),
            (2958, 1000, 232.),
            (3061, 1000, 232.),
        ] {
            m.frame = frame;
            m.state.gallery = crate::gallery::Gallery::load(frame, &root);
            m.state.gallery.layout(sidebar, width as f64);
            m.sidebar_width = Some(sidebar);
            let height = (m.design.nodes[&frame].height.ceil() as i32).max(m.state.gallery.height);
            m.rebuild(
                Rect {
                    x: 0.,
                    y: 0.,
                    w: width as f64,
                    h: height as f64,
                },
                width as f64,
                height as f64,
            );
            let surface =
                cairo::ImageSurface::create(cairo::Format::ARgb32, width, height).unwrap();
            let cr = cairo::Context::new(&surface).unwrap();
            let scene = Scene {
                design: &m.design,
                state: &m.state,
                widget: &widget,
                cr: &cr,
                square: false,
                front: &m.config.window_layout[&frame].top,
            };
            let start = std::time::Instant::now();
            for _ in 0..10 {
                scene.draw(frame, true);
                grip(&cr, &m, false);
            }
            eprintln!("{theme} {frame} {width} {:?}", start.elapsed() / 10);
            if let Some(dir) = std::env::var_os("UWU_PREVIEW_DIR") {
                let name = format!(
                    "{}-{frame}-{width}.png",
                    path.file_stem().unwrap().to_string_lossy()
                );
                gdk::pixbuf_get_from_surface(&surface, 0, 0, width, height)
                    .unwrap()
                    .savev(std::path::PathBuf::from(dir).join(name), "png", &[])
                    .unwrap();
            }
        }
    }
}
