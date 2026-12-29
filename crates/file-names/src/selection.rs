//! File selections shared by GTK, Wayland and the X11 clipboard bridge.
use gio::glib;

pub const COPIED_FILES: &str = "x-special/gnome-copied-files";
pub const URI_LIST: &str = "text/uri-list";
pub const MAX_CLIPBOARD_BYTES: usize = 8 * 1024 * 1024;

fn encode(
    header: &str,
    uris: impl IntoIterator<Item = glib::GString>,
) -> Result<String, glib::Error> {
    let mut data = String::from(header);
    for uri in uris {
        if uri.len() + 2 > MAX_CLIPBOARD_BYTES - data.len() {
            return Err(glib::Error::new(
                gio::IOErrorEnum::Failed,
                "Слишком большой список файлов",
            ));
        }
        data.push_str(&uri);
        data.push_str("\r\n");
    }
    Ok(data)
}

pub fn uri_list(uris: impl IntoIterator<Item = glib::GString>) -> Result<String, glib::Error> {
    encode("", uris)
}

/// Both advertised formats share the same URI bytes.
pub struct Clipboard {
    data: String,
    offset: usize,
}

impl Clipboard {
    pub fn new(
        uris: impl IntoIterator<Item = glib::GString>,
        cut: bool,
    ) -> Result<Self, glib::Error> {
        let header = if cut { "cut\n" } else { "copy\n" };
        Ok(Self {
            data: encode(header, uris)?,
            offset: header.len(),
        })
    }

    pub fn bytes(&self, mime: &str) -> &[u8] {
        let start = if mime == COPIED_FILES { 0 } else { self.offset };
        &self.data.as_bytes()[start..]
    }
}
