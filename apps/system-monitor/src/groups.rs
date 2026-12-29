use crate::collect::Task;
use gtk::{gio, prelude::*};
use std::collections::HashMap;

#[derive(Clone, PartialEq, Eq)]
pub struct Identity {
    title: String,
    desktop_id: Option<String>,
}
pub type Catalog = HashMap<String, Identity>;

pub fn catalog() -> (Catalog, HashMap<String, String>) {
    let mut icons = HashMap::new();
    let mut apps = Catalog::new();
    for app in gio::AppInfo::all().into_iter().filter(|a| a.should_show()) {
        let path = app.executable();
        let Some(bin) = path.file_name().and_then(|b| b.to_str()) else {
            continue;
        };
        if matches!(
            bin,
            "env"
                | "flatpak"
                | "sh"
                | "bash"
                | "python"
                | "python3"
                | "java"
                | "electron"
                | "snap"
                | "wine"
                | "gio"
                | "xdg-open"
        ) {
            continue;
        }
        if apps.contains_key(bin) {
            continue;
        }
        if let Some(icon) = app
            .icon()
            .and_then(|i| gio::prelude::IconExt::to_string(&i))
            .map(|s| s.to_string())
        {
            icons.insert(app.display_name().to_string(), icon.clone());
            icons.insert(bin.to_string(), icon);
        }
        apps.insert(
            bin.to_owned(),
            Identity {
                title: app.display_name().to_string(),
                desktop_id: app.id().map(|id| id.to_string()),
            },
        );
    }
    for (bin, title) in [
        ("uwu-files", "Лапка"),
        ("uwu-settings", "Настройки"),
        ("uwu-system-monitor", "Системный монитор"),
        ("uwu-system-moni", "Системный монитор"),
        ("uwu-terminal", "Мурмур"),
        ("uwu-viewer", "Просмотр изображений"),
        ("firefox", "Firefox"),
        ("firefox-bin", "Firefox"),
        ("chrome", "Google Chrome"),
        ("chromium", "Chromium"),
        ("Happ", "Happ"),
    ] {
        if let Some(icon) = icons.get(bin).cloned() {
            icons.insert(title.into(), icon);
        }
        apps.entry(bin.into())
            .and_modify(|app| app.title = title.into())
            .or_insert_with(|| Identity {
                title: title.into(),
                desktop_id: None,
            });
    }
    (apps, icons)
}

#[derive(Default)]
pub struct Application {
    pub key: crate::collect::Key,
    pub name: String,
    pub desktop_id: Option<String>,
    pub by_executable: bool,
    pub members: Vec<usize>,
    pub rss: u64,
    pub cpu: crate::meters::Reading,
    pub extra: crate::meters::Readings,
}
// A windowless helper belongs to the nearest recognised ancestor. Continue
// through same-app parents so browser workers share one launch root.
pub fn applications(tasks: &[Task], apps: &Catalog, uid: u32) -> Vec<Application> {
    let index: HashMap<_, _> = tasks
        .iter()
        .filter(|t| t.uid == uid)
        .map(|t| (t.key.0, t))
        .collect();
    let mut groups = HashMap::new();
    for (i, task) in tasks.iter().enumerate().filter(|(_, t)| t.uid == uid) {
        let mut current = task;
        let mut owner = None;
        for _ in 0..64 {
            if current.name == "uwu-session" {
                break;
            }
            if let Some(name) = apps.get(current.executable.as_ref().unwrap_or(&current.name)) {
                if owner.is_some_and(|(_, previous)| previous != name) {
                    break;
                }
                owner = Some((current, name));
            }
            let Some(&parent) = index.get(&current.parent) else {
                break;
            };
            if parent.key.0 <= 1 || parent.key.1 > current.key.1 || parent.key == current.key {
                break;
            }
            current = parent;
        }
        let Some((root, name)) = owner else { continue };
        let group = groups.entry(root.key).or_insert_with(|| Application {
            key: root.key,
            name: name.title.clone(),
            desktop_id: name.desktop_id.clone(),
            by_executable: root.executable.is_some(),
            ..Default::default()
        });
        group.members.push(i);
        group.rss += task.rss;
        group.cpu.merge(crate::meters::Reading {
            value: task.cpu,
            warming: task.cpu.is_none(),
            ..Default::default()
        });
        group.extra.disk.merge(task.extra.disk);
        group.extra.tcp.merge(task.extra.tcp);
        group.extra.gpu.merge(task.extra.gpu);
    }
    groups.into_values().collect()
}
#[test]
fn children_follow_application_but_not_across_users() {
    let apps = Catalog::from([(
        "browser".into(),
        Identity {
            title: "Браузер".into(),
            desktop_id: None,
        },
    )]);
    let tasks = [
        (2, 1, 1, "browser"),
        (3, 2, 1, "renderer"),
        (4, 3, 2, "helper"),
        (5, 1, 1, "browser"),
        (6, 2, 1, "browser"),
    ]
    .map(|(pid, parent, uid, name)| {
        crate::collect::parse(
            pid,
            &format!("{pid} ({name}) S {parent} 0 0 0 0 0 0 0 0 0 1 1 0 0 0 0 0 0 10 0 2"),
            uid,
            4096,
        )
        .unwrap()
    });
    let rows = applications(&tasks, &apps, 1);
    assert_eq!(rows.len(), 2);
    let first = rows.iter().find(|t| t.key.0 == 2).unwrap();
    assert_eq!(first.rss, 24576);
    assert_eq!(first.name, "Браузер");
    assert!(applications(&tasks, &apps, 2).is_empty());
}
