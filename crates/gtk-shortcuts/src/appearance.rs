//! Follow the selected theme, including atomic replacements and switches between directories.
use gtk::{glib, prelude::*};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

pub struct Watch {
    selected: RefCell<Option<PathBuf>>,
    assets: RefCell<Option<gio::FileMonitor>>,
    preferences: RefCell<Option<gio::FileMonitor>>,
    pending: RefCell<Option<glib::SourceId>>,
    changed: ThemeChanged,
}
impl Watch {
    pub fn new(changed: impl Fn(Option<&Path>) + 'static) -> Rc<Self> {
        let selected = uwu_preferences::active_theme_path();
        apply_window_style(selected.as_deref());
        let watch = Rc::new(Self {
            selected: RefCell::new(selected),
            assets: RefCell::new(None),
            preferences: RefCell::new(None),
            pending: RefCell::new(None),
            changed: Box::new(changed),
        });
        watch.rebind();
        if let Ok(path) = uwu_preferences::path()
            && let Some(directory) = path.parent()
            && std::fs::create_dir_all(directory).is_ok()
            && let Ok(monitor) = gio::File::for_path(directory)
                .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
        {
            let weak = Rc::downgrade(&watch);
            monitor.connect_changed(move |_, file, other, _| {
                if !std::iter::once(file)
                    .chain(other)
                    .any(|file| file.path().as_ref() == Some(&path))
                {
                    return;
                }
                let Some(watch) = weak.upgrade() else {
                    return;
                };
                let next = uwu_preferences::active_theme_path();
                if *watch.selected.borrow() != next {
                    *watch.selected.borrow_mut() = next;
                    watch.rebind();
                    watch.schedule();
                }
            });
            *watch.preferences.borrow_mut() = Some(monitor);
        }
        watch
    }

    fn rebind(self: &Rc<Self>) {
        if let Some(old) = self.assets.borrow_mut().take() {
            old.cancel();
        }
        let Some(path) = self.selected.borrow().clone() else {
            return;
        };
        let Some(directory) = path.parent() else {
            return;
        };
        let Ok(monitor) = gio::File::for_path(directory)
            .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
        else {
            return;
        };
        let weak = Rc::downgrade(self);
        monitor.connect_changed(move |_, file, other, _| {
            let relevant = |file: &gio::File| {
                file.path().is_some_and(|candidate| {
                    candidate == path
                        || candidate
                            .file_name()
                            .and_then(|name| name.to_str())
                            .is_some_and(|name| {
                                matches!(
                                    name,
                                    "imager.json"
                                        | "mesh.json"
                                        | "terminal.json"
                                        | "terminal.css"
                                        | "terminal-settings.svg"
                                        | "file-manager.css"
                                        | "file-manager.json"
                                        | "file-chooser.css"
                                        | "file-chooser-palette.css"
                                        | "file-chooser.ui"
                                        | "file-chooser-replace.ui"
                                )
                            })
                })
            };
            if std::iter::once(file).chain(other).any(relevant)
                && let Some(watch) = weak.upgrade()
            {
                watch.schedule();
            }
        });
        *self.assets.borrow_mut() = Some(monitor);
    }

    fn schedule(self: &Rc<Self>) {
        if let Some(previous) = self.pending.borrow_mut().take() {
            previous.remove();
        }
        let weak = Rc::downgrade(self);
        let source = glib::timeout_add_local_once(Duration::from_millis(150), move || {
            if let Some(watch) = weak.upgrade() {
                watch.pending.borrow_mut().take();
                apply_window_style(watch.selected.borrow().as_deref());
                (watch.changed)(watch.selected.borrow().as_deref());
            }
        });
        *self.pending.borrow_mut() = Some(source);
    }
}

// App fonts stay local to the process. Reload only on an appearance event.
#[link(name = "fontconfig")]
unsafe extern "C" {
    fn FcConfigGetCurrent() -> *mut std::ffi::c_void;
    fn FcConfigAppFontAddDir(config: *mut std::ffi::c_void, dir: *const u8) -> i32;
    fn FcConfigAppFontClear(config: *mut std::ffi::c_void);
}
thread_local! {
    static FONT_DIR:RefCell<Option<PathBuf>>=const{RefCell::new(None)};
    static DECORATION:RefCell<Option<String>>=const{RefCell::new(None)};
}
fn apply_window_style(path: Option<&Path>) {
    if !gtk::is_initialized_main_thread() {
        return;
    }
    let Some(settings) = gtk::Settings::default() else {
        return;
    };
    let theme = path
        .and_then(|p| uwu_preferences::read_theme(p).ok())
        .unwrap_or_else(uwu_preferences::Theme::builtin);
    settings.set_property(
        "gtk-application-prefer-dark-theme",
        theme.scheme() == uwu_preferences::Scheme::Dark,
    );
    let style = theme.window.unwrap_or_default();
    DECORATION.with_borrow_mut(|previous| {
        if style.controls.is_some() {
            use uwu_preferences::Control;
            previous.get_or_insert_with(|| settings.property::<String>("gtk-decoration-layout"));
            let buttons = style
                .order()
                .map(|button| match button {
                    Control::Close => "close",
                    Control::Maximize => "maximize",
                    Control::Minimize => "minimize",
                })
                .join(",");
            let layout = if style.left {
                format!("{buttons}:")
            } else {
                format!(":{buttons}")
            };
            settings.set_property("gtk-decoration-layout", layout);
        } else if let Some(layout) = previous.take() {
            settings.set_property("gtk-decoration-layout", layout)
        }
    });
    let directory = path
        .map(|p| p.with_file_name("Fonts"))
        .filter(|p| p.is_dir());
    FONT_DIR.with_borrow_mut(|previous| {
        if *previous == directory {
            return;
        }
        // SAFETY: Fontconfig owns the current configuration. The directory
        // CString remains live for the complete synchronous call.
        unsafe {
            let config = FcConfigGetCurrent();
            if config.is_null() {
                return;
            }
            if previous.is_some() {
                FcConfigAppFontClear(config)
            }
            if let Some(path) = &directory
                && let Ok(dir) = std::ffi::CString::new(path.as_os_str().as_encoded_bytes())
            {
                FcConfigAppFontAddDir(config, dir.as_ptr().cast());
            }
        }
        *previous = directory;
    });
}

type ThemeChanged = Box<dyn Fn(Option<&Path>)>;
