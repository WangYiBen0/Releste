//! The level select screen.
//!
//! Vanilla's chapter select ([`OuiChapterSelect`](references/Celeste.exe.cs.d/Celeste/OuiChapterSelect.cs)
//! and [`OuiChapterPanel`](references/Celeste.exe.cs.d/Celeste/OuiChapterPanel.cs)) picks a
//! chapter, then a checkpoint inside it. The engine has no chapter or area data -- maps are
//! just files under the maps directory -- so this screen lists every `.map` the
//! [`Paths`](crate::paths::Paths) resolver can see, in the same order
//! [`Paths::default_map`](crate::paths::Paths::default_map) uses, and confirming a row loads
//! that map.

use super::stack::Surface;
use super::textmenu::{Action, Item, Menu, MenuStack, Outcome};

/// The level select screen.
#[derive(Debug, Clone, PartialEq)]
pub struct LevelSelect {
    /// The open menus, innermost last.
    stack: MenuStack,
}

impl LevelSelect {
    /// The picker, one row per map name.
    ///
    /// The row label is the map's file stem (the extension is redundant on a picker); the
    /// [`Action::LoadMap`] carries the full name [`Paths::map`](crate::paths::Paths::map)
    /// resolves, so a namespaced map (`Gameplay/0-Intro.map`) loads exactly as named.
    pub fn new(maps: Vec<String>) -> Self {
        let mut menu = Menu::new();
        menu.add(Item::header("level select"));
        if maps.is_empty() {
            menu.add(Item::button("no maps found", None).disabled());
        }
        for map in maps {
            let label = map.strip_suffix(".map").unwrap_or(&map).to_string();
            menu.add(Item::button(label, Some(Action::LoadMap(map))));
        }
        LevelSelect {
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

impl Surface for LevelSelect {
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

impl crate::ui::MenuSurface for LevelSelect {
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
    fn each_map_is_a_row_carrying_its_full_name() {
        let select = LevelSelect::new(vec![
            "Gameplay/0-Intro.map".to_string(),
            "Gameplay/1-ForsakenCity.map".to_string(),
        ]);
        let mut surface = select;
        assert_eq!(surface.items().len(), 3);
        assert_eq!(surface.items()[1].label(), "Gameplay/0-Intro");
        let outcome = surface.confirm().expect("first map fires");
        assert_eq!(
            outcome.action,
            Some(Action::LoadMap("Gameplay/0-Intro.map".to_string()))
        );
    }

    #[test]
    fn an_empty_map_list_shows_a_disabled_row() {
        let mut surface = LevelSelect::new(Vec::new());
        assert_eq!(surface.items().len(), 2);
        assert!(surface.confirm().is_none());
    }
}
