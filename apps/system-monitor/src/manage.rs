use crate::{label, scroll};
use gtk::{
    Orientation::{Horizontal, Vertical},
    ResponseType, gio, glib,
    prelude::*,
};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
type Result<T> = std::result::Result<T, String>;
const ENTRY: &str = "Desktop Entry";

fn load(path: &Path) -> Result<glib::KeyFile> {
    let k = glib::KeyFile::new();
    k.load_from_file(
        path,
        glib::KeyFileFlags::KEEP_COMMENTS | glib::KeyFileFlags::KEEP_TRANSLATIONS,
    )
    .map_err(|e| e.to_string())?;
    Ok(k)
}
fn save(k: &glib::KeyFile, path: &Path, new: bool) -> Result<()> {
    let dir = path.parent().ok_or("Нет папки")?;
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    tmp.write_all(k.to_data().as_bytes())
        .map_err(|e| e.to_string())?;
    if new {
        tmp.persist_noclobber(path)
    } else {
        tmp.persist(path)
    }
    .map_err(|e| e.to_string())?;
    Ok(())
}
fn startup_dir() -> PathBuf {
    glib::user_config_dir().join("autostart")
}
#[cfg(test)]
fn enabled(k: &glib::KeyFile) -> bool {
    !k.boolean(ENTRY, "Hidden").unwrap_or(false)
        && k.boolean(ENTRY, "X-GNOME-Autostart-enabled")
            .unwrap_or(true)
}
fn toggle(k: &glib::KeyFile, on: bool) {
    k.set_boolean(ENTRY, "Hidden", !on);
    k.set_boolean(ENTRY, "X-GNOME-Autostart-enabled", on);
    if on {
        uwu_autostart::set_local(k, true);
    }
}
pub(crate) use crate::dialogs::confirm;
pub use crate::dialogs::message;
use crate::dialogs::{style, window};

async fn background<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let _ = tx.send_blocking(f());
    });
    rx.recv().await.ok()
}
type Apps = Vec<(String, PathBuf)>;
fn apps() -> Apps {
    let mut apps: Vec<_> = gio::AppInfo::all()
        .into_iter()
        .filter(|a| a.should_show())
        .filter_map(|a| {
            let desktop = a.downcast::<gio::DesktopAppInfo>().ok()?;
            Some((desktop.display_name().to_string(), desktop.filename()?))
        })
        .collect();
    apps.sort();
    apps
}
fn choose(w: &gtk::Button, apps: &Apps) -> Option<PathBuf> {
    let dialog = gtk::Dialog::with_buttons(
        Some("Добавить в автозапуск"),
        window(w).as_ref(),
        gtk::DialogFlags::DESTROY_WITH_PARENT,
        &[
            ("Отмена", ResponseType::Cancel),
            ("Добавить", ResponseType::Accept),
        ],
    );
    style(&dialog, "Добавить в автозапуск");
    let combo = crate::design::Choice::new(apps.iter().map(|(name, _)| name.as_str()));
    dialog.content_area().add(&combo.button);
    dialog.show_all();
    let ok = crate::dialogs::response(&dialog) == ResponseType::Accept;
    let selected = combo.active();
    dialog.close();

    if !ok {
        return None;
    }
    Some(apps.get(selected? as usize)?.1.clone())
}
fn add_app(source: &Path) -> Result<()> {
    let dest = startup_dir().join(source.file_name().ok_or("Некорректное имя")?);
    let k = load(source)?;
    toggle(&k, true);
    uwu_autostart::evaluate(&k)?;
    if dest.exists() {
        return Err("Такая запись уже существует. Выберите её в списке.".into());
    }
    save(&k, &dest, true)
}

fn describe(path: &Path) -> String {
    match load(path) {
        Ok(k) => format!(
            "{} · {}",
            uwu_autostart::evaluate(&k)
                .err()
                .unwrap_or_else(|| "Будет запущено".into()),
            k.string(ENTRY, "Exec").unwrap_or_default()
        ),
        Err(e) => e,
    }
}
struct Item {
    path: PathBuf,
    target: PathBuf,
    original: Result<String>,
    reason: Option<String>,
    fallback: Option<String>,
}
fn entries() -> Vec<Item> {
    let roots = std::iter::once(glib::user_config_dir()).chain(glib::system_config_dirs());
    uwu_autostart::discover(roots)
        .into_iter()
        .map(|(file, paths)| {
            let path = paths[0].clone();
            let k = load(&path);
            let reason = match &k {
                Ok(k) => uwu_autostart::evaluate(k).err(),
                Err(e) => Some(e.clone()),
            };
            Item {
                path,
                target: startup_dir().join(file),
                original: k.map(|k| k.to_data().to_string()),
                reason,
                fallback: paths.get(1).map(|p| describe(p)),
            }
        })
        .collect()
}
fn parse(s: &str) -> Result<glib::KeyFile> {
    let k = glib::KeyFile::new();
    k.load_from_data(
        s,
        glib::KeyFileFlags::KEEP_COMMENTS | glib::KeyFileFlags::KEEP_TRANSLATIONS,
    )
    .map_err(|e| e.to_string())?;
    Ok(k)
}
fn update(
    list: &gtk::ListBox,
    status: &gtk::Label,
    op: impl FnOnce() -> Result<()> + Send + 'static,
) {
    if !list.is_sensitive() {
        return;
    }
    list.set_sensitive(false);
    let list = list.clone();
    let status = status.clone();
    glib::MainContext::default().spawn_local(async move {
        let result = background(move || {
            let result = op();
            (result, entries())
        })
        .await;
        list.set_sensitive(true);
        if let Some((result, rows)) = result {
            status.set_text(
                &result
                    .err()
                    .unwrap_or_else(|| "При следующем входе в UwU OS".into()),
            );
            render(&list, &status, rows);
        } else {
            status.set_text("Не удалось прочитать автозапуск")
        }
    });
}
fn render(list: &gtk::ListBox, status: &gtk::Label, entries: Vec<Item>) {
    for child in list.children() {
        list.remove(&child)
    }
    for Item {
        path,
        target,
        original,
        reason,
        fallback,
    } in entries
    {
        let k = original
            .as_ref()
            .ok()
            .and_then(|data| parse(data).ok())
            .unwrap_or_default();
        let file = path.file_name().unwrap();
        let name = k
            .locale_string(ENTRY, "Name", None)
            .map(|s| s.to_string())
            .unwrap_or_else(|_| file.to_string_lossy().to_string());

        let row = gtk::Box::new(Horizontal, 12);
        row.set_border_width(12);
        let icon = k
            .string(ENTRY, "Icon")
            .ok()
            .and_then(|v| gio::Icon::for_string(&v).ok())
            .unwrap_or_else(|| gio::ThemedIcon::new("applications-system-symbolic").upcast());
        let image = gtk::Image::from_gicon(&icon, gtk::IconSize::LargeToolbar);
        image.set_pixel_size(32);
        row.add(&image);
        let info = gtk::Box::new(Vertical, 3);
        let title = label(&name);
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        title.set_tooltip_text(Some(&name));
        title.style_context().add_class("startup-name");
        info.add(&title);
        let source = if path == target {
            "Личная запись"
        } else {
            "Системная запись"
        };
        let description = format!(
            "{source} · {}",
            reason.as_deref().unwrap_or("Будет запущено")
        );
        let hint = label(&description);
        hint.set_ellipsize(gtk::pango::EllipsizeMode::End);
        row.set_tooltip_text(Some(&description));
        row.set_widget_name(&format!(
            "{} {}",
            name.to_lowercase(),
            file.to_string_lossy().to_lowercase()
        ));
        if let Ok(comment) = k.locale_string(ENTRY, "Comment", None) {
            hint.set_tooltip_text(Some(&comment));
        }
        hint.style_context().add_class("hint");
        info.add(&hint);
        row.pack_start(&info, true, true, 0);
        let switch = gtk::Switch::new();
        switch.set_valign(gtk::Align::Center);

        switch.set_active(reason.is_none());
        switch.set_sensitive(original.is_ok());
        let edit_button = gtk::Button::with_label("Изменить");
        edit_button.set_sensitive(original.is_ok());
        edit_button.connect_clicked(glib::clone!(@weak list, @weak status, @strong path, @strong target, @strong original => move |b| {
            let Ok(data) = &original else { return };
            if let Some(edited) = edit(b, data, path != target) {
                let (src, dest) = (path.clone(), target.clone());
                let data = data.clone();
                update(&list, &status, move || {
                    unchanged(&src, &data)?;
                    let k = parse(&edited)?;
                    uwu_autostart::validate(&k)?;
                    save(&k, &dest, src != dest)
                });
            }
        }));
        let menu = gtk::MenuButton::new();
        menu.set_valign(gtk::Align::Center);
        menu.set_tooltip_text(Some(&format!("Действия для «{name}»")));
        menu.set_image(Some(&gtk::Image::from_icon_name(
            Some("view-more-symbolic"),
            gtk::IconSize::Button,
        )));
        menu.set_always_show_image(true);
        menu.style_context().add_class("startup-menu");
        let pop = gtk::Popover::new(Some(&menu));
        pop.style_context().add_class("startup-actions");
        let actions = gtk::Box::new(Vertical, 4);
        actions.set_border_width(6);
        actions.add(&edit_button);
        pop.add(&actions);
        menu.set_popover(Some(&pop));
        switch.set_tooltip_text(Some(&format!("Запускать «{name}» при входе")));
        row.add(&switch);

        let global = gtk::Button::with_label("Выключить во всех окружениях");
        global.set_sensitive(original.is_ok());
        global.connect_clicked(glib::clone!(@weak list, @weak status, @strong path, @strong target, @strong original => move |b| {
            if !confirm(
                b,
                "Выключить автозапуск во всех окружениях этого пользователя? Личная копия перекроет обновления системной записи.",
                "Выключить",
            ) {
                return;
            }
            let (src, dest, data) = (path.clone(), target.clone(), original.clone());
            update(&list, &status, move || {
                let k = unchanged(&src, &data?)?;
                toggle(&k, false);
                save(&k, &dest, src != dest)
            });
        }));
        actions.add(&global);
        if path == target {
            let title = if fallback.is_some() {
                "Вернуть системную настройку"
            } else {
                "Удалить личную запись"
            };
            let remove = gtk::Button::with_label(title);
            remove.connect_clicked(glib::clone!(@weak list, @weak status, @strong target, @strong original => move |b| {
                let next = fallback.as_deref().unwrap_or("Запуск отменён");
                if !confirm(
                    b,
                    &format!("{title}?\n{name}\nПосле удаления · {next}"),
                    title,
                ) {
                    return;
                }
                let dest = target.clone();
                let data = original.clone();
                let expected = fallback.clone();
                update(&list, &status, move || {
                    let current = self::entries()
                        .into_iter()
                        .find(|e| e.path == dest)
                        .ok_or("Запись исчезла")?;
                    if current.original != data || current.fallback != expected {
                        return Err("Запись изменилась. Повторите выбор.".into());
                    }
                    fs::remove_file(dest).map_err(|e| e.to_string())
                });
            }));
            actions.add(&remove);
        }
        actions.show_all();
        row.add(&menu);
        let global_off = k.boolean(ENTRY, "Hidden").unwrap_or(false)
            || !k
                .boolean(ENTRY, "X-GNOME-Autostart-enabled")
                .unwrap_or(true);
        switch.connect_state_set(glib::clone!(@weak list, @weak status => @default-return glib::Propagation::Stop, move |b, on| {
            let note = if on && global_off {
                "Включение снимет общий запрет и может затронуть другие окружения."
            } else {
                "Изменение касается UwU OS и Paw."
            };
            let copy = if path != target {
                " Будет создана личная копия. Обновления системной записи перестанут применяться."
            } else {
                ""
            };
            if confirm(
                b,
                &format!(
                    "{} автозапуск? {note}{copy}",
                    if on {
                        "Включить"
                    } else {
                        "Выключить"
                    }
                ),
                "Применить",
            ) {
                let (src, dest, data) = (path.clone(), target.clone(), original.clone());
                update(&list, &status, move || {
                    let k = unchanged(&src, &data?)?;
                    if on {
                        toggle(&k, true);
                        uwu_autostart::evaluate(&k)?
                    } else {
                        uwu_autostart::set_local(&k, false)
                    }
                    save(&k, &dest, src != dest)
                });
            } else {
                update(&list, &status, || Ok(()));
            }
            glib::Propagation::Stop
        }));
        list.add(&row);
    }
    if list.children().is_empty() {
        list.add(&label("Нет записей автозапуска"))
    }
    list.show_all();
    list.invalidate_filter()
}
fn unchanged(path: &Path, expected: &str) -> Result<glib::KeyFile> {
    let k = load(path)?;
    if k.to_data().as_str() != expected {
        return Err("Файл изменился. Повторите выбор.".into());
    }
    Ok(k)
}
pub fn attach(stack: &gtk::Stack) -> gtk::SearchEntry {
    let page = gtk::Box::new(Vertical, 10);
    let top = gtk::Box::new(Horizontal, 10);
    let status = label("Запускать при входе в систему");
    status.set_line_wrap(true);
    top.pack_start(&status, true, true, 0);
    let add = gtk::Button::with_label("Добавить приложение");
    add.style_context().add_class("startup-add");
    add.set_image(Some(&gtk::Image::from_icon_name(
        Some("list-add-symbolic"),
        gtk::IconSize::Button,
    )));
    add.set_always_show_image(true);
    top.add(&add);
    page.add(&top);
    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some("Найти запись"));
    page.add(&search);
    let list = gtk::ListBox::new();
    list.style_context().add_class("startup-list");
    list.set_selection_mode(gtk::SelectionMode::None);
    page.pack_start(&scroll(&list), true, true, 0);
    stack.add_titled(&page, "startup", "Автозапуск");

    list.set_filter_func(Some(Box::new(glib::clone!(@weak search=>@default-return true,move|row|row.child().is_some_and(|c|c.widget_name().contains(search.text().trim().to_lowercase().as_str()))))));
    search.connect_search_changed(glib::clone!(@weak list=>move |_|list.invalidate_filter()));
    page.connect_map(glib::clone!(@weak list,@weak status=>move |_|update(&list,&status,||Ok(()))));
    add.connect_clicked(glib::clone!(@weak list, @weak status => move |b| {
        let b = b.clone();
        b.set_sensitive(false);
        glib::MainContext::default().spawn_local(async move {
            if let Some(apps) = background(apps).await
                && let Some(path) = choose(&b, &apps)
            {
                update(&list, &status, move || add_app(&path))
            }
            b.set_sensitive(true);
        });
    }));
    search
}
fn edit(w: &gtk::Button, data: &str, system: bool) -> Option<String> {
    let original_file = parse(data).ok()?;
    let k = &original_file;
    let dialog = gtk::Dialog::with_buttons(
        Some("Изменить автозапуск"),
        window(w).as_ref(),
        gtk::DialogFlags::DESTROY_WITH_PARENT,
        &[
            ("Отмена", ResponseType::Cancel),
            ("Сохранить", ResponseType::Accept),
        ],
    );
    style(&dialog, "Изменить автозапуск");
    let area = dialog.content_area();
    if system {
        area.add(&label("Личная копия перекроет системные обновления."));
    }
    area.set_spacing(8);
    let name = gtk::Entry::new();
    name.set_width_chars(40);
    let original = k.locale_string(ENTRY, "Name", None).unwrap_or_default();
    name.set_text(&original);
    area.add(&label("Название"));
    area.add(&name);
    let exec = gtk::Entry::new();
    let command = k.string(ENTRY, "Exec").unwrap_or_default();
    exec.set_text(&command);
    area.add(&label("Программа и аргументы при входе"));
    area.add(&exec);
    let error = label("");
    area.add(&error);
    dialog.show_all();
    let mut result = None;
    while crate::dialogs::response(&dialog) == ResponseType::Accept {
        let title = name.text();
        let launch = exec.text();
        if title.trim().is_empty() || launch.trim().is_empty() {
            error.set_text("Заполните оба поля");
            continue;
        }

        let k = parse(data).ok()?;
        if title != original {
            k.set_string(ENTRY, "Name", title.trim());
            if let Some(locale) = k.locale_for_key(ENTRY, "Name", None) {
                k.set_locale_string(ENTRY, "Name", &locale, title.trim());
            }
        }
        if launch != command {
            k.set_string(ENTRY, "Exec", launch.trim());
            k.set_boolean(ENTRY, "DBusActivatable", false);
            let _ = k.remove_key(ENTRY, "TryExec");
        }

        result = Some(k.to_data().to_string());
        break;
    }
    dialog.close();
    result
}
#[test]
fn override_keeps_original_and_translations() {
    let dir = tempfile::tempdir().unwrap();
    let system = dir.path().join("system.desktop");
    let user = dir.path().join("user.desktop");
    let source = "[Desktop Entry]\nType=Application\nName=Sample\nName[ru]=Пример\nExec=/bin/true\nOnlyShowIn=GNOME;\nNotShowIn=Paw;XYZ;\n";
    fs::write(&system, source).unwrap();
    let k = load(&system).unwrap();
    toggle(&k, false);
    save(&k, &user, true).unwrap();
    assert!(!enabled(&load(&user).unwrap()));
    assert!(save(&k, &user, true).is_err());
    toggle(&k, true);
    save(&k, &user, false).unwrap();
    let copy = load(&user).unwrap();
    assert!(enabled(&copy));
    assert_eq!(copy.string(ENTRY, "Name[ru]").unwrap(), "Пример");
    assert!(!copy.has_key(ENTRY, "NotShowIn").unwrap());
    assert_eq!(copy.string(ENTRY, "OnlyShowIn").unwrap(), "GNOME;UwU;Paw;");
    assert_eq!(fs::read_to_string(system).unwrap(), source);
}
