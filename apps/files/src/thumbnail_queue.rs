//! One idle callback or one decoder per view. A new generation cancels stale work.
use gtk::{TreePath, gdk_pixbuf::Pixbuf, glib};
use std::{
    cell::Cell,
    ops::RangeInclusive,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use uwu_icons::thumbnails::{self, Kind};

#[derive(Default)]
pub(super) struct Queue {
    generation: Arc<AtomicU64>,
    pending: Cell<bool>,
}

impl Queue {
    pub fn cancel(&self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
    }
}

pub(super) fn visible_rows((first, last): (TreePath, TreePath)) -> Option<RangeInclusive<i32>> {
    Some(*first.indices().first()?..=*last.indices().first()?)
}

pub(super) trait ThumbnailView: Sized + 'static {
    type Id: Copy + 'static;
    fn queue(&self) -> &Queue;
    fn next_thumbnail(&self) -> Option<(Self::Id, PathBuf, Kind, i32)>;
    fn store_thumbnail(&self, id: Self::Id, preview: Option<Pixbuf>);

    fn schedule_thumbnails(self: &Rc<Self>) {
        if self.queue().pending.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            let Some(view) = weak.upgrade() else { return };
            let Some((id, path, kind, size)) = view.next_thumbnail() else {
                view.queue().pending.set(false);
                return;
            };
            let generation = view.queue().generation.clone();
            let revision = generation.load(Ordering::Relaxed);
            glib::MainContext::default().spawn_local(async move {
                let result = gio::spawn_blocking(move || {
                    thumbnails::decode(&path, kind, size, &generation, revision)
                })
                .await;
                let Some(view) = weak.upgrade() else { return };
                view.queue().pending.set(false);
                if view.queue().generation.load(Ordering::Relaxed) == revision {
                    let preview = result.ok().flatten().map(thumbnails::Pixels::pixbuf);
                    view.store_thumbnail(id, preview);
                }
                view.schedule_thumbnails();
            });
        });
    }
}
