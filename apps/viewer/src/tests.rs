use super::files::save_png;
use super::*;
fn stroke(tool: Tool) -> Stroke {
    Stroke {
        tool,
        width: 20,
        strength: 8,
        color: [255, 0, 0],
        points: vec![(245., 24.)],
    }
}
fn surface() -> ImageSurface {
    ImageSurface::create(cairo::Format::ARgb32, 512, 64).unwrap()
}
fn pixel(im: &ImageSurface, x: usize, y: usize) -> [u8; 4] {
    let mut value = [0; 4];
    im.with_data(|b| {
        let offset = y * im.stride() as usize + 4 * x;
        value.copy_from_slice(&b[offset..offset + 4])
    })
    .unwrap();
    value
}
fn render(e: &Editor, im: &ImageSurface) -> ImageSurface {
    let out = surface();
    e.render(&cairo::Context::new(&out).unwrap(), im).unwrap();
    out
}
#[test]
fn replacing_an_exported_branch_is_a_new_edit() {
    let im = surface();
    let mut e = Editor::default();
    e.start(&im, stroke(Tool::Pen)).unwrap();
    e.mark_exported();
    e.undo(&im, false).unwrap();
    e.undo(&im, true).unwrap();
    assert!(!e.has_changes());
    e.undo(&im, false).unwrap();
    e.start(&im, stroke(Tool::Eraser)).unwrap();
    assert!(e.has_changes());
}
#[test]
fn tools_history_and_transparency() {
    let im = surface();
    let mut e = Editor::default();
    e.start(&im, stroke(Tool::Pen)).unwrap();
    e.extend(&im, (280., 24.), 0.).unwrap();
    assert_eq!(pixel(&render(&e, &im), 256, 24), [0, 0, 255, 255]);
    e.start(&im, stroke(Tool::Eraser)).unwrap();
    assert_eq!(pixel(&render(&e, &im), 245, 24), [0; 4]);
    e.undo(&im, false).unwrap();
    assert_eq!(pixel(&render(&e, &im), 245, 24), [0, 0, 255, 255]);
    e.undo(&im, true).unwrap();
    assert_eq!(pixel(&render(&e, &im), 245, 24), [0; 4]);
    assert_eq!(pixel(&im, 256, 24), [0; 4]);
    e.start(&im, stroke(Tool::Crop)).unwrap();
    e.extend(&im, (277., 60.), 16. / 9.).unwrap();
    assert_eq!(e.crop, Some([245., 24., 32., 18.]));
    e.undo(&im, false).unwrap();
    assert!(e.crop.is_none());
}
#[test]
fn effect_on_tile_boundary() {
    let src = surface();
    let ctx = cairo::Context::new(&src).unwrap();
    ctx.set_source_rgb(1., 1., 1.);
    ctx.paint().unwrap();
    ctx.set_source_rgb(0., 0., 0.);
    ctx.rectangle(255., 0., 3., 64.);
    ctx.fill().unwrap();
    for tool in [Tool::Blur, Tool::Pixel] {
        let mut e = Editor::default();
        e.start(&src, stroke(tool)).unwrap();
        e.extend(&src, (280., 24.), 0.).unwrap();
        let out = render(&e, &src);
        for x in [255, 256] {
            assert!(pixel(&out, x, 24)[0] > 0);
            assert_eq!(pixel(&out, x, 60)[0], 0)
        }
    }
}
#[test]
fn themes_and_config() {
    for theme in [
        "theme",
        "Themes/ShadowPink",
        "Themes/DarkOcean",
        "Themes/BlueSea",
    ] {
        let p = PathBuf::from(format!("../../Design/PinkPie/{theme}.json"));
        let d = Design::load(Some(&p)).unwrap();
        assert_ne!(d.palette["ink"], d.palette["canvas"]);
    }
    assert!(Design::parse("{}").is_err());
}
#[test]
#[ignore = "needs GTK display"]
fn window_modes() {
    gtk::init().unwrap();
    let mut s =
        State::new(Design::parse(include_str!("../../../Design/PinkPie/imager.json")).unwrap());
    s.image = Some(ImageSurface::create(cairo::Format::ARgb32, 1440, 900).unwrap());
    s.format = "PNG".into();
    s.path = "fixture.png".into();
    let area = gtk::DrawingArea::new();
    let (x, y, z) = s.transform();
    assert!((x - 100.).abs() < 1e-8);
    assert_eq!((y, z), (76., 575. / 900.));
    assert_eq!(s.hit((900., 30.)).0, "edit");
    for panel in [
        "viewer", "file", "view", "info", "editor", "options", "palette", "save",
    ] {
        if panel == "editor" {
            s.editor = Some(Editor::default())
        }
        s.popup = if matches!(panel, "viewer" | "editor") {
            String::new()
        } else {
            panel.into()
        };
        let out = ImageSurface::create(cairo::Format::ARgb32, 1120, 735).unwrap();
        s.draw(&cairo::Context::new(&out).unwrap(), &area).unwrap();
        if let Some(dir) = std::env::var_os("IMAGER_TEST_OUTPUT") {
            let pix = gdk::pixbuf_get_from_surface(&out, 0, 0, 1120, 735).unwrap();
            pix.savev(PathBuf::from(dir).join(format!("{panel}.png")), "png", &[])
                .unwrap()
        }
    }
    s.popup.clear();
    s.editor = None;
    let original = s.image.replace(surface()).unwrap();
    let out = ImageSurface::create(cairo::Format::ARgb32, 1120, 735).unwrap();
    for editor in [None, Some(Editor::default())] {
        s.editor = editor;
        s.draw(&cairo::Context::new(&out).unwrap(), &area).unwrap();
        assert_eq!(pixel(&out, 560, 360), pixel(&out, 100, 360));
        assert_eq!(pixel(&out, 560, 360)[3], 255);
    }
    s.editor = None;
    s.image = Some(original);
    let pointer = (422., 251.);
    let before = s.point(pointer);
    assert!(s.zoom_at(pointer, 1.));
    let after = s.point(pointer);
    assert!((before.0 - after.0).abs() < 1e-8 && (before.1 - after.1).abs() < 1e-8);
    s.change_zoom("fit");
    let app = App::build(s);
    let id = app.window.clone();
    app.act("edit");
    assert!(app.state.borrow().editor.is_some());
    assert!((app.state.borrow().transform().2 - 562.8 / 900.).abs() < 1e-8);
    for key in ["pen", "eraser", "blur", "pixel", "crop"] {
        app.act(key);
        app.act("options");
        assert_eq!(app.state.borrow().popup, "options");
        app.act("dismiss");
    }
    app.act("pen");
    app.act("palette");
    app.act("swatch2");
    app.act("dismiss");
    app.act("save");
    app.act("cancel");
    app.act("cancel");
    assert_eq!(app.window, id);
    assert!(app.state.borrow().editor.is_none());
    assert_eq!(app.state.borrow().transform().2, z);
    let im = surface();
    let e = Editor::default();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("копия картинки #1.png");
    save_png(file.clone(), e.snapshot(&im).unwrap()).unwrap();
    assert!(save_png(file.clone(), e.snapshot(&im).unwrap()).is_err());
    assert_eq!(
        image::open(&file).unwrap().to_rgba8().get_pixel(0, 0).0,
        [0; 4]
    );
    let uri = gio::File::for_path(&file).uri();
    assert!(app.receive_drop(&[]).is_err());
    assert!(app.receive_drop(&[uri.clone(), uri.clone()]).is_err());
    app.act("edit");
    let mut editor = Editor::default();
    editor.start(&im, stroke(Tool::Pen)).unwrap();
    app.state.borrow_mut().editor = Some(editor);
    assert!(app.receive_drop(std::slice::from_ref(&uri)).is_err());
    app.state
        .borrow_mut()
        .editor
        .as_mut()
        .unwrap()
        .mark_exported();
    app.receive_drop(std::slice::from_ref(&uri)).unwrap();
    assert!(app.receive_drop(&[uri]).is_err());
    let context = glib::MainContext::default();
    context.block_on(async {
        for _ in 0..500 {
            if !app.state.borrow().loading {
                break;
            }
            glib::timeout_future(std::time::Duration::from_millis(10)).await;
        }
    });
    assert_eq!(app.state.borrow().path, file);
    assert_eq!(app.window, id);
    assert!(app.chooser.borrow().is_none());
}
#[test]
#[ignore = "needs GTK display"]
fn confirm_close() {
    gtk::init().unwrap();
    let mut state =
        State::new(Design::parse(include_str!("../../../Design/PinkPie/imager.json")).unwrap());
    let image = surface();
    let mut editor = Editor::default();
    editor.start(&image, stroke(Tool::Pen)).unwrap();
    state.image = Some(image);
    state.editor = Some(editor);
    let app = App::build(state);
    app.window.show_all();
    let wait = |ready: &dyn Fn() -> bool| {
        let context = glib::MainContext::default();
        for _ in 0..250 {
            if ready() {
                return;
            }
            context.iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(4));
        }
        panic!("close confirmation timeout");
    };
    for response in [
        gtk::ResponseType::Cancel,
        gtk::ResponseType::Accept,
        gtk::ResponseType::Reject,
    ] {
        app.act("close");
        wait(&|| app.state.borrow().confirming_close);
        let d = gtk::Window::list_toplevels()
            .into_iter()
            .find_map(|w| w.downcast::<gtk::MessageDialog>().ok())
            .unwrap();
        d.response(response);
        assert!(!app.state.borrow().confirming_close);
        if response == gtk::ResponseType::Accept {
            assert!(app.state.borrow().close_after_export);
            app.act("cancel");
            assert!(!app.state.borrow().close_after_export);
        }
        if response != gtk::ResponseType::Reject {
            assert!(app.state.borrow().editor.as_ref().unwrap().has_changes());
        }
    }
    wait(&|| !app.window.is_mapped());
}

#[test]
#[ignore = "needs Wayland and GL"]
fn model_window() {
    gtk::init().unwrap();
    let app = App::build(State::new(
        Design::parse(include_str!("../../../Design/PinkPie/imager.json")).unwrap(),
    ));
    app.window.show_all();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("input.png");
    save_png(
        file.clone(),
        Editor::default().snapshot(&surface()).unwrap(),
    )
    .unwrap();
    mesh::tests::animated_window(&app, &file);
}
#[test]
fn fit_centres_images_with_padding() {
    let (w, h) =
        image::image_dimensions("../../Design/PinkPie/WallPaper/pinkpie-nya-cel-centered.png")
            .unwrap();
    for (a, b) in [(1440, 900), (1586, 992), (w, h), (2800, 600), (320, 240)] {
        let (a, b) = (f64::from(a), f64::from(b));
        let (x, y, z) = view::image_transform([0., 60., 1120., 607.], (a, b), 32., None, (0., 0.));
        assert!((x + a * z / 2. - 560.).abs() < 1e-8 && (y + b * z / 2. - 363.5).abs() < 1e-8);
        assert!(x >= 16. - 1e-8 && y >= 76. - 1e-8 && z <= 1.);
        assert!((x - 16.).abs() < 1e-8 || (y - 76.).abs() < 1e-8 || z == 1.);
    }
}
#[test]
#[ignore = "set IMAGER_FIXTURES to a folder containing still.* and anim.* images"]
fn formats() {
    let dir = std::env::var_os("IMAGER_FIXTURES").unwrap();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        println!("{}", path.display());
        let animated = path.file_stem().unwrap() == "anim";
        let (tx, rx) = async_channel::bounded(1);
        let worker = std::thread::spawn(move || decode::stream(&path, &tx));
        let f = rx.recv_blocking().unwrap().unwrap();
        assert_eq!(f.delay > 0, animated);
        if animated {
            let next = rx.recv_blocking().unwrap().unwrap();
            assert_ne!(f.data, next.data)
        }
        rx.close();
        worker.join().unwrap().unwrap();
    }
}

#[test]
fn export_preserves_translucent_pixels() {
    let src = surface();
    let c = cairo::Context::new(&src).unwrap();
    c.set_source_rgba(1., 0., 0., 0.5);
    c.paint().unwrap();
    let mut e = Editor::default();
    e.start(&src, stroke(Tool::Pixel)).unwrap();
    e.start(&src, stroke(Tool::Eraser)).unwrap();
    let mut encoded = Vec::new();
    e.snapshot(&src).unwrap().encode(&mut encoded).unwrap();
    let png = image::load_from_memory(&encoded).unwrap().to_rgba8();
    assert_eq!(png.get_pixel(245, 24).0, [255, 0, 0, 128]);
}
