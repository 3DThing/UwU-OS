//! Private channel inherited only by the built-in monitor.
//! Fixed request: pid (i32), token (u64). Token zero is a lookup.
//! v2: PID with token MAX subscribes to visibility. Server frames are
//! u64: MAX hidden, MAX-1 visible, zero refused, otherwise dock ID + 1.
use super::Session;
use smithay::reexports::{
    calloop::{Interest, LoopHandle, Mode, PostAction, generic::Generic},
    wayland_server::Resource,
};
use std::{
    io::{self, Read, Write},
    os::{fd::OwnedFd, unix::net::UnixStream},
};

#[derive(Default)]
pub(super) struct Subscribers(Vec<(i32, std::rc::Weak<UnixStream>)>);
impl Subscribers {
    pub(super) fn update(
        &mut self,
        display: &smithay::reexports::wayland_server::DisplayHandle,
        window: &super::Window,
        hidden: bool,
    ) {
        if self.0.is_empty() {
            return;
        }
        let Some(client) = window.toplevel().and_then(|t| t.wl_surface().client()) else {
            return;
        };
        let Ok(credentials) = client.get_credentials(display) else {
            return;
        };
        let frame = if hidden { u64::MAX } else { u64::MAX - 1 };
        self.0.retain(|(pid, weak)| {
            let Some(stream) = weak.upgrade() else {
                return false;
            };
            if *pid == credentials.pid && (&*stream).write_all(&frame.to_le_bytes()).is_err() {
                let _ = stream.shutdown(std::net::Shutdown::Both);
                return false;
            }
            true
        });
    }
}
pub(crate) fn connect(handle: &LoopHandle<'static, Session>) -> Option<OwnedFd> {
    let (server, client) = UnixStream::pair().ok()?;
    server.set_nonblocking(true).ok()?;
    let visibility = std::rc::Rc::new(server.try_clone().ok()?);
    let mut subscribed = false;
    let mut request = [0; 12];
    let mut filled = 0;
    handle
        .insert_source(
            Generic::new(server, Interest::READ, Mode::Level),
            move |_, source, state| {
                let mut socket: &UnixStream = source;
                match socket.read(&mut request[filled..]) {
                    Ok(0) => return Ok(PostAction::Remove),
                    Ok(n) => filled += n,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        return Ok(PostAction::Continue);
                    }
                    Err(_) => return Ok(PostAction::Remove),
                }
                if filled == request.len() {
                    filled = 0;
                    let pid = i32::from_le_bytes(request[..4].try_into().unwrap());
                    let token = u64::from_le_bytes(request[4..].try_into().unwrap());
                    if token == u64::MAX && !subscribed {
                        state
                            .monitor_visibility
                            .0
                            .retain(|(_, s)| s.strong_count() > 0);
                        state
                            .monitor_visibility
                            .0
                            .push((pid, std::rc::Rc::downgrade(&visibility)));
                        subscribed = true;
                        return Ok(PostAction::Continue);
                    }
                    let answer = state.monitor_window(pid, token);
                    if socket.write_all(&answer.to_le_bytes()).is_err() {
                        return Ok(PostAction::Remove);
                    }
                }
                Ok(PostAction::Continue)
            },
        )
        .ok()?;
    Some(client.into())
}
impl Session {
    fn monitor_window(&self, pid: i32, token: u64) -> u64 {
        if pid <= 1 || self.lock.locked() || self.sleep.quiescing() {
            return 0;
        }
        let mut matches = self.dock_windows.iter().filter_map(|entry| {
            let surface = entry.window.toplevel()?.wl_surface();
            let credentials = surface.client()?.get_credentials(&self.display).ok()?;
            (credentials.pid == pid && credentials.uid == rustix::process::getuid().as_raw())
                .then_some(entry.id)
        });
        let Some(id) = matches.next() else { return 0 };
        if matches.next().is_some() || token != 0 && token != id + 1 {
            return 0;
        }
        if token != 0 {
            self.close_dock_window(id)
        }
        id + 1
    }
}
