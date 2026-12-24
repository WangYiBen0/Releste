//! The main menu.
//!
//! Vanilla's [`OuiMainMenu`](references/Celeste.exe.cs.d/Celeste/OuiMainMenu.cs) is an `Oui`
//! with a "climb" button that starts the current chapter, plus options, credits and exit.
//! The engine's main menu follows that shape: it sits on the UI stack over a paused world,
//! and its rows drive the host through [`Action`] values.
//!
//! The "level select" row is the engine's substitute for vanilla's chapter select
//! (`OuiChapterSelect` / `OuiChapterPanel`): the engine has no chapter or area data, so the
//! picker lists the `.map` files under the maps directory.

use super::pause;
use super::stack::Surface;
use super::textmenu::{Action, Item, Menu, MenuStack, Outcome};

/// The main menu screen.
#[derive(Debug, Clone, PartialEq)]
pub struct MainMenu {
    /// The open menus, innermost last.
    stack: MenuStack,
}

impl Default for MainMenu {
    fn default() -> Self {
        Self::new(false)
    }
}

impl MainMenu {
    /// The main menu, with the current state of the Invincible assist.
    ///
    /// The row order mirrors vanilla's button order
    /// ([`OuiMainMenu.CreateButtons`](references/Celeste.exe.cs.d/Celeste/OuiMainMenu.cs:40-70)):
    /// the start button first, then the secondary screens, then exit.
    pub fn new(invincible: bool) -> Self {
        let mut menu = Menu::new();
        menu.add(Item::header("releste"));
        menu.add(Item::button("start", Some(Action::Start)));
        menu.add(Item::button("level select", Some(Action::LevelSelect)));
        // Vanilla lists the PICO-8 console between the climb button and options
        // (`references/Celeste.exe.cs.d/Celeste/OuiMainMenu.cs:82-87`). The engine
        // always shows it: the console is a first-class built-in, not a save unlock.
        menu.add(Item::button("pico-8", Some(Action::Pico8)));
        menu.add(Item::button("mountain", Some(Action::Mountain)));
        menu.add(Item::sub_menu("options", pause::options_menu(invincible)));
        menu.add(Item::button("save and quit", Some(Action::SaveQuit)));
        menu.add(Item::button("exit", Some(Action::Quit)));
        MainMenu {
            stack: MenuStack { stack: vec![menu] },
        }
    }

    /// The rows of the menu that currently owns the keyboard.
    pub fn items(&self) -> &[Item] {
        self.stack.top().map(|m| m.items.as_slice()).unwrap_or(&[])
    }

    /// The index of the highlighted row in the top menu.
    pub fn selected(&self) -> Option<usize> {
        self.stack.top().and_then(|m| m.selection)
    }

    /// Move the selection down.
    pub fn down(&mut self) {
        if let Some(menu) = self.stack.top_mut() {
            menu.down();
        }
    }

    /// Move the selection up.
    pub fn up(&mut self) {
        if let Some(menu) = self.stack.top_mut() {
            menu.up();
        }
    }

    /// Close the top menu; returns whether anything was closed.
    pub fn escape(&mut self) -> bool {
        if self.stack.stack.len() > 1 {
            self.stack.pop();
            true
        } else {
            false
        }
    }

    /// Activate the highlighted row.
    pub fn confirm(&mut self) -> Option<Outcome> {
        let outcome = self.stack.top_mut()?.confirm()?;
        if let Some(opened) = outcome.opened.clone() {
            self.stack.push(opened);
        }
        Some(outcome)
    }

    /// Step the highlighted option left.
    pub fn left(&mut self) -> Option<Outcome> {
        self.stack.top_mut()?.left()
    }

    /// Step the highlighted option right.
    pub fn right(&mut self) -> Option<Outcome> {
        self.stack.top_mut()?.right()
    }
}

impl Surface for MainMenu {
    fn captures_input(&self) -> bool {
        true
    }

    fn pauses_simulation(&self) -> bool {
        true
    }

    fn as_menu(&self) -> Option<&dyn crate::ui::MenuSurface> {
        Some(self)
    }

    fn as_menu_mut(&mut self) -> Option<&mut dyn crate::ui::MenuSurface> {
        Some(self)
    }
}

impl crate::ui::MenuSurface for MainMenu {
    fn items(&self) -> &[Item] {
        self.items()
    }

    fn selected(&self) -> Option<usize> {
        self.selected()
    }

    fn up(&mut self) {
        self.up()
    }

    fn down(&mut self) {
        self.down()
    }

    fn escape(&mut self) -> bool {
        self.escape()
    }

    fn confirm(&mut self) -> Option<Outcome> {
        self.confirm()
    }

    fn left(&mut self) -> Option<Outcome> {
        self.left()
    }

    fn right(&mut self) -> Option<Outcome> {
        self.right()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_is_the_first_selectable_row() {
        let menu = MainMenu::new(false);
        let surface = menu;
        assert_eq!(surface.selected(), Some(1));
        assert_eq!(surface.items()[1].label(), "start");
    }

    #[test]
    fn options_opens_the_options_sub_menu() {
        let menu = MainMenu::new(false);
        let mut surface = menu;
        // The options row is index 5; the start row starts at index 1.
        for _ in 0..4 {
            surface.down();
        }
        let outcome = surface.confirm().expect("options row fires");
        assert!(outcome.opened.is_some());
        assert!(surface.escape());
    }

    #[test]
    fn pico8_row_launches_the_console() {
        let menu = MainMenu::new(false);
        let mut surface = menu;
        // The pico-8 row is index 3, right after start and level select.
        for _ in 0..2 {
            surface.down();
        }
        let outcome = surface.confirm().expect("pico-8 row fires");
        assert_eq!(outcome.action, Some(Action::Pico8));
        assert!(outcome.opened.is_none());
    }

    #[test]
    fn mountain_row_launches_the_mountain() {
        let menu = MainMenu::new(false);
        let mut surface = menu;
        // The mountain row is index 4, right after pico-8.
        for _ in 0..3 {
            surface.down();
        }
        let outcome = surface.confirm().expect("mountain row fires");
        assert_eq!(outcome.action, Some(Action::Mountain));
    }

    #[test]
    fn escape_closes_the_top_level_menu() {
        let menu = MainMenu::new(false);
        let mut surface = menu;
        assert!(!surface.escape());
    }
}
