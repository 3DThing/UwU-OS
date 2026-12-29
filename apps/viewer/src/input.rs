//! Pointer gestures, keyboard commands and GTK signal registration.
use super::*;
use uwu_gtk_shortcuts::{Scope, Shortcuts};
use uwu_preferences::shortcuts::Command;
impl State {
    pub(super) fn zoom_at(&mut self, (u, v): Point, steps: f64) -> bool {
        if steps == 0.
            || !steps.is_finite()
            || self.loading
            || self.image.is_none()
            || !self.popup.is_empty()
            || self.drag.is_some()
        {
            return false;
        }
        let scale = self.layout().0;
        let (x, y, z) = self.transform();
        let [lo, hi] = self.design.zoom_limits;
        let next = (z * scale * self.design.zoom_step.powf(steps)).clamp(lo, hi);
        if next == z * scale {
            return false;
        }
        // Keep the image point under the pointer stationary.
        let (px, py) = ((u / scale - x) / z, (v / scale - y) / z);
        self.zoom = next;
        let (a, b, k) = self.transform();
        self.pan.0 += u / scale - a - px * k;
        self.pan.1 += v / scale - b - py * k;
        true
    }
}
pub(super) enum WindowGesture {
    Resize(gdk::WindowEdge),
    Move,
}

pub(super) fn window_gesture(
    window: &gtk::Window,
    (u, v): Point,
    size: Point,
    border: Option<f64>,
    key: &str,
) -> Option<WindowGesture> {
    if let Some(border) = border
        && !window.is_maximized()
    {
        let edge = match (
            u < border,
            v < border,
            u > size.0 - border,
            v > size.1 - border,
        ) {
            (true, true, _, _) => Some(gdk::WindowEdge::NorthWest),
            (_, true, true, _) => Some(gdk::WindowEdge::NorthEast),
            (true, _, _, true) => Some(gdk::WindowEdge::SouthWest),
            (_, _, true, true) => Some(gdk::WindowEdge::SouthEast),
            (true, _, _, _) => Some(gdk::WindowEdge::West),
            (_, true, _, _) => Some(gdk::WindowEdge::North),
            (_, _, true, _) => Some(gdk::WindowEdge::East),
            (_, _, _, true) => Some(gdk::WindowEdge::South),
            _ => None,
        };
        if let Some(edge) = edge {
            return Some(WindowGesture::Resize(edge));
        }
    }
    (key == "drag").then_some(WindowGesture::Move)
}

impl WindowGesture {
    pub(super) fn begin(
        self,
        window: &gtk::Window,
        event: &gdk::EventButton,
        maximize: impl FnOnce(),
    ) {
        let (x, y) = event.root();
        match self {
            Self::Resize(edge) => {
                window.begin_resize_drag(edge, 1, x as i32, y as i32, event.time())
            }
            Self::Move if event.event_type() == gdk::EventType::DoubleButtonPress => maximize(),
            Self::Move => window.begin_move_drag(1, x as i32, y as i32, event.time()),
        }
    }
}

impl App {
    fn press(self: &Rc<Self>, event: &gdk::EventButton) {
        if event.button() != 1 {
            return;
        }
        let mut s = self.state.borrow_mut();
        let (u, v) = event.position();
        let scale = s.layout().0;
        let p = (u / scale, v / scale);
        let (key, rect) = s.hit(p);
        let key = key.to_owned();
        if let Some(gesture) = crate::input::window_gesture(
            &self.window,
            (u, v),
            s.size,
            s.popup.is_empty().then_some(s.design.resize_edge),
            &key,
        ) {
            drop(s);
            gesture.begin(&self.window, event, || self.act("maximize"));
            return;
        }
        match key.as_str() {
            "canvas" => {
                if s.loading || s.saving {
                    return;
                }
                let Some(im) = s.image.clone() else {
                    return;
                };
                if s.editor.is_some() {
                    let (x, y, z) = s.transform();
                    if !contains([x, y, z * im.width() as f64, z * im.height() as f64], p) {
                        return;
                    }
                    let t = &s.design.tools[&s.tool];
                    let stroke = Stroke {
                        tool: s.tool,
                        color: rgb(s.hsv),
                        width: t.width,
                        strength: t.strength,
                        points: vec![s.point(p)],
                    };
                    if let Err(e) = s.editor.as_mut().unwrap().start(&im, stroke) {
                        drop(s);
                        self.error(&e.to_string());
                        return;
                    }
                }
                s.drag = Some((key, rect, p));
                self.area.queue_draw()
            }
            "width" | "strength" | "sv" | "hue" => {
                s.move_control(&key, rect, p);
                let color = s.popup == "palette";
                s.drag = Some((key, rect, p));
                drop(s);
                if color {
                    self.sync_color()
                }
                self.area.queue_draw()
            }
            _ => {
                drop(s);
                self.act(&key)
            }
        }
    }
    pub(super) fn invalidate(&self, s: &State, [x, y, w, h]: Rect) {
        let scale = s.layout().0;
        self.area.queue_draw_area(
            (x * scale).floor() as i32 - 2,
            (y * scale).floor() as i32 - 2,
            (w * scale).ceil() as i32 + 5,
            (h * scale).ceil() as i32 + 5,
        );
    }
    fn motion(&self, (u, v): Point) {
        let mut s = self.state.borrow_mut();
        let scale = s.layout().0;
        let p = (u / scale, v / scale);
        if let Some((key, r, last)) = s.drag.take() {
            if key == "canvas" {
                if s.editor.is_some() {
                    let pos = s.point(p);
                    let ratio = s.ratio;
                    let im = s.image.as_ref().unwrap().clone();
                    if let Err(e) = s.editor.as_mut().unwrap().extend(&im, pos, ratio) {
                        drop(s);
                        self.error(&e.to_string());
                        return;
                    }
                    if s.tool != Tool::Crop {
                        let radius =
                            s.design.tools[&s.tool].width as f64 * s.transform().2 / 2. + 2.;
                        self.invalidate(
                            &s,
                            [
                                last.0.min(p.0) - radius,
                                last.1.min(p.1) - radius,
                                (last.0 - p.0).abs() + 2. * radius,
                                (last.1 - p.1).abs() + 2. * radius,
                            ],
                        );
                        s.drag = Some((key, r, p));
                        return;
                    }
                } else {
                    s.pan.0 += p.0 - last.0;
                    s.pan.1 += p.1 - last.1
                }
            } else {
                s.move_control(&key, r, p)
            }
            s.drag = Some((key, r, p));
            let color = s.popup == "palette";
            drop(s);
            if color {
                self.sync_color()
            }
        } else {
            let key = s.hit(p).0;
            if key == s.hover {
                return;
            }
            if s.popup.is_empty() {
                for k in [s.hover.as_str(), key] {
                    if !matches!(k, "" | "canvas" | "drag") {
                        self.invalidate(&s, s.control(k))
                    }
                }
                s.hover = key.to_owned();
                return;
            }
            s.hover = key.to_owned()
        }
        self.area.queue_draw()
    }
    pub(super) fn receive_drop(
        self: &Rc<Self>,
        uris: &[glib::GString],
    ) -> Result<(), &'static str> {
        let [uri] = uris else {
            return Err("Перетащите один файл.");
        };
        let path = gio::File::for_uri(uri)
            .path()
            .ok_or("Нужен локальный файл.")?;
        let s = self.state.borrow();
        if s.saving || s.drag.is_some() || !s.popup.is_empty() || self.chooser.borrow().is_some() {
            return Err("Завершите текущее действие перед открытием файла.");
        }
        if s.editor.as_ref().is_some_and(Editor::has_changes) {
            return Err(
                "Сохраните изменения или отмените редактирование перед открытием другого файла.",
            );
        }
        drop(s);
        self.load(path)
    }

    pub(super) fn connect(self: &Rc<Self>) {
        let targets = [gtk::TargetEntry::new(
            "text/uri-list",
            gtk::TargetFlags::empty(),
            0,
        )];
        self.window
            .drag_dest_set(gtk::DestDefaults::MOTION, &targets, gdk::DragAction::COPY);
        self.window
            .connect_drag_drop(|window, context, _, _, time| {
                let Some(target) = window.drag_dest_find_target(context, None) else {
                    return false;
                };
                window.drag_get_data(context, &target, time);
                true
            });
        let app = self.clone();
        self.window
            .connect_drag_data_received(move |_, context, _, _, data, _, time| {
                let result = app.receive_drop(&data.uris());
                context.drag_finish(result.is_ok(), false, time);
                if let Err(message) = result {
                    app.error(message);
                }
            });

        let app = self.clone();
        self.area.connect_draw(move |area, c| {
            if let Err(e) = app.state.borrow().draw(c, area) {
                eprintln!("UwU Viewer: {e}")
            }
            glib::Propagation::Stop
        });
        let app = self.clone();
        self.area.connect_size_allocate(move |_, alloc| {
            let size = (alloc.width() as f64, alloc.height() as f64);
            if app.state.borrow().size != size {
                app.state.borrow_mut().size = size;
                app.place_entry()
            }
        });
        let app = self.clone();
        self.area.connect_map(move |_| {
            let _ = app.wake.try_send(());
        });
        let app = self.clone();
        self.area.connect_button_press_event(move |_, e| {
            app.press(e);
            glib::Propagation::Stop
        });
        let app = self.clone();
        self.area.connect_button_release_event(move |_, _| {
            app.state.borrow_mut().drag = None;
            glib::Propagation::Stop
        });
        let app = self.clone();
        self.area.connect_motion_notify_event(move |_, e| {
            app.motion(e.position());
            glib::Propagation::Stop
        });
        let app = self.clone();
        self.area.connect_scroll_event(move |_, e| {
            if !e.state().contains(gdk::ModifierType::CONTROL_MASK) {
                return glib::Propagation::Proceed;
            }
            let steps = match e.direction() {
                gdk::ScrollDirection::Up => 1.,
                gdk::ScrollDirection::Down => -1.,
                gdk::ScrollDirection::Smooth => -e.delta().1,
                _ => 0.,
            };
            if app.state.borrow_mut().zoom_at(e.position(), steps) {
                app.scale_vector();
                app.area.queue_draw();
            }
            glib::Propagation::Stop
        });
        let app = self.clone();
        self.entry.connect_changed(move |entry| {
            let mut s = app.state.borrow_mut();
            if s.popup == "palette"
                && let Some(color) = parse(&entry.text())
                && rgb(s.hsv) != color
            {
                s.hsv = to_hsv(color);
                app.area.queue_draw()
            }
        });
        let app = self.clone();
        self.entry.connect_activate(move |_| {
            let save = app.state.borrow().popup == "save";
            app.act(if save { "export" } else { "dismiss" })
        });
        let app = self.clone();
        let shortcuts = Shortcuts::shared();
        self.window.connect_key_press_event(move |w, e| {
            use Command::*;
            let key = match shortcuts.command(w, e, Scope::Viewer) {
                Some(ImageCancel) => "cancel",
                _ if WidgetExt::is_visible(&app.entry) => return glib::Propagation::Proceed,
                Some(ImageOpen) => "open",
                Some(ImageEdit) => "edit",
                Some(ImageSave) => "save",
                Some(ImageFit) => "fit",
                Some(ImageActual) => "actual",
                Some(ImageIn) => "in",
                Some(ImageOut) => "out",
                Some(ImageInfo) => "info",
                Some(ImageClose) => "close",
                Some(ImageUndo) => "undo",
                Some(ImageRedo) => "redo",
                _ => return glib::Propagation::Proceed,
            };
            if let Some(model) = app.active_model() {
                model.act(if key == "cancel" { "dismiss" } else { key });
            } else {
                app.act(key);
            }
            glib::Propagation::Stop
        });
        let app = self.clone();
        self.window.connect_window_state_event(move |_, e| {
            app.state.borrow_mut().maximized =
                e.new_window_state().contains(gdk::WindowState::MAXIMIZED);
            app.area.queue_draw();
            let _ = app.wake.try_send(());
            glib::Propagation::Proceed
        });
        let app = self.clone();
        self.window.connect_delete_event(move |window, _| {
            let mut state = app.state.borrow_mut();
            if state.saving || state.confirming_close {
                return glib::Propagation::Stop;
            }
            if !state.editor.as_ref().is_some_and(Editor::has_changes) {
                return glib::Propagation::Proceed;
            }
            let version = (state.generation, state.editor.as_ref().map(|e| e.revision));
            state.confirming_close = true;
            drop(state);
            let dialog = gtk::MessageDialog::new(
                Some(window),
                gtk::DialogFlags::DESTROY_WITH_PARENT,
                gtk::MessageType::Question,
                gtk::ButtonsType::None,
                "Сохранить изменения перед закрытием?",
            );
            use gtk::ResponseType as R;
            dialog.add_buttons(&[
                ("Продолжить работу", R::Cancel),
                ("Отбросить", R::Reject),
                ("Сохранить копию", R::Accept),
            ]);
            dialog.set_default_response(R::Cancel);
            let app = app.clone();
            dialog.connect_response(move |d, response| {
                d.hide();
                let mut state = app.state.borrow_mut();
                state.confirming_close = false;
                let changed = version
                    != (state.generation, state.editor.as_ref().map(|e| e.revision))
                    || state.saving;
                drop(state);
                match response {
                    R::Reject | R::Accept if changed => {
                        app.error("Изображение изменилось. Повторите закрытие.")
                    }
                    R::Accept => {
                        app.popup("save");
                        app.state.borrow_mut().close_after_export = true;
                    }
                    R::Reject => {
                        app.state.borrow_mut().editor = None;
                        app.window.close();
                    }
                    _ => {}
                }
                d.set_transient_for(gtk::Window::NONE);
                unsafe {
                    d.destroy();
                }
            });
            dialog.show_all();
            glib::Propagation::Stop
        });
        self.window.connect_destroy(|_| {
            if gtk::main_level() > 0 {
                gtk::main_quit()
            }
        });
    }
}
