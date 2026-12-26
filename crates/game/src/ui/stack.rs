//! The UI input stack.
//!
//! One rule, taken from vanilla's tag system: **the top surface owns the keyboard**. While
//! a menu is open the simulation must not receive movement keys, or Madeline walks behind
//! the menu. Vanilla expresses this by ticking only `Tags.PauseUpdate` entities while
//! paused (`references/Celeste.exe.cs.d/Celeste/Level.cs:1847-1868`); here the stack decides
//! first and the host applies the result.

/// What the simulation should do with this tick's input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputOutcome {
    /// No UI is open: the simulation gets the input as usual.
    Simulation,
    /// A UI surface consumed the input: the simulation must see an idle frame.
    Consumed,
    /// A UI surface is open and explicitly asked for a paused simulation.
    Paused,
}

/// A surface that can take the keyboard.
pub trait Surface {
    /// Whether this surface wants the input this tick.
    fn captures_input(&self) -> bool;
    /// Whether the simulation should freeze while this surface is open.
    fn pauses_simulation(&self) -> bool;
    /// This surface as a keyboard-driven menu, when it is one.
    ///
    /// A surface that only consumes input (the console overlay, a future modal) leaves this
    /// at the default `None`; menu screens override it so the renderer and the input router
    /// can drive them through [`crate::ui::MenuSurface`] without knowing their concrete type.
    fn as_menu(&self) -> Option<&dyn crate::ui::MenuSurface> {
        None
    }
    /// Mutable access to this surface as a menu, when it is one.
    fn as_menu_mut(&mut self) -> Option<&mut dyn crate::ui::MenuSurface> {
        None
    }
    /// Advance time-based animation (tweens, wigglers, input delays) by `dt` seconds.
    fn tick(&mut self, _dt: f32) {}
}

/// The stack of open surfaces. Empty means "game as usual".
#[derive(Default)]
pub struct UiStack {
    open: Vec<Box<dyn Surface>>,
}

impl UiStack {
    /// An empty stack.
    pub fn new() -> Self {
        Self::default()
    }

    /// Push a surface on top of the stack.
    pub fn push(&mut self, surface: Box<dyn Surface>) {
        self.open.push(surface);
    }

    /// Remove the topmost surface, if any.
    pub fn pop(&mut self) -> Option<Box<dyn Surface>> {
        self.open.pop()
    }

    /// The topmost surface, for the host to drive.
    pub fn top_mut(&mut self) -> Option<&mut Box<dyn Surface>> {
        self.open.last_mut()
    }

    /// The topmost surface, read-only.
    pub fn top(&self) -> Option<&dyn Surface> {
        self.open.last().map(|s| s.as_ref())
    }

    /// Whether anything is open.
    pub fn is_empty(&self) -> bool {
        self.open.is_empty()
    }

    /// How many surfaces are open.
    pub fn len(&self) -> usize {
        self.open.len()
    }

    /// What the simulation should do with this tick's input.
    ///
    /// Only the **top** surface decides, exactly like a window manager: a menu under a
    /// modal dialog does not silently keep eating keys.
    pub fn input_outcome(&self) -> InputOutcome {
        match self.open.last() {
            None => InputOutcome::Simulation,
            Some(top) if top.pauses_simulation() => InputOutcome::Paused,
            Some(top) if top.captures_input() => InputOutcome::Consumed,
            Some(_) => InputOutcome::Simulation,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed {
        captures: bool,
        pauses: bool,
    }

    impl Surface for Fixed {
        fn captures_input(&self) -> bool {
            self.captures
        }
        fn pauses_simulation(&self) -> bool {
            self.pauses
        }
    }

    #[test]
    fn an_empty_stack_hands_input_to_the_simulation() {
        assert_eq!(UiStack::new().input_outcome(), InputOutcome::Simulation);
    }

    #[test]
    fn a_pausing_surface_beats_a_capturing_one() {
        let mut stack = UiStack::new();
        stack.push(Box::new(Fixed {
            captures: true,
            pauses: false,
        }));
        assert_eq!(stack.input_outcome(), InputOutcome::Consumed);
        stack.push(Box::new(Fixed {
            captures: true,
            pauses: true,
        }));
        assert_eq!(stack.input_outcome(), InputOutcome::Paused);
    }

    #[test]
    fn only_the_top_surface_decides() {
        let mut stack = UiStack::new();
        stack.push(Box::new(Fixed {
            captures: true,
            pauses: true,
        }));
        stack.push(Box::new(Fixed {
            captures: false,
            pauses: false,
        }));
        assert_eq!(
            stack.input_outcome(),
            InputOutcome::Simulation,
            "a passive surface on top lets the simulation run again"
        );
        stack.pop();
        assert_eq!(stack.input_outcome(), InputOutcome::Paused);
    }
}
