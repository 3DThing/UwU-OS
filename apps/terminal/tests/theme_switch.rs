use std::{
    cell::RefCell,
    fs,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

#[test]
fn live_theme_switch() {
    // Isolate the actual GIO monitor from the developer's desktop.
    let Ok(root) = std::env::var("UWU_TEST_THEME_ROOT") else {
        let temp = tempfile::tempdir().unwrap();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .env("XDG_CONFIG_HOME", temp.path())
            .env("UWU_TEST_THEME_ROOT", temp.path())
            .env("UWU_BASE_THEME", "")
            .arg("--exact")
            .arg("live_theme_switch")
            .status()
            .unwrap();
        assert!(result.success());
        return;
    };
    let config = uwu_preferences::path().unwrap();
    assert_eq!(config, PathBuf::from(root).join("uwu-os/session.json"));
    let changes = Rc::new(RefCell::new(Vec::new()));
    let output = changes.clone();
    let _watch = uwu_gtk_shortcuts::appearance::Watch::new(move |path| {
        output.borrow_mut().push(path.map(PathBuf::from));
    });
    let context = gtk::glib::MainContext::default();
    for file in [
        Some("Themes/ShadowPink.json"),
        Some("theme.json"),
        Some("Themes/DarkOcean.json"),
        None,
    ] {
        let path = file.map(|f| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../Design/PinkPie")
                .join(f)
        });
        let next = config.with_extension("tmp");
        fs::write(
            &next,
            serde_json::json!({"theme":path, "future_field":1}).to_string(),
        )
        .unwrap();
        fs::rename(next, &config).unwrap();
        let start = Instant::now();
        while changes.borrow().is_empty() && start.elapsed() < Duration::from_secs(5) {
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(changes.borrow_mut().pop(), Some(path));
    }
}
