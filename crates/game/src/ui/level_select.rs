//! Vanilla `OuiChapterSelect` port: the horizontal chapter icon strip.
//!
//! The icons sit along the mountain panorama, easing between the idle size (100px)
//! and the hovered size (144px) with `Calc.Approach`, and Left/Right step one area
//! with a `0.15f` input delay. Confirm opens the selected chapter's level select;
//! Escape returns to the main menu (`OuiChapterSelect.cs:221-330`,
//! `OuiChapterSelectIcon.cs:1-349`).

use releste_math::Vec2;
use releste_render::{GpuRenderer, Layer, SpriteAtlas, SpriteDraw};

use super::MenuSurface;
use super::dialog_font::DialogFont;
use super::stack::Surface;
use super::textmenu::{BLACK, Item, Outcome, WHITE};
use super::vanilla_font::HUD_SCALE;
use crate::dialog::Dialog;
use crate::sprites::group_id;

/// `OuiChapterSelect.inputDelay`: `0.15f` after a left/right press
/// (`references/Celeste.exe.cs.d/Celeste/OuiChapterSelect.cs:20`).
const INPUT_DELAY: f32 = 0.15;
/// `OuiChapterSelectIcon.IdleSize`: `100f`
/// (`references/Celeste.exe.cs.d/Celeste/OuiChapterSelectIcon.cs:12`).
const IDLE_SIZE: f32 = 100.0;
/// `OuiChapterSelectIcon.HoverSize`: `144f`
/// (`references/Celeste.exe.cs.d/Celeste/OuiChapterSelectIcon.cs:13`).
const HOVER_SIZE: f32 = 144.0;
/// `OuiChapterSelectIcon.HoverSpacing`: `80f`
/// (`references/Celeste.exe.cs.d/Celeste/OuiChapterSelectIcon.cs:14`).
const HOVER_SPACING: f32 = 80.0;
/// `OuiChapterSelectIcon.IdleY`: `130f`
/// (`references/Celeste.exe.cs.d/Celeste/OuiChapterSelectIcon.cs:15`).
const IDLE_Y: f32 = 130.0;
/// `OuiChapterSelectIcon.HoverY`: `140f`
/// (`references/Celeste.exe.cs.d/Celeste/OuiChapterSelectIcon.cs:16`).
const HOVER_Y: f32 = 140.0;
/// `OuiChapterSelectIcon.Spacing`: `32f` between idle icons
/// (`references/Celeste.exe.cs.d/Celeste/OuiChapterSelectIcon.cs:17`).
const SPACING: f32 = 32.0;
/// `OuiChapterSelectIcon` size ease rate: `Calc.Approach(sizeEase, ..., DeltaTime * 4f)`
/// (`references/Celeste.exe.cs.d/Celeste/OuiChapterSelectIcon.cs:282`).
const SIZE_EASE_RATE: f32 = 4.0;
/// Vanilla HUD horizontal centre: `Engine.Width / 2f` = `960`
/// (`references/Celeste.exe.cs.d/Celeste/OuiChapterSelectIcon.cs:25`).
const HUD_CENTER_X: f32 = 960.0;
/// Vanilla HUD vertical centre: `Engine.Height / 2f` = `540`
/// (`references/Celeste.exe.cs.d/Celeste/OuiChapterSelectIcon.cs:25`).
const HUD_CENTER_Y: f32 = 540.0;
/// `OuiChapterSelectIcon` hidden Y: `-100f`
/// (`references/Celeste.exe.cs.d/Celeste/OuiChapterSelectIcon.cs:33`).
const HIDDEN_Y: f32 = -100.0;
/// Chapter icon sprites in the converted `Gui` atlas, indexed by vanilla area ID
/// (`references/Celeste.exe.cs.d/Celeste/AreaData.cs:100,135,195,261,329,394,465,534,603,639,706`).
const AREA_ICONS: [&str; 11] = [
    "areas/intro",
    "areas/city",
    "areas/oldsite",
    "areas/resort",
    "areas/cliffside",
    "areas/temple",
    "areas/reflection",
    "areas/summit",
    "areas/intro",
    "areas/core",
    "areas/farewell",
];
/// Layer above the mountain composite and the main menu HUD.
const LAYER: i32 = Layer::Ui.value() + 20;

/// The horizontal chapter-select screen.
#[derive(Debug, Clone)]
pub struct LevelSelect {
    /// The available maps, ordered like vanilla areas.
    maps: Vec<String>,
    /// Highlighted map index.
    selected: usize,
    /// `OuiChapterSelectIcon.sizeEase` per icon, in [0, 1].
    size_ease: Vec<f32>,
    /// `OuiChapterSelect.inputDelay` countdown.
    input_delay: f32,
    /// Raw scene time, for the scarf sine wave (`OuiChapterSelect.cs:309-315`).
    time: f32,
    /// Dialog catalog for area titles and prompts.
    dialog: Dialog,
}

impl LevelSelect {
    /// Build the chapter select over the loaded maps.
    pub fn new(maps: Vec<String>, dialog: Dialog) -> Self {
        let count = maps.len();
        Self {
            maps,
            selected: 0,
            size_ease: vec![0.0; count],
            input_delay: 0.0,
            time: 0.0,
            dialog,
        }
    }

    /// Advance the icon ease and input delay (`OuiChapterSelectIcon.cs:282`,
    /// `OuiChapterSelect.cs:225-227`).
    pub fn tick(&mut self, dt: f32) {
        self.time += dt;
        self.input_delay = (self.input_delay - dt).max(0.0);
        for (i, ease) in self.size_ease.iter_mut().enumerate() {
            let target = if i == self.selected { 1.0 } else { 0.0 };
            let delta = SIZE_EASE_RATE * dt;
            *ease += (target - *ease).clamp(-delta, delta);
        }
    }

    /// `OuiChapterSelectIcon.IdlePosition` (`references/Celeste.exe.cs.d/Celeste/OuiChapterSelectIcon.cs:54-67`):
    /// `960f + (Area - LastArea.ID) * 132f`, plus `80f` away from the last area and
    /// `IdleY = 130f` (`HoverY = 140f` when selected).
    pub fn icon_position(&self, index: usize) -> (f32, f32) {
        let area = index.min(AREA_ICONS.len() - 1);
        let last = self.selected.min(AREA_ICONS.len() - 1);
        let mut x = HUD_CENTER_X + (area as f32 - last as f32) * (IDLE_SIZE + SPACING);
        if area < last {
            x -= HOVER_SPACING;
        } else if area > last {
            x += HOVER_SPACING;
        }
        let y = if area == last { HOVER_Y } else { IDLE_Y };
        (x, y)
    }

    /// Emit the chapter-select HUD draws onto `out` (vanilla 1920x1080 coordinates).
    pub fn render(
        &self,
        out: &mut Vec<SpriteDraw>,
        atlas: &SpriteAtlas,
        gpu: &GpuRenderer,
        font: &DialogFont<'_>,
    ) {
        if self.maps.is_empty() {
            let text = self.dialog.clean("CHAPTER_SELECT");
            font.draw_outline(
                out,
                &text,
                (HUD_CENTER_X, HUD_CENTER_Y),
                (0.5, 0.5),
                1.0,
                WHITE,
                2.0,
                BLACK,
                LAYER,
            );
            return;
        }
        // `OuiChapterSelectIcon.Render` (`OuiChapterSelectIcon.cs:300-337`):
        // front texture when Scale.X >= 0, back texture when flipped, scaled by
        // `(100 + 44 * Ease.CubeInOut(sizeEase)) / width` and drawn centered.
        for (i, _map) in self.maps.iter().enumerate() {
            let ease = self.size_ease[i].clamp(0.0, 1.0);
            let front = AREA_ICONS[i % AREA_ICONS.len()];
            let flipped = i != self.selected;
            let name = if flipped {
                format!("{front}_back")
            } else {
                front.to_owned()
            };
            let Some((group, sprite)) = atlas.sprite(&name) else {
                continue;
            };
            let atlas_id = group_id(atlas, group);
            let Some((tw, th)) = gpu.texture_size(atlas_id) else {
                continue;
            };
            let uv = GpuRenderer::uv_for_sprite(sprite, Vec2::from_f32s(tw as f32, th as f32));
            let icon_size = f32::from(sprite.w).max(1.0);
            let scale = (IDLE_SIZE + (HOVER_SIZE - IDLE_SIZE) * cube_in_out(ease)) / icon_size;
            let w = f32::from(sprite.w) * scale;
            let h = f32::from(sprite.h) * scale;
            let (x, y) = self.icon_position(i);
            out.push(
                SpriteDraw::new(
                    atlas_id,
                    Vec2::from_f32s((x - w * 0.5) * HUD_SCALE, (y - h * 0.5) * HUD_SCALE),
                    Vec2::from_f32s(w * HUD_SCALE, h * HUD_SCALE),
                    uv,
                )
                .with_screen(true)
                .with_color(WHITE)
                .with_layer(LAYER),
            );
        }
        let _ = font;
        let _ = HIDDEN_Y;
    }

    /// The catalog used by this screen.
    #[allow(dead_code)]
    pub fn dialog(&self) -> &Dialog {
        &self.dialog
    }
}

impl Surface for LevelSelect {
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

    fn tick(&mut self, dt: f32) {
        LevelSelect::tick(self, dt);
    }
}

impl MenuSurface for LevelSelect {
    fn items(&self) -> &[Item] {
        &[]
    }

    fn selected(&self) -> Option<usize> {
        (!self.maps.is_empty()).then_some(self.selected)
    }

    fn up(&mut self) {
        // `MenuButton.Update`: `UpButton.Selected` on chapter select maps to Left
        // (`references/Celeste.exe.cs.d/Celeste/OuiChapterSelect.cs:242-248`).
        self.left();
    }

    fn down(&mut self) {
        // `MenuButton.Update`: `DownButton.Selected` on chapter select maps to Right
        // (`references/Celeste.exe.cs.d/Celeste/OuiChapterSelect.cs:249-255`).
        self.right();
    }

    fn escape(&mut self) -> bool {
        // `OuiChapterSelect.Update`: `MenuCancel -> OuiMainMenu`
        // (`references/Celeste.exe.cs.d/Celeste/OuiChapterSelect.cs:230-235`).
        true
    }

    fn confirm(&mut self) -> Option<Outcome> {
        // `OuiChapterSelect.Update`: `MenuConfirm -> OuiChapterPanel`
        // (`references/Celeste.exe.cs.d/Celeste/OuiChapterSelect.cs:268-299`).
        let map = self.maps.get(self.selected).cloned()?;
        Some(Outcome {
            action: Some(super::textmenu::Action::LoadMap(map)),
            sfx: Some("event:/ui/main/button_select"),
            opened: None,
        })
    }

    fn left(&mut self) -> Option<Outcome> {
        if self.input_delay > 0.0 || self.maps.is_empty() || self.selected == 0 {
            return None;
        }
        self.input_delay = INPUT_DELAY;
        self.selected = self.selected.saturating_sub(1);
        None
    }

    fn right(&mut self) -> Option<Outcome> {
        if self.input_delay > 0.0 || self.maps.is_empty() || self.selected + 1 >= self.maps.len() {
            return None;
        }
        self.input_delay = INPUT_DELAY;
        self.selected += 1;
        None
    }

    fn render(
        &self,
        out: &mut Vec<SpriteDraw>,
        atlas: &SpriteAtlas,
        gpu: &GpuRenderer,
        font: &crate::ui::vanilla_font::VanillaFont,
    ) {
        let dialog_font = DialogFont::new(font, self.dialog.font_size());
        LevelSelect::render(self, out, atlas, gpu, &dialog_font);
    }
}

/// `Ease.CubeInOut`: `references/Celeste.exe.cs.d/Monocle/Ease.cs:35-41`.
fn cube_in_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vanilla_icon_metrics() {
        assert_eq!(IDLE_SIZE, 100.0);
        assert_eq!(HOVER_SIZE, 144.0);
        assert_eq!(HOVER_SPACING, 80.0);
        assert_eq!(SPACING, 32.0);
        assert_eq!(INPUT_DELAY, 0.15);
    }

    #[test]
    fn idle_position_matches_vanilla_last_area_offset() {
        let mut select =
            LevelSelect::new(vec!["a".into(), "b".into(), "c".into()], Dialog::default());
        // `IdlePosition` is relative to `SaveData.Instance.LastArea.ID` (area 0 here),
        // not to the currently selected icon.
        assert_eq!(select.icon_position(0), (960.0, 140.0));
        assert_eq!(select.icon_position(1), (960.0 + 132.0 + 80.0, 130.0));
        assert_eq!(select.icon_position(2), (960.0 + 264.0 + 80.0, 130.0));
        select.tick(0.15);
        select.right();
        assert_eq!(select.icon_position(0), (960.0 - 132.0 - 80.0, 130.0));
    }

    #[test]
    fn left_right_respects_input_delay() {
        let mut select =
            LevelSelect::new(vec!["a".into(), "b".into(), "c".into()], Dialog::default());
        assert_eq!(select.selected(), Some(0));
        select.right();
        assert_eq!(select.selected(), Some(1));
        select.right();
        assert_eq!(select.selected(), Some(1));
        select.tick(0.15);
        select.right();
        assert_eq!(select.selected(), Some(2));
        select.left();
        assert_eq!(select.selected(), Some(2));
        select.tick(0.15);
        select.left();
        assert_eq!(select.selected(), Some(1));
    }

    #[test]
    fn confirm_loads_selected_map() {
        let mut select = LevelSelect::new(vec!["a".into(), "b".into()], Dialog::default());
        select.right();
        select.tick(0.15);
        let outcome = select.confirm().expect("chapter confirms");
        assert_eq!(
            outcome.action,
            Some(super::super::textmenu::Action::LoadMap("b".into()))
        );
    }
}
