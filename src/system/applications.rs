use std::{cell::RefCell, path::PathBuf, sync::Arc};

use gio::{AppInfo, DesktopAppInfo, prelude::*};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Category {
    AudioVideo,
    Audio,
    Video,
    Development,
    Education,
    HealthFitness,
    Game,
    Graphics,
    Network,
    Office,
    Science,
    Settings,
    System,
    Utility,
    Other,
}

impl Category {
    pub const MAIN: [Self; 14] = [
        Self::AudioVideo,
        Self::Audio,
        Self::Video,
        Self::Development,
        Self::Education,
        Self::HealthFitness,
        Self::Game,
        Self::Graphics,
        Self::Network,
        Self::Office,
        Self::Science,
        Self::Settings,
        Self::System,
        Self::Utility,
    ];

    fn desktop_key(self) -> &'static str {
        match self {
            Self::AudioVideo => "AudioVideo",
            Self::Audio => "Audio",
            Self::Video => "Video",
            Self::Development => "Development",
            Self::Education => "Education",
            Self::HealthFitness => "HealthFitness",
            Self::Game => "Game",
            Self::Graphics => "Graphics",
            Self::Network => "Network",
            Self::Office => "Office",
            Self::Science => "Science",
            Self::Settings => "Settings",
            Self::System => "System",
            Self::Utility => "Utility",
            Self::Other => "",
        }
    }
}

#[derive(PartialEq, Eq)]
pub struct Application {
    pub id: String,
    pub name: String,
    pub description: String,
    categories: Vec<Category>,
    pub search: String,
}

impl Application {
    pub fn in_category(&self, category: Category) -> bool {
        self.categories.contains(&category)
    }
}

thread_local! {
    static APPLICATIONS: RefCell<Option<Arc<Vec<Application>>>> = const { RefCell::new(None) };
}

pub fn catalog() -> Arc<Vec<Application>> {
    APPLICATIONS.with(|catalog| {
        catalog
            .borrow_mut()
            .get_or_insert_with(|| Arc::new(load_catalog()))
            .clone()
    })
}

/// Refresh once on opening the applications menu, not during search or rendering.
/// Keep the existing snapshot if the desktop entries did not change.
pub fn refresh_catalog() -> Arc<Vec<Application>> {
    let next = load_catalog();
    APPLICATIONS.with(|catalog| replace_snapshot(&mut catalog.borrow_mut(), next))
}

fn replace_snapshot(
    current: &mut Option<Arc<Vec<Application>>>,
    next: Vec<Application>,
) -> Arc<Vec<Application>> {
    if let Some(previous) = current.as_ref()
        && previous.as_ref() == &next
    {
        return previous.clone();
    }
    let next = Arc::new(next);
    *current = Some(next.clone());
    next
}

fn load_catalog() -> Vec<Application> {
    let mut apps: Vec<_> = AppInfo::all()
        .into_iter()
        .filter(|app| app.should_show())
        .filter_map(|app| {
            let app = app.downcast::<DesktopAppInfo>().ok()?;
            let id = app.id()?.strip_suffix(".desktop")?.to_owned();
            let name = app.display_name().to_string();
            let description = app.description().unwrap_or_default().to_string();
            let keys = app.categories();
            let mut categories: Vec<_> = Category::MAIN
                .into_iter()
                .filter(|category| {
                    keys.as_ref().is_some_and(|keys| {
                        keys.split(';').any(|key| key == category.desktop_key())
                    })
                })
                .collect();
            if categories.is_empty() {
                categories.push(Category::Other);
            }
            let mut search = format!("{name} {id}");
            search.push(' ');
            search.push_str(&app.executable().to_string_lossy());
            for keyword in app.keywords() {
                search.push(' ');
                search.push_str(&keyword);
            }
            search.push(' ');
            search.push_str(&description);
            let search = search.to_lowercase();
            Some(Application {
                id,
                name,
                description,
                categories,
                search,
            })
        })
        .collect();
    apps.retain(|app| {
        !matches!(
            app.id.as_str(),
            super::launch::FILES_APP_ID
                | super::launch::TERMINAL_APP_ID
                | super::launch::MONITOR_APP_ID
                | super::launch::VIEWER_APP_ID
                | super::launch::SETTINGS_APP_ID
                | uwu_screenshot::DESKTOP_ID
        )
    });
    apps.push(Application {
        id: super::launch::FILES_APP_ID.into(),
        name: "Лапка".into(),
        description: String::new(),
        categories: vec![Category::System, Category::Utility],
        search: "лапка проводник файлы папки files file manager uwu-files".into(),
    });
    apps.push(Application {
        id: super::launch::TERMINAL_APP_ID.into(),
        name: "Мурмур".into(),
        description: String::new(),
        categories: vec![Category::System, Category::Utility],
        search: "мурмур терминал консоль terminal uwu-terminal ssh serial uart".into(),
    });
    apps.push(Application {
        id: super::launch::VIEWER_APP_ID.into(),
        name: "UwU Viewer".into(),
        description: "Просмотр изображений, 3D-моделей и деталей САПР".into(),
        categories: vec![Category::Graphics, Category::Utility],
        search: "кадрик фото рисунок просмотр изображений uwu-viewer image imager модели сапр 3d mesh cad step stl obj gltf fbx".into(),
    });
    apps.push(Application {
        id: super::launch::MONITOR_APP_ID.into(),
        name: "Системный монитор".into(),
        description: "Процессы и ресурсы компьютера".into(),
        categories: vec![Category::System],
        search: "системный монитор диспетчер задач процессы память cpu task manager system monitor"
            .into(),
    });
    let settings = include_str!("../../apps/settings/org.uwuos.Settings.desktop");
    let entry = |key| {
        settings
            .lines()
            .find_map(|line| line.strip_prefix(key))
            .unwrap_or_default()
    };
    let name = entry("Name[ru]=");
    apps.push(Application {
        id: super::launch::SETTINGS_APP_ID.into(),
        name: name.into(),
        description: String::new(),
        categories: vec![Category::Settings, Category::System],
        search: format!("{name} {}", entry("Keywords=")).to_lowercase(),
    });
    apps.push(Application {
        id: uwu_screenshot::DESKTOP_ID.into(),
        name: "UwU Screenshot".into(),
        description: "Снимки и запись экрана".into(),
        categories: vec![Category::Graphics, Category::Utility],
        search: "uwu screenshot скриншот снимок захват запись экрана mp4 png".into(),
    });
    apps.sort_by_cached_key(|app| (app.name.to_lowercase(), app.id.clone()));
    apps
}

pub fn desktop_entry(id: &str) -> Option<PathBuf> {
    DesktopAppInfo::new(&format!("{id}.desktop"))?.filename()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn application(id: &str) -> Application {
        Application {
            id: id.into(),
            name: id.into(),
            description: String::new(),
            categories: vec![Category::Other],
            search: id.into(),
        }
    }

    #[test]
    fn catalog_snapshots_change_only_when_entries_change() {
        let mut current = None;
        let old = replace_snapshot(&mut current, vec![application("b")]);
        let unchanged = replace_snapshot(&mut current, vec![application("b")]);
        assert!(Arc::ptr_eq(&old, &unchanged));
        let changed = replace_snapshot(&mut current, vec![application("a"), application("b")]);
        assert!(!Arc::ptr_eq(&old, &changed));
        assert_eq!(old[0].id, "b");
        assert_eq!(changed[0].id, "a");
    }
}
