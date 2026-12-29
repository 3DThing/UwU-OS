use super::*;
struct Browser {
    name: &'static str,
    bins: &'static [&'static str],
    cache: &'static str,
    firefox: bool,
}
const BROWSERS: &[Browser] = &[
    Browser {
        name: "UwUBrowser",
        bins: &["UwUBrowser", "uwu-browser"],
        cache: "UwUBrowser",
        firefox: true,
    },
    Browser {
        name: "Chromium",
        bins: &["chromium", "chromium-browser"],
        cache: "chromium",
        firefox: false,
    },
    Browser {
        name: "Chrome",
        bins: &["google-chrome-stable", "google-chrome"],
        cache: "google-chrome",
        firefox: false,
    },
    Browser {
        name: "Firefox",
        bins: &["firefox", "firefox-esr"],
        cache: "mozilla/firefox",
        firefox: true,
    },
    Browser {
        name: "Brave",
        bins: &["brave-browser", "brave"],
        cache: "BraveSoftware/Brave-Browser",
        firefox: false,
    },
    Browser {
        name: "Edge",
        bins: &["microsoft-edge", "microsoft-edge-stable"],
        cache: "microsoft-edge",
        firefox: false,
    },
    Browser {
        name: "Vivaldi",
        bins: &["vivaldi", "vivaldi-stable"],
        cache: "vivaldi",
        firefox: false,
    },
    Browser {
        name: "LibreWolf",
        bins: &["librewolf"],
        cache: "librewolf",
        firefox: true,
    },
];
pub(super) fn folders(root: &File, errors: &mut usize) -> Vec<(String, PathBuf)> {
    let mut result = vec![];
    for browser in BROWSERS {
        let base = Path::new(browser.cache);
        let profiles = descend(root, base).and_then(|d| fs::read_dir(anchor(&d)));
        let profiles = match profiles {
            Ok(p) => p,
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    *errors += 1
                }
                continue;
            }
        };
        for profile in profiles {
            let Ok(profile) = profile else {
                *errors += 1;
                continue;
            };
            let id = profile.file_name();
            let name = id.to_string_lossy();
            if !browser.firefox
                && name != "Default"
                && !name
                    .strip_prefix("Profile ")
                    .is_some_and(|s| s.parse::<u32>().is_ok())
            {
                continue;
            }
            if !profile.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let caches: &[(&str, &str)] = if browser.firefox {
                &[("Страницы", "cache2/entries"), ("Запуск", "startupCache")]
            } else {
                &[
                    ("Страницы", "Cache"),
                    ("Код", "Code Cache"),
                    ("Графика", "GPUCache"),
                ]
            };
            for (kind, folder) in caches {
                result.push((
                    format!("{} · {name} · {kind}", browser.name),
                    base.join(&id).join(folder),
                ));
            }
        }
    }
    result
}
pub(super) fn controls(page: &gtk::Box) {
    let row = gtk::Box::new(Horizontal, 6);
    page.add(&row);
    let weak = row.downgrade();
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let _ = tx.send_blocking(installed());
    });
    glib::MainContext::default().spawn_local(async move {
        if let Ok(items) = rx.recv().await
            && let Some(row) = weak.upgrade()
        {
            populate(&row, items);
            row.show_all();
        }
    });
}
fn installed() -> Vec<(&'static Browser, PathBuf)> {
    let installed: Vec<_> = BROWSERS
        .iter()
        .filter_map(|b| {
            b.bins
                .iter()
                .find_map(|bin| {
                    glib::find_program_in_path(bin).or_else(|| {
                        glib::find_program_in_path(glib::home_dir().join(".local/bin").join(bin))
                    })
                })
                .map(|path| (b, path))
        })
        .collect();
    installed
}
fn populate(page: &gtk::Box, installed: Vec<(&'static Browser, PathBuf)>) {
    if installed.is_empty() {
        page.add(&hint(
            "Для управления личными данными откройте настройки браузера.",
        ));
        return;
    }
    let row = gtk::Box::new(Horizontal, 6);
    let select = crate::design::Choice::new(installed.iter().map(|(browser, _)| browser.name));
    row.add(&select.button);
    for (text, passwords) in [("История и cookies ↗", false), ("Пароли ↗", true)]
    {
        let button = gtk::Button::with_label(text);
        button.set_tooltip_text(Some(
            "Открыть настройки браузера. Проверьте профиль и синхронизацию перед удалением.",
        ));
        let installed = installed.clone();
        let select = select.clone();
        button.connect_clicked(move |b| {
            let (browser, bin) = &installed[select.active().unwrap_or(0) as usize];
            let arg = match (browser.firefox, passwords) {
                (true, _) => "-preferences",
                (false, true) => "chrome://password-manager/passwords",
                (false, false) => "chrome://settings/clearBrowserData",
            };
            if let Err(e) = gtk::gio::Subprocess::newv(
                &[bin.as_os_str(), arg.as_ref()],
                gtk::gio::SubprocessFlags::NONE,
            ) {
                manage::message(b, "Не удалось открыть браузер", e.message(), None);
            } else if browser.firefox {
                let instruction = if passwords {
                    "В разделе «Приватность и защита» откройте «Сохранённые пароли»."
                } else {
                    "В разделе «Приватность и защита» выберите очистку истории или данных сайтов."
                };
                manage::message(b, "Настройки браузера", instruction, None);
            }
        });
        row.add(&button);
    }
    page.add(&row);
}

// Conservative per-browser exclusion: a single browser may own many profiles.
pub(super) fn active(folder: &Path) -> bool {
    let Some(browser) = BROWSERS.iter().find(|b| folder.starts_with(b.cache)) else {
        return true;
    };
    // Also cover profiles held by a browser started through a renamed wrapper.
    let config = glib::user_config_dir().join(browser.cache);
    if !browser.firefox && config.join("SingletonLock").symlink_metadata().is_ok() {
        return true;
    }
    if browser.firefox
        && let Ok(tail) = folder.strip_prefix(browser.cache)
        && let Some(std::path::Component::Normal(profile)) = tail.components().next()
    {
        for base in [config, glib::home_dir().join(format!(".{}", browser.cache))] {
            if base.join(profile).join("lock").symlink_metadata().is_ok() {
                return true;
            }
        }
    }
    let Ok(procs) = fs::read_dir("/proc") else {
        return true;
    };
    for p in procs.flatten() {
        if p.file_name().to_string_lossy().parse::<i32>().is_err()
            || !p
                .metadata()
                .is_ok_and(|m| m.uid() == unsafe { libc::getuid() })
        {
            continue;
        }
        let exe = fs::read_link(p.path().join("exe")).ok();
        let comm = fs::read_to_string(p.path().join("comm")).unwrap_or_default();
        for bin in [
            exe.as_ref()
                .and_then(|p| p.file_name()?.to_str())
                .unwrap_or(""),
            comm.trim(),
        ] {
            if browser.bins.contains(&bin)
                || matches!(
                    (browser.name, bin),
                    ("Chrome", "chrome")
                        | ("Firefox", "firefox-bin")
                        | ("Edge", "msedge")
                        | ("Brave", "brave-browser-stable")
                        | ("UwUBrowser", "uwubrowser" | "firefox" | "firefox-bin")
                )
            {
                return true;
            }
        }
    }
    false
}
