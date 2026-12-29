use super::*;
use std::io::{self, BufReader, BufWriter, Read, Seek, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::PermissionsExt;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
#[derive(Clone, Default)]
pub(super) struct Progress {
    pub cancel: Arc<AtomicBool>,
    pub count: Arc<AtomicUsize>,
}
impl Progress {
    pub fn stopped(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}
const CACHES: &[(&str, &str)] = &[
    ("Миниатюры", "thumbnails"),
    ("Шрифты", "fontconfig"),
    ("Шейдеры Mesa", "mesa_shader_cache"),
    ("Шейдеры Mesa · DB", "mesa_shader_cache_db"),
    ("Загрузки pip", "pip/http-v2"),
    ("Шейдеры NVIDIA", "nvidia/GLCache"),
    ("Шейдеры Mesa · SF", "mesa_shader_cache_sf"),
    ("Загрузки pip · старый формат", "pip/http"),
    ("Сборки Go", "go-build"),
    ("Кэш отладки", "debuginfod_client"),
];
#[derive(PartialEq, Debug)]
struct Entry {
    path: PathBuf,
    ino: u64,
    ctime: (i64, i64),
    size: u64,
    dev: u64,
    mtime: (i64, i64),
}
fn entry(path: PathBuf, m: &fs::Metadata) -> Entry {
    Entry {
        path,
        ino: m.ino(),
        ctime: (m.ctime(), m.ctime_nsec()),
        size: m.len(),
        dev: m.dev(),
        mtime: (m.mtime(), m.mtime_nsec()),
    }
}
pub(super) fn directory(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
}
pub(super) fn anchor(dir: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()))
}
fn walk(dir: &File, relative: &Path, plan: &mut Writer, errors: &mut usize) -> std::io::Result<()> {
    if relative.components().count() > 128 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let dev = dir.metadata()?.dev();
    for item in fs::read_dir(anchor(dir))? {
        if plan.progress.stopped() {
            break;
        }
        plan.progress.count.fetch_add(1, Ordering::Relaxed);
        let Ok(f) = item else {
            *errors += 1;
            continue;
        };
        let Ok(m) = f.metadata() else {
            *errors += 1;
            continue;
        };
        if m.dev() != dev || m.uid() != unsafe { libc::getuid() } {
            continue;
        }
        let path = relative.join(f.file_name());
        if m.is_file() && m.nlink() == 1 {
            if m.ctime() < plan.cutoff {
                plan.push(entry(path, &m))?
            }
        } else if m.is_dir()
            && descend(dir, Path::new(&f.file_name()))
                .and_then(|d| walk(&d, &path, plan, errors))
                .is_err()
        {
            *errors += 1
        }
    }
    Ok(())
}
pub(super) fn descend(root: &File, path: &Path) -> std::io::Result<File> {
    let mut d = root.try_clone()?;
    let dev = d.metadata()?.dev();
    for part in path.components() {
        let std::path::Component::Normal(name) = part else {
            return Err(std::io::ErrorKind::InvalidInput.into());
        };
        d = directory(&anchor(&d).join(name))?;
        let m = d.metadata()?;
        if m.dev() != dev || m.uid() != unsafe { libc::getuid() } {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
    }
    Ok(d)
}

struct Writer<'a> {
    out: BufWriter<File>,
    count: usize,
    bytes: u64,
    cutoff: i64,
    progress: &'a Progress,
}
impl Writer<'_> {
    fn push(&mut self, e: Entry) -> io::Result<()> {
        let path = e.path.as_os_str().as_bytes();
        if path.len() > 65536 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        for v in [
            e.dev,
            e.ino,
            e.size,
            e.ctime.0 as u64,
            e.ctime.1 as u64,
            e.mtime.0 as u64,
            e.mtime.1 as u64,
            path.len() as u64,
        ] {
            self.out.write_all(&v.to_le_bytes())?
        }
        self.out.write_all(path)?;
        self.count += 1;
        self.bytes = self.bytes.saturating_add(e.size);
        Ok(())
    }
}
fn read(input: &mut impl Read) -> io::Result<Entry> {
    let mut fields = [0u64; 8];
    for n in &mut fields {
        let mut b = [0; 8];
        input.read_exact(&mut b)?;
        *n = u64::from_le_bytes(b)
    }
    let [dev, ino, size, c, cn, m, mn, len] = fields;
    if len > 65536 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; len as usize];
    input.read_exact(&mut bytes)?;
    let path = PathBuf::from(std::ffi::OsString::from_vec(bytes));
    if path.file_name().is_none()
        || !path
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Entry {
        path,
        dev,
        ino,
        size,
        ctime: (c as i64, cn as i64),
        mtime: (m as i64, mn as i64),
    })
}
pub(super) struct Group {
    pub name: String,
    pub folder: PathBuf,
    pub bytes: u64,
    pub count: usize,
    manifest: File,
}
pub(super) fn scan(root: &File, web: bool, days: u64, progress: &Progress) -> (Vec<Group>, usize) {
    let mut errors = 0;
    let folders = if web {
        browsers::folders(root, &mut errors)
    } else {
        CACHES
            .iter()
            .map(|&(n, p)| (n.to_owned(), PathBuf::from(p)))
            .collect()
    };
    let mut groups = Vec::new();
    let cutoff = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .saturating_sub(days * 86400);
    for (name, folder) in folders {
        if progress.stopped() {
            break;
        }
        let Ok(file) = tempfile::tempfile() else {
            errors += 1;
            break;
        };
        let mut plan = Writer {
            out: BufWriter::new(file),
            count: 0,
            bytes: 0,
            cutoff: if days == 0 { i64::MAX } else { cutoff as i64 },
            progress,
        };
        if let Err(e) =
            descend(root, &folder).and_then(|d| walk(&d, &folder, &mut plan, &mut errors))
        {
            if e.kind() != io::ErrorKind::NotFound {
                errors += 1
            }
            continue;
        }
        if plan.count == 0 {
            continue;
        }
        let Ok(mut manifest) = plan.out.into_inner() else {
            errors += 1;
            continue;
        };
        if manifest.rewind().is_err() {
            errors += 1;
            continue;
        }
        groups.push(Group {
            name,
            folder,
            count: plan.count,
            bytes: plan.bytes,
            manifest,
        });
    }
    groups.sort_by_key(|g| std::cmp::Reverse(g.bytes));
    (groups, errors)
}
fn move_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    let from = std::ffi::CString::new(from.as_os_str().as_bytes())?;
    let to = std::ffi::CString::new(to.as_os_str().as_bytes())?;
    if unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
#[derive(Default)]
pub(super) struct Outcome {
    pub bytes: u64,
    pub skipped: usize,
    pub errors: usize,
    pub recovery: Option<PathBuf>,
}
// Keep the original relative path in a private directory on the same filesystem.
// Never use TempDir's recursive destructor: a failed restore must survive exit.
fn erase(parent: &File, stage: &Path, e: &Entry) -> io::Result<bool> {
    let path = anchor(parent).join(e.path.file_name().unwrap());
    let pinned = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
        .open(&path)?;
    let meta = pinned.metadata()?;
    if !meta.is_file()
        || meta.uid() != unsafe { libc::getuid() }
        || meta.nlink() != 1
        || entry(e.path.clone(), &meta) != *e
    {
        return Ok(false);
    }
    let temp = stage.join(&e.path);
    move_exclusive(&path, &temp)?;
    let valid = temp.symlink_metadata().is_ok_and(|m| {
        // Rename changes ctime. The open descriptor prevents inode reuse.
        m.is_file()
            && m.dev() == e.dev
            && m.ino() == e.ino
            && m.nlink() == 1
            && m.uid() == meta.uid()
            && m.len() == e.size
            && (m.mtime(), m.mtime_nsec()) == e.mtime
            && m.mode() == meta.mode()
    });
    if valid {
        match fs::remove_file(&temp) {
            Ok(()) => return Ok(true),
            Err(err) => {
                move_exclusive(&temp, &path)?;
                return Err(err);
            }
        }
    }
    move_exclusive(&temp, &path)?;
    Ok(false)
}
fn prune(stage: &Path, relative: &Path) {
    for dir in relative
        .ancestors()
        .take_while(|d| !d.as_os_str().is_empty())
    {
        if fs::remove_dir(stage.join(dir)).is_err() {
            break;
        }
    }
}
pub(super) fn execute(
    root: &File,
    groups: Vec<Group>,
    web: bool,
    progress: &Progress,
) -> io::Result<Outcome> {
    let mut result = Outcome::default();
    let stage_path = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .prefix(".uwu-recovery-")
        .tempdir_in(anchor(root))?
        .keep();
    let staging = directory(&stage_path)?;
    let stage = anchor(&staging);
    let mut previous = PathBuf::new();
    let mut dir = None;
    'groups: for g in groups {
        if progress.stopped() {
            break;
        }
        if web && browsers::active(&g.folder) {
            result.skipped += g.count;
            progress.count.fetch_add(g.count, Ordering::Relaxed);
            continue;
        }
        let mut input = BufReader::new(g.manifest);
        for index in 0..g.count {
            if progress.stopped() {
                break 'groups;
            }
            if web && index > 0 && index % 512 == 0 && browsers::active(&g.folder) {
                result.skipped += g.count - index;
                break;
            }
            let Ok(e) = read(&mut input) else {
                result.errors += 1;
                break;
            };
            if !e.path.starts_with(&g.folder) {
                result.errors += 1;
                break;
            }
            let parent = e.path.parent().unwrap();
            if previous != parent {
                prune(&stage, &previous);
                previous = parent.to_owned();
                dir = descend(root, parent)
                    .and_then(|d| {
                        fs::create_dir_all(stage.join(parent))?;
                        Ok(d)
                    })
                    .ok();
            }
            progress.count.fetch_add(1, Ordering::Relaxed);
            let Some(d) = dir.as_ref() else {
                result.errors += 1;
                continue;
            };
            match erase(d, &stage, &e) {
                Ok(true) => result.bytes = result.bytes.saturating_add(e.size),
                Ok(false) => result.skipped += 1,
                Err(e) if e.kind() == io::ErrorKind::NotFound => result.skipped += 1,
                Err(_) => {
                    result.errors += 1;
                    if stage.join(&e.path).symlink_metadata().is_ok() {
                        break 'groups;
                    }
                }
            }
        }
    }
    prune(&stage, &previous);
    if fs::remove_dir(&stage_path).is_err() {
        result.recovery = Some(stage.read_link().unwrap_or(stage_path))
    }
    Ok(result)
}
#[test]
fn clean_only_unchanged_files() {
    let tmp = tempfile::tempdir().unwrap();
    let root = directory(tmp.path()).unwrap();
    let folder = tmp.path().join("thumbnails");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("old"), "old").unwrap();
    fs::write(folder.join("changed"), "old").unwrap();
    std::os::unix::fs::symlink(tmp.path(), folder.join("link")).unwrap();
    let (groups, errors) = scan(&root, false, 0, &Progress::default());
    assert_eq!(errors, 0);
    assert_eq!(groups[0].count, 2);
    fs::write(folder.join("changed"), "keep").unwrap();
    let result = execute(&root, groups, false, &Progress::default()).unwrap();
    assert_eq!(result.skipped, 1);
    assert!(!folder.join("old").exists());
    assert_eq!(fs::read(folder.join("changed")).unwrap(), b"keep");
    assert!(descend(&root, Path::new("thumbnails/link")).is_err());
}
#[test]
fn profiles_and_age_filter() {
    let tmp = tempfile::tempdir().unwrap();
    let root = directory(tmp.path()).unwrap();
    for path in [
        "chromium/Profile 2/Cache",
        "mozilla/firefox/test.default/cache2/entries",
        "google-chrome/Default/Code Cache",
        "chromium/Default/Network",
        "mozilla/firefox/test.default/storage",
        "chromium/Other/Cache",
    ] {
        let d = tmp.path().join(path);
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("data"), "test").unwrap();
    }
    let (groups, errors) = scan(&root, true, 0, &Progress::default());
    assert_eq!(errors, 0);
    assert_eq!(groups.len(), 3);
    assert!(scan(&root, true, 7, &Progress::default()).0.is_empty());
    assert!(scan(&root, false, 0, &Progress::default()).0.is_empty());
}
