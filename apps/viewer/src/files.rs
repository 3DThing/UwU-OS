//! Loading, frame scheduling, vector rasterization and atomic copy export.
use super::*;
use std::time::Duration;
impl App {
    pub(super) fn open(self: &Rc<Self>) {
        if self.chooser.borrow().is_some() {
            return;
        }
        let chooser = gtk::FileChooserNative::new(
            Some("Открыть файл"),
            Some(&self.window),
            gtk::FileChooserAction::Open,
            Some("Открыть"),
            Some("Отмена"),
        );
        let app = self.clone();
        chooser.connect_response(move |d, r| {
            app.chooser.borrow_mut().take();
            if r == gtk::ResponseType::Accept
                && let Some(path) = d.filename()
                && let Err(e) = app.load(path)
            {
                app.error(e)
            }
        });
        *self.chooser.borrow_mut() = Some(chooser.clone());
        chooser.show();
    }
    pub(super) fn active_model(&self) -> Option<&Rc<mesh::App>> {
        self.mesh.get().filter(|m| m.active())
    }
    pub(super) fn show_model(&self, overlay: &gtk::Overlay) {
        let mut s = self.state.borrow_mut();
        if let Some(rx) = s.receiver.take() {
            rx.close();
        }
        if let Some(id) = s.pending_zoom.take() {
            id.remove();
        }
        let _ = self.wake.try_send(());
        s.generation += 1;
        s.image = None;
        s.vector = None;
        s.path.clear();
        s.format.clear();
        s.editor = None;
        s.animated = false;
        s.popup.clear();
        s.drag = None;
        drop(s);
        self.window.remove(&self.images);
        self.window.add(overlay);
        overlay.show_all();
    }
    pub(super) fn load(self: &Rc<Self>, path: PathBuf) -> Result<(), &'static str> {
        if self.state.borrow().loading || self.mesh.get().is_some_and(|m| m.loading()) {
            return Err("Дождитесь окончания загрузки файла.");
        }
        if mesh::supports(&path) {
            self.state.borrow_mut().loading = true;
            self.area.queue_draw();
            self.mesh.get_or_init(|| mesh::build(self)).load(path);
            return Ok(());
        }
        let (tx, rx) = async_channel::bounded(1);
        let gen_id = {
            let mut s = self.state.borrow_mut();
            if let Some(old) = s.receiver.take() {
                old.close();
            }
            let _ = self.wake.try_send(());
            s.generation += 1;
            s.receiver = Some(rx.clone());
            s.loading = true;
            s.generation
        };
        self.area.queue_draw();
        let file = path.clone();
        std::thread::spawn(move || {
            if let Err(e) = decode::stream(&file, &tx) {
                let _ = tx.send_blocking(Err(e));
            }
        });
        let app = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let mut first = true;
            while let Ok(result) = rx.recv().await {
                if app.state.borrow().generation != gen_id {
                    break;
                }
                let f = match result {
                    Ok(f) => f,
                    Err(e) => {
                        app.state.borrow_mut().loading = false;
                        app.area.queue_draw();
                        app.error(&e);
                        break;
                    }
                };

                let initial = first;
                let surface = match ImageSurface::create_for_data(
                    f.data,
                    cairo::Format::ARgb32,
                    f.width,
                    f.height,
                    f.stride,
                ) {
                    Ok(im) => im,
                    Err(e) => {
                        app.state.borrow_mut().loading = false;
                        app.area.queue_draw();
                        app.error(&e.to_string());
                        break;
                    }
                };
                {
                    let mut s = app.state.borrow_mut();
                    if first {
                        s.path = path.clone();
                        s.format = f.format;
                        s.alpha = f.alpha;
                        s.vector = None;
                        s.loading = false;
                        s.animated = f.delay > 0;
                        s.zoom = 0.;
                        s.pan = (0., 0.);
                        s.editor = None;
                        s.drag = None;
                        first = false;
                    }
                    s.image = Some(surface);
                }
                if initial {
                    if let Some(model) = app.active_model() {
                        model.detach();
                        app.window.add(&app.images);
                        app.images.show_all();
                    }
                    app.area.queue_draw()
                } else {
                    let s = app.state.borrow();
                    let (x, y, z) = s.transform();
                    app.invalidate(&s, [x, y, z * f.width as f64, z * f.height as f64])
                }
                if f.delay == 0 {
                    break;
                }
                glib::timeout_future(Duration::from_micros(f.delay.clamp(10_000, 3_600_000_000)))
                    .await;
                loop {
                    if app.state.borrow().generation != gen_id {
                        return;
                    }
                    if app.state.borrow().editor.is_none()
                        && app.area.is_mapped()
                        && !app
                            .window
                            .window()
                            .is_some_and(|w| w.state().contains(gdk::WindowState::ICONIFIED))
                    {
                        break;
                    }
                    let _ = app.resume.recv().await;
                }
            }
            rx.close();
        });
        Ok(())
    }
    pub(super) fn export(self: &Rc<Self>) {
        let name = self.entry.text();
        let name = name.trim();
        if name.is_empty()
            || name.contains('/')
            || !name.to_lowercase().ends_with(".png")
            || name.len() <= 4
        {
            self.error("Укажите имя файла с расширением .png");
            return;
        }
        let mut s = self.state.borrow_mut();
        if s.saving {
            return;
        }
        let Some(editor) = &s.editor else { return };
        let dst = s.destination().join(name);
        let data = match editor.snapshot(s.image.as_ref().unwrap()) {
            Ok(img) => img,
            Err(e) => {
                drop(s);
                self.error(&e);
                return;
            }
        };
        s.saving = true;
        drop(s);
        let app = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let result = gio::spawn_blocking(move || save_png(dst, data)).await;
            app.state.borrow_mut().saving = false;
            match result {
                Ok(Ok(())) => {
                    if let Some(editor) = app.state.borrow_mut().editor.as_mut() {
                        editor.mark_exported();
                    }
                    let close = app.state.borrow().close_after_export;
                    app.popup("");
                    if close {
                        app.window.close();
                    }
                }
                Ok(Err(e)) => app.error(&e),
                Err(_) => app.error("Ошибка записи PNG"),
            }
        });
    }
    pub(super) fn scale_vector(self: &Rc<Self>) {
        let mut s = self.state.borrow_mut();
        if let Some(id) = s.pending_zoom.take() {
            id.remove()
        }
        if s.format != "SVG" || s.zoom <= 1. {
            s.vector = None;
            return;
        }
        let app = self.clone();
        s.pending_zoom = Some(glib::timeout_add_local_once(
            Duration::from_millis(90),
            move || {
                let mut s = app.state.borrow_mut();
                s.pending_zoom = None;
                if s.format != "SVG" || s.zoom <= 1. {
                    return;
                }
                let (generation, zoom, path) = (s.generation, s.zoom, s.path.clone());
                let im = s.image.as_ref().unwrap();
                let (w, h) = (im.width() as f64, im.height() as f64);
                // Limit the additional raster cache to 32 MiB.
                let scale = zoom.min((8_388_608. / (w * h)).sqrt());
                if scale <= 1. {
                    return;
                }
                let size = ((w * scale).round() as u32, (h * scale).round() as u32);
                drop(s);
                glib::MainContext::default().spawn_local(async move {
                    let result = gio::spawn_blocking(move || decode::scaled_svg(&path, size)).await;
                    let mut s = app.state.borrow_mut();
                    if s.generation != generation || s.zoom != zoom {
                        return;
                    }
                    if let Ok(Ok(f)) = result {
                        s.vector = ImageSurface::create_for_data(
                            f.data,
                            cairo::Format::ARgb32,
                            f.width,
                            f.height,
                            f.stride,
                        )
                        .ok();
                        app.area.queue_draw()
                    }
                });
            },
        ));
    }
}
pub(super) fn save_png(path: PathBuf, data: Snapshot) -> Result<(), String> {
    let mut file =
        tempfile::NamedTempFile::new_in(path.parent().unwrap()).map_err(|e| e.to_string())?;
    data.encode(&mut file).map_err(|e| e.to_string())?;
    file.persist_noclobber(&path)
        .map_err(|e| format!("{} — {}", path.display(), e.error))?;
    Ok(())
}
