mod decode;
mod design;
mod edit;
mod files;
mod input;
mod mesh;
mod view;
use design::*;
use edit::*;
use gtk::{
    cairo::{self, ImageSurface},
    gdk, glib,
    prelude::*,
};
use std::{cell::RefCell, path::PathBuf, rc::Rc};
use uwu_gtk_shortcuts::appearance::Watch;

use view::*;

struct State {
    design: Design,
    size: Point,
    path: PathBuf,
    image: Option<ImageSurface>,
    vector: Option<ImageSurface>,
    pending_zoom: Option<glib::SourceId>,
    format: String,
    alpha: bool,
    zoom: f64,
    pan: Point,
    editor: Option<Editor>,
    tool: Tool,
    ratio: f64,
    hsv: (f64, f64, f64),
    popup: String,
    hover: String,
    drag: Option<(String, Rect, Point)>,
    generation: u64,
    receiver: Option<async_channel::Receiver<Result<decode::Frame, String>>>,
    loading: bool,
    saving: bool,
    close_after_export: bool,
    confirming_close: bool,
    animated: bool,
    maximized: bool,
}
impl State {
    fn new(design: Design) -> Self {
        let [_, _, w, h] = design.panels["viewer"][0].rect;
        let hsv = to_hsv(design.palette["swatch0"]);
        Self {
            design,
            size: (w, h),
            path: PathBuf::new(),
            image: None,
            vector: None,
            pending_zoom: None,
            format: String::new(),
            alpha: false,
            zoom: 0.,
            pan: (0., 0.),
            editor: None,
            tool: Tool::Pen,
            ratio: 0.,
            hsv,
            popup: String::new(),
            hover: String::new(),
            drag: None,
            generation: 0,
            receiver: None,
            loading: false,
            saving: false,
            close_after_export: false,
            confirming_close: false,
            animated: false,
            maximized: false,
        }
    }
    fn destination(&self) -> PathBuf {
        glib::user_special_dir(glib::UserDirectory::Pictures)
            .filter(|p| p.is_dir())
            .or_else(|| self.path.parent().map(|p| p.to_owned()))
            .unwrap_or_else(glib::home_dir)
    }
    fn point(&self, (u, v): Point) -> Point {
        let (x, y, z) = self.transform();
        let im = self.image.as_ref().unwrap();
        (
            ((u - x) / z).clamp(0., im.width() as f64),
            ((v - y) / z).clamp(0., im.height() as f64),
        )
    }
    fn change_zoom(&mut self, action: &str) {
        let [lo, hi] = self.design.zoom_limits;
        let step = self.design.zoom_step;
        let old = self.transform().2 * self.layout().0;
        self.zoom = preset(action).unwrap_or_else(|| {
            (if action == "in" {
                old * step
            } else {
                old / step
            })
            .clamp(lo, hi)
        });
        self.pan = (0., 0.);
    }
    fn move_control(&mut self, key: &str, [x, y, w, h]: Rect, p: Point) {
        let v = ((p.0 - x) / w).clamp(0., 1.);
        let t = self.design.tools.get_mut(&self.tool).unwrap();
        match key {
            "width" => t.width = 1 + ((t.maximum_width - 1) as f64 * v).round() as u32,
            "strength" => t.strength = 1 + ((t.maximum_strength - 1) as f64 * v).round() as u32,
            "sv" => {
                self.hsv.1 = v;
                self.hsv.2 = 1. - ((p.1 - y) / h).clamp(0., 1.)
            }
            "hue" => self.hsv.0 = v,
            _ => (),
        }
    }
}
fn to_hsv(c: Color) -> (f64, f64, f64) {
    let [r, g, b] = c.map(|v| v as f64 / 255.);
    gtk::rgb_to_hsv(r, g, b)
}

struct App {
    images: gtk::Overlay,
    mesh: std::cell::OnceCell<Rc<mesh::App>>,
    entry_style: gtk::CssProvider,
    chooser: RefCell<Option<gtk::FileChooserNative>>,
    wake: async_channel::Sender<()>,
    resume: async_channel::Receiver<()>,
    window: gtk::Window,
    area: gtk::DrawingArea,
    entry: gtk::Entry,
    state: RefCell<State>,
}
impl App {
    fn error(&self, msg: &str) {
        let dialog = gtk::MessageDialog::new(
            Some(&self.window),
            gtk::DialogFlags::DESTROY_WITH_PARENT,
            gtk::MessageType::Error,
            gtk::ButtonsType::Close,
            msg,
        );
        dialog.connect_response(|d, _| d.close());
        dialog.show_all()
    }
    fn place_entry(&self) {
        let Some([x, y, w, h]) = self.state.borrow().input() else {
            self.entry.hide();
            return;
        };
        let s = self.state.borrow();
        let item = s.design.panels[&s.popup]
            .iter()
            .find(|i| i.text == "$entry")
            .unwrap();
        let mut font = gtk::pango::FontDescription::new();
        font.set_family(&s.design.font);
        font.set_absolute_size(item.size * s.layout().0 * gtk::pango::SCALE as f64);
        font.set_weight(if item.font == "Bold" {
            gtk::pango::Weight::Bold
        } else {
            gtk::pango::Weight::Semibold
        });
        let attr = gtk::pango::AttrList::new();
        attr.insert(gtk::pango::AttrFontDesc::new(&font));
        drop(s);
        self.entry.set_attributes(&attr);
        self.entry.set_margin_start(x as i32);
        self.entry.set_margin_top(y as i32);
        self.entry.set_size_request(w as i32, h as i32);
        self.entry.show()
    }
    fn sync_color(&self) {
        let color = hex(rgb(self.state.borrow().hsv));
        self.entry.set_text(&color)
    }
    fn style_entry(&self) {
        let s = self.state.borrow();
        let color = hex(s.design.palette["ink"]);
        let selection = hex(s.design.palette["selected"]);
        let css = format!(
            "entry {{ min-height:0; min-width:0; padding:0; margin:0; border:none; box-shadow:none; background:transparent; color:{color}; caret-color:{color}; }} entry selection {{ background:{selection}; color:{color}; }}"
        );
        if let Err(e) = self.entry_style.load_from_data(css.as_bytes()) {
            eprintln!("UwU Viewer: {e}")
        }
    }
    fn popup(&self, key: &str) {
        {
            let mut s = self.state.borrow_mut();
            s.popup = key.into();
            if key != "save" {
                s.close_after_export = false;
            }
            s.hover.clear();
            s.drag = None;
        }
        self.place_entry();
        match key {
            "palette" => self.sync_color(),
            "save" => {
                let name = format!(
                    "{}-edited.png",
                    self.state
                        .borrow()
                        .path
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                );
                self.entry.set_text(&name)
            }
            _ => (),
        }
        if WidgetExt::is_visible(&self.entry) {
            self.entry.grab_focus();
            self.entry.select_region(0, -1)
        }
        self.area.queue_draw()
    }
    fn act(self: &Rc<Self>, key: &str) {
        if key.is_empty() {
            return;
        }
        if self.state.borrow().saving {
            return;
        }
        let popup = self.state.borrow().popup.clone();
        if !popup.is_empty() {
            if key == "export" {
                self.export();
                return;
            }
            if matches!(key, "cancel" | "outside" | "dismiss") {
                if key == "dismiss" && popup == "palette" && parse(&self.entry.text()).is_none() {
                    self.error("Введите цвет в формате #RRGGBB");
                    return;
                }
                self.popup("");
                return;
            }
            if key.starts_with("swatch") {
                let c = self.state.borrow().design.palette[key];
                self.state.borrow_mut().hsv = to_hsv(c);
                self.sync_color();
                self.area.queue_draw();
                return;
            }
            if let Some(r) = ratio(key) {
                self.state.borrow_mut().ratio = r;
                self.area.queue_draw();
                return;
            }
            if !matches!(popup.as_str(), "file" | "view") && key != "palette" {
                return;
            }
            self.popup("");
        }
        let mut s = self.state.borrow_mut();
        if s.saving || s.drag.is_some() {
            return;
        }
        if matches!(key, "close" | "minimize" | "maximize") {
            drop(s);
            window_action(&self.window, key);
            return;
        }
        if s.editor.is_some() {
            match key {
                "cancel" => {
                    let _ = self.wake.try_send(());
                    s.editor = None;
                    s.drag = None;
                }
                "save" | "options" | "palette" => {
                    drop(s);
                    self.popup(key);
                    return;
                }
                "undo" | "redo" => {
                    let im = s.image.as_ref().unwrap().clone();
                    if let Err(e) = s.editor.as_mut().unwrap().undo(&im, key == "redo") {
                        drop(s);
                        self.error(&e.to_string());
                        return;
                    }
                }
                _ => {
                    if let Some(t) = tool(key) {
                        s.tool = t
                    }
                }
            }
        } else {
            match key {
                "file" | "view" => {
                    drop(s);
                    self.popup(key);
                    return;
                }
                "open" => {
                    drop(s);
                    self.open();
                    return;
                }
                _ if s.image.is_none() || s.loading => return,
                "info" => {
                    drop(s);
                    self.popup(key);
                    return;
                }
                "edit" => s.editor = Some(Editor::default()),
                "in" | "out" | "fit" | "half" | "three_quarters" | "actual" => {
                    s.change_zoom(key);
                    drop(s);
                    self.scale_vector();
                    self.area.queue_draw();
                    return;
                }
                _ => return,
            }
        }
        self.area.queue_draw()
    }
}
fn main() {
    glib::set_prgname(Some("org.uwuos.Viewer"));
    gtk::init().expect("GTK");
    glib::set_application_name("UwU Viewer");
    let theme = uwu_preferences::active_theme_path();
    let design = Design::load(theme.as_deref()).unwrap_or_else(|e| {
        eprintln!("UwU Viewer: {e}");
        Design::parse(include_str!("../../../Design/PinkPie/imager.json")).expect("PinkPie")
    });
    let app = App::build(State::new(design));
    let a = app.clone();
    let _watch = Watch::new(move |path| {
        if let Some(mesh) = a.mesh.get() {
            mesh.reload(path)
        }
        match Design::load(path) {
            Ok(d) => {
                let [w, h] = d.minimum_size;
                a.state.borrow_mut().design = d;
                a.area.set_size_request(w, h);
                a.style_entry();
                a.place_entry();
                a.area.queue_draw()
            }
            Err(e) => eprintln!("UwU Viewer: {e}"),
        }
    });
    app.window.show_all();
    if let Some(path) = std::env::args_os().nth(1)
        && let Err(e) = app.load(path.into())
    {
        app.error(e)
    }
    gtk::main()
}

impl App {
    fn build(state: State) -> Rc<Self> {
        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        window.set_title("UwU Viewer");
        window.set_decorated(false);
        window.set_app_paintable(true);
        if let Some(screen) = gtk::prelude::WidgetExt::screen(&window) {
            window.set_visual(screen.rgba_visual().as_ref())
        }
        window.set_default_size(state.size.0 as i32, state.size.1 as i32);
        window.set_position(gtk::WindowPosition::Center);
        let area = drawing_area(state.design.minimum_size);
        let overlay = gtk::Overlay::new();
        overlay.add(&area);
        let entry = gtk::Entry::new();
        entry.set_no_show_all(true);
        entry.set_width_chars(1);
        entry.set_has_frame(false);
        entry.set_halign(gtk::Align::Start);
        entry.set_valign(gtk::Align::Start);
        overlay.add_overlay(&entry);
        window.add(&overlay);
        let (wake, resume) = async_channel::bounded(1);
        let entry_style = gtk::CssProvider::new();
        entry
            .style_context()
            .add_provider(&entry_style, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
        let app = Rc::new(App {
            images: overlay,
            mesh: Default::default(),
            entry_style,
            chooser: RefCell::new(None),
            wake,
            resume,
            window,
            area,
            entry,
            state: RefCell::new(state),
        });
        app.style_entry();
        app.connect();
        app
    }
}
#[cfg(test)]
mod tests;

fn drawing_area([w, h]: [i32; 2]) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_size_request(w, h);
    area.set_app_paintable(true);
    use gdk::EventMask as M;
    area.add_events(
        M::BUTTON_PRESS_MASK
            | M::BUTTON_RELEASE_MASK
            | M::POINTER_MOTION_MASK
            | M::SCROLL_MASK
            | M::SMOOTH_SCROLL_MASK,
    );
    area
}

fn window_action(window: &gtk::Window, key: &str) {
    match key {
        "close" => window.close(),
        "minimize" => window.iconify(),
        "maximize" if window.is_maximized() => window.unmaximize(),
        "maximize" => window.maximize(),
        _ => unreachable!(),
    }
}
