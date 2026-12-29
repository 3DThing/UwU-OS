use std::{
    fs::File,
    io::{self, Read, Write},
    os::fd::OwnedFd,
    os::unix::net::UnixStream,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use smithay::{
    reexports::{
        calloop::{EventLoop, channel},
        wayland_server::backend::ClientId,
    },
    wayland::selection::data_device::{
        current_data_device_selection_userdata, request_data_device_client_selection,
        set_data_device_selection,
    },
};

use super::Session;
use uwu_file_names::selection::MAX_CLIPBOARD_BYTES;

const TEXT_MIMES: [&str; 3] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];
// At most one text representation, HTML, PNG, and two file representations.
const EXTRA_MIMES: [&str; 4] = [
    "text/html",
    "image/png",
    super::file_clipboard::COPIED_FILES,
    super::file_clipboard::URI_LIST,
];
const MAX_TRANSFERS: usize = 16;
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
const READ_TIMEOUT: Duration = Duration::from_secs(2);
static ACTIVE_TRANSFERS: AtomicUsize = AtomicUsize::new(0);

/// Reserve before scheduling work, so stalled clients cannot exhaust the worker pool.
pub(super) struct TransferPermit;

impl TransferPermit {
    pub(super) fn acquire() -> io::Result<Self> {
        ACTIVE_TRANSFERS
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |active| {
                (active < MAX_TRANSFERS).then_some(active + 1)
            })
            .map(|_| Self)
            .map_err(|_| io::Error::other("Too many clipboard transfers"))
    }
}

impl Drop for TransferPermit {
    fn drop(&mut self) {
        ACTIVE_TRANSFERS.fetch_sub(1, Ordering::Relaxed);
    }
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    let duration = deadline.saturating_duration_since(Instant::now());
    if duration.is_zero() {
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "Clipboard transfer timed out",
        ))
    } else {
        Ok(duration)
    }
}

pub(super) fn write_selection(fd: OwnedFd, bytes: &[u8]) -> io::Result<()> {
    write_bounded(fd, bytes, WRITE_TIMEOUT)
}

fn write_bounded(fd: OwnedFd, bytes: &[u8], timeout: Duration) -> io::Result<()> {
    write_until(&mut nonblocking(fd)?, bytes, Instant::now() + timeout)
}

fn nonblocking(fd: OwnedFd) -> io::Result<File> {
    use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
    let flags = fcntl_getfl(&fd)?;
    fcntl_setfl(&fd, flags | OFlags::NONBLOCK)?;
    Ok(File::from(fd))
}

fn write_until(file: &mut File, mut bytes: &[u8], deadline: Instant) -> io::Result<()> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};

    while !bytes.is_empty() {
        remaining(deadline)?;
        match file.write(bytes) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(count) => bytes = &bytes[count..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                let left = remaining(deadline)?;
                let timeout = Timespec {
                    tv_sec: left.as_secs() as _,
                    tv_nsec: left.subsec_nanos() as _,
                };
                let mut fds = [PollFd::new(&*file, PollFlags::OUT)];
                match poll(&mut fds, Some(&timeout)) {
                    Ok(0) => return Err(io::ErrorKind::TimedOut.into()),
                    Ok(_) => {}
                    Err(error) if error == rustix::io::Errno::INTR => continue,
                    Err(error) => return Err(error.into()),
                }
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn read_bytes(mut reader: UnixStream, limit: usize, timeout: Duration) -> io::Result<Vec<u8>> {
    let deadline = Instant::now() + timeout;
    let mut bytes = Vec::new();
    let mut buffer = [0; 8192];
    loop {
        reader.set_read_timeout(Some(remaining(deadline)?))?;
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) if count <= limit.saturating_sub(bytes.len()) => {
                bytes.extend_from_slice(&buffer[..count]);
            }
            Ok(_) => return Err(io::Error::other("Clipboard data exceeds size limit")),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(bytes)
}

pub(super) fn read_text(reader: UnixStream, limit: usize, timeout: Duration) -> io::Result<String> {
    String::from_utf8(read_bytes(reader, limit, timeout)?)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn cached_mimes(types: &[String]) -> Vec<String> {
    let mut mimes = Vec::new();
    if let Some(text) = TEXT_MIMES
        .iter()
        .find_map(|mime| types.iter().find(|entry| entry.eq_ignore_ascii_case(mime)))
    {
        mimes.push(text.clone());
    }
    for mime in EXTRA_MIMES {
        if let Some(kind) = types.iter().find(|entry| entry.as_str() == mime) {
            mimes.push(kind.clone());
        }
    }
    mimes
}

// A generation has at most five formats. Keep at most 8 MiB of payload
// on the heap. Anonymous files live only as long as their last reader.
pub struct Payload {
    storage: Storage,
    utf8: bool,
}

enum Storage {
    Inline(Vec<u8>),
    File(File, usize),
}

impl Payload {
    fn chunks(&self, mut consume: impl FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
        use std::os::unix::fs::FileExt;
        match &self.storage {
            Storage::Inline(data) => consume(data),
            Storage::File(file, len) => {
                let mut buf = [0; 32768];
                for offset in (0..*len).step_by(buf.len()) {
                    let n = buf.len().min(len - offset);
                    file.read_exact_at(&mut buf[..n], offset as u64)?;
                    consume(&buf[..n])?;
                }
                Ok(())
            }
        }
    }

    fn matches(&self, data: &[u8]) -> bool {
        let len = match &self.storage {
            Storage::Inline(bytes) => bytes.len(),
            Storage::File(_, len) => *len,
        };
        if data.len() != len {
            return false;
        }
        let mut offset = 0;
        self.chunks(|part| {
            if part != &data[offset..offset + part.len()] {
                return Err(io::ErrorKind::InvalidData.into());
            }
            offset += part.len();
            Ok(())
        })
        .is_ok()
    }
}

#[derive(Default)]
struct Pool {
    used: usize,
    entries: Vec<Arc<Payload>>,
}

impl Pool {
    fn store(&mut self, data: Vec<u8>) -> io::Result<Arc<Payload>> {
        if let Some(old) = self.entries.iter().find(|old| old.matches(&data)) {
            return Ok(old.clone());
        }
        let utf8 = std::str::from_utf8(&data).is_ok();
        let storage = if self.used + data.capacity() <= MAX_CLIPBOARD_BYTES {
            self.used += data.capacity();
            Storage::Inline(data)
        } else {
            use rustix::fs::{MemfdFlags, memfd_create};
            let mut file = File::from(memfd_create("uwu-clipboard", MemfdFlags::CLOEXEC)?);
            file.write_all(&data)?;
            Storage::File(file, data.len())
        };
        let payload = Arc::new(Payload { storage, utf8 });
        self.entries.push(payload.clone());
        Ok(payload)
    }
}

type Cached = Vec<(String, Arc<Payload>)>;

pub(super) fn write_cached(fd: OwnedFd, bytes: Arc<Payload>) {
    let Ok(permit) = TransferPermit::acquire() else {
        return;
    };
    gio::spawn_blocking(move || {
        let _permit = permit;
        let deadline = Instant::now() + WRITE_TIMEOUT;
        let Ok(mut file) = nonblocking(fd) else {
            return;
        };
        let _ = bytes.chunks(|part| write_until(&mut file, part, deadline));
    });
}

#[derive(Clone)]
pub enum ClipboardData {
    /// A live X11 provider, dispatched only by Session with epoch and lock checks.
    X11(u64),
    Files(super::file_clipboard::FileClipboard),
    Cached(Arc<Cached>),
    Png {
        bytes: Arc<[u8]>,
        on_error: Arc<dyn Fn(std::io::Error) + Send + Sync>,
    },
}

impl ClipboardData {
    pub(super) fn write(&self, mime: &str, fd: OwnedFd) {
        match self {
            Self::X11(_) => (), // Requires Session::x11_read_selection.
            Self::Files(files) => files.write(mime, fd),
            Self::Png { bytes, on_error } => {
                if mime == "image/png" {
                    let bytes = bytes.clone();
                    let on_error = on_error.clone();
                    let permit = match TransferPermit::acquire() {
                        Ok(permit) => permit,
                        Err(error) => {
                            on_error(error);
                            return;
                        }
                    };
                    gio::spawn_blocking(move || {
                        let _permit = permit;
                        if let Err(error) = write_selection(fd, &bytes)
                            && error.kind() != std::io::ErrorKind::BrokenPipe
                        {
                            on_error(error);
                        }
                    });
                }
            }
            Self::Cached(data) => {
                if let Some((_, bytes)) = data.iter().find(|(kind, _)| kind == mime) {
                    write_cached(fd, bytes.clone());
                }
            }
        }
    }
}

enum Update {
    Read(u64, String),
    Saved(u64, String, Arc<Payload>),
    NamePaste(u64, u64, String),
    Disconnected(ClientId),
}

pub(super) struct ClipboardClient(channel::Sender<Update>);

impl ClipboardClient {
    pub(super) fn disconnected(&self, id: ClientId) {
        let _ = self.0.send(Update::Disconnected(id));
    }
}

pub(super) struct TextClipboard {
    generation: u64,
    owner: Option<ClientId>,
    saved: Cached,
    text_mime: Option<String>,
    pool: Arc<std::sync::Mutex<Pool>>,
    updates: channel::Sender<Update>,
}

impl TextClipboard {
    pub(super) fn attach(event_loop: &EventLoop<'static, Session>) -> std::io::Result<Self> {
        let (updates, receiver) = channel::channel();
        event_loop
            .handle()
            .insert_source(receiver, |event, _, session| match event {
                channel::Event::Msg(Update::Read(generation, mime))
                    if !session.lock.locked()
                        && generation == session.text_clipboard.generation =>
                {
                    session.text_clipboard.read(&session.seat, generation, mime);
                }
                channel::Event::Msg(Update::Saved(generation, mime, bytes))
                    if !session.lock.locked()
                        && generation == session.text_clipboard.generation =>
                {
                    session.text_clipboard.saved.push((mime, bytes));
                    session.restore_text_clipboard();
                }
                channel::Event::Msg(Update::NamePaste(generation, editor, text))
                    if !session.lock.locked()
                        && generation == session.text_clipboard.generation =>
                {
                    session.dirty |= session.shell.dock.desktop.paste_name_text(editor, &text);
                }
                channel::Event::Msg(Update::Disconnected(id))
                    if session.text_clipboard.owner.as_ref() == Some(&id) =>
                {
                    session.text_clipboard.owner = None;
                    session.file_clipboard_mime = None;
                    session.shell.dock.clipboard_available = false;
                    session.dirty = true;
                    session.restore_text_clipboard();
                }
                _ => {}
            })
            .map_err(|error| error.error)?;
        Ok(Self {
            generation: 0,
            owner: None,
            saved: Vec::new(),
            text_mime: None,
            pool: Default::default(),
            updates,
        })
    }

    pub(super) fn client(&self) -> ClipboardClient {
        ClipboardClient(self.updates.clone())
    }

    pub(super) fn invalidate_pending(&mut self) {
        // Preserve already cached user data, but do not deliver a stale
        // asynchronous read/selection update after the lock transition.
        self.generation = self.generation.wrapping_add(1);
    }

    pub(super) fn update(&mut self, owner: Option<ClientId>, mime_types: &[String]) {
        self.generation = self.generation.wrapping_add(1);
        self.saved.clear();
        self.text_mime = TEXT_MIMES
            .iter()
            .find_map(|mime| {
                mime_types
                    .iter()
                    .find(|entry| entry.eq_ignore_ascii_case(mime))
            })
            .cloned();
        self.pool = Default::default();
        self.owner = owner;
        if self.owner.is_some() {
            // Smithay installs the selection after SelectionHandler returns.
            for mime in cached_mimes(mime_types) {
                let _ = self.updates.send(Update::Read(self.generation, mime));
            }
        }
    }

    pub(super) fn cached(&self, mime: &str) -> Option<Arc<Payload>> {
        if self.owner.is_some() {
            return None;
        }
        self.saved
            .iter()
            .find(|(kind, _)| kind == mime)
            .map(|(_, bytes)| bytes.clone())
    }

    fn read(&self, seat: &smithay::input::Seat<Session>, generation: u64, mime: String) {
        let Ok(permit) = TransferPermit::acquire() else {
            return;
        };
        let Ok((reader, writer)) = UnixStream::pair() else {
            return;
        };
        if request_data_device_client_selection(seat, mime.clone(), writer.into()).is_err() {
            return;
        }
        let pool = self.pool.clone();
        let updates = self.updates.clone();
        gio::spawn_blocking(move || {
            let _permit = permit;
            if let Ok(bytes) = read_bytes(reader, MAX_CLIPBOARD_BYTES, READ_TIMEOUT) {
                // Only worker threads lock the pool, never the compositor.
                match pool.lock().unwrap().store(bytes) {
                    Ok(data) => {
                        let _ = updates.send(Update::Saved(generation, mime, data));
                    }
                    Err(error) => tracing::warn!(%error, "Cannot cache clipboard format"),
                }
            }
        });
    }
}

impl Session {
    fn restore_text_clipboard(&mut self) {
        if self.lock.locked()
            || self.text_clipboard.owner.is_some()
            || self.text_clipboard.saved.is_empty()
        {
            return;
        }
        let mut data = self.text_clipboard.saved.clone();
        if let Some((_, text)) = data
            .iter()
            .find(|(mime, bytes)| {
                TEXT_MIMES
                    .iter()
                    .any(|kind| mime.eq_ignore_ascii_case(kind))
                    && bytes.utf8
            })
            .cloned()
        {
            for mime in TEXT_MIMES {
                if !data.iter().any(|(kind, _)| kind == mime) {
                    data.push((mime.into(), text.clone()));
                }
            }
        }
        self.file_clipboard_mime = [
            super::file_clipboard::COPIED_FILES,
            super::file_clipboard::URI_LIST,
        ]
        .into_iter()
        .find(|mime| data.iter().any(|(kind, _)| kind == mime));
        self.shell.dock.clipboard_available = self.file_clipboard_mime.is_some();
        let mimes: Vec<_> = data.iter().map(|(mime, _)| mime.clone()).collect();
        set_data_device_selection(
            &self.display,
            &self.seat,
            mimes.clone(),
            ClipboardData::Cached(Arc::new(data)),
        );
        self.x11_native_selection(
            smithay::wayland::selection::SelectionTarget::Clipboard,
            mimes,
        );
        self.dirty = true;
    }
}

impl Session {
    pub fn copy_name_text(&mut self, text: String) {
        if self.lock.locked() || text.is_empty() {
            return;
        }
        self.screenshot_generation = self.screenshot_generation.wrapping_add(1);
        self.file_clipboard = None;
        self.file_clipboard_mime = None;
        self.shell.dock.clipboard_available = false;
        let mimes: Vec<_> = TEXT_MIMES.iter().map(|mime| (*mime).to_owned()).collect();
        self.text_clipboard.update(None, &mimes);
        let payload = Arc::new(Payload {
            storage: Storage::Inline(text.into_bytes()),
            utf8: true,
        });
        self.text_clipboard.saved = mimes
            .iter()
            .map(|mime| (mime.clone(), payload.clone()))
            .collect();
        set_data_device_selection(
            &self.display,
            &self.seat,
            mimes.clone(),
            ClipboardData::Cached(Arc::new(self.text_clipboard.saved.clone())),
        );
        self.x11_native_selection(
            smithay::wayland::selection::SelectionTarget::Clipboard,
            mimes,
        );
    }

    pub fn paste_name_text(&mut self) {
        let Some(editor) = self.shell.dock.desktop.name_editor_id() else {
            return;
        };
        if self.lock.locked() {
            return;
        }
        let data = current_data_device_selection_userdata(&self.seat).map(|data| (*data).clone());
        let mime = match &data {
            Some(ClipboardData::Cached(data)) => data
                .iter()
                .find(|(mime, bytes)| {
                    bytes.utf8
                        && TEXT_MIMES
                            .iter()
                            .any(|kind| mime.eq_ignore_ascii_case(kind))
                })
                .map(|(mime, _)| mime.clone()),
            Some(ClipboardData::X11(_)) | None => self.text_clipboard.text_mime.clone(),
            _ => None,
        };
        let Some(mime) = mime else { return };
        let Ok(permit) = TransferPermit::acquire() else {
            return;
        };
        let Ok((reader, writer)) = UnixStream::pair() else {
            return;
        };
        match data {
            Some(ClipboardData::X11(serial)) => self.x11_read_selection(
                smithay::wayland::selection::SelectionTarget::Clipboard,
                serial,
                mime,
                writer.into(),
            ),
            Some(data) => data.write(&mime, writer.into()),
            None => {
                if request_data_device_client_selection(&self.seat, mime, writer.into()).is_err() {
                    return;
                }
            }
        }
        let generation = self.text_clipboard.generation;
        let updates = self.text_clipboard.updates.clone();
        gio::spawn_blocking(move || {
            let _permit = permit;
            if let Ok(bytes) = read_bytes(reader, 4096, READ_TIMEOUT)
                && let Ok(text) = String::from_utf8(bytes)
            {
                let _ = updates.send(Update::NamePaste(generation, editor, text));
            }
        });
    }
}

impl Session {
    pub fn copy_screenshot(
        &mut self,
        png: Vec<u8>,
        on_error: impl Fn(std::io::Error) + Send + Sync + 'static,
    ) {
        if self.lock.locked() {
            return;
        }
        self.file_clipboard = None;
        self.file_clipboard_mime = None;
        self.shell.dock.clipboard_available = false;
        self.text_clipboard.update(None, &[]);
        set_data_device_selection(
            &self.display,
            &self.seat,
            vec!["image/png".into()],
            ClipboardData::Png {
                bytes: png.into(),
                on_error: Arc::new(on_error),
            },
        );
        self.x11_native_selection(
            smithay::wayland::selection::SelectionTarget::Clipboard,
            vec!["image/png".into()],
        );
    }
}

#[cfg(test)]
mod transfer_tests {
    use super::*;

    #[test]
    fn cache_deduplicates_and_streams_over_budget() {
        let mut pool = Pool::default();
        let first = pool.store(vec![42; MAX_CLIPBOARD_BYTES]).unwrap();
        assert!(Arc::ptr_eq(
            &first,
            &pool.store(vec![42; MAX_CLIPBOARD_BYTES]).unwrap()
        ));
        let other = vec![255; 70001];
        let spilled = pool.store(other.clone()).unwrap();
        assert!(matches!(spilled.storage, Storage::File(..)));
        assert!(spilled.matches(&other));
        assert!(!spilled.utf8);
        assert!(Arc::ptr_eq(&spilled, &pool.store(other).unwrap()));
    }

    #[test]
    fn text_read_accepts_utf8_and_rejects_excess_data() {
        for (limit, success) in [(16, true), (2, false)] {
            let (reader, mut writer) = UnixStream::pair().unwrap();
            writer.write_all("UwU".as_bytes()).unwrap();
            drop(writer);
            let result = read_text(reader, limit, Duration::from_secs(1));
            if success {
                assert_eq!(result.unwrap(), "UwU");
            } else {
                assert!(result.is_err());
            }
        }
    }

    #[test]
    fn stopped_reader_does_not_block_writer_forever() {
        let (_reader, writer) = UnixStream::pair().unwrap();
        let data = vec![0; 4 * 1024 * 1024];
        let error = write_bounded(writer.into(), &data, Duration::from_millis(30)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn selection_write_preserves_bytes() {
        let (mut reader, writer) = UnixStream::pair().unwrap();
        write_bounded(writer.into(), b"UwU", Duration::from_secs(1)).unwrap();
        let mut result = Vec::new();
        reader.read_to_end(&mut result).unwrap();
        assert_eq!(result, b"UwU");
    }
    #[test]
    fn binary_clipboard_preserves_non_utf8_bytes() {
        let (reader, mut writer) = UnixStream::pair().unwrap();
        writer.write_all(&[0x89, 0x50, 0, 0xff]).unwrap();
        drop(writer);
        assert_eq!(
            read_bytes(reader, 16, Duration::from_secs(1)).unwrap(),
            vec![0x89, 0x50, 0, 0xff]
        );
    }

    #[test]
    fn cache_mime_selection_is_bounded_and_preserves_files() {
        let types = [
            "text/plain",
            "UTF8_STRING",
            "text/html",
            "image/png",
            "x-special/gnome-copied-files",
            "text/uri-list",
            "application/unbounded",
        ]
        .map(String::from);
        let selected = cached_mimes(&types);
        assert_eq!(selected.len(), 5);
        assert!(selected.contains(&String::from("text/uri-list")));
        assert!(!selected.contains(&String::from("application/unbounded")));
    }
}
