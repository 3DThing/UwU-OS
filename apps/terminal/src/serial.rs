//! Serial I/O runs in a child attached to the tab's VTE PTY.
use std::{
    ffi::OsString,
    io::{self, Write},
    os::fd::AsRawFd,
};

use serialport::{DataBits, FlowControl, Parity, StopBits};

pub const BITS: [(&str, DataBits); 4] = [
    ("8", DataBits::Eight),
    ("7", DataBits::Seven),
    ("6", DataBits::Six),
    ("5", DataBits::Five),
];
pub const PARITY: [(&str, Parity); 3] = [
    ("Нет", Parity::None),
    ("Чёт", Parity::Even),
    ("Нечёт", Parity::Odd),
];
pub const STOP: [(&str, StopBits); 2] = [("1", StopBits::One), ("2", StopBits::Two)];
pub const FLOW: [(&str, FlowControl); 3] = [
    ("Нет", FlowControl::None),
    ("RTS/CTS", FlowControl::Hardware),
    ("XON/XOFF", FlowControl::Software),
];

pub fn run(args: &[OsString]) -> Result<(), Box<dyn std::error::Error>> {
    let [port, baud, bits, parity, stop, flow, timestamps] = args else {
        return Err(io::Error::other("Некорректные параметры UART").into());
    };
    let number =
        |value: &OsString| -> Result<usize, _> { value.to_string_lossy().parse::<usize>() };
    let baud = u32::try_from(number(baud)?)?;
    let invalid = || io::Error::other("Некорректные параметры UART");
    let device = serialport::new(port.to_str().ok_or_else(invalid)?, baud)
        .data_bits(BITS.get(number(bits)?).ok_or_else(invalid)?.1)
        .parity(PARITY.get(number(parity)?).ok_or_else(invalid)?.1)
        .stop_bits(STOP.get(number(stop)?).ok_or_else(invalid)?.1)
        .flow_control(FLOW.get(number(flow)?).ok_or_else(invalid)?.1)
        .open_native()?;
    let fd = device.as_raw_fd();
    check(unsafe {
        libc::fcntl(
            fd,
            libc::F_SETFL,
            check(libc::fcntl(fd, libc::F_GETFL))? | libc::O_NONBLOCK,
        )
    })?;

    // This process owns the PTY, so its line discipline can pass binary input intact.
    let mut tty = std::mem::MaybeUninit::uninit();
    check(unsafe { libc::tcgetattr(0, tty.as_mut_ptr()) })?;
    let mut tty = unsafe { tty.assume_init() };
    unsafe { libc::cfmakeraw(&mut tty) };
    check(unsafe { libc::tcsetattr(0, libc::TCSANOW, &tty) })?;
    println!("{} · {baud} бод\r", port.to_string_lossy());

    let timestamps = timestamps == "1";
    let mut at_start = true;
    let mut outgoing = Vec::new();
    let mut offset = 0;
    let mut bytes = [0u8; 4096];
    let mut stdout = io::stdout().lock();
    loop {
        let sending = offset < outgoing.len();
        let mut poll = [
            libc::pollfd {
                fd: 0,
                events: if sending { 0 } else { libc::POLLIN },
                revents: 0,
            },
            libc::pollfd {
                fd,
                events: libc::POLLIN | if sending { libc::POLLOUT } else { 0 },
                revents: 0,
            },
        ];
        if unsafe { libc::poll(poll.as_mut_ptr(), 2, -1) } < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error.into());
        }
        if poll[0].revents & (libc::POLLHUP | libc::POLLERR) != 0 {
            return Ok(());
        }
        if poll[1].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
            return Err(io::Error::other("Последовательный порт отключён").into());
        }
        if poll[0].revents & libc::POLLIN != 0 {
            let count = match read(0, &mut bytes) {
                Ok(count) => count,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                    ) =>
                {
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            if count == 0 {
                return Ok(());
            }
            outgoing.clear();
            outgoing.extend_from_slice(&bytes[..count]);
            offset = 0;
        }
        if poll[1].revents & libc::POLLOUT != 0 {
            let rest = &outgoing[offset..];
            let written = unsafe { libc::write(fd, rest.as_ptr().cast(), rest.len()) };
            offset += io_count(written)?;
        }
        if poll[1].revents & libc::POLLIN != 0 {
            let count = match read(fd, &mut bytes) {
                Ok(count) => count,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                    ) =>
                {
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            for line in bytes[..count].split_inclusive(|byte| *byte == b'\n') {
                if timestamps && at_start {
                    write!(stdout, "[{}]  ", chrono::Local::now().format("%H:%M:%S"))?;
                }
                // VTE expects CRLF for a line break that returns to the first column.
                if line.ends_with(b"\n") {
                    stdout.write_all(&line[..line.len() - 1])?;
                    stdout.write_all(b"\r\n")?;
                    at_start = true;
                } else {
                    stdout.write_all(line)?;
                    at_start = false;
                }
            }
            stdout.flush()?;
        }
    }
}

fn check(result: i32) -> io::Result<i32> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

fn io_count(result: isize) -> io::Result<usize> {
    if result >= 0 {
        return Ok(result as usize);
    }
    let error = io::Error::last_os_error();
    match error.kind() {
        io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock => Ok(0),
        _ => Err(error),
    }
}

fn read(fd: i32, bytes: &mut [u8]) -> io::Result<usize> {
    let result = unsafe { libc::read(fd, bytes.as_mut_ptr().cast(), bytes.len()) };
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result as usize)
    }
}
