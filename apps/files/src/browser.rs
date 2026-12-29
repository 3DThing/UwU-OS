use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    rc::Rc,
};

use gtk::{
    gdk,
    gdk_pixbuf::Pixbuf,
    glib::{self, clone},
    prelude::*,
};

use crate::navigation::{History, Navigation, View};
use crate::{
    file_actions,
    theme::Layout,
    thumbnail_queue::{Queue, ThumbnailView, visible_rows},
};
use uwu_file_names::{self as names, Kind, NameEdit};
use uwu_icons::Icon;
use uwu_icons::thumbnails;

const ID: u32 = 0;
const NAME: u32 = 1;
const DETAILS: u32 = 2;
const ICON: u32 = 3;
const SIZE: u32 = 4;
const FILE_TYPE: u32 = 5;
const MODIFIED: u32 = 6;
const CREATED: u32 = 7;

struct Entry {
    file: gio::File,
    name: String,
    folded_name: String,
    hidden: bool,
    folder: bool,
    size: u64,
    file_type: String,
    modified: Option<u64>,
    created: Option<u64>,
    icon: Icon,
}

struct DirectoryWatch {
    monitor: gio::FileMonitor,
    changes: Cell<u64>,
}

impl Drop for DirectoryWatch {
    fn drop(&mut self) {
        self.monitor.cancel();
    }
}

pub type InitialSelection = HashSet<glib::GString>;

pub struct Browser {
    window: gtk::ApplicationWindow,
    address: gtk::Entry,
    search: gtk::SearchEntry,
    heading: gtk::Label,
    count: gtk::Label,
    status: gtk::Label,
    restoring_selection: Cell<bool>,
    initial_selection: RefCell<Option<(gio::File, InitialSelection)>>,
    back: gtk::Button,
    forward: gtk::Button,
    up: gtk::Button,
    create: gtk::Button,
    empty_trash: gtk::Button,
    free_space: gtk::Label,
    sort: gtk::ComboBoxText,
    views: gtk::Stack,
    view_overlay: gtk::Overlay,
    create_origin: Cell<Option<(i32, i32)>>,
    create_editor: RefCell<Option<gtk::Box>>,
    grid: gtk::IconView,
    list: gtk::TreeView,
    store: gtk::ListStore,
    model: gtk::TreeModelFilter,
    matches: Rc<RefCell<Vec<bool>>>,
    grid_name: gtk::CellRendererText,
    list_name: gtk::CellRendererText,
    name_edit: RefCell<Option<NameEdit>>,
    name_operation: Cell<bool>,
    places: Vec<(gio::File, gtk::Button)>,
    default_favorites: Vec<(gio::File, &'static str, &'static str)>,
    favorite_buttons: RefCell<Vec<(gio::File, gtk::Button)>>,
    bookmarks: gtk::Box,
    sidebar: gtk::Box,
    sidebar_split: gtk::Paned,
    sidebar_hint: uwu_gtk_shortcuts::sidebar_hint::SidebarHint,
    sidebar_compact: Cell<bool>,
    sidebar_save: RefCell<Option<glib::SourceId>>,
    sidebar_saved: Cell<i32>,
    removable: gtk::Box,
    volumes: RefCell<Vec<uwu_volumes::Volume>>,
    volume_buttons: RefCell<Vec<(Option<PathBuf>, gtk::Button)>>,
    volume_busy: RefCell<HashSet<String>>,
    volume_watch: RefCell<Option<glib::JoinHandle<()>>>,
    sidebar_icon_size: i32,
    home: gio::File,
    entries: RefCell<Vec<Entry>>,
    history: RefCell<History>,
    loading: RefCell<Option<glib::JoinHandle<()>>>,
    monitor: RefCell<Option<Rc<DirectoryWatch>>>,
    refresh: RefCell<Option<glib::SourceId>>,
    hidden: Cell<bool>,
    icons: RefCell<HashMap<Icon, Option<Pixbuf>>>,
    icon_directory: RefCell<Option<PathBuf>>,
    icon_size: i32,
    thumbnails: Queue,
    thumb_cache: RefCell<HashMap<u32, Option<Pixbuf>>>,
    thumb_rows: RefCell<HashMap<u32, gtk::TreeRowReference>>,
}

impl ThumbnailView for Browser {
    type Id = u32;

    fn queue(&self) -> &Queue {
        &self.thumbnails
    }

    fn store_thumbnail(&self, id: u32, preview: Option<Pixbuf>) {
        // The next pass applies previews to current rows after any sort or search.
        self.thumb_cache.borrow_mut().insert(id, preview);
    }

    fn next_thumbnail(&self) -> Option<(u32, PathBuf, thumbnails::Kind, i32)> {
        const LIMIT: usize = 256;
        let range = if self.views.visible_child_name().as_deref() == Some("list") {
            self.list.visible_range()
        } else {
            self.grid.visible_range()
        };
        let rows = visible_rows(range?)?;
        let mut candidate = None;
        let entries = self.entries.borrow();
        let mut cache = self.thumb_cache.borrow_mut();
        let evict = cache.len() >= LIMIT;
        let mut visible = HashSet::new();
        for index in rows {
            let Some(iter) = self.model.iter_nth_child(None, index) else {
                continue;
            };
            let Ok(id) = self.model.value(&iter, ID as i32).get::<u32>() else {
                continue;
            };
            if evict {
                visible.insert(id);
            }
            if let Some(preview) = cache.get(&id) {
                if let Some(pixbuf) = preview
                    && !self.thumb_rows.borrow().contains_key(&id)
                {
                    self.set_thumbnail(id, &iter, pixbuf);
                }
                continue;
            }
            if candidate.is_some() {
                continue;
            }
            let Some(entry) = entries.get(id as usize).filter(|entry| !entry.folder) else {
                continue;
            };
            let Some(path) = entry.file.path() else {
                continue;
            };
            let Some(kind) = thumbnails::kind(&path) else {
                continue;
            };
            candidate = Some((id, path, kind, self.icon_size));
        }
        // Bound cached pixels and restore the themed icon for evicted rows.
        if evict {
            let remove: Vec<_> = cache
                .keys()
                .filter(|id| !visible.contains(id))
                .copied()
                .take(64)
                .collect();
            for id in remove {
                cache.remove(&id);
                if let Some(row) = self.thumb_rows.borrow_mut().remove(&id)
                    && let Some(iter) = row.path().and_then(|path| self.store.iter(&path))
                    && let Some(entry) = entries.get(id as usize)
                {
                    let mut icons = self.icons.borrow_mut();
                    let icon = icons.entry(entry.icon.clone()).or_insert_with(|| {
                        load_icon(
                            self.icon_directory.borrow().as_deref(),
                            &entry.icon,
                            self.icon_size,
                        )
                    });
                    self.store.set_value(&iter, ICON, &icon.to_value());
                }
            }
        }
        if cache.len() >= LIMIT {
            None
        } else {
            candidate
        }
    }
}

impl Browser {
    pub fn open(
        app: &gtk::Application,
        home: gio::File,
        target: gio::File,
        layout: Layout,
        theme_path: Option<PathBuf>,
        theme_monitor: crate::theme::Monitor,
        initial_selection: Option<InitialSelection>,
    ) {
        let icon_directory = theme_path
            .as_deref()
            .and_then(Path::parent)
            .map(|p| p.join("Icons"));
        let window = gtk::ApplicationWindow::new(app);
        window.set_title("Лапка");
        let header = uwu_gtk_chrome::header(&window);
        let back = icon_button("go-previous-symbolic", "Назад");
        let forward = icon_button("go-next-symbolic", "Вперёд");
        let up = icon_button("go-up-symbolic", "На уровень выше");
        let address = gtk::Entry::new();
        address.set_icon_from_pixbuf(
            gtk::EntryIconPosition::Primary,
            load_icon(
                icon_directory.as_deref(),
                &Icon::Theme("folder"),
                layout.sidebar_icon_size,
            )
            .as_ref(),
        );
        address.set_placeholder_text(Some("Путь к папке"));
        address.set_width_chars(layout.address_width_chars.min(8));
        address.set_max_width_chars(layout.address_width_chars);
        address.set_hexpand(true);
        let search = gtk::SearchEntry::new();
        search.style_context().add_class("files-search");
        search.set_placeholder_text(Some("Поиск в папке"));
        search.set_width_chars(30);
        search.set_max_width_chars(30);
        let navigation = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        navigation.style_context().add_class("files-navigation");
        navigation.set_valign(gtk::Align::Center);
        for button in [&back, &forward, &up] {
            button.set_valign(gtk::Align::Center);
            navigation.add(button);
        }
        let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        toolbar.style_context().add_class("files-toolbar");
        toolbar.pack_start(&navigation, false, false, 0);
        toolbar.pack_start(&address, true, true, 0);
        toolbar.pack_start(&search, false, false, 0);
        toolbar.set_hexpand(true);
        header.set_custom_title(Some(&toolbar));
        window.set_titlebar(Some(&header));
        header.show_all();
        let display = gtk::prelude::WidgetExt::display(&window);
        let monitor = display.primary_monitor().or_else(|| display.monitor(0));
        let (width, height) =
            monitor.map_or((layout.window_width, layout.window_height), |monitor| {
                let area = monitor.workarea();
                (
                    layout
                        .window_width
                        .min(area.width() - layout.window_horizontal_reserve),
                    layout
                        .window_height
                        .min(area.height() - layout.window_vertical_reserve),
                )
            });
        let (_, header_height) = header.preferred_height();
        window.set_default_size(width.max(1), (height - header_height).max(1));

        let sidebar = gtk::Box::new(gtk::Orientation::Vertical, 0);
        sidebar.style_context().add_class("files-sidebar");
        let favorites = label("ИЗБРАННОЕ");
        favorites.style_context().add_class("files-section");
        sidebar.add(&favorites);
        let mut places = Vec::new();
        let mut place_icons = Vec::new();
        let mut add_place = |panel: &gtk::Box, file: gio::File, title, icon| {
            let item = gtk::Button::new();
            let content = gtk::Box::new(gtk::Orientation::Horizontal, layout.sidebar_icon_gap);
            let image = gtk::Image::from_pixbuf(
                load_icon(
                    icon_directory.as_deref(),
                    &Icon::Theme(icon),
                    layout.sidebar_icon_size,
                )
                .as_ref(),
            );
            content.pack_start(&image, false, false, 0);
            place_icons.push((image, icon));
            let caption = label(title);
            caption.set_ellipsize(gtk::pango::EllipsizeMode::End);
            content.pack_start(&caption, true, true, 0);
            item.set_tooltip_text(Some(title));
            item.add(&content);
            panel.add(&item);
            places.push((file, item));
        };
        use glib::UserDirectory::*;
        let mut default_favorites = vec![(home.clone(), "Домашняя", "uwu-os")];
        let home_path = glib::home_dir();
        for (dir, name, title, icon) in [
            (Desktop, "Desktop", "Рабочий стол", "computer"),
            (Downloads, "Downloads", "Загрузки", "folder"),
            (Pictures, "Pictures", "Изображения", "folder-pictures"),
            (Music, "Music", "Музыка", "folder-music"),
            (Videos, "Videos", "Видео", "folder-videos"),
        ] {
            let path = glib::user_special_dir(dir)
                .filter(|path| path != &home_path)
                .or_else(|| {
                    let path = home_path.join(name);
                    path.is_dir().then_some(path)
                });
            if let Some(path) = path {
                default_favorites.push((gio::File::for_path(path), title, icon));
            }
        }
        let bookmarks = gtk::Box::new(gtk::Orientation::Vertical, 0);
        sidebar.add(&bookmarks);
        let devices = label("УСТРОЙСТВА");
        devices.style_context().add_class("files-section");
        devices.style_context().add_class("files-devices");
        sidebar.add(&devices);
        if gio::Vfs::default()
            .supported_uri_schemes()
            .iter()
            .any(|scheme| scheme == "computer")
        {
            add_place(
                &sidebar,
                gio::File::for_uri("computer:///"),
                "Этот компьютер",
                "computer",
            );
        }
        add_place(
            &sidebar,
            gio::File::for_path("/"),
            "Системный диск",
            "drive-harddisk",
        );
        let removable = gtk::Box::new(gtk::Orientation::Vertical, 0);
        sidebar.add(&removable);
        add_place(
            &sidebar,
            gio::File::for_uri("trash:///"),
            "Корзина",
            "user-trash",
        );

        let heading = label("");
        heading.set_ellipsize(gtk::pango::EllipsizeMode::End);
        heading.style_context().add_class("files-heading");
        let count = label("");
        count.style_context().add_class("files-count");
        let status = label("");
        status.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let free_space = gtk::Label::new(None);
        free_space.style_context().add_class("files-free-space");
        let status_bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        status_bar.style_context().add_class("files-status");
        status_bar.pack_start(&status, true, true, 0);
        status_bar.pack_end(&free_space, false, false, 0);
        let create = gtk::Button::with_label("Новая папка");
        create.set_image(Some(&gtk::Image::from_icon_name(
            Some("folder-new-symbolic"),
            gtk::IconSize::Button,
        )));
        create.set_always_show_image(true);
        create.style_context().add_class("suggested-action");
        let empty_trash = gtk::Button::with_label("Очистить корзину");
        empty_trash.set_image(Some(&gtk::Image::from_icon_name(
            Some("user-trash-symbolic"),
            gtk::IconSize::Button,
        )));
        empty_trash.set_always_show_image(true);
        empty_trash.show_all();
        empty_trash.hide();
        empty_trash.set_no_show_all(true);
        empty_trash.set_valign(gtk::Align::Start);
        let sort = gtk::ComboBoxText::new();
        for title in ["Имя", "Имя (Я–А)", "Размер", "Изменён", "Создан"]
        {
            sort.append_text(title);
        }
        sort.set_active(Some(0));
        let grid_button = icon_button("view-grid-symbolic", "Вид сеткой");
        let list_button = icon_button("view-list-symbolic", "Вид списком");
        let controls = gtk::Box::new(gtk::Orientation::Horizontal, layout.control_gap);
        controls.style_context().add_class("files-heading-row");
        let titles = gtk::Box::new(gtk::Orientation::Vertical, 0);
        titles.pack_start(&heading, false, false, 0);
        titles.pack_start(&count, false, false, 0);
        controls.pack_start(&titles, true, true, 0);
        create.set_valign(gtk::Align::Start);
        sort.set_valign(gtk::Align::Start);
        controls.pack_start(&create, false, false, 0);
        controls.pack_start(&empty_trash, false, false, 0);
        controls.pack_start(&sort, false, false, 0);
        let modes = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        modes.style_context().add_class("files-modes");
        modes.set_valign(gtk::Align::Start);
        for button in [&grid_button, &list_button] {
            button.set_valign(gtk::Align::Center);
            modes.pack_start(button, false, false, 0);
        }
        controls.pack_start(&modes, false, false, 0);

        let store = gtk::ListStore::new(&[
            u32::static_type(),
            String::static_type(),
            String::static_type(),
            Pixbuf::static_type(),
            String::static_type(), // formatted size
            String::static_type(), // type
            String::static_type(), // modified
            String::static_type(), // created
        ]);
        let model = gtk::TreeModelFilter::new(&store, None);
        let matches = Rc::new(RefCell::new(Vec::<bool>::new()));
        let filter = matches.clone();
        model.set_visible_func(move |store, iter| {
            store
                .value(iter, ID as i32)
                .get::<u32>()
                .ok()
                .and_then(|id| filter.borrow().get(id as usize).copied())
                .unwrap_or(false)
        });
        let grid = gtk::IconView::with_model(&model);
        grid.set_selection_mode(gtk::SelectionMode::Multiple);
        grid.set_item_width(layout.tile_width);
        grid.set_item_padding(layout.tile_padding);
        grid.set_column_spacing(layout.tile_gap);
        grid.set_row_spacing(layout.tile_row_gap);
        IconViewExt::set_margin(&grid, 0);
        grid.set_item_orientation(gtk::Orientation::Vertical);
        let image = gtk::CellRendererPixbuf::new();
        image.set_fixed_size(-1, layout.tile_icon_slot_height);
        image.set_yalign(0.25);
        grid.pack_start(&image, false);
        grid.add_attribute(&image, "pixbuf", ICON as i32);
        let grid_name = gtk::CellRendererText::new();
        for (column, font, height) in [(NAME, 14., 24), (DETAILS, 11., 23)] {
            let text = if column == NAME {
                grid_name.clone()
            } else {
                gtk::CellRendererText::new()
            };
            text.set_xalign(0.5);
            text.set_yalign(0.0);
            text.set_size_points(font * 0.75);
            text.set_fixed_size(-1, height);
            text.set_ellipsize(gtk::pango::EllipsizeMode::End);
            text.set_single_paragraph_mode(true);
            grid.pack_start(&text, false);
            grid.add_attribute(&text, "text", column as i32);
        }
        let list = gtk::TreeView::with_model(&model);
        list.selection().set_mode(gtk::SelectionMode::Multiple);
        list.set_rubber_banding(true);
        let name = gtk::TreeViewColumn::new();
        name.set_title("Имя");
        name.set_expand(true);
        name.set_resizable(true);
        name.set_min_width(150);
        name.set_alignment(1.0);
        name.set_spacing(8);
        let image = gtk::CellRendererPixbuf::new();
        let renderer = gtk::CellRendererText::new();
        renderer.set_xalign(1.0);
        renderer.set_ellipsize(gtk::pango::EllipsizeMode::End);
        renderer.set_single_paragraph_mode(true);
        gtk::prelude::TreeViewColumnExt::pack_start(&name, &image, false);
        gtk::prelude::TreeViewColumnExt::add_attribute(&name, &image, "pixbuf", ICON as i32);
        gtk::prelude::TreeViewColumnExt::pack_start(&name, &renderer, true);
        gtk::prelude::TreeViewColumnExt::add_attribute(&name, &renderer, "text", NAME as i32);
        let list_name = renderer;
        list.append_column(&name);
        // A single directory enumeration provides every column. No per-cell I/O.
        for (title, field, minimum, align) in [
            ("Размер", SIZE, 90, 1.0),
            ("Тип", FILE_TYPE, 110, 0.0),
            ("Изменён", MODIFIED, 146, 0.0),
            ("Создан", CREATED, 146, 0.0),
        ] {
            let column = gtk::TreeViewColumn::new();
            column.set_title(title);
            column.set_alignment(align);
            column.set_resizable(true);
            column.set_min_width(minimum);
            let text = gtk::CellRendererText::new();
            text.set_xalign(align);
            text.set_ellipsize(gtk::pango::EllipsizeMode::End);
            text.set_single_paragraph_mode(true);
            gtk::prelude::TreeViewColumnExt::pack_start(&column, &text, true);
            gtk::prelude::TreeViewColumnExt::add_attribute(&column, &text, "text", field as i32);
            list.append_column(&column);
        }

        let views = gtk::Stack::new();
        let grid_scroll = scroll(&grid);
        let list_scroll = scroll(&list);
        list_scroll.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
        list_scroll.set_propagate_natural_width(false);
        views.add_named(&grid_scroll, "grid");
        views.add_named(&list_scroll, "list");
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.style_context().add_class("files-content");
        content.pack_start(&controls, false, false, 0);
        let view_overlay = gtk::Overlay::new();
        view_overlay.add(&views);
        content.pack_start(&view_overlay, true, true, 0);
        let body = gtk::Paned::new(gtk::Orientation::Horizontal);
        body.style_context().add_class("files-sidebar-split");
        body.set_wide_handle(true);
        let sidebar_scroll = scroll(&sidebar);
        sidebar_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        sidebar_scroll.set_propagate_natural_width(false);
        sidebar_scroll.set_size_request(64, -1);
        body.pack1(&sidebar_scroll, false, false);
        body.pack2(&content, true, true);
        let saved_width = uwu_preferences::Sidebar::Files.load().unwrap_or(225);
        body.set_position(saved_width);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.pack_start(&body, true, true, 0);
        root.pack_start(&status_bar, false, false, 0);
        window.add(&root);

        let sidebar_hint = uwu_gtk_shortcuts::sidebar_hint::SidebarHint::new(&sidebar);
        let browser = Rc::new(Self {
            window,
            address,
            search,
            heading,
            count,
            status,
            restoring_selection: Cell::new(false),
            initial_selection: RefCell::new(
                initial_selection.map(|selection| (target.clone(), selection)),
            ),
            back,
            forward,
            up,
            create,
            empty_trash,
            free_space,
            sort,
            views,
            view_overlay,
            create_origin: Cell::new(None),
            create_editor: RefCell::new(None),
            grid,
            list,
            store,
            model,
            matches,
            grid_name,
            list_name,
            name_edit: RefCell::new(None),
            name_operation: Cell::new(false),
            places,
            default_favorites,
            favorite_buttons: RefCell::new(Vec::new()),
            bookmarks,
            sidebar,
            sidebar_split: body,
            sidebar_hint,
            sidebar_compact: Cell::new(false),
            sidebar_save: RefCell::new(None),
            sidebar_saved: Cell::new(saved_width),
            removable,
            volumes: RefCell::new(Vec::new()),
            volume_buttons: RefCell::new(Vec::new()),
            volume_busy: RefCell::new(HashSet::new()),
            volume_watch: RefCell::new(None),
            sidebar_icon_size: layout.sidebar_icon_size,
            home: home.clone(),
            entries: RefCell::new(Vec::new()),
            history: RefCell::new(History::new(home)),
            loading: RefCell::new(None),
            monitor: RefCell::new(None),
            refresh: RefCell::new(None),
            hidden: Cell::new(false),
            icons: RefCell::new(HashMap::new()),
            icon_directory: RefCell::new(icon_directory),
            icon_size: layout.tile_icon_size,
            thumbnails: Queue::default(),
            thumb_cache: RefCell::new(HashMap::new()),
            thumb_rows: RefCell::new(HashMap::new()),
        });
        browser.connect(&grid_button, &list_button);
        browser.connect_file_drag();
        for (_, button) in &browser.places {
            browser.connect_sidebar_hint(button);
        }
        for scrolled in [&grid_scroll, &list_scroll] {
            scrolled.vadjustment().connect_value_changed(
                clone!(@weak browser => move |_| browser.schedule_thumbnails()),
            );
            scrolled.connect_size_allocate(
                clone!(@weak browser => move |_, _| browser.schedule_thumbnails()),
            );
        }
        browser
            .sidebar_split
            .connect_position_notify(clone!(@weak browser => move |_| {
                browser.update_sidebar_mode();
                browser.schedule_sidebar_save();
            }));
        for (renderer, grid) in [(&browser.grid_name, true), (&browser.list_name, false)] {
            renderer.connect_editing_started(move |renderer, editable, _| {
                if let Some(entry) = editable.downcast_ref::<gtk::Entry>() {
                    entry.set_has_frame(false);
                    entry.style_context().add_class("files-name-entry");
                    entry.style_context().add_class("files-cell-name");
                    if grid {
                        entry.style_context().add_class("files-grid-name");
                    }
                    entry.set_alignment(renderer.xalign());
                }
            });
            renderer.connect_edited(clone!(@weak browser => move |_, _, name| {
                browser.finish_name_edit(Some(name.to_owned()));
            }));
            renderer.connect_editing_canceled(clone!(@weak browser => move |_| {
                browser.finish_name_edit(None);
            }));
        }
        let refresh_icons = Rc::new(clone!(@weak browser => move || {
                let current = browser.icon_directory.borrow();
                let directory = current.as_deref();
                browser.icons.borrow_mut().clear();
                browser.address.set_icon_from_pixbuf(
                    gtk::EntryIconPosition::Primary,
                    load_icon(directory, &Icon::Theme("folder"), layout.sidebar_icon_size).as_ref(),
                );
                for (image, name) in &place_icons {
                    image.set_from_pixbuf(load_icon(directory, &Icon::Theme(name), layout.sidebar_icon_size).as_ref());
                }
                browser.populate();
                browser.update_bookmarks();
                browser.rebuild_removable();
        }));
        let monitor = RefCell::new(None::<gio::FileMonitor>);
        let bind = clone!(@weak browser => move |path: Option<&Path>| {
            let next = path.and_then(Path::parent).map(|p| p.join("Icons"));
            if *browser.icon_directory.borrow() == next && monitor.borrow().is_some() { return; }
            if let Some(old) = monitor.take() { old.cancel(); }
            if let Some(dir) = &next
                && let Ok(watch) = gio::File::for_path(dir)
                    .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
                {
                    let refresh = refresh_icons.clone();
                    watch.connect_changed(move |_, file, other, event| {
                        if event != gio::FileMonitorEvent::Changed && std::iter::once(file).chain(other)
                            .any(|file| file.basename().is_some_and(|name| matches!(
                                name.extension().and_then(|ext| ext.to_str()), Some("svg" | "png"))))
                        { refresh(); }
                    });
                    monitor.replace(Some(watch));
                }
            if *browser.icon_directory.borrow() != next {
                browser.icon_directory.replace(next);
                refresh_icons();
            }
        });
        bind(crate::theme::active_path().as_deref());
        theme_monitor.icons.replace(Some(Box::new(bind)));
        let defaults: Vec<_> = browser
            .default_favorites
            .iter()
            .map(|(file, _, _)| file.clone())
            .collect();
        if let Err(error) = file_actions::initialize_favorites(&defaults) {
            eprintln!("Не удалось инициализировать избранное: {error}");
        }
        browser.update_bookmarks();
        browser.watch_removable();
        let bookmark_file = gio::File::for_path(file_actions::bookmarks());
        let bookmark_monitor = bookmark_file.parent().and_then(|directory| {
            directory
                .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
                .ok()
        });
        if let Some(monitor) = &bookmark_monitor {
            monitor.connect_changed(
                clone!(@weak browser, @strong bookmark_file => move |_, file, other, _| {
                    if file.equal(&bookmark_file) || other.is_some_and(|file| file.equal(&bookmark_file)) {
                        browser.update_bookmarks();
                    }
                }),
            );
        }
        let lifetime = RefCell::new(Some((browser.clone(), theme_monitor, bookmark_monitor)));
        browser.window.connect_destroy(move |_| {
            if let Some((browser, _, _)) = lifetime.borrow_mut().take() {
                if let Some(source) = browser.sidebar_save.borrow_mut().take() {
                    source.remove();
                }
                browser.save_sidebar_width();
                browser.thumbnails.cancel();
                browser.history.borrow_mut().cancel();
                if let Some(job) = browser.loading.borrow_mut().take() {
                    job.abort();
                }
                if let Some(job) = browser.volume_watch.borrow_mut().take() {
                    job.abort();
                }
                if let Some(refresh) = browser.refresh.borrow_mut().take() {
                    refresh.remove();
                }
            }
        });
        browser.window.show_all();
        browser.update_sidebar_mode();
        browser.grid.grab_focus();
        browser.navigate(target, Navigation::Visit);
    }

    fn save_sidebar_width(&self) {
        let width = self.sidebar_split.position().clamp(64, 1200);
        if width != self.sidebar_saved.get() {
            match uwu_preferences::Sidebar::Files.save(width) {
                Ok(()) => self.sidebar_saved.set(width),
                Err(error) => eprintln!("Не удалось сохранить ширину боковой панели: {error}"),
            }
        }
    }

    fn schedule_sidebar_save(self: &Rc<Self>) {
        if let Some(source) = self.sidebar_save.borrow_mut().take() {
            source.remove();
        }
        let weak = Rc::downgrade(self);
        let source =
            glib::timeout_add_local_once(std::time::Duration::from_millis(350), move || {
                if let Some(browser) = weak.upgrade() {
                    browser.sidebar_save.borrow_mut().take();
                    browser.save_sidebar_width();
                }
            });
        self.sidebar_save.replace(Some(source));
    }

    fn update_sidebar_mode(&self) {
        let compact = self.sidebar_split.position() <= 84;
        self.sidebar_compact.set(compact);
        self.sidebar_hint.hide();
        let style = self.sidebar.style_context();
        if compact {
            style.add_class("compact");
        } else {
            style.remove_class("compact");
        }
        fn visit(widget: &gtk::Widget, compact: bool) {
            if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                label.set_no_show_all(compact);
                label.set_visible(!compact);
            } else if let Some(container) = widget.downcast_ref::<gtk::Container>() {
                if let Some(button) = widget.downcast_ref::<gtk::Button>() {
                    if button.label().as_deref() == Some("⏏") {
                        button.set_no_show_all(compact);
                        button.set_visible(!compact);
                        return;
                    }
                    button.set_has_tooltip(!compact);
                    if let Some(row) = button
                        .child()
                        .and_then(|child| child.downcast::<gtk::Box>().ok())
                    {
                        row.set_halign(if compact {
                            gtk::Align::Center
                        } else {
                            gtk::Align::Fill
                        });
                    }
                }
                for child in container.children() {
                    visit(&child, compact);
                }
            }
        }
        visit(self.sidebar.upcast_ref(), compact);
    }

    fn connect_sidebar_hint(self: &Rc<Self>, button: &gtk::Button) {
        let title = button.tooltip_text().unwrap_or_default();
        button.connect_state_flags_changed(clone!(@weak self as browser, @strong title => move |button, old| {
            let hovered = button.state_flags().contains(gtk::StateFlags::PRELIGHT);
            if hovered == old.contains(gtk::StateFlags::PRELIGHT) { return; }
            if hovered && browser.sidebar_compact.get()
                && let Some((x, y)) = button.translate_coordinates(&browser.sidebar, 0, 0) {
                let rect = gdk::Rectangle::new(x, y, button.allocation().width(), button.allocation().height());
                browser.sidebar_hint.show(rect, &title);
            } else { browser.sidebar_hint.hide(); }
        }));
    }

    fn connect_file_drag(self: &Rc<Self>) {
        use gtk::DestDefaults;

        let targets = [gtk::TargetEntry::new(
            file_actions::URI_LIST,
            gtk::TargetFlags::empty(),
            0,
        )];
        let actions = gdk::DragAction::MOVE;
        // The views arbitrate file drags and rubber-band selection based on the press position.
        use glib::translate::{IntoGlib, ToGlibPtr};
        let target = targets[0].to_glib_none();
        let button = gdk::ModifierType::BUTTON1_MASK.into_glib();
        let source_actions = actions | gdk::DragAction::COPY;
        unsafe {
            gtk::ffi::gtk_icon_view_enable_model_drag_source(
                self.grid.to_glib_none().0,
                button,
                target.0,
                1,
                source_actions.into_glib(),
            );
            gtk::ffi::gtk_tree_view_enable_model_drag_source(
                self.list.to_glib_none().0,
                button,
                target.0,
                1,
                source_actions.into_glib(),
            );
        }
        let browser = self;
        let source = Rc::new(RefCell::new(None));
        for view in [
            self.grid.upcast_ref::<gtk::Widget>(),
            self.list.upcast_ref(),
        ] {
            let pressed_selection = Rc::new(RefCell::new(Vec::new()));
            view.connect_button_press_event(clone!(@weak browser, @strong pressed_selection
                => @default-return glib::Propagation::Proceed, move |view, event| {
                pressed_selection.borrow_mut().clear();
                if event.button() == 1
                    && !event.state().intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK)
                    && let Some(path) = browser.path_at(view, event.position())
                {
                    let paths = browser.selected_paths();
                    if paths.len() > 1 && paths.contains(&path) {
                        pressed_selection.replace(paths.iter().filter_map(|path| {
                            gtk::TreeRowReference::new(&browser.model, path)
                        }).collect());
                    }
                }
                glib::Propagation::Proceed
            }));
            view.connect_drag_begin(clone!(@weak browser, @strong source, @strong pressed_selection
                => move |view, context| {
                let paths: Vec<_> = pressed_selection.take().iter().filter_map(gtk::TreeRowReference::path).collect();
                if !paths.is_empty() {
                    // GTK can narrow the selection on button press. Restore it only if the
                    // gesture became a drag, so a plain click still selects one item.
                    browser.restore_selection(&paths);
                }
                let paths = browser.selected_paths();
                if let Some(path) = paths.first() {
                    let uris = paths.iter().filter_map(|path| {
                        browser.entry_at(path).map(|(file, _, _)| file.uri())
                    });
                    match names::selection::uri_list(uris) {
                        Ok(data) => source.replace(Some(data)),
                        Err(error) => {
                            context.drag_cancel();
                            show_error(&browser.window, "Не удалось перетащить файлы", &error);
                            return;
                        }
                    };
                    if let Some(icon) = browser.model.iter(path).and_then(|iter| {
                        browser.model.value(&iter, ICON as i32).get::<Option<Pixbuf>>().ok().flatten()
                    }) {
                        context.drag_set_icon_pixbuf(&icon, icon.width() / 2, icon.height() / 2);
                        // GTK would install a second hotspot for its full tile or row preview.
                        view.stop_signal_emission_by_name("drag-begin");
                    }
                }
            }));
            view.connect_drag_data_get(clone!(@strong source => move |view, _, data, _, _| {
                if let Some(uris) = source.borrow().as_ref() {
                    data.set(&gdk::Atom::intern(file_actions::URI_LIST), 8, uris.as_bytes());
                    view.stop_signal_emission_by_name("drag-data-get");
                }
            }));
            view.connect_drag_data_delete(|view, _| {
                view.stop_signal_emission_by_name("drag-data-delete");
            });
            view.connect_drag_end(clone!(@strong source => move |_, _| {
                source.take();
            }));
            view.drag_dest_set(DestDefaults::MOTION, &targets, actions);
            connect_uri_drop(view);
            view.connect_drag_data_received(
                clone!(@weak browser => move |view, context, x, y, data, _, time| {
                    let path = if view.is::<gtk::IconView>() {
                        let (x, y) = browser.grid.convert_widget_to_bin_window_coords(x, y);
                        browser.grid.path_at_pos(x, y)
                    } else {
                        let (x, y) = browser.list.convert_widget_to_bin_window_coords(x, y);
                        browser.list.path_at_pos(x, y).and_then(|(path, _, _, _)| path)
                    };
                    let destination = path
                        .and_then(|path| browser.entry_at(&path))
                        .filter(|(_, _, folder)| *folder)
                        .map_or_else(|| browser.current(), |(file, _, _)| file);
                    browser.move_drop(destination, context, data, time);
                }),
            );
        }
        for (destination, button) in &self.places {
            if destination.uri_scheme().as_deref() == Some("trash") {
                continue;
            }
            button.drag_dest_set(DestDefaults::MOTION, &targets, actions);
            connect_uri_drop(button);
            button.connect_drag_data_received(clone!(@weak browser, @strong destination => move |_, context, _, _, data, _, time| {
                browser.move_drop(destination.clone(), context, data, time);
            }));
        }
    }

    fn move_drop(
        self: &Rc<Self>,
        destination: gio::File,
        context: &gdk::DragContext,
        data: &gtk::SelectionData,
        time: u32,
    ) {
        let uris = data.uris();
        if uris.is_empty() || destination.uri_scheme().as_deref() == Some("trash") {
            context.drag_finish(false, false, time);
            return;
        }
        let Some(app) = self.window.application() else {
            context.drag_finish(false, false, time);
            return;
        };
        let context = context.clone();
        let files = uris
            .iter()
            .map(|uri| gio::File::for_uri(uri.as_str()))
            .collect();
        file_actions::transfer_worker(
            &app,
            Some(self.window.upcast_ref()),
            destination,
            files,
            true,
            move |success| context.drag_finish(success, false, time),
        );
    }

    fn connect(self: &Rc<Self>, grid_button: &gtk::Button, list_button: &gtk::Button) {
        let browser = self;
        self.back
            .connect_clicked(clone!(@weak browser => move |_| browser.step(-1)));
        self.forward
            .connect_clicked(clone!(@weak browser => move |_| browser.step(1)));
        self.up.connect_clicked(clone!(@weak browser => move |_| {
            if let Some(parent) = browser.current().parent() {
                browser.navigate(parent, Navigation::Visit);
            }
        }));
        self.address.connect_focus_in_event(
            clone!(@weak browser => @default-return glib::Propagation::Proceed, move |entry, _| {
                entry.set_text(&browser.current().parse_name());
                glib::Propagation::Proceed
            }),
        );
        self.address.connect_focus_out_event(
            clone!(@weak browser => @default-return glib::Propagation::Proceed, move |entry, _| {
                if browser.current().equal(&browser.home) && !browser.heading.text().is_empty() {
                    entry.set_text(&browser.heading.text());
                }
                glib::Propagation::Proceed
            }),
        );
        self.address
            .connect_activate(clone!(@weak browser => move |entry| {
                let text = entry.text();
                if text.trim().is_empty() {
                    return;
                }
                let file = if text.contains("://") || Path::new(text.as_str()).is_absolute() {
                    gio::File::for_commandline_arg(text.as_str())
                } else if let Some(path) = text.strip_prefix("~/") {
                    browser.home.resolve_relative_path(path)
                } else {
                    browser.current().resolve_relative_path(text.as_str())
                };
                browser.navigate(file, Navigation::Visit);
            }));
        self.search
            .connect_search_changed(clone!(@weak browser => move |_| browser.filter_search()));
        self.sort
            .connect_changed(clone!(@weak browser => move |_| browser.populate()));
        self.create
            .connect_clicked(clone!(@weak browser => move |_| browser.prompt_name(false)));
        self.empty_trash
            .connect_clicked(clone!(@weak browser => move |_| browser.empty_trash()));
        grid_button.style_context().add_class("active");
        grid_button.connect_clicked(clone!(@weak browser, @weak list_button => move |button| {
            button.style_context().add_class("active");
            list_button.style_context().remove_class("active");
            browser.set_view("grid");
        }));
        list_button.connect_clicked(clone!(@weak browser, @weak grid_button => move |button| {
            button.style_context().add_class("active");
            grid_button.style_context().remove_class("active");
            browser.set_view("list");
        }));
        for (file, button) in &self.places {
            button.connect_clicked(clone!(@weak browser, @strong file => move |_| {
                browser.navigate(file.clone(), Navigation::Visit);
            }));
        }
        self.grid
            .connect_item_activated(clone!(@weak browser => move |_, path| {
                browser.activate(path);
            }));
        self.list
            .connect_row_activated(clone!(@weak browser => move |_, path, _| {
                browser.activate(path);
            }));
        self.grid.connect_selection_changed(
            clone!(@weak browser => move |_| browser.selection_status()),
        );
        self.list
            .selection()
            .connect_changed(clone!(@weak browser => move |_| browser.selection_status()));

        let menu = files_menu();
        let background = files_menu();
        background
            .style_context()
            .add_class("files-background-menu");
        let create_menu = files_menu();
        create_menu.style_context().add_class("files-create-menu");
        let create = menu_row(&background, "Создать", "", "");
        create.set_submenu(Some(&create_menu));
        for (kind, title, icon) in [
            (Kind::Folder, "Создать папку", "folder-new-symbolic"),
            (Kind::Document, "Создать документ", "document-new-symbolic"),
            (Kind::File, "Создать файл", "text-x-generic-symbolic"),
        ] {
            menu_row(&create_menu, title, icon, "").connect_activate(
                clone!(@weak browser => move |_| browser.create_inline(kind, browser.create_origin.take())));
        }
        let background_paste = menu_row(&background, "Вставить", "edit-paste-symbolic", "");
        background_paste.connect_activate(clone!(@weak browser => move |_| browser.paste()));
        background.append(&gtk::SeparatorMenuItem::new());
        let background_favorite = menu_row(
            &background,
            "Добавить папку в избранное",
            "starred-symbolic",
            "",
        );
        background_favorite.connect_activate(clone!(@weak browser => move |_| {
            if let Some(app) = browser.window.application() {
                let current = browser.current();
                file_actions::run(&app, Some(browser.window.upcast_ref()), current.clone(),
                    vec![current], file_actions::Action::Favorite);
            }
        }));
        let background_terminal = menu_row(
            &background,
            "Открыть в терминале",
            "utilities-terminal-symbolic",
            "",
        );
        background_terminal.connect_activate(
            clone!(@weak browser => move |_| browser.terminal(browser.current(), None)),
        );
        menu_row(&background, "Обновить", "view-refresh-symbolic", "")
            .connect_activate(clone!(@weak browser => move |_| browser.reload()));
        let hidden = gtk::CheckMenuItem::with_label("Показать скрытые файлы");
        background.append(&hidden);
        hidden.connect_toggled(clone!(@weak browser => move |item| {
            browser.hidden.set(item.is_active());
            browser.populate();
        }));

        let open = menu_row(&menu, "Открыть", "document-open-symbolic", "");
        open.connect_activate(clone!(@weak browser => move |_| {
            if let [path] = browser.selected_paths().as_slice() {
                browser.activate(path);
            }
        }));
        let with = action_row(
            &menu,
            browser,
            "Открыть с помощью…",
            "application-x-executable-symbolic",
            file_actions::Action::OpenWith,
            "",
        );
        let terminal = menu_row(
            &menu,
            "Открыть в терминале",
            "utilities-terminal-symbolic",
            "",
        );
        terminal.connect_activate(clone!(@weak browser => move |_| {
            if let [path] = browser.selected_paths().as_slice()
                && let Some((file, _, folder)) = browser.entry_at(path)
            {
                if folder {
                    browser.terminal(file, None);
                } else if let Some(path) = file.path() {
                    use std::os::unix::fs::PermissionsExt;
                    let executable = path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
                    if executable {
                        browser.terminal(file.parent().unwrap_or_else(|| browser.current()), Some(path));
                    } else {
                        browser.terminal(browser.current(), None);
                    }
                }
            }
        }));
        menu.append(&gtk::SeparatorMenuItem::new());
        let cut = menu_row(&menu, "Вырезать", "edit-cut-symbolic", "Ctrl+X");
        cut.connect_activate(clone!(@weak browser => move |_| browser.copy_selection(true)));
        let copy = menu_row(&menu, "Копировать", "edit-copy-symbolic", "Ctrl+C");
        copy.connect_activate(clone!(@weak browser => move |_| browser.copy_selection(false)));
        let paste = menu_row(&menu, "Вставить", "edit-paste-symbolic", "Ctrl+V");
        paste.connect_activate(clone!(@weak browser => move |_| browser.paste()));
        let rename = menu_row(&menu, "Переименовать", "document-edit-symbolic", "F2");
        rename.connect_activate(clone!(@weak browser => move |_| browser.prompt_name(true)));
        menu.append(&gtk::SeparatorMenuItem::new());
        let move_item = action_row(
            &menu,
            browser,
            "Переместить в папку…",
            "folder-symbolic",
            file_actions::Action::Move,
            "",
        );
        let archive = action_row(
            &menu,
            browser,
            "Создать архив",
            "package-x-generic-symbolic",
            file_actions::Action::Archive,
            "",
        );
        let send = action_row(
            &menu,
            browser,
            "Отправить…",
            "mail-send-symbolic",
            file_actions::Action::Send,
            "",
        );
        menu.append(&gtk::SeparatorMenuItem::new());
        let favorite = action_row(
            &menu,
            browser,
            "В избранное",
            "starred-symbolic",
            file_actions::Action::Favorite,
            "",
        );
        menu.append(&gtk::SeparatorMenuItem::new());
        let trash = menu_row(
            &menu,
            "Переместить в корзину",
            "user-trash-symbolic",
            "Delete",
        );
        trash.connect_activate(clone!(@weak browser => move |_| browser.trash_selected()));
        let permanent = menu_row(&menu, "Удалить безвозвратно", "edit-delete-symbolic", "");
        permanent.show_all();
        permanent.hide();
        permanent.set_no_show_all(true);
        permanent.connect_activate(clone!(@weak browser => move |_| browser.delete_from_trash()));
        action_row(
            &menu,
            browser,
            "Свойства",
            "document-properties-symbolic",
            file_actions::Action::Properties,
            "Alt+Enter",
        );

        menu.show_all();
        menu.hide();
        background.show_all();
        background.hide();
        menu.connect_show(clone!(@weak browser, @weak open, @weak with, @weak terminal, @weak cut, @weak copy, @weak paste, @weak rename, @weak move_item, @weak archive, @weak send, @weak favorite, @weak trash, @weak permanent => move |_| {
            let paths = browser.selected_paths();
            let editable = browser.editable();
            let in_trash = browser.current().uri_scheme().as_deref() == Some("trash");
            permanent.set_visible(in_trash);
            permanent.set_sensitive(in_trash && !paths.is_empty());
            trash.set_visible(!in_trash);
            let local = browser.current().path().is_some();
            open.set_sensitive(paths.len() == 1 && editable);
            with.set_sensitive(paths.len() == 1 && editable && paths.first().and_then(|path| browser.entry_at(path)).is_some_and(|(_, _, folder)| !folder));
            terminal.set_sensitive(local);
            for item in [&cut, &copy, &move_item, &favorite, &trash] {
                item.set_sensitive(editable);
            }
            archive.set_sensitive(local);
            send.set_sensitive(local);
            rename.set_sensitive(editable && paths.len() == 1);
            browser.update_paste_item(&paste);
        }));
        background.connect_show(clone!(@weak browser, @weak create, @weak background_terminal, @weak background_paste, @weak background_favorite => move |_| {
            create.set_sensitive(browser.editable());
            background_favorite.set_sensitive(browser.editable());
            background_terminal.set_sensitive(browser.current().path().is_some());
            browser.update_paste_item(&background_paste);
        }));
        self.grid.connect_button_press_event(
            clone!(@weak browser, @strong menu, @strong background => @default-return glib::Propagation::Proceed, move |grid, event| {
                if event.button() != 3 {
                    return glib::Propagation::Proceed;
                }
                let (x, y) = event.position();
                let path = grid.path_at_pos(x as i32, y as i32);
                let (bin_x, bin_y) = grid.convert_widget_to_bin_window_coords(0, 0);
                browser.create_origin.set(grid.translate_coordinates(
                    &browser.view_overlay, x as i32 - bin_x, y as i32 - bin_y,
                ));
                let popup = if path.is_some() { &menu } else { &background };
                if !path.as_ref().is_some_and(|path| grid.path_is_selected(path)) {
                    grid.unselect_all();
                    if let Some(path) = path {
                        grid.select_path(&path);
                    }
                }
                grid.grab_focus();
                popup.popup_at_pointer(Some(event));
                glib::Propagation::Stop
            }),
        );
        self.list.connect_button_press_event(
            clone!(@weak browser, @strong menu, @strong background => @default-return glib::Propagation::Proceed, move |list, event| {
                if event.button() != 3 {
                    return glib::Propagation::Proceed;
                }
                let (x, y) = event.position();
                let selection = list.selection();
                let path = list.path_at_pos(x as i32, y as i32).and_then(|(path, ..)| path);
                let (x, y) = list.convert_bin_window_to_widget_coords(x as i32, y as i32);
                browser.create_origin.set(list.translate_coordinates(&browser.view_overlay, x, y));
                let popup = if path.is_some() { &menu } else { &background };
                if !path.as_ref().is_some_and(|path| selection.path_is_selected(path)) {
                    selection.unselect_all();
                    if let Some(path) = path {
                        selection.select_path(&path);
                    }
                }
                list.grab_focus();
                popup.popup_at_pointer(Some(event));
                glib::Propagation::Stop
            }),
        );
        let shortcuts = uwu_gtk_shortcuts::Shortcuts::shared();
        self.window.connect_key_press_event(clone!(@weak browser, @strong menu, @strong background => @default-return glib::Propagation::Proceed, move |_, event| {
            if browser.name_edit.borrow().is_some() {
                return glib::Propagation::Proceed;
            }
            use uwu_preferences::shortcuts::Command as C;
            let command = shortcuts.command(&browser.window, event, uwu_gtk_shortcuts::Scope::Files);
            let view = browser.view_has_focus();
            match command {
                Some(C::FileInvert) if view => {
                    let paths = (0..browser.model.iter_n_children(None))
                        .map(|index| gtk::TreePath::from_indicesv(&[index]))
                        .filter(|path| if browser.views.visible_child_name().as_deref() == Some("list") { !browser.list.selection().path_is_selected(path) } else { !browser.grid.path_is_selected(path) })
                        .collect::<Vec<_>>();
                    browser.restore_selection(&paths);
                    browser.selection_status();
                }
                Some(C::FileHome) => browser.navigate(browser.home.clone(), Navigation::Visit),
                Some(C::FileNewFolder) if browser.editable() => browser.prompt_name(false),
                Some(C::FileGrid) => browser.set_view("grid"),
                Some(C::FileList) => browser.set_view("list"),
                Some(C::FileCopyPath) if view => {
                    let paths = browser.file_selection().iter().map(|file| file.path().map_or_else(|| file.uri().to_string(), |p| p.display().to_string())).collect::<Vec<_>>();
                    if !paths.is_empty() { gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD).set_text(&paths.join("\n")); }
                }
                Some(C::Location) => { browser.address.grab_focus(); browser.address.select_region(0, -1); }
                Some(C::Search) => { browser.search.grab_focus(); }
                Some(C::ToggleHidden) => hidden.set_active(!hidden.is_active()),
                Some(C::Back) => browser.step(-1), Some(C::Forward) => browser.step(1), Some(C::Up) => browser.up.clicked(),
                Some(C::Reload) => browser.reload(),
                Some(C::ContextMenu) if view => {
                    browser.create_origin.set(None);
                    let popup = if browser.selected_paths().is_empty() { &background } else { &menu };
                    popup.popup_at_widget(&browser.views, gdk::Gravity::NorthWest, gdk::Gravity::NorthWest, Some(event));
                }
                Some(C::Rename) if view => browser.prompt_name(true),
                Some(C::Trash) if view => browser.trash_selected(),
                Some(C::Properties) if view => browser.file_action(file_actions::Action::Properties),
                Some(C::Copy | C::Cut) if view && browser.editable() => browser.copy_selection(command == Some(C::Cut)),
                Some(C::Paste) if view && browser.editable() => browser.paste(),
                Some(C::SelectAll) if !browser.text_input_active() => browser.select_all_files(),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        }));
    }

    fn watch_removable(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        *self.volume_watch.borrow_mut() =
            Some(glib::MainContext::default().spawn_local(async move {
                let result = uwu_volumes::watch(|volumes| {
                    let Some(browser) = weak.upgrade() else {
                        return false;
                    };
                    let current = browser.current().path();
                    let previous = browser.volumes.replace(volumes);
                    // If the current mount disappeared (including physical removal),
                    // leave the stale mount path instead of showing an empty directory.
                    if current.as_ref().is_some_and(|path| {
                        previous.iter().any(|old| {
                            old.root.as_ref().is_some_and(|root| path.starts_with(root))
                                && !browser
                                    .volumes
                                    .borrow()
                                    .iter()
                                    .any(|new| new.key == old.key && new.root == old.root)
                        })
                    }) {
                        browser.leave_removable();
                    }
                    browser.rebuild_removable();
                    true
                })
                .await;
                if let Err(error) = result {
                    eprintln!("Files removable media: {error}");
                }
            }));
    }

    fn leave_removable(self: &Rc<Self>) {
        self.monitor.take();
        self.navigate(self.home.clone(), Navigation::Visit);
    }

    fn update_volume_highlight(&self, file: &gio::File) {
        let path = file.path();
        for (root, button) in self.volume_buttons.borrow().iter() {
            if root
                .as_ref()
                .zip(path.as_ref())
                .is_some_and(|(root, path)| path.starts_with(root))
            {
                button.style_context().add_class("active");
            } else {
                button.style_context().remove_class("active");
            }
        }
    }

    fn rebuild_removable(self: &Rc<Self>) {
        for child in self.removable.children() {
            self.removable.remove(&child);
        }
        self.volume_buttons.borrow_mut().clear();
        for volume in self.volumes.borrow().iter() {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            let button = gtk::Button::new();
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let image = gtk::Image::from_pixbuf(
                load_icon(
                    self.icon_directory.borrow().as_deref(),
                    &Icon::Theme("drive-removable-media"),
                    self.sidebar_icon_size,
                )
                .as_ref(),
            );
            content.pack_start(&image, false, false, 0);
            let title = label(&volume.name);
            title.set_ellipsize(gtk::pango::EllipsizeMode::End);
            title.set_max_width_chars(17);
            content.pack_start(&title, true, true, 0);
            button.add(&content);
            let tooltip = volume.root.as_ref().map_or_else(
                || format!("{} · Подключить и открыть", volume.name),
                |root| format!("{} · {}", volume.name, root.display()),
            );
            button.set_tooltip_text(Some(&tooltip));
            self.connect_sidebar_hint(&button);
            let eject = gtk::Button::with_label("⏏");
            eject.set_tooltip_text(Some("Безопасно извлечь носитель"));
            if let Some(accessible) = eject.accessible() {
                accessible.set_name("Безопасно извлечь носитель");
            }
            let busy = self.volume_busy.borrow().contains(&volume.key.drive);
            button.set_sensitive(!busy);
            eject.set_sensitive(!busy);
            let key = volume.key.clone();
            button.connect_clicked(clone!(@weak self as browser, @strong key => move |_| {
                browser.volume_action(key.clone(), false);
            }));
            eject.connect_clicked(clone!(@weak self as browser, @strong key => move |_| {
                browser.volume_action(key.clone(), true);
            }));
            button.connect_button_press_event(clone!(@weak self as browser, @strong key => @default-return glib::Propagation::Proceed, move |_, event| {
                if event.button() != 3 { return glib::Propagation::Proceed; }
                let menu = files_menu();
                let item = menu_row(&menu, "Безопасно извлечь носитель", "media-eject-symbolic", "");
                item.connect_activate(clone!(@weak browser, @strong key => move |_| browser.volume_action(key.clone(), true)));
                menu.show_all();
                menu.popup_at_pointer(Some(event));
                glib::Propagation::Stop
            }));
            row.pack_start(&button, true, true, 0);
            row.pack_end(&eject, false, false, 0);
            self.removable.add(&row);
            self.volume_buttons
                .borrow_mut()
                .push((volume.root.clone(), button));
        }
        self.removable.show_all();
        self.update_sidebar_mode();
        self.update_volume_highlight(&self.current());
    }

    fn volume_action(self: &Rc<Self>, key: uwu_volumes::Key, eject: bool) {
        if !self.volume_busy.borrow_mut().insert(key.drive.clone()) {
            return;
        }
        if eject
            && self.current().path().is_some_and(|path| {
                self.volumes.borrow().iter().any(|volume| {
                    volume.key.drive == key.drive
                        && volume
                            .root
                            .as_ref()
                            .is_some_and(|root| path.starts_with(root))
                })
            })
        {
            self.leave_removable();
        }
        self.rebuild_removable();
        let Some(app) = self.window.application() else {
            self.volume_busy.borrow_mut().remove(&key.drive);
            return;
        };
        let hold = app.hold();
        let weak = Rc::downgrade(self);
        glib::MainContext::default().spawn_local(async move {
            let _hold = hold;
            if eject {
                let result = uwu_volumes::eject(&key).await;
                if let Some(browser) = weak.upgrade() {
                    browser.volume_busy.borrow_mut().remove(&key.drive);
                    browser.rebuild_removable();
                    match result {
                        Ok(removal) => present_volume_message(
                            &app,
                            Some(browser.window.upcast_ref()),
                            removal.message(),
                        ),
                        Err(error) => show_error(
                            &browser.window,
                            "Не удалось безопасно извлечь носитель",
                            &error,
                        ),
                    }
                } else {
                    match result {
                        Ok(removal) => present_volume_message(&app, None, removal.message()),
                        Err(error) => present_error(
                            &app,
                            None,
                            "Не удалось безопасно извлечь носитель",
                            &error,
                        ),
                    }
                }
            } else {
                let result = uwu_volumes::open(&key).await;
                if let Some(browser) = weak.upgrade() {
                    browser.volume_busy.borrow_mut().remove(&key.drive);
                    browser.rebuild_removable();
                    match result {
                        Ok(root) => browser.navigate(gio::File::for_path(root), Navigation::Visit),
                        Err(error) => {
                            show_error(&browser.window, "Не удалось открыть носитель", &error)
                        }
                    }
                }
            }
        });
    }

    fn update_bookmarks(self: &Rc<Self>) {
        let contents = std::fs::read_to_string(file_actions::bookmarks()).unwrap_or_default();
        self.favorite_buttons.borrow_mut().clear();
        for child in self.bookmarks.children() {
            self.bookmarks.remove(&child);
        }
        for line in contents.lines() {
            let (uri, title) = line.split_once(' ').unwrap_or((line, ""));
            if glib::uri_parse_scheme(uri).is_none() {
                continue;
            }
            let file = gio::File::for_uri(uri);
            if self.places.iter().any(|(place, _)| place.equal(&file)) {
                continue;
            }
            let default = self
                .default_favorites
                .iter()
                .find(|(candidate, _, _)| candidate.equal(&file));
            let name = if title.is_empty() {
                default
                    .map(|(_, title, _)| (*title).to_owned())
                    .unwrap_or_else(|| {
                        file.basename().map_or_else(
                            || uri.to_owned(),
                            |path| path.to_string_lossy().into_owned(),
                        )
                    })
            } else {
                title.to_owned()
            };
            let button = gtk::Button::new();
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let icon = default.map_or("starred-symbolic", |(_, _, icon)| *icon);
            let image = gtk::Image::from_pixbuf(
                load_icon(
                    self.icon_directory.borrow().as_deref(),
                    &Icon::Theme(icon),
                    self.sidebar_icon_size,
                )
                .as_ref(),
            );
            row.pack_start(&image, false, false, 0);
            let title = label(&name);
            title.set_ellipsize(gtk::pango::EllipsizeMode::End);
            row.pack_start(&title, true, true, 0);
            button.add(&row);
            button.set_tooltip_text(Some(&name));
            self.connect_sidebar_hint(&button);
            button.connect_button_press_event(clone!(@weak self as browser, @strong file => @default-return glib::Propagation::Proceed, move |_, event| {
                if event.button() != 3 { return glib::Propagation::Proceed; }
                let menu = files_menu();
                let remove = menu_row(&menu, "Убрать из избранного", "list-remove-symbolic", "");
                remove.connect_activate(clone!(@weak browser, @strong file => move |_| {
                    let weak = Rc::downgrade(&browser);
                    let file = file.clone();
                    glib::MainContext::default().spawn_local(async move {
                        let result = gio::spawn_blocking(move || file_actions::remove_favorite(&file)).await;
                        if let Some(browser) = weak.upgrade() {
                            match result {
                                Ok(Ok(())) => browser.update_bookmarks(),
                                Ok(Err(error)) => show_error(&browser.window, "Не удалось удалить из избранного", &error),
                                Err(_) => browser.name_error("Не удалось удалить из избранного"),
                            }
                        }
                    });
                }));
                menu.show_all();
                menu.popup_at_pointer(Some(event));
                glib::Propagation::Stop
            }));
            if file.equal(&self.current()) {
                button.style_context().add_class("active");
            }
            self.favorite_buttons
                .borrow_mut()
                .push((file.clone(), button.clone()));
            // Internal favorite drags have their own MIME type: never interpret
            // them as file moves, including when a favorite points at a folder.
            const BOOKMARK_MIME: &str = "application/x-uwu-bookmark";
            const BOOKMARK_TARGET: u32 = 1;
            let source =
                gtk::TargetEntry::new(BOOKMARK_MIME, gtk::TargetFlags::SAME_APP, BOOKMARK_TARGET);
            let targets = [
                source.clone(),
                gtk::TargetEntry::new(file_actions::URI_LIST, gtk::TargetFlags::empty(), 0),
            ];
            let source_uri = uri.to_owned();
            button.drag_source_set(
                gdk::ModifierType::BUTTON1_MASK,
                &[source],
                gdk::DragAction::MOVE,
            );
            button.connect_drag_data_get(clone!(@strong source_uri => move |_, _, data, info, _| {
                if info == BOOKMARK_TARGET {
                    data.set(&gdk::Atom::intern(BOOKMARK_MIME), 8, source_uri.as_bytes());
                }
            }));
            button.connect_drag_begin(clone!(@weak self as browser => move |_, _| {
                browser.sidebar_hint.hide();
            }));
            button.drag_dest_set(gtk::DestDefaults::MOTION, &targets, gdk::DragAction::MOVE);
            button.connect_drag_motion(|button, context, _, y, _| {
                let reorder = button
                    .drag_dest_find_target(context, None)
                    .is_some_and(|target| target == gdk::Atom::intern(BOOKMARK_MIME));
                let style = button.style_context();
                let after = y >= button.allocation().height() / 2;
                if reorder && !after {
                    style.add_class("bookmark-before");
                } else {
                    style.remove_class("bookmark-before");
                }
                if reorder && after {
                    style.add_class("bookmark-after");
                } else {
                    style.remove_class("bookmark-after");
                }
                // GTK's default handler negotiates the action.
                false
            });
            button.connect_drag_leave(|button, _, _| {
                button.style_context().remove_class("bookmark-before");
                button.style_context().remove_class("bookmark-after");
            });
            connect_uri_drop(&button);
            let target_uri = uri.to_owned();
            button.connect_drag_data_received(clone!(@weak self as browser, @strong file, @strong target_uri => move |button, context, _, y, data, info, time| {
                button.style_context().remove_class("bookmark-before");
                button.style_context().remove_class("bookmark-after");
                if info == BOOKMARK_TARGET {
                    let bytes = data.data();
                    let Ok(from) = std::str::from_utf8(&bytes) else {
                        context.drag_finish(false, false, time);
                        return;
                    };
                    let from = from.to_owned();
                    let to = target_uri.clone();
                    let after = y >= button.allocation().height() / 2;
                    let weak = Rc::downgrade(&browser);
                    let context = context.clone();
                    glib::MainContext::default().spawn_local(async move {
                        let result = gio::spawn_blocking(move || file_actions::reorder_favorite(&from, &to, after)).await;
                        context.drag_finish(matches!(&result, Ok(Ok(()))), false, time);
                        if let Some(browser) = weak.upgrade() {
                            match result {
                                Ok(Ok(())) => browser.update_bookmarks(),
                                Ok(Err(error)) => show_error(&browser.window, "Не удалось изменить порядок избранного", &error),
                                Err(_) => browser.name_error("Не удалось изменить порядок избранного"),
                            }
                        }
                    });
                    return;
                }
                let files: Vec<_> = data.uris().iter().map(|uri| gio::File::for_uri(uri.as_str())).collect();
                let file = file.clone();
                let context = context.clone();
                let weak = Rc::downgrade(&browser);
                glib::MainContext::default().spawn_local(async move {
                    let info = file.query_info_future("standard::type", gio::FileQueryInfoFlags::NONE, glib::Priority::DEFAULT).await;
                    if let Some(browser) = weak.upgrade()
                        && !files.is_empty()
                        && info.is_ok_and(|info| info.file_type() == gio::FileType::Directory)
                        && let Some(app) = browser.window.application() {
                        file_actions::transfer_worker(&app, Some(browser.window.upcast_ref()), file, files, true,
                            move |success| context.drag_finish(success, false, time));
                    } else { context.drag_finish(false, false, time); }
                });
            }));
            button.connect_clicked(clone!(@weak self as browser => move |_| {
                let file = file.clone();
                let browser = Rc::downgrade(&browser);
                glib::MainContext::default().spawn_local(async move {
                    let info = file.query_info_future("standard::type", gio::FileQueryInfoFlags::NONE, glib::Priority::DEFAULT).await;
                    if let Some(browser) = browser.upgrade() {
                        match info {
                            Ok(info) if info.file_type() == gio::FileType::Directory => browser.navigate(file, Navigation::Visit),
                            Ok(_) => browser.open_file(file),
                            Err(problem) => show_error(&browser.window, "Не удалось открыть избранное", &problem),
                        }
                    }
                });
            }));
            self.bookmarks.add(&button);
        }
        self.bookmarks.show_all();
        self.update_sidebar_mode();
    }

    fn editable(&self) -> bool {
        !matches!(
            self.current().uri_scheme().as_deref(),
            Some("trash" | "computer" | "recent")
        )
    }

    fn view_has_focus(&self) -> bool {
        self.grid.has_focus() || self.list.has_focus()
    }

    fn text_input_active(&self) -> bool {
        self.address.has_focus()
            || self.search.has_focus()
            || self.name_edit.borrow().is_some()
            || self.create_editor.borrow().is_some()
    }

    fn select_all_files(&self) {
        // Both views are children of a GtkStack and may have visible=true.
        // Select the actual displayed model, not the widget's visible flag.
        self.restoring_selection.set(true);
        if self.views.visible_child_name().as_deref() == Some("list") {
            self.list.grab_focus();
            self.list.selection().select_all();
        } else {
            self.grid.grab_focus();
            self.grid.select_all();
        }
        self.restoring_selection.set(false);
        self.selection_status();
    }

    fn file_selection(&self) -> Vec<gio::File> {
        self.selected_paths()
            .iter()
            .filter_map(|path| self.entry_at(path).map(|(file, _, _)| file))
            .collect()
    }

    fn file_action(&self, action: file_actions::Action) {
        if let Some(app) = self.window.application() {
            file_actions::run(
                &app,
                Some(self.window.upcast_ref()),
                self.current(),
                self.file_selection(),
                action,
            );
        }
    }

    fn terminal(&self, directory: gio::File, executable: Option<PathBuf>) {
        let Some(path) = directory.path() else { return };
        let sibling = std::env::current_exe()
            .ok()
            .map(|path| path.with_file_name("uwu-terminal"));
        let program = sibling
            .as_deref()
            .filter(|path| path.is_file())
            .unwrap_or_else(|| Path::new("uwu-terminal"));
        let result = gio::SubprocessLauncher::new(gio::SubprocessFlags::NONE);
        result.set_cwd(&path);
        let mut args = vec![
            program.as_os_str(),
            std::ffi::OsStr::new("--working-directory"),
            path.as_os_str(),
        ];
        if let Some(executable) = &executable {
            args.extend([std::ffi::OsStr::new("--execute"), executable.as_os_str()]);
        }
        if let Err(problem) = result.spawn(&args) {
            show_error(&self.window, "Не удалось открыть терминал", &problem);
        }
    }

    fn copy_selection(&self, cut: bool) {
        let files = self.file_selection();
        if files.is_empty() {
            return;
        }
        let payload = match file_actions::clipboard_payload(&files, cut) {
            Ok(data) => data,
            Err(error) => {
                show_error(&self.window, "Не удалось скопировать список файлов", &error);
                return;
            }
        };
        let clipboard = gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD);
        clipboard.set_with_data(
            &[
                gtk::TargetEntry::new(file_actions::COPIED_FILES, gtk::TargetFlags::empty(), 0),
                gtk::TargetEntry::new(file_actions::URI_LIST, gtk::TargetFlags::empty(), 1),
            ],
            move |_, data, info| {
                let mime = if info == 0 {
                    file_actions::COPIED_FILES
                } else {
                    file_actions::URI_LIST
                };
                data.set(&gdk::Atom::intern(mime), 8, payload.bytes(mime));
            },
        );
    }

    fn update_paste_item(&self, item: &gtk::MenuItem) {
        item.set_sensitive(false);
        if self.editable() {
            let item = item.downgrade();
            gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).request_contents(
                &gdk::Atom::intern("TARGETS"),
                move |_, data| {
                    let targets = data.targets();
                    let allowed = targets.is_some_and(|targets| {
                        targets.iter().any(|target| {
                            let name = target.name();
                            matches!(
                                name.as_str(),
                                file_actions::COPIED_FILES | file_actions::URI_LIST
                            )
                        })
                    });
                    if let Some(item) = item.upgrade() {
                        item.set_sensitive(allowed);
                    }
                },
            );
        }
    }

    fn paste(&self) {
        if !self.editable() {
            return;
        }
        let window = self.window.downgrade();
        let selected = self.selected_paths();
        let directory = if let [path] = selected.as_slice()
            && let Some((folder, _, true)) = self.entry_at(path)
        {
            folder
        } else {
            self.current()
        };
        gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).request_contents(
            &gdk::Atom::intern("TARGETS"),
            move |clipboard, data| {
                let Some(targets) = data.targets() else {
                    return;
                };
                let Some(mime) = [file_actions::COPIED_FILES, file_actions::URI_LIST]
                    .into_iter()
                    .find(|mime| targets.iter().any(|target| target.name().as_str() == *mime))
                else {
                    return;
                };
                clipboard.request_contents(&gdk::Atom::intern(mime), move |_, data| {
                    if data.length() <= 0 {
                        return;
                    }
                    if let Some(window) = window.upgrade()
                        && let Some(app) = window.application()
                    {
                        if data.length() as usize > file_actions::MAX_CLIPBOARD_BYTES {
                            present_error(
                                &app,
                                Some(window.upcast_ref()),
                                "Не удалось получить файлы",
                                &glib::Error::new(
                                    gio::IOErrorEnum::Failed,
                                    "Слишком большой список файлов",
                                ),
                            );
                            return;
                        }
                        match file_actions::read_payload(
                            &data.data(),
                            mime == file_actions::COPIED_FILES,
                        ) {
                            Ok((files, cut)) => file_actions::paste(
                                &app,
                                Some(window.upcast_ref()),
                                directory,
                                files,
                                cut,
                            ),
                            Err(problem) => present_error(
                                &app,
                                Some(window.upcast_ref()),
                                "Не удалось получить файлы",
                                &problem,
                            ),
                        }
                    }
                });
            },
        );
    }

    fn current(&self) -> gio::File {
        self.history.borrow().current().clone()
    }

    fn step(self: &Rc<Self>, offset: isize) {
        let target = self.history.borrow().step(offset);
        if let Some((file, navigation)) = target {
            self.navigate(file, navigation);
        }
    }

    fn reload(self: &Rc<Self>) {
        self.navigate(self.current(), Navigation::Reload);
    }

    fn navigate(self: &Rc<Self>, file: gio::File, navigation: Navigation) {
        let request = self.history.borrow_mut().begin(navigation);
        if let Some(job) = self.loading.borrow_mut().take() {
            job.abort();
        }
        if let Some(refresh) = self.refresh.borrow_mut().take() {
            refresh.remove();
        }
        // Keep watching the displayed directory until the new read succeeds.
        // Aborting this future also drops its tentative watch.
        let watch = self.watch_directory(&file);
        let before = watch.as_ref().map(|watch| watch.changes.get());
        self.status.set_text("Чтение папки…");
        let browser = Rc::downgrade(self);
        *self.loading.borrow_mut() = Some(glib::MainContext::default().spawn_local(async move {
            let result = read_directory(&file).await;
            let Some(browser) = browser.upgrade() else {
                return;
            };
            let accepted = browser.history.borrow_mut().finish(request, &file, result);
            let Some(accepted) = accepted else { return };
            browser.loading.borrow_mut().take();
            // An aborted read never consumes pending changes. After an error
            // retry only for a newer event, avoiding a loop on unreadable paths.
            if let Some(watch) = &watch
                && Some(watch.changes.get()) == before
            {
                watch.changes.set(0);
            }
            match accepted {
                Ok((view, entries)) => {
                    browser.monitor.replace(watch);
                    browser.show_directory(file, view, entries);
                }
                Err(error) => {
                    browser
                        .status
                        .set_text(&format!("Не удалось открыть папку: {error}"));
                    if browser.address.text().is_empty() && !file.equal(&browser.home) {
                        let dialog = gtk::MessageDialog::new(
                            Some(&browser.window),
                            gtk::DialogFlags::DESTROY_WITH_PARENT,
                            gtk::MessageType::Error,
                            gtk::ButtonsType::Close,
                            &format!("Не удалось открыть {}\n{error}", file.parse_name()),
                        );
                        style_dialog(dialog.upcast_ref(), "Не удалось открыть папку");
                        dialog.connect_response(|dialog, _| dialog.close());
                        dialog.show();
                        browser.navigate(browser.home.clone(), Navigation::Visit);
                    }
                }
            }
            browser.schedule_refresh();
        }));
    }

    fn show_directory(self: &Rc<Self>, file: gio::File, view: View, entries: Vec<Entry>) {
        let View {
            same,
            back,
            forward,
            request,
        } = view;
        self.back.set_sensitive(back);
        self.forward.set_sensitive(forward);
        self.up.set_sensitive(file.parent().is_some());
        let in_trash = file.uri_scheme().as_deref() == Some("trash");
        self.create.set_visible(!in_trash);
        self.create.set_sensitive(!in_trash);
        self.empty_trash
            .set_visible(file.equal(&crate::trash::root()));
        self.empty_trash.set_sensitive(!entries.is_empty());
        self.free_space.set_text("");
        let browser = Rc::downgrade(self);
        let location = file.clone();
        glib::MainContext::default().spawn_local(async move {
            let Ok(info) = location
                .query_filesystem_info_future("filesystem::free", glib::Priority::DEFAULT)
                .await
            else {
                return;
            };
            if info.has_attribute("filesystem::free")
                && let Some(browser) = browser.upgrade()
                && browser.history.borrow().displays(request)
            {
                let free = glib::format_size(info.attribute_uint64("filesystem::free"));
                browser.free_space.set_text(&format!("Свободно {free}"));
            }
        });
        let title = if file.equal(&self.home) {
            "Домашняя папка".into()
        } else if file.uri_scheme().as_deref() == Some("trash") && file.parent().is_none() {
            "Корзина".into()
        } else {
            file.basename()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| file.parse_name().into())
        };
        if file.equal(&self.home) && !self.address.has_focus() {
            self.address.set_text(&title);
        } else {
            self.address.set_text(&file.parse_name());
        }
        self.heading.set_text(&title);
        self.window.set_title(&format!("Лапка · {title}"));
        let favorites = self.favorite_buttons.borrow();
        for (place, button) in self.places.iter().chain(favorites.iter()) {
            if place.equal(&file) {
                button.style_context().add_class("active");
            } else {
                button.style_context().remove_class("active");
            }
        }
        self.update_volume_highlight(&file);
        if !same {
            self.search.set_text("");
        }
        let initial = self
            .initial_selection
            .borrow_mut()
            .take()
            .filter(|(target, _)| target.equal(&file));
        let selection = initial.map_or_else(
            || {
                if same {
                    self.selected_files()
                } else {
                    HashSet::new()
                }
            },
            |(_, files)| files,
        );
        self.thumbnails.cancel();
        self.thumb_cache.borrow_mut().clear();
        self.thumb_rows.borrow_mut().clear();
        self.entries.replace(entries);
        self.populate_with_selection(selection);
    }

    fn watch_directory(self: &Rc<Self>, file: &gio::File) -> Option<Rc<DirectoryWatch>> {
        if self.current().equal(file)
            && let Some(watch) = self.monitor.borrow().as_ref()
        {
            return Some(watch.clone());
        }
        let monitor = file
            .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
            .ok()?;
        let watch = Rc::new(DirectoryWatch {
            monitor,
            changes: Cell::new(0),
        });
        let weak = Rc::downgrade(&watch);
        let browser = Rc::downgrade(self);
        watch.monitor.connect_changed(move |_, _, _, _| {
            let Some(watch) = weak.upgrade() else { return };
            watch.changes.set(watch.changes.get().saturating_add(1));
            if let Some(browser) = browser.upgrade() {
                browser.schedule_refresh();
            }
        });
        Some(watch)
    }

    fn refresh_needed(&self) -> bool {
        self.loading.borrow().is_none()
            && self.name_edit.borrow().is_none()
            && !self.name_operation.get()
            && self
                .monitor
                .borrow()
                .as_ref()
                .is_some_and(|watch| watch.changes.get() != 0)
    }

    fn schedule_refresh(self: &Rc<Self>) {
        if !self.refresh_needed() {
            return;
        }
        if let Some(previous) = self.refresh.take() {
            previous.remove();
        }
        let weak = Rc::downgrade(self);
        let timer =
            glib::timeout_add_local_once(std::time::Duration::from_millis(150), move || {
                if let Some(browser) = weak.upgrade() {
                    browser.refresh.take();
                    if browser.refresh_needed() {
                        browser.reload();
                    }
                }
            });
        self.refresh.replace(Some(timer));
    }

    fn populate(self: &Rc<Self>) {
        self.populate_with_selection(self.selected_files());
    }

    fn update_matches(&self) -> bool {
        let search = self.search.text().to_lowercase();
        let entries = self.entries.borrow();
        let mut matches = self.matches.borrow_mut();
        let mut changed = matches.len() != entries.len();
        matches.resize(entries.len(), false);
        let (mut folders, mut files) = (0usize, 0usize);
        for (entry, visible) in entries.iter().zip(matches.iter_mut()) {
            let show = (self.hidden.get() || !entry.hidden) && entry.folded_name.contains(&search);
            changed |= *visible != show;
            *visible = show;
            if show {
                if entry.folder {
                    folders += 1;
                } else {
                    files += 1;
                }
            }
        }
        drop(matches);
        self.count.set_text(&format!(
            "{} · {}",
            quantity(folders, ["папка", "папки", "папок"]),
            quantity(files, ["файл", "файла", "файлов"]),
        ));
        changed
    }

    fn filter_search(self: &Rc<Self>) {
        if !self.update_matches() {
            return;
        }
        // Both views track surviving rows through GTK's row signals.
        self.restoring_selection.set(true);
        self.model.refilter();
        self.restoring_selection.set(false);
        self.selection_status();
        self.schedule_thumbnails();
    }

    fn populate_with_selection(
        self: &Rc<Self>,
        previous: std::collections::HashSet<glib::GString>,
    ) {
        self.restoring_selection.set(true);
        self.store.clear();
        self.thumb_rows.borrow_mut().clear();
        self.update_matches();
        let entries = self.entries.borrow();
        let mut visible: Vec<_> = entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| self.hidden.get() || !entry.hidden)
            .collect();
        let sort = self.sort.active();
        visible.sort_by(|(_, a), (_, b)| {
            b.folder.cmp(&a.folder).then_with(|| {
                let name_order = || {
                    a.folded_name
                        .cmp(&b.folded_name)
                        .then_with(|| a.name.cmp(&b.name))
                };
                match sort {
                    Some(1) => name_order().reverse(),
                    Some(2) => b.size.cmp(&a.size).then_with(name_order),
                    Some(3) => b.modified.cmp(&a.modified).then_with(name_order),
                    Some(4) => b.created.cmp(&a.created).then_with(name_order),
                    _ => name_order(),
                }
            })
        });
        let mut icons = self.icons.borrow_mut();
        let previews = self.thumb_cache.borrow();
        for (id, entry) in visible {
            let icon = icons.entry(entry.icon.clone()).or_insert_with(|| {
                load_icon(
                    self.icon_directory.borrow().as_deref(),
                    &entry.icon,
                    self.icon_size,
                )
            });
            let size = if entry.folder {
                "—".into()
            } else {
                glib::format_size(entry.size).to_string()
            };
            let details = if entry.folder {
                "Папка"
            } else {
                size.as_str()
            };
            let modified = display_timestamp(entry.modified);
            let created = display_timestamp(entry.created);
            let preview = previews.get(&(id as u32)).and_then(Option::as_ref);
            let shown = preview.or(icon.as_ref()).cloned();
            let iter = self.store.insert_with_values(
                None,
                &[
                    (ID, &(id as u32)),
                    (NAME, &entry.name),
                    (DETAILS, &details),
                    (ICON, &shown),
                    (SIZE, &size),
                    (FILE_TYPE, &entry.file_type),
                    (MODIFIED, &modified),
                    (CREATED, &created),
                ],
            );
            if preview.is_some()
                && let Some(path) = self.store.path(&iter)
                && let Some(row) = gtk::TreeRowReference::new(&self.store, &path)
            {
                self.thumb_rows.borrow_mut().insert(id as u32, row);
            }
            if !previous.is_empty()
                && previous.contains(&entry.file.uri())
                && let Some(path) = self.store.path(&iter)
                && let Some(path) = self.model.convert_child_path_to_path(&path)
            {
                self.grid.select_path(&path);
                self.list.selection().select_path(&path);
            }
        }
        drop(entries);
        self.restoring_selection.set(false);
        self.selection_status();
        self.schedule_thumbnails();
    }

    fn set_thumbnail(&self, id: u32, iter: &gtk::TreeIter, pixbuf: &Pixbuf) {
        // Cache references in the underlying store so filtered-out images
        // can still be released on eviction.
        let child = self.model.convert_iter_to_child_iter(iter);
        self.store.set_value(&child, ICON, &pixbuf.to_value());
        if let Some(path) = self.store.path(&child)
            && let Some(row) = gtk::TreeRowReference::new(&self.store, &path)
        {
            self.thumb_rows.borrow_mut().insert(id, row);
        }
    }

    fn entry_at(&self, path: &gtk::TreePath) -> Option<(gio::File, String, bool)> {
        let iter = self.model.iter(path)?;
        let id = self.model.value(&iter, ID as i32).get::<u32>().ok()?;
        self.entries
            .borrow()
            .get(id as usize)
            .map(|entry| (entry.file.clone(), entry.name.clone(), entry.folder))
    }

    fn selected_paths(&self) -> Vec<gtk::TreePath> {
        if self.views.visible_child_name().as_deref() == Some("list") {
            self.list.selection().selected_rows().0
        } else {
            self.grid.selected_items()
        }
    }

    fn selected_files(&self) -> std::collections::HashSet<glib::GString> {
        self.selected_paths()
            .iter()
            .filter_map(|path| self.entry_at(path).map(|(file, _, _)| file.uri()))
            .collect()
    }

    fn selection_status(&self) {
        if self.restoring_selection.get() {
            return;
        }
        let paths = self.selected_paths();
        let text = match paths.as_slice() {
            [] => String::new(),
            [path] => self
                .entry_at(path)
                .map_or_else(String::new, |(_, name, _)| format!("Выбрано: {name}")),
            _ => format!(
                "Выбрано: {}",
                quantity(paths.len(), ["объект", "объекта", "объектов"])
            ),
        };
        self.status.set_text(&text);
    }

    fn path_at(&self, view: &gtk::Widget, (x, y): (f64, f64)) -> Option<gtk::TreePath> {
        if view.is::<gtk::IconView>() {
            self.grid.path_at_pos(x as i32, y as i32)
        } else {
            self.list
                .path_at_pos(x as i32, y as i32)
                .and_then(|(path, ..)| path)
        }
    }

    fn restore_selection(&self, paths: &[gtk::TreePath]) {
        self.restoring_selection.set(true);
        if self.views.visible_child_name().as_deref() == Some("list") {
            let selection = self.list.selection();
            selection.unselect_all();
            for path in paths {
                selection.select_path(path);
            }
        } else {
            self.grid.unselect_all();
            for path in paths {
                self.grid.select_path(path);
            }
        }
        self.restoring_selection.set(false);
        self.selection_status();
    }

    fn set_view(self: &Rc<Self>, view: &str) {
        let paths = self.selected_paths();
        self.views.set_visible_child_name(view);
        self.restore_selection(&paths);
        self.schedule_thumbnails();
        if view == "list" {
            self.list.grab_focus();
        } else {
            self.grid.grab_focus();
        }
    }

    fn activate(self: &Rc<Self>, path: &gtk::TreePath) {
        let Some((file, _, folder)) = self.entry_at(path) else {
            return;
        };
        if folder {
            self.navigate(file, Navigation::Visit);
        } else {
            self.open_file(file);
        }
    }

    fn open_file(&self, file: gio::File) {
        let window = self.window.downgrade();
        glib::MainContext::default().spawn_local(async move {
            let result = gio::AppInfo::launch_default_for_uri_future(
                &file.uri(),
                gio::AppLaunchContext::NONE,
            )
            .await;
            if let Err(error) = result
                && let Some(window) = window.upgrade()
            {
                show_error(&window, "Не удалось открыть файл", &error);
            }
        });
    }

    fn prompt_name(self: &Rc<Self>, rename: bool) {
        if !rename {
            self.create_inline(Kind::Folder, None);
            return;
        }
        if !self.editable()
            || self.loading.borrow().is_some()
            || self.name_operation.get()
            || self.name_edit.borrow().is_some()
        {
            return;
        }
        if let [path] = self.selected_paths().as_slice()
            && let Some((file, original, _)) = self.entry_at(path)
        {
            self.start_name_edit(
                path,
                NameEdit {
                    file,
                    original,
                    kind: None,
                },
            );
        }
    }

    fn create_inline(self: &Rc<Self>, kind: Kind, origin: Option<(i32, i32)>) {
        if !self.editable()
            || self.loading.borrow().is_some()
            || self.name_edit.borrow().is_some()
            || self.name_operation.replace(true)
        {
            return;
        }
        let directory = self.current();
        let uri = directory.uri().to_string();
        let browser = Rc::downgrade(self);
        glib::MainContext::default().spawn_local(async move {
            let result = gio::spawn_blocking(move || {
                kind.reserve(&gio::File::for_uri(&uri))
                    .map(|(file, name)| (file.uri().to_string(), name))
            })
            .await
            .expect("file creation worker panicked");
            let Some(browser) = browser.upgrade() else {
                return;
            };
            browser.name_operation.set(false);
            browser.schedule_refresh();
            if !directory.equal(&browser.current()) || browser.loading.borrow().is_some() {
                return;
            }
            let (uri, original) = match result {
                Ok(result) => result,
                Err(error) => {
                    browser.name_error(names::error_message(&error));
                    return;
                }
            };
            let file = gio::File::for_uri(&uri);
            let folder = kind == Kind::Folder;
            let icon = Icon::file(&file, folder);
            let pixbuf = browser
                .icons
                .borrow_mut()
                .entry(icon.clone())
                .or_insert_with(|| {
                    load_icon(
                        browser.icon_directory.borrow().as_deref(),
                        &icon,
                        browser.icon_size,
                    )
                })
                .clone();
            if let Some(origin) = origin {
                browser.show_create_editor(
                    origin,
                    pixbuf.as_ref(),
                    NameEdit {
                        file,
                        original,
                        kind: Some(kind),
                    },
                );
                return;
            }
            let id = browser.entries.borrow().len() as u32;
            browser.entries.borrow_mut().push(Entry {
                file: file.clone(),
                name: original.clone(),
                folded_name: original.to_lowercase(),
                hidden: false,
                folder,
                size: 0,
                file_type: if folder {
                    "Папка".into()
                } else {
                    "Файл".into()
                },
                modified: None,
                created: None,
                icon,
            });
            let details = if folder { "Папка" } else { "0 Б" };
            // Keep the new row visible until inline editing has finished.
            browser.matches.borrow_mut().push(true);
            let iter = browser.store.insert_with_values(
                None,
                &[
                    (ID, &id),
                    (NAME, &original),
                    (DETAILS, &details),
                    (ICON, &pixbuf),
                    (SIZE, &if folder { "—" } else { "0 Б" }),
                    (FILE_TYPE, &if folder { "Папка" } else { "Файл" }),
                    (MODIFIED, &"—"),
                    (CREATED, &"—"),
                ],
            );
            if let Some(path) = browser.store.path(&iter)
                && let Some(path) = browser.model.convert_child_path_to_path(&path)
            {
                browser.restore_selection(std::slice::from_ref(&path));
                browser.start_name_edit(
                    &path,
                    NameEdit {
                        file,
                        original,
                        kind: Some(kind),
                    },
                );
            }
        });
    }

    fn show_create_editor(
        self: &Rc<Self>,
        (x, y): (i32, i32),
        icon: Option<&Pixbuf>,
        edit: NameEdit,
    ) {
        let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
        card.set_halign(gtk::Align::Start);
        card.set_valign(gtk::Align::Start);
        let image = gtk::Image::from_pixbuf(icon);
        image.set_halign(gtk::Align::Center);
        card.add(&image);
        let input = gtk::Entry::new();
        input.set_text(&edit.original);
        style_name_entry(&input);
        input.set_halign(gtk::Align::Center);
        card.add(&input);
        card.show_all();
        let width = card.preferred_width().1;
        let height = card.preferred_height().1;
        card.set_margin_start(
            (x - width / 2).clamp(0, (self.view_overlay.allocated_width() - width).max(0)),
        );
        card.set_margin_top(
            (y - self.icon_size / 2)
                .clamp(0, (self.view_overlay.allocated_height() - height).max(0)),
        );

        let browser = self;
        input.connect_activate(clone!(@weak browser => move |input| {
            browser.finish_name_edit(Some(input.text().into()));
        }));
        input.connect_focus_out_event(
            clone!(@weak browser => @default-return glib::Propagation::Proceed, move |input, _| {
                browser.finish_name_edit(Some(input.text().into()));
                glib::Propagation::Proceed
            }),
        );
        input.connect_key_press_event(
            clone!(@weak browser => @default-return glib::Propagation::Proceed, move |_, event| {
                if event.keyval() == gdk::keys::constants::Escape {
                    browser.finish_name_edit(None);
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            }),
        );
        self.name_edit.replace(Some(edit));
        self.create_editor.replace(Some(card.clone()));
        self.view_overlay.add_overlay(&card);
        input.grab_focus();
        input.select_region(0, -1);
    }

    fn start_name_edit(&self, path: &gtk::TreePath, edit: NameEdit) {
        self.name_edit.replace(Some(edit));
        if self.views.visible_child_name().as_deref() == Some("list") {
            self.list.grab_focus();
            self.list_name.set_editable(true);
            let column = self.list.column(0);
            self.list
                .set_cursor_on_cell(path, column.as_ref(), Some(&self.list_name), true);
            self.list_name.set_editable(false);
        } else {
            self.grid.grab_focus();
            self.grid_name.set_editable(true);
            self.grid.set_cursor(path, Some(&self.grid_name), true);
            self.grid_name.set_editable(false);
        }
    }

    fn finish_name_edit(self: &Rc<Self>, name: Option<String>) {
        let Some(edit) = self.name_edit.borrow_mut().take() else {
            return;
        };
        let card = self.create_editor.borrow_mut().take();
        if let Some(card) = card {
            self.view_overlay.remove(&card);
        }
        let Some(directory) = edit.file.parent() else {
            self.schedule_refresh();
            return;
        };
        self.name_operation.set(true);
        let browser = Rc::downgrade(self);
        glib::MainContext::default().spawn_local(async move {
            let original_uri = edit.file.uri();
            let result = if name.is_some() {
                gio::spawn_blocking(move || edit.finish(name.as_deref()))
                    .await
                    .expect("file rename worker panicked")
            } else {
                edit.finish(None)
            };
            let Some(browser) = browser.upgrade() else {
                return;
            };
            browser.name_operation.set(false);
            browser.schedule_refresh();
            if !directory.equal(&browser.current()) || browser.loading.borrow().is_some() {
                return;
            }
            let selected = match result {
                Ok(file) => file.uri(),
                Err(error) => {
                    browser.name_error(names::error_message(&error));
                    original_uri
                }
            };
            browser
                .initial_selection
                .replace(Some((directory, [selected].into())));
            browser.reload();
        });
    }

    fn name_error(&self, message: &str) {
        let popup = gtk::Popover::new(Some(&self.views));
        popup.set_position(gtk::PositionType::Bottom);
        popup.set_modal(false);
        let message = gtk::Label::new(Some(message));
        message.set_margin_start(12);
        message.set_margin_end(12);
        message.set_margin_top(8);
        message.set_margin_bottom(8);
        popup.add(&message);
        message.show();
        popup.popup();
        glib::timeout_add_local_once(std::time::Duration::from_secs(4), move || popup.popdown());
    }

    fn empty_trash(self: &Rc<Self>) {
        if !self.current().equal(&crate::trash::root()) {
            return;
        }
        let app = self.window.application().expect("file manager application");
        let browser = Rc::downgrade(self);
        crate::trash::confirm_empty(&app, Some(self.window.upcast_ref()), move || {
            if let Some(browser) = browser.upgrade()
                && browser.current().uri_scheme().as_deref() == Some("trash")
                && browser.loading.borrow().is_none()
            {
                browser.reload();
            }
        });
    }

    fn delete_from_trash(self: &Rc<Self>) {
        let directory = self.current();
        if directory.uri_scheme().as_deref() != Some("trash") {
            return;
        }
        let files = self
            .selected_paths()
            .iter()
            .filter_map(|path| self.entry_at(path).map(|(file, name, _)| (file, name)))
            .collect::<Vec<_>>();
        if files
            .iter()
            .any(|(file, _)| !file.parent().is_some_and(|parent| parent.equal(&directory)))
        {
            return;
        }
        let app = self.window.application().expect("file manager application");
        let browser = Rc::downgrade(self);
        crate::trash::confirm_items(&app, Some(self.window.upcast_ref()), files, move || {
            if let Some(browser) = browser.upgrade()
                && browser.current().equal(&directory)
                && browser.loading.borrow().is_none()
            {
                browser.reload();
            }
        });
    }

    fn trash_selected(self: &Rc<Self>) {
        let directory = self.current();
        if directory.uri_scheme().as_deref() == Some("trash") {
            return;
        }
        let files = self
            .selected_paths()
            .iter()
            .filter_map(|path| self.entry_at(path).map(|(file, name, _)| (file, name)))
            .collect();
        let app = self.window.application().expect("file manager application");
        let browser = Rc::downgrade(self);
        confirm_trash(&app, Some(self.window.upcast_ref()), files, move || {
            if let Some(browser) = browser.upgrade()
                && browser.current().equal(&directory)
                && browser.loading.borrow().is_none()
            {
                browser.reload();
            }
        });
    }
}

fn timestamp(info: &gio::FileInfo, attribute: &str) -> Option<u64> {
    info.has_attribute(attribute)
        .then(|| info.attribute_uint64(attribute))
}

fn display_timestamp(value: Option<u64>) -> String {
    value
        .and_then(|seconds| i64::try_from(seconds).ok())
        .and_then(|seconds| glib::DateTime::from_unix_local(seconds).ok())
        .and_then(|date| date.format("%d.%m.%Y %H:%M").ok())
        .map(|date| date.to_string())
        .unwrap_or_else(|| "—".into())
}

async fn read_directory(file: &gio::File) -> Result<Vec<Entry>, glib::Error> {
    let enumerator = file.enumerate_children_future(
        "standard::name,standard::display-name,standard::type,standard::size,standard::is-hidden,standard::content-type,time::modified,time::created",
        gio::FileQueryInfoFlags::NONE, glib::Priority::DEFAULT,
    ).await?;
    let mut entries = Vec::new();
    loop {
        let batch = enumerator
            .next_files_future(256, glib::Priority::DEFAULT)
            .await?;
        if batch.is_empty() {
            break;
        }
        entries.extend(batch.into_iter().map(|info| {
            let folder = info.file_type() == gio::FileType::Directory;
            let file = enumerator.child(&info);
            let icon = Icon::file(&file, folder);
            Entry {
                file,
                name: info.display_name().into(),
                folded_name: info.display_name().to_lowercase(),
                hidden: info.is_hidden(),
                folder,
                size: info.size().max(0) as u64,
                file_type: if folder {
                    "Папка".into()
                } else {
                    info.content_type()
                        .map(|kind| gio::content_type_get_description(&kind).to_string())
                        .filter(|kind| !kind.is_empty())
                        .unwrap_or_else(|| "Файл".into())
                },
                modified: timestamp(&info, "time::modified"),
                created: timestamp(&info, "time::created"),
                icon,
            }
        }));
    }
    Ok(entries)
}

fn load_icon(directory: Option<&Path>, icon: &Icon, size: i32) -> Option<Pixbuf> {
    let image = icon.render(directory, size as u32)?;
    let (width, height) = (image.width() as i32, image.height() as i32);
    let mut pixels = image.into_raw();
    // GdkPixbuf expects straight alpha.
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let alpha = u16::from(pixel[3]);
        if alpha > 0 && alpha < 255 {
            for color in &mut pixel[..3] {
                *color = ((u16::from(*color) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
    Some(Pixbuf::from_bytes(
        &glib::Bytes::from_owned(pixels),
        gtk::gdk_pixbuf::Colorspace::Rgb,
        true,
        8,
        width,
        height,
        width * 4,
    ))
}

/// GtkMenu's actual toplevel is a separate internal GtkWindow. Style it
/// explicitly instead of trying to remove its decoration from the menu node.
fn files_menu() -> gtk::Menu {
    fn mark_window(menu: &gtk::Menu) {
        if let Some(window) = menu
            .toplevel()
            .and_then(|widget| widget.downcast::<gtk::Window>().ok())
        {
            window.style_context().add_class("files-menu-window");
        }
    }
    let menu = gtk::Menu::new();
    menu.style_context().add_class("files-menu");
    mark_window(&menu);
    // GTK may reparent the menu when creating its backend popup.
    menu.connect_realize(mark_window);
    menu
}

fn menu_row(menu: &gtk::Menu, title: &str, icon: &str, shortcut: &str) -> gtk::MenuItem {
    let item = gtk::MenuItem::new();
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    if !icon.is_empty() {
        let image = gtk::Image::from_icon_name(Some(icon), gtk::IconSize::Menu);
        image.set_pixel_size(14);
        image.set_size_request(16, -1);
        row.pack_start(&image, false, false, 0);
    }
    let title = label(title);
    row.pack_start(&title, true, true, 0);
    use uwu_preferences::shortcuts::Command as C;
    let command = match shortcut {
        "Ctrl+X" => Some(C::Cut),
        "Ctrl+C" => Some(C::Copy),
        "Ctrl+V" => Some(C::Paste),
        "F2" => Some(C::Rename),
        "Delete" => Some(C::Trash),
        "Alt+Enter" => Some(C::Properties),
        _ => None,
    };
    if let Some(command) = command {
        let shortcuts = uwu_gtk_shortcuts::Shortcuts::shared();
        let hint = gtk::Label::new(Some(&shortcuts.label(command)));
        hint.style_context().add_class("files-menu-shortcut");
        row.pack_end(&hint, false, false, 0);
        let weak = hint.downgrade();
        menu.connect_show(move |_| {
            if let Some(hint) = weak.upgrade() {
                hint.set_text(&shortcuts.label(command));
            }
        });
    }
    item.add(&row);
    menu.append(&item);
    item
}

fn action_row(
    menu: &gtk::Menu,
    browser: &Rc<Browser>,
    title: &str,
    icon: &str,
    action: file_actions::Action,
    shortcut: &str,
) -> gtk::MenuItem {
    let row = menu_row(menu, title, icon, shortcut);
    row.connect_activate(clone!(@weak browser => move |_| browser.file_action(action)));
    row
}

fn label(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label
}

fn icon_button(icon: &str, tooltip: &str) -> gtk::Button {
    let button = gtk::Button::from_icon_name(Some(icon), gtk::IconSize::Button);
    button.set_tooltip_text(Some(tooltip));
    button
}

fn connect_uri_drop(widget: &impl IsA<gtk::Widget>) {
    widget.connect_drag_drop(|widget, context, _, _, time| {
        let Some(target) = widget.drag_dest_find_target(context, None) else {
            return false;
        };
        widget.drag_get_data(context, &target, time);
        true
    });
}

fn style_name_entry(entry: &gtk::Entry) {
    entry.set_has_frame(false);
    entry.style_context().add_class("files-name-entry");
    let resize = |entry: &gtk::Entry| {
        let layout = entry.create_pango_layout(Some(&entry.text()));
        let width = (layout.pixel_size().0 + 5).clamp(12, 210);
        entry.set_width_chars(1);
        entry.set_max_width_chars(1);
        entry.set_size_request(width, -1);
    };
    resize(entry);
    entry.connect_changed(resize);
}

fn scroll(widget: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    let scroll = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    scroll.add(widget);
    scroll
}

fn quantity(count: usize, forms: [&str; 3]) -> String {
    let index = match (count % 100, count % 10) {
        (11..=14, _) => 2,
        (_, 1) => 0,
        (_, 2..=4) => 1,
        _ => 2,
    };
    format!("{count} {}", forms[index])
}

pub(crate) use uwu_gtk_chrome::style_dialog;

pub(crate) fn focus_delete_confirmation(dialog: &gtk::Dialog) {
    dialog.set_default_response(gtk::ResponseType::Accept);
    if let Some(button) = dialog.widget_for_response(gtk::ResponseType::Accept) {
        button.grab_focus();
    }
}

#[test]
#[ignore = "requires GTK display"]
fn delete_confirmation_defaults_to_accept() {
    gtk::init().unwrap();
    let dialog = gtk::Dialog::new();
    dialog.add_button("Отмена", gtk::ResponseType::Cancel);
    let accept = dialog.add_button("Удалить", gtk::ResponseType::Accept);
    focus_delete_confirmation(&dialog);
    assert_eq!(dialog.default_widget().as_ref(), Some(&accept));
    assert_eq!(dialog.focused_widget().as_ref(), Some(&accept));
}

pub fn confirm_trash(
    app: &gtk::Application,
    parent: Option<&gtk::Window>,
    files: Vec<(gio::File, String)>,
    changed: impl Fn() + 'static,
) {
    let message = match files.as_slice() {
        [] => return,
        [(_, name)] => format!("Переместить «{name}» в корзину?"),
        _ => format!(
            "Переместить в корзину {}?",
            quantity(files.len(), ["объект", "объекта", "объектов"])
        ),
    };
    let dialog = gtk::MessageDialog::new(
        parent,
        gtk::DialogFlags::DESTROY_WITH_PARENT,
        gtk::MessageType::Question,
        gtk::ButtonsType::None,
        &message,
    );
    app.add_window(&dialog);
    dialog.add_button("Отмена", gtk::ResponseType::Cancel);
    dialog.add_button("В корзину", gtk::ResponseType::Accept);
    style_dialog(dialog.upcast_ref(), "Переместить в корзину");
    focus_delete_confirmation(dialog.upcast_ref());
    let parent = parent.map(gtk::Window::downgrade);
    let changed = Rc::new(changed);
    dialog.connect_response(clone!(@weak app => move |dialog, response| {
        let hold = (response == gtk::ResponseType::Accept).then(|| app.hold());
        dialog.close();
        if let Some(hold) = hold {
            let (files, changed, parent) = (files.clone(), changed.clone(), parent.clone());
            glib::MainContext::default().spawn_local(async move {
                let _hold = hold;
                let mut error = None;
                for (file, _) in files {
                    if let Err(failure) = file.trash_future(glib::Priority::DEFAULT).await {
                        error.get_or_insert(failure);
                    }
                }
                changed();
                if let Some(error) = error {
                    present_error(&app, parent.and_then(|window| window.upgrade()).as_ref(),
                        "Не удалось переместить все выбранные объекты в корзину", &error);
                }
            });
        }
    }));
    dialog.show();
}

fn show_error(window: &gtk::ApplicationWindow, message: &str, error: &glib::Error) {
    if let Some(app) = window.application() {
        present_error(&app, Some(window.upcast_ref()), message, error);
    }
}

pub(crate) fn present_error(
    app: &gtk::Application,
    parent: Option<&gtk::Window>,
    message: &str,
    error: &glib::Error,
) {
    let dialog = gtk::MessageDialog::new(
        parent,
        gtk::DialogFlags::DESTROY_WITH_PARENT,
        gtk::MessageType::Error,
        gtk::ButtonsType::Close,
        message,
    );
    app.add_window(&dialog);
    style_dialog(dialog.upcast_ref(), "Ошибка");
    dialog.set_secondary_text(Some(&error.to_string()));
    dialog.connect_response(|dialog, _| dialog.close());
    dialog.show();
}

pub(crate) fn present_volume_message(
    app: &gtk::Application,
    parent: Option<&gtk::Window>,
    message: &str,
) {
    let dialog = gtk::MessageDialog::new(
        parent,
        gtk::DialogFlags::DESTROY_WITH_PARENT,
        gtk::MessageType::Info,
        gtk::ButtonsType::Close,
        message,
    );
    app.add_window(&dialog);
    style_dialog(dialog.upcast_ref(), "Съёмный носитель");
    dialog.connect_response(|dialog, _| dialog.close());
    dialog.show();
}

#[test]
#[ignore = "requires GTK display"]
fn trash_confirmation_keeps_parent_available() {
    gtk::init().unwrap();
    let app = gtk::Application::new(None, gio::ApplicationFlags::NON_UNIQUE);
    app.register(gio::Cancellable::NONE).unwrap();
    let parent = gtk::ApplicationWindow::new(&app);
    let button = gtk::Button::with_label("Open");
    parent.add(&button);
    parent.show_all();
    let temp = tempfile::NamedTempFile::new().unwrap();
    confirm_trash(
        &app,
        Some(parent.upcast_ref()),
        vec![(gio::File::for_path(temp.path()), "sample".into())],
        || panic!("unexpected delete"),
    );
    let dialog = app
        .windows()
        .into_iter()
        .find_map(|w| w.downcast::<gtk::MessageDialog>().ok())
        .unwrap();
    assert!(!dialog.is_modal());
    assert!(button.is_sensitive());
    assert_eq!(dialog.transient_for(), Some(parent.clone().upcast()));
    dialog.response(gtk::ResponseType::Cancel);
    assert!(temp.path().exists());
    parent.close();
}
