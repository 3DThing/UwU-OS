use std::{os::fd::OwnedFd, os::unix::net::UnixStream, path::PathBuf, sync::Arc, time::Duration};

use gio::prelude::*;
use smithay::wayland::selection::data_device::{
    current_data_device_selection_userdata, request_data_device_client_selection,
    set_data_device_selection,
};

use super::{
    Session,
    text_clipboard::{ClipboardData, TransferPermit, write_cached, write_selection},
};
use uwu_file_names::selection::Clipboard;
pub(super) use uwu_file_names::selection::{COPIED_FILES, URI_LIST};

#[derive(Clone)]
pub struct FileClipboard(Arc<Clipboard>);

impl FileClipboard {
    pub(super) fn write(&self, mime: &str, fd: OwnedFd) {
        let mime = if mime == COPIED_FILES {
            COPIED_FILES
        } else {
            URI_LIST
        };
        let data = self.0.clone();
        let Ok(permit) = TransferPermit::acquire() else {
            return;
        };
        gio::spawn_blocking(move || {
            let _permit = permit;
            let _ = write_selection(fd, data.bytes(mime));
        });
    }
}

impl Session {
    pub fn copy_desktop_files(&mut self, files: &[crate::system::desktop::Entry], cut: bool) {
        let uris = files
            .iter()
            .map(|file| gio::File::for_path(&file.path).uri());
        let Ok(data) = Clipboard::new(uris, cut) else {
            tracing::warn!("Desktop file selection exceeds clipboard limit");
            return;
        };
        let selection = FileClipboard(Arc::new(data));
        self.screenshot_generation = self.screenshot_generation.wrapping_add(1);
        self.text_clipboard.update(None, &[]);
        set_data_device_selection(
            &self.display,
            &self.seat,
            vec![COPIED_FILES.into(), URI_LIST.into()],
            ClipboardData::Files(selection.clone()),
        );
        self.x11_native_selection(
            smithay::wayland::selection::SelectionTarget::Clipboard,
            vec![COPIED_FILES.into(), URI_LIST.into()],
        );
        self.file_clipboard = Some(selection);
        self.file_clipboard_mime = Some(COPIED_FILES);
        self.shell.dock.clipboard_available = true;
    }

    pub fn paste_desktop_files(&mut self, directory: Option<PathBuf>) {
        if self.shell.dock.desktop.unavailable {
            return;
        }
        let Some(directory) = directory.or_else(crate::system::desktop::directory) else {
            return;
        };
        let Ok((reader, writer)) = UnixStream::pair() else {
            return;
        };
        let _ = reader.set_read_timeout(Some(Duration::from_secs(10)));
        let mime = self.file_clipboard_mime.unwrap_or(COPIED_FILES);
        let x11_serial =
            current_data_device_selection_userdata(&self.seat).and_then(|data| match &*data {
                ClipboardData::X11(serial) => Some(*serial),
                _ => None,
            });
        if let Some(selection) = &self.file_clipboard {
            selection.write(mime, writer.into());
        } else if let Some(bytes) = self.text_clipboard.cached(mime) {
            write_cached(writer.into(), bytes);
        } else if let Some(serial) = x11_serial {
            self.x11_read_selection(
                smithay::wayland::selection::SelectionTarget::Clipboard,
                serial,
                mime.into(),
                writer.into(),
            );
        } else if request_data_device_client_selection(&self.seat, mime.into(), writer.into())
            .is_err()
        {
            return;
        }
        self.launcher.launch_clipboard_paste(
            &self.socket,
            &directory,
            reader.into(),
            mime == COPIED_FILES,
        );
    }
}
