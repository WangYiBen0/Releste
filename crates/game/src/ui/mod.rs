//! Screen-space UI: an input stack plus the screens that sit on it.
//!
//! Vanilla keeps these apart by tag: the pause menu is `Tags.HUD | Tags.PauseUpdate`
//! (`references/Celeste.exe.cs.d/Celeste/TextMenu.cs:741`), the HUD is rendered by its own
//! 1920x1080 pass (`references/Celeste.exe.cs.d/Celeste/HiresRenderer.cs:1-73`), and
//! `Level.Update` only ticks `PauseUpdate` entities while paused
//! (`references/Celeste.exe.cs.d/Celeste/Level.cs:1847-1868`). The engine follows that shape:
//!
//! - [`stack`]: which surface owns the keyboard; the top of the stack eats input first and
//!   the simulation only sees what is left.
//! - [`pause`]: the pause menu itself (resume / retry / options).
//! - [`main_menu`]: the start screen's main menu, vanilla
//!   [`OuiMainMenu`](references/Celeste.exe.cs.d/Celeste/OuiMainMenu.cs).
//! - [`level_select`]: the map picker, the engine's stand-in for vanilla's chapter select.
//! - [`vanilla_font`]: runtime BMFont glyphs from vanilla's Chinese dialog font.
//!
//! The console is *not* here: it has no window dependency and is shared with the headless
//! command channel, so it lives in [`crate::console`].

pub(crate) mod dialog_font;
pub mod level_select;
pub mod main_menu;
pub mod pause;
pub mod stack;
// The module carries vanilla's whole text-menu surface; `level_select`, `main_menu`
// and `pause` each use a different subset, so some items have no caller yet.
#[allow(dead_code)]
pub mod textmenu;
pub mod vanilla_font;

pub use stack::UiStack;

/// The keyboard-driven surface a menu screen exposes.
///
/// Every menu screen on the [`UiStack`] is a [`stack::Surface`] (it owns the keyboard and
/// pauses the simulation) and a [`MenuSurface`] (it has rows the arrow keys walk and a
/// highlighted row Enter activates). The renderer and the input router both drive screens
/// through this trait, so they never need to know whether the top of the stack is the pause
/// menu, the main menu or the level picker.
pub trait MenuSurface {
    /// The rows of the menu that currently owns the keyboard.
    fn items(&self) -> &[textmenu::Item];

    /// The index of the highlighted row in the top menu.
    fn selected(&self) -> Option<usize>;

    /// Move the selection up.
    fn up(&mut self);

    /// Move the selection down.
    fn down(&mut self);

    /// Close the top menu; returns whether anything was closed.
    fn escape(&mut self) -> bool;

    /// Activate the highlighted row.
    fn confirm(&mut self) -> Option<textmenu::Outcome>;

    /// Step the highlighted option left.
    fn left(&mut self) -> Option<textmenu::Outcome>;

    /// Step the highlighted option right.
    fn right(&mut self) -> Option<textmenu::Outcome>;

    /// Emit this screen's HUD draws, in vanilla 1920x1080 coordinates, above the
    /// background scene. Screens whose rendering is shared through `overlay.rs`
    /// leave this at `None`.
    fn render(
        &self,
        _out: &mut Vec<releste_render::SpriteDraw>,
        _atlas: &releste_render::SpriteAtlas,
        _gpu: &releste_render::GpuRenderer,
        _font: &vanilla_font::VanillaFont,
    ) {
    }
}
