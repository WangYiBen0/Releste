//! The pause menu.
//!
//! Vanilla builds it as a `TextMenu` inside `Level.Pause()`
//! (`references/Celeste.exe.cs.d/Celeste/Level.cs:2140-2260`), adds it to the scene, and from then on
//! `Level.Update` ticks only `Tags.PauseUpdate` entities
//! (`references/Celeste.exe.cs.d/Celeste/Level.cs:1847-1868`). The menu itself is a
//! `TextMenu` with `Tag = Tags.PauseUpdate | Tags.HUD`
//! (`references/Celeste.exe.cs.d/Celeste/TextMenu.cs:741`), so it keeps animating while the
//! world is frozen.
//!
//! This port keeps the same split: [`PauseMenu`] owns the item list and the selection, and
//! the host draws it in the HUD pass. It never touches the world.

use super::stack::Surface;

/// One row of the pause menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// The label, already localized (this engine has no dialog table yet).
    pub label: String,
    /// What choosing it does.
    pub action: Action,
}

/// What a pause-menu row does when chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Close the menu and resume the simulation.
    Resume,
    /// Quit the process.
    Quit,
}

/// The pause menu: a list, a cursor, and nothing else.
///
/// Vanilla's `TextMenu` also has a fade-in, a scroll window and a per-item wiggle
/// (`references/Celeste.exe.cs.d/Celeste/TextMenu.cs:1-120`); those are presentation and live with
/// the HUD drawing, not in the model.
#[derive(Debug, Clone)]
pub struct PauseMenu {
    items: Vec<Item>,
    selected: usize,
}

impl Default for PauseMenu {
    fn default() -> Self {
        Self::new()
    }
}

impl PauseMenu {
    /// The menu vanilla opens on `Pause()` when not minimal
    /// (`references/Celeste.exe.cs.d/Celeste/Level.cs:2157-2180`): resume first, then the rest.
    pub fn new() -> Self {
        PauseMenu {
            items: vec![
                Item {
                    label: "resume".into(),
                    action: Action::Resume,
                },
                Item {
                    label: "quit".into(),
                    action: Action::Quit,
                },
            ],
            selected: 0,
        }
    }

    /// The rows, top to bottom.
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// Index of the highlighted row.
    pub fn selected(&self) -> usize {
        self.selected
    }

    /// Move the cursor up, wrapping like vanilla's `TextMenu` (`TextMenu.cs:1-80`).
    pub fn up(&mut self) {
        if self.items.is_empty() {
            return;
        }
        self.selected = if self.selected == 0 {
            self.items.len() - 1
        } else {
            self.selected - 1
        };
    }

    /// Move the cursor down, wrapping.
    pub fn down(&mut self) {
        if self.items.is_empty() {
            return;
        }
        self.selected = (self.selected + 1) % self.items.len();
    }

    /// The action of the highlighted row, if the list is not empty.
    pub fn confirm(&self) -> Option<Action> {
        self.items.get(self.selected).map(|item| item.action)
    }
}

impl Surface for PauseMenu {
    fn captures_input(&self) -> bool {
        true
    }

    fn pauses_simulation(&self) -> bool {
        true
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cursor_wraps_in_both_directions() {
        let mut menu = PauseMenu::new();
        assert_eq!(menu.selected(), 0);
        menu.up();
        assert_eq!(menu.selected(), menu.items().len() - 1);
        menu.down();
        assert_eq!(menu.selected(), 0);
    }

    #[test]
    fn resume_is_the_default_choice() {
        assert_eq!(PauseMenu::new().confirm(), Some(Action::Resume));
    }

    #[test]
    fn a_pause_menu_pauses_and_captures() {
        let menu = PauseMenu::new();
        assert!(menu.captures_input());
        assert!(
            menu.pauses_simulation(),
            "vanilla stops the world while paused"
        );
    }
}
