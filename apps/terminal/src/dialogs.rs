use std::{cell::Cell, ffi::OsString, path::Path, rc::Rc};

use gtk::{glib, prelude::*};
use serde::{Deserialize, Serialize};

use crate::{
    color_picker::{choose, hex_color, sample},
    config::{Settings, Theme},
    vte::Terminal,
};

#[derive(Clone, Deserialize, PartialEq, Serialize)]
pub struct Profile {
    pub name: String,
    host: String,
    port: u16,
    user: String,
    key: Option<String>,
}

impl Profile {
    pub fn endpoint(&self) -> String {
        format!("{}@{}:{}", self.user, self.host, self.port)
    }

    pub fn method(&self) -> &'static str {
        if self.key.is_some() {
            "Ключ SSH"
        } else {
            "Пароль"
        }
    }

    pub fn command(&self, accept_new: bool) -> Option<Vec<OsString>> {
        if !self.valid() {
            return None;
        }
        let host_check = if accept_new {
            "StrictHostKeyChecking=accept-new"
        } else {
            "StrictHostKeyChecking=ask"
        };
        let mut args = vec![
            "ssh".into(),
            "-o".into(),
            host_check.into(),
            "-p".into(),
            self.port.to_string().into(),
            "-l".into(),
            self.user.clone().into(),
        ];
        if let Some(key) = &self.key {
            let path = key.strip_prefix("~/").map_or_else(
                || Path::new(key).to_path_buf(),
                |path| glib::home_dir().join(path),
            );
            args.extend([
                "-o".into(),
                "IdentitiesOnly=yes".into(),
                "-o".into(),
                "PreferredAuthentications=publickey".into(),
                "-i".into(),
                path.into_os_string(),
            ]);
        } else {
            args.extend([
                "-o".into(),
                "PreferredAuthentications=keyboard-interactive,password".into(),
            ]);
        }
        args.extend(["--".into(), self.host.clone().into()]);
        Some(args)
    }

    fn valid(&self) -> bool {
        self.port != 0
            && !self.name.trim().is_empty()
            && !self.user.is_empty()
            && self
                .user
                .chars()
                .all(|c| !c.is_control() && !c.is_whitespace() && c != '@')
            && !self.host.is_empty()
            && !self.host.starts_with('-')
            && self
                .host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-:_%[]".contains(c))
            && self
                .key
                .as_ref()
                .is_none_or(|key| !key.trim().is_empty() && !key.contains('\0'))
    }
}

pub fn dialog(
    parent: &gtk::ApplicationWindow,
    title: &str,
    action: &str,
) -> (gtk::Dialog, gtk::Box) {
    let dialog = gtk::Dialog::with_buttons(
        Some(title),
        Some(parent),
        gtk::DialogFlags::DESTROY_WITH_PARENT,
        &[
            ("Отмена", gtk::ResponseType::Cancel),
            (action, gtk::ResponseType::Accept),
        ],
    );
    dialog.set_default_width(460);
    dialog.style_context().add_class("murmur-dialog");
    let body = gtk::Box::new(gtk::Orientation::Vertical, 10);
    body.style_context().add_class("murmur-dialog-body");
    let header = gtk::HeaderBar::builder()
        .has_subtitle(false)
        .show_close_button(true)
        .decoration_layout(":close")
        .build();
    let heading = gtk::Label::new(Some(title));
    heading.style_context().add_class("murmur-dialog-title");
    header.pack_start(&heading);
    header.set_custom_title(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));
    dialog.set_titlebar(Some(&header));
    dialog.set_title(title);
    header.show_all();
    dialog.content_area().pack_start(&body, true, true, 0);
    if let Some(apply) = dialog.widget_for_response(gtk::ResponseType::Accept) {
        apply.style_context().add_class("murmur-primary");
        if let Some(actions) = apply.parent().and_downcast::<gtk::ButtonBox>() {
            actions.set_layout(gtk::ButtonBoxStyle::Edge);
            for button in actions.children() {
                actions.set_child_non_homogeneous(&button, true);
            }
            actions.style_context().add_class("murmur-actions");
        }
    }
    (dialog, body)
}

pub fn field(body: &gtk::Box, label: &str, widget: &impl IsA<gtk::Widget>) {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let label = gtk::Label::new(Some(label));
    label.set_xalign(0.0);
    label.set_mnemonic_widget(Some(widget));
    row.pack_start(&label, true, true, 0);
    row.pack_end(widget, false, false, 0);
    body.add(&row);
}

fn entry(value: &str) -> gtk::Entry {
    let entry = gtk::Entry::new();
    entry.set_text(value);
    entry
}

pub fn options(values: impl IntoIterator<Item = impl AsRef<str>>) -> gtk::ComboBoxText {
    let combo = gtk::ComboBoxText::new();
    for value in values {
        combo.append_text(value.as_ref());
    }
    combo.set_active(Some(0));
    combo
}

fn profile_field(body: &gtk::Box, label: &str, widget: &impl IsA<gtk::Widget>) {
    let group = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let label = gtk::Label::new(Some(label));
    label.set_xalign(0.0);
    label.set_mnemonic_widget(Some(widget));
    group.add(&label);
    group.add(widget);
    body.add(&group);
}

pub async fn edit_profile(
    parent: &gtk::ApplicationWindow,
    old: Option<&Profile>,
) -> Option<Profile> {
    let (dialog, body) = dialog(parent, "Профиль SSH", "Сохранить профиль");
    let name = entry(old.map_or("", |profile| &profile.name));
    let host = entry(old.map_or("", |profile| &profile.host));
    let port = gtk::SpinButton::with_range(1.0, 65535.0, 1.0);
    port.set_value(old.map_or(22, |profile| profile.port).into());
    let user = entry(old.map_or("", |profile| &profile.user));
    let key = entry(old.and_then(|profile| profile.key.as_deref()).unwrap_or(""));
    let browse = gtk::FileChooserButton::new("Выбрать файл ключа", gtk::FileChooserAction::Open);
    browse.connect_file_set(glib::clone!(@weak key => move |browse| {
        if let Some(path) = browse.filename() { key.set_text(&path.to_string_lossy()); }
    }));
    let key_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
    profile_field(&key_box, "Файл ключа", &key);
    key_box.add(&browse);
    let note = gtk::Label::new(None);
    profile_field(&body, "Название профиля", &name);
    let address = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let server = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let port_field = gtk::Box::new(gtk::Orientation::Vertical, 0);
    profile_field(&server, "Сервер", &host);
    profile_field(&port_field, "Порт", &port);
    address.pack_start(&server, true, true, 0);
    address.pack_end(&port_field, false, false, 0);
    body.add(&address);
    profile_field(&body, "Пользователь", &user);
    let auth = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    auth.set_homogeneous(true);
    auth.style_context().add_class("murmur-auth");
    let password = gtk::RadioButton::with_label("Пароль");
    let key_auth = gtk::RadioButton::with_label_from_widget(&password, "Ключ SSH");
    for choice in [&password, &key_auth] {
        choice.set_mode(false);
        auth.add(choice);
    }
    profile_field(&body, "Способ входа", &auth);
    body.add(&key_box);
    body.add(&note);
    let update = move |button: &gtk::RadioButton| {
        let use_key = button.is_active();
        key_box.set_visible(use_key);
        note.set_text(if use_key {
            "Парольную фразу запросит OpenSSH при подключении"
        } else {
            "Пароль запросит OpenSSH при подключении"
        });
    };
    body.show_all();
    key_auth.set_active(old.is_some_and(|p| p.key.is_some()));
    update(&key_auth);
    key_auth.connect_toggled(update);
    let result = loop {
        if dialog.run_future().await != gtk::ResponseType::Accept {
            break None;
        }
        let profile = Profile {
            name: name.text().trim().into(),
            host: host.text().trim().into(),
            port: port.value_as_int() as u16,
            user: user.text().trim().into(),
            key: key_auth.is_active().then(|| key.text().trim().into()),
        };
        if profile.valid() {
            break Some(profile);
        }
        error(
            &dialog,
            "Укажите название, сервер, пользователя и файл ключа для входа по ключу.",
        );
    };
    unsafe { dialog.destroy() };
    result
}

pub fn error(parent: &impl IsA<gtk::Window>, message: &str) {
    let dialog = gtk::MessageDialog::new(
        Some(parent),
        gtk::DialogFlags::DESTROY_WITH_PARENT,
        gtk::MessageType::Error,
        gtk::ButtonsType::Close,
        message,
    );
    dialog.style_context().add_class("murmur-dialog");
    dialog.connect_response(|d, _| d.close());
    dialog.show_all();
}

fn section_title(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.style_context().add_class("murmur-section");
    label
}

pub async fn settings(
    parent: &gtk::ApplicationWindow,
    current: &Settings,
    theme: &Theme,
) -> Option<Settings> {
    let (dialog, body) = dialog(parent, "Настройки терминала", "Применить");
    let notebook = gtk::Notebook::new();
    notebook.set_show_border(false);
    let display = WidgetExt::display(parent);
    let panel_height = display
        .primary_monitor()
        .or_else(|| display.monitor(0))
        .map_or(540, |monitor| {
            (monitor.workarea().height() - 290).clamp(220, 540)
        });
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .propagate_natural_height(true)
        .max_content_height(panel_height)
        .build();
    scroll.add(&notebook);
    body.pack_start(&scroll, true, true, 0);
    let general = gtk::Box::new(gtk::Orientation::Vertical, 7);
    general.style_context().add_class("murmur-settings-general");
    let font = gtk::FontButton::new();
    let effective_font = current.font(theme);
    font.set_show_style(false);
    font.set_show_size(false);
    font.set_font(effective_font);
    let size = gtk::SpinButton::with_range(5.0, 100.0, 1.0);
    let pixel_size = |description: &str| {
        let font = gtk::pango::FontDescription::from_string(description);
        f64::from(font.size()) / f64::from(gtk::pango::SCALE)
            * if font.is_size_absolute() {
                1.0
            } else {
                96.0 / 72.0
            }
    };
    size.set_value(pixel_size(effective_font).round());
    let reset_font = gtk::Button::with_label("Из темы");
    let theme_font = theme.font.clone();
    reset_font.connect_clicked(glib::clone!(@weak font, @weak size => move |_| {
        font.set_font(&theme_font);
        size.set_value(pixel_size(&theme_font).round());
    }));
    let font_controls = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    font_controls.add(&font);
    size.set_tooltip_text(Some("Размер в пикселях"));
    let font_size = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    font_size.add(&size);
    font_size.add(&reset_font);
    let cursor = options(["Блок", "Вертикальная черта", "Подчёркивание"]);
    cursor.set_active(Some(current.cursor.clamp(0, 2) as u32));
    let history = gtk::SpinButton::with_range(0.0, 1_000_000.0, 100.0);
    history.set_value(current.history.into());
    let host_keys = options(["Запросить доверие", "Принимать новые ключи"]);
    host_keys.set_active(Some(u32::from(current.ssh_accept_new)));
    let baud = gtk::SpinButton::with_range(1.0, 4_000_000.0, 1.0);
    baud.set_value(current.uart_baud.into());
    let timestamps = gtk::Switch::new();
    timestamps.set_active(current.uart_timestamps);
    let appearance_title = section_title("Оформление");
    general.add(&appearance_title);
    for (label, widget) in [
        (
            "Моноширинный шрифт",
            font_controls.upcast_ref::<gtk::Widget>(),
        ),
        ("Размер шрифта", font_size.upcast_ref()),
        ("Форма курсора", cursor.upcast_ref()),
        ("История вывода, строк", history.upcast_ref()),
        ("SSH · новый ключ сервера", host_keys.upcast_ref()),
        ("UART · скорость по умолчанию", baud.upcast_ref()),
        ("UART · метки времени", timestamps.upcast_ref()),
    ] {
        if label == "SSH · новый ключ сервера" {
            general.add(&gtk::Separator::new(gtk::Orientation::Horizontal));
            general.add(&section_title("Подключения"));
        }
        field(&general, label, widget);
    }
    notebook.append_page(&general, Some(&gtk::Label::new(Some("Общие"))));

    let colors = gtk::Box::new(gtk::Orientation::Vertical, 10);
    colors.style_context().add_class("murmur-settings-colors");
    let scheme = gtk::Label::new(Some(&theme.name));
    scheme.set_xalign(0.0);
    scheme.style_context().add_class("murmur-color-cell");
    scheme.style_context().add_class("murmur-scheme");
    field(&colors, "Цветовая схема", &scheme);
    colors.add(&section_title("Основные цвета"));
    notebook.append_page(&colors, Some(&gtk::Label::new(Some("Цвета"))));
    let palette = current.colors(theme);
    let swatch_colors = palette.map(|color| Rc::new(Cell::new(color)));
    let samples = std::array::from_fn::<_, 20, _>(|i| sample(&swatch_colors[i], 36, 30, 7.0));
    let buttons = samples.each_ref().map(|sample| {
        let button = gtk::Button::new();
        button.style_context().add_class("murmur-swatch");
        button.add(sample);
        button
    });
    let titles = ["Цвет текста", "Цвет фона", "Цвет курсора", "Цвет выделения"];
    let labels = swatch_colors
        .each_ref()
        .map(|color| gtk::Label::new(Some(&hex_color(&color.get()))));
    let grid = gtk::Grid::builder()
        .column_spacing(8)
        .row_spacing(8)
        .column_homogeneous(true)
        .build();
    for (i, label) in ["Текст", "Фон", "Курсор", "Выделение"]
        .into_iter()
        .enumerate()
    {
        let cell = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        cell.style_context().add_class("murmur-color-cell");
        cell.add(&buttons[i]);
        cell.add(&gtk::Label::new(Some(label)));
        let hex = &labels[i];
        hex.style_context().add_class("murmur-detail");
        cell.pack_end(hex, false, false, 0);
        grid.attach(&cell, (i % 2 * 4) as i32, (i / 2) as i32, 4, 1);
    }

    colors.add(&grid);
    colors.add(&section_title("Палитра ANSI"));
    for (row, label) in ["Обычные", "Яркие"].into_iter().enumerate() {
        let swatches = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        for button in &buttons[4 + row * 8..12 + row * 8] {
            swatches.add(button);
        }
        field(&colors, label, &swatches);
    }
    let preview = Terminal::new();
    preview.set_grid(30, 4);
    preview.widget().set_can_focus(false);
    preview.widget().set_size_request(-1, 90);
    colors.add(&section_title("Предпросмотр"));
    colors.add(preview.widget());
    preview.feed_when_mapped(b"murmur:~$ ls\r\n\x1b[34mDocuments\x1b[0m  notes.txt");
    preview.appearance(effective_font, 0, current.cursor.clamp(0, 2), &palette);
    let refresh_preview = {
        let preview = preview.clone();
        let colors = swatch_colors.clone();
        let font = font.downgrade();
        let cursor = cursor.downgrade();
        move || {
            if let (Some(font), Some(cursor)) = (font.upgrade(), cursor.upgrade()) {
                preview.appearance(
                    font.font().as_deref().unwrap_or("Monospace"),
                    0,
                    cursor.active().unwrap_or(0) as i32,
                    &colors.each_ref().map(|color| color.get()),
                );
            }
        }
    };
    for (i, button) in buttons.iter().enumerate() {
        let title = titles.get(i).map_or_else(
            || format!("ANSI {}", i - titles.len()),
            |title| (*title).to_owned(),
        );
        button.set_tooltip_text(Some(&title));
        if let Some(accessible) = button.accessible() {
            accessible.set_name(&title);
        }
        let color = swatch_colors[i].clone();
        let sample = &samples[i];
        let hex = labels[i].clone();
        let refresh_preview = refresh_preview.clone();
        button.connect_clicked(glib::clone!(@weak dialog, @weak sample => move |_| {
            let (title, color, hex, refresh_preview) = (title.clone(), color.clone(), hex.clone(), refresh_preview.clone());
            glib::MainContext::default().spawn_local(async move {
            if let Some(selected) = choose(&dialog, &title, color.get()).await {
                color.set(selected);
                sample.queue_draw();
                hex.set_text(&hex_color(&selected));
                refresh_preview();
            }
            });
        }));
    }
    let reset = gtk::Button::with_label("Сбросить цвета");
    let defaults = Settings::default().colors(theme);
    let colors_to_reset = swatch_colors.clone();
    reset.connect_clicked(move |_| {
        for (i, color) in defaults.iter().enumerate() {
            colors_to_reset[i].set(*color);
            samples[i].queue_draw();
            labels[i].set_text(&hex_color(color));
        }
        refresh_preview();
    });
    reset.set_halign(gtk::Align::Start);
    colors.add(&reset);
    body.show_all();
    let result = (dialog.run_future().await == gtk::ResponseType::Accept).then(|| Settings {
        font: {
            let compose = |value: &str, pixels: f64| {
                let mut description = gtk::pango::FontDescription::from_string(value);
                description.set_absolute_size(pixels * f64::from(gtk::pango::SCALE));
                description.to_string()
            };
            let selected = compose(
                font.font().as_deref().unwrap_or(effective_font),
                size.value(),
            );
            (selected != compose(&theme.font, pixel_size(&theme.font).round()))
                .then(|| selected.to_string())
        },
        history: history.value_as_int() as u32,
        cursor: cursor.active().unwrap_or(0) as i32,
        colors: std::array::from_fn(|i| {
            let color = swatch_colors[i].get();
            (color != defaults[i]).then(|| color.to_string())
        }),
        uart_baud: baud.value_as_int() as u32,
        uart_timestamps: timestamps.is_active(),
        ssh_accept_new: host_keys.active() == Some(1),
    });
    unsafe { dialog.destroy() };
    result
}
