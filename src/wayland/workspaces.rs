use super::Session;
use uwu_preferences::shortcuts::Command;

// The reason belongs to the window. Removing it also retires its restore order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Hidden {
    #[default]
    Visible,
    Manual,
    Workspace,
    Desktop(usize),
}
impl Hidden {
    pub(super) fn desktop_order(self, owner: usize, current: usize) -> Option<usize> {
        match self {
            Self::Desktop(order) if owner == current => Some(order),
            _ => None,
        }
    }
    pub(super) fn login(manual: bool, owner: usize, current: usize) -> Self {
        if manual {
            Self::Manual
        } else if owner != current {
            Self::Workspace
        } else {
            Self::Visible
        }
    }
}

#[test]
fn only_restore_desktop_minimized_windows_on_the_same_workspace() {
    assert_eq!(Hidden::Desktop(3).desktop_order(0, 0), Some(3));
    assert_eq!(Hidden::Desktop(3).desktop_order(1, 0), None);
    for reason in [Hidden::Visible, Hidden::Manual, Hidden::Workspace] {
        assert_eq!(reason.desktop_order(0, 0), None);
    }
    assert_eq!(Hidden::login(true, 1, 0), Hidden::Manual);
    assert_eq!(Hidden::login(false, 1, 0), Hidden::Workspace);
}

impl Session {
    pub fn workspace_command(&mut self, command: Command) -> bool {
        use Command::*;
        let current = self.workspace;
        let last = self.workspace_count - 1;
        let target = match command {
            WorkspacePrev | WorkspaceMovePrev => current.saturating_sub(1),
            WorkspaceNext | WorkspaceMoveNext => (current + 1).min(last),
            WorkspaceNew => (last + 1).min(8),
            WorkspaceClose if last == 0 => return true,
            WorkspaceClose => {
                let destination = current.saturating_sub(1);
                for entry in &mut self.dock_windows {
                    if entry.workspace == current {
                        entry.workspace = destination;
                    } else if entry.workspace > current {
                        entry.workspace -= 1;
                    }
                }
                self.workspace_count -= 1;
                destination
            }
            Workspace1 => 0,
            Workspace2 => 1,
            Workspace3 => 2,
            Workspace4 => 3,
            Workspace5 => 4,
            Workspace6 => 5,
            Workspace7 => 6,
            Workspace8 => 7,
            Workspace9 => 8,
            _ => return false,
        };
        if target == current && command != WorkspaceClose {
            return true;
        }
        let moving = matches!(command, WorkspaceMovePrev | WorkspaceMoveNext)
            .then(|| self.front_window_id())
            .flatten();
        if let Some(id) = moving
            && let Some(entry) = self.dock_windows.iter_mut().find(|e| e.id == id)
        {
            entry.workspace = target;
        }
        self.switch_workspace(target);
        if let Some(id) = moving {
            self.show_dock_window(id);
        }
        true
    }

    pub(super) fn switch_workspace(&mut self, target: usize) {
        self.cancel_window_interaction();
        self.workspace = target;
        self.workspace_count = self.workspace_count.max(target + 1);
        let mut hide = Vec::new();
        let mut restore = Vec::new();
        for entry in &mut self.dock_windows {
            if entry
                .window
                .x11_surface()
                .is_some_and(|s| s.is_override_redirect())
            {
                continue;
            }
            if entry.workspace != target
                && entry.minimized_at.is_none()
                && !entry.window.bbox().is_empty()
            {
                hide.push(entry.id);
            } else if entry.workspace == target && entry.hidden == Hidden::Workspace {
                restore.push(entry.id);
            }
        }
        for id in hide {
            self.hide_window(id, Hidden::Workspace);
        }
        for id in restore {
            self.show_dock_window(id);
        }
        self.focus(self.front_window());
        self.dirty = true;
    }
}
