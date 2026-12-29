//! Bridge UDisks events into calloop without running D-Bus in the render loop.
use crate::wayland::Session;
use gio::glib;
use smithay::reexports::calloop::{EventLoop, channel};

pub fn attach(event_loop: &EventLoop<Session>) -> std::io::Result<()> {
    let (updates, receiver) = channel::channel::<Vec<uwu_volumes::Volume>>();
    event_loop
        .handle()
        .insert_source(receiver, |event, _, state| {
            if let channel::Event::Msg(volumes) = event
                && state.shell.dock.set_removable_volumes(volumes)
            {
                state.invalidate_primary();
            }
        })
        .map_err(|error| error.error)?;
    std::thread::Builder::new()
        .name("uwu-removable-media".into())
        .spawn(move || {
            let context = glib::MainContext::new();
            let result = context.with_thread_default(|| {
                context.block_on(uwu_volumes::watch(|volumes| updates.send(volumes).is_ok()))
            });
            match result {
                Err(error) => {
                    tracing::warn!(%error, "Unable to initialize removable media context")
                }
                Ok(Err(error)) => tracing::warn!(%error, "Removable media monitoring stopped"),
                Ok(Ok(())) => {}
            }
        })?;
    Ok(())
}
