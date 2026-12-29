use gio::{glib, prelude::*};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

fn error(message: impl std::fmt::Display) -> glib::Error {
    glib::Error::new(gio::IOErrorEnum::Failed, &message.to_string())
}

pub fn transfer(
    sources: &[gio::File],
    directory: &gio::File,
    cut: bool,
) -> Result<(), glib::Error> {
    transfer_cancellable(sources, directory, cut, &gio::Cancellable::new(), |_, _| {}).into_result()
}

#[derive(Debug, Default)]
pub struct TransferReport {
    pub succeeded: usize,
    pub skipped: usize,
    pub failures: Vec<String>,
    pub unstarted: usize,
    pub cancelled: bool,
}
impl TransferReport {
    pub fn into_result(self) -> Result<(), glib::Error> {
        if self.failures.is_empty() {
            if !self.cancelled {
                return Ok(());
            }
            if self.succeeded == 0 && self.skipped == 0 {
                return Err(glib::Error::new(
                    gio::IOErrorEnum::Cancelled,
                    "Операция отменена",
                ));
            }
        }
        let status = if self.cancelled {
            "Операция отменена."
        } else {
            "Операция завершена с ошибками."
        };
        Err(error(format!(
            "{status} Успешно {}, пропущено {}, ошибок {}, не начато {}.\n{}",
            self.succeeded,
            self.skipped,
            self.failures.len(),
            self.unstarted,
            self.failures.join("\n")
        )))
    }
}

/// Report completed top-level entries; cancellation is checked during GIO copy
/// and between directory entries. Already completed moves are not rolled back.
pub fn transfer_cancellable(
    sources: &[gio::File],
    directory: &gio::File,
    cut: bool,
    cancel: &gio::Cancellable,
    mut progress: impl FnMut(usize, usize),
) -> TransferReport {
    let mut report = TransferReport {
        unstarted: sources.len(),
        ..Default::default()
    };
    let local_destination = directory.path().and_then(|path| path.canonicalize().ok());
    progress(0, sources.len());
    for (index, source) in sources.iter().enumerate() {
        if cancel.is_cancelled() {
            report.cancelled = true;
            break;
        }
        report.unstarted -= 1;
        let mut skipped = false;
        let result = (|| {
            let inside_local_source = local_destination.as_ref().is_some_and(|destination| {
                source.path().is_some_and(|path| {
                    path.symlink_metadata().is_ok_and(|info| info.is_dir())
                        && path
                            .canonicalize()
                            .is_ok_and(|source| destination.starts_with(source))
                })
            });
            if directory.equal(source) || directory.has_prefix(source) || inside_local_source {
                return Err(error("Нельзя поместить папку внутрь неё самой"));
            }
            let name = source.basename().ok_or_else(|| error("Нет имени файла"))?;
            let target = directory.child(&name);
            if cut {
                if source.equal(&target) {
                    skipped = true;
                    return Ok(());
                }
                move_tree(source, &target, cancel)
            } else {
                copy_tree_cancellable(source, &target, false, cancel)
            }
        })();
        match result {
            Err(problem) if problem.matches(gio::IOErrorEnum::Cancelled) => {
                report.cancelled = true;
                break;
            }
            Err(problem) => report
                .failures
                .push(format!("{} — {problem}", source.parse_name())),
            Ok(()) if skipped => report.skipped += 1,
            Ok(()) => report.succeeded += 1,
        }
        progress(index + 1, sources.len());
    }
    report
}

// GIO's local check-then-rename can replace a concurrently published
// destination. Use the kernel's atomic exclusion for native Linux paths.
fn move_exclusive(
    source: &gio::File,
    target: &gio::File,
    cancel: &gio::Cancellable,
) -> Result<(), glib::Error> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    cancel.set_error_if_cancelled()?;
    if source.is_native()
        && target.is_native()
        && let (Some(from), Some(to)) = (source.path(), target.path())
    {
        return renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE).map_err(|e| {
            let code = match e {
                rustix::io::Errno::EXIST | rustix::io::Errno::NOTEMPTY => gio::IOErrorEnum::Exists,
                rustix::io::Errno::XDEV => gio::IOErrorEnum::NotSupported,
                rustix::io::Errno::NOENT => gio::IOErrorEnum::NotFound,
                rustix::io::Errno::ACCESS => gio::IOErrorEnum::PermissionDenied,
                _ => gio::IOErrorEnum::Failed,
            };
            glib::Error::new(code, &e.to_string())
        });
    }
    source.move_(
        target,
        gio::FileCopyFlags::NOFOLLOW_SYMLINKS | gio::FileCopyFlags::NO_FALLBACK_FOR_MOVE,
        Some(cancel),
        None,
    )
}

fn move_tree(
    source: &gio::File,
    target: &gio::File,
    cancel: &gio::Cancellable,
) -> Result<(), glib::Error> {
    match move_exclusive(source, target, cancel) {
        Err(problem)
            if problem.matches(gio::IOErrorEnum::WouldRecurse)
                || problem.matches(gio::IOErrorEnum::NotSupported) =>
        {
            let path = source
                .path()
                .ok_or_else(|| error("Безопасный перенос удалённого файла не поддерживается"))?;
            let before = snapshot(&path, cancel)?;
            copy_tree_cancellable(source, target, true, cancel)?;
            retire_source(&path, &before, cancel, || {
                source.trash(gio::Cancellable::NONE)
            })
            .map_err(|problem| {
                error(format!(
                    "Копия сохранена в {}; оригинал не удалён безвозвратно: {problem}",
                    target.parse_name()
                ))
            })
        }
        result => result,
    }
}

#[cfg(test)]
fn copy_tree(source: &gio::File, target: &gio::File, moving: bool) -> Result<(), glib::Error> {
    copy_tree_cancellable(source, target, moving, &gio::Cancellable::new())
}

fn copy_tree_cancellable(
    source: &gio::File,
    target: &gio::File,
    moving: bool,
    cancel: &gio::Cancellable,
) -> Result<(), glib::Error> {
    let query = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;
    let mut flags = gio::FileCopyFlags::NOFOLLOW_SYMLINKS;
    if moving {
        flags |= gio::FileCopyFlags::ALL_METADATA;
    }
    cancel.set_error_if_cancelled()?;
    let parent = target
        .parent()
        .ok_or_else(|| error("Нет родительской папки"))?;
    let staging = parent.child(format!(".uwu-copy-{}", glib::uuid_string_random()));
    let directory = source.query_file_type(query, Some(cancel)) == gio::FileType::Directory;
    let mut copied = false;
    let result = if directory {
        staging.make_directory(Some(cancel))?;
        copy_children(source, &staging, flags, cancel)
    } else {
        source.copy(&staging, flags, Some(cancel), None)
    }
    .and_then(|()| {
        copied = true;
        cancel.set_error_if_cancelled()?;
        let publish = |destination: &gio::File| move_exclusive(&staging, destination, cancel);
        if !moving && source.equal(target) {
            let name = target.basename().ok_or_else(|| error("Нет имени файла"))?;
            publish_duplicate(&parent, &name, cancel, publish)
        } else {
            publish(target)
        }
    });
    if let Err(problem) = &result {
        let cleanup = if directory {
            match staging.path() {
                Some(path) => rollback_local(&path).map_err(error),
                None => delete_tree(&staging),
            }
        } else if problem.matches(gio::IOErrorEnum::Exists) && !copied {
            Ok(())
        } else {
            staging.delete(gio::Cancellable::NONE)
        };
        if let Err(cleanup) = cleanup
            && !cleanup.matches(gio::IOErrorEnum::NotFound)
        {
            return Err(error(format!(
                "{problem}. Не удалось удалить {} — {cleanup}",
                staging.parse_name()
            )));
        }
    }
    result
}

// Only a conflict publishing the completed copy can advance the suffix.
fn publish_duplicate(
    parent: &gio::File,
    name: &Path,
    cancel: &gio::Cancellable,
    publish: impl Fn(&gio::File) -> Result<(), glib::Error>,
) -> Result<(), glib::Error> {
    let mut index = 1u64;
    loop {
        cancel.set_error_if_cancelled()?;
        let mut duplicate = OsString::from(name.file_stem().unwrap_or(name.as_os_str()));
        if index == 1 {
            duplicate.push(" (копия)");
        } else {
            duplicate.push(format!(" (копия {index})"));
        }
        if let Some(extension) = name.extension() {
            duplicate.push(".");
            duplicate.push(extension);
        }
        match publish(&parent.child(&duplicate)) {
            Err(problem) if problem.matches(gio::IOErrorEnum::Exists) => index += 1,
            result => return result,
        }
    }
}

fn copy_children(
    source: &gio::File,
    target: &gio::File,
    flags: gio::FileCopyFlags,
    cancellable: &gio::Cancellable,
) -> Result<(), glib::Error> {
    let query = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;
    let cancel = Some(cancellable);
    let mut pending = vec![(source.clone(), target.clone(), false)];
    while let Some((source, target, finalize)) = pending.pop() {
        cancellable.set_error_if_cancelled()?;
        if finalize {
            let attributes = target.build_attribute_list_for_copy(flags, cancel)?;
            let info = source.query_info(&attributes, query, cancel)?;
            info.remove_attribute("standard::size");
            target.set_attributes_from_info(&info, query, cancel)?;
            continue;
        }
        pending.push((source.clone(), target.clone(), true));
        let entries = source.enumerate_children("standard::name,standard::type", query, cancel)?;
        while let Some(entry) = entries.next_file(cancel)? {
            let source = source.child(entry.name());
            let target = target.child(entry.name());
            if entry.file_type() == gio::FileType::Directory {
                target.make_directory(cancel)?;
                pending.push((source, target, false));
            } else {
                source.copy(&target, flags, cancel, None)?;
            }
        }
    }
    Ok(())
}

// Restore access only on opened directories under the newly created staging root.
// Descent stays relative to pinned descriptors and never follows a symlink.
fn rollback_local(root: &Path) -> rustix::io::Result<()> {
    use rustix::fs::{AtFlags, Dir, Mode, OFlags, fchmod, open, openat, unlinkat};
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let parent = open(
        root.parent().unwrap(),
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let name = root.file_name().unwrap();
    let fd = openat(&parent, name, flags, Mode::empty())?;
    let mut stack = vec![(fd, name.to_owned(), None::<Dir>)];
    while let Some((fd, _, entries)) = stack.last_mut() {
        if entries.is_none() {
            fchmod(&*fd, Mode::RWXU)?;
            *entries = Some(Dir::read_from(&*fd)?);
        }
        if let Some(entry) = entries.as_mut().unwrap().next() {
            let entry = entry?;
            let name = entry.file_name();
            if name == c"." || name == c".." {
                continue;
            }
            match unlinkat(&*fd, name, AtFlags::empty()) {
                Ok(()) => (),
                Err(rustix::io::Errno::ISDIR) => {
                    use std::os::unix::ffi::OsStrExt;
                    let child = openat(&*fd, name, flags, Mode::empty())?;
                    stack.push((
                        child,
                        std::ffi::OsStr::from_bytes(name.to_bytes()).to_owned(),
                        None,
                    ));
                }
                Err(e) => return Err(e),
            }
        } else {
            let (_, name, _) = stack.pop().unwrap();
            unlinkat(
                stack.last().map_or(&parent, |frame| &frame.0),
                name,
                AtFlags::REMOVEDIR,
            )?;
        }
    }
    Ok(())
}

fn delete_tree(file: &gio::File) -> Result<(), glib::Error> {
    let flags = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;
    let cancel = gio::Cancellable::NONE;
    let mut pending = vec![(file.clone(), false)];
    while let Some((file, finalize)) = pending.pop() {
        if !finalize && file.query_file_type(flags, cancel) == gio::FileType::Directory {
            pending.push((file.clone(), true));
            let entries = file.enumerate_children("standard::name", flags, cancel)?;
            while let Some(entry) = entries.next_file(cancel)? {
                pending.push((file.child(entry.name()), false));
            }
        } else {
            file.delete(cancel)?;
        }
    }
    Ok(())
}

// Include identity, size and timestamps rather than trusting directory mtime.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Stamp {
    dev: u64,
    ino: u64,
    mode: u32,
    size: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
}

fn stamp(path: &Path) -> Result<Stamp, glib::Error> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::symlink_metadata(path).map_err(error)?;
    Ok(Stamp {
        dev: m.dev(),
        ino: m.ino(),
        mode: m.mode(),
        size: m.size(),
        mtime: (m.mtime(), m.mtime_nsec()),
        ctime: (m.ctime(), m.ctime_nsec()),
    })
}

fn snapshot(
    root: &Path,
    cancel: &gio::Cancellable,
) -> Result<std::collections::BTreeMap<PathBuf, Stamp>, glib::Error> {
    let mut result = std::collections::BTreeMap::new();
    let mut pending = vec![root.to_owned()];
    while let Some(path) = pending.pop() {
        cancel.set_error_if_cancelled()?;
        let metadata = stamp(&path)?;
        if metadata.mode & 0o170000 == 0o040000 {
            for item in std::fs::read_dir(&path).map_err(error)? {
                pending.push(item.map_err(error)?.path());
            }
        }
        result.insert(path, metadata);
    }
    Ok(result)
}

fn retire_source(
    root: &Path,
    before: &std::collections::BTreeMap<PathBuf, Stamp>,
    cancel: &gio::Cancellable,
    trash: impl FnOnce() -> Result<(), glib::Error>,
) -> Result<(), glib::Error> {
    if &snapshot(root, cancel)? != before {
        return Err(error(
            "Исходный файл изменился во время переноса; копия и оригинал сохранены",
        ));
    }
    cancel.set_error_if_cancelled()?;
    // The remaining check/rename race cannot be eliminated for arbitrary writers.
    // Move the entire original into recoverable trash, never unlink the entries.
    // If trash is not supported on this filesystem, retain the original.
    trash()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_publication_stops_on_errors_and_cancellation() {
        use std::cell::Cell;
        let parent = gio::File::for_path("/tmp");
        let cancel = gio::Cancellable::new();
        let attempts = Cell::new(0);
        let failure = publish_duplicate(&parent, Path::new("file.txt"), &cancel, |_| {
            attempts.set(attempts.get() + 1);
            Err(glib::Error::new(gio::IOErrorEnum::NoSpace, "full"))
        })
        .unwrap_err();
        assert!(failure.matches(gio::IOErrorEnum::NoSpace));
        assert_eq!(attempts.get(), 1);
        let failure = publish_duplicate(&parent, Path::new("file.txt"), &cancel, |_| {
            attempts.set(attempts.get() + 1);
            cancel.cancel();
            Err(glib::Error::new(gio::IOErrorEnum::Exists, "exists"))
        })
        .unwrap_err();
        assert!(failure.matches(gio::IOErrorEnum::Cancelled));
        assert_eq!(attempts.get(), 2);
    }

    #[test]
    fn duplicate_names_preserve_existing_files_and_nested_symlinks() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("folder");
        std::fs::create_dir_all(source.join("nested")).unwrap();
        std::fs::write(source.join("nested/.hidden"), b"content").unwrap();
        symlink("nested/.hidden", source.join("link")).unwrap();
        let directory = gio::File::for_path(root.path());
        let files = [gio::File::for_path(&source)];
        for _ in 0..11 {
            transfer(&files, &directory, false).unwrap();
        }
        for index in 0..=11 {
            let name = match index {
                0 => "folder".to_owned(),
                1 => "folder (копия)".to_owned(),
                _ => format!("folder (копия {index})"),
            };
            let path = root.path().join(name);
            assert_eq!(
                std::fs::read(path.join("nested/.hidden")).unwrap(),
                b"content"
            );
            assert_eq!(
                std::fs::read_link(path.join("link")).unwrap(),
                Path::new("nested/.hidden")
            );
        }
        let source = root.path().join(".hidden.txt");
        std::fs::write(&source, b"hidden").unwrap();
        transfer(&[gio::File::for_path(source)], &directory, false).unwrap();
        assert_eq!(
            std::fs::read(root.path().join(".hidden (копия).txt")).unwrap(),
            b"hidden"
        );
    }

    #[test]
    fn concurrent_duplicates_do_not_overwrite_each_other() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("file.txt");
        std::fs::write(&source, b"content").unwrap();
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let directory = root.path().to_owned();
                let source = source.clone();
                std::thread::spawn(move || {
                    transfer(
                        &[gio::File::for_path(source)],
                        &gio::File::for_path(directory),
                        false,
                    )
                    .unwrap();
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        let entries: Vec<_> = std::fs::read_dir(root.path()).unwrap().collect();
        assert_eq!(entries.len(), 9);
        for entry in entries {
            assert_eq!(std::fs::read(entry.unwrap().path()).unwrap(), b"content");
        }
    }
    #[test]
    fn copying_a_selected_directory_in_place_preserves_both_trees() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("folder");
        std::fs::create_dir(&source).unwrap();
        std::fs::write(source.join("document.txt"), b"content").unwrap();
        let directory = gio::File::for_path(root.path());
        let files = [gio::File::for_path(&source)];
        transfer(&files, &directory, false).unwrap();
        transfer(&files, &directory, false).unwrap();
        for name in ["folder", "folder (копия)", "folder (копия 2)"] {
            assert_eq!(
                std::fs::read(root.path().join(name).join("document.txt")).unwrap(),
                b"content"
            );
        }
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 3);
    }

    #[test]
    fn copied_directories_preserve_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        let nested = source.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("file"), b"content").unwrap();
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o750)).unwrap();
        std::fs::set_permissions(&nested, std::fs::Permissions::from_mode(0o700)).unwrap();
        let destination = root.path().join("destination");
        copy_tree(
            &gio::File::for_path(&source),
            &gio::File::for_path(&destination),
            false,
        )
        .unwrap();
        assert_eq!(
            std::fs::metadata(&destination)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o750
        );
        assert_eq!(
            std::fs::metadata(destination.join("nested"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::read(destination.join("nested/file")).unwrap(),
            b"content"
        );
    }

    #[test]
    fn copying_into_a_symlink_to_the_source_is_rejected() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("folder");
        let alias = root.path().join("alias");
        std::fs::create_dir(&source).unwrap();
        std::os::unix::fs::symlink(&source, &alias).unwrap();
        let files = [gio::File::for_path(&source)];
        assert!(transfer(&files, &gio::File::for_path(alias), false).is_err());
        assert_eq!(std::fs::read_dir(source).unwrap().count(), 0);
    }

    #[test]
    fn modified_tree_is_detected_before_source_deletion() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("file");
        std::fs::write(&file, b"old").unwrap();
        let before = snapshot(root.path(), &gio::Cancellable::new()).unwrap();
        std::fs::write(&file, b"changed content").unwrap();
        assert_ne!(
            before,
            snapshot(root.path(), &gio::Cancellable::new()).unwrap()
        );
        assert!(
            retire_source(root.path(), &before, &gio::Cancellable::new(), || panic!(
                "changed source must not be retired"
            ))
            .is_err()
        );
        assert_eq!(std::fs::read(file).unwrap(), b"changed content");
    }

    #[test]
    fn source_retirement_does_not_remove_new_entries() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("source");
        std::fs::create_dir(&dir).unwrap();
        let before = snapshot(&dir, &gio::Cancellable::new()).unwrap();
        let new_file = dir.join("new");
        std::fs::write(&new_file, b"new").unwrap();
        assert!(
            retire_source(&dir, &before, &gio::Cancellable::new(), || panic!(
                "new file must not be retired"
            ))
            .is_err()
        );
        assert_eq!(std::fs::read(new_file).unwrap(), b"new");
    }
    #[test]
    fn cancelled_transfer_does_not_create_destination() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        let target = root.path().join("target");
        std::fs::write(&source, b"data").unwrap();
        std::fs::create_dir(&target).unwrap();
        let cancel = gio::Cancellable::new();
        cancel.cancel();
        let result = transfer_cancellable(
            &[gio::File::for_path(&source)],
            &gio::File::for_path(&target),
            true,
            &cancel,
            |_, _| {},
        );
        assert!(
            result
                .into_result()
                .unwrap_err()
                .matches(gio::IOErrorEnum::Cancelled)
        );
        assert!(source.exists());
        assert!(!target.join("source").exists());
    }
    #[test]
    fn readonly_conflict_rolls_back_without_following_links() {
        use std::{
            fs,
            os::unix::fs::{PermissionsExt, symlink},
        };
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        fs::create_dir_all(a.join("nested")).unwrap();
        fs::create_dir(&b).unwrap();
        fs::write(a.join("nested/file"), "source").unwrap();
        fs::write(b.join("file"), "target").unwrap();
        symlink(&b, a.join("link")).unwrap();
        for path in [&a, &a.join("nested")] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o555)).unwrap();
        }
        assert!(copy_tree(&gio::File::for_path(&a), &gio::File::for_path(&b), false).is_err());
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 2);
        assert_eq!(fs::read_to_string(b.join("file")).unwrap(), "target");
        for path in [&a, &a.join("nested")] {
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o555
            );
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    #[test]
    fn cancellation_keeps_prior_failures() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dst = root.join("dst");
        std::fs::create_dir(&dst).unwrap();
        std::fs::write(dst.join("b"), "original").unwrap();
        let files = ["a", "b", "c"].map(|n| {
            let path = root.join(n);
            std::fs::write(&path, n).unwrap();
            gio::File::for_path(path)
        });
        let cancel = gio::Cancellable::new();
        let r = transfer_cancellable(&files, &gio::File::for_path(&dst), true, &cancel, |n, _| {
            if n == 2 {
                cancel.cancel()
            }
        });
        assert_eq!(
            (r.succeeded, r.failures.len(), r.unstarted, r.cancelled),
            (1, 1, 1, true)
        );
        assert!(
            dst.join("a").exists()
                && !root.join("a").exists()
                && root.join("b").exists()
                && root.join("c").exists()
        );
        assert_eq!(std::fs::read_to_string(dst.join("b")).unwrap(), "original");
        assert!(
            !r.into_result()
                .unwrap_err()
                .matches(gio::IOErrorEnum::Cancelled)
        );
    }
    #[test]
    fn trash_failure_keeps_original() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        std::fs::write(&source, b"data").unwrap();
        let cancel = gio::Cancellable::new();
        let before = snapshot(&source, &cancel).unwrap();
        assert!(
            retire_source(&source, &before, &cancel, || Err(error(
                "trash unavailable"
            )))
            .is_err()
        );
        assert_eq!(std::fs::read(&source).unwrap(), b"data");
    }
}
