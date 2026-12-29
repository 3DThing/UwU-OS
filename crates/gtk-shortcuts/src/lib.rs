//! Shared GTK client integration (shortcuts and appearance).
pub mod appearance;
pub mod viewer;
use gtk::{gdk, prelude::*};
use std::{cell::RefCell, rc::Rc};
use uwu_preferences::{Modifiers, Preferences, shortcuts::Command};

#[derive(Clone, Copy)]
pub enum Scope {
    Files,
    Terminal,
    Viewer,
}
type Binding = (gdk::keys::Key, Modifiers, Command);
pub struct Shortcuts {
    bindings: Rc<RefCell<Vec<Binding>>>,
    _monitor: Option<gio::FileMonitor>,
}
thread_local! { static SHARED: Rc<Shortcuts> = Rc::new(Shortcuts::new()); }
impl Shortcuts {
    pub fn shared() -> Rc<Self> {
        SHARED.with(Clone::clone)
    }
    fn new() -> Self {
        let keyboard = Preferences::load()
            .ok()
            .and_then(|profile| profile.keyboard);
        let bindings = Rc::new(RefCell::new(bindings_for(keyboard)));
        let monitor = uwu_preferences::path().ok().and_then(|path| {
            let directory = path.parent()?;
            std::fs::create_dir_all(directory).ok()?;
            let monitor = gio::File::for_path(directory)
                .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
                .ok()?;
            let values = bindings.clone();
            monitor.connect_changed(move |_, file, other, event| {
                if matches!(
                    event,
                    gio::FileMonitorEvent::Changed
                        | gio::FileMonitorEvent::ChangesDoneHint
                        | gio::FileMonitorEvent::Created
                        | gio::FileMonitorEvent::MovedIn
                        | gio::FileMonitorEvent::Renamed
                ) && (file.path().as_ref() == Some(&path)
                    || other.and_then(|file| file.path()).as_ref() == Some(&path))
                    && let Ok(profile) = Preferences::load()
                {
                    *values.borrow_mut() = bindings_for(profile.keyboard);
                }
            });
            Some(monitor)
        });
        Self {
            bindings,
            _monitor: monitor,
        }
    }
    pub fn label(&self, command: Command) -> String {
        let values = self.bindings.borrow();
        let Some((key, modifiers, _)) = values.iter().find(|(_, _, action)| *action == command)
        else {
            return String::new();
        };
        uwu_preferences::shortcuts::Binding {
            symbol: key.name().map(|name| name.to_string()).unwrap_or_default(),
            modifiers: *modifiers,
            command,
        }
        .label()
    }
    pub fn command(
        &self,
        widget: &impl IsA<gtk::Widget>,
        event: &gdk::EventKey,
        scope: Scope,
    ) -> Option<Command> {
        use gdk::ModifierType as M;
        let mask = event.state();
        if mask.contains(M::MOD5_MASK) {
            return None;
        }
        let modifiers = Modifiers {
            shift: mask.contains(M::SHIFT_MASK),
            ctrl: mask.contains(M::CONTROL_MASK),
            alt: mask.contains(M::MOD1_MASK),
            logo: mask.intersects(M::SUPER_MASK | M::MOD4_MASK),
        };
        let key = base_symbol(&widget.display(), event);
        self.bindings
            .borrow()
            .iter()
            .find(|(symbol, active, command)| {
                *symbol == key
                    && *active == modifiers
                    && match scope {
                        Scope::Files => command.desktop() || command.files(),
                        Scope::Terminal => command.terminal(),
                        Scope::Viewer => command.viewer(),
                    }
            })
            .map(|(_, _, command)| *command)
    }
}
fn bindings_for(keyboard: Option<uwu_preferences::Keyboard>) -> Vec<Binding> {
    keyboard
        .unwrap_or_else(uwu_preferences::Keyboard::session_defaults)
        .bindings
        .iter()
        .filter(|binding| !binding.command.global())
        .map(|binding| {
            (
                gdk::keys::Key::from_name(&binding.symbol).to_lower(),
                binding.modifiers,
                binding.command,
            )
        })
        .collect()
}

pub fn base_symbol(display: &gdk::Display, event: &gdk::EventKey) -> gdk::keys::Key {
    let Some(keymap) = gdk::Keymap::for_display(display) else {
        return event.keyval().to_lower();
    };
    let code = u32::from(event.hardware_keycode());
    let mut key = keymap
        .translate_keyboard_state(code, gdk::ModifierType::empty(), i32::from(event.group()))
        .map(|(key, _, _, _)| gdk::keys::Key::from(key))
        .unwrap_or_else(|| event.keyval())
        .to_lower();
    if key.to_unicode().is_some_and(|ch| !ch.is_ascii())
        && let Some((_, symbol)) =
            keymap
                .entries_for_keycode(code)
                .into_iter()
                .find(|(entry, symbol)| {
                    entry.level() == 0
                        && gdk::keys::Key::from(*symbol)
                            .to_unicode()
                            .is_some_and(|ch| ch.is_ascii())
                })
    {
        key = gdk::keys::Key::from(symbol).to_lower();
    }
    key
}

pub mod sidebar_hint;
