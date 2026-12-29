//! Inspect only process metadata at logout. Never replay a command line.
use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf};

#[derive(Serialize, Deserialize)]
pub(crate) struct Resume {
    pub cwd: PathBuf,
    pub thread: String,
}

impl Resume {
    pub fn valid(&self) -> bool {
        self.cwd.is_absolute() && self.cwd.is_dir() && gio::glib::uuid_string_is_valid(&self.thread)
    }
}

fn foreground_terminal(proc: &std::path::Path) -> Option<PathBuf> {
    let stat = fs::read_to_string(proc.join("stat")).ok()?;
    let mut fields = stat.rsplit_once(") ")?.1.split_whitespace();
    let mut parent = fields.nth(1)?.parse::<u32>().ok()?;
    let group = fields.next()?;
    if fields.nth(2)? != group
        || !fs::read_link(proc.join("fd/0"))
            .ok()?
            .starts_with("/dev/pts")
    {
        return None;
    }
    for _ in 0..8 {
        let dir = PathBuf::from(format!("/proc/{parent}"));
        if fs::read_link(dir.join("exe")).ok()? == std::path::Path::new("/usr/bin/xfce4-terminal") {
            return fs::read_link(proc.join("cwd")).ok();
        }
        let stat = fs::read_to_string(dir.join("stat")).ok()?;
        parent = stat
            .rsplit_once(") ")?
            .1
            .split_whitespace()
            .nth(1)?
            .parse()
            .ok()?;
    }
    None
}

pub(crate) fn detect() -> Option<Resume> {
    let root = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| gio::glib::home_dir().join(".codex"))
        .join("sessions");
    let mut cwd = None;
    let mut thread = None;
    for entry in fs::read_dir("/proc").ok()?.flatten() {
        if entry.file_name().to_string_lossy().parse::<u32>().is_err() {
            continue;
        }
        let dir = entry.path();
        if fs::read_to_string(dir.join("comm")).as_deref().ok() != Some("codex\n") {
            continue;
        }
        if let Some(path) = foreground_terminal(&dir)
            && cwd.replace(path).is_some()
        {
            return None;
        }
        // Recent Codex versions keep the rollout open in a shared app server.
        let Ok(files) = fs::read_dir(dir.join("fd")) else {
            continue;
        };
        for fd in files.flatten() {
            let Ok(path) = fs::read_link(fd.path()) else {
                continue;
            };
            if !path.starts_with(&root) {
                continue;
            }
            let Some(name) = path
                .file_name()?
                .to_str()?
                .strip_prefix("rollout-")
                .and_then(|v| v.strip_suffix(".jsonl"))
            else {
                continue;
            };
            let id = name.get(name.len().checked_sub(36)?..)?;
            if thread.as_deref().is_some_and(|old| old != id) {
                return None;
            }
            thread = Some(id.to_owned());
        }
    }
    let resume = Resume {
        cwd: cwd?,
        thread: thread?,
    };
    resume.valid().then_some(resume)
}

#[test]
#[ignore = "requires a live Codex terminal"]
fn live_resume() {
    assert_eq!(
        detect().unwrap().thread,
        std::env::var("CODEX_THREAD_ID").unwrap()
    );
}
