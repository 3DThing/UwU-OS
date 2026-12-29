use super::Kind;
use gtk::{gio, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    fs,
    path::PathBuf,
    rc::Rc,
};

struct Item {
    path: PathBuf,
    dir: bool,
    size: String,
    date: String,
    name: String,
    kind: String,
}
fn scan(
    root: &PathBuf,
    kind: Kind,
    hidden: bool,
    formats: &[String],
) -> std::io::Result<Vec<Item>> {
    let mut items = Vec::new();
    for entry in fs::read_dir(root)?.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if !hidden && name.starts_with('.') {
            continue;
        }
        let ext = path
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        let Ok(meta) = path.metadata() else { continue };
        let dir = meta.is_dir();
        if !dir
            && (!meta.is_file()
                || !match kind {
                    Kind::Theme => matches!(ext.as_str(), "json" | "uwutheme"),
                    Kind::Wallpaper => formats.contains(&ext),
                    _ => false,
                })
        {
            continue;
        }
        let date = meta
            .modified()
            .ok()
            .and_then(|d| d.duration_since(std::time::UNIX_EPOCH).ok())
            .and_then(|d| glib::DateTime::from_unix_local(d.as_secs() as i64).ok())
            .and_then(|d| d.format("%d.%m.%y  %H:%M").ok())
            .unwrap_or_default()
            .to_string();
        items.push(Item {
            path,
            dir,
            name,
            kind: if dir {
                "Папка".into()
            } else {
                ext.to_uppercase()
            },
            size: if dir {
                "—".into()
            } else {
                glib::format_size(meta.len()).to_string()
            },
            date,
        });
    }
    items.sort_by_cached_key(|i| (!i.dir, i.name.to_lowercase()));
    Ok(items)
}
struct Browser {
    kind: Kind,
    formats: Vec<String>,
    history: RefCell<Vec<PathBuf>>,
    index: Cell<usize>,
    revision: Cell<u64>,
    items: RefCell<Vec<Item>>,
    grid: gtk::FlowBox,
    visible: RefCell<Vec<usize>>,
    places: RefCell<Vec<(PathBuf, glib::WeakRef<gtk::Button>)>>,
    page: Cell<usize>,
    prev: gtk::Button,
    next: gtk::Button,
    count: gtk::Label,
    scroll: gtk::ScrolledWindow,
    address: gtk::Entry,
    search: gtk::SearchEntry,
    hidden: gtk::ToggleButton,
    back: gtk::Button,
    forward: gtk::Button,
    up: gtk::Button,
    message: gtk::Label,
    name: gtk::Label,
    preview: gtk::Image,
    add: gtk::Button,
    selected: Rc<RefCell<Option<PathBuf>>>,
}
impl Browser {
    fn folder(&self) -> bool {
        matches!(self.kind, Kind::Icons | Kind::Cursor)
    }
    fn current(&self) -> Option<PathBuf> {
        self.history.borrow().get(self.index.get()).cloned()
    }
    fn select(&self, item: Option<&Item>) {
        let path = match item {
            Some(i) if i.dir == self.folder() => Some(i.path.clone()),
            None if self.folder() => self.current(),
            _ => None,
        };
        self.name.set_text(
            &path
                .as_ref()
                .and_then(|p| p.file_name())
                .unwrap_or_default()
                .to_string_lossy(),
        );
        self.add.set_sensitive(path.is_some());
        self.preview.clear();
        *self.selected.borrow_mut() = path.clone();
        if self.kind == Kind::Wallpaper
            && let Some(file) = path
        {
            let preview = self.preview.downgrade();
            let selected = self.selected.clone();
            glib::MainContext::default().spawn_local(async move {
                glib::timeout_future(std::time::Duration::from_millis(120)).await;
                if preview.upgrade().is_none() || selected.borrow().as_ref() != Some(&file) {
                    return;
                }
                let image = gio::File::for_path(&file);
                if let Ok(stream) = image.read_future(glib::Priority::DEFAULT).await
                    && let Ok(pix) =
                        gtk::gdk_pixbuf::Pixbuf::from_stream_at_scale_future(&stream, 88, 54, true)
                            .await
                    && selected.borrow().as_ref() == Some(&file)
                    && let Some(widget) = preview.upgrade()
                {
                    widget.set_from_pixbuf(Some(&pix));
                }
            });
        }
    }
    fn filter(&self) {
        self.show_page(0)
    }
    fn show_page(&self, page: usize) {
        const LIMIT: usize = 36;
        for child in self.grid.children() {
            self.grid.remove(&child)
        }
        self.scroll.vadjustment().set_value(0.);
        self.select(None);
        let q = self.search.text().to_lowercase();
        let items = self.items.borrow();
        let matches: Vec<_> = items
            .iter()
            .enumerate()
            .filter(|(_, i)| q.is_empty() || i.name.to_lowercase().contains(&q))
            .map(|(i, _)| i)
            .collect();
        let pages = matches.len().div_ceil(LIMIT).max(1);
        let page = page.min(pages - 1);
        self.page.set(page);
        self.prev.set_visible(page > 0);
        self.next.set_visible(page + 1 < pages);
        self.count.set_text(&if pages > 1 {
            format!("{} / {}", page + 1, pages)
        } else {
            format!("Всего  {}", matches.len())
        });
        self.message.set_text(if matches.is_empty() {
            "Нет подходящих файлов или папок"
        } else {
            ""
        });
        let mut jobs = vec![];
        let mut visible = vec![];
        for index in matches.into_iter().skip(page * LIMIT).take(LIMIT) {
            visible.push(index);
            let item = &items[index];
            let card = gtk::Box::new(gtk::Orientation::Vertical, 7);
            card.set_tooltip_text(Some(&format!(
                "{}\n{}  ·  {}  ·  {}",
                item.name, item.kind, item.size, item.date
            )));
            if !item.dir && self.kind == Kind::Wallpaper {
                let area = gtk::DrawingArea::new();
                area.set_size_request(164, 102);
                jobs.push((area.downgrade(), item.path.clone()));
                card.pack_start(&area, false, false, 0);
            } else {
                let icon = gtk::Image::from_icon_name(
                    Some(if item.dir {
                        "folder"
                    } else {
                        "preferences-desktop-theme"
                    }),
                    gtk::IconSize::Dialog,
                );
                icon.set_pixel_size(46);
                icon.set_size_request(164, 62);
                card.pack_start(&icon, true, true, 0);
            }
            let caption = if item.dir {
                &item.name
            } else {
                item.path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&item.name)
            };
            let label = gtk::Label::new(Some(caption));
            label.set_line_wrap(true);
            label.set_line_wrap_mode(gtk::pango::WrapMode::WordChar);
            label.set_lines(2);
            label.set_justify(gtk::Justification::Center);
            label.set_size_request(-1, 34);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            label.set_max_width_chars(17);
            card.pack_end(&label, false, false, 0);
            self.grid.insert(&card, -1);
        }
        *self.visible.borrow_mut() = visible;
        self.grid.show_all();
        glib::MainContext::default().spawn_local(async move {
            for (weak, path) in jobs {
                if weak.upgrade().is_none() {
                    continue;
                }
                let Ok(stream) = gio::File::for_path(path)
                    .read_future(glib::Priority::DEFAULT)
                    .await
                else {
                    continue;
                };
                let Ok(pix) =
                    gtk::gdk_pixbuf::Pixbuf::from_stream_at_scale_future(&stream, 440, 280, true)
                        .await
                else {
                    continue;
                };
                let Some(area) = weak.upgrade() else { continue };
                area.connect_draw(move |area, cr| {
                    use gtk::gdk::prelude::*;
                    let (w, h) = (
                        area.allocated_width() as f64,
                        area.allocated_height() as f64,
                    );
                    let (pw, ph) = (pix.width() as f64, pix.height() as f64);
                    let scale = (w / pw).max(h / ph);
                    let r = 11.;
                    for (i, (x, y)) in [(w - r, r), (w - r, h - r), (r, h - r), (r, r)]
                        .into_iter()
                        .enumerate()
                    {
                        let a = i as f64 * std::f64::consts::FRAC_PI_2;
                        cr.arc(x, y, r, a - std::f64::consts::FRAC_PI_2, a);
                    }
                    cr.clip();
                    cr.translate((w - pw * scale) / 2., (h - ph * scale) / 2.);
                    cr.scale(scale, scale);
                    cr.set_source_pixbuf(&pix, 0., 0.);
                    let _ = cr.paint();
                    glib::Propagation::Stop
                });
                area.queue_draw();
            }
        });
    }
    fn open(self: &Rc<Self>, path: PathBuf, index: Option<usize>) {
        let revision = self.revision.get() + 1;
        self.revision.set(revision);
        let weak = Rc::downgrade(self);
        let (kind, hidden, formats) = (self.kind, self.hidden.is_active(), self.formats.clone());
        let root = path.clone();
        self.message.set_text("Читаем папку…");
        glib::MainContext::default().spawn_local(async move {
            let result = gio::spawn_blocking(move || scan(&root, kind, hidden, &formats)).await;
            let Some(b) = weak.upgrade() else { return };
            if revision != b.revision.get() {
                return;
            }
            let items = match result {
                Ok(Ok(items)) => items,
                Ok(Err(e)) => {
                    b.message.set_text(&e.to_string());
                    return;
                }
                Err(_) => {
                    b.message.set_text("Не удалось прочитать папку");
                    return;
                }
            };
            if let Some(i) = index {
                b.index.set(i)
            } else if b.current().as_ref() != Some(&path) {
                let mut history = b.history.borrow_mut();
                history.truncate(b.index.get() + 1);
                history.push(path.clone());
                b.index.set(history.len() - 1);
            }
            for (place, weak) in b.places.borrow().iter() {
                if let Some(button) = weak.upgrade() {
                    if place == &path {
                        button.style_context().add_class("current")
                    } else {
                        button.style_context().remove_class("current")
                    }
                }
            }
            b.address.set_text(&path.to_string_lossy());
            b.address.set_position(-1);
            b.back.set_sensitive(b.index.get() > 0);
            b.forward
                .set_sensitive(b.index.get() + 1 < b.history.borrow().len());
            b.up.set_sensitive(path.parent().is_some());
            b.search.set_text("");
            *b.items.borrow_mut() = items;
            b.filter();
        });
    }
}
pub(super) fn build(
    pane: &gtk::Box,
    kind: Kind,
    add: &gtk::Button,
    cancel: &gtk::Button,
    message: &gtk::Label,
) -> Rc<RefCell<Option<PathBuf>>> {
    use gtk::Orientation::{Horizontal, Vertical};
    pane.style_context().add_class("uwu-sheet");
    pane.style_context().add_class("lapka");
    let bar = gtk::Box::new(Horizontal, 6);
    let title = gtk::Label::new(Some(match kind {
        Kind::Theme => "Тема",
        Kind::Wallpaper => "Обои",
        Kind::Icons => "Значки",
        Kind::Cursor => "Курсоры",
    }));
    title.style_context().add_class("heading");
    title.set_width_chars(12);
    title.set_xalign(0.1);
    bar.pack_start(&title, false, false, 0);
    let nav = |icon, hint| {
        let b = gtk::Button::from_icon_name(Some(icon), gtk::IconSize::Button);
        b.set_tooltip_text(Some(hint));
        bar.pack_start(&b, false, false, 0);
        b
    };
    let back = nav("go-previous-symbolic", "Назад");
    let forward = nav("go-next-symbolic", "Вперёд");
    let up = nav("go-up-symbolic", "Вверх");
    let address = gtk::Entry::new();
    address.set_width_chars(7);
    bar.pack_start(&address, true, true, 0);
    let search = gtk::SearchEntry::new();
    search.set_width_chars(9);
    search.set_placeholder_text(Some("Поиск"));
    bar.pack_start(&search, false, false, 0);
    let hidden = gtk::ToggleButton::new();
    hidden.set_image(Some(&gtk::Image::from_icon_name(
        Some("view-reveal-symbolic"),
        gtk::IconSize::Button,
    )));
    hidden.set_always_show_image(true);
    hidden.set_tooltip_text(Some("Скрытые файлы"));
    bar.pack_end(&hidden, false, false, 0);
    pane.pack_start(&bar, false, false, 0);
    let main = gtk::Box::new(Horizontal, 14);
    pane.pack_start(&main, true, true, 0);
    let side = gtk::Box::new(Vertical, 6);
    side.set_size_request(166, -1);
    let favorites = gtk::Label::new(Some("Места"));
    favorites.style_context().add_class("heading");
    favorites.set_xalign(0.1);
    side.pack_start(&favorites, false, false, 8);
    main.pack_start(&side, false, false, 0);
    let grid = gtk::FlowBox::new();
    grid.set_selection_mode(gtk::SelectionMode::Single);
    grid.set_activate_on_single_click(false);
    grid.set_homogeneous(true);
    grid.set_min_children_per_line(1);
    grid.set_max_children_per_line(10);
    grid.set_row_spacing(12);
    grid.set_column_spacing(12);
    grid.set_valign(gtk::Align::Start);
    let scroll = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.add(&grid);
    main.pack_start(&scroll, true, true, 0);
    let prev = gtk::Button::with_label("‹");
    let next = gtk::Button::with_label("›");
    let count = gtk::Label::new(None);
    let pager = gtk::Box::new(Horizontal, 4);
    pager.pack_start(&prev, false, false, 0);
    pager.pack_start(&count, true, true, 0);
    pager.pack_end(&next, false, false, 0);
    side.pack_end(&pager, false, false, 0);
    message.set_no_show_all(true);
    message.connect_label_notify(|l| l.set_visible(!l.text().is_empty()));
    pane.pack_start(message, false, false, 0);
    let foot = gtk::Box::new(Horizontal, 10);
    pane.pack_end(&foot, false, false, 0);
    let preview = gtk::Image::new();
    foot.style_context().add_class("footer");
    foot.pack_start(&preview, false, false, 0);
    let name = gtk::Label::new(None);
    name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    name.set_xalign(0.);
    let info = gtk::Box::new(Vertical, 4);
    info.set_valign(gtk::Align::Center);
    let filter = gtk::Label::new(Some(match kind {
        Kind::Wallpaper => "Выберите обои",
        Kind::Theme => "Темы UwU · .uwutheme, JSON",
        _ => "Папка набора",
    }));
    filter.set_xalign(0.);
    info.pack_start(&filter, false, false, 0);
    name.set_no_show_all(true);
    name.connect_label_notify(|l| l.set_visible(!l.text().is_empty()));
    info.pack_start(&name, false, false, 0);
    foot.pack_start(&info, true, true, 0);
    foot.pack_start(cancel, false, false, 0);
    add.style_context().add_class("suggested-action");
    add.set_sensitive(false);
    foot.pack_start(add, false, false, 0);
    let selected = Rc::new(RefCell::new(None));
    let b = Rc::new(Browser {
        kind,
        formats: gtk::gdk_pixbuf::Pixbuf::formats()
            .iter()
            .flat_map(|f| f.extensions())
            .map(|s| s.to_lowercase())
            .collect(),
        history: RefCell::new(vec![]),
        index: Cell::new(0),
        revision: Cell::new(0),
        items: RefCell::new(vec![]),
        grid,
        scroll,
        prev,
        next,
        count,
        page: Cell::new(0),
        places: RefCell::new(vec![]),
        visible: RefCell::new(vec![]),
        address,
        search,
        hidden,
        back,
        forward,
        up,
        message: message.clone(),
        name,
        preview,
        add: add.clone(),
        selected: selected.clone(),
    });
    let home = glib::home_dir();
    use glib::UserDirectory::*;
    let place = |dir, names: &[&str]| {
        glib::user_special_dir(dir)
            .filter(|p| p != &home && p.is_dir())
            .or_else(|| {
                names
                    .iter()
                    .map(|name| home.join(name))
                    .find(|p| p.is_dir())
            })
    };
    for (label, icon, path) in [
        ("Домашняя папка", "user-home-symbolic", Some(home.clone())),
        (
            "Рабочий стол",
            "user-desktop-symbolic",
            place(Desktop, &["Desktop", "Рабочий стол"]),
        ),
        (
            "Документы",
            "folder-documents-symbolic",
            place(Documents, &["Documents", "Документы"]),
        ),
        (
            "Загрузки",
            "folder-download-symbolic",
            place(Downloads, &["Downloads", "Загрузки"]),
        ),
        (
            "Изображения",
            "folder-pictures-symbolic",
            place(Pictures, &["Pictures", "Изображения"]),
        ),
        (
            "Обои",
            "preferences-desktop-wallpaper-symbolic",
            Some(home.join("Desktop/Обои")).filter(|p| kind == Kind::Wallpaper && p.is_dir()),
        ),
        (
            "Системный диск",
            "drive-harddisk-symbolic",
            Some(PathBuf::from("/")),
        ),
    ] {
        let Some(path) = path else { continue };
        let button = gtk::Button::new();
        let line = gtk::Box::new(Horizontal, 8);
        line.pack_start(
            &gtk::Image::from_icon_name(Some(icon), gtk::IconSize::Button),
            false,
            false,
            0,
        );
        line.pack_start(&gtk::Label::new(Some(label)), false, false, 0);
        button.add(&line);
        b.places
            .borrow_mut()
            .push((path.clone(), button.downgrade()));
        let b = b.clone();
        button.connect_clicked(move |_| b.open(path.clone(), None));
        side.pack_start(&button, false, false, 0);
    }
    for (button, delta) in [(&b.back, -1), (&b.forward, 1)] {
        button.connect_clicked(glib::clone!(@weak b => move |_|{let i=b.index.get().saturating_add_signed(delta);if let Some(path)=b.history.borrow().get(i).cloned(){b.open(path,Some(i))}}));
    }
    b.up.connect_clicked(glib::clone!(@weak b=>move |_|if let Some(mut path)=b.current(){path.pop();b.open(path,None)}));
    b.hidden.connect_toggled(
        glib::clone!(@weak b=>move |_|if let Some(path)=b.current(){b.open(path,None)}),
    );
    b.address.connect_activate(glib::clone!(@weak b=>move |entry|{let value=entry.text();let path=if let Some(rest)=value.strip_prefix("~/"){glib::home_dir().join(rest)}else{b.current().unwrap_or_else(glib::home_dir).join(value.as_str())};b.open(path,None)}));
    b.search
        .connect_search_changed(glib::clone!(@weak b=>move |_|b.filter()));
    b.prev.connect_clicked(
        glib::clone!(@weak b=>move |_|b.show_page(b.page.get().saturating_sub(1))),
    );
    b.next
        .connect_clicked(glib::clone!(@weak b=>move |_|b.show_page(b.page.get()+1)));
    b.grid.connect_selected_children_changed(glib::clone!(@weak b=>move |grid|{
        let index=grid.selected_children().first().and_then(|c|b.visible.borrow().get(c.index() as usize).copied());
        let items=b.items.borrow();b.select(index.and_then(|i|items.get(i)));
    }));
    b.grid.connect_child_activated(glib::clone!(@weak b=>move |_,child|{
        if let Some(&i)=b.visible.borrow().get(child.index() as usize){
            let items=b.items.borrow();let item=&items[i];
            if item.dir {b.open(item.path.clone(),None)}else{b.select(Some(item));b.add.emit_clicked()}
        }
    }));
    let start = if kind == Kind::Wallpaper {
        home.join("Desktop/Обои")
    } else {
        home.clone()
    };
    b.open(if start.is_dir() { start } else { home }, None);
    selected
}

#[cfg(test)]
pub(crate) fn preview_browser() {
    let window = gtk::OffscreenWindow::new();
    window.set_size_request(890, 580);
    let stack = gtk::Stack::new();
    window.add(&stack);
    let pane = gtk::Box::new(gtk::Orientation::Vertical, 12);
    stack.add_named(&pane, "settings");
    let _controls = crate::panel_controls::Controls::new(&gtk::Overlay::new());
    let add = gtk::Button::with_label("Добавить и применить");
    let message = gtk::Label::new(None);
    build(
        &pane,
        Kind::Wallpaper,
        &add,
        &gtk::Button::with_label("Отмена"),
        &message,
    );
    window.show_all();
    let ctx = glib::MainContext::default();
    ctx.block_on(glib::timeout_future(std::time::Duration::from_millis(1150)));
    assert_ne!(message.text().as_str(), "Читаем папку…");
    assert!(window.allocated_width() <= 890);
    if let Ok(path) = std::env::var("UWU_BROWSER_PREVIEW") {
        window.pixbuf().unwrap().savev(path, "png", &[]).unwrap();
    }
    window.set_size_request(680, 580);
    ctx.block_on(glib::timeout_future(std::time::Duration::from_millis(180)));
    if let Ok(path) = std::env::var("UWU_BROWSER_PREVIEW") {
        window
            .pixbuf()
            .unwrap()
            .savev(format!("{path}.narrow.png"), "png", &[])
            .unwrap();
    }
    assert!(window.allocated_width() <= 680);
    let page = crate::sheet::Sheet::new(&stack, "Wi-Fi", Some("Открыть"));
    crate::sheet::close(&page.save);
    assert!(stack.child_by_name("sheet").is_none());
}
