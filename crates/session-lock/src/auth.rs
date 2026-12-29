//! One-shot asynchronous PAM helper supervisor. The caller supplies the
//! read end of a private password pipe and closes the write end. No
//! password bytes enter this worker; no secret is placed in argv/env.
//! Only the native lock's trusted owner may use the result.

use crate::{Attempt, AuthResult};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    process::{Pid, PidfdFlags, pidfd_open},
};
use std::{
    io,
    os::{
        fd::OwnedFd,
        unix::{fs::MetadataExt, net::UnixStream},
    },
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

const HELPER: &str = "/usr/lib/uwu-os/uwu-lock-auth";
const TIMEOUT: Duration = Duration::from_secs(35);

/// Dropping the owner closes the cancellation socket. The worker kills
/// and reaps the process, then sends a single completion. The compositor
/// never joins or waits on PAM. A new attempt must wait for that result.
pub struct Worker {
    _cancel: UnixStream,
}

impl Worker {
    pub fn start(
        token: Attempt,
        input: OwnedFd,
        completed: impl FnOnce(Attempt, AuthResult) + Send + 'static,
    ) -> io::Result<Self> {
        let (cancel, receiver) = UnixStream::pair()?;
        thread::Builder::new()
            .name("session-lock-auth".into())
            .spawn(move || {
                let result = if trusted_helper(Path::new(HELPER)) {
                    let mut command = Command::new(HELPER);
                    command
                        .env_clear()
                        .env("PATH", "/usr/bin:/bin")
                        .stdin(Stdio::from(input))
                        .stdout(Stdio::null())
                        .stderr(Stdio::null());
                    supervise(command, &receiver, TIMEOUT)
                } else {
                    AuthResult::Failed
                };
                completed(token, result);
            })?;
        Ok(Self { _cancel: cancel })
    }
}

pub fn available() -> bool {
    trusted_helper(Path::new(HELPER))
}

fn trusted_helper(path: &Path) -> bool {
    // Installed by the package manager, not configurable by the UI.
    // Refuse symlinks, writable-by-others or privileged executable bits.
    std::fs::symlink_metadata(path).is_ok_and(|metadata| {
        metadata.is_file()
            && metadata.uid() == 0
            && metadata.mode() & 0o6022 == 0
            && metadata.mode() & 0o111 != 0
    })
}

fn classify(status: ExitStatus) -> AuthResult {
    match status.code() {
        Some(0) => AuthResult::Authenticated,
        Some(1) => AuthResult::Denied,
        _ => AuthResult::Failed,
    }
}

/// A child is owned until reaped, including error paths and cancellation.
/// Do not signal a reaped PID (it could already have been reused).
struct ChildGuard(Option<Child>);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn supervise(mut command: Command, cancel: &UnixStream, timeout: Duration) -> AuthResult {
    let deadline = Instant::now() + timeout;
    // Do not spawn if the caller cancelled before the worker got scheduled.
    if cancelled(cancel) != Some(false) {
        return AuthResult::Cancelled;
    }
    let Ok(child) = command.spawn() else {
        return AuthResult::Failed;
    };
    let mut child = ChildGuard(Some(child));
    let Some(pid) = Pid::from_raw(child.0.as_ref().unwrap().id() as i32) else {
        return AuthResult::Failed;
    };
    let Ok(pidfd) = pidfd_open(pid, PidfdFlags::empty()) else {
        // Old kernels or resource exhaustion: fail closed rather than
        // start a polling loop or risk a reused numeric PID.
        return AuthResult::Failed;
    };
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return AuthResult::Failed;
        }
        let timeout = Timespec {
            tv_sec: left.as_secs() as _,
            tv_nsec: left.subsec_nanos() as _,
        };
        let mut fds = [
            PollFd::new(cancel, PollFlags::IN),
            PollFd::new(&pidfd, PollFlags::IN),
        ];
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) => return AuthResult::Failed,
            Err(error) if error == rustix::io::Errno::INTR => continue,
            Err(_) => return AuthResult::Failed,
            Ok(_) => {}
        }
        // Cancellation wins even if the helper exited simultaneously.
        if !fds[0].revents().is_empty() {
            return AuthResult::Cancelled;
        }
        if fds[1].revents().contains(PollFlags::IN) {
            let status = child.0.as_mut().unwrap().wait();
            if let Ok(status) = status {
                child.0 = None;
                return classify(status);
            }
            return AuthResult::Failed;
        }
        if !fds[1].revents().is_empty() {
            return AuthResult::Failed;
        }
    }
}

fn cancelled(cancel: &UnixStream) -> Option<bool> {
    let mut fds = [PollFd::new(cancel, PollFlags::IN)];
    let zero = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    loop {
        match poll(&mut fds, Some(&zero)) {
            Ok(_) => return Some(!fds[0].revents().is_empty()),
            Err(error) if error == rustix::io::Errno::INTR => continue,
            Err(_) => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", script])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    #[test]
    fn classifies_real_child_exit_without_host_authentication() {
        let (_owner, cancel) = UnixStream::pair().unwrap();
        for (script, expected) in [
            ("exit 0", AuthResult::Authenticated),
            ("exit 1", AuthResult::Denied),
            ("exit 2", AuthResult::Failed),
            ("kill -TERM $$", AuthResult::Failed),
        ] {
            assert_eq!(
                supervise(command(script), &cancel, Duration::from_secs(5)),
                expected
            );
        }
    }

    #[test]
    fn cancellation_and_timeout_fail_closed() {
        let (owner, cancel) = UnixStream::pair().unwrap();
        drop(owner);
        assert_eq!(
            supervise(command("exit 0"), &cancel, Duration::from_secs(5)),
            AuthResult::Cancelled
        );
        let (owner, cancel) = UnixStream::pair().unwrap();
        let signal = thread::spawn(move || {
            thread::sleep(Duration::from_millis(30));
            drop(owner);
        });
        assert_eq!(
            supervise(command("exec sleep 20"), &cancel, Duration::from_secs(5)),
            AuthResult::Cancelled
        );
        signal.join().unwrap();
        let (_owner, cancel) = UnixStream::pair().unwrap();
        assert_eq!(
            supervise(command("exec sleep 20"), &cancel, Duration::from_millis(50)),
            AuthResult::Failed
        );
    }
}
