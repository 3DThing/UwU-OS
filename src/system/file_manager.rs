use std::{error::Error, ffi::OsString, fs, process::Command};

use gio::glib;
use tempfile::TempDir;

use super::launch::{FILES_APP_ID, FILES_PROGRAM, TERMINAL_APP_ID, TERMINAL_PROGRAM};

const ENTRY: &str = include_str!("../../apps/files/org.uwuos.Files.desktop");

pub struct FileManager {
    _registry: TempDir,
    data_dirs: OsString,
    path: OsString,
}

impl FileManager {
    pub fn register() -> Result<Self, Box<dyn Error>> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let executable = std::env::current_exe()?.with_file_name(FILES_PROGRAM);
        let path = std::env::join_paths(
            executable
                .parent()
                .filter(|_| executable.is_file())
                .map(std::path::Path::to_path_buf)
                .into_iter()
                .chain(std::env::split_paths(&path)),
        )?;
        if !std::env::split_paths(&path).any(|directory| directory.join(FILES_PROGRAM).is_file()) {
            return Err(format!("{FILES_PROGRAM} is not built or installed").into());
        }

        let registry = tempfile::Builder::new()
            .prefix("uwu-applications-")
            .tempdir_in(glib::user_runtime_dir())?;
        let applications = registry.path().join("applications");
        fs::create_dir(&applications)?;
        let desktop = format!("{FILES_APP_ID}.desktop");
        fs::write(applications.join(&desktop), ENTRY)?;
        if std::env::split_paths(&path).any(|directory| directory.join(TERMINAL_PROGRAM).is_file())
        {
            fs::write(
                applications.join(format!("{TERMINAL_APP_ID}.desktop")),
                include_str!("../../apps/terminal/org.uwuos.Terminal.desktop"),
            )?;
            let terminal_defaults = registry.path().join("xdg-terminal-exec");
            fs::create_dir(&terminal_defaults)?;
            fs::write(
                terminal_defaults.join("uwu-xdg-terminals.list"),
                format!("{TERMINAL_APP_ID}.desktop\n"),
            )?;
        }
        let mut cache = format!("[MIME Cache]\ninode/directory={desktop};\n");
        if std::env::split_paths(&path).any(|dir| dir.join("uwu-viewer").is_file()) {
            let id = "org.uwuos.Viewer.desktop";
            let entry = include_str!("../../apps/viewer/org.uwuos.Viewer.desktop");
            fs::write(applications.join(id), entry)?;
            if let Some(types) = entry
                .lines()
                .find_map(|line| line.strip_prefix("MimeType="))
            {
                for mime in types.split_terminator(';') {
                    cache.push_str(&format!("{mime}={id};\n"));
                }
            }
        }
        fs::write(applications.join("mimeinfo.cache"), cache)?;
        let standard_dirs = std::env::var_os("XDG_DATA_DIRS")
            .filter(|dirs| !dirs.is_empty())
            .unwrap_or_else(|| OsString::from("/usr/local/share:/usr/share"));
        let data_dirs = std::env::join_paths(
            std::iter::once(registry.path().to_path_buf())
                .chain(std::env::split_paths(&standard_dirs)),
        )?;

        fs::write(
            applications.join("uwu-mimeapps.list"),
            format!("[Default Applications]\ninode/directory={desktop};\n"),
        )?;
        Ok(Self {
            _registry: registry,
            data_dirs,
            path,
        })
    }

    pub fn apply(&self, command: &mut Command) {
        command
            // xdg-utils uses its generic MIME lookup for desktops it does not recognize.
            .env("DE", "generic")
            .env("XDG_DATA_DIRS", &self.data_dirs)
            .env("PATH", &self.path);
    }
}
