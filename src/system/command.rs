//! Bound short system utilities without polling a sleeping child or blocking on pipes.
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    process::{Pid, PidfdFlags, Signal, kill_process_group, pidfd_open},
};
use std::{
    io::{self, Read, Seek},
    os::unix::process::CommandExt,
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};

pub(super) fn output(command: &mut Command, limit: Duration) -> io::Result<Output> {
    fn capture(mut file: std::fs::File) -> io::Result<Vec<u8>> {
        file.rewind()?;
        let mut data = Vec::new();
        file.take(64 * 1024).read_to_end(&mut data)?;
        Ok(data)
    }
    let out = tempfile::tempfile()?;
    let err = tempfile::tempfile()?;
    let mut child = command
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(out.try_clone()?)
        .stderr(err.try_clone()?)
        .spawn()?;
    let deadline = Instant::now() + limit;
    let pid = Pid::from_raw(child.id() as i32).expect("positive child pid");
    let fd = pidfd_open(pid, PidfdFlags::empty()).ok();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Output {
                status,
                stdout: capture(out)?,
                stderr: capture(err)?,
            });
        }
        let Some(left) = deadline.checked_duration_since(Instant::now()) else {
            let _ = kill_process_group(pid, Signal::KILL);
            let _ = child.kill();
            child.wait()?;
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{:?} timed out", command.get_program()),
            ));
        };
        if let Some(fd) = &fd {
            let time = Timespec::try_from(left).expect("short timeout");
            if poll(&mut [PollFd::new(fd, PollFlags::IN)], Some(&time)).is_ok() {
                continue;
            }
        }
        std::thread::sleep(left.min(Duration::from_millis(10)));
    }
}

#[test]
fn command_status_output_and_deadline() {
    let result = output(
        Command::new("sh").args(["-c", "printf test; exit 2"]),
        Duration::from_secs(2),
    )
    .unwrap();
    assert_eq!(result.status.code(), Some(2));
    assert_eq!(result.stdout, b"test");
    assert_eq!(
        output(Command::new("sleep").arg("4"), Duration::from_millis(30))
            .unwrap_err()
            .kind(),
        io::ErrorKind::TimedOut
    );
}
