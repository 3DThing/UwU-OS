//! A grant is scoped to the calling logind session and its owner. Only the
//! admin-authenticated helper creates one. systemd-sleep removes all grants.
use std::{
    ffi::{CStr, c_char, c_void},
    path::PathBuf,
};

#[link(name = "systemd")]
unsafe extern "C" {
    fn sd_pid_get_session(pid: i32, session: *mut *mut c_char) -> i32;
    fn sd_session_get_uid(session: *const c_char, uid: *mut u32) -> i32;
    fn sd_session_is_active(session: *const c_char) -> i32;
    fn sd_session_is_remote(session: *const c_char) -> i32;
    fn free(ptr: *mut c_void);
}

pub fn grant() -> Option<PathBuf> {
    let (caller, session) = current()?;
    Some(PathBuf::from(format!(
        "/run/uwu-manual-{caller}-{session}.grant"
    )))
}

pub fn current() -> Option<(u32, String)> {
    let caller = std::env::var("PKEXEC_UID").ok()?.parse::<u32>().ok()?;
    let mut session = std::ptr::null_mut();
    let mut owner = 0;
    // SAFETY: libsystemd allocates a NUL-terminated session ID on success.
    // The string remains valid until free, and only the owned path escapes.
    unsafe {
        if sd_pid_get_session(0, &mut session) < 0 {
            return None;
        }
        let path = (sd_session_get_uid(session, &mut owner) >= 0
            && owner == caller
            && sd_session_is_active(session) > 0
            && sd_session_is_remote(session) == 0)
            .then(|| CStr::from_ptr(session).to_str().ok())
            .flatten()
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric()))
            .map(|s| (caller, s.to_owned()));
        free(session.cast());
        path
    }
}
