use super::{DisplayOutput, Session, mode_info};
use smithay::reexports::calloop::{
    EventLoop, Interest, Mode as Trigger, PostAction,
    generic::Generic,
    timer::{TimeoutAction, Timer},
};
use std::{io, os::unix::net::UnixDatagram, path::PathBuf, time::Duration};
use uwu_preferences::display::{Mode, Output, Request};
struct Trial {
    output: String,
    mode: Mode,
    transform: Option<(u16, uwu_preferences::Rotation)>,
    client: PathBuf,
    waiting: bool,
}
pub(crate) struct Control {
    directory: tempfile::TempDir,
    socket: UnixDatagram,
    trial: Option<Trial>,
    serial: u64,
}
impl Control {
    pub(super) fn attach(
        events: &EventLoop<'static, Session>,
        state: &mut Session,
    ) -> io::Result<()> {
        let directory = tempfile::Builder::new()
            .prefix("uwu-out-")
            .tempdir_in(gio::glib::user_runtime_dir())?;
        let socket = UnixDatagram::bind(directory.path().join("control"))?;
        socket.set_nonblocking(true)?;
        let handle = events.handle().downgrade();
        events
            .handle()
            .insert_source(
                Generic::new(socket.try_clone()?, Interest::READ, Trigger::Level),
                move |_, fd, state| {
                    let mut bytes = [0; 512];
                    let Ok((n, addr)) = fd.recv_from(&mut bytes) else {
                        return Ok(PostAction::Continue);
                    };
                    let Some(control) = state.outputs_control.as_mut() else {
                        return Ok(PostAction::Remove);
                    };
                    let Some(path) = addr
                        .as_pathname()
                        .filter(|p| p.parent() == Some(control.directory.path()))
                    else {
                        return Ok(PostAction::Continue);
                    };
                    let mut transform = None;
                    let request = serde_json::from_slice::<Request>(&bytes[..n]).map(|r| match r {
                        Request::Configure(name, mode, scale @ 50..=400, rotation) => {
                            transform = Some((scale, rotation));
                            Request::Preview(name, mode)
                        }
                        other => other,
                    });
                    match request {
                        Ok(Request::Preview(output, mode))
                            if control.trial.is_none()
                                && !state.lock.locked()
                                && !state.sleep.quiescing() =>
                        {
                            let serial = control.serial.wrapping_add(1);
                            let Some(handle) = handle.upgrade() else {
                                return Ok(PostAction::Remove);
                            };
                            let timer = Timer::from_duration(Duration::from_secs(15));
                            if handle
                                .insert_source(timer, move |_, _, state| {
                                    if let Some(c) = &mut state.outputs_control
                                        && c.serial == serial
                                        && c.trial.take().is_some()
                                    {
                                        state.resize_nested = true;
                                        state.dirty = true;
                                    }
                                    TimeoutAction::Drop
                                })
                                .is_ok()
                            {
                                control.serial = serial;
                                control.trial = Some(Trial {
                                    output,
                                    mode,
                                    transform,
                                    client: path.to_owned(),
                                    waiting: true,
                                });
                                state.resize_nested = true;
                                state.dirty = true;
                            }
                        }
                        Ok(Request::Cancel)
                            if control.trial.as_ref().is_some_and(|t| t.client == path) =>
                        {
                            control.trial = None;
                            state.resize_nested = true;
                            state.dirty = true;
                        }
                        _ => {
                            let _ = fd.send_to(b"busy", path);
                        }
                    }
                    Ok(PostAction::Continue)
                },
            )
            .map_err(|e| e.error)?;
        state.launcher.displays = Some(directory.path().to_owned());
        state.outputs_control = Some(Self {
            directory,
            socket,
            trial: None,
            serial: 0,
        });
        Ok(())
    }
    pub(super) fn preview(&self, name: &str, config: &mut uwu_preferences::OutputPreferences) {
        if let Some(t) = self.trial.as_ref().filter(|t| t.output == name) {
            t.mode.apply(config);
            if let Some((scale, rotation)) = t.transform {
                config.scale_percent = Some(scale);
                config.rotation = rotation;
            }
        }
    }
    pub(super) fn awaiting(&self) -> bool {
        self.trial.as_ref().is_some_and(|t| t.waiting)
    }
    pub(super) fn presented(&mut self, output: &smithay::output::Output, actual: Mode) {
        if let Some(t) = &mut self.trial
            && t.output == output.name()
            && t.transform.is_none_or(|(scale, rotation)| {
                let config = actual_settings(output);
                config.scale_percent == Some(scale) && config.rotation == rotation
            })
            && t.mode == actual
            && t.waiting
        {
            t.waiting = false;
            let _ = self.socket.send_to(b"presented", &t.client);
        }
    }
    pub(super) fn publish(&self, heads: &[DisplayOutput]) {
        let outputs: Vec<_> = heads
            .iter()
            .map(|h| Output {
                name: h.output.name(),
                current: mode_info(h.output.current_mode().expect("configured output")),
                settings: Some(actual_settings(&h.output)),
                modes: h
                    .modes
                    .iter()
                    .map(|m| mode_info(super::Mode::from(*m)))
                    .collect(),
            })
            .collect();
        let write = || -> io::Result<()> {
            let file = tempfile::NamedTempFile::new_in(self.directory.path())?;
            serde_json::to_writer(&file, &outputs)?;
            file.persist(self.directory.path().join("outputs.json"))?;
            Ok(())
        };
        if let Err(error) = write() {
            tracing::warn!(%error,"Display catalog");
        }
    }
}

fn actual_settings(output: &smithay::output::Output) -> uwu_preferences::OutputPreferences {
    use smithay::utils::Transform;
    use uwu_preferences::Rotation;
    uwu_preferences::OutputPreferences {
        scale_percent: Some((output.current_scale().fractional_scale() * 100.).round() as u16),
        rotation: match output.current_transform() {
            Transform::_90 => Rotation::Left,
            Transform::_180 => Rotation::Inverted,
            Transform::_270 => Rotation::Right,
            _ => Rotation::Normal,
        },
        ..Default::default()
    }
}
