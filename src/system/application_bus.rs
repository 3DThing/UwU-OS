//! The application's session bus is independent of any optional tray service.
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
};

pub(crate) struct ApplicationBus {
    daemon: Option<Child>,
    address: String,
}

impl ApplicationBus {
    /// A physical login participates in the existing user bus, including services
    /// started outside Launcher. Never start or stop that shared bus ourselves.
    pub fn native() -> Result<Self, Box<dyn std::error::Error>> {
        let address = zbus::Address::session()?.to_string();
        Ok(Self {
            daemon: None,
            address,
        })
    }

    pub fn start(configure: impl FnOnce(&mut Command)) -> Result<Self, Box<dyn std::error::Error>> {
        let mut command = Command::new("dbus-daemon");
        configure(&mut command);
        let daemon = command
            .args([
                "--session",
                "--nofork",
                "--nopidfile",
                "--address=unix:tmpdir=/tmp",
                "--print-address=1",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut bus = Self {
            daemon: Some(daemon),
            address: String::new(),
        };
        let stdout = bus
            .daemon
            .as_mut()
            .and_then(|daemon| daemon.stdout.take())
            .ok_or("Missing bus address pipe")?;
        BufReader::new(stdout).read_line(&mut bus.address)?;
        bus.address = bus.address.trim().to_owned();
        if bus.address.is_empty() {
            return Err("Application bus returned an empty address".into());
        }
        Ok(bus)
    }

    pub fn is_native(&self) -> bool {
        self.daemon.is_none()
    }

    pub fn address(&self) -> &str {
        &self.address
    }
}

impl Drop for ApplicationBus {
    fn drop(&mut self) {
        if let Some(daemon) = &mut self.daemon {
            let _ = daemon.kill();
            let _ = daemon.wait();
        }
    }
}
