use crate::Modifiers;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Command {
    ImageOpen,
    ImageEdit,
    ImageSave,
    ImageFit,
    ImageActual,
    ImageIn,
    ImageOut,
    ImageInfo,
    ImageCancel,
    ImageUndo,
    ImageRedo,
    ImageClose,
    Capture,
    Catalog,
    FindApps,
    OpenFiles,
    OpenSettings,
    ShowDesktop,
    Lock,
    Devices,
    NextLayout,
    PreviousLayout,
    OpenTerminal,
    SessionMenu,
    NextWindow,
    PreviousWindow,
    CloseWindow,
    RestoreWindow,
    HideOthers,
    Browser,
    Calculator,
    Mail,
    TerminalWindow,
    TerminalQuit,
    TerminalSettings,
    Dock1,
    Launch1,
    Dock2,
    Launch2,
    Dock3,
    Launch3,
    Dock4,
    Launch4,
    Dock5,
    Launch5,
    Dock6,
    Launch6,
    Dock7,
    Launch7,
    Dock8,
    Launch8,
    Dock9,
    Launch9,
    FileHome,
    FileNewFolder,
    FileGrid,
    FileList,
    FileCopyPath,
    TileLeft,
    TileRight,
    TileTop,
    TileBottom,
    TileTopLeft,
    TileTopRight,
    TileBottomLeft,
    TileBottomRight,
    MonitorLeft,
    MonitorRight,
    DoNotDisturb,
    TerminalClear,
    TerminalReset,
    FileInvert,
    WindowMenu,
    Sleep,
    SystemMonitor,
    WorkspacePrev,
    WorkspaceNext,
    WorkspaceMovePrev,
    WorkspaceMoveNext,
    WorkspaceNew,
    WorkspaceClose,
    Workspace1,
    Workspace2,
    Workspace3,
    Workspace4,
    Workspace5,
    Workspace6,
    Workspace7,
    Workspace8,
    Workspace9,
    MoveWindow,
    ResizeWindow,
    ShotScreen,
    ShotWindow,
    ShotRegion,
    ShotVideo,
    ShotRecord,
    Wifi,
    Bluetooth,
    Touchpad,
    KeyboardLight,
    TerminalNext,
    TerminalPrevious,
    Location,
    Search,
    ToggleHidden,
    Reload,
    Back,
    Forward,
    Up,
    TerminalNewTab,
    TerminalCloseTab,
    TerminalCopy,
    TerminalPaste,
    Rename,
    Trash,
    Properties,
    Copy,
    Cut,
    Paste,
    SelectAll,
    ContextMenu,
    Menu,
    Minimize,
    Maximize,
    Fullscreen,
    Tray,
    VolumeDown,
    VolumeUp,
    Mute,
    MicrophoneMute,
    BrightnessDown,
    BrightnessUp,
    KeyboardBrightnessDown,
    KeyboardBrightnessUp,
    PlayPause,
    Play,
    Pause,
    Stop,
    Next,
    Previous,
}
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub symbol: String,
    pub modifiers: Modifiers,
    pub command: Command,
}
pub fn defaults() -> Vec<Binding> {
    serde_json::from_str(include_str!("shortcuts.json")).expect("Invalid built-in shortcuts")
}

pub(crate) fn upgrade(bindings: &mut Vec<Binding>) {
    let builtin = defaults();
    // Only migrate the original factory keys in profiles predating the registry.
    let legacy = !bindings.iter().any(|b| {
        matches!(
            b.command,
            Command::Capture | Command::OpenFiles | Command::NextWindow
        )
    });
    if legacy {
        for (command, key, alt) in [
            (Command::Menu, "F1", false),
            (Command::Minimize, "F9", true),
            (Command::Maximize, "F10", true),
            (Command::Fullscreen, "F11", true),
        ] {
            if let Some(index) = bindings.iter().position(|b| {
                b.command == command
                    && b.symbol == key
                    && b.modifiers
                        == (Modifiers {
                            alt,
                            ..Default::default()
                        })
            }) && let Some(new) = builtin.iter().find(|b| b.command == command)
                && !bindings
                    .iter()
                    .any(|b| b.symbol == new.symbol && b.modifiers == new.modifiers)
            {
                bindings[index] = new.clone();
            }
        }
    }
    let existing: Vec<_> = bindings.iter().map(|b| b.command).collect();
    for default in builtin {
        if existing.contains(&default.command)
            && !(legacy
                && default.modifiers.logo
                && (default.modifiers.alt || default.symbol == "KP_5"))
        {
            continue;
        }
        if !bindings.iter().any(|b| {
            b.modifiers == default.modifiers
                && b.symbol.eq_ignore_ascii_case(&default.symbol)
                && b.command.conflicts(default.command)
        }) {
            bindings.push(default);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn select_all_default_migrates_without_overwriting_custom_bindings() {
        let mut bindings = defaults();
        bindings.retain(|b| b.command != Command::SelectAll);
        upgrade(&mut bindings);
        let all = bindings
            .iter()
            .find(|b| b.command == Command::SelectAll)
            .unwrap();
        assert_eq!(all.symbol, "a");
        assert!(all.modifiers.ctrl);
        let len = bindings.len();
        upgrade(&mut bindings);
        assert_eq!(bindings.len(), len);
        let all = bindings
            .iter_mut()
            .find(|b| b.command == Command::SelectAll)
            .unwrap();
        all.symbol = "F8".into();
        upgrade(&mut bindings);
        assert_eq!(
            bindings
                .iter()
                .find(|b| b.command == Command::SelectAll)
                .unwrap()
                .symbol,
            "F8"
        );
        let all = bindings
            .iter_mut()
            .find(|b| b.command == Command::SelectAll)
            .unwrap();
        all.symbol = "A".into();
        all.command = Command::Search;
        upgrade(&mut bindings);
        assert!(!bindings.iter().any(|b| b.command == Command::SelectAll));
    }

    #[test]
    fn migration_keeps_custom_keys_and_adds_missing_commands_once() {
        let mut bindings = vec![
            Binding {
                command: Command::Menu,
                symbol: "F1".into(),
                modifiers: Default::default(),
            },
            Binding {
                command: Command::Minimize,
                symbol: "F8".into(),
                modifiers: Default::default(),
            },
        ];
        upgrade(&mut bindings);
        assert_eq!(label(&bindings, Command::Menu), "Super");
        assert_eq!(label(&bindings, Command::Minimize), "F8");
        assert_eq!(label(&bindings, Command::Capture), "Print Screen");
        let before = bindings.clone();
        upgrade(&mut bindings);
        assert_eq!(bindings, before);
    }

    #[test]
    fn legacy_keyboard_profiles_receive_semantic_media_bindings() {
        let keyboard: crate::Keyboard = serde_json::from_str(
            r#"{"layouts":"us,ru","options":"","repeat_delay_ms":200,"repeat_rate":25}"#,
        )
        .unwrap();
        assert!(
            keyboard
                .bindings
                .iter()
                .any(|binding| binding.symbol == "XF86KbdBrightnessDown"
                    && binding.command == Command::KeyboardBrightnessDown)
        );
        assert!(
            keyboard
                .bindings
                .iter()
                .any(|binding| binding.symbol == "XF86AudioPlay"
                    && binding.command == Command::PlayPause)
        );
        let mut keyboard = keyboard;
        keyboard.model = "macbook79".into();
        keyboard.bindings[0].symbol = "F6".into();
        let restored: crate::Keyboard =
            serde_json::from_str(&serde_json::to_string(&keyboard).unwrap()).unwrap();
        assert_eq!(restored.model, "macbook79");
        assert_eq!(restored.bindings[0].symbol, "F6");
    }
}

impl Command {
    pub fn launch_index(self) -> Option<usize> {
        match self {
            Self::Launch1 => Some(0),
            Self::Launch2 => Some(1),
            Self::Launch3 => Some(2),
            Self::Launch4 => Some(3),
            Self::Launch5 => Some(4),
            Self::Launch6 => Some(5),
            Self::Launch7 => Some(6),
            Self::Launch8 => Some(7),
            Self::Launch9 => Some(8),
            _ => None,
        }
    }
    pub fn dock_index(self) -> Option<usize> {
        match self {
            Self::Dock1 => Some(0),
            Self::Dock2 => Some(1),
            Self::Dock3 => Some(2),
            Self::Dock4 => Some(3),
            Self::Dock5 => Some(4),
            Self::Dock6 => Some(5),
            Self::Dock7 => Some(6),
            Self::Dock8 => Some(7),
            Self::Dock9 => Some(8),
            _ => None,
        }
    }
    pub fn files(self) -> bool {
        matches!(
            self,
            Self::FileHome
                | Self::FileNewFolder
                | Self::FileGrid
                | Self::FileList
                | Self::FileCopyPath
                | Self::FileInvert
                | Self::Location
                | Self::Search
                | Self::ToggleHidden
                | Self::Reload
                | Self::Back
                | Self::Forward
                | Self::Up
        )
    }
    pub fn viewer(self) -> bool {
        matches!(
            self,
            Self::ImageOpen
                | Self::ImageEdit
                | Self::ImageSave
                | Self::ImageFit
                | Self::ImageActual
                | Self::ImageIn
                | Self::ImageOut
                | Self::ImageInfo
                | Self::ImageCancel
                | Self::ImageUndo
                | Self::ImageRedo
                | Self::ImageClose
        )
    }
    pub fn terminal(self) -> bool {
        matches!(
            self,
            Self::TerminalNext
                | Self::TerminalPrevious
                | Self::TerminalClear
                | Self::TerminalReset
                | Self::TerminalWindow
                | Self::TerminalQuit
                | Self::TerminalSettings
                | Self::TerminalNewTab
                | Self::TerminalCloseTab
                | Self::TerminalCopy
                | Self::TerminalPaste
        )
    }
    pub fn panel(self) -> bool {
        matches!(
            self,
            Self::ShotScreen
                | Self::ShotWindow
                | Self::ShotRegion
                | Self::ShotVideo
                | Self::ShotRecord
        )
    }
    pub fn conflicts(self, other: Self) -> bool {
        self.global()
            || other.global()
            || (self.viewer() == other.viewer()
                && self.terminal() == other.terminal()
                && self.panel() == other.panel())
            || (self.panel() && other.desktop())
            || (other.panel() && self.desktop())
    }
    pub fn global(self) -> bool {
        !self.panel() && !self.desktop() && !self.files() && !self.terminal() && !self.viewer()
    }

    pub fn desktop(self) -> bool {
        matches!(
            self,
            Self::Rename
                | Self::Trash
                | Self::Properties
                | Self::Copy
                | Self::Cut
                | Self::Paste
                | Self::SelectAll
                | Self::ContextMenu
        )
    }
    pub fn label(self) -> &'static str {
        use Command::*;
        match self {
            Capture => "Панель захвата",
            Catalog => "Все приложения",
            FindApps => "Системный поиск",
            OpenFiles => "Открыть проводник",
            OpenSettings => "Открыть настройки",
            ShowDesktop => "Показать рабочий стол",
            Lock => "Заблокировать экран",
            Devices => "Устройства Bluetooth",
            NextLayout => "Следующая раскладка",
            PreviousLayout => "Предыдущая раскладка",
            OpenTerminal => "Открыть терминал",
            SessionMenu => "Управление сеансом",
            NextWindow => "Следующее окно",
            PreviousWindow => "Предыдущее окно",
            CloseWindow => "Закрыть окно",
            RestoreWindow => "Восстановить или свернуть",
            HideOthers => "Свернуть остальные окна",
            Browser => "Браузер",
            Calculator => "Калькулятор",
            Mail => "Почтовый клиент",
            TerminalWindow => "Терминал — новое окно",
            TerminalQuit => "Терминал — закрыть окно",
            TerminalSettings => "Терминал — настройки",
            Dock1 => "Док — приложение 1",
            Launch1 => "Док — новый экземпляр 1",
            Dock2 => "Док — приложение 2",
            Launch2 => "Док — новый экземпляр 2",
            Dock3 => "Док — приложение 3",
            Launch3 => "Док — новый экземпляр 3",
            Dock4 => "Док — приложение 4",
            Launch4 => "Док — новый экземпляр 4",
            Dock5 => "Док — приложение 5",
            Launch5 => "Док — новый экземпляр 5",
            Dock6 => "Док — приложение 6",
            Launch6 => "Док — новый экземпляр 6",
            Dock7 => "Док — приложение 7",
            Launch7 => "Док — новый экземпляр 7",
            Dock8 => "Док — приложение 8",
            Launch8 => "Док — новый экземпляр 8",
            Dock9 => "Док — приложение 9",
            Launch9 => "Док — новый экземпляр 9",
            FileHome => "Проводник — домашняя папка",
            FileNewFolder => "Проводник — создать папку",
            FileGrid => "Проводник — плитка",
            FileList => "Проводник — список",
            FileCopyPath => "Проводник — копировать путь",
            TileLeft => "Левая половина",
            TileRight => "Правая половина",
            TileTop => "Верхняя половина",
            TileBottom => "Нижняя половина",
            TileTopLeft => "Верхняя левая четверть",
            TileTopRight => "Верхняя правая четверть",
            TileBottomLeft => "Нижняя левая четверть",
            TileBottomRight => "Нижняя правая четверть",
            MonitorLeft => "На левый монитор",
            MonitorRight => "На правый монитор",
            DoNotDisturb => "Не беспокоить",
            TerminalClear => "Терминал — очистить историю",
            ImageOpen => "UwU Viewer — Открыть",
            ImageEdit => "UwU Viewer — Редактировать",
            ImageSave => "UwU Viewer — Сохранить копию",
            ImageFit => "UwU Viewer — Вписать",
            ImageActual => "UwU Viewer — Исходный размер",
            ImageIn => "UwU Viewer — Увеличить",
            ImageOut => "UwU Viewer — Уменьшить",
            ImageInfo => "UwU Viewer — Сведения",
            ImageCancel => "UwU Viewer — Отмена",
            ImageUndo => "UwU Viewer — Отменить действие",
            ImageRedo => "UwU Viewer — Повторить действие",
            ImageClose => "UwU Viewer — Закрыть",
            TerminalReset => "Терминал — сбросить состояние",
            FileInvert => "Проводник — инвертировать выделение",
            WindowMenu => "Меню окна",
            Sleep => "Спящий режим",
            SystemMonitor => "Системный монитор",
            WorkspacePrev => "Предыдущее рабочее пространство",
            WorkspaceNext => "Следующее рабочее пространство",
            WorkspaceMovePrev => "Перенести окно в предыдущее пространство",
            WorkspaceMoveNext => "Перенести окно в следующее пространство",
            WorkspaceNew => "Создать рабочее пространство",
            WorkspaceClose => "Закрыть рабочее пространство",
            Workspace1 => "Рабочее пространство 1",
            Workspace2 => "Рабочее пространство 2",
            Workspace3 => "Рабочее пространство 3",
            Workspace4 => "Рабочее пространство 4",
            Workspace5 => "Рабочее пространство 5",
            Workspace6 => "Рабочее пространство 6",
            Workspace7 => "Рабочее пространство 7",
            Workspace8 => "Рабочее пространство 8",
            Workspace9 => "Рабочее пространство 9",
            MoveWindow => "Переместить окно стрелками",
            ResizeWindow => "Изменить размер окна стрелками",
            ShotScreen => "Захват — весь экран",
            ShotWindow => "Захват — окно",
            ShotRegion => "Захват — область",
            ShotVideo => "Захват — видео",
            ShotRecord => "Захват — начать или остановить запись",
            Wifi => "Переключить Wi-Fi",
            Bluetooth => "Переключить Bluetooth",
            Touchpad => "Переключить тачпад",
            KeyboardLight => "Переключить подсветку клавиатуры",
            TerminalNext => "Терминал — следующая вкладка",
            TerminalPrevious => "Терминал — предыдущая вкладка",
            Location => "Проводник: адресная строка",
            Search => "Проводник: поиск",
            ToggleHidden => "Проводник: скрытые файлы",
            Reload => "Проводник: обновить",
            Back => "Проводник: назад",
            Forward => "Проводник: вперёд",
            Up => "Проводник: родительская папка",
            TerminalNewTab => "Терминал: новая вкладка",
            TerminalCloseTab => "Терминал: закрыть вкладку",
            TerminalCopy => "Терминал: копировать",
            TerminalPaste => "Терминал: вставить",
            Menu => "Меню приложений",
            Minimize => "Свернуть окно",
            Maximize => "Развернуть окно",
            Fullscreen => "Полный экран",
            Tray => "Системная панель",
            VolumeDown => "Уменьшить громкость",
            VolumeUp => "Увеличить громкость",
            Mute => "Выключить звук",
            MicrophoneMute => "Выключить микрофон",
            BrightnessDown => "Уменьшить яркость экрана",
            BrightnessUp => "Увеличить яркость экрана",
            KeyboardBrightnessDown => "Уменьшить подсветку клавиатуры",
            KeyboardBrightnessUp => "Увеличить подсветку клавиатуры",
            PlayPause => "Воспроизведение / пауза",
            Play => "Воспроизведение",
            Pause => "Пауза",
            Stop => "Остановить воспроизведение",
            Next => "Следующий трек",
            Previous => "Предыдущий трек",
            Rename => "Переименовать",
            Trash => "В корзину",
            Properties => "Свойства",
            Copy => "Копировать",
            Cut => "Вырезать",
            Paste => "Вставить",
            SelectAll => "Выбрать всё",
            ContextMenu => "Контекстное меню",
        }
    }
}

impl Binding {
    pub fn label(&self) -> String {
        let key = match self.symbol.as_str() {
            "Super_L" | "Super_R" => "Super".into(),
            "Print" => "Print Screen".into(),
            "Return" => "Enter".to_owned(),
            name if name.len() == 1 => name.to_uppercase(),
            name => name.to_owned(),
        };
        format!(
            "{}{}{}{}{}",
            if self.modifiers.ctrl { "Ctrl+" } else { "" },
            if self.modifiers.alt { "Alt+" } else { "" },
            if self.modifiers.shift { "Shift+" } else { "" },
            if self.modifiers.logo { "Super+" } else { "" },
            key
        )
    }
}
pub fn label(bindings: &[Binding], command: Command) -> String {
    bindings
        .iter()
        .find(|binding| binding.command == command)
        .map(Binding::label)
        .unwrap_or_default()
}

/// XKB canonical names keep vendor prefixes that GDK omits in display names.
pub fn symbol_name(symbol: u32) -> String {
    xkbcommon::xkb::keysym_get_name(xkbcommon::xkb::Keysym::new(symbol))
}
/// Match the keypad positions used by the compositor regardless of Num Lock.
pub fn canonical_name(name: &str) -> &str {
    match name {
        "KP_End" => "KP_1",
        "KP_Down" => "KP_2",
        "KP_Next" | "KP_Page_Down" => "KP_3",
        "KP_Left" => "KP_4",
        "KP_Begin" => "KP_5",
        "KP_Right" => "KP_6",
        "KP_Home" => "KP_7",
        "KP_Up" => "KP_8",
        "KP_Prior" | "KP_Page_Up" => "KP_9",
        _ => name,
    }
}

pub fn valid_symbol(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        && xkbcommon::xkb::keysym_from_name(name, xkbcommon::xkb::KEYSYM_NO_FLAGS).raw() != 0
}

#[cfg(test)]
mod symbol_tests {
    #[test]
    fn vendor_keys_keep_the_canonical_prefix_and_invalid_names_are_rejected() {
        let name = super::symbol_name(0x1008ff06);
        assert_eq!(name, "XF86KbdBrightnessDown");
        assert!(super::valid_symbol(&name));
        assert!(!super::valid_symbol("KbdBrightnessDown"));
        assert!(!super::valid_symbol("F1\0"));
    }
}
