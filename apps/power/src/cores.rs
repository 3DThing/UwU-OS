use super::{Saved, read, save, write};
use std::{fs, io, num::NonZeroU32, path::Path};
use uwu_preferences::power::{CORE_COUNT, online_cores};

fn restore(saved: &mut Saved) -> bool {
    saved.retain(|p, _| !p.ends_with("online") || !write(p, "1"));
    !saved.keys().any(|p| p.ends_with("online"))
}

fn restrict(
    root: &Path,
    groups: &[Vec<u32>],
    keep: NonZeroU32,
    saved: &mut Saved,
    persist: impl FnOnce(&Saved) -> io::Result<()>,
) -> io::Result<()> {
    let paths: Vec<_> = groups
        .iter()
        .skip(keep.get() as usize)
        .flatten()
        .map(|id| root.join(format!("cpu{id}/online")))
        .collect();
    if paths.is_empty() {
        return Ok(());
    }
    if paths.iter().any(|p| read(p).as_deref() != Some("1")) {
        return Err(io::Error::other("CPU hotplug unavailable"));
    }
    for p in &paths {
        saved.insert(p.clone(), "1".into());
    }
    persist(saved)?;
    for p in paths.iter().rev() {
        if !write(p, "0") {
            restore(saved);
            return Err(io::Error::other("CPU offline failed"));
        }
    }
    Ok(())
}

pub fn apply(keep: Option<NonZeroU32>, saved: &mut Saved) -> io::Result<()> {
    let root = Path::new("/sys/devices/system/cpu");
    if saved.keys().any(|p| p.ends_with("online")) {
        if let Some(n) = keep
            && online_cores(root)?.len() == n.get() as usize
        {
            return Ok(());
        }
        if !restore(saved) {
            return Err(io::Error::other("CPU restore failed"));
        }
        save(saved)?;
    }
    let Some(n) = keep else {
        if Path::new(CORE_COUNT).exists() {
            fs::remove_file(CORE_COUNT)?;
        }
        return Ok(());
    };
    let groups = online_cores(root)?;
    // Settings can be opened after the topology of disabled CPUs has vanished.
    fs::write(CORE_COUNT, groups.len().to_string())?;
    restrict(root, &groups, n, saved, save)
}

#[test]
fn hotplug_siblings_and_restore() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("online"), "0-3,6").unwrap();
    for (id, key) in [(0, "0,2"), (1, "1,3"), (2, "0,2"), (3, "1,3"), (6, "6")] {
        let p = root.join(format!("cpu{id}"));
        fs::create_dir_all(p.join("topology")).unwrap();
        fs::write(p.join("topology/core_cpus_list"), key).unwrap();
        if id != 0 {
            fs::write(p.join("online"), "1").unwrap();
        }
    }
    let groups = online_cores(root).unwrap();
    assert_eq!(groups, vec![vec![0, 2], vec![1, 3], vec![6]]);
    let mut saved = Saved::new();
    let keep = NonZeroU32::new(1).unwrap();
    restrict(root, &groups, keep, &mut saved, |s| {
        assert_eq!(s.len(), 3);
        Ok(())
    })
    .unwrap();
    assert_eq!(read(&root.join("cpu2/online")).unwrap(), "1");
    for p in saved.keys() {
        assert_eq!(read(p).unwrap(), "0");
    }
    assert!(restore(&mut saved));
    assert!(saved.is_empty());
    assert_eq!(read(&root.join("cpu3/online")).unwrap(), "1");
    // Lose the second control after preflight. The first write must roll back.
    let broken = root.join("cpu3/online");
    assert!(
        restrict(root, &groups, keep, &mut saved, |_| {
            fs::remove_file(&broken)?;
            fs::create_dir(&broken)
        })
        .is_err()
    );
    assert_eq!(read(&root.join("cpu6/online")).unwrap(), "1");
    assert!(saved.contains_key(&broken));
    fs::remove_dir(&broken).unwrap();
    fs::write(&broken, "0").unwrap();
    assert!(restore(&mut saved));
    fs::remove_file(root.join("cpu1/online")).unwrap();
    assert!(restrict(root, &groups, keep, &mut saved, |_| Ok(())).is_err());
    assert_eq!(read(&root.join("cpu6/online")).unwrap(), "1");
}
