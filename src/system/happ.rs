use std::{
    ffi::OsString,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

use gio::glib::{self, KeyFile, KeyFileFlags};
use tempfile::TempDir;

use super::applications::desktop_entry;

pub struct Happ {
    directory: TempDir,
}

impl Happ {
    pub fn register() -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let Some(entry) = desktop_entry("Happ") else {
            return Ok(None);
        };
        // This integration applies to the installed Linux package with its Qt platform preference.
        const EXECUTABLE: &str = "/opt/happ/bin/Happ";
        if fs::canonicalize("/usr/bin/happ").ok().as_deref() != Some(Path::new(EXECUTABLE)) {
            return Ok(None);
        }
        let keys = KeyFile::new();
        keys.load_from_file(entry, KeyFileFlags::KEEP_TRANSLATIONS)?;
        let exec = keys.string("Desktop Entry", "Exec")?;
        let Some(arguments) = exec
            .strip_prefix(EXECUTABLE)
            .filter(|args| args.is_empty() || args.starts_with(' '))
        else {
            return Ok(None);
        };
        keys.set_string("Desktop Entry", "Exec", &format!("happ{arguments}"));

        let directory = tempfile::Builder::new()
            .prefix("uwu-happ-")
            .tempdir_in(glib::user_runtime_dir())?;
        let wrapper = directory.path().join("happ");
        fs::write(
            &wrapper,
            format!("#!/bin/sh\nexec {EXECUTABLE} -platform wayland \"$@\"\n"),
        )?;
        fs::set_permissions(wrapper, fs::Permissions::from_mode(0o700))?;
        let applications = directory.path().join("applications");
        fs::create_dir(&applications)?;
        fs::write(applications.join("Happ.desktop"), keys.to_data())?;
        Ok(Some(Self { directory }))
    }

    pub fn desktop_entry(&self) -> PathBuf {
        self.directory.path().join("applications/Happ.desktop")
    }

    pub fn apply(&self, command: &mut Command) {
        for (variable, fallback) in [
            ("PATH", ""),
            ("XDG_DATA_DIRS", "/usr/local/share:/usr/share"),
        ] {
            let current = command
                .get_envs()
                .find(|(key, _)| *key == variable)
                .and_then(|(_, value)| value.map(OsString::from))
                .or_else(|| std::env::var_os(variable))
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| OsString::from(fallback));
            let joined =
                std::env::join_paths(std::iter::once(self.directory.path().to_path_buf()).chain(
                    std::env::split_paths(&current).filter(|path| !path.as_os_str().is_empty()),
                ));
            match joined {
                Ok(value) => {
                    command.env(variable, value);
                }
                Err(error) => {
                    tracing::warn!(%error, variable, "Unable to register HAPP launch environment")
                }
            }
        }
    }
}
