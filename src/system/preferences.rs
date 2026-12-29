use std::{io, path::PathBuf};

use notify::{Event, EventKind, RecursiveMode, Watcher};
use smithay::reexports::calloop::{EventLoop, ping::make_ping};
use uwu_preferences::Preferences;

use crate::wayland::Session;

#[derive(Clone, Default, PartialEq)]
pub(crate) struct Appearance {
    pub theme: Option<PathBuf>,
    pub wallpaper: Option<PathBuf>,
}

#[derive(Clone, Default, PartialEq)]
pub(crate) struct VisualProfile {
    pub appearance: Appearance,
    pub cursor: Option<PathBuf>,
    pub panels: uwu_preferences::panels::Panels,
}

impl From<Preferences> for VisualProfile {
    fn from(user: Preferences) -> Self {
        Self {
            appearance: Appearance {
                theme: user.theme,
                wallpaper: user.wallpaper,
            },
            cursor: user.cursor_theme,
            panels: user.power_mode.panels(user.panels),
        }
    }
}

#[derive(Default)]
pub(crate) struct VisualSettings {
    pub requested: VisualProfile,
    pub applied: VisualProfile,
    // A resource change can require reloading even when the path is unchanged.
    theme_invalidated: bool,
    waiting_for_design: bool,
    pub loader: crate::shell::design::Loader,
    pub pending: bool,
}

impl VisualSettings {
    pub fn design_changing(&mut self) {
        self.waiting_for_design = true;
        self.theme_invalidated = true;
        self.loader.invalidate();
    }

    pub fn design_settled(&mut self) {
        self.waiting_for_design = false;
        self.schedule_design();
    }

    pub(crate) fn schedule_design(&mut self) {
        if !self.waiting_for_design
            && !self.loader.busy()
            && (self.theme_invalidated || self.requested.appearance != self.applied.appearance)
        {
            self.loader.start(self.requested.appearance.clone());
        }
    }

    pub(crate) fn design_applied(&mut self) {
        self.applied
            .appearance
            .clone_from(&self.requested.appearance);
        self.theme_invalidated = false;
    }

    fn request(&mut self, profile: VisualProfile, changed: bool) -> bool {
        if changed || profile.appearance != self.requested.appearance {
            self.loader.invalidate();
        }
        self.requested = profile;
        self.theme_invalidated |= changed;
        self.schedule_design();
        self.pending = self.requested.cursor != self.applied.cursor
            || self.requested.panels != self.applied.panels;
        self.pending
    }
}

pub fn watch(event_loop: &EventLoop<Session>) -> io::Result<()> {
    let path = uwu_preferences::path()?;
    let directory = path.parent().expect("preferences directory").to_path_buf();
    std::fs::create_dir_all(&directory)?;
    let (ping, source) = make_ping()?;
    let theme_changed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let active = std::sync::Arc::new(std::sync::Mutex::new(Vec::<PathBuf>::new()));
    let event_active = active.clone();
    let trigger = ping.clone();
    let retry = super::retry_timer(event_loop, ping.clone());
    let event_theme_changed = theme_changed.clone();
    let mut watcher =
        notify::recommended_watcher(move |event: notify::Result<Event>| match event {
            Ok(event)
                if matches!(
                    event.kind,
                    EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
                ) =>
            {
                let resource = event.need_rescan()
                    || event_active.lock().is_ok_and(|paths| {
                        paths.iter().any(|p| {
                            event.paths.contains(p)
                                || p.parent()
                                    .is_some_and(|parent| event.paths.iter().any(|e| e == parent))
                        })
                    });
                if resource {
                    event_theme_changed.store(true, std::sync::atomic::Ordering::Release);
                }
                if resource || event.paths.contains(&path) {
                    ping.ping();
                }
            }
            Err(error) => {
                tracing::warn!(%error, "Session preferences watcher");
                ping.ping();
            }
            _ => {}
        })
        .map_err(io::Error::other)?;
    watcher
        .watch(&directory, RecursiveMode::NonRecursive)
        .map_err(io::Error::other)?;
    let mut watched = std::collections::HashMap::new();
    let mut cached_theme = None;
    let mut theme_wallpaper = None;
    let mut retry_watch = false;
    trigger.ping();
    let initial = Preferences::load().unwrap_or_default();
    let mut output_config = (initial.nested_size, initial.outputs);
    event_loop
        .handle()
        .insert_source(source, move |_, _, state| {
            let preferences = match Preferences::load() {
                Ok(preferences) => preferences,
                Err(error) => {
                    tracing::warn!(%error, "Session preferences rejected");
                    return;
                }
            };
            let selected = preferences
                .theme
                .clone()
                .or_else(uwu_preferences::fallback_theme_path);
            let mut changed = theme_changed.swap(false, std::sync::atomic::Ordering::AcqRel);
            let mut files: Vec<_> = selected.iter().cloned().collect();
            files.extend(preferences.wallpaper.clone());
            files.extend(
                state
                    .visual
                    .loader
                    .wallpaper_path()
                    .map(std::path::Path::to_owned),
            );
            if cached_theme != selected || changed {
                cached_theme = selected.clone();
                theme_wallpaper = selected
                    .as_deref()
                    .and_then(|path| uwu_preferences::read_theme(path).ok())
                    .and_then(|theme| theme.wallpaper);
            }
            if preferences.wallpaper.is_none() {
                files.extend(theme_wallpaper.clone());
            }
            let parents: std::collections::HashSet<_> = files
                .iter()
                .filter_map(|p| p.parent())
                .filter(|p| *p != directory)
                .map(std::path::Path::to_owned)
                .collect();
            // The notify thread takes this lock. Never hold it while subscribing.
            *active.lock().unwrap_or_else(|e| e.into_inner()) = files;
            let identity = |path: &std::path::Path| {
                use std::os::unix::fs::MetadataExt;
                std::fs::metadata(path).ok().map(|m| (m.dev(), m.ino()))
            };
            watched.retain(|p: &PathBuf, id: &mut (u64, u64)| {
                if parents.contains(p) && identity(p) == Some(*id) {
                    return true;
                }
                let _ = watcher.unwatch(p);
                false
            });
            let mut missing = false;
            for parent in parents {
                if watched.contains_key(&parent) {
                    continue;
                }
                if let Some(id) = identity(&parent)
                    && watcher.watch(&parent, RecursiveMode::NonRecursive).is_ok()
                {
                    watched.insert(parent, id);
                    changed |= retry_watch;
                } else {
                    missing = true;
                }
            }
            retry_watch = missing;
            if missing {
                retry(5);
            }
            let mode = preferences.power_mode;
            if !preferences.panels.cooling_icon
                && state.shell.tray.open == Some(crate::shell::tray::Item::Cooling)
            {
                state.close_tray();
                state.dirty = true;
            }
            let limit_changed = state.saver_limit != preferences.saver_limit()
                || state.saver_cores != preferences.saver_cpu_cores;
            state.saver_cores = preferences.saver_cpu_cores;
            state.saver_limit = preferences.saver_limit();
            let changed_power = mode != state.shell.tray.power_mode;
            state
                .shell
                .tray
                .power_settings(mode, preferences.panels.battery_percent);
            if changed_power || (limit_changed && mode == uwu_preferences::power::Mode::PowerSaver)
            {
                state.refresh_power();
            }
            if changed_power {
                state.levels.set_power_mode(mode);
                state.osd.effects(mode.effects());
                state.dirty = true;
            }
            let duration = mode.window_duration(preferences.window_animation_ms);
            if duration == Some(0) && state.motion.running() {
                state.dirty = true;
            }
            state.pointers.update(preferences.pointer);
            state.motion.configure(duration);
            let policy = preferences.effective_notification_timeout();
            state.launcher.set_locale(preferences.locale);
            if let Some(center) = &state.notifications {
                center.set_policy(policy, mode.effects());
            }
            if let Err(error) = state.apply_keyboard(preferences.keyboard) {
                tracing::warn!(%error, "Keyboard preferences rejected");
            }
            state.idle.configure(preferences.idle.unwrap_or_default());
            state.night_light = preferences.night_light;
            update_night(state);
            let next_output_config = (preferences.nested_size, preferences.outputs);
            if output_config != next_output_config {
                output_config = next_output_config;
                state.resize_nested = true;
                state.dirty = true;
            }
            let profile = VisualProfile {
                appearance: Appearance {
                    theme: preferences.theme,
                    wallpaper: preferences.wallpaper,
                },
                cursor: preferences.cursor_theme,
                panels: mode.panels(preferences.panels),
            };
            if state.visual.request(profile, changed) {
                state.dirty = true;
            }
        })
        .map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
fn update_active(
    active: &std::sync::Mutex<Option<std::path::PathBuf>>,
    selected: &Option<std::path::PathBuf>,
) -> bool {
    let mut current = active.lock().unwrap_or_else(|e| e.into_inner());
    if *current == *selected {
        return false;
    }
    current.clone_from(selected);
    true
}

#[test]
fn theme_change_releases_callback_lock_before_watch() {
    let dir = tempfile::tempdir().unwrap();
    let active = std::sync::Arc::new(std::sync::Mutex::new(None));
    let callback = active.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
        if let Ok(event) = event {
            let path = callback.lock().unwrap().clone();
            if path.as_ref().is_some_and(|p| event.paths.contains(p)) {
                let _ = tx.send(());
            }
        }
    })
    .unwrap();
    let theme = Some(dir.path().join("test.json"));
    assert!(update_active(&active, &theme));
    assert!(active.try_lock().is_ok());
    watcher
        .watch(dir.path(), RecursiveMode::NonRecursive)
        .unwrap();
    std::fs::write(theme.as_ref().unwrap(), "{}").unwrap();
    rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
    assert!(!update_active(&active, &theme));
    assert!(update_active(&active, &None));
    assert!(active.try_lock().is_ok());
    watcher.unwatch(dir.path()).unwrap();
}

pub(crate) fn update_night(state: &mut Session) {
    use chrono::Timelike;
    let strength = state
        .night_light
        .map_or(0, |v| v.intensity(chrono::Local::now().hour() as u8));
    if strength != state.night_strength {
        state.night_strength = strength;
        state.dirty = true;
    }
}
