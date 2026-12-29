use std::path::PathBuf;

use serde::Deserialize;
use uwu_preferences::Keyboard;

use crate::design::{Id, Result};

#[derive(Clone)]
pub struct Layout {
    pub code: String,
    pub variant: String,
    pub name: String,
}

pub fn catalog() -> Result<Vec<Layout>> {
    let directory = std::env::var_os("XKB_CONFIG_ROOT")
        .map_or_else(|| PathBuf::from("/usr/share/X11/xkb"), PathBuf::from);
    let list = std::fs::read_to_string(directory.join("rules/evdev.lst"))
        .or_else(|_| std::fs::read_to_string(directory.join("rules/base.lst")))?;
    let mut group = "";
    let mut entries = Vec::new();
    for line in list.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if let Some(header) = line.strip_prefix('!') {
            group = header.trim();
            continue;
        }
        let Some((code, detail)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        let detail = detail.trim_start();
        match group {
            "layout" => entries.push(Layout {
                code: code.into(),
                variant: String::new(),
                name: detail.into(),
            }),
            "variant" => {
                if let Some((layout, description)) = detail.split_once(':') {
                    entries.push(Layout {
                        code: layout.trim().into(),
                        variant: code.into(),
                        name: description.trim().into(),
                    });
                }
            }
            _ => {}
        }
    }
    entries.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(entries)
}

#[derive(Clone, Deserialize)]
pub struct Preset {
    pub name: String,
    pub option: String,
}

#[derive(Deserialize)]
pub struct Slots {
    pub rows: Vec<Id>,
    pub codes: Vec<Id>,
    pub names: Vec<Id>,
    pub shortcut_labels: Vec<Id>,
    pub delay_label: Id,
    pub rate_label: Id,
    pub extra_visible: String,
    pub positions: Vec<(String, f64, f64)>,
    pub repeat_collection: String,
    pub repeat_on: String,
    pub repeat_off: String,
    pub delay_unit: String,
    pub rate_unit: String,
    pub layout_title: String,
    pub remove_title: String,
    pub limit: String,
    pub presets: Vec<Preset>,
}

pub fn shortcut_name(keyboard: &Keyboard, presets: &[Preset]) -> Option<String> {
    keyboard
        .shortcut
        .as_ref()
        .map(|shortcut| shortcut.label.clone())
        .or_else(|| {
            presets
                .iter()
                .find(|preset| {
                    keyboard
                        .options
                        .split(',')
                        .any(|option| option == preset.option)
                })
                .or_else(|| {
                    presets
                        .iter()
                        .find(|preset| preset.option == uwu_preferences::DEFAULT_LAYOUT_SHORTCUT)
                        .filter(|_| {
                            !keyboard
                                .options
                                .split(',')
                                .any(uwu_preferences::is_group_switch)
                        })
                })
                .map(|preset| preset.name.clone())
        })
}

pub fn models() -> Result<Vec<(String, String)>> {
    let directory = std::env::var_os("XKB_CONFIG_ROOT")
        .map_or_else(|| PathBuf::from("/usr/share/X11/xkb"), PathBuf::from);
    let list = std::fs::read_to_string(directory.join("rules/evdev.lst"))?;
    let mut group = "";
    let mut models = Vec::new();
    for line in list.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if let Some(header) = line.strip_prefix('!') {
            group = header.trim();
            continue;
        }
        if group == "model"
            && let Some((code, name)) = line.split_once(char::is_whitespace)
        {
            models.push((code.to_owned(), name.trim().to_owned()));
        }
    }
    models.sort_by(|a, b| a.1.cmp(&b.1));
    Ok(models)
}
