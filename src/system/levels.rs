use crate::wayland::Session;
use smithay::reexports::calloop::{EventLoop, channel};
use std::{collections::VecDeque, io, process::Command};
use uwu_preferences::shortcuts::Command as Action;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Level {
    Volume(u8),
    Muted,
    Display(u8),
    Keyboard(u8),
}

pub(crate) fn repeatable(action: Action) -> bool {
    use Action::*;
    matches!(
        action,
        VolumeUp
            | VolumeDown
            | BrightnessUp
            | BrightnessDown
            | KeyboardBrightnessUp
            | KeyboardBrightnessDown
    )
}

// Preserve the order of writes and readbacks even when keys alternate rapidly.
pub(crate) struct Controls {
    saver: bool,
    updates: channel::Sender<io::Result<Level>>,
    busy: bool,
    last: Option<Level>,
    queue: VecDeque<(Action, u8)>,
}
impl Controls {
    pub fn new(events: &EventLoop<'static, Session>) -> Result<Self, Box<dyn std::error::Error>> {
        let (updates, source) = channel::channel::<io::Result<Level>>();
        events
            .handle()
            .insert_source(source, |event, _, session| {
                if let channel::Event::Msg(result) = event {
                    let controls = &mut session.levels;
                    controls.busy = false;
                    controls.last = result.as_ref().ok().copied();
                    if session.lock.locked() || session.sleep.quiescing() {
                        controls.queue.clear();
                        return;
                    }
                    if let Some((action, count)) = controls.queue.pop_front() {
                        controls.start(action, count);
                    }
                    match result {
                        Ok(level) => session.show_level(level),
                        Err(error) => tracing::warn!(%error,"System level change failed"),
                    }
                }
            })
            .map_err(|e| e.error)?;
        Ok(Self {
            saver: false,
            updates,
            busy: false,
            last: None,
            queue: VecDeque::new(),
        })
    }
    pub fn set_power_mode(&mut self, mode: uwu_preferences::power::Mode) {
        self.saver = mode == uwu_preferences::power::Mode::PowerSaver;
        if self.saver {
            self.queue.retain(|(action, _)| {
                !matches!(action, Action::KeyboardBrightnessUp | Action::KeyboardLight)
            });
        }
    }
    pub fn repeat(&mut self, action: Action) -> bool {
        if self.saver && action == Action::KeyboardBrightnessUp {
            return false;
        }
        use Action::*;
        use Level::*;
        if self.busy {
            return true;
        }
        if matches!(
            (action, self.last),
            (_, None)
                | (VolumeUp, Some(Volume(100) | Muted))
                | (VolumeDown, Some(Volume(0) | Muted))
                | (BrightnessUp, Some(Display(100)))
                | (BrightnessDown, Some(Display(0)))
                | (KeyboardBrightnessUp, Some(Keyboard(100)))
                | (KeyboardBrightnessDown, Some(Keyboard(0)))
        ) {
            return false;
        }
        self.send(action);
        true
    }
    pub fn send(&mut self, action: Action) {
        if self.saver && matches!(action, Action::KeyboardBrightnessUp | Action::KeyboardLight) {
            return;
        }
        if self.busy {
            if repeatable(action)
                && let Some((last, count)) = self.queue.back_mut()
                && *last == action
            {
                *count = (*count + 1).min(20);
            } else if self.queue.len() < 16 {
                self.queue.push_back((action, 1));
            }
            return;
        }
        self.start(action, 1);
    }
    fn start(&mut self, action: Action, count: u8) {
        self.busy = true;
        let updates = self.updates.clone();
        gio::spawn_blocking(move || {
            let _ = updates.send(change(action, count));
        });
    }
}
fn run(program: &str, args: &[&str]) -> io::Result<String> {
    let out = super::command::output(
        Command::new(program).env("LC_ALL", "C").args(args),
        std::time::Duration::from_secs(2),
    )?;
    if !out.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&out.stderr).into_owned(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}
fn percent(text: &str) -> io::Result<u8> {
    text.split(|c: char| c.is_whitespace() || c == ',')
        .filter_map(|s| s.strip_suffix('%')?.parse::<u32>().ok())
        .max()
        .map(|n| n.min(100) as u8)
        .ok_or_else(|| io::Error::other("Missing percentage"))
}
fn change(action: Action, count: u8) -> io::Result<Level> {
    let plus = format!("+{}%", count * 5);
    let minus = format!("-{}%", count * 5);
    let decrease = format!("{}%-", count * 5);
    use Action::*;
    const SINK: &str = "@DEFAULT_SINK@";
    const KBD: &str = "--device=*kbd_backlight*";
    if matches!(action, VolumeUp | VolumeDown | Mute) {
        let args = match action {
            Mute => ["set-sink-mute", SINK, "toggle"],
            VolumeUp => ["set-sink-volume", SINK, plus.as_str()],
            _ => ["set-sink-volume", SINK, minus.as_str()],
        };
        run("pactl", &args)?;
        return match run("pactl", &["get-sink-mute", SINK])?.trim() {
            "Mute: yes" => Ok(Level::Muted),
            "Mute: no" => Ok(Level::Volume(percent(&run(
                "pactl",
                &["get-sink-volume", SINK],
            )?)?)),
            _ => Err(io::Error::other("Unknown sink mute state")),
        };
    }
    let display = matches!(action, BrightnessUp | BrightnessDown);
    let device = if display { "--class=backlight" } else { KBD };
    let step = match action {
        BrightnessUp | KeyboardBrightnessUp => plus.as_str(),
        BrightnessDown | KeyboardBrightnessDown => decrease.as_str(),
        KeyboardLight => {
            if run("brightnessctl", &[device, "get"])?
                .trim()
                .parse::<u32>()
                .map_err(io::Error::other)?
                == 0
            {
                "100%"
            } else {
                "0"
            }
        }
        _ => return Err(io::Error::other("Unknown control")),
    };
    let value = percent(&run("brightnessctl", &["-m", device, "set", step])?)?;
    Ok(if display {
        Level::Display(value)
    } else {
        Level::Keyboard(value)
    })
}

#[test]
fn device_levels() {
    assert_eq!(
        percent("intel_backlight,backlight,973,35%,2777\n").unwrap(),
        35
    );
    assert_eq!(
        percent("Volume: left: 220 / 31% / -4 dB, right: 301 / 41% / -3 dB").unwrap(),
        41
    );
    assert_eq!(percent("125%").unwrap(), 100);
    assert!(percent("unknown").is_err());
}
