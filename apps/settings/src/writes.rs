//! A single in-flight GIO job, with a bounded set of pending absolute values.
//! Relative edits (e.g. moving an indicator) retain their order.
use super::{App, Cell, Duration, Rc, RefCell, gio, glib};
use gtk::prelude::*;
use std::io;
use uwu_preferences::Preferences;

type Edit = Box<dyn FnOnce(&mut Preferences) -> io::Result<()> + Send>;
type Done = Box<dyn FnOnce(&Rc<App>)>;
struct Change {
    key: Option<usize>,
    edit: Edit,
    done: Done,
}
#[derive(Default)]
pub(super) struct Writer {
    running: Cell<bool>,
    revision: Cell<u64>,
    closing: Cell<bool>,
    pending: RefCell<Vec<Change>>,
}

impl App {
    pub(super) fn write(
        self: &Rc<Self>,
        key: Option<usize>,
        edit: impl FnOnce(&mut Preferences) -> io::Result<()> + Send + 'static,
        done: impl FnOnce(&Rc<Self>) + 'static,
    ) {
        let writer = &self.writer;
        let mut pending = writer.pending.borrow_mut();
        if key.is_some()
            && let Some(i) = pending.iter().rposition(|c| c.key == key)
        {
            pending.remove(i);
        }
        pending.push(Change {
            key,
            edit: Box::new(edit),
            done: Box::new(done),
        });
        writer.revision.set(writer.revision.get().wrapping_add(1));
        drop(pending);
        if writer.running.replace(true) {
            return;
        }
        let app = self.clone();
        let hold = self.window.application().map(|a| a.hold());
        glib::MainContext::default().spawn_local(async move {
            let _hold = hold;
            let w = &app.writer;
            let mut failed = false;
            while !w.pending.borrow().is_empty() {
                glib::timeout_future(Duration::from_millis(80)).await;
                let id = w.revision.get();
                let (edits, callbacks): (Vec<_>, Vec<_>) = w
                    .pending
                    .take()
                    .into_iter()
                    .map(|c| (c.edit, c.done))
                    .unzip();
                let result = gio::spawn_blocking(move || {
                    Preferences::edit(move |p| {
                        for edit in edits {
                            edit(p)?;
                        }
                        Ok(())
                    })
                })
                .await
                .unwrap_or_else(|_| Err(io::Error::other("Запись прервана")));
                match result {
                    Ok(()) => {
                        for callback in callbacks {
                            callback(&app);
                        }
                    }
                    Err(e) => {
                        failed = true;
                        app.message(
                            &format!("Не удалось сохранить настройки ({id}) — {e}"),
                            true,
                        );
                    }
                }
                if id == w.revision.get() {
                    if let Ok(p) = Preferences::load() {
                        app.panel_controls.sync(&p);
                        app.power.sync(&p);
                        app.model.borrow_mut().notification_values =
                            (p.notification_seconds(), p.notifications_are_disabled());
                    }
                    app.place_notification_controls();
                    app.place_panel_controls();
                    app.canvas.queue_draw();
                }
            }
            w.running.set(false);
            if w.closing.replace(false) && !failed {
                app.window.close();
            }
        });
    }
    pub(super) fn defer_close(&self) -> bool {
        let pending = self.writer.running.get();
        self.writer.closing.set(pending);
        pending
    }
}
