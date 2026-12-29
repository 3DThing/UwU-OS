//! Suspend uses live window IDs. Login matches newly created windows by application.
use super::{Session, windows::Mode, workspaces::Hidden};
use smithay::utils::{Logical, Rectangle};
use std::collections::HashMap;

type Rect = Rectangle<i32, Logical>;

pub(super) struct SavedWindow {
    id: u64,
    workspace: usize,
    geometry: Rect,
    output: Option<(String, Rect)>,
    maximized: bool,
    fullscreen: bool,
    restore: Option<Rect>,
    minimized: bool,
}

fn relocate(mut rect: Rect, old: Option<Rect>, work: Rect) -> Rect {
    if old == Some(work) {
        return rect;
    }
    if let Some(old) = old {
        rect.loc += work.loc - old.loc;
    }
    rect.loc.x = rect
        .loc
        .x
        .clamp(work.loc.x, work.loc.x + (work.size.w - rect.size.w).max(0));
    rect.loc.y = rect
        .loc
        .y
        .clamp(work.loc.y, work.loc.y + (work.size.h - rect.size.h).max(0));
    rect
}

impl Session {
    pub(crate) fn save_sleep_windows(&mut self) {
        // Repeated suspend while locked must keep the original layout.
        if self.sleep_windows.is_some() {
            return;
        }
        let mut saved = Vec::new();
        let by_window: Option<HashMap<_, _>> = (self.dock_windows.len() >= 96)
            .then(|| self.dock_windows.iter().map(|e| (&e.window, e)).collect());
        let visible = self.space.elements().filter_map(|w| match &by_window {
            Some(index) => index.get(w).copied(),
            None => self.dock_windows.iter().find(|e| &e.window == w),
        });
        let hidden = self
            .dock_windows
            .iter()
            .filter(|entry| entry.minimized_at.is_some());
        for entry in visible.chain(hidden) {
            let window = &entry.window;
            if window
                .x11_surface()
                .is_some_and(|x| x.is_override_redirect())
            {
                continue;
            }
            let Some(loc) = entry
                .minimized_at
                .or_else(|| self.space.element_location(window))
            else {
                continue;
            };
            let geometry = Rect::new(loc, window.geometry().size);
            if geometry.size.is_empty() {
                continue;
            }
            let output = self
                .output_areas
                .iter()
                .max_by_key(|(_, _, full)| {
                    full.intersection(geometry)
                        .map_or(0, |r| i64::from(r.size.w) * i64::from(r.size.h))
                })
                .map(|(output, work, _)| (output.name(), *work));
            saved.push(SavedWindow {
                id: entry.id,
                workspace: entry.workspace,
                geometry,
                output,
                maximized: entry.placement.maximized,
                fullscreen: entry.placement.fullscreen,
                restore: entry.placement.restore,
                minimized: entry.minimized_at.is_some(),
            });
        }
        self.sleep_windows = Some(saved);
    }

    pub(crate) fn restore_sleep_windows(&mut self) {
        if self.sleep.quiescing() || self.lock.locked() {
            return;
        }
        let Some(saved) = self.sleep_windows.take() else {
            return;
        };
        self.apply_layout(saved);
    }

    fn apply_layout(&mut self, saved: impl IntoIterator<Item = SavedWindow>) {
        for item in saved {
            let Some(i) = self.window_index(item.id) else {
                continue;
            };
            let entry = &self.dock_windows[i];
            if entry.workspace != item.workspace {
                continue;
            }
            let window = entry.window.clone();
            if window.bbox().is_empty() {
                continue;
            }
            let minimized = entry.minimized_at.is_some();
            let maximized = entry.placement.maximized;
            let fullscreen = entry.placement.fullscreen;
            let current_output = entry.placement.output.clone();
            let target = item.output.as_ref().and_then(|(name, _)| {
                self.output_areas
                    .iter()
                    .find(|(output, _, _)| output.name() == *name)
            });
            let output = target.map(|(output, _, _)| output.clone());
            let work = target.map_or(self.work_area, |(_, work, _)| *work);
            let old = item.output.map(|(_, work)| work);
            let geometry = relocate(item.geometry, old, work);
            if item.minimized && !minimized {
                let reason = Hidden::login(
                    self.dock_windows[i].hidden != Hidden::Workspace,
                    item.workspace,
                    self.workspace,
                );
                self.hide_window(item.id, reason);
            }
            if maximized != item.maximized || (item.maximized && current_output != output) {
                self.set_window_mode_for(&window, Mode::Maximized, item.maximized, output.clone());
            }
            if fullscreen != item.fullscreen || (item.fullscreen && current_output != output) {
                self.set_window_mode_for(&window, Mode::Fullscreen, item.fullscreen, output);
            }
            let entry = &mut self.dock_windows[i];
            debug_assert_eq!(entry.id, item.id);
            let normal = !item.maximized && !item.fullscreen;
            entry.placement.restore = item.restore.map(|r| relocate(r, old, work));
            // Hidden windows have no Space geometry. Configure the client before
            // returning, without mapping it or changing keyboard focus.
            if normal {
                if let Some(x) = window.x11_surface() {
                    if x.geometry() != geometry
                        && let Err(error) = x.configure(geometry)
                    {
                        tracing::warn!(%error,"Restore X11 geometry");
                    }
                } else if let Some(top) = window.toplevel()
                    && window.geometry().size != geometry.size
                {
                    top.with_pending_state(|state| state.size = Some(geometry.size));
                    top.send_pending_configure();
                }
            }
            if item.minimized {
                if normal {
                    entry.minimized_at = Some(geometry.loc);
                }
                continue;
            }
            if entry.workspace != self.workspace || entry.hidden == Hidden::Workspace {
                continue;
            }
            let loc = if normal {
                geometry.loc
            } else {
                entry
                    .minimized_at
                    .or_else(|| self.space.element_location(&window))
                    .unwrap_or(work.loc)
            };
            if entry.minimized_at.take().is_some() {
                entry.hidden = Hidden::Visible;
                if let Some(x) = window.x11_surface() {
                    let _ = x.set_suspended(false);
                }
                self.shell.dock.set_minimized(item.id, false);
            }
            if self.space.element_location(&window) != Some(loc) {
                self.space.map_element(window, loc, false);
            } else {
                self.space.raise_element(&window, false);
            }
        }
        self.dirty = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn unchanged_screen_preserves_partial_overlap() {
        let work = rect(0, 30, 1920, 1000);
        let window = rect(-80, 40, 800, 600);
        assert_eq!(relocate(window, Some(work), work), window);
    }

    #[test]
    fn moved_output_keeps_relative_position() {
        assert_eq!(
            relocate(
                rect(2050, 90, 600, 400),
                Some(rect(1920, 0, 1280, 720)),
                rect(-1280, 30, 1280, 690)
            ),
            rect(-1150, 120, 600, 400)
        );
    }

    #[test]
    fn removed_screen_keeps_large_window_reachable() {
        assert_eq!(
            relocate(
                rect(2200, 350, 1400, 800),
                Some(rect(1920, 0, 1920, 1080)),
                rect(0, 32, 1280, 660)
            ),
            rect(0, 32, 1400, 800)
        );
    }
}

use crate::system::launch::{FILES_APP_ID, SETTINGS_APP_ID, TERMINAL_APP_ID};
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::PathBuf,
    time::{Duration, Instant},
};

#[derive(Serialize, Deserialize)]
pub(crate) struct Layout {
    boot_id: Option<String>,
    #[serde(default)]
    pub(crate) vpn: bool,
    #[serde(default)]
    codex: Option<crate::system::codex_resume::Resume>,
    workspace: usize,
    windows: Vec<LoginWindow>,
}

#[derive(Serialize, Deserialize)]
struct LoginWindow {
    app: String,
    #[serde(skip)]
    desktop: String,
    workspace: usize,
    geometry: [i32; 4],
    output: Option<(String, [i32; 4])>,
    maximized: bool,
    fullscreen: bool,
    restore: Option<[i32; 4]>,
    minimized: bool,
    active: bool,
}

#[derive(Default)]
pub(super) struct LoginWindows {
    pending: Vec<LoginWindow>,
    until: Option<Instant>,
}

fn encode(rect: Rect) -> [i32; 4] {
    [rect.loc.x, rect.loc.y, rect.size.w, rect.size.h]
}

fn decode([x, y, w, h]: [i32; 4]) -> Option<Rect> {
    (x.unsigned_abs() <= 100000
        && y.unsigned_abs() <= 100000
        && (1..=100000).contains(&w)
        && (1..=100000).contains(&h))
    .then(|| Rect::new((x, y).into(), (w, h).into()))
}

fn boot_id() -> Option<String> {
    let id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    let id = id.trim();
    gio::glib::uuid_string_is_valid(id).then(|| id.to_owned())
}

// Suspend keeps the kernel boot ID. A reboot or cold start replaces it.
fn layout_for_boot(bytes: &[u8], current: &str) -> Option<Layout> {
    let layout: Layout = serde_json::from_slice(bytes).ok()?;
    (layout.boot_id.as_deref() == Some(current)).then_some(layout)
}

fn path() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| gio::glib::home_dir().join(".local/state"))
        .join("uwu-os/session-v1.json")
}

fn write_layout(file: &std::path::Path, layout: &Layout) -> io::Result<()> {
    let dir = file.parent().unwrap();
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut tmp, layout)?;
    tmp.persist(file)?;
    Ok(())
}

impl Session {
    pub(crate) fn save_login_windows(&mut self) -> io::Result<()> {
        self.save_sleep_windows();

        let windows: Vec<_> = self
            .sleep_windows
            .take()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|s| {
                let entry = &self.dock_windows[self.window_index(s.id)?];
                let app = entry.application.as_deref()?;
                if app.eq_ignore_ascii_case("happ") || app == uwu_screenshot::DESKTOP_ID {
                    return None;
                }

                if entry
                    .window
                    .toplevel()
                    .is_some_and(|t| t.parent().is_some())
                {
                    return None;
                }
                Some(LoginWindow {
                    app: app.into(),
                    desktop: String::new(),
                    workspace: s.workspace,
                    geometry: encode(s.geometry),
                    output: s.output.map(|(name, area)| (name, encode(area))),
                    maximized: s.maximized,
                    fullscreen: s.fullscreen,
                    restore: s.restore.map(encode),
                    minimized: s.minimized && entry.hidden != Hidden::Workspace,
                    active: self.shell.dock.is_active(s.id),
                })
            })
            .collect();
        write_layout(
            &path(),
            &Layout {
                boot_id: boot_id(),
                vpn: crate::system::autostart::tunnel_id().is_some(),
                codex: if windows.iter().filter(|w| w.app == "xfce4-terminal").count() == 1 {
                    crate::system::codex_resume::detect()
                } else {
                    None
                },
                workspace: self.workspace,
                windows,
            },
        )
    }

    pub(crate) fn read_login_windows() -> Option<Layout> {
        use gio::prelude::*;
        let bytes = std::fs::read(path()).ok()?;
        let mut layout = layout_for_boot(&bytes, &boot_id()?)?;
        if layout.windows.is_empty() {
            return Some(layout);
        }
        let mut names = std::collections::HashMap::new();
        let mut classes = std::collections::HashMap::new();
        for app in gio::AppInfo::all().into_iter().filter(|a| a.should_show()) {
            let Ok(app) = app.downcast::<gio::DesktopAppInfo>() else {
                continue;
            };
            let Some(name) = app.id() else { continue };
            let Some(id) = name.strip_suffix(".desktop") else {
                continue;
            };
            names.insert(id.to_ascii_lowercase(), id.to_owned());
            if let Some(class) = app.startup_wm_class().filter(|s| !s.is_empty()) {
                classes
                    .entry(class.to_ascii_lowercase())
                    .or_insert_with(|| id.to_owned());
            }
        }
        layout.windows.retain_mut(|item| {
            let key = item.app.to_ascii_lowercase();
            if matches!(
                item.app.as_str(),
                FILES_APP_ID | TERMINAL_APP_ID | SETTINGS_APP_ID
            ) {
                item.desktop = item.app.clone();
            } else if let Some(id) = names.get(&key).or_else(|| classes.get(&key)) {
                item.desktop = id.clone();
            } else {
                return false;
            }
            item.desktop != uwu_screenshot::DESKTOP_ID && !item.desktop.eq_ignore_ascii_case("happ")
        });
        Some(layout)
    }

    pub(crate) fn start_login_windows(&mut self, layout: Layout, autostart: &[PathBuf]) {
        if layout.windows.is_empty() {
            return;
        }
        self.workspace = layout.workspace.min(8);
        self.workspace_count = self.workspace + 1;
        let mut launched = std::collections::HashSet::new();
        for item in layout.windows {
            if item.workspace >= 9 || decode(item.geometry).is_none() {
                continue;
            }
            let desktop = &item.desktop;
            // Applications with their own session manager can create several windows per launch.
            let first = launched.insert(desktop.to_ascii_lowercase());
            if (first || matches!(desktop.as_str(), FILES_APP_ID | TERMINAL_APP_ID))
                && !autostart.iter().any(|p| {
                    p.file_stem()
                        .and_then(|v| v.to_str())
                        .is_some_and(|v| v.eq_ignore_ascii_case(desktop))
                })
            {
                if desktop == "xfce4-terminal"
                    && let Some(resume) = layout.codex.as_ref().filter(|r| r.valid())
                {
                    self.launcher.launch(
                        &self.socket,
                        "/usr/bin/xfce4-terminal".as_ref(),
                        &[
                            format!("--working-directory={}", resume.cwd.display()).into(),
                            "--execute".into(),
                            "/usr/bin/codex".into(),
                            "resume".into(),
                            resume.thread.clone().into(),
                        ],
                    );
                } else {
                    self.launcher.launch_desktop(&self.socket, desktop);
                }
            }
            self.workspace_count = self.workspace_count.max(item.workspace + 1);
            self.login_windows.pending.push(item);
        }
        self.login_windows.until = Some(Instant::now() + Duration::from_secs(60));
    }

    pub(super) fn restore_login_window(&mut self, id: u64) {
        if self.login_windows.pending.is_empty() || self.lock.locked() {
            return;
        }
        if self.login_windows.until.is_none_or(|t| Instant::now() >= t) {
            self.login_windows = Default::default();
            return;
        }
        let Some(app) = self
            .dock_windows
            .iter()
            .find(|e| e.id == id)
            .and_then(|e| e.application.as_deref())
        else {
            return;
        };
        let Some(i) = self
            .login_windows
            .pending
            .iter()
            .position(|w| w.app.eq_ignore_ascii_case(app))
        else {
            return;
        };
        let Some(entry) = self.dock_windows.iter_mut().find(|e| e.id == id) else {
            return;
        };
        if entry
            .window
            .toplevel()
            .is_some_and(|t| t.parent().is_some())
        {
            return;
        }
        let item = self.login_windows.pending.remove(i);
        let window = entry.window.clone();
        entry.workspace = item.workspace;
        entry.hidden = Hidden::login(item.minimized, item.workspace, self.workspace);
        let minimized = entry.hidden != Hidden::Visible;
        self.apply_layout([SavedWindow {
            id,
            workspace: item.workspace,
            geometry: decode(item.geometry).unwrap(),
            output: item
                .output
                .and_then(|(name, area)| Some((name, decode(area)?))),
            maximized: item.maximized,
            fullscreen: item.fullscreen,
            restore: item.restore.and_then(decode),
            minimized,
        }]);
        if item.active && !minimized {
            self.focus(Some(window));
        }
    }
}

#[cfg(test)]
mod login_tests {
    use super::*;
    #[test]
    fn vpn_only_requires_same_boot() {
        let legacy = br#"{"vpn":true,"workspace":0,"windows":[]}"#;
        assert!(layout_for_boot(legacy, "current").is_none());
        let saved = br#"{"boot_id":"current","vpn":true,"workspace":0,"windows":[]}"#;
        assert!(layout_for_boot(saved, "current").unwrap().vpn);
        assert!(layout_for_boot(saved, "next").is_none());
    }

    #[test]
    fn layout_roundtrip_and_empty_logout() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("state/session.json");
        let mut layout = Layout {
            boot_id: Some("current".into()),
            vpn: true,
            codex: None,
            workspace: 2,
            windows: vec![LoginWindow {
                app: TERMINAL_APP_ID.into(),
                desktop: String::new(),
                workspace: 2,
                geometry: [-1200, 45, 800, 600],
                output: None,
                maximized: false,
                fullscreen: false,
                restore: None,
                minimized: false,
                active: true,
            }],
        };
        write_layout(&file, &layout).unwrap();
        let read = || layout_for_boot(&std::fs::read(&file).unwrap(), "current").unwrap();
        assert!(layout_for_boot(&std::fs::read(&file).unwrap(), "next").is_none());
        assert_eq!(
            encode(decode(read().windows[0].geometry).unwrap()),
            [-1200, 45, 800, 600]
        );
        layout.windows.clear();
        write_layout(&file, &layout).unwrap();
        assert!(read().windows.is_empty());
        assert!(read().vpn);
        assert!(decode([i32::MIN, 0, 1, 1]).is_none());
    }
}
