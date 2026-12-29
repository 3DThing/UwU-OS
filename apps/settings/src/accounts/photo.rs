//! The chooser and URI drops share validation, orientation and a square PNG preview.
use super::*;
use gtk::gdk_pixbuf::{InterpType, Pixbuf};

pub(super) fn filter() -> gtk::FileFilter {
    let filter = gtk::FileFilter::new();
    let mut extensions = std::collections::BTreeSet::new();
    for format in Pixbuf::formats().into_iter().filter(|f| !f.is_disabled()) {
        for mime in format.mime_types() {
            filter.add_mime_type(&mime);
        }
        extensions.extend(format.extensions());
    }
    let examples = ["png", "jpg", "webp", "gif"]
        .into_iter()
        .filter(|e| extensions.iter().any(|s| s == e))
        .map(|s| s.to_ascii_uppercase())
        .collect::<Vec<_>>();
    filter.set_name(Some(&if examples.is_empty() {
        "Изображения".into()
    } else {
        format!("Изображения ({}, …)", examples.join(", "))
    }));
    filter
}

pub(super) async fn choose(parent: &gtk::Window) -> Option<PathBuf> {
    let dialog = gtk::FileChooserNative::new(
        Some("Фото профиля"),
        Some(parent),
        gtk::FileChooserAction::Open,
        Some("Выбрать"),
        Some("Отмена"),
    );
    dialog.set_modal(false);
    dialog.set_local_only(true);
    dialog.add_filter(filter());
    let response = dialog.run_future().await;
    let path = dialog.filename();
    dialog.destroy();
    path.filter(|_| response == gtk::ResponseType::Accept)
}

fn dropped(uris: &[glib::GString]) -> Reply<PathBuf> {
    let [uri] = uris else {
        return Err("Перетащите одно изображение.".into());
    };
    let (path, host) =
        glib::filename_from_uri(uri).map_err(|_| "Выберите файл на этом компьютере.")?;
    if host.is_some_and(|h| !h.is_empty() && !h.eq_ignore_ascii_case("localhost")) {
        return Err("Выберите файл на этом компьютере.".into());
    }
    Ok(path)
}

pub(super) fn drop_target(card: &gtk::Box, receive: impl Fn(Reply<PathBuf>) + 'static) {
    let targets = [gtk::TargetEntry::new(
        "text/uri-list",
        gtk::TargetFlags::empty(),
        0,
    )];
    card.drag_dest_set(
        gtk::DestDefaults::MOTION | gtk::DestDefaults::HIGHLIGHT,
        &targets,
        gdk::DragAction::COPY,
    );
    card.connect_drag_drop(|widget, ctx, _, _, time| {
        let Some(target) = widget.drag_dest_find_target(ctx, None) else {
            return false;
        };
        widget.drag_get_data(ctx, &target, time);
        true
    });
    card.connect_drag_data_received(move |_, ctx, _, _, data, _, time| {
        let result = dropped(&data.uris());
        ctx.drag_finish(result.is_ok(), false, time);
        receive(result);
    });
}

pub(super) async fn load(path: &std::path::Path, limit: i32) -> Reply<Pixbuf> {
    let file = gio::File::for_path(path);
    let priority = glib::Priority::DEFAULT;
    let info = file
        .query_info_future("standard::type", gio::FileQueryInfoFlags::NONE, priority)
        .await
        .map_err(|_| "Не удалось открыть фото.")?;
    if info.file_type() != gio::FileType::Regular {
        return Err("Выберите файл изображения.".into());
    }
    let stream = file
        .read_future(priority)
        .await
        .map_err(|_| "Не удалось прочитать фото.")?;
    let pix = Pixbuf::from_stream_at_scale_future(&stream, limit, limit, true)
        .await
        .map_err(|_| "Не удалось распознать изображение. Попробуйте другое фото.")?;
    Ok(pix.apply_embedded_orientation().unwrap_or(pix))
}

pub(super) fn square(pix: Pixbuf) -> Reply<Pixbuf> {
    let side = pix.width().min(pix.height());
    pix.new_subpixbuf(
        (pix.width() - side) / 2,
        (pix.height() - side) / 2,
        side,
        side,
    )
    .scale_simple(256, 256, InterpType::Bilinear)
    .ok_or_else(|| "Не удалось подготовить фото.".into())
}

#[test]
fn single_local_uri() {
    let uri = glib::GString::from("file:///tmp/%D0%9C%D0%B8%D1%8F%201.png");
    assert_eq!(
        dropped(std::slice::from_ref(&uri)).unwrap(),
        PathBuf::from("/tmp/Мия 1.png")
    );
    assert!(dropped(&[uri.clone(), uri]).is_err());
    for text in ["file://remote/tmp/a.png", "https://example.com/a.png"] {
        assert!(dropped(&[text.into()]).is_err());
    }
}
