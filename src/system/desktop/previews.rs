//! Event-driven desktop media preview queue. No filesystem reads or decoding
//! on the compositor/render thread. One worker per session, one visible page.
use image::RgbaImage;
use smithay::reexports::calloop::channel;
use std::{
    collections::{HashMap, HashSet},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use uwu_icons::thumbnails;

const SIZE: u32 = 48;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Stamp {
    dev: u64,
    inode: u64,
    len: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl Stamp {
    pub(crate) fn read(path: &Path) -> Option<Self> {
        thumbnails::kind(path)?;
        let metadata = path.metadata().ok()?;
        metadata.is_file().then(|| Self {
            dev: metadata.dev(),
            inode: metadata.ino(),
            len: metadata.len(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        })
    }
}

pub(crate) struct Result {
    path: PathBuf,
    stamp: Stamp,
    generation: u64,
    image: Option<Arc<RgbaImage>>,
}

#[derive(Default)]
pub(crate) struct Queue {
    stamps: HashMap<PathBuf, Stamp>,
    visible: Vec<PathBuf>,
    cache: HashMap<PathBuf, Option<Arc<RgbaImage>>>,
    active: Option<(PathBuf, Stamp)>,
    generation: Arc<AtomicU64>,
    sender: Option<channel::Sender<Result>>,
}

impl Queue {
    pub(crate) fn attach(&mut self, sender: channel::Sender<Result>) {
        self.sender = Some(sender);
    }

    pub(crate) fn sync(&mut self, stamps: HashMap<PathBuf, Stamp>) -> bool {
        if self.stamps == stamps {
            return false;
        }
        let mut changed = false;
        self.cache.retain(|path, preview| {
            let valid = self.stamps.get(path) == stamps.get(path);
            changed |= !valid && preview.is_some();
            valid
        });
        if self
            .active
            .as_ref()
            .is_some_and(|(path, stamp)| stamps.get(path) != Some(stamp))
        {
            self.generation.fetch_add(1, Ordering::Relaxed);
        }
        self.stamps = stamps;
        self.next();
        changed
    }

    pub(crate) fn set_visible(&mut self, paths: Vec<PathBuf>) {
        if self.visible != paths {
            let visible: HashSet<_> = paths.iter().map(PathBuf::as_path).collect();
            self.cache
                .retain(|path, _| visible.contains(path.as_path()));
            if self
                .active
                .as_ref()
                .is_some_and(|(path, _)| !visible.contains(path.as_path()))
            {
                self.generation.fetch_add(1, Ordering::Relaxed);
            }
            self.visible = paths;
        }
        self.next();
    }

    pub(crate) fn image(&self, path: &Path) -> Option<&Arc<RgbaImage>> {
        self.cache.get(path)?.as_ref()
    }

    fn next(&mut self) {
        if self.active.is_some() {
            return;
        }
        let Some(sender) = self.sender.clone() else {
            return;
        };
        let Some((path, stamp)) = self.visible.iter().find_map(|path| {
            if self.cache.contains_key(path) {
                return None;
            }
            self.stamps.get(path).map(|stamp| (path.clone(), *stamp))
        }) else {
            return;
        };
        self.active = Some((path.clone(), stamp));
        let generation = self.generation.clone();
        let revision = generation.load(Ordering::Relaxed);
        gio::spawn_blocking(move || {
            let image = (|| {
                if Stamp::read(&path) != Some(stamp) {
                    return None;
                }
                let kind = thumbnails::kind(&path)?;
                let pixels = thumbnails::decode(&path, kind, SIZE as i32, &generation, revision)?;
                if Stamp::read(&path) != Some(stamp) {
                    return None;
                }
                pixels.into_icon(SIZE).map(Arc::new)
            })();
            let _ = sender.send(Result {
                path,
                stamp,
                generation: revision,
                image,
            });
        });
    }

    pub(crate) fn finish(&mut self, result: Result) -> bool {
        self.active = None;
        let mut changed = false;
        if result.generation == self.generation.load(Ordering::Relaxed)
            && self.stamps.get(&result.path) == Some(&result.stamp)
            && self.visible.contains(&result.path)
        {
            changed = result.image.is_some();
            self.cache.insert(result.path, result.image);
        }
        self.next();
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replacement_invalidates_cached_preview() {
        let path = PathBuf::from("/desktop/a.png");
        let stamp = Stamp {
            dev: 1,
            inode: 1,
            len: 20,
            modified: (1, 0),
            changed: (1, 0),
        };
        let mut queue = Queue::default();
        queue.sync(HashMap::from([(path.clone(), stamp)]));
        queue.set_visible(vec![path.clone()]);
        queue
            .cache
            .insert(path.clone(), Some(Arc::new(RgbaImage::new(48, 48))));
        assert!(!queue.sync(HashMap::from([(path.clone(), stamp)])));
        assert!(queue.sync(HashMap::from([(path.clone(), Stamp { inode: 2, ..stamp })])));
        assert!(queue.image(&path).is_none());
    }
    #[test]
    fn old_page_result_does_not_repopulate_cache() {
        let path = PathBuf::from("/desktop/a.png");
        let stamp = Stamp {
            dev: 1,
            inode: 1,
            len: 20,
            modified: (1, 0),
            changed: (1, 0),
        };
        let mut queue = Queue::default();
        queue.sync(HashMap::from([(path.clone(), stamp)]));
        queue.set_visible(vec![path.clone()]);
        queue.active = Some((path.clone(), stamp));
        queue.set_visible(Vec::new());
        assert!(!queue.finish(Result {
            path: path.clone(),
            stamp,
            generation: 0,
            image: Some(Arc::new(RgbaImage::new(48, 48)))
        }));
        assert!(queue.image(&path).is_none());
    }
}
