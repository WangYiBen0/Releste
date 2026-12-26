//! The pause menu and the options sub-menu.
//!
//! Vanilla builds the pause menu inside `Level.Pause()`
//! (`references/Celeste.exe.cs.d/Celeste/Level.cs:2140-2320`): a `TextMenu` whose rows are
//! added in a fixed order, with the engine-specific rows (`assist`, `variant`) present
//! only when the corresponding mode is on. `Level.Options()` (`:2389-2415`) stacks a second
//! `TextMenu` on top; ESC closes it and the pause menu comes back.
//!
//! The row list here mirrors that order. Rows the engine cannot act on are kept but
//! **disabled**: they are drawn in the dim colour vanilla uses for disabled rows
//! (`references/Celeste.exe.cs.d/Celeste/TextMenu.cs:585`) instead of pretending to work.
//! `docs/implementation-status.md` lists them.
//!
//! The menu model itself lives in [`crate::ui::textmenu`].

use super::MenuSurface;
use super::stack::Surface;
use super::textmenu::{Action, Item, Menu, MenuStack, Outcome, Shake};
use crate::dialog::Dialog;

/// The pause menu and the stack of menus opened from it.
#[derive(Debug, Clone, PartialEq)]
pub struct PauseMenu {
    /// The open menus, innermost last.
    pub stack: MenuStack,
}

impl Default for PauseMenu {
    fn default() -> Self {
        Self::new()
    }
}
impl PauseMenu {
    /// The pause menu as vanilla builds it.
    ///
    /// The row order is vanilla's (`references/Celeste.exe.cs.d/Celeste/Level.cs:2157-2300`):
    /// header, resume, retry, options, save-and-quit, a sub-header spacer, restart area.
    ///
    /// `retry`, `save-and-quit` and `restart area` need a death/respawn flow, a save file and
    /// a chapter loader; this engine has none of those, so they are present but disabled
    /// rather than silently missing.
    pub fn new() -> Self {
        Self::with_invincible(false, &Dialog::default())
    }

    /// The pause menu, with the current state of the Invincible assist and the active
    /// localisation catalog.
    ///
    /// The assist is an on/off row whose value has to be shown, so the menu needs to know
    /// whether it is on. Vanilla keeps it in the save data
    /// (`references/Celeste.exe.cs.d/Celeste/Assists.cs:18`) and shows it in the assist
    /// menu (`references/Celeste.exe.cs.d/Celeste/Level.cs:2463-2466`).
    ///
    /// Every label comes from `Dialog.Clean` (`references/Celeste.exe.cs.d/Celeste/Dialog.cs:103-115`),
    /// using the same keys as `Level.Pause()`
    /// (`references/Celeste.exe.cs.d/Celeste/Level.cs:2160-2284`).
    pub fn with_invincible(invincible: bool, dialog: &Dialog) -> Self {
        let mut menu = Menu::new();
        menu.add(Item::header(dialog.clean("MENU_PAUSE_TITLE")));
        menu.add(Item::button(
            dialog.clean("MENU_PAUSE_RESUME"),
            Some(Action::Resume),
        ));
        menu.add(Item::button(dialog.clean("MENU_PAUSE_RETRY"), None).disabled());
        menu.add(Item::sub_menu(
            dialog.clean("MENU_PAUSE_OPTIONS"),
            options_menu(invincible, dialog),
        ));
        menu.add(Item::button(dialog.clean("MENU_PAUSE_SAVEQUIT"), None).disabled());
        menu.add(Item::sub_header(String::new(), true));
        menu.add(Item::button(dialog.clean("MENU_PAUSE_RESTARTAREA"), None).disabled());
        PauseMenu {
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
    ///
    /// ESC closes a sub-menu first and only then the pause menu itself, which is how
    /// vanilla behaves: `options.OnESC` closes the options and calls `Pause(..)` again
    /// (`references/Celeste.exe.cs.d/Celeste/Level.cs:2393-2400`).
    pub fn escape(&mut self) -> bool {
        if self.stack.stack.len() > 1 {
            self.stack.pop();
            true
        } else {
            false
        }
    }

    /// Activate the highlighted row.
    ///
    /// Returns the action, the sound to play and any menu to open.
    pub fn confirm(&mut self) -> Option<super::textmenu::Outcome> {
        let outcome = self.stack.top_mut()?.confirm()?;
        if let Some(opened) = outcome.opened.clone() {
            self.stack.push(opened);
        }
        Some(outcome)
    }

    /// Step the highlighted option left.
    pub fn left(&mut self) -> Option<super::textmenu::Outcome> {
        self.stack.top_mut()?.left()
    }

    /// Step the highlighted option right.
    pub fn right(&mut self) -> Option<super::textmenu::Outcome> {
        self.stack.top_mut()?.right()
    }
}

/// The options menu, mirroring vanilla `MenuOptions.Create`
/// (`references/Celeste.exe.cs.d/Celeste/MenuOptions.cs:20-92`).
///
/// Only the rows this engine can act on are enabled: the screen-shake amount and the
/// smooth-motion switch. The rest (rumble, grab mode, crouch-dash mode, key config,
/// fullscreen, window scale, vsync, disable flashes, viewport, music/sfx volume, speedrun
/// clock) are kept in vanilla's order but disabled.
pub(crate) fn options_menu(invincible: bool, dialog: &Dialog) -> Menu {
    let off = dialog.clean("OPTIONS_OFF");
    let on = dialog.clean("OPTIONS_ON");
    let half = dialog.clean("OPTIONS_RUMBLE_HALF");
    let mut menu = Menu::new();
    menu.add(Item::header(dialog.clean("OPTIONS_TITLE")));
    menu.add(Item::sub_header(dialog.clean("OPTIONS_CONTROLS"), false));
    menu.add(
        Item::option(
            dialog.clean("OPTIONS_RUMBLE_PC"),
            vec![off.clone(), half.clone(), dialog.clean("OPTIONS_RUMBLE_ON")],
            2,
        )
        .disabled(),
    );
    menu.add(
        Item::option(
            dialog.clean("OPTIONS_GRAB_MODE"),
            vec![
                dialog.clean("OPTIONS_BUTTON_HOLD"),
                dialog.clean("OPTIONS_BUTTON_INVERT"),
                dialog.clean("OPTIONS_BUTTON_TOGGLE"),
            ],
            0,
        )
        .disabled(),
    );
    menu.add(
        Item::option(
            dialog.clean("OPTIONS_CROUCH_DASH_MODE"),
            vec![
                dialog.clean("OPTIONS_BUTTON_PRESS"),
                dialog.clean("OPTIONS_BUTTON_HOLD"),
            ],
            0,
        )
        .disabled(),
    );
    menu.add(Item::button(dialog.clean("OPTIONS_KEYCONFIG"), None).disabled());
    menu.add(Item::button(dialog.clean("OPTIONS_BTNCONFIG"), None).disabled());
    menu.add(Item::sub_header(dialog.clean("OPTIONS_VIDEO"), false));
    menu.add(
        Item::option(
            dialog.clean("OPTIONS_FULLSCREEN"),
            vec![off.clone(), on.clone()],
            0,
        )
        .disabled(),
    );
    menu.add(
        Item::option(
            dialog.clean("OPTIONS_WINDOW"),
            (3..=10).map(|i| format!("{i}x")).collect(),
            3,
        )
        .disabled(),
    );
    menu.add(
        Item::option(
            dialog.clean("OPTIONS_VSYNC"),
            vec![off.clone(), on.clone()],
            1,
        )
        .disabled(),
    );
    menu.add(
        Item::option(
            dialog.clean("OPTIONS_DISABLE_FLASH"),
            vec![off.clone(), on.clone()],
            0,
        )
        .disabled(),
    );
    menu.add(
        Item::option(
            dialog.clean("OPTIONS_DISABLE_SHAKE"),
            vec![
                dialog.clean("OPTIONS_RUMBLE_OFF"),
                half,
                dialog.clean("OPTIONS_RUMBLE_ON"),
            ],
            2,
        )
        .with_action(Action::SetScreenShake(Shake::Full)),
    );
    menu.add(Item::button(dialog.clean("OPTIONS_VIEWPORT_PC"), None).disabled());
    menu.add(Item::sub_header(dialog.clean("OPTIONS_AUDIO"), false));
    menu.add(
        Item::option(
            dialog.clean("OPTIONS_MUSIC"),
            (0..=10).map(|i| i.to_string()).collect(),
            10,
        )
        .disabled(),
    );
    menu.add(
        Item::option(
            dialog.clean("OPTIONS_SOUNDS"),
            (0..=10).map(|i| i.to_string()).collect(),
            10,
        )
        .disabled(),
    );
    menu.add(Item::sub_header(dialog.clean("OPTIONS_GAMEPLAY"), false));
    // The Invincible assist. Vanilla puts this row in the assist menu
    // (`references/Celeste.exe.cs.d/Celeste/Level.cs:2463-2466`); this engine has
    // no separate assist menu, so the row sits in the gameplay section instead.
    menu.add(
        Item::option(
            dialog.clean("MENU_ASSIST_INVINCIBLE"),
            vec![off.clone(), on],
            usize::from(invincible),
        )
        .with_action(Action::SetInvincible(invincible)),
    );
    menu.add(
        Item::option(
            dialog.clean("OPTIONS_SPEEDRUN"),
            vec![
                off,
                dialog.clean("OPTIONS_SPEEDRUN_CHAPTER"),
                dialog.clean("OPTIONS_SPEEDRUN_FILE"),
            ],
            0,
        )
        .disabled(),
    );
    menu
}
impl MenuSurface for PauseMenu {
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

impl Surface for PauseMenu {
    fn captures_input(&self) -> bool {
        true
    }

    fn pauses_simulation(&self) -> bool {
        true
    }

    fn as_menu(&self) -> Option<&dyn MenuSurface> {
        Some(self)
    }

    fn as_menu_mut(&mut self) -> Option<&mut dyn MenuSurface> {
        Some(self)
    }
}
