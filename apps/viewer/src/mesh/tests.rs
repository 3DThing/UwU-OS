use super::*;
use std::path::Path;
fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("test.gltf")
}
#[test]
fn clip_order_and_embedded_texture() {
    let m = Model::load(&fixture()).unwrap();
    assert_eq!(m.clips, ["Horizontal", "Vertical"]);
    assert_eq!(m.triangles, 1);
    assert_eq!(m.textures, 1);
}
#[test]
fn invalid_model() {
    assert!(Model::load(&fixture().with_extension("missing")).is_err());
    assert!(Model::load(&fixture().with_file_name("Cargo.toml")).is_err());
}
#[test]
fn zoom_preserves_pointer() {
    let mut c = Camera {
        zoom: 1.,
        x: 50.,
        y: -20.,
        ..Default::default()
    };
    c.zoom_at(150., 80., 2.);
    assert_eq!((c.x, c.y), (-50., -120.));
    c.zoom_at(150., 80., 1.);
    assert_eq!((c.x, c.y), (50., -20.));
}
#[test]
fn palettes() {
    let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Design/PinkPie");
    for name in ["BlueSea", "DarkOcean", "ShadowPink"] {
        let theme = d.join("Themes").join(format!("{name}.json"));
        let p = Design::load(Some(&theme)).unwrap();
        assert_ne!(p.palette["ink"], p.palette["canvas"]);
    }
}
#[test]
#[ignore = "Requires Open CASCADE sample data"]
fn cad() {
    let dir = PathBuf::from(std::env::var_os("OCCT_DATA").unwrap());
    for name in [
        "step/screw.step",
        "step/linkrods.step",
        "iges/bearing.iges",
        "occ/Ball.brep",
        "stl/propeller.stl",
    ] {
        let m = Model::load(&dir.join(name)).unwrap();
        assert!(m.triangles > 0, "{name}");
    }
}
pub(crate) fn animated_window(viewer: &Rc<crate::App>, image: &Path) {
    let window = viewer.window.clone();
    assert!(viewer.mesh.get().is_none());
    viewer
        .receive_drop(&[gio::File::for_path(fixture()).uri()])
        .unwrap();
    assert!(
        viewer
            .receive_drop(&[gio::File::for_path(image).uri()])
            .is_err()
    );
    let app = viewer.mesh.get().unwrap().clone();
    let wait = |ready: &dyn Fn() -> bool| {
        let start = Instant::now();
        while !ready() {
            assert!(start.elapsed().as_secs() < 10);
            glib::MainContext::default().iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    };
    wait(&|| app.state.borrow().time > 0.1);
    app.act("clips");
    let key = {
        let s = app.state.borrow();
        let [x, y, w, h] = s.control("clips");
        let p = &s.design.panels["clips"][1];
        s.hit((x + w - 30., y + h + p.rect[1] + 1.5 * p.rect[3]))
    };
    assert_eq!(key, "clip1");
    app.act(&key);
    assert_eq!(app.state.borrow().cam.clip, 1);
    wait(&|| app.state.borrow().time > 0.1);
    app.act("play");
    wait(&|| !app.state.borrow().ticking);
    app.act("in");
    assert!(app.state.borrow().cam.zoom > 1.);
    app.act("fit");
    assert_eq!(app.state.borrow().cam.zoom, 1.);
    assert!(app.state.borrow().message.is_empty());
    let a = centroid(&app, 0, 0.);
    let b = centroid(&app, 0, 1.);
    assert!(b.0 - a.0 > 20. && (a.1 - b.1).abs() < 2., "{a:?} {b:?}");
    let a = centroid(&app, 1, 0.);
    let b = centroid(&app, 1, 1.);
    assert!(b.1 - a.1 > 20. && (a.0 - b.0).abs() < 2., "{a:?} {b:?}");
    for _ in 0..2 {
        viewer
            .receive_drop(&[gio::File::for_path(image).uri()])
            .unwrap();
        wait(&|| viewer.state.borrow().image.is_some());
        assert!(!app.active());
        assert!(app.state.borrow().model.is_none());
        assert!(!app.gl.is_realized());
        viewer.act("edit");
        assert!(viewer.state.borrow().editor.is_some());
        viewer.act("cancel");
        viewer.load(fixture()).unwrap();
        wait(&|| app.active() && app.state.borrow().time > 0.1);
        assert!(viewer.state.borrow().image.is_none());
        assert_eq!(viewer.window, window);
    }
    app.window.close();
}

#[test]
fn vrml_box() {
    let m = Model::load(&fixture().with_extension("wrl")).unwrap();
    assert_eq!(m.triangles, 12);
}

// Read only the test GLArea's framebuffer. The textured triangle moves along one
// axis in each clip. A ticking counter alone would not prove it was rendered.
fn centroid(app: &App, clip: u32, time: f64) -> (f64, f64) {
    #[link(name = "GL")]
    unsafe extern "C" {
        fn glReadPixels(x: i32, y: i32, w: i32, h: i32, format: u32, kind: u32, data: *mut u8);
        fn glViewport(x: i32, y: i32, w: i32, h: i32);
    }
    app.gl.make_current();
    app.gl.attach_buffers();
    let w = app.gl.allocated_width() * app.gl.scale_factor();
    let h = app.gl.allocated_height() * app.gl.scale_factor();
    let mut buffer = vec![0u8; (w * h * 4) as usize];
    let mut s = app.state.borrow_mut();
    let State {
        model,
        renderer,
        cam,
        ..
    } = &mut *s;
    cam.clip = clip;
    unsafe { glViewport(0, 0, w, h) }
    renderer
        .draw(model.as_mut().unwrap(), cam, time, [0; 3])
        .unwrap();
    // GL_RGBA and GL_UNSIGNED_BYTE use exactly four bytes per pixel.
    unsafe { glReadPixels(0, 0, w, h, 0x1908, 0x1401, buffer.as_mut_ptr()) }
    let (mut x, mut y, mut n) = (0., 0., 0.);
    for (i, p) in buffer.as_chunks::<4>().0.iter().enumerate() {
        if p[..3] != [0; 3] {
            x += (i % w as usize) as f64;
            y += (i / w as usize) as f64;
            n += 1.;
        }
    }
    assert!(n > 100.);
    (x / n, y / n)
}

#[test]
fn obj_relative_texture() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join("Деталь 1.obj");
    std::fs::write(&file,"mtllib tile.mtl\nv 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0 1\nusemtl tile\nf 1/1 2/2 3/3\n").unwrap();
    std::fs::write(root.join("tile.mtl"), "newmtl tile\nmap_Kd tile.png\n").unwrap();
    let json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(fixture()).unwrap()).unwrap();
    let data = json["images"][0]["uri"]
        .as_str()
        .unwrap()
        .split_once(',')
        .unwrap()
        .1;
    std::fs::write(root.join("tile.png"), glib::base64_decode(data)).unwrap();
    let m = Model::load(&file).unwrap();
    assert_eq!((m.triangles, m.textures), (1, 1));
    assert!(m.clips.is_empty());
}
