//! Trusted input and authentication owner. The shell sees only masked length/status.
use super::Session;
use crate::shell::session_lock::{Focus, Status};
use rustix::{
    mm::{self, MapFlags, ProtFlags},
    pipe::{PipeFlags, pipe_with},
};
use smithay::{
    desktop::Window,
    reexports::calloop::{
        RegistrationToken, channel,
        timer::{TimeoutAction, Timer},
    },
};
use std::{
    io::{self, Write},
    os::fd::OwnedFd,
    ptr::NonNull,
    time::Instant,
};
use uwu_session_lock::{
    Attempt, AuthResult, Completion, StartError,
    auth::{self, Worker},
};

const CAPACITY: usize = 512;

/// Dedicated anonymous mapping: no password reallocations, swap or core dumps.
struct Secret {
    ptr: NonNull<u8>,
    len: usize,
    overflow: bool,
}
impl Secret {
    fn new() -> io::Result<Self> {
        let raw = unsafe {
            mm::mmap_anonymous(
                std::ptr::null_mut(),
                CAPACITY,
                ProtFlags::READ | ProtFlags::WRITE,
                MapFlags::PRIVATE,
            )?
        };
        let secret = Self {
            ptr: NonNull::new(raw.cast()).expect("anonymous mapping"),
            len: 0,
            overflow: false,
        };
        unsafe {
            mm::mlock(raw, CAPACITY)?;
            mm::madvise(raw, CAPACITY, mm::Advice::LinuxDontDump)?;
        }
        Ok(secret)
    }
    fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }
    fn push(&mut self, ch: char) {
        if ch.is_control() || self.overflow {
            return;
        }
        if self.len + ch.len_utf8() > CAPACITY {
            self.overflow = true;
            return;
        }
        let count = ch.len_utf8();
        let target =
            unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr().add(self.len), count) };
        ch.encode_utf8(target);
        self.len += count;
    }
    fn erase_to(&mut self, len: usize) {
        for i in len..self.len {
            unsafe {
                self.ptr.as_ptr().add(i).write_volatile(0);
            }
        }
        self.len = len;
    }
    fn pop(&mut self) {
        if let Some((index, _)) = std::str::from_utf8(self.bytes())
            .ok()
            .and_then(|s| s.char_indices().next_back())
        {
            self.erase_to(index);
        }
    }
    fn clear(&mut self) {
        self.erase_to(0);
        self.overflow = false;
    }
    fn count(&self) -> usize {
        std::str::from_utf8(self.bytes()).map_or(0, |s| s.chars().count())
    }
    fn take_pipe(&mut self) -> io::Result<OwnedFd> {
        // At most 512 bytes, below Linux PIPE_BUF, in an empty private pipe.
        if self.overflow {
            self.clear();
            return Err(io::Error::other("Password exceeds 512 bytes"));
        }
        let result = (|| {
            let (read, write) = pipe_with(PipeFlags::CLOEXEC)?;
            std::fs::File::from(write).write_all(self.bytes())?;
            Ok(read)
        })();
        self.clear();
        result
    }
}
impl Drop for Secret {
    fn drop(&mut self) {
        self.clear();
        unsafe {
            let _ = mm::munlock(self.ptr.as_ptr().cast(), CAPACITY);
            let _ = mm::munmap(self.ptr.as_ptr().cast(), CAPACITY);
        }
    }
}

#[derive(Default)]
pub(crate) struct NativeLock {
    secret: Option<Secret>,
    worker: Option<Worker>,
    attempt: Option<Attempt>,
    completion: Option<channel::Sender<(Attempt, AuthResult)>>,
    previous_focus: Option<Window>,
    generation: Option<(u64, u64)>,
    pub(crate) button_down: bool,
    pub(crate) layout_down: bool,
    animation_timer: Option<(RegistrationToken, Instant)>,
    visible: bool,
}
impl Session {
    pub(crate) fn attach_lock_auth(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        let (send, receive) = channel::channel();
        self.loop_handle()
            .insert_source(receive, |event, _, state| {
                if let channel::Event::Msg((token, result)) = event {
                    state.complete_lock_auth(token, result);
                }
            })
            .map_err(|error| error.error)?;
        self.native_lock.completion = Some(send);
        Ok(())
    }
    pub(crate) fn begin_native_lock(&mut self) -> bool {
        self.start_native_lock(false)
    }
    pub(crate) fn lock_for_sleep(&mut self) -> bool {
        self.start_native_lock(true)
    }
    fn start_native_lock(&mut self, mandatory: bool) -> bool {
        if !self.sleep.native_backend {
            return false;
        }
        if self.lock.locked() {
            return true;
        }
        if !auth::available() || self.native_lock.completion.is_none() {
            tracing::warn!("Native lock unavailable: installed PAM helper required");
            if !mandatory {
                return false;
            }
        }
        let secret = match Secret::new() {
            Ok(secret) => Some(secret),
            Err(error) => {
                tracing::warn!(%error, "Cannot allocate protected password memory");
                if !mandatory {
                    return false;
                }
                None
            }
        };
        let focus = self.seat.get_keyboard().and_then(|keyboard| {
            keyboard
                .current_focus()
                .map(smithay::reexports::wayland_server::protocol::wl_surface::WlSurface::from)
        });
        self.native_lock.previous_focus = self
            .space
            .elements()
            .find(|window| {
                use smithay::wayland::seat::WaylandFocus;
                focus.is_some() && window.wl_surface().as_deref() == focus.as_ref()
            })
            .cloned();
        if !self.lock.begin([], self.native_seat_active) {
            return false;
        }
        self.native_lock.secret = secret;
        self.native_lock.generation = Some(self.lock.generation());
        self.native_lock.button_down = false;
        self.native_lock.layout_down = false;
        self.native_lock.visible = false;
        self.lock_view = Default::default();
        self.sync_lock_caps();
        // Isolate immediately, before the next Wayland/input dispatch; DRM
        // independently invalidates pending frames and native capture state.
        self.isolate_lock_clients();
        self.dirty = true;
        true
    }
    fn set_lock_status(&mut self, status: Status) {
        let count = self.native_lock.secret.as_ref().map_or(0, Secret::count);
        self.dirty |= self.lock_view.update(status, count, Instant::now());
    }

    pub(crate) fn sync_lock_caps(&mut self) {
        let caps = self
            .seat
            .get_keyboard()
            .is_some_and(|keyboard| keyboard.modifier_state().caps_lock);
        if self.lock_view.caps_lock != caps {
            self.lock_view.caps_lock = caps;
            self.dirty = true;
        }
    }

    pub(crate) fn lock_focus_password(&mut self) {
        if !self.lock.protected() || self.lock_view.status == Status::Checking {
            return;
        }
        self.lock_view.focus = Focus::Password;
        self.lock_view.activate(Instant::now());
        self.dirty = true;
    }

    pub(crate) fn lock_tab(&mut self) {
        if !self.lock.protected() || !self.lock_view.button_enabled() {
            return;
        }
        self.lock_view.focus = match self.lock_view.focus {
            Focus::Password => Focus::Unlock,
            Focus::Unlock => Focus::Password,
        };
        self.lock_view.activate(Instant::now());
        self.dirty = true;
    }

    /// Single cancellable deadline shared by all lock animations and heads.
    /// No source is retained in idle, sleep, on VT loss or after unlock.
    pub(crate) fn schedule_lock_animation(&mut self) {
        if !self.shell.tray.power_mode.effects() {
            self.lock_view.stop_motion();
        }
        let deadline = if self.lock.protected() && !self.sleep.quiescing() {
            self.lock_view.next_frame(Instant::now())
        } else {
            None
        };
        if self.native_lock.animation_timer.as_ref().map(|(_, at)| *at) == deadline {
            return;
        }
        let handle = self.loop_handle();
        if let Some((token, _)) = self.native_lock.animation_timer.take() {
            handle.remove(token);
        }
        if let Some(at) = deadline {
            match handle.insert_source(Timer::from_deadline(at), |_, _, state| {
                state.native_lock.animation_timer = None;
                if state.lock.protected() && !state.sleep.quiescing() {
                    state.dirty = true;
                }
                TimeoutAction::Drop
            }) {
                Ok(token) => self.native_lock.animation_timer = Some((token, at)),
                Err(error) => {
                    tracing::warn!(error = %error.error, "Unable to arm lock animation");
                    self.lock_view.stop_motion();
                    self.dirty = true;
                }
            }
        }
    }

    pub(crate) fn maintain_lock(&mut self) {
        if !self.lock.locked() {
            return;
        }
        let generation = self.lock.generation();
        let changed = self.native_lock.generation.replace(generation) != Some(generation);
        if changed || !self.lock.protected() || self.sleep.quiescing() {
            if let Some(secret) = &mut self.native_lock.secret {
                secret.clear();
            }
            self.native_lock.button_down = false;
            self.native_lock.layout_down = false;
            self.native_lock.visible = false;
            if self.native_lock.attempt.is_some() {
                self.lock.invalidate_attempt();
                self.native_lock.worker.take();
                self.set_lock_status(Status::Checking);
            } else {
                self.set_lock_status(Status::Ready);
            }
            self.lock_view.stop_motion();
        } else {
            if !self.native_lock.visible {
                self.native_lock.visible = true;
                self.lock_view.activate(Instant::now());
                self.sync_lock_caps();
                self.dirty = true;
            }
            if let Some(token) = self.native_lock.attempt
                && !self.lock.attempt_eligible(token)
            {
                self.native_lock.worker.take();
            }
        }
    }
    pub(crate) fn lock_edit(&mut self, ch: Option<char>, clear: bool) {
        if !self.lock.protected() || self.sleep.quiescing() || self.native_lock.attempt.is_some() {
            return;
        }
        self.lock_focus_password();
        if self.native_lock.secret.is_none() {
            match Secret::new() {
                Ok(secret) => self.native_lock.secret = Some(secret),
                Err(_) => {
                    self.set_lock_status(Status::Failed);
                    return;
                }
            }
        }
        if let Some(secret) = &mut self.native_lock.secret {
            if clear {
                secret.clear();
            } else if let Some(ch) = ch {
                secret.push(ch);
            } else {
                secret.pop();
            }
        }
        let overflow = self.native_lock.secret.as_ref().is_some_and(|s| s.overflow);
        self.set_lock_status(if overflow {
            Status::Failed
        } else {
            Status::Ready
        });
    }
    pub(crate) fn submit_lock_auth(&mut self) {
        if self.sleep.quiescing() || self.native_lock.secret.as_ref().is_none_or(|s| s.len == 0) {
            return;
        }
        if self.native_lock.secret.as_ref().is_some_and(|s| s.overflow) {
            if let Some(secret) = &mut self.native_lock.secret {
                secret.clear();
            }
            self.set_lock_status(Status::Failed);
            return;
        }
        let token = match self.lock.request_auth(Instant::now()) {
            Ok(token) => token,
            Err(StartError::RetryAfter(_)) => {
                self.set_lock_status(Status::Wait);
                return;
            }
            Err(_) => return,
        };
        self.native_lock.attempt = Some(token);
        let result = (|| {
            let input = self
                .native_lock
                .secret
                .as_mut()
                .expect("lock secret")
                .take_pipe()?;
            let sender = self
                .native_lock
                .completion
                .clone()
                .ok_or_else(|| io::Error::other("Missing auth channel"))?;
            Worker::start(token, input, move |token, result| {
                let _ = sender.send((token, result));
            })
        })();
        match result {
            Ok(worker) => {
                self.native_lock.worker = Some(worker);
                self.set_lock_status(Status::Checking);
            }
            Err(error) => {
                tracing::warn!(%error, "Unable to start lock authentication");
                self.complete_lock_auth(token, AuthResult::Failed);
            }
        }
    }
    fn complete_lock_auth(&mut self, token: Attempt, result: AuthResult) {
        if self.native_lock.attempt != Some(token) {
            return;
        }
        if self.sleep.quiescing() {
            self.lock.invalidate_attempt();
        }
        self.native_lock.worker.take();
        self.native_lock.attempt = None;
        if let Some(secret) = &mut self.native_lock.secret {
            secret.clear();
        }
        match self
            .lock
            .authentication_completed(token, result, Instant::now())
        {
            Completion::Unlocked => {
                self.native_lock.secret = None;
                self.native_lock.generation = None;
                self.native_lock.button_down = false;
                self.native_lock.layout_down = false;
                self.native_lock.visible = false;
                self.lock_view = Default::default();
                self.restore_sleep_windows();
                let previous = self
                    .native_lock
                    .previous_focus
                    .take()
                    .filter(|window| self.space.elements().any(|mapped| mapped == window));
                self.shell.menu.reset();
                self.focus(previous);
                self.dirty = true;
            }
            Completion::StayedLocked => self.set_lock_status(match result {
                AuthResult::Denied => Status::Denied,
                AuthResult::Failed => Status::Failed,
                _ => Status::Ready,
            }),
            Completion::Stale => {}
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    #[test]
    fn bounded_unicode_password_and_pipe() {
        let mut secret = Secret::new().unwrap();
        secret.push('я');
        secret.push('a');
        assert_eq!(secret.count(), 2);
        secret.pop();
        assert_eq!(secret.bytes(), "я".as_bytes());
        for _ in 0..(CAPACITY - 2) {
            secret.push('x');
        }
        assert_eq!(secret.len, CAPACITY);
        let mut pipe = std::fs::File::from(secret.take_pipe().unwrap());
        assert_eq!(secret.count(), 0);
        let mut received = Vec::new();
        pipe.read_to_end(&mut received).unwrap();
        assert_eq!(received.len(), CAPACITY);
        assert!(received.starts_with("я".as_bytes()));
        for _ in 0..=CAPACITY {
            secret.push('x');
        }
        assert!(secret.take_pipe().is_err());
        assert_eq!(secret.len, 0);
    }
}
