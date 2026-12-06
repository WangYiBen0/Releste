//! Screen-space UI: an input stack plus the screens that sit on it.
//!
//! Vanilla keeps these apart by tag: the pause menu is `Tags.HUD | Tags.PauseUpdate`
//! (`references/Celeste.exe.cs.d/Celeste/TextMenu.cs:741`), the HUD is rendered by its own
//! 1920x1080 pass (`references/Celeste.exe.cs.d/Celeste/HiresRenderer.cs:1-74`), and
//! `Level.Update` only ticks `PauseUpdate` entities while paused
//! (`references/Celeste.exe.cs.d/Celeste/Level.cs:1847-1868`). The engine follows that shape:
//!
//! - [`stack`]: which surface owns the keyboard; the top of the stack eats input first and
//!   the simulation only sees what is left.
//! - [`pause`]: the pause menu itself (resume / retry / options later).
//!
//! The console is *not* here: it has no window dependency and is shared with the headless
//! command channel, so it lives in [`crate::console`].

pub mod pause;
pub mod stack;
// The menu renderer that consumes the model's full API is still being written; until it
// lands, the parts it will use look unused to the binary-crate lint.
#[allow(dead_code)]
pub mod textmenu;

pub use stack::UiStack;
