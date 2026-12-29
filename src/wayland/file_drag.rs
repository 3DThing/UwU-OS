use std::{
    error::Error,
    io,
    os::{fd::OwnedFd, unix::net::UnixStream},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use gio::prelude::*;
use smithay::{
    backend::input::ButtonState,
    input::{
        Seat,
        pointer::{ButtonEvent, GrabStartData, MotionEvent},
    },
    reexports::calloop::{EventLoop, channel},
    reexports::wayland_server::{
        Resource,
        protocol::{
            wl_data_device_manager::DndAction, wl_data_source::WlDataSource, wl_surface::WlSurface,
        },
    },
    utils::{Logical, Point},
    wayland::compositor::{SurfaceAttributes, with_states},
    wayland::selection::data_device::{
        ClientDndGrabHandler, ServerDndGrabHandler, SourceMetadata, start_dnd, with_source_metadata,
    },
};

use super::{
    Session,
    text_clipboard::{TransferPermit, read_text, write_selection},
};
use crate::{
    shell::dock::{App, FileDropTarget},
    system::desktop::Entry,
};

use uwu_file_names::selection::{MAX_CLIPBOARD_BYTES, URI_LIST, uri_list};

const URI_READ_TIMEOUT: Duration = Duration::from_secs(3);

enum Destination {
    Move(PathBuf),
    Dock(FileDropTarget),
}

pub(super) struct FileDrag {
    incoming: Option<WlDataSource>,
    outgoing: Option<Arc<String>>,
    desktop_icon: Option<App>,
    client_icon: Option<(WlSurface, Point<i32, Logical>)>,
    target_action: DndAction,
    desktop_directory: Option<PathBuf>,
    release: channel::Sender<(u64, ButtonEvent, Destination, io::Result<String>)>,
    generation: u64,
    receiving: bool,
}

impl FileDrag {
    pub(super) fn attach(event_loop: &EventLoop<Session>) -> Result<Self, Box<dyn Error>> {
        let (release, events) =
            channel::channel::<(u64, ButtonEvent, Destination, io::Result<String>)>();
        event_loop
            .handle()
            .insert_source(events, |event, _, state| {
                if let channel::Event::Msg((generation, button, destination, result)) = event {
                    if generation != state.file_drag.generation || state.lock.locked() {
                        return;
                    }
                    state.file_drag.receiving = false;
                    if let Some(pointer) = state.seat.get_pointer() {
                        pointer.button(state, &button);
                        pointer.frame(state);
                    }
                    match (destination, result) {
                        (Destination::Move(path), Ok(uris)) => {
                            state.launch_desktop_move(path, Arc::new(uris))
                        }
                        (Destination::Dock(target), Ok(uris)) => {
                            state.launch_dock_drop(target, Arc::new(uris))
                        }
                        (Destination::Move(path), Err(error)) => {
                            state.report_desktop_move_error(&path, error)
                        }
                        (Destination::Dock(_), Err(error)) => {
                            state.report_desktop_move_error(&gio::glib::home_dir(), error)
                        }
                    }
                    state.shell.dock.reset_pointer();
                    state.dirty = true;
                }
            })
            .map_err(|error| error.error)?;
        Ok(Self {
            incoming: None,
            outgoing: None,
            desktop_icon: None,
            client_icon: None,
            target_action: DndAction::None,
            desktop_directory: None,
            release,
            generation: 0,
            receiving: false,
        })
    }

    /// The pointer grab must first lose its target and be unset by the
    /// caller. This invalidates an outstanding URI transfer even if it
    /// finishes after a later unlock or a new drag.
    pub(super) fn cancel_for_lock(&mut self) {
        self.generation = self
            .generation
            .checked_add(1)
            .expect("file drag generation exhausted");
        self.receiving = false;
        self.incoming = None;
        self.outgoing = None;
        self.desktop_icon = None;
        self.client_icon = None;
        self.target_action = DndAction::None;
        self.desktop_directory = None;
    }
}

impl Session {
    pub fn start_desktop_file_drag(&mut self, file: &Entry, event: &MotionEvent) -> bool {
        if self.lock.locked() || self.file_drag.outgoing.is_some() {
            return false;
        }
        let Some(pointer) = self.seat.get_pointer() else {
            return false;
        };
        let seat = self.seat.clone();
        let display = self.display.clone();
        let uris = self.desktop_drag_uris(file);
        if uris.is_empty() {
            return false;
        }
        self.file_drag.outgoing = Some(uris);
        self.file_drag.desktop_icon = Some(App::File(file.clone()));
        pointer.motion(self, None, event);
        pointer.button(
            self,
            &ButtonEvent {
                button: 0x110,
                state: ButtonState::Pressed,
                serial: event.serial,
                time: event.time,
            },
        );
        start_dnd(
            &display,
            &seat,
            self,
            event.serial,
            Some(GrabStartData {
                focus: None,
                button: 0x110,
                location: event.location,
            }),
            None,
            SourceMetadata {
                mime_types: vec![URI_LIST.into()],
                dnd_action: DndAction::Move | DndAction::Copy,
            },
        );
        true
    }

    fn desktop_drag_uris(&self, file: &Entry) -> Arc<String> {
        let uris = self
            .shell
            .dock
            .desktop_drag_files(file)
            .map(|entry| gio::File::for_path(&entry.path).uri());
        Arc::new(uri_list(uris).unwrap_or_default())
    }

    pub fn move_desktop_selection(&mut self, file: &Entry, destination: std::path::PathBuf) {
        let uris = self.desktop_drag_uris(file);
        self.launch_desktop_move(destination, uris);
    }

    fn report_desktop_move_error(
        &mut self,
        destination: &std::path::Path,
        error: impl std::fmt::Display,
    ) {
        tracing::warn!(%error, "Unable to move desktop files");
        self.launcher.launch_builtin(
            &self.socket,
            crate::system::launch::FILES_PROGRAM,
            &[
                destination.as_os_str().to_owned(),
                "--selection".into(),
                "report-error".into(),
                error.to_string().into(),
            ],
        );
    }

    fn launch_desktop_move(&mut self, destination: PathBuf, uris: Arc<String>) {
        match send_uris(uris, "Unable to send desktop move") {
            Ok(reader) => self
                .launcher
                .launch_uri_move(&self.socket, &destination, reader),
            Err(error) => self.report_desktop_move_error(&destination, error),
        }
    }

    pub fn drop_desktop_on_dock(&mut self, file: &Entry, target: FileDropTarget) {
        let uris = self.desktop_drag_uris(file);
        self.launch_dock_drop(target, uris);
    }

    pub fn drop_outgoing_on_dock(&mut self, target: FileDropTarget) {
        if let Some(uris) = self.file_drag.outgoing.take() {
            self.launch_dock_drop(target, uris);
        }
    }

    fn launch_dock_drop(&mut self, target: FileDropTarget, uris: Arc<String>) {
        if let FileDropTarget::Folder(path) = target {
            self.launch_desktop_move(path, uris);
            return;
        }
        match send_uris(uris, "Unable to send DockBar drop") {
            Ok(reader) => self
                .launcher
                .launch_uri_dock_drop(&self.socket, target, reader),
            Err(error) => self.report_desktop_move_error(&gio::glib::home_dir(), error),
        }
    }

    pub fn client_drag_icon(&self) -> Option<(&WlSurface, Point<i32, Logical>)> {
        self.file_drag
            .client_icon
            .as_ref()
            .filter(|(surface, _)| surface.is_alive())
            .map(|(surface, offset)| (surface, *offset))
    }

    pub fn desktop_drag_icon(&self) -> Option<&App> {
        self.file_drag.desktop_icon.as_ref()
    }

    pub(super) fn commit_drag_icon(&mut self, surface: &WlSurface) {
        if let Some((icon, offset)) = &mut self.file_drag.client_icon
            && icon == surface
        {
            with_states(surface, |states| {
                if let Some(delta) = states
                    .cached_state
                    .get::<SurfaceAttributes>()
                    .current()
                    .buffer_delta
                    .take()
                {
                    offset.x = offset.x.saturating_add(delta.x);
                    offset.y = offset.y.saturating_add(delta.y);
                }
            });
        }
    }

    pub(super) fn destroy_drag_icon(&mut self, surface: &WlSurface) {
        if self
            .file_drag
            .client_icon
            .as_ref()
            .is_some_and(|(icon, _)| icon == surface)
        {
            self.file_drag.client_icon = None;
            self.dirty = true;
        }
    }

    pub fn has_incoming_file_drag(&self) -> bool {
        self.file_drag.incoming.is_some()
    }

    fn accepts_action(&self, action: DndAction) -> bool {
        self.file_drag
            .incoming
            .as_ref()
            .filter(|source| source.is_alive())
            .is_some_and(|source| {
                with_source_metadata(source, |metadata| metadata.dnd_action.contains(action))
                    .unwrap_or(false)
            })
    }

    pub fn update_file_target(&mut self, over_desktop: bool, dock: Option<&FileDropTarget>) {
        if self.file_drag.incoming.is_none() {
            return;
        }
        let requested = match dock {
            Some(target) if target.moves_files() => DndAction::Move,
            Some(_) => DndAction::Copy,
            None if over_desktop && self.file_drag.desktop_directory.is_some() => DndAction::Move,
            None => DndAction::None,
        };
        let action = if self.accepts_action(requested) {
            requested
        } else {
            DndAction::None
        };
        if self.file_drag.target_action == action {
            return;
        }
        self.file_drag.target_action = action;
        if let Some(source) = self
            .file_drag
            .incoming
            .as_ref()
            .filter(|source| source.is_alive())
        {
            source.target((action != DndAction::None).then(|| URI_LIST.into()));
            if source.version() >= 3 {
                source.action(action);
            }
        }
    }

    pub fn desktop_file_drop_pending(&self) -> bool {
        self.file_drag.receiving
    }

    pub fn receive_desktop_file_drop(
        &mut self,
        button: ButtonEvent,
        folder: Option<std::path::PathBuf>,
    ) -> bool {
        let Some(path) = folder.or_else(|| self.file_drag.desktop_directory.clone()) else {
            return false;
        };
        self.receive_file_drop(button, Destination::Move(path), DndAction::Move)
    }

    pub fn receive_dock_file_drop(&mut self, button: ButtonEvent, target: FileDropTarget) -> bool {
        let action = if target.moves_files() {
            DndAction::Move
        } else {
            DndAction::Copy
        };
        self.receive_file_drop(button, Destination::Dock(target), action)
    }

    fn receive_file_drop(
        &mut self,
        button: ButtonEvent,
        destination: Destination,
        action: DndAction,
    ) -> bool {
        if self.lock.locked() || self.file_drag.receiving || !self.accepts_action(action) {
            return false;
        }
        let Some(source) = self.file_drag.incoming.take().filter(Resource::is_alive) else {
            return false;
        };
        let release = self.file_drag.release.clone();
        self.file_drag.generation = self
            .file_drag
            .generation
            .checked_add(1)
            .expect("file drag generation exhausted");
        let generation = self.file_drag.generation;
        let result = TransferPermit::acquire()
            .and_then(|permit| UnixStream::pair().map(|pair| (permit, pair)))
            .and_then(|(permit, (reader, writer))| {
                std::thread::Builder::new()
                    .name("desktop-file-move".into())
                    .spawn(move || {
                        let result = read_text(reader, MAX_CLIPBOARD_BYTES, URI_READ_TIMEOUT);
                        drop(permit);
                        let _ = release.send((generation, button, destination, result));
                    })?;
                // GTK can deliver the selection asynchronously. Keep the Wayland
                // source alive until it has written the payload and closed the FD.
                source.send(URI_LIST.into(), std::os::fd::AsFd::as_fd(&writer));
                Ok(())
            });
        match result {
            Ok(()) => {
                self.file_drag.receiving = true;
                self.dirty |= self.file_drag.client_icon.take().is_some();
                true
            }
            Err(error) => {
                tracing::warn!(%error, "Unable to receive desktop file drop");
                false
            }
        }
    }
}

fn send_uris(uris: Arc<String>, message: &'static str) -> io::Result<OwnedFd> {
    if uris.is_empty() {
        return Err(io::Error::other("Пустой или слишком большой список файлов"));
    }
    let permit = TransferPermit::acquire()?;
    let (reader, writer) = UnixStream::pair()?;
    gio::spawn_blocking(move || {
        let _permit = permit;
        if let Err(error) = write_selection(writer.into(), uris.as_bytes()) {
            tracing::warn!(%error, "{message}");
        }
    });
    Ok(reader.into())
}

impl ClientDndGrabHandler for Session {
    fn started(
        &mut self,
        source: Option<WlDataSource>,
        icon: Option<WlSurface>,
        _seat: Seat<Self>,
    ) {
        if self.lock.locked() {
            return;
        }
        self.file_drag.client_icon = icon.map(|icon| (icon, Point::default()));
        self.dirty |= self.file_drag.client_icon.is_some();
        self.file_drag.target_action = DndAction::None;
        self.file_drag.desktop_directory = crate::system::desktop::directory();
        self.file_drag.incoming = source.filter(|source| {
            with_source_metadata(source, |metadata| {
                metadata
                    .dnd_action
                    .intersects(DndAction::Move | DndAction::Copy)
                    && metadata.mime_types.iter().any(|mime| mime == URI_LIST)
            })
            .unwrap_or(false)
        });
    }

    fn dropped(&mut self, _target: Option<WlSurface>, _validated: bool, _seat: Seat<Self>) {
        self.dirty |= self.file_drag.client_icon.take().is_some();
        self.file_drag.incoming = None;
        self.file_drag.desktop_directory = None;
        self.file_drag.target_action = DndAction::None;
        self.shell.dock.reset_pointer();
        self.dirty = true;
    }
}

impl ServerDndGrabHandler for Session {
    fn dropped(&mut self, _seat: Seat<Self>) {
        self.dirty |= self.file_drag.desktop_icon.take().is_some();
    }

    fn send(&mut self, mime: String, fd: OwnedFd, _seat: Seat<Self>) {
        if !self.lock.locked()
            && mime == URI_LIST
            && let Some(uri) = self.file_drag.outgoing.clone()
        {
            let Ok(permit) = TransferPermit::acquire() else {
                return;
            };
            gio::spawn_blocking(move || {
                let _permit = permit;
                if let Err(error) = write_selection(fd, uri.as_bytes()) {
                    tracing::debug!(%error, "Unable to send desktop file URI");
                }
            });
        }
    }

    fn cancelled(&mut self, _seat: Seat<Self>) {
        self.file_drag.outgoing = None;
    }

    fn finished(&mut self, _seat: Seat<Self>) {
        self.file_drag.outgoing = None;
    }
}
