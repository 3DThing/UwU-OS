use crate::{label, manage, memory, scroll};
use gtk::{
    Orientation::{Horizontal, Vertical},
    glib,
    prelude::*,
};
use std::{
    cell::RefCell,
    fs::{self, File, OpenOptions},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    rc::Rc,
};

mod plan;
use plan::*;
fn clear(b: &gtk::Box) {
    for w in b.children() {
        b.remove(&w)
    }
}
fn heading(text: &str) -> gtk::Label {
    let l = label(text);
    l.style_context().add_class("heading");
    l
}
fn hint(text: &str) -> gtk::Label {
    let l = label(text);
    l.style_context().add_class("hint");
    l.set_ellipsize(gtk::pango::EllipsizeMode::End);
    l.set_tooltip_text(Some(text));
    l
}
fn card() -> gtk::Box {
    let row = gtk::Box::new(Horizontal, 12);
    row.style_context().add_class("clean-card");
    row
}
fn icon(name: &str) -> gtk::Image {
    let img = gtk::Image::from_icon_name(Some(name), gtk::IconSize::LargeToolbar);
    img.set_pixel_size(24);
    img
}
fn summary(symbol: &str, title: &str, detail: &str) -> (gtk::Box, gtk::Label, gtk::Label) {
    let bar = card();
    bar.style_context().add_class("clean-summary");
    bar.add(&icon(symbol));
    let text = gtk::Box::new(Vertical, 3);
    let h = heading(title);
    let sub = hint(detail);
    text.add(&h);
    text.add(&sub);
    bar.pack_start(&text, true, true, 0);
    (bar, h, sub)
}
fn body(page: &gtk::Box) -> gtk::Box {
    let rows = gtk::Box::new(Vertical, 6);
    let view = scroll(&rows);
    view.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    page.pack_start(&view, true, true, 0);
    rows
}
pub fn attach(stack: &gtk::Stack, memory: Box<dyn Fn()>) {
    let page = gtk::Box::new(Vertical, 14);
    page.set_border_width(10);
    let tabs = gtk::Stack::new();
    tabs.set_homogeneous(false);
    let switch = gtk::StackSwitcher::new();
    switch.set_stack(Some(&tabs));
    switch.style_context().add_class("clean-tabs");
    switch.set_halign(gtk::Align::Center);
    page.add(&switch);
    page.pack_start(&tabs, true, true, 0);
    tabs.add_titled(&cache_page(false), "cache", "Кэш");
    tabs.add_titled(&cache_page(true), "web", "Браузеры");
    tabs.add_titled(&recent_page(), "recent", "Недавние");
    let open = gtk::Button::with_label("Показать, что занимает память  →");
    open.connect_clicked(move |_| memory());
    page.add(&open);
    stack.add_titled(&page, "clean", "Очистка");
}
fn recent_page() -> gtk::Box {
    let page = gtk::Box::new(Vertical, 12);
    let (bar, title, _) = summary(
        "document-open-recent-symbolic",
        "Недавние документы",
        "Удаляются только записи из общего списка GTK.",
    );
    page.add(&bar);
    let rows = body(&page);
    let Some(manager) = gtk::RecentManager::default() else {
        title.set_text("Список недоступен");
        return page;
    };
    let purge = gtk::Button::with_label("Очистить список");
    bar.add(&purge);
    let update = glib::clone!(@weak rows, @weak title, @weak purge => move |m: &gtk::RecentManager| {
        clear(&rows);
        let mut items = m.items();
        items.sort_by_key(|i| std::cmp::Reverse(i.modified()));
        title.set_text(&format!("Недавние документы · {}", items.len()));
        purge.set_sensitive(!items.is_empty());
        for item in items.iter().take(50) {
            let row = card();
            row.add(&icon("text-x-generic-symbolic"));
            let text = hint(&item.display_name().unwrap_or_default());
            text.set_tooltip_text(item.uri_display().as_deref());
            row.pack_start(&text, true, true, 0);
            rows.add(&row);
        }
        if items.len() > 50 {
            rows.add(&hint("Показаны последние 50 записей"))
        }
        rows.show_all();
    });
    let reload = update.clone();
    page.connect_map(glib::clone!(@strong manager=>move |_|reload(&manager)));
    purge.connect_clicked(move |b| {
        if manage::message(
            b,
            "Очистить весь список?",
            "Записи исчезнут из списка недавних документов в приложениях GTK. Сами файлы сохранятся.",
            Some("Очистить"),
        ) {
            if let Err(e) = manager.purge_items() {
                manage::message(b, "Ошибка очистки", e.message(), None);
            }
            update(&manager);
        }
    });
    page
}
mod browsers;
fn size(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} Б"),
        1024..1048576 => format!("{:.1} КиБ", bytes as f64 / 1024.),
        _ => memory(bytes),
    }
}
fn start_progress(
    cancel: &gtk::Button,
    status: &gtk::Label,
    total: Option<usize>,
    progress: &Progress,
) {
    use std::sync::atomic::Ordering;
    progress.cancel.store(false, Ordering::Relaxed);
    progress.count.store(0, Ordering::Relaxed);
    cancel.show();
    cancel.set_sensitive(true);
    let progress = progress.clone();
    glib::timeout_add_local(
        std::time::Duration::from_millis(150),
        glib::clone!(@weak cancel, @weak status => @default-return glib::ControlFlow::Break, move || {
            if !cancel.is_visible() {
                return glib::ControlFlow::Break;
            }
            let n = progress.count.load(Ordering::Relaxed);
            status.set_text(&total.map_or_else(
                || format!("Проверено · {n}"),
                |t| format!("Обработано · {n} из {t}"),
            ));
            glib::ControlFlow::Continue
        }),
    );
}
fn cache_page(web: bool) -> gtk::Box {
    let page = gtk::Box::new(Vertical, 10);
    let (bar, title, status) = if web {
        summary(
            "web-browser-symbolic",
            "Кэш браузеров",
            "Перед удалением закройте браузеры.",
        )
    } else {
        summary(
            "drive-harddisk-symbolic",
            "Кэш пользователя",
            "Миниатюры, шрифты, графика и инструменты разработки",
        )
    };
    let find = gtk::Button::with_label("Анализ");
    find.style_context().add_class("startup-add");
    bar.add(&find);
    page.add(&bar);
    if web {
        page.add(&hint("Настройки браузера · выбор не меняет список кэшей"));
        browsers::controls(&page);
        page.add(&hint(
            "Кэши всех профилей · запущенные браузеры пропускаются",
        ));
    }
    let tools = gtk::Box::new(Horizontal, 8);
    let age = crate::design::Choice::new([
        "За всё время",
        "Старше 7 дней",
        "Старше 30 дней",
        "Старше 90 дней",
    ]);
    tools.add(&age.button);
    tools.add(&hint("По изменению метаданных"));
    let cancel = gtk::Button::with_label("Отменить");
    cancel.set_no_show_all(true);
    let progress = Progress::default();
    cancel.connect_clicked(glib::clone!(@strong progress => move |b| {
        progress
            .cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
        b.set_sensitive(false)
    }));
    page.connect_destroy(glib::clone!(@strong progress=>move |_|progress.cancel.store(true,std::sync::atomic::Ordering::Relaxed)));

    let all = gtk::CheckButton::with_label("Выбрать всё");
    all.set_sensitive(false);
    tools.pack_end(&all, false, false, 0);
    page.add(&tools);
    let rows = body(&page);
    let footer = gtk::Box::new(Horizontal, 8);
    footer.style_context().add_class("foot");
    let selected = label("Ничего не выбрано");
    footer.pack_start(&selected, true, true, 0);
    let delete = gtk::Button::with_label("Очистить");
    delete.style_context().add_class("terminate");
    delete.set_sensitive(false);
    footer.add(&cancel);
    footer.add(&delete);
    page.add(&footer);
    let data = Rc::new(RefCell::new(None::<(File, Vec<(gtk::CheckButton, Group)>)>));
    let first = std::cell::Cell::new(true);
    page.connect_map(
        glib::clone!(@weak find=>move |_|if first.replace(false){find.emit_clicked()}),
    );
    all.connect_clicked(glib::clone!(@weak data => move |b| {
        if let Some((_, items)) = data.borrow().as_ref() {
            if b.is_inconsistent() {
                b.set_inconsistent(false)
            }
            let active = b.is_active();
            for (c, _) in items {
                c.set_active(active)
            }
        }
    }));
    age.connect_changed(glib::clone!(@weak find=>move |_|find.emit_clicked()));
    find.connect_clicked({
        let cancel = cancel.clone();
        let progress = progress.clone();
        let data = data.clone();
        let rows = rows.clone();
        let age = age.clone();
        let title = title.clone();
        let status = status.clone();
        let delete = delete.clone();
        let selected = selected.clone();
        let all = all.clone();
        move |b| {
            if !b.is_sensitive() {return}
            start_progress(&cancel, &status, None, &progress);
            let cancel = cancel.clone();
            let work = progress.clone();
            data.take();
            clear(&rows);
            all.set_active(false);
            all.set_inconsistent(false);
            all.set_sensitive(false);
            delete.set_sensitive(false);
            selected.set_text("Ничего не выбрано");
            b.set_sensitive(false);
            age.button.set_sensitive(false);
            title.set_text("Поиск кэша…");
            status.set_text("Проверяем папки пользователя");
            let days = [0, 7, 30, 90][age.active().unwrap_or(0) as usize];
            let (tx, rx) = async_channel::bounded(1);
            std::thread::spawn(move || {
                let result = directory(&glib::user_cache_dir()).map(|root| {
                    let (groups, errors) = scan(&root, web, days, &work);
                    (root, groups, errors)
                });
                let _ = tx.send_blocking(result);
            });
            let b = b.clone();
            let data = data.clone();
            let rows = rows.clone();
            let age = age.clone();
            let title = title.clone();
            let status = status.clone();
            let delete = delete.clone();
            let selected = selected.clone();
            let all = all.clone();
            let progress = progress.clone();
            glib::MainContext::default().spawn_local(async move {
                let result = rx.recv().await;
                cancel.hide();
                b.set_sensitive(true);
                age.button.set_sensitive(true);
                b.set_label("Повторить");
                if progress.stopped() {
                    title.set_text("Анализ отменён");
                    status.set_text("Файлы не изменены");
                    return
                }
                let Ok(Ok((root, groups, errors))) = result else {
                    title.set_text("Ошибка поиска");
                    status.set_text("Папка кэша недоступна");
                    return;
                };
                let total = groups.iter().map(|g| g.bytes).sum();
                title.set_text(&if groups.is_empty() {
                    "ฅ^•ﻌ•^ฅ   Кэш не найден".into()
                } else {
                    format!("Найдено {}", size(total))
                });
                status.set_text(&if errors > 0 {
                    format!("Ошибок поиска · {errors}")
                } else if web {
                    "Кэш всех профилей · перед очисткой закройте браузеры.".into()
                } else {
                    "Выберите категории для удаления.".into()
                });
                all.set_sensitive(!groups.is_empty());
                let mut items = vec![];
                for g in groups {
                    let row = card();
                    let c = gtk::CheckButton::new();
                    row.add(&c);
                    let text = gtk::Box::new(Vertical, 3);
                    let name = label(&g.name);
                    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
                    name.style_context().add_class("startup-name");
                    text.add(&name);
                    text.add(&hint(&format!("Файлов · {}    {}", g.count, g.folder.display())));
                    row.pack_start(&text, true, true, 0);
                    row.add(&label(&size(g.bytes)));
                    rows.add(&row);
                    c.connect_toggled(glib::clone!(@weak data, @weak selected, @weak delete, @weak all => move |_| {
                        if let Some((_, items)) = data.borrow().as_ref() {
                            let mut count = 0;
                            let mut bytes = 0;
                            for (c, g) in items {
                                if c.is_active() {
                                    count += 1;
                                    bytes += g.bytes
                                }
                            }
                            all.set_inconsistent(count > 0 && count < items.len());
                            if count == 0 || count == items.len() {
                                all.set_active(count > 0)
                            }
                            selected.set_text(&format!("Выбрано · {}", size(bytes)));
                            delete.set_sensitive(count > 0);
                        }
                    }));
                    items.push((c, g))
                }
                rows.show_all();
                data.replace(Some((root, items)));
            });
        }
    });
    let weak_find = find.downgrade();
    delete.connect_clicked(move |b| {
        let Some(find) = weak_find.upgrade() else {
            return;
        };
        // The parent remains usable while the prompt is open. Reject a
        // changed selection or a fresh scan, even with identical group names.
        let selection = || data.borrow().as_ref().map(|(_,items)|items.iter()
            .filter(|(button,_)|button.is_active()).map(|(button,_)|button.clone()).collect::<Vec<_>>());
        let confirmed=selection();
        let summary = data.borrow().as_ref().map(|(_, items)| {
            items.iter().filter(|(c, _)| c.is_active()).map(|(_, g)| {
                format!("{} · {} файлов · {}", g.name, g.count, size(g.bytes))
            }).collect::<Vec<_>>().join("\n")
        }).unwrap_or_default();
        if summary.is_empty() || !manage::message(
            b,
            "Удалить выбранный кэш?",
            &format!(
                "{summary}\n\n{}. Это сумма размеров файлов. Освобождённое место может отличаться. Удаление необратимо. Закройте связанные приложения.",
                selected.text()
            ),
            Some("Удалить"),
        ) {
            return;
        }
        if selection()!=confirmed {
            status.set_text("Выбор изменился. Подтвердите очистку заново.");
            return;
        }
        let Some((root, items)) = data.take() else {
            return;
        };
        let groups: Vec<_> = items
            .into_iter()
            .filter(|(c, _)| c.is_active())
            .map(|(_, g)| g)
            .collect();
        clear(&rows);
        all.set_active(false);
        all.set_sensitive(false);
        all.set_inconsistent(false);
        selected.set_text("Ничего не выбрано");
        b.set_sensitive(false);
        find.set_sensitive(false);
        age.button.set_sensitive(false);
        title.set_text("Очистка…");
        status.set_text("Проверяем файлы перед удалением");
        let (tx, rx) = async_channel::bounded(1);

        let hold = gtk::gio::Application::default().map(|app| app.hold());
        let total = groups.iter().map(|g| g.count).sum();
        start_progress(&cancel, &status, Some(total), &progress);
        let work = progress.clone();
        let progress = progress.clone();
        let cancel = cancel.clone();
        std::thread::spawn(move || {
            let _ = tx.send_blocking(execute(&root, groups, web, &work));
        });
        let title = title.clone();
        let status = status.clone();
        let age = age.clone();
        glib::MainContext::default().spawn_local(async move {
            let _hold = hold;
            match rx.recv().await {
                Ok(Ok(out)) => {
                    let state = if progress.stopped() { "Остановлено" } else { "Готово" };
                    title.set_text(&format!("{state} · удалено {}",size(out.bytes)));
                    status.set_text(&format!("Пропущено · {}   Ошибок · {}",out.skipped,out.errors));
                    if let Some(path) = out.recovery
                        && title.toplevel().is_some_and(|w| w.is::<gtk::Window>()) {
                        manage::message(&title, "Не все файлы удалось вернуть",
                            &format!("Восстановите файлы вручную из {}. Исходные пути относительно папки кэша сохранены.", path.display()), None);
                    }
                }
                Ok(Err(e)) => {
                    title.set_text("Ошибка очистки");
                    status.set_text(&e.to_string());
                }
                Err(_) => {
                    title.set_text("Очистка прервана");
                    status.set_text("Проверьте папку кэша");
                }
            }
            cancel.hide();
            age.button.set_sensitive(true);
            find.set_sensitive(true);
        });
    });
    page
}
