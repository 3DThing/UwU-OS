mod backend;
mod shell;
mod system;
mod wayland;

use std::{error::Error, ffi::OsString, path::PathBuf};

use smithay::reexports::{calloop::EventLoop, wayland_server::Display};

use backend::nested;
use wayland::Session;

// A separate login does not inherit the authentication agent of another desktop.
fn start_auth_agent(session: &Session) -> Option<std::process::Child> {
    let path = std::env::current_exe()
        .ok()?
        .with_file_name("uwu-polkit-agent");
    let mut command = std::process::Command::new(path);
    session
        .launcher
        .configure_application(&mut command, &session.socket);
    match command
        .env("GDK_BACKEND", "wayland")
        .env("GTK_USE_PORTAL", "0")
        .spawn()
    {
        Ok(child) => Some(child),
        Err(error) => {
            tracing::warn!(%error, "Unable to start the authentication agent");
            None
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    use tracing_subscriber::{Layer, prelude::*};
    // Keyboard and libinput instrumentation can include keycodes/keysyms.
    // Never log those targets, even when RUST_LOG enables TRACE.
    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_filter(tracing_subscriber::filter::filter_fn(|meta| {
            !meta.target().starts_with("smithay::input::keyboard") && !meta.target().starts_with("smithay::backend::libinput")
        })).with_filter(tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(
                "warn,uwu_session::system::session_power=info,uwu_session::backend::drm=info"))))
        .init();

    let mut args = std::env::args_os().skip(1);
    const USAGE: &str = "Usage: uwu-session [--standalone | --drm] [--live-design DIRECTORY] [-- PROGRAM [ARGS...]]\n       uwu-session --reset-preferences";
    let mut design = None;
    let mut standalone = false;
    let mut drm = false;
    let mut command: Vec<OsString> = Vec::new();
    while let Some(flag) = args.next() {
        match flag.to_str() {
            Some("--standalone") if !drm => standalone = true,
            Some("--drm") if !standalone => drm = true,
            Some("--live-design") if design.is_none() => {
                let directory = PathBuf::from(args.next().ok_or(USAGE)?);
                design = Some(directory.canonicalize()?);
            }
            Some("--") => {
                command.extend(args);
                if command.is_empty() {
                    return Err(USAGE.into());
                }
                break;
            }
            Some("--reset-preferences")
                if !drm && !standalone && design.is_none() && args.next().is_none() =>
            {
                for path in uwu_preferences::Preferences::reset()? {
                    println!("Previous preferences saved: {}", path.display());
                }
                println!("Preferences reset");
                return Ok(());
            }
            Some("--new-window") if !drm && !standalone && design.is_none() => {
                let id = args
                    .next()
                    .and_then(|s| s.into_string().ok())
                    .filter(|id| !id.contains('/') && args.next().is_none())
                    .ok_or(USAGE)?;
                let app = gio::DesktopAppInfo::new(&format!("{id}.desktop"))
                    .ok_or("Missing application")?;
                let action =
                    system::launch::new_window_action(&app).ok_or("Missing new window action")?;
                app.launch_action(&action, None::<&gio::AppLaunchContext>);
                return Ok(());
            }
            Some("--version" | "-V") => {
                println!(
                    "uwu-session {} ({})",
                    env!("CARGO_PKG_VERSION"),
                    option_env!("UWU_BUILD_REVISION").unwrap_or("unknown revision")
                );
                return Ok(());
            }
            Some("--help" | "-h") => {
                println!("{USAGE}");
                return Ok(());
            }
            _ => return Err(USAGE.into()),
        }
    }

    let mut event_loop = EventLoop::try_new()?;
    let display = Display::new()?;
    let mut session = Session::new(&event_loop, display, command, drm)?;
    if standalone || drm {
        system::session_power::attach(&event_loop, &mut session)?;
    }
    if drm {
        session.attach_lock_auth()?;
        backend::drm::attach(&event_loop, &mut session, design)?;
    } else {
        nested::attach(&event_loop, &mut session, design, standalone)?;
    }

    session.configure_portals(&event_loop)?;

    println!(
        "UwU OS revision: {}",
        option_env!("UWU_BUILD_REVISION").unwrap_or("unknown revision")
    );
    println!("UwU OS Wayland socket: {}", session.socket.display());
    if let Some(address) = session.application_bus() {
        println!("UwU OS D-Bus address: {address}");
    }
    let menu = uwu_preferences::shortcuts::label(
        &session.shell.dock.system_bindings,
        uwu_preferences::shortcuts::Command::Menu,
    );
    if menu.is_empty() {
        println!("Launcher shortcut disabled");
    } else {
        println!("{menu}: open or close the launcher");
    }
    let mut auth_agent = (standalone || drm)
        .then(|| start_auth_agent(&session))
        .flatten();
    system::power::attach(&event_loop, &mut session, drm)?;
    let run_result = event_loop.run(None, &mut session, |session| {
        session.maintain_lock();
        system::session_power::progress(session);
        session.schedule_lock_animation();
        if std::mem::take(&mut session.cursor_changed) {
            session.invalidate_cursor();
        }
        let all = std::mem::take(&mut session.dirty);
        if all || !session.dirty_outputs.is_empty() || !session.cursor_outputs.is_empty() {
            tracing::debug!(target: "uwu_redraw", reason = "dispatch", "Redraw event");
            if let Some(request) = &session.request_redraw {
                request(all, &session.dirty_outputs, &session.cursor_outputs);
            }
            session.dirty_outputs.clear();
            session.cursor_outputs.clear();
        }
        if let Err(error) = session.display.flush_clients() {
            session.fatal_error = Some(error.into());
            session.stop.stop();
        }
    });
    if drm
        && run_result.is_ok()
        && session.fatal_error.is_none()
        && let Err(error) = session.save_login_windows()
    {
        tracing::warn!(%error, "Cannot save desktop session");
    }
    // Release the physical seat and renderer before potentially slow child
    // or recording shutdown. The greeter must not wait for encoder cleanup.
    let recording = session.video_capture.take().map(|mut recording| {
        recording.stop();
        recording
    });
    let fatal_error = session.fatal_error.take();
    if let Some(shutdown) = session.shutdown_backend.take() {
        shutdown();
    }
    session.request_redraw = None;
    session.dmabuf_import = None;
    session.switch_vt = None;
    session.syncobj = None;
    drop(event_loop);
    if let Some(worker) = session.power_worker.take() {
        worker.finish();
    }
    drop(session);
    if let Some(agent) = &mut auth_agent {
        let _ = agent.kill();
        let _ = agent.wait();
    }
    if let Some(recording) = recording {
        recording.finish();
    }
    run_result?;
    if let Some(error) = fatal_error {
        return Err(error);
    }
    Ok(())
}
