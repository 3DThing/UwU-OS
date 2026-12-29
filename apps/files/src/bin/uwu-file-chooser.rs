//! Native UwU FileChooser backend. GTK stays on the main thread; directory IO
//! is asynchronous. The portal frontend grants sandbox access to returned URIs.
use gtk::{gdk, glib, prelude::*};
#[path = "../navigation.rs"]
mod navigation;
#[path = "../thumbnail_queue.rs"]
mod thumbnail_queue;
use thumbnail_queue::{Queue, ThumbnailView, visible_rows};
#[path = "../chooser/support.rs"]
mod support;
use glib::variant::{FromVariant, ObjectPath, ToVariant};
use navigation::{History, Navigation};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    fs,
    os::unix::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    rc::Rc,
};

const BUS: &str = "org.freedesktop.impl.portal.desktop.uwu";
const FRONT: &str = "org.freedesktop.portal.Desktop";
const OBJECT: &str = "/org/freedesktop/portal/desktop";
const IFACE: &str = "org.freedesktop.impl.portal.FileChooser";
const REQUEST: &str = "org.freedesktop.impl.portal.Request";
const UI: &str = include_str!("../../../../Design/PinkPie/file-chooser.ui");
const REPLACE: &str = include_str!("../../../../Design/PinkPie/file-chooser-replace.ui");
const CSS: &str = include_str!("../../../../Design/PinkPie/file-chooser.css");
const XML: &str = include_str!("../chooser/portal.xml");
type Options = HashMap<String, glib::Variant>;
type Filter = (String, Vec<(u32, String)>);
type Choice = (String, String, Vec<(String, String)>, String);
thread_local! {
    static ACTIVE: RefCell<HashMap<String, Rc<Picker>>> = RefCell::new(HashMap::new());
    static STYLE: RefCell<Option<gtk::CssProvider>> = const { RefCell::new(None) };
    static LAST_LAYOUT: RefCell<HashMap<&'static str, String>> = RefCell::new(HashMap::new());
}
fn get<T: FromVariant>(options: &Options, key: &str) -> Option<T> {
    options.get(key)?.get()
}
fn decode_path(bytes: Vec<u8>) -> Option<PathBuf> {
    let raw = bytes.strip_suffix(&[0])?;
    if raw.is_empty() || raw.contains(&0) {
        return None;
    }
    Some(PathBuf::from(std::ffi::OsString::from_vec(raw.to_vec())))
}
fn valid_name(name: &std::ffi::OsStr) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes != b"."
        && bytes != b".."
        && !bytes.contains(&b'/')
        && !bytes.contains(&0)
}
fn filters(options: &Options) -> (Vec<Filter>, usize) {
    let mut list = get::<Vec<Filter>>(options, "filters").unwrap_or_default();
    let current = get::<Filter>(options, "current_filter");
    if list.is_empty()
        && let Some(filter) = current.clone()
    {
        list.push(filter);
    }
    let index = current
        .and_then(|f| list.iter().position(|v| *v == f))
        .unwrap_or(0);
    (list, index)
}
fn name_for_filter(name: &str, filter: Option<&Filter>) -> String {
    if Path::new(name).extension().is_some() || name.ends_with('.') {
        return name.into();
    }
    if let Some((_, rules)) = filter
        && let [(0, glob)] = rules.as_slice()
        && let Some(suffix) = glob.strip_prefix("*.")
        && !suffix.is_empty()
        && !suffix.contains(['*', '?', '[', ']', '/', '\0'])
    {
        return format!("{name}.{suffix}");
    }
    name.into()
}
fn reply(invocation: gio::DBusMethodInvocation, code: u32, results: Options) {
    invocation.return_value(Some(&(code, results).to_variant()));
}
fn bus_call(
    connection: &gio::DBusConnection,
    method: &str,
    arguments: &glib::Variant,
) -> Result<glib::Variant, glib::Error> {
    connection.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        method,
        Some(arguments),
        None,
        gio::DBusCallFlags::NONE,
        3000,
        gio::Cancellable::NONE,
    )
}
fn authorized(connection: &gio::DBusConnection, sender: &str) -> bool {
    bus_call(connection, "GetNameOwner", &(FRONT,).to_variant())
        .ok()
        .and_then(|v| v.get::<(String,)>())
        .is_some_and(|(owner,)| owner == sender)
}
fn load_css(path: Option<&Path>) -> Result<gtk::CssProvider, Box<dyn std::error::Error>> {
    use std::fmt::Write;
    let palette = path
        .map(uwu_preferences::read_theme)
        .transpose()?
        .unwrap_or_else(uwu_preferences::Theme::builtin);
    let mut css = CSS.to_owned();
    for (name, [r, g, b]) in [
        ("surface", palette.surface),
        ("chrome", palette.panel_surface.unwrap_or(palette.surface)),
        ("ink", palette.on_surface),
        ("accent", palette.accent),
        ("on_accent", palette._on_accent),
    ] {
        writeln!(
            css,
            "\n@define-color chooser_{name} #{r:02x}{g:02x}{b:02x};"
        )?;
    }
    if let Some(dir) = path.and_then(Path::parent) {
        for asset in ["file-chooser-palette.css", "file-chooser.css"] {
            match fs::read_to_string(dir.join(asset)) {
                Ok(extra) if extra.trim() != CSS.trim() => {
                    css.push('\n');
                    css.push_str(&extra);
                }
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
    let provider = gtk::CssProvider::new();
    css.push_str(&palette.controls_css());
    provider.load_from_data(css.as_bytes())?;
    Ok(provider)
}
fn place_icon(button: &gtk::Button, icon: &str) {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 9);
    row.add(&gtk::Image::from_icon_name(Some(icon), gtk::IconSize::Menu));
    row.add(&gtk::Label::new(button.label().as_deref()));
    if let Some(child) = button.child() {
        button.remove(&child);
    }
    button.add(&row);
}

fn reload_css(path: Option<&Path>) {
    if let Some(settings) = gtk::Settings::default() {
        let interface = gio::Settings::new("org.gnome.desktop.interface");
        settings.set_property(
            "gtk-icon-theme-name",
            interface.string("icon-theme").as_str(),
        );
    }
    match load_css(path) {
        Ok(provider) => {
            if let Some(screen) = gdk::Screen::default() {
                STYLE.with(|current| {
                    if let Some(old) = current.replace(Some(provider.clone())) {
                        gtk::StyleContext::remove_provider_for_screen(&screen, &old);
                    }
                    gtk::StyleContext::add_provider_for_screen(
                        &screen,
                        &provider,
                        gtk::STYLE_PROVIDER_PRIORITY_USER + 3,
                    );
                });
            }
        }
        Err(e) => eprintln!("UwU FileChooser theme: {e}"),
    }
}
fn builder(
    name: &'static str,
    builtin: &str,
    valid: impl Fn(&gtk::Builder) -> bool,
) -> gtk::Builder {
    let parse = |text: &str| {
        let b = gtk::Builder::new();
        b.add_from_string(text).ok()?;
        valid(&b).then_some(b)
    };
    if let Some(path) =
        uwu_preferences::active_theme_path().and_then(|p| p.parent().map(|p| p.join(name)))
    {
        match fs::read_to_string(path) {
            Ok(text) => {
                if let Some(b) = parse(&text) {
                    LAST_LAYOUT.with(|last| last.borrow_mut().insert(name, text));
                    return b;
                }
                eprintln!("UwU FileChooser: invalid layout {name}");
                if let Some(b) =
                    LAST_LAYOUT.with(|last| last.borrow().get(name).and_then(|s| parse(s)))
                {
                    return b;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => eprintln!("UwU FileChooser layout: {e}"),
        }
    }
    parse(builtin).expect("valid bundled chooser layout")
}
fn object<T: IsA<glib::Object>>(b: &gtk::Builder, id: &str) -> T {
    b.object(id).expect("validated chooser object")
}
fn layout_valid(b: &gtk::Builder) -> bool {
    b.object::<gtk::Window>("window").is_some()
        && ["title", "filename_label", "format_label", "error"]
            .iter()
            .all(|id| b.object::<gtk::Label>(id).is_some())
        && ["address", "filename"]
            .iter()
            .all(|id| b.object::<gtk::Entry>(id).is_some())
        && b.object::<gtk::SearchEntry>("search").is_some()
        && [
            "back",
            "forward",
            "up",
            "close",
            "cancel",
            "accept",
            "home",
            "desktop",
            "documents",
            "downloads",
            "pictures",
            "root",
        ]
        .iter()
        .all(|id| b.object::<gtk::Button>(id).is_some())
        && b.object::<gtk::ComboBoxText>("format").is_some()
        && b.object::<gtk::Box>("choices").is_some()
        && b.object::<gtk::Box>("content").is_some()
        && b.object::<gtk::Box>("sidebar").is_some()
        && b.object::<gtk::ScrolledWindow>("scroll").is_some()
        && b.object::<gtk::TreeView>("files").is_some()
        && b.object::<gtk::ListStore>("model").is_some_and(|m| {
            m.n_columns() == 7
                && (0..7).all(|n| {
                    m.column_type(n)
                        == if n == 6 {
                            bool::static_type()
                        } else {
                            String::static_type()
                        }
                })
        })
}
#[derive(Clone)]
enum Mode {
    Open { directory: bool, multiple: bool },
    Save,
    SaveMany(Vec<PathBuf>),
}
impl Mode {
    fn directory(&self) -> bool {
        matches!(
            self,
            Self::Open {
                directory: true,
                ..
            } | Self::SaveMany(_)
        )
    }
    fn save(&self) -> bool {
        matches!(self, Self::Save | Self::SaveMany(_))
    }
}
struct Entry {
    path: PathBuf,
    name: String,
    kind: String,
    mime: String,
    size: String,
    modified: String,
    icon: String,
    folder: bool,
    hidden: bool,
}
struct Picker {
    handle: String,
    sender: String,
    app: String,
    connection: gio::DBusConnection,
    registration: RefCell<Option<gio::RegistrationId>>,
    invocation: RefCell<Option<gio::DBusMethodInvocation>>,
    window: gtk::Window,
    list: gtk::TreeView,
    model: gtk::ListStore,
    address: gtk::Entry,
    search: gtk::SearchEntry,
    filename: gtk::Entry,
    format: gtk::ComboBoxText,
    error: gtk::Label,
    accept: gtk::Button,
    back: gtk::Button,
    forward: gtk::Button,
    up: gtk::Button,
    mode: Mode,
    filter_specs: Vec<Filter>,
    filter_widgets: Vec<gtk::FileFilter>,
    choices: Vec<(String, gtk::ComboBoxText)>,
    folder: RefCell<PathBuf>,
    history: RefCell<History>,
    reading: Cell<bool>,
    refresh_timer: Cell<bool>,
    entries: RefCell<Vec<Entry>>,
    generation: Cell<u64>,
    rendering: Cell<bool>,
    ready: Cell<bool>,
    confirmation: RefCell<Option<gtk::Window>>,
    busy: Cell<bool>,
    writable: gtk::CheckButton,
    show_hidden: Cell<bool>,
    monitor: RefCell<Option<gio::FileMonitor>>,
    refresh_pending: Cell<bool>,
    preview: gtk::Image,
    preview_generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
    grid: gtk::IconView,
    grid_scroll: gtk::ScrolledWindow,
    list_scroll: gtk::ScrolledWindow,
    completion: gtk::ListStore,
    render_revision: Cell<u64>,
    thumbnails: Queue,
    thumb_cache: RefCell<HashMap<usize, Option<gtk::gdk_pixbuf::Pixbuf>>>,
    text_preview: gtk::Label,
    mount_cancel: RefCell<Option<gio::Cancellable>>,
}
impl ThumbnailView for Picker {
    type Id = usize;

    fn queue(&self) -> &Queue {
        &self.thumbnails
    }

    fn store_thumbnail(&self, id: usize, preview: Option<gtk::gdk_pixbuf::Pixbuf>) {
        let changed = preview.is_some();
        self.thumb_cache.borrow_mut().insert(id, preview);
        if changed {
            self.grid.queue_draw();
        }
    }

    fn next_thumbnail(&self) -> Option<(usize, PathBuf, uwu_icons::thumbnails::Kind, i32)> {
        const LIMIT: usize = 128;
        if self.rendering.get()
            || !self.grid_scroll.is_visible()
            || self.invocation.borrow().is_none()
        {
            return None;
        }
        let rows = visible_rows(self.grid.visible_range()?)?;
        let mut candidate = None;
        let entries = self.entries.borrow();
        let mut cache = self.thumb_cache.borrow_mut();
        let evict = cache.len() >= LIMIT;
        let mut visible = HashSet::new();
        for row in rows {
            let Some(iter) = self.model.iter_nth_child(None, row) else {
                continue;
            };
            let Some(id) = self
                .model
                .value(&iter, 0)
                .get::<String>()
                .ok()
                .and_then(|s| s.parse::<usize>().ok())
            else {
                continue;
            };
            if evict {
                visible.insert(id);
            }
            if candidate.is_some() || cache.contains_key(&id) {
                continue;
            }
            let Some(entry) = entries.get(id).filter(|e| !e.folder) else {
                continue;
            };
            let Some(kind) = uwu_icons::thumbnails::kind(&entry.path) else {
                continue;
            };
            candidate = Some((id, entry.path.clone(), kind, 80));
            if !evict {
                break;
            }
        }
        if evict {
            cache.retain(|id, _| visible.contains(id));
        }
        if cache.len() >= LIMIT {
            None
        } else {
            candidate
        }
    }
}

impl Picker {
    fn new(
        connection: gio::DBusConnection,
        (handle, sender, app): (String, String, String),
        (parent, title): (&str, &str),
        mode: Mode,
        opts: Options,
        invocation: gio::DBusMethodInvocation,
    ) -> Rc<Self> {
        let b = builder("file-chooser.ui", UI, layout_valid);
        let window: gtk::Window = object(&b, "window");
        if let Some(visual) = gdk::Screen::default().and_then(|s| s.rgba_visual()) {
            window.set_visual(Some(&visual));
        }
        let default_title = if matches!(&mode, Mode::SaveMany(_)) {
            "Сохранить файлы"
        } else if mode.directory() {
            "Выбрать папку"
        } else if mode.save() {
            "Сохранить файл"
        } else {
            "Открыть файл"
        };
        let title = if title.is_empty() {
            default_title
        } else {
            title
        };
        window.set_title(title);
        window.set_modal(get(&opts, "modal").unwrap_or(true));
        let heading: gtk::Label = object(&b, "title");
        heading.set_text(default_title);
        heading.set_tooltip_text(Some(title));
        for (id, icon, hint) in [
            ("back", "go-previous-symbolic", "Назад"),
            ("forward", "go-next-symbolic", "Вперёд"),
            ("up", "go-up-symbolic", "Вверх"),
            ("close", "window-close-symbolic", "Закрыть"),
        ] {
            let button: gtk::Button = object(&b, id);
            button.set_label("");
            button.set_image(Some(&gtk::Image::from_icon_name(
                Some(icon),
                gtk::IconSize::Menu,
            )));
            button.set_always_show_image(true);
            button.set_tooltip_text(Some(hint));
            button.set_valign(gtk::Align::Center);
        }
        for id in ["nav", "address", "search"] {
            if let Some(widget) = b.object::<gtk::Widget>(id) {
                widget.set_valign(gtk::Align::Center);
            }
        }
        let accept: gtk::Button = object(&b, "accept");
        let label: String = get(&opts, "accept_label").unwrap_or_else(|| {
            if mode.save() {
                "Сохранить".into()
            } else if mode.directory() {
                "Выбрать".into()
            } else {
                "Открыть".into()
            }
        });
        accept.set_label(&label);
        accept.set_use_underline(true);
        object::<gtk::Label>(&b, "format_label").set_text(if mode.save() {
            "Формат"
        } else {
            "Тип файлов"
        });
        let (filter_specs, filter_index) = filters(&opts);
        let format: gtk::ComboBoxText = object(&b, "format");
        let filter_widgets: Vec<_> = filter_specs
            .iter()
            .map(|(name, rules)| {
                let f = gtk::FileFilter::new();
                f.set_name(Some(name));
                format.append_text(name);
                for (kind, rule) in rules {
                    match kind {
                        0 => f.add_pattern(rule),
                        1 => f.add_mime_type(rule),
                        _ => {}
                    }
                }
                f
            })
            .collect();
        if filter_specs.is_empty() {
            format.append_text("Все файлы");
        }
        format.set_active(Some(filter_index as u32));
        let current_file = get::<Vec<u8>>(&opts, "current_file")
            .and_then(decode_path)
            .filter(|p| p.is_absolute());
        let folder = get::<Vec<u8>>(&opts, "current_folder")
            .and_then(decode_path)
            .filter(|p| p.is_absolute())
            .or_else(|| {
                current_file
                    .as_ref()
                    .and_then(|p| p.parent().map(Path::to_owned))
            })
            .filter(|p| p.is_dir())
            .or_else(|| support::last_folder(&app, mode.save()).filter(|p| p.is_dir()))
            .unwrap_or_else(glib::home_dir);
        let filename: gtk::Entry = object(&b, "filename");
        if let Some(name) = get::<String>(&opts, "current_name").or_else(|| {
            current_file
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
        }) {
            filename.set_text(&name);
        }
        let choices_box: gtk::Box = object(&b, "choices");
        let mut choices = Vec::new();
        for (id, label, values, selected) in
            get::<Vec<Choice>>(&opts, "choices").unwrap_or_default()
        {
            let combo = gtk::ComboBoxText::new();
            combo.style_context().add_class("chooser-choice");
            let label = gtk::Label::new(Some(&label));
            choices_box.pack_start(&label, false, false, 0);
            let values = if values.is_empty() {
                vec![("false".into(), "Нет".into()), ("true".into(), "Да".into())]
            } else {
                values
            };
            for (key, text) in &values {
                combo.append(Some(key), text);
            }
            if !combo.set_active_id(Some(&selected)) {
                combo.set_active(Some(0));
            }
            choices_box.pack_start(&combo, false, false, 0);
            choices.push((id, combo));
        }
        let list: gtk::TreeView = object(&b, "files");
        let model: gtk::ListStore = object(&b, "model");
        list.selection()
            .set_mode(if matches!(&mode, Mode::Open { multiple: true, .. }) {
                gtk::SelectionMode::Multiple
            } else {
                gtk::SelectionMode::Single
            });
        let writable = gtk::CheckButton::with_label("Разрешить изменение файла");
        choices_box.pack_end(&writable, false, false, 0);
        let grid = gtk::IconView::with_model(&model);
        grid.set_selection_mode(list.selection().mode());
        grid.set_item_width(115);
        let icon = gtk::CellRendererPixbuf::new();
        icon.set_property("stock-size", 5u32);
        gtk::prelude::CellLayoutExt::pack_start(&grid, &icon, false);
        gtk::prelude::CellLayoutExt::add_attribute(&grid, &icon, "icon-name", 1);
        let label = gtk::CellRendererText::new();
        label.set_property("wrap-width", 110i32);
        gtk::prelude::CellLayoutExt::pack_start(&grid, &label, false);
        gtk::prelude::CellLayoutExt::add_attribute(&grid, &label, "text", 2);
        let list_scroll: gtk::ScrolledWindow = object(&b, "scroll");
        let grid_scroll = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
        grid_scroll.style_context().add_class("chooser-scroll");
        grid.style_context().add_class("chooser-files");
        grid_scroll.add(&grid);
        let content: gtk::Box = object(&b, "content");
        content.pack_start(&grid_scroll, true, true, 0);
        content.reorder_child(&grid_scroll, 1);
        let preview = gtk::Image::new();
        content.pack_end(&preview, false, false, 0);
        let text_preview = gtk::Label::new(None);
        text_preview.set_xalign(0.0);
        text_preview.set_ellipsize(gtk::pango::EllipsizeMode::End);
        text_preview.set_lines(4);
        text_preview.set_selectable(true);
        text_preview.set_max_width_chars(75);
        content.pack_end(&text_preview, false, false, 0);
        let completion = gtk::ListStore::new(&[String::static_type()]);
        let state = Rc::new(Self {
            handle,
            sender,
            app,
            connection,
            registration: RefCell::new(None),
            invocation: RefCell::new(Some(invocation)),
            window,
            list,
            model,
            address: object(&b, "address"),
            search: object(&b, "search"),
            filename,
            format,
            error: object(&b, "error"),
            accept,
            back: object(&b, "back"),
            forward: object(&b, "forward"),
            up: object(&b, "up"),
            mode,
            filter_specs,
            filter_widgets,
            choices,
            folder: RefCell::new(folder.clone()),
            history: RefCell::new(History::new(gio::File::for_path(&folder))),
            reading: Cell::new(false),
            refresh_timer: Cell::new(false),
            entries: RefCell::new(Vec::new()),
            generation: Cell::new(0),
            rendering: Cell::new(false),
            ready: Cell::new(false),
            confirmation: RefCell::new(None),
            busy: Cell::new(false),
            writable,
            show_hidden: Cell::new(false),
            monitor: RefCell::new(None),
            refresh_pending: Cell::new(false),
            preview,
            preview_generation: Default::default(),
            grid,
            grid_scroll,
            list_scroll,
            completion,
            render_revision: Cell::new(0),
            thumbnails: Queue::default(),
            thumb_cache: Default::default(),
            text_preview,
            mount_cancel: Default::default(),
        });
        state.bind(&b);
        state.bind_extras(&b);
        state.bind_thumbnails(&icon);
        state.window.realize();
        bind_parent(&state.window, parent);
        state.window.show_all();
        state.grid_scroll.hide();
        state.preview.hide();
        state.text_preview.hide();
        if state.mode.save() {
            state.writable.hide();
        }
        if state.mode.directory() {
            state.filename.hide();
            object::<gtk::Label>(&b, "filename_label").hide();
            state.format.hide();
            object::<gtk::Label>(&b, "format_label").hide();
        }
        if state.choices.is_empty() && state.mode.save() {
            choices_box.hide();
        }
        state.error.hide();
        state.load(folder);
        state.window.present();
        if matches!(&state.mode, Mode::Save) {
            state.filename.grab_focus();
            state.filename.select_region(0, -1);
        }
        state
    }

    fn bind(self: &Rc<Self>, b: &gtk::Builder) {
        macro_rules! click {
            ($button:expr, $s:ident, $body:expr) => {{
                let weak = Rc::downgrade(self);
                $button.connect_clicked(move |_| {
                    if let Some($s) = weak.upgrade() {
                        $body;
                    }
                });
            }};
        }
        click!(self.accept, s, s.submit());
        click!(object::<gtk::Button>(b, "close"), s, s.finish(1, vec![]));
        click!(object::<gtk::Button>(b, "cancel"), s, s.finish(1, vec![]));
        click!(self.back, s, s.history_move(-1));
        click!(self.forward, s, s.history_move(1));
        click!(self.up, s, {
            let p = s.folder.borrow().parent().map(Path::to_owned);
            if let Some(p) = p {
                s.navigate(p);
            }
        });
        for (id, path) in [
            ("home", Some(glib::home_dir())),
            (
                "desktop",
                glib::user_special_dir(glib::UserDirectory::Desktop),
            ),
            (
                "documents",
                glib::user_special_dir(glib::UserDirectory::Documents),
            ),
            (
                "downloads",
                glib::user_special_dir(glib::UserDirectory::Downloads),
            ),
            (
                "pictures",
                glib::user_special_dir(glib::UserDirectory::Pictures),
            ),
            ("root", Some(PathBuf::from("/"))),
        ] {
            let btn: gtk::Button = object(b, id);
            let icon = match id {
                "home" => "user-home-symbolic",
                "desktop" => "user-desktop-symbolic",
                "documents" => "folder-documents-symbolic",
                "downloads" => "folder-download-symbolic",
                "pictures" => "folder-pictures-symbolic",
                _ => "drive-harddisk-symbolic",
            };
            place_icon(&btn, icon);
            if let Some(path) = path {
                click!(btn, s, s.navigate(path.clone()));
            } else {
                btn.set_sensitive(false);
            }
        }
        let weak = Rc::downgrade(self);
        self.address.connect_activate(move |entry| {
            if let Some(s) = weak.upgrade() {
                let text = entry.text();
                if text.starts_with("smb://") || text.starts_with("sftp://") {
                    s.open_location(gio::File::for_uri(&text));
                } else {
                    let p = PathBuf::from(text.as_str());
                    if p.is_absolute() {
                        s.navigate(p);
                    } else {
                        s.show_error("Введите абсолютный путь к папке");
                    }
                }
            }
        });
        let weak = Rc::downgrade(self);
        self.search.connect_search_changed(move |_| {
            if let Some(s) = weak.upgrade() {
                s.render();
            }
        });
        let weak = Rc::downgrade(self);
        self.format.connect_changed(move |_| {
            if let Some(s) = weak.upgrade() {
                s.render();
            }
        });
        let weak = Rc::downgrade(self);
        self.filename.connect_activate(move |_| {
            if let Some(s) = weak.upgrade() {
                s.submit();
            }
        });
        let weak = Rc::downgrade(self);
        self.list.selection().connect_changed(move |_| {
            if let Some(s) = weak.upgrade() {
                s.selection_changed();
            }
        });
        let weak = Rc::downgrade(self);
        self.list.connect_row_activated(move |_, path, _| {
            if let Some(s) = weak.upgrade()
                && let Some((path, folder)) = s.row(path)
            {
                if folder {
                    s.navigate(path);
                } else if !s.mode.directory() {
                    s.submit();
                }
            }
        });
        let weak = Rc::downgrade(self);
        self.window.connect_delete_event(move |_, _| {
            if let Some(s) = weak.upgrade() {
                s.finish(1, vec![]);
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        self.window.connect_key_press_event(move |_, ev| {
            let Some(s) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            use gdk::keys::constants as key;
            let ctrl = ev.state().contains(gdk::ModifierType::CONTROL_MASK);
            let alt = ev.state().contains(gdk::ModifierType::MOD1_MASK);
            match ev.keyval() {
                key::Escape => s.finish(1, vec![]),
                key::l if ctrl => {
                    s.address.grab_focus();
                    s.address.select_region(0, -1);
                }
                key::f if ctrl => {
                    s.search.grab_focus();
                }
                key::h if ctrl => {
                    s.show_hidden.set(!s.show_hidden.get());
                    s.render();
                }
                key::F5 => {
                    let p = s.folder.borrow().clone();
                    s.load(p);
                }
                key::Left if alt => s.history_move(-1),
                key::Right if alt => s.history_move(1),
                key::Up if alt => {
                    let p = s.folder.borrow().parent().map(Path::to_owned);
                    if let Some(p) = p {
                        s.navigate(p);
                    }
                }
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
    }

    fn selection_changed(self: &Rc<Self>) {
        if self.rendering.get() || self.busy.get() {
            return;
        }
        let selected = self.selected();
        let revision = self
            .preview_generation
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        self.preview.hide();
        self.text_preview.hide();
        if selected.len() == 1 && !selected[0].1 {
            let path = selected[0].0.clone();
            if let Some(name) = path.file_name() {
                self.filename.set_text(&name.to_string_lossy());
            }
            if let Some(kind) = uwu_icons::thumbnails::kind(&path) {
                let weak = Rc::downgrade(self);
                let generation = self.preview_generation.clone();
                glib::MainContext::default().spawn_local(async move {
                    let pixels = gio::spawn_blocking(move || {
                        uwu_icons::thumbnails::decode(&path, kind, 128, &generation, revision)
                    })
                    .await;
                    if let Some(s) = weak.upgrade() {
                        if s.preview_generation
                            .load(std::sync::atomic::Ordering::Relaxed)
                            != revision
                        {
                            return;
                        }
                        if let Some(pixels) = pixels.ok().flatten() {
                            s.preview.set_from_pixbuf(Some(&pixels.pixbuf()));
                            s.preview.show();
                        }
                    }
                });
            } else if self
                .entries
                .borrow()
                .iter()
                .any(|e| e.path == path && e.mime.starts_with("text/"))
            {
                let weak = Rc::downgrade(self);
                glib::MainContext::default().spawn_local(async move {
                    let result = gio::spawn_blocking(move || {
                        use std::io::Read;
                        if !fs::metadata(&path).ok()?.is_file() {
                            return None;
                        }
                        let mut bytes = Vec::new();
                        fs::File::open(&path)
                            .ok()?
                            .take(4096)
                            .read_to_end(&mut bytes)
                            .ok()?;
                        if bytes.contains(&0) {
                            return None;
                        }
                        let text = String::from_utf8_lossy(&bytes);
                        Some(
                            text.lines()
                                .take(4)
                                .map(|line| line.chars().take(120).collect::<String>())
                                .collect::<Vec<_>>()
                                .join("\n"),
                        )
                    })
                    .await;
                    if let Some(s) = weak.upgrade() {
                        if s.preview_generation
                            .load(std::sync::atomic::Ordering::Relaxed)
                            != revision
                        {
                            return;
                        }
                        if let Some(text) = result.ok().flatten() {
                            s.text_preview.set_text(&text);
                            s.text_preview.show();
                        }
                    }
                });
            }
        } else if !self.mode.save() {
            self.filename.set_text("");
        }
    }
    fn watch_folder(self: &Rc<Self>, file: &gio::File) -> Option<gio::FileMonitor> {
        let monitor = file
            .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
            .ok()?;
        let weak = Rc::downgrade(self);
        monitor.connect_changed(move |_, _, _, _| {
            if let Some(s) = weak.upgrade() {
                s.refresh_pending.set(true);
                s.schedule_refresh();
            }
        });
        Some(monitor)
    }
    fn schedule_refresh(self: &Rc<Self>) {
        if !self.refresh_pending.get() || self.refresh_timer.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(std::time::Duration::from_millis(250), move || {
            let Some(s) = weak.upgrade() else { return };
            s.refresh_timer.set(false);
            if s.busy.get() || s.reading.get() || s.confirmation.borrow().is_some() {
                return;
            }
            if s.refresh_pending.replace(false) {
                let folder = s.folder.borrow().clone();
                s.load(folder);
            }
        });
    }
    fn bind_extras(self: &Rc<Self>, b: &gtk::Builder) {
        let content: gtk::Box = object(b, "content");
        let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 5);
        content.pack_start(&toolbar, false, false, 0);
        content.reorder_child(&toolbar, 0);
        let new_folder = gtk::Button::with_label("Новая папка");
        let actions = gtk::Button::with_label("Действия");
        let hidden = gtk::Button::with_label("Скрытые");
        let view = gtk::Button::with_label("Сетка / список");
        for (button, icon) in [
            (&new_folder, "folder-new-symbolic"),
            (&hidden, "view-reveal-symbolic"),
            (&view, "view-grid-symbolic"),
            (&actions, "view-more-symbolic"),
        ] {
            if button != &new_folder {
                button.set_tooltip_text(button.label().as_deref());
                button.set_label("");
            }
            button.set_image(Some(&gtk::Image::from_icon_name(
                Some(icon),
                gtk::IconSize::Menu,
            )));
            button.set_always_show_image(true);
            toolbar.pack_start(button, false, false, 0);
            button.style_context().add_class("chooser-tool");
            if button == &new_folder {
                let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                toolbar.pack_start(&spacer, true, true, 0);
            }
        }
        let weak = Rc::downgrade(self);
        new_folder.connect_clicked(move |_| {
            if let Some(s) = weak.upgrade() {
                s.prompt_operation(0);
            }
        });
        let weak = Rc::downgrade(self);
        hidden.connect_clicked(move |_| {
            if let Some(s) = weak.upgrade() {
                s.show_hidden.set(!s.show_hidden.get());
                s.render();
            }
        });
        let weak = Rc::downgrade(self);
        view.connect_clicked(move |_| {
            if let Some(s) = weak.upgrade() {
                if s.grid_scroll.is_visible() {
                    s.grid_scroll.hide();
                    s.list_scroll.show();
                } else {
                    s.list_scroll.hide();
                    s.grid_scroll.show_all();
                }
                s.selection_changed();
                s.schedule_thumbnails();
            }
        });
        let weak = Rc::downgrade(self);
        actions.connect_clicked(move |button| {
            if let Some(s) = weak.upgrade() {
                s.action_menu().popup_at_widget(
                    button,
                    gdk::Gravity::SouthWest,
                    gdk::Gravity::NorthWest,
                    None,
                );
            }
        });
        let weak = Rc::downgrade(self);
        self.list.connect_button_press_event(move |list, event| {
            if event.button() == 3 {
                let (x, y) = event.position();
                if let Some((Some(path), _, _, _)) = list.path_at_pos(x as i32, y as i32) {
                    if !list.selection().path_is_selected(&path) {
                        list.selection().unselect_all();
                        list.selection().select_path(&path);
                    }
                } else {
                    list.selection().unselect_all();
                }
                if let Some(s) = weak.upgrade() {
                    s.action_menu().popup_at_pointer(Some(event));
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        let weak = Rc::downgrade(self);
        self.grid.connect_button_press_event(move |grid, event| {
            if event.button() == 3 {
                let (x, y) = event.position();
                if let Some(path) = grid.path_at_pos(x as i32, y as i32) {
                    if !grid.path_is_selected(&path) {
                        grid.unselect_all();
                        grid.select_path(&path);
                    }
                } else {
                    grid.unselect_all();
                }
                if let Some(s) = weak.upgrade() {
                    s.action_menu().popup_at_pointer(Some(event));
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        let weak = Rc::downgrade(self);
        self.grid.connect_selection_changed(move |_| {
            if let Some(s) = weak.upgrade() {
                s.selection_changed();
            }
        });
        let weak = Rc::downgrade(self);
        self.grid.connect_item_activated(move |_, path| {
            if let Some(s) = weak.upgrade()
                && let Some((p, folder)) = s.row(path)
            {
                if folder {
                    s.navigate(p);
                } else if !s.mode.directory() {
                    s.submit();
                }
            }
        });
        let completion = gtk::EntryCompletion::new();
        completion.set_model(Some(&self.completion));
        completion.set_text_column(0);
        self.address.set_completion(Some(&completion));
        // GTK's places model shares bookmarks with GTK applications and
        // tracks mounted volumes and removable media without polling.
        let sidebar: gtk::Box = object(b, "sidebar");
        let places_button = gtk::Button::with_label("Диски и закладки…");
        places_button.style_context().add_class("chooser-place");
        place_icon(&places_button, "drive-removable-media-symbolic");
        sidebar.pack_start(&places_button, false, false, 0);
        let places = gtk::PlacesSidebar::new();
        places.set_local_only(false);
        places.set_show_other_locations(false);
        places.set_show_recent(false);
        places.set_show_trash(false);
        let popover = gtk::Popover::new(Some(&places_button));
        popover.add(&places);
        places.set_size_request(240, 340);
        let weak = Rc::downgrade(self);
        let pop = popover.downgrade();
        places.connect_open_location(move |_, file, _| {
            if let Some(s) = weak.upgrade() {
                s.open_location(file.clone());
            }
            if let Some(pop) = pop.upgrade() {
                pop.popdown();
            }
        });
        let weak = Rc::downgrade(self);
        places.connect_show_error_message(move |_, primary, secondary| {
            if let Some(s) = weak.upgrade() {
                s.show_error(&format!("{primary}: {secondary}"));
            }
        });
        places_button.connect_clicked(move |_| {
            popover.show_all();
            popover.popup();
        });
        if !self.mode.directory() && !self.mode.save() {
            let recent_button = gtk::Button::with_label("Недавние…");
            recent_button.style_context().add_class("chooser-place");
            place_icon(&recent_button, "document-open-recent-symbolic");
            sidebar.pack_start(&recent_button, false, false, 0);
            let weak = Rc::downgrade(self);
            recent_button.connect_clicked(move |button| {
                let menu = gtk::RecentChooserMenu::new();
                menu.set_local_only(true);
                menu.set_limit(20);
                let weak = weak.clone();
                menu.connect_item_activated(move |menu| {
                    let Some(s) = weak.upgrade() else { return };
                    let Some(uri) = menu.current_uri() else {
                        return;
                    };
                    let Some(path) = gio::File::for_uri(&uri).path() else {
                        return;
                    };
                    if let Some(parent) = path.parent() {
                        s.navigate(parent.to_owned());
                        if let Some(name) = path.file_name() {
                            s.filename.set_text(&name.to_string_lossy());
                        }
                    }
                });
                menu.show_all();
                menu.popup_at_widget(
                    button,
                    gdk::Gravity::SouthWest,
                    gdk::Gravity::NorthWest,
                    None,
                );
            });
        }
    }

    fn open_location(self: &Rc<Self>, file: gio::File) {
        if self.busy.get() || self.confirmation.borrow().is_some() {
            return;
        }
        if let Some(path) = file.path() {
            self.navigate(path);
            return;
        }
        let uri = file.uri();
        if !uri.starts_with("smb://") && !uri.starts_with("sftp://") {
            self.show_error("Поддерживаются локальные пути, SMB и SFTP");
            return;
        }
        let cancellable = gio::Cancellable::new();
        *self.mount_cancel.borrow_mut() = Some(cancellable.clone());
        self.busy.set(true);
        self.accept.set_sensitive(false);
        let operation = gtk::MountOperation::new(Some(&self.window));
        let weak = Rc::downgrade(self);
        let remote = file.clone();
        file.mount_enclosing_volume(
            gio::MountMountFlags::NONE,
            Some(&operation),
            Some(&cancellable),
            move |result| {
                let Some(s) = weak.upgrade() else { return };
                s.mount_cancel.borrow_mut().take();
                s.busy.set(false);
                s.schedule_refresh();
                if s.invocation.borrow().is_none() {
                    return;
                }
                s.accept.set_sensitive(s.ready.get() && !s.rendering.get());
                if let Some(path) = remote.path() {
                    s.navigate(path);
                } else if let Err(e) = result {
                    s.show_error(&e.to_string());
                } else {
                    s.show_error("Сетевой ресурс не имеет локального пути. Проверьте GVfs/FUSE.");
                }
            },
        );
    }

    fn bind_thumbnails(self: &Rc<Self>, icon: &gtk::CellRendererPixbuf) {
        let weak = Rc::downgrade(self);
        gtk::prelude::CellLayoutExt::clear_attributes(&self.grid, icon);
        gtk::prelude::CellLayoutExt::set_cell_data_func(
            &self.grid,
            icon,
            Some(Box::new(move |_, cell, model, iter| {
                let preview = weak.upgrade().and_then(|s| {
                    let id = model
                        .value(iter, 0)
                        .get::<String>()
                        .ok()?
                        .parse::<usize>()
                        .ok()?;
                    s.thumb_cache.borrow().get(&id).cloned().flatten()
                });
                if let Some(pixbuf) = preview {
                    cell.set_property("icon-name", Option::<String>::None);
                    cell.set_property("pixbuf", Some(pixbuf));
                } else {
                    cell.set_property("pixbuf", Option::<gtk::gdk_pixbuf::Pixbuf>::None);
                    if let Ok(name) = model.value(iter, 1).get::<String>() {
                        cell.set_property("icon-name", name);
                    }
                }
            })),
        );
        let weak = Rc::downgrade(self);
        self.grid_scroll
            .vadjustment()
            .connect_value_changed(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.schedule_thumbnails();
                }
            });
        let weak = Rc::downgrade(self);
        self.grid_scroll.connect_size_allocate(move |_, _| {
            if let Some(s) = weak.upgrade() {
                s.schedule_thumbnails();
            }
        });
    }
    fn action_menu(self: &Rc<Self>) -> gtk::Menu {
        let menu = gtk::Menu::new();
        for (label, action) in [
            ("Новая папка", 0),
            ("Переименовать выбранное", 1),
            ("В корзину", 2),
        ] {
            let item = gtk::MenuItem::with_label(label);
            item.set_sensitive(action == 0 || self.selected().len() == 1);
            let weak = Rc::downgrade(self);
            item.connect_activate(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.prompt_operation(action);
                }
            });
            menu.append(&item);
        }
        menu.show_all();
        menu
    }
    fn prompt_operation(self: &Rc<Self>, action: u8) {
        if self.busy.get()
            || self.rendering.get()
            || self.reading.get()
            || !self.ready.get()
            || self.confirmation.borrow().is_some()
        {
            return;
        }
        let selected = self.selected();
        let target = if action == 0 {
            self.folder.borrow().clone()
        } else {
            let [(path, _)] = selected.as_slice() else {
                return;
            };
            path.clone()
        };
        let dialog = gtk::Dialog::with_buttons(
            Some(match action {
                0 => "Новая папка",
                1 => "Переименование",
                _ => "Переместить в корзину?",
            }),
            Some(&self.window),
            gtk::DialogFlags::DESTROY_WITH_PARENT,
            &[
                ("Отмена", gtk::ResponseType::Cancel),
                ("Подтвердить", gtk::ResponseType::Accept),
            ],
        );
        dialog.set_default_response(if action == 0 {
            gtk::ResponseType::Cancel
        } else {
            gtk::ResponseType::Accept
        });
        if action == 2
            && let Some(button) = dialog.widget_for_response(gtk::ResponseType::Accept)
        {
            button.grab_focus();
        }
        let entry = gtk::Entry::new();
        if action != 2 {
            entry.set_text(if action == 0 {
                "Новая папка"
            } else {
                ""
            });
            if action == 1 {
                entry.set_text(&target.file_name().unwrap_or_default().to_string_lossy());
            }
            dialog.content_area().pack_start(&entry, false, false, 12);
            entry.set_activates_default(true);
        } else {
            let label = gtk::Label::new(Some(
                &target.file_name().unwrap_or_default().to_string_lossy(),
            ));
            dialog.content_area().pack_start(&label, false, false, 12);
        }
        let weak = Rc::downgrade(self);
        dialog.connect_response(move |dialog, response| {
            let name = entry.text().to_string();
            if response == gtk::ResponseType::Accept
                && action == 0
                && !valid_name(std::ffi::OsStr::new(&name))
            {
                entry.set_icon_from_icon_name(
                    gtk::EntryIconPosition::Secondary,
                    Some("dialog-error"),
                );
                entry.set_icon_tooltip_text(
                    gtk::EntryIconPosition::Secondary,
                    Some("Недопустимое имя файла"),
                );
                return;
            }
            unsafe {
                dialog.destroy();
            }
            if response != gtk::ResponseType::Accept {
                return;
            }
            let Some(s) = weak.upgrade() else { return };
            if s.busy.replace(true) {
                return;
            }
            s.accept.set_sensitive(false);
            let target = target.clone();
            let weak = Rc::downgrade(&s);
            glib::MainContext::default().spawn_local(async move {
                let result = gio::spawn_blocking(move || -> Result<(), String> {
                    match action {
                        0 => fs::create_dir(target.join(name)).map_err(|e| e.to_string()),
                        1 => uwu_file_names::NameEdit {
                            file: gio::File::for_path(&target),
                            original: target
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned(),
                            kind: None,
                        }
                        .finish(Some(&name))
                        .map(|_| ())
                        .map_err(|e| uwu_file_names::error_message(&e).to_owned()),
                        _ => gio::File::for_path(&target)
                            .trash(gio::Cancellable::NONE)
                            .map_err(|e| e.to_string()),
                    }
                })
                .await;
                if let Some(s) = weak.upgrade() {
                    s.busy.set(false);
                    s.schedule_refresh();
                    s.accept.set_sensitive(s.ready.get());
                    match result {
                        Ok(Ok(())) => {
                            let path = s.folder.borrow().clone();
                            s.load(path);
                        }
                        Ok(Err(e)) => s.show_error(&e),
                        Err(_) => s.show_error("Файловая операция не выполнена"),
                    }
                }
            });
        });
        dialog.show_all();
        if action != 2
            && let Some(entry) = dialog
                .content_area()
                .children()
                .first()
                .and_then(|w| w.clone().downcast::<gtk::Entry>().ok())
        {
            entry.grab_focus();
            entry.select_region(0, -1);
        }
    }

    fn show_error(&self, message: &str) {
        self.error.set_text(message);
        self.error.show();
    }
    fn navigate(self: &Rc<Self>, folder: PathBuf) {
        if self.busy.get()
            || self.confirmation.borrow().is_some()
            || (!self.reading.get() && folder == *self.folder.borrow() && self.ready.get())
        {
            return;
        }
        self.read(folder, Navigation::Visit);
    }
    fn history_move(self: &Rc<Self>, delta: isize) {
        let step = self.history.borrow().step(delta);
        if let Some((file, nav)) = step
            && let Some(path) = file.path()
        {
            self.read(path, nav);
        }
    }
    fn load(self: &Rc<Self>, folder: PathBuf) {
        self.read(folder, Navigation::Reload);
    }
    fn read(self: &Rc<Self>, folder: PathBuf, nav: Navigation) {
        if self.busy.get()
            || self.confirmation.borrow().is_some()
            || self.invocation.borrow().is_none()
        {
            return;
        }
        let file = gio::File::for_path(&folder);
        let request = self.history.borrow_mut().begin(nav);
        let monitor = self.watch_folder(&file);
        self.reading.set(true);
        self.accept.set_sensitive(false);
        self.error.hide();
        let generation = self.generation.get().wrapping_add(1);
        self.generation.set(generation);
        let weak = Rc::downgrade(self);
        glib::MainContext::default().spawn_local(async move {
            let result = read_folder(&folder, &weak, generation).await;
            let Some(s) = weak.upgrade() else { return };
            let Some(result) = s.history.borrow_mut().finish(request, &file, result) else {
                return;
            };
            s.reading.set(false);
            match result {
                Ok((view, entries)) => {
                    debug_assert!(s.history.borrow().displays(view.request));
                    if !view.same {
                        *s.folder.borrow_mut() = folder.clone();
                    }
                    s.back.set_sensitive(view.back);
                    s.forward.set_sensitive(view.forward);
                    s.up.set_sensitive(folder.parent().is_some());
                    *s.monitor.borrow_mut() = monitor;
                    *s.entries.borrow_mut() = entries;
                    s.ready.set(true);
                    s.render();
                }
                Err(e) => {
                    s.accept.set_sensitive(s.ready.get());
                    s.show_error(&e.to_string());
                }
            }
            s.address.set_text(&s.folder.borrow().to_string_lossy());
            s.schedule_refresh();
        });
    }
    fn render(self: &Rc<Self>) {
        if self.busy.get() || self.invocation.borrow().is_none() {
            return;
        }
        self.rendering.set(true);
        self.accept.set_sensitive(false);
        self.preview_generation
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.thumbnails.cancel();
        self.thumb_cache.borrow_mut().clear();
        self.preview.hide();
        self.text_preview.hide();
        self.model.clear();
        self.completion.clear();
        let revision = self.render_revision.get().wrapping_add(1);
        self.render_revision.set(revision);
        let query = self.search.text().to_lowercase();
        let filter = self
            .format
            .active()
            .and_then(|i| self.filter_widgets.get(i as usize))
            .cloned();
        let weak = Rc::downgrade(self);
        let mut offset = 0usize;
        glib::idle_add_local(move || {
            let Some(s) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if s.render_revision.get() != revision || s.invocation.borrow().is_none() {
                return glib::ControlFlow::Break;
            }
            let entries = s.entries.borrow();
            let end = (offset + 256).min(entries.len());
            for index in offset..end {
                let entry = &entries[index];
                if entry.hidden && !s.show_hidden.get() {
                    continue;
                }
                if entry.folder
                    && let Some(path) = entry.path.to_str()
                {
                    s.completion.insert_with_values(None, &[(0, &path)]);
                }
                if !entry.name.to_lowercase().contains(&query) {
                    continue;
                }
                if !entry.folder {
                    if s.mode.directory() {
                        continue;
                    }
                    if let Some(filter) = &filter {
                        let info = gtk::FileFilterInfo::new(
                            entry.path.to_str(),
                            None,
                            Some(&entry.name),
                            Some(&entry.mime),
                        );
                        if !filter.filter(&info) {
                            continue;
                        }
                    }
                }
                let key = index.to_string();
                s.model.insert_with_values(
                    None,
                    &[
                        (0, &key),
                        (1, &entry.icon),
                        (2, &entry.name),
                        (3, &entry.kind),
                        (4, &entry.size),
                        (5, &entry.modified),
                        (6, &entry.folder),
                    ],
                );
            }
            offset = end;
            if end < entries.len() {
                return glib::ControlFlow::Continue;
            }
            drop(entries);
            s.rendering.set(false);
            s.accept
                .set_sensitive(s.ready.get() && !s.reading.get() && !s.busy.get());
            s.schedule_thumbnails();
            glib::ControlFlow::Break
        });
    }
    fn row(&self, path: &gtk::TreePath) -> Option<(PathBuf, bool)> {
        let iter = self.model.iter(path)?;
        let key = self
            .model
            .value(&iter, 0)
            .get::<String>()
            .ok()?
            .parse::<usize>()
            .ok()?;
        let entries = self.entries.borrow();
        let e = entries.get(key)?;
        Some((e.path.clone(), e.folder))
    }
    fn selected(&self) -> Vec<(PathBuf, bool)> {
        let rows = if self.grid_scroll.is_visible() {
            self.grid.selected_items()
        } else {
            self.list.selection().selected_rows().0
        };
        rows.iter().filter_map(|p| self.row(p)).collect()
    }
    fn submit(self: &Rc<Self>) {
        if self.busy.get()
            || self.rendering.get()
            || self.reading.get()
            || !self.ready.get()
            || self.invocation.borrow().is_none()
            || self.confirmation.borrow().is_some()
        {
            return;
        }
        self.error.hide();
        let selected = self.selected();
        let folder = self.folder.borrow().clone();
        let mut paths = Vec::new();
        match &self.mode {
            Mode::Open {
                directory: true, ..
            } => {
                paths = selected
                    .into_iter()
                    .filter(|(_, dir)| *dir)
                    .map(|(p, _)| p)
                    .collect();
                if paths.is_empty() {
                    paths.push(folder);
                }
            }
            Mode::Open {
                directory: false, ..
            } => {
                if let [(p, true)] = selected.as_slice() {
                    self.navigate(p.clone());
                    return;
                }
                paths = selected
                    .into_iter()
                    .filter(|(_, dir)| !*dir)
                    .map(|(p, _)| p)
                    .collect();
                if paths.is_empty() {
                    let name = self.filename.text();
                    if !valid_name(std::ffi::OsStr::new(name.as_str())) {
                        self.show_error("Выберите файл");
                        return;
                    }
                    // Use the enumerated, filtered row rather than accepting an arbitrary hidden path.
                    let entries = self.entries.borrow();
                    let found = entries.iter().find(|e| {
                        !e.folder
                            && e.path.file_name() == Some(std::ffi::OsStr::new(name.as_str()))
                            && self
                                .format
                                .active()
                                .and_then(|i| self.filter_widgets.get(i as usize))
                                .is_none_or(|f| {
                                    f.filter(&gtk::FileFilterInfo::new(
                                        e.path.to_str(),
                                        None,
                                        Some(&e.name),
                                        Some(&e.mime),
                                    ))
                                })
                    });
                    if let Some(e) = found.filter(|e| self.show_hidden.get() || !e.hidden) {
                        paths.push(e.path.clone());
                    }
                }
                if paths.is_empty() {
                    self.show_error("Выберите доступный файл");
                    return;
                }
            }
            Mode::Save => {
                let name = self.filename.text();
                if !valid_name(std::ffi::OsStr::new(name.as_str())) {
                    self.show_error("Введите допустимое имя файла");
                    return;
                }
                let filter = self
                    .format
                    .active()
                    .and_then(|i| self.filter_specs.get(i as usize));
                paths.push(folder.join(name_for_filter(&name, filter)));
            }
            Mode::SaveMany(names) => {
                let folder = selected
                    .into_iter()
                    .find(|(_, d)| *d)
                    .map(|(p, _)| p)
                    .unwrap_or(folder);
                paths = names.iter().map(|name| folder.join(name)).collect();
            }
        }
        // Query metadata off the GTK thread. The application is still responsible
        // for its own atomic write and for handling races after a selection.
        self.busy.set(true);
        self.writable.set_sensitive(false);
        self.accept.set_sensitive(false);
        let weak = Rc::downgrade(self);
        let saving = self.mode.save();
        let directory = self.mode.directory() && !saving;
        let writable = self.writable.is_active() && !saving;
        let many = matches!(&self.mode, Mode::SaveMany(_));
        glib::MainContext::default().spawn_local(async move {
            let checked = gio::spawn_blocking(move || {
                let paths = if many {
                    support::unique_paths(paths).map_err(|e| e.to_string())?
                } else {
                    paths
                };
                support::check_paths(paths, saving, directory, writable)
            })
            .await;
            let Some(s) = weak.upgrade() else { return };
            if s.invocation.borrow().is_none() {
                return;
            }
            s.busy.set(false);
            s.schedule_refresh();
            s.writable.set_sensitive(true);
            s.accept.set_sensitive(true);
            match checked {
                Ok(Ok((paths, existing))) if existing.is_empty() => s.finish(0, paths),
                Ok(Ok((paths, existing))) => s.confirm(paths, existing),
                Ok(Err(e)) => s.show_error(&e),
                Err(_) => s.show_error("Не удалось проверить выбранные файлы"),
            }
        });
    }
    fn confirm(self: &Rc<Self>, paths: Vec<PathBuf>, names: Vec<String>) {
        let b = builder("file-chooser-replace.ui", REPLACE, |b| {
            b.object::<gtk::Window>("replace").is_some()
                && b.object::<gtk::Label>("message").is_some()
                && ["replace_cancel", "replace_accept"]
                    .iter()
                    .all(|id| b.object::<gtk::Button>(id).is_some())
        });
        let window: gtk::Window = object(&b, "replace");
        if let Some(visual) = gdk::Screen::default().and_then(|s| s.rgba_visual()) {
            window.set_visual(Some(&visual));
        }
        window.set_transient_for(Some(&self.window));
        window.set_modal(false);
        window.set_keep_above(true);
        object::<gtk::Label>(&b, "message").set_text(&if names.len() == 1 {
            format!("В этой папке уже есть файл «{}».", names[0])
        } else {
            format!("В этой папке уже есть файлы:\n{}", names.join(", "))
        });
        let cancel: gtk::Button = object(&b, "replace_cancel");
        let accept: gtk::Button = object(&b, "replace_accept");
        let weak = Rc::downgrade(self);
        cancel.connect_clicked(move |_| {
            if let Some(s) = weak.upgrade() {
                s.close_confirmation();
                s.schedule_refresh();
            }
        });
        let weak = Rc::downgrade(self);
        accept.connect_clicked(move |_| {
            if let Some(s) = weak.upgrade() {
                s.finish(0, paths.clone());
            }
        });
        let weak = Rc::downgrade(self);
        window.connect_delete_event(move |_, _| {
            if let Some(s) = weak.upgrade() {
                s.close_confirmation();
                s.schedule_refresh();
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        window.connect_key_press_event(move |_, ev| {
            if ev.keyval() == gdk::keys::constants::Escape {
                if let Some(s) = weak.upgrade() {
                    s.close_confirmation();
                    s.schedule_refresh();
                }
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        *self.confirmation.borrow_mut() = Some(window.clone());
        window.show_all();
        cancel.grab_focus();
        window.present();
    }
    fn close_confirmation(&self) {
        if let Some(window) = self.confirmation.borrow_mut().take() {
            // GTK objects are destroyed on their owning main thread.
            unsafe {
                window.destroy();
            }
        }
    }
    fn finish(&self, code: u32, paths: Vec<PathBuf>) {
        let Some(invocation) = self.invocation.borrow_mut().take() else {
            return;
        };
        let mut results = Options::new();
        if code == 0 {
            if !self.mode.save() {
                results.insert("writable".into(), self.writable.is_active().to_variant());
            }
            if let Some(path) = paths.first() {
                let folder = if matches!(
                    self.mode,
                    Mode::Open {
                        directory: true,
                        ..
                    }
                ) {
                    path.clone()
                } else {
                    path.parent().unwrap_or(path).to_owned()
                };
                if let Err(e) = support::remember_folder(&self.app, self.mode.save(), &folder) {
                    eprintln!("UwU FileChooser history: {e}");
                }
            }
            if !self.mode.directory()
                && !self.mode.save()
                && let Some(manager) = gtk::RecentManager::default()
            {
                for path in &paths {
                    manager.add_item(&gio::File::for_path(path).uri());
                }
            }
            results.insert(
                "uris".into(),
                paths
                    .iter()
                    .map(|p| gio::File::for_path(p).uri().to_string())
                    .collect::<Vec<_>>()
                    .to_variant(),
            );
            if let Some(filter) = self
                .format
                .active()
                .and_then(|i| self.filter_specs.get(i as usize))
            {
                results.insert("current_filter".into(), filter.to_variant());
            }
            results.insert(
                "choices".into(),
                self.choices
                    .iter()
                    .filter_map(|(id, c)| c.active_id().map(|v| (id.clone(), v.to_string())))
                    .collect::<Vec<_>>()
                    .to_variant(),
            );
        }
        self.history.borrow_mut().cancel();
        self.monitor.borrow_mut().take();
        if let Some(cancel) = self.mount_cancel.borrow_mut().take() {
            cancel.cancel();
        }
        self.preview_generation
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.thumbnails.cancel();
        self.close_confirmation();
        if let Some(registration) = self.registration.borrow_mut().take() {
            let _ = self.connection.unregister_object(registration);
        }
        reply(invocation, code, results);
        unsafe {
            self.window.destroy();
        }
        ACTIVE.with(|active| active.borrow_mut().remove(&self.handle));
    }
}

async fn read_folder(
    path: &Path,
    picker: &std::rc::Weak<Picker>,
    revision: u64,
) -> Result<Vec<Entry>, glib::Error> {
    let file = gio::File::for_path(path);
    let en = file.enumerate_children_future(
        "standard::name,standard::display-name,standard::type,standard::size,standard::content-type,standard::icon,standard::is-hidden,time::modified",
        gio::FileQueryInfoFlags::NONE, glib::Priority::DEFAULT).await?;
    let mut entries = Vec::new();
    loop {
        let batch = en.next_files_future(256, glib::Priority::DEFAULT).await?;
        if !picker
            .upgrade()
            .is_some_and(|p| p.generation.get() == revision && p.invocation.borrow().is_some())
        {
            return Ok(Vec::new());
        }
        if batch.is_empty() {
            break;
        }
        for info in batch {
            let Some(path) = en.child(&info).path() else {
                continue;
            };
            let folder = info.file_type() == gio::FileType::Directory;
            let content_type = info.content_type();
            let kind = if folder {
                "Папка".into()
            } else {
                content_type
                    .as_ref()
                    .map(|c| gio::content_type_get_description(c).to_string())
                    .unwrap_or_else(|| "Файл".into())
            };
            let mime = content_type
                .as_ref()
                .and_then(|c| gio::content_type_get_mime_type(c))
                .map(|c| c.to_string())
                .unwrap_or_default();
            let modified = info
                .modification_date_time()
                .and_then(|t| t.format("%x %H:%M").ok())
                .map(|t| t.to_string())
                .unwrap_or_default();
            entries.push(Entry {
                path,
                name: info.display_name().to_string(),
                kind,
                mime,
                size: if folder {
                    "—".into()
                } else {
                    glib::format_size(info.size().max(0) as u64).to_string()
                },
                modified,
                icon: info
                    .icon()
                    .and_then(|icon| icon.downcast::<gio::ThemedIcon>().ok())
                    .and_then(|icon| icon.names().first().map(|name| name.to_string()))
                    .unwrap_or_else(|| {
                        if folder {
                            "folder".into()
                        } else {
                            "text-x-generic".into()
                        }
                    }),
                folder,
                hidden: info.is_hidden(),
            });
        }
    }
    gio::spawn_blocking(move || {
        entries.sort_by_cached_key(|e| (!e.folder, e.name.to_lowercase()));
        entries
    })
    .await
    .map_err(|_| glib::Error::new(gio::IOErrorEnum::Failed, "Не удалось отсортировать папку"))
}

// GTK3 exposes both native foreign-window APIs in libgdk-3 on Linux.
// Check the GDK backend before calling either API and never guess a handle.
fn bind_parent(window: &gtk::Window, parent: &str) {
    use glib::translate::{ToGlibPtr, from_glib_full};
    #[link(name = "gdk-3")]
    unsafe extern "C" {
        fn gdk_wayland_window_set_transient_for_exported(
            window: *mut gdk::ffi::GdkWindow,
            handle: *const libc::c_char,
        ) -> libc::c_int;
        fn gdk_x11_window_foreign_new_for_display(
            display: *mut gdk::ffi::GdkDisplay,
            xid: libc::c_ulong,
        ) -> *mut gdk::ffi::GdkWindow;
    }
    let Some(child) = gtk::prelude::WidgetExt::window(window) else {
        return;
    };
    let display = child.display();
    let backend = display.type_().name();
    if let Some(handle) = parent.strip_prefix("wayland:").filter(|h| !h.is_empty()) {
        if backend == "GdkWaylandDisplay"
            && let Ok(handle) = std::ffi::CString::new(handle)
            && unsafe {
                gdk_wayland_window_set_transient_for_exported(
                    child.to_glib_none().0,
                    handle.as_ptr(),
                )
            } == 0
        {
            eprintln!("UwU FileChooser: Wayland parent not available");
        }
    } else if let Some(id) = parent.strip_prefix("x11:")
        && backend == "GdkX11Display"
        && let Ok(id) = libc::c_ulong::from_str_radix(id.trim_start_matches("0x"), 16)
    {
        let ptr = unsafe { gdk_x11_window_foreign_new_for_display(display.to_glib_none().0, id) };
        if !ptr.is_null() {
            let foreign: gdk::Window = unsafe { from_glib_full(ptr) };
            child.set_transient_for(&foreign);
        }
    }
}

fn dispatch(
    connection: gio::DBusConnection,
    sender: &str,
    method: &str,
    params: glib::Variant,
    invocation: gio::DBusMethodInvocation,
) {
    if !authorized(&connection, sender) {
        invocation.return_dbus_error(
            "org.freedesktop.DBus.Error.AccessDenied",
            "Only the desktop portal frontend may open a chooser",
        );
        return;
    }
    let Some((handle, app, parent, title, opts)) =
        params.get::<(ObjectPath, String, String, String, Options)>()
    else {
        reply(invocation, 2, Options::new());
        return;
    };
    let handle = handle.to_string();
    if ACTIVE.with(|a| a.borrow().contains_key(&handle)) {
        reply(invocation, 2, Options::new());
        return;
    }
    eprintln!("UwU FileChooser: request {method} from {app}");
    let mode = match method {
        "OpenFile" => Mode::Open {
            directory: get(&opts, "directory").unwrap_or(false),
            multiple: get(&opts, "multiple").unwrap_or(false),
        },
        "SaveFile" => Mode::Save,
        "SaveFiles" => {
            let raw = get::<Vec<Vec<u8>>>(&opts, "files").unwrap_or_default();
            let mut seen = HashSet::new();
            let mut names = Vec::new();
            for bytes in raw {
                let Some(name) = decode_path(bytes).filter(|p| valid_name(p.as_os_str())) else {
                    reply(invocation, 2, Options::new());
                    return;
                };
                if !seen.insert(name.clone()) {
                    reply(invocation, 2, Options::new());
                    return;
                }
                names.push(name);
            }
            if names.is_empty() {
                reply(invocation, 2, Options::new());
                return;
            }
            Mode::SaveMany(names)
        }
        _ => {
            reply(invocation, 2, Options::new());
            return;
        }
    };
    let request_node = gio::DBusNodeInfo::for_xml(XML).expect("valid portal XML");
    let request = request_node
        .lookup_interface(REQUEST)
        .expect("Request interface");
    let registration = connection.register_object(
        &handle,
        &request,
        |_, sender, path, _, _, _, call| {
            let picker = ACTIVE.with(|active| active.borrow().get(path).cloned());
            if let Some(picker) = picker {
                if sender != picker.sender {
                    call.return_dbus_error(
                        "org.freedesktop.DBus.Error.AccessDenied",
                        "Not the request owner",
                    );
                    return;
                }
                call.return_value(None);
                picker.finish(1, vec![]);
            } else {
                call.return_value(None);
            }
        },
        |_, _, _, _, _| ().to_variant(),
        |_, _, _, _, _, _| false,
    );
    let Ok(registration) = registration else {
        reply(invocation, 2, Options::new());
        return;
    };
    let picker = Picker::new(
        connection,
        (handle.clone(), sender.into(), app),
        (&parent, &title),
        mode,
        opts,
        invocation,
    );
    *picker.registration.borrow_mut() = Some(registration);
    ACTIVE.with(|a| a.borrow_mut().insert(handle, picker));
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    glib::set_prgname(Some("org.uwuos.FileChooser"));
    gtk::init()?;
    reload_css(None);
    reload_css(uwu_preferences::active_theme_path().as_deref());
    let _watch = uwu_gtk_shortcuts::appearance::Watch::new(reload_css);
    let connection = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)?;
    let node = gio::DBusNodeInfo::for_xml(XML)?;
    let info = node
        .lookup_interface(IFACE)
        .ok_or("Missing FileChooser interface")?;
    let _registration = connection.register_object(
        OBJECT,
        &info,
        |connection, sender, _, _, method, params, invocation| {
            dispatch(connection, sender, method, params, invocation)
        },
        |_, _, _, _, _| 4u32.to_variant(),
        |_, _, _, _, _, _| false,
    )?;
    let result = bus_call(&connection, "RequestName", &(BUS, 4u32).to_variant())?;
    if result.get::<(u32,)>() != Some((1,)) {
        return Err("FileChooser backend already registered".into());
    }
    eprintln!("UwU FileChooser: backend registered on session bus");
    let _frontend_watch = connection.signal_subscribe(
        Some("org.freedesktop.DBus"),
        Some("org.freedesktop.DBus"),
        Some("NameOwnerChanged"),
        Some("/org/freedesktop/DBus"),
        Some(FRONT),
        gio::DBusSignalFlags::NONE,
        |_, _, _, _, _, parameters| {
            if let Some((_, old, new)) = parameters.get::<(String, String, String)>()
                && !old.is_empty()
                && old != new
            {
                let pickers = ACTIVE.with(|active| {
                    active
                        .borrow()
                        .values()
                        .filter(|p| p.sender == old)
                        .cloned()
                        .collect::<Vec<_>>()
                });
                for picker in pickers {
                    picker.finish(1, vec![]);
                }
            }
        },
    );
    // Exit when the session bus disappears; never own the host's frontend name.
    connection.connect_closed(|_, _, _| {
        gtk::main_quit();
    });
    gtk::main();
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires a GTK display"]
    fn chooser_follows_palette() {
        gtk::init().unwrap();
        let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let style = card.style_context();
        style.add_class("chooser-card");
        for name in ["ShadowPink", "BlueSea", "DarkOcean", "ShadowPink"] {
            let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join(format!("../../Design/PinkPie/Themes/{name}.json"));
            let theme = uwu_preferences::read_theme(&path).unwrap();
            reload_css(Some(&path));
            for (key, expected) in [
                ("chooser_surface", theme.surface),
                (
                    "chooser_chrome",
                    theme.panel_surface.unwrap_or(theme.surface),
                ),
                ("chooser_ink", theme.on_surface),
            ] {
                let c = style.lookup_color(key).unwrap();
                assert_eq!(
                    [c.red(), c.green(), c.blue()].map(|v| (v * 255.).round() as u8),
                    expected
                );
            }
        }
    }

    #[test]
    fn default_filter_and_requested_filter() {
        assert_eq!(filters(&Options::new()), (vec![], 0));
        let first = ("PNG".into(), vec![(0u32, "*.png".into())]);
        let second = ("Text".into(), vec![(1u32, "text/plain".into())]);
        let opts = Options::from([
            (
                "filters".into(),
                vec![first.clone(), second.clone()].to_variant(),
            ),
            ("current_filter".into(), second.clone().to_variant()),
        ]);
        assert_eq!(filters(&opts), (vec![first, second], 1));
    }
    #[test]
    fn names_and_extensions() {
        assert!(decode_path(b"/tmp/test\0".to_vec()).unwrap().is_absolute());
        assert!(decode_path(b"bad\0path\0".to_vec()).is_none());
        assert!(!valid_name(std::ffi::OsStr::new("../file")));
        assert!(!valid_name(std::ffi::OsStr::new("..")));
        let f = ("Text".into(), vec![(0, "*.txt".into())]);
        assert_eq!(name_for_filter("note", Some(&f)), "note.txt");
        assert_eq!(name_for_filter("note.md", Some(&f)), "note.md");
        assert_eq!(name_for_filter("note", None), "note");
    }
}
