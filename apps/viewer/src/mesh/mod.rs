mod model;
mod view;
use gtk::{gdk, glib, prelude::*};
use model::*;
use std::{cell::RefCell, path::PathBuf, rc::Rc, time::Instant};

use view::*;
struct State {
    design: Design,
    size: Point,
    model: Option<Model>,
    renderer: Renderer,
    cam: Camera,
    path: PathBuf,
    loading: bool,
    message: String,
    hover: String,
    popup: String,
    offset: usize,
    drag: Option<(Point, bool)>,
    maximized: bool,
    playing: bool,
    time: f64,
    last: Option<Instant>,
    ticking: bool,
}
impl State {
    fn zoom(&mut self, point: Point, steps: f64) {
        let [a, b] = self.design.zoom_limits;
        let z = (self.cam.zoom as f64 * self.design.zoom_step.powf(steps)).clamp(a, b);
        let [x, y, w, h] = self.canvas();
        self.cam.zoom_at(
            (point.0 - x - w / 2.) as f32,
            (point.1 - y - h / 2.) as f32,
            z as f32,
        );
    }
}
pub(super) struct App {
    owner: std::rc::Weak<super::App>,
    overlay: gtk::Overlay,
    window: gtk::Window,
    area: gtk::DrawingArea,
    gl: gtk::GLArea,
    state: RefCell<State>,
}
impl App {
    fn refresh(&self) {
        self.gl.queue_render();
        self.area.queue_draw()
    }
    fn schedule(self: &Rc<Self>) {
        let mut s = self.state.borrow_mut();
        if s.ticking || !s.playing {
            return;
        }
        s.ticking = true;
        let a = self.clone();
        self.gl.add_tick_callback(move |gl, _| {
            let mut s = a.state.borrow_mut();
            if !s.playing {
                s.ticking = false;
                s.last = None;
                return glib::ControlFlow::Break;
            }
            let now = Instant::now();
            if let Some(last) = s.last.replace(now) {
                s.time += (now - last).as_secs_f64().min(0.1)
            }
            gl.queue_render();
            glib::ControlFlow::Continue
        });
    }
    pub(super) fn load(self: &Rc<Self>, path: PathBuf) {
        let mut s = self.state.borrow_mut();
        if s.loading {
            return;
        }
        let resume = s.playing;
        s.loading = true;
        s.popup.clear();
        s.drag = None;
        s.playing = false;
        s.message = "Загрузка…".into();
        drop(s);
        self.area.queue_draw();
        let (tx, rx) = async_channel::bounded(1);
        let file = path.clone();
        std::thread::spawn(move || {
            let _ = tx.send_blocking(Model::load(&file));
        });
        let a = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let result = rx.recv().await.unwrap_or_else(|e| Err(e.to_string()));
            let Some(owner) = a.owner.upgrade() else {
                return;
            };
            owner.state.borrow_mut().loading = false;
            owner.area.queue_draw();
            if result.is_ok() && !a.active() {
                owner.show_model(&a.overlay);
            }
            let mut s = a.state.borrow_mut();
            s.loading = false;
            match result {
                Ok(model) => {
                    a.gl.make_current();
                    if let Some(e) = a.gl.error() {
                        s.message = e.to_string();
                        a.area.queue_draw();
                        return;
                    }
                    s.renderer.release();
                    s.model = Some(model);
                    s.path = path;
                    s.cam = Camera::default();
                    s.cam.fit(1.);
                    s.message.clear();
                    s.time = 0.;
                    s.last = None;
                    s.playing = s.count() > 0;
                    s.offset = 0;
                }
                Err(e) => {
                    eprintln!("UwU Viewer: {e}");
                    s.message.clear();
                    s.playing = resume;
                    drop(s);
                    a.schedule();
                    owner.error(&e);
                    a.refresh();
                    return;
                }
            }
            drop(s);
            a.refresh();
            a.schedule();
        });
    }
    pub(super) fn active(&self) -> bool {
        self.overlay.parent().is_some()
    }
    pub(super) fn loading(&self) -> bool {
        self.state.borrow().loading
    }
    pub(super) fn detach(&self) {
        self.window.remove(&self.overlay);
        let mut s = self.state.borrow_mut();
        s.path.clear();
        s.popup.clear();
        s.drag = None;
        s.last = None;
    }
    pub(super) fn reload(&self, path: Option<&std::path::Path>) {
        match Design::load(path) {
            Ok(d) => {
                let [w, h] = d.minimum_size;
                self.area.set_size_request(w, h);
                let size = self.state.borrow().size;
                self.state.borrow_mut().design = d;
                self.resize(size);
            }
            Err(e) => eprintln!("{e}"),
        }
    }
    pub(super) fn act(self: &Rc<Self>, key: &str) {
        let mut s = self.state.borrow_mut();
        s.popup.clear();
        s.hover.clear();
        match key {
            "close" | "minimize" | "maximize" => {
                drop(s);
                super::window_action(&self.window, key);
                return;
            }
            "open" => {
                drop(s);
                self.area.queue_draw();
                if let Some(owner) = self.owner.upgrade() {
                    owner.open()
                }
                return;
            }
            "file" | "view" => s.popup = key.into(),
            _ if s.model.is_none() || s.loading => {}
            "clips" if s.count() > 0 => {
                s.offset = (s.cam.clip as usize).min(s.count().saturating_sub(s.rows()));
                s.popup = key.into()
            }
            "info" => s.popup = key.into(),
            "fit" | "actual" | "half" | "three_quarters" => s.cam.fit(match key {
                "half" => 0.5,
                "three_quarters" => 0.75,
                _ => 1.,
            }),
            "in" | "out" => {
                let [x, y, w, h] = s.canvas();
                s.zoom((x + w / 2., y + h / 2.), if key == "in" { 1. } else { -1. })
            }
            "play" => {
                s.playing = !s.playing;
                s.last = None
            }
            _ => {
                if let Some(i) = key
                    .strip_prefix("clip")
                    .and_then(|v| v.parse::<usize>().ok())
                    .filter(|i| *i < s.count())
                {
                    s.cam.clip = i as u32;
                    s.playing = true;
                    s.time = 0.;
                    s.last = None
                }
            }
        }
        drop(s);
        self.refresh();
        self.schedule()
    }
    fn press(self: &Rc<Self>, event: &gdk::EventButton) {
        let mut s = self.state.borrow_mut();
        let (u, v) = event.position();
        let key = s.hit((u, v));
        if event.button() != 1 && !(key == "canvas" && event.button() == 2) {
            return;
        }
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
                if s.model.is_some() {
                    s.drag = Some(((u, v), event.button() == 2))
                }
            }
            _ => {
                drop(s);
                self.act(&key)
            }
        }
    }
    fn resize(&self, size: Point) {
        let mut s = self.state.borrow_mut();
        s.size = size;
        let [x, y, w, h] = s.canvas();
        s.offset = s.offset.min(s.count().saturating_sub(s.rows()));
        drop(s);
        self.gl.set_margin_top(y.round() as i32);
        self.gl.set_margin_bottom((size.1 - y - h).round() as i32);
        self.gl.set_margin_start(x.round() as i32);
        self.gl.set_margin_end((size.0 - x - w).round() as i32);
        self.refresh();
    }
    fn connect(self: &Rc<Self>) {
        let a = self.clone();
        self.gl.connect_render(move |gl, _| {
            let mut s = a.state.borrow_mut();
            let State {
                renderer,
                model,
                cam,
                design,
                time,
                ..
            } = &mut *s;
            if let Some(m) = model {
                cam.width = gl.allocated_width() as f32;
                cam.height = gl.allocated_height() as f32;
                cam.padding = design.padding as f32;
                if let Err(e) = renderer.draw(m, cam, *time, design.palette["canvas"]) {
                    eprintln!("UwU Viewer: {e}");
                    s.message = e;
                    s.playing = false;
                    s.model = None;
                    s.renderer.release();
                    a.area.queue_draw()
                }
            }
            glib::Propagation::Stop
        });
        let a = self.clone();
        self.gl.connect_realize({
            let app = self.clone();
            move |_| {
                let s = app.state.borrow();
                if s.model.is_none() && !s.path.as_os_str().is_empty() && !s.loading {
                    let path = s.path.clone();
                    drop(s);
                    app.load(path)
                }
            }
        });
        self.gl.connect_unrealize(move |gl| {
            gl.make_current();
            let mut s = a.state.borrow_mut();
            s.renderer.release();
            s.model = None;
            s.playing = false;
        });
        let a = self.clone();
        self.area.connect_size_allocate(move |_, r| {
            let size = (r.width() as f64, r.height() as f64);
            if a.state.borrow().size != size {
                a.resize(size)
            }
        });
        let a = self.clone();
        self.area.connect_draw(move |area, c| {
            if let Err(e) = a.state.borrow().draw(c, area) {
                eprintln!("{e}")
            }
            glib::Propagation::Stop
        });
        let a = self.clone();
        self.area.connect_button_press_event(move |_, e| {
            a.press(e);
            glib::Propagation::Stop
        });
        let a = self.clone();
        self.area.connect_button_release_event(move |_, _| {
            a.state.borrow_mut().drag = None;
            glib::Propagation::Stop
        });
        let a = self.clone();
        self.area.connect_motion_notify_event(move |_, e| {
            let mut s = a.state.borrow_mut();
            let (x, y) = e.position();
            if let Some(((u, v), pan)) = s.drag {
                if pan {
                    s.cam.x += (x - u) as f32;
                    s.cam.y += (y - v) as f32
                } else {
                    s.cam.yaw += ((x - u) * s.design.rotation_speed) as f32;
                    s.cam.pitch += ((y - v) * s.design.rotation_speed) as f32
                }
                s.drag = Some(((x, y), pan));
                a.gl.queue_render()
            } else {
                let key = s.hit((x, y));
                if key != s.hover {
                    s.hover = key;
                    a.area.queue_draw()
                }
            }
            glib::Propagation::Stop
        });
        let a = self.clone();
        self.area.connect_scroll_event(move |_, e| {
            let mut s = a.state.borrow_mut();
            let steps = match e.direction() {
                gdk::ScrollDirection::Up => 1.,
                gdk::ScrollDirection::Down => -1.,
                gdk::ScrollDirection::Smooth => -e.delta().1,
                _ => 0.,
            };
            if s.popup == "clips" && steps != 0. {
                s.offset = (s.offset as isize - steps.signum() as isize)
                    .clamp(0, s.count().saturating_sub(s.rows()) as isize)
                    as usize;
                s.hover = s.hit(e.position());
                a.area.queue_draw()
            } else if s.model.is_some()
                && s.popup.is_empty()
                && e.state().contains(gdk::ModifierType::CONTROL_MASK)
                && contains(s.canvas(), e.position())
            {
                s.zoom(e.position(), steps);
                a.refresh()
            }
            glib::Propagation::Stop
        });
        let a = self.clone();
        self.window.connect_window_state_event(move |_, e| {
            a.state.borrow_mut().maximized =
                e.new_window_state().contains(gdk::WindowState::MAXIMIZED);
            a.area.queue_draw();
            glib::Propagation::Proceed
        });
    }
}
pub(super) fn build(owner: &Rc<super::App>) -> Rc<App> {
    let theme = uwu_preferences::active_theme_path();
    let design = Design::load(theme.as_deref()).unwrap_or_else(|e| {
        eprintln!("UwU Viewer: {e}");
        Design::parse(
            include_str!("../../../../Design/PinkPie/mesh.json"),
            theme.as_deref(),
        )
        .or_else(|_| Design::parse(include_str!("../../../../Design/PinkPie/mesh.json"), None))
        .expect("PinkPie")
    });
    let [_, _, w, h] = design.panels["viewer"][0].rect;
    let state = State {
        design,
        size: (w, h),
        model: None,
        renderer: Renderer::default(),
        cam: Camera {
            zoom: 1.,
            ..Default::default()
        },
        path: PathBuf::new(),
        loading: false,
        message: String::new(),
        hover: String::new(),
        popup: String::new(),
        offset: 0,
        drag: None,
        maximized: owner.window.is_maximized(),
        playing: false,
        time: 0.,
        last: None,
        ticking: false,
    };
    let window = owner.window.clone();
    let area = super::drawing_area(state.design.minimum_size);
    let overlay = gtk::Overlay::new();
    let gl = gtk::GLArea::new();
    gl.set_required_version(3, 3);
    gl.set_has_depth_buffer(true);
    gl.set_auto_render(false);
    overlay.add(&gl);
    overlay.add_overlay(&area);

    let app = Rc::new(App {
        window,
        area,
        gl,
        state: RefCell::new(state),
        overlay,
        owner: Rc::downgrade(owner),
    });
    app.connect();
    app.resize((w, h));
    app
}
#[cfg(test)]
pub(crate) mod tests;

// Route known model suffixes without loading the native importers for images.
pub(super) fn supports(path: &std::path::Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    include_str!("extensions.txt")
        .split_ascii_whitespace()
        .any(|e| ext.eq_ignore_ascii_case(e))
}
