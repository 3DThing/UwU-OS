use std::{
    io,
    os::unix::{fs::PermissionsExt, net::UnixDatagram},
    path::{Path, PathBuf},
};

fn path(display: &Path) -> io::Result<PathBuf> {
    let display = if display.is_absolute() {
        display.to_owned()
    } else {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .ok_or_else(|| io::Error::other("XDG_RUNTIME_DIR не задан"))?;
        Path::new(&runtime).join(display)
    };
    let mut name = display.into_os_string();
    name.push(".screenshot");
    Ok(name.into())
}

pub struct Listener {
    pub socket: UnixDatagram,
    path: PathBuf,
}

impl Listener {
    pub fn bind(display: &Path) -> io::Result<Self> {
        let path = path(display)?;
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let listener = Self {
            socket: UnixDatagram::bind(&path)?,
            path,
        };
        std::fs::set_permissions(&listener.path, std::fs::Permissions::from_mode(0o600))?;
        listener.socket.set_nonblocking(true)?;
        Ok(listener)
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

pub fn open() -> io::Result<()> {
    let display = std::env::var_os("WAYLAND_DISPLAY")
        .ok_or_else(|| io::Error::other("Запустите UwU Screenshot в сессии UwU OS"))?;
    let socket = UnixDatagram::unbound()?;
    socket.send_to(b"open", path(Path::new(&display))?)?;
    Ok(())
}
