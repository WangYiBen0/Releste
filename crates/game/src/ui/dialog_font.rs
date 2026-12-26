//! Active-font adapter for [`super::main_menu`] HUD painting.
//!
//! Wraps [`VanillaFont`] so the main menu can render strings with the language's
//! active face and measure them in vanilla 1920x1080 HUD units, before
//! `HUD_SCALE = 1/6` converts them to the engine's 320x180 base space.
//!
//! `ActiveFont.DrawOutline` (`references/Celeste.exe.cs.d/Celeste/ActiveFont.cs:56-59`),
//! `ActiveFont.Measure` (`references/Celeste.exe.cs.d/Celeste/ActiveFont.cs:21-24`),
//! `MainMenuClimb` (`references/Celeste.exe.cs.d/Celeste/MainMenuClimb.cs:23-71`) and
//! `MainMenuSmallButton` (`references/Celeste.exe.cs.d/Celeste/MainMenuSmallButton.cs:31-55`).

use releste_render::SpriteDraw;

use super::vanilla_font::{
    CLIMB_LABEL_SCALE, CLIMB_MAX_LABEL_WIDTH, HUD_SCALE, SMALL_MAX_LABEL_WIDTH, VanillaFont,
};

/// Language-aware view of the active font, in vanilla HUD pixel units.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DialogFont<'a> {
    font: &'a VanillaFont,
    /// `ActiveFont.BaseSize` from the active language header
    /// (`references/Celeste.exe.cs.d/Celeste/ActiveFont.cs:12`).
    #[allow(dead_code)]
    base_size: f32,
}

impl<'a> DialogFont<'a> {
    /// Bind the active language's font face and base size.
    pub(crate) fn new(font: &'a VanillaFont, base_size: f32) -> Self {
        Self { font, base_size }
    }

    /// `ActiveFont.Measure(string).X` in vanilla HUD pixels:
    /// `references/Celeste.exe.cs.d/Celeste/ActiveFont.cs:21-24`.
    pub(crate) fn measure(&self, text: &str) -> (f32, f32) {
        let (w, h) = self.font.measure(text);
        (w / HUD_SCALE, h / HUD_SCALE)
    }

    /// `ActiveFont.DrawOutline`, with position and justification in vanilla HUD pixels:
    /// `references/Celeste.exe.cs.d/Celeste/ActiveFont.cs:56-59`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_outline(
        &self,
        out: &mut Vec<SpriteDraw>,
        text: &str,
        position: (f32, f32),
        justification: (f32, f32),
        scale: f32,
        color: [f32; 4],
        stroke: f32,
        stroke_color: [f32; 4],
        layer: i32,
    ) {
        self.font.draw_outline(
            out,
            text,
            position,
            justification,
            scale,
            color,
            stroke,
            stroke_color,
            layer,
        );
    }

    /// `MainMenuClimb` label scale (`references/Celeste.exe.cs.d/Celeste/MainMenuClimb.cs:35-39`):
    /// `Math.Min(1f, MaxLabelWidth / (ActiveFont.Measure(label).X * BaseLabelScale)) * BaseLabelScale`.
    pub(crate) fn climb_label_scale(&self, text: &str) -> f32 {
        let width = self.measure(text).0 * CLIMB_LABEL_SCALE;
        if width > CLIMB_MAX_LABEL_WIDTH {
            CLIMB_MAX_LABEL_WIDTH / width
        } else {
            1.0
        }
    }

    /// `MainMenuSmallButton` label scale
    /// (`references/Celeste.exe.cs.d/Celeste/MainMenuSmallButton.cs:33-37`):
    /// `Math.Min(1f, MaxLabelWidth / ActiveFont.Measure(label).X)`.
    pub(crate) fn small_label_scale(&self, text: &str) -> f32 {
        let width = self.measure(text).0;
        if width > SMALL_MAX_LABEL_WIDTH {
            SMALL_MAX_LABEL_WIDTH / width
        } else {
            1.0
        }
    }

    /// `ActiveFont.LineHeight`, in vanilla HUD pixels:
    /// `references/Celeste.exe.cs.d/Celeste/ActiveFont.cs:14`.
    pub(crate) fn line_height(&self) -> f32 {
        self.font.line_height() / HUD_SCALE
    }

    /// `ActiveFont.BaseSize` for this language.
    #[allow(dead_code)]
    pub(crate) fn base_size(&self) -> f32 {
        self.base_size
    }
}
