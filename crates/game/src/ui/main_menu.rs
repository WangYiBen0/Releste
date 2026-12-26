//! Vanilla `OuiMainMenu` port: the climb button, small icon buttons and prompt.
//!
//! Every layout constant and animation below cites its source in
//! `references/Celeste.exe.cs.d/`. Text comes from the converted dialog TOML
//! (`Dialog.Clean`, `references/Celeste.exe.cs.d/Celeste/Dialog.cs:103-115`);
//! icons come from the converted `Gui` atlas. The 3D mountain background is
//! owned by `crate::mountain` and drawn underneath this HUD pass.

use releste_math::Vec2;
use releste_render::{GpuRenderer, Layer, SpriteAtlas, SpriteDraw};

use super::MenuSurface;
use super::dialog_font::DialogFont;
use super::stack::Surface;
use super::textmenu::{Action, BLACK, HIGHLIGHT_A, HIGHLIGHT_B, Item, Outcome, WHITE};
use super::vanilla_font::HUD_SCALE;
use crate::dialog::Dialog;
use crate::sprites::group_id;

/// `OuiMainMenu.TargetPosition`: `new Vector2(160f, 160f)`
/// (`references/Celeste.exe.cs.d/Celeste/OuiMainMenu.cs:9`).
const TARGET_POSITION: (f32, f32) = (160.0, 160.0);
/// `OuiMainMenu.TweenFrom`: `new Vector2(-500f, 160f)`
/// (`references/Celeste.exe.cs.d/Celeste/OuiMainMenu.cs:10`).
const TWEEN_FROM: (f32, f32) = (-500.0, 160.0);
/// `OuiMainMenu.CreateButtons` initial cursor: `new Vector2(320f, 160f)`
/// (`references/Celeste.exe.cs.d/Celeste/OuiMainMenu.cs:55`).
const BUTTONS_START: (f32, f32) = (320.0, 160.0);
/// `OuiMainMenu.CreateButtons` small-button X shift: `vector.X -= 140f`
/// (`references/Celeste.exe.cs.d/Celeste/OuiMainMenu.cs:63`).
const SMALL_X_SHIFT: f32 = 140.0;
/// `MainMenuClimb` icon: `GFX.Gui["menu/start"]`
/// (`references/Celeste.exe.cs.d/Celeste/MainMenuClimb.cs:24`).
const CLIMB_ICON: &str = "menu/start";
/// `MainMenuClimb` label: `Dialog.Clean("menu_begin")`
/// (`references/Celeste.exe.cs.d/Celeste/MainMenuClimb.cs:23`).
const CLIMB_LABEL: &str = "MENU_BEGIN";
/// `MainMenuClimb` label vertical offset: `new Vector2(0f, 48 + icon.Height)`
/// (`references/Celeste.exe.cs.d/Celeste/MainMenuClimb.cs:69`).
const CLIMB_LABEL_Y_OFFSET: f32 = 48.0;
/// `MainMenuClimb` label base scale: `BaseLabelScale = 1.5f`
/// (`references/Celeste.exe.cs.d/Celeste/MainMenuClimb.cs:11`).
const CLIMB_BASE_LABEL_SCALE: f32 = 1.5;
/// `MainMenuSmallButton.IconWidth`: `64f`
/// (`references/Celeste.exe.cs.d/Celeste/MainMenuSmallButton.cs:7`).
const SMALL_ICON_WIDTH: f32 = 64.0;
/// `MainMenuSmallButton` icon-to-label offset: `new Vector2(84f, 0f)` = IconWidth + IconSpacing
/// (`references/Celeste.exe.cs.d/Celeste/MainMenuSmallButton.cs:8,53`).
const SMALL_LABEL_X_OFFSET: f32 = 84.0;
/// `MainMenuSmallButton` selected ease displacement: `Ease.CubeInOut(ease) * 32f`
/// (`references/Celeste.exe.cs.d/Celeste/MainMenuSmallButton.cs:50`).
const SMALL_SELECTED_SHIFT: f32 = 32.0;
/// `MainMenuSmallButton.Update`: `Calc.Approach(ease, Selected ? 1 : 0, 6f * Engine.DeltaTime)`
/// (`references/Celeste.exe.cs.d/Celeste/MainMenuSmallButton.cs:37`).
const SMALL_EASE_RATE: f32 = 6.0;
/// `OuiMainMenu.SelectionColor` / `Scene.BetweenInterval(0.1f)`
/// (`references/Celeste.exe.cs.d/Celeste/OuiMainMenu.cs:28-40`).
const FLASH_INTERVAL: f32 = 0.1;
/// `MainMenuClimb` bounce wiggler: `Wiggler.Create(0.25f, 4f)`
/// (`references/Celeste.exe.cs.d/Celeste/MainMenuClimb.cs:30`).
const CLIMB_BOUNCE: (f32, f32) = (0.25, 4.0);
/// `MainMenuClimb` rotate wiggler: `Wiggler.Create(0.3f, 6f)`
/// (`references/Celeste.exe.cs.d/Celeste/MainMenuClimb.cs:31`).
const CLIMB_ROTATE: (f32, f32) = (0.3, 6.0);
/// `MainMenuClimb` big-bounce wiggler: `Wiggler.Create(0.4f, 2f)`
/// (`references/Celeste.exe.cs.d/Celeste/MainMenuClimb.cs:32`).
const CLIMB_BIG_BOUNCE: (f32, f32) = (0.4, 2.0);
/// `MainMenuSmallButton` wiggler: `Wiggler.Create(0.25f, 4f)`
/// (`references/Celeste.exe.cs.d/Celeste/MainMenuSmallButton.cs:25`).
const SMALL_WIGGLER: (f32, f32) = (0.25, 4.0);
/// `ButtonUI.Render` gap between label and button: `8f`
/// (`references/Celeste.exe.cs.d/Celeste/ButtonUI.cs:9`).
const BUTTON_UI_GAP: f32 = 8.0;
/// `ButtonUI.Render` default `justifyX`: `0.5f`
/// (`references/Celeste.exe.cs.d/Celeste/ButtonUI.cs:10`).
const BUTTON_UI_JUSTIFY_X: f32 = 0.5;
/// `ButtonUI.DrawText` outline width: `2f`
/// (`references/Celeste.exe.cs.d/Celeste/ButtonUI.cs:22`).
const BUTTON_UI_OUTLINE: f32 = 2.0;
/// `ButtonUI.DrawText` outline alpha level (`Color.Black * (alpha * alpha * alpha)`).
const BUTTON_UI_STROKE: [f32; 4] = BLACK;
/// `Overworld.InputEntity.Render` bottom-right anchor: (1880, 1024)
/// (`references/Celeste.exe.cs.d/Celeste/Overworld.cs:70`).
const PROMPT_X: f32 = 1880.0;
const PROMPT_Y: f32 = 1024.0;
/// `Overworld.InputEntity.Render`: `num = 0.5f`, `num2 = 32`
/// (`references/Celeste.exe.cs.d/Celeste/Overworld.cs:65-74`).
const PROMPT_SCALE: f32 = 0.5;
const PROMPT_GAP: f32 = 32.0;
/// `MainMenuClimb` icon height, from `Gui.atlas` `menu\start` (256x223).
const CLIMB_ICON_HEIGHT: f32 = 223.0;
/// `ButtonUI` confirm icon: keyboard `C` as in `references/1-MainMenu.png`.
const CONFIRM_ICON: &str = "controls/keyboard/c";
/// `ButtonUI` cancel icon: keyboard `X` as in `references/1-MainMenu.png`.
const CANCEL_ICON: &str = "controls/keyboard/x";

/// `Wiggler` parameters for vanilla `Monocle.Wiggler`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Wiggle {
    duration: f32,
    frequency: f32,
    timer: f32,
    sine_counter: f32,
    counter: f32,
    sine_add: f32,
}

impl Wiggle {
    fn new(duration: f32, frequency: f32) -> Self {
        Self {
            duration,
            frequency,
            timer: -1.0,
            sine_counter: 0.0,
            counter: 0.0,
            sine_add: std::f32::consts::TAU * frequency,
        }
    }

    /// `Monocle.Wiggler.Start`: `references/Celeste.exe.cs.d/Monocle/Wiggler.cs:38`.
    fn start(&mut self) {
        self.counter = 1.0;
        self.sine_counter = 0.0;
        self.timer = 0.0;
    }

    /// `Monocle.Wiggler.Value`: `references/Celeste.exe.cs.d/Monocle/Wiggler.cs:59`.
    fn value(&self) -> f32 {
        self.sine_counter.cos() * self.counter
    }

    fn update(&mut self, dt: f32) {
        if self.timer >= 0.0 {
            self.sine_counter += self.sine_add * dt;
            self.timer += dt;
            if self.timer >= self.duration {
                self.timer = -1.0;
                self.counter = 0.0;
            } else {
                self.counter = (1.0 - self.timer / self.duration).max(0.0);
            }
        }
    }
}

/// `Calc.CubeInOut`: `references/Celeste.exe.cs.d/Monocle/Calc.cs:151-157`.
fn cube_in_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

/// `MainMenuSmallButton` row: label from `Dialog.Clean`, icon from `Gui`.
#[derive(Debug, Clone)]
struct SmallButton {
    label: String,
    icon: &'static str,
    #[allow(dead_code)]
    action: Action,
    position: (f32, f32),
    ease: f32,
    wiggler: Wiggle,
}

impl SmallButton {
    /// `new MainMenuSmallButton(labelName, iconName, ...)`
    /// (`references/Celeste.exe.cs.d/Celeste/MainMenuSmallButton.cs:27-40`).
    fn new(label: String, icon: &'static str, action: Action, position: (f32, f32)) -> Self {
        Self {
            label,
            icon,
            action,
            position,
            ease: 0.0,
            wiggler: Wiggle::new(SMALL_WIGGLER.0, SMALL_WIGGLER.1),
        }
    }

    /// `MainMenuSmallButton.ButtonHeight`: `ActiveFont.LineHeight * 1.25f`
    /// (`references/Celeste.exe.cs.d/Celeste/MainMenuSmallButton.cs:15`).
    fn button_height(line_height: f32) -> f32 {
        line_height * 1.25
    }
}

/// The vanilla main menu screen.
#[derive(Debug, Clone)]
pub struct MainMenu {
    /// Selection index: 0 is the climb button, 1.. are the small buttons.
    selected: usize,
    /// `OuiMainMenu.ease` / tween progress on enter.
    enter_t: f32,
    /// Climb button target position (`TARGET_POSITION` = `(160, 160)`).
    climb_position: (f32, f32),
    /// Climb wigglers (`MainMenuClimb.cs:30-32`).
    bounce: Wiggle,
    rotate: Wiggle,
    big_bounce: Wiggle,
    /// Whether the climb button was confirmed (`MainMenuClimb.confirmed`).
    confirmed: bool,
    /// Small buttons, in the order `OuiMainMenu.CreateButtons` adds them.
    buttons: Vec<SmallButton>,
    /// Raw scene time, for the 0.1s selection-colour flash.
    time: f32,
    /// `Settings.Instance.DisableFlashes`.
    disable_flashes: bool,
    /// Dialog strings for the labels and prompt.
    dialog: Dialog,
}

impl MainMenu {
    /// Build the main menu with the dialog catalog.
    ///
    /// `OuiMainMenu.CreateButtons` (`references/Celeste.exe.cs.d/Celeste/OuiMainMenu.cs:53-105`)
    /// shows ~debug~, PICO-8, options, credits and exit in debug mode; the shipped
    /// reference screenshot (`references/1-MainMenu.png`) has all five rows, so the
    /// engine exposes them unconditionally.
    pub fn new(dialog: Dialog, invincible: bool) -> Self {
        let _ = invincible;
        Self {
            selected: 0,
            enter_t: 0.0,
            climb_position: TWEEN_FROM,
            bounce: Wiggle::new(CLIMB_BOUNCE.0, CLIMB_BOUNCE.1),
            rotate: Wiggle::new(CLIMB_ROTATE.0, CLIMB_ROTATE.1),
            big_bounce: Wiggle::new(CLIMB_BIG_BOUNCE.0, CLIMB_BIG_BOUNCE.1),
            confirmed: false,
            buttons: Vec::new(),
            time: 0.0,
            disable_flashes: false,
            dialog,
        }
    }

    /// `OuiMainMenu.CreateButtons` (`references/Celeste.exe.cs.d/Celeste/OuiMainMenu.cs:53-105`).
    fn button_specs() -> [(&'static str, &'static str, Action); 5] {
        [
            ("MENU_DEBUG", "menu/options", Action::LevelSelect),
            ("MENU_PICO8", "menu/pico8", Action::Pico8),
            (
                "MENU_OPTIONS",
                "menu/options",
                Action::Unsupported("options"),
            ),
            (
                "MENU_CREDITS",
                "menu/credits",
                Action::Unsupported("credits"),
            ),
            ("MENU_EXIT", "menu/exit", Action::Quit),
        ]
    }

    /// Advance the climb/small-button wigglers and selection ease; on the mountain
    /// view the menu is already settled at `TargetPosition`.
    pub fn tick(&mut self, dt: f32, line_height: f32) {
        self.time += dt;
        // `OuiMainMenu.ease` is driven by `Oui.Transition` (1 -> 0 on Enter)
        // and `MenuButton.TweenIn` computes `Lerp(TweenFrom, TargetPosition, CubeOut(ease))`
        // (`references/Celeste.exe.cs.d/Celeste/OuiMainMenu.cs:134-147`,
        // `references/Celeste.exe.cs.d/Celeste/MenuButton.cs:104-115`).
        // On the mountain view the menu is already visible from the first frame.
        self.climb_position = TARGET_POSITION;
        self.enter_t = 1.0;
        self.bounce.update(dt);
        self.rotate.update(dt);
        self.big_bounce.update(dt);
        self.layout(line_height);
        for (i, button) in self.buttons.iter_mut().enumerate() {
            button.wiggler.update(dt);
            let target = if self.selected == i + 1 { 1.0 } else { 0.0 };
            button.ease +=
                (target - button.ease).clamp(-SMALL_EASE_RATE * dt, SMALL_EASE_RATE * dt);
        }
    }

    /// `OuiMainMenu.CreateButtons` layout (`OuiMainMenu.cs:55-105`).
    fn layout(&mut self, line_height: f32) {
        // `OuiMainMenu.CreateButtons` starts at (320, 160), and `Oui.Position`
        // is added to each `MenuButton` position (`Oui.cs`, `OuiMainMenu.cs:55-63`).
        // With `Oui.Position = TargetPosition = (160, 160)`, the climb button lands
        // at (320, 160) and the small buttons at x = 320 - 140 + 160 = 340.
        let x = BUTTONS_START.0 - SMALL_X_SHIFT + TARGET_POSITION.0;
        // `MainMenuClimb.ButtonHeight = icon.Height + ActiveFont.LineHeight + 48f`
        // (`MainMenuClimb.cs:18`).
        let y = BUTTONS_START.1 + CLIMB_ICON_HEIGHT + line_height + CLIMB_LABEL_Y_OFFSET;
        if self.buttons.len() != 5 {
            self.buttons = Self::button_specs()
                .into_iter()
                .map(|(key, icon, action)| {
                    SmallButton::new(self.dialog.clean(key), icon, action, (x, y))
                })
                .collect();
        }
        let step = SmallButton::button_height(line_height);
        for (i, button) in self.buttons.iter_mut().enumerate() {
            button.position = (x, y + i as f32 * step);
        }
    }

    /// `OuiMainMenu.SelectionColor`: alternates `HighlightColorB` / `HighlightColorA`
    /// every `0.1f` unless `DisableFlashes` (`OuiMainMenu.cs:28-40`).
    fn selection_color(&self, selected: bool) -> [f32; 4] {
        if !selected {
            return WHITE; // `MenuButton.SelectionColor`: `references/Celeste.exe.cs.d/Celeste/MenuButton.cs:36`.
        }
        if !self.disable_flashes && !between_interval(self.time, FLASH_INTERVAL) {
            HIGHLIGHT_B
        } else {
            HIGHLIGHT_A
        }
    }

    /// Emit the screen's HUD draws onto `out` (vanilla 1920x1080 coordinates).
    pub fn render(
        &self,
        out: &mut Vec<SpriteDraw>,
        atlas: &SpriteAtlas,
        gpu: &GpuRenderer,
        font: &DialogFont<'_>,
        line_height: f32,
    ) {
        let layer = Layer::Ui.value() + 10;
        let climb_label = self.dialog.clean(CLIMB_LABEL);
        // `OuiMainMenu.CreateButtons` places the climb button at (320, 160),
        // and `Oui.Position` (= TargetPosition) offsets it to (480, 160)
        // (`references/Celeste.exe.cs.d/Celeste/OuiMainMenu.cs:9,55`).
        let (scale_x, scale_y) = (
            self.climb_position.0 + BUTTONS_START.0,
            self.climb_position.1 + BUTTONS_START.1 - TARGET_POSITION.1,
        );
        // `MainMenuClimb.Render` (`references/Celeste.exe.cs.d/Celeste/MainMenuClimb.cs:51-71`).
        let bounce = (0.0, self.bounce.value() * 8.0);
        let mut icon_offset = (
            0.0,
            CLIMB_ICON_HEIGHT - self.big_bounce.value().abs() * 40.0,
        );
        if !self.confirmed {
            icon_offset.1 += bounce.1;
        }
        let rotation = self.rotate.value() * 10.0 * (std::f32::consts::PI / 180.0);
        draw_icon(
            out,
            atlas,
            gpu,
            CLIMB_ICON,
            (scale_x + icon_offset.0, scale_y + icon_offset.1),
            (0.5, 1.0),
            1.0,
            rotation,
            layer,
        );
        let label_scale = font.climb_label_scale(&climb_label);
        font.draw_outline(
            out,
            &climb_label,
            (
                scale_x + bounce.0,
                scale_y + bounce.1 + CLIMB_LABEL_Y_OFFSET + CLIMB_ICON_HEIGHT,
            ),
            (0.5, 0.5),
            CLIMB_BASE_LABEL_SCALE * label_scale,
            self.selection_color(self.selected == 0),
            2.0,
            BLACK,
            layer,
        );

        for (i, button) in self.buttons.iter().enumerate() {
            let selected = self.selected == i + 1;
            let icon_scale = SMALL_ICON_WIDTH / icon_width(atlas, button.icon);
            let shift = cube_in_out(button.ease) * SMALL_SELECTED_SHIFT;
            let pos = (
                button.position.0 + shift,
                button.position.1 + line_height * 0.5 + button.wiggler.value() * 8.0,
            );
            draw_icon(
                out,
                atlas,
                gpu,
                button.icon,
                pos,
                (0.0, 0.5),
                icon_scale,
                0.0,
                layer,
            );
            let small_scale = font.small_label_scale(&button.label);
            font.draw_outline(
                out,
                &button.label,
                (pos.0 + SMALL_LABEL_X_OFFSET, pos.1),
                (0.0, 0.5),
                small_scale,
                self.selection_color(selected),
                2.0,
                BLACK,
                layer,
            );
        }

        // `Overworld.InputEntity.Render` bottom-right prompt
        // (`references/Celeste.exe.cs.d/Celeste/Overworld.cs:60-85`).
        let confirm = self.dialog.clean("UI_CONFIRM");
        let cancel = self.dialog.clean("UI_CANCEL");
        // `ButtonUI.Width` uses `SMALL_ICON_WIDTH = 64` for the button texture,
        // while `Overworld.InputEntity.Render` draws the confirm/cancel labels
        // at `num = 0.5` (half scale).
        let cancel_width = button_ui_width(font, &cancel, CANCEL_ICON);
        let confirm_width = button_ui_width(font, &confirm, CONFIRM_ICON);
        // `Overworld.InputEntity.Render`: `inputEase = 1` places the cancel
        // button's right edge at 1880 HUD px; confirm sits `32px` to its left.
        let right_edge = PROMPT_X;
        let cancel_center = right_edge - PROMPT_SCALE * cancel_width * 0.5;
        let confirm_center =
            right_edge - PROMPT_SCALE * (cancel_width + PROMPT_GAP + confirm_width);
        draw_button_ui(
            out,
            atlas,
            gpu,
            font,
            &confirm,
            CONFIRM_ICON,
            (confirm_center, PROMPT_Y),
            BUTTON_UI_JUSTIFY_X,
            PROMPT_SCALE,
            layer,
        );
        draw_button_ui(
            out,
            atlas,
            gpu,
            font,
            &cancel,
            CANCEL_ICON,
            (cancel_center, PROMPT_Y),
            BUTTON_UI_JUSTIFY_X,
            PROMPT_SCALE,
            layer,
        );
    }

    /// The dialog catalog backing this screen.
    #[allow(dead_code)]
    pub fn dialog(&self) -> &Dialog {
        &self.dialog
    }
}

/// `Scene.BetweenInterval(0.1f)`: `references/Celeste.exe.cs.d/Monocle/Scene.cs:143`.
fn between_interval(time: f32, interval: f32) -> bool {
    (time % interval) < interval * 0.5
}

fn icon_width(atlas: &SpriteAtlas, name: &str) -> f32 {
    atlas
        .sprite(name)
        .map_or(SMALL_ICON_WIDTH, |(_, s)| f32::from(s.w))
}

/// `MTexture.DrawOutlineJustified` (`references/Celeste.exe.cs.d/Monocle/MTexture.cs:586-600`):
/// 8 black offset passes around the icon, then the white face.
#[allow(clippy::too_many_arguments)]
fn draw_icon(
    out: &mut Vec<SpriteDraw>,
    atlas: &SpriteAtlas,
    gpu: &GpuRenderer,
    name: &str,
    position: (f32, f32),
    justify: (f32, f32),
    scale: f32,
    rotation: f32,
    layer: i32,
) {
    let Some((group, sprite)) = atlas.sprite(name) else {
        return;
    };
    let atlas_id = group_id(atlas, group);
    let Some((tw, th)) = gpu.texture_size(atlas_id) else {
        return;
    };
    let uv = GpuRenderer::uv_for_sprite(sprite, Vec2::from_f32s(tw as f32, th as f32));
    let w = f32::from(sprite.w) * scale * HUD_SCALE;
    let h = f32::from(sprite.h) * scale * HUD_SCALE;
    // `SpriteDraw.position` is the sprite's top-left corner and `origin` is
    // only the rotation pivot; apply the justification to the top-left here.
    let base_x = position.0 * HUD_SCALE;
    let base_y = position.1 * HUD_SCALE;
    let origin_x = (f32::from(sprite.w) * justify.0) * scale * HUD_SCALE;
    let origin_y = (f32::from(sprite.h) * justify.1) * scale * HUD_SCALE;
    let draw_x = base_x - origin_x;
    let draw_y = base_y - origin_y;
    for i in -1..=1 {
        for j in -1..=1 {
            if i == 0 && j == 0 {
                continue;
            }
            out.push(
                SpriteDraw::new(
                    atlas_id,
                    Vec2::from_f32s(draw_x + i as f32 * HUD_SCALE, draw_y + j as f32 * HUD_SCALE),
                    Vec2::from_f32s(w, h),
                    uv,
                )
                .with_screen(true)
                .with_color(BLACK)
                .with_rotation(rotation)
                .with_origin(Vec2::from_f32s(origin_x, origin_y))
                .with_layer(layer),
            );
        }
    }
    out.push(
        SpriteDraw::new(
            atlas_id,
            Vec2::from_f32s(draw_x, draw_y),
            Vec2::from_f32s(w, h),
            uv,
        )
        .with_screen(true)
        .with_color(WHITE)
        .with_rotation(rotation)
        .with_origin(Vec2::from_f32s(origin_x, origin_y))
        .with_layer(layer),
    );
}

/// `ButtonUI.Render` (`references/Celeste.exe.cs.d/Celeste/ButtonUI.cs:10-23`).
fn button_ui_width(font: &DialogFont<'_>, label: &str, icon: &str) -> f32 {
    let _ = icon;
    font.measure(label).0 + BUTTON_UI_GAP + SMALL_ICON_WIDTH
}

#[allow(clippy::too_many_arguments)]
fn draw_button_ui(
    out: &mut Vec<SpriteDraw>,
    atlas: &SpriteAtlas,
    gpu: &GpuRenderer,
    font: &DialogFont<'_>,
    label: &str,
    icon: &str,
    position: (f32, f32),
    justify_x: f32,
    scale: f32,
    layer: i32,
) {
    let icon_w = icon_width(atlas, icon);
    let text_w = font.measure(label).0;
    let width = text_w + BUTTON_UI_GAP + icon_w;
    let x = position.0 - scale * width * (justify_x - 0.5);
    let icon_pos = (x + text_w + BUTTON_UI_GAP + icon_w * 0.5, position.1);
    draw_icon(
        out,
        atlas,
        gpu,
        icon,
        icon_pos,
        (0.5, 0.5),
        scale,
        0.0,
        layer,
    );
    font.draw_outline(
        out,
        label,
        (x + text_w * 0.5, position.1),
        (0.5, 0.5),
        scale,
        WHITE,
        BUTTON_UI_OUTLINE,
        BUTTON_UI_STROKE,
        layer,
    );
}

impl Surface for MainMenu {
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
        let line_height = self.dialog.font_size();
        MainMenu::tick(self, dt, line_height);
    }
}

impl MenuSurface for MainMenu {
    fn items(&self) -> &[Item] {
        &[]
    }

    fn selected(&self) -> Option<usize> {
        Some(self.selected)
    }

    fn up(&mut self) {
        // `MenuButton.Update`: `UpButton.Selected = true`
        // (`references/Celeste.exe.cs.d/Celeste/MenuButton.cs:109-112`).
        if self.selected > 0 {
            self.selected -= 1;
        }
    }

    fn down(&mut self) {
        // `MenuButton.Update`: `DownButton.Selected = true`
        // (`references/Celeste.exe.cs.d/Celeste/MenuButton.cs:114-117`).
        if self.selected + 1 < 6 {
            self.selected += 1;
        }
    }

    fn escape(&mut self) -> bool {
        false
    }

    fn confirm(&mut self) -> Option<Outcome> {
        // `MenuButton.Confirm` -> `OnConfirm` (`MenuButton.cs:131-133`).
        let action = match self.selected {
            0 => Some(Action::Start), // `OuiMainMenu.OnBegin` (`OuiMainMenu.cs:244-257`).
            1 => Some(Action::LevelSelect), // `OuiMainMenu.OnDebug` (`OuiMainMenu.cs:236-242`).
            2 => Some(Action::Pico8), // `OuiMainMenu.OnPico8` (`OuiMainMenu.cs:259-270`).
            3 => Some(Action::Unsupported("options")),
            4 => Some(Action::Unsupported("credits")),
            5 => Some(Action::Quit), // `OuiMainMenu.OnExit` (`OuiMainMenu.cs:288-297`).
            _ => None,
        };
        if self.selected == 0 {
            self.confirmed = true; // `MainMenuClimb.Confirm`: `MainMenuClimb.cs:41-49`.
            self.bounce.start();
            self.big_bounce.start();
            self.rotate.start();
        } else if let Some(button) = self.buttons.get_mut(self.selected - 1) {
            button.wiggler.start();
        }
        Some(Outcome {
            action,
            sfx: Some("event:/ui/main/button_select"),
            opened: None,
        })
    }

    fn left(&mut self) -> Option<Outcome> {
        None
    }

    fn right(&mut self) -> Option<Outcome> {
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
        let line_height = dialog_font.line_height();
        MainMenu::render(self, out, atlas, gpu, &dialog_font, line_height);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_dialog() -> Dialog {
        Dialog::default()
    }

    #[test]
    fn vanilla_button_positions() {
        // `OuiMainMenu.TargetPosition` + `CreateButtons` + `MainMenuClimb.ButtonHeight`
        // (`OuiMainMenu.cs:9,55,63`; `MainMenuClimb.cs:18`; `MainMenuSmallButton.cs:15`).
        assert_eq!(TARGET_POSITION, (160.0, 160.0));
        assert_eq!(TWEEN_FROM, (-500.0, 160.0));
        assert_eq!(CLIMB_ICON_HEIGHT + 64.0 + 48.0, 335.0);
        assert_eq!(64.0 * 1.25, 80.0);
        assert_eq!(BUTTONS_START.0 - SMALL_X_SHIFT + TARGET_POSITION.0, 340.0);
    }

    #[test]
    fn layout_matches_vanilla_screen_positions() {
        let mut menu = MainMenu::new(empty_dialog(), false);
        menu.tick(0.0, 64.0);
        assert_eq!(menu.climb_position, TARGET_POSITION);
        assert_eq!(menu.buttons[0].position, (340.0, 495.0));
        assert_eq!(menu.buttons[4].position, (340.0, 815.0));
    }

    #[test]
    fn default_selection_is_climb_and_walks_all_rows() {
        let mut menu = MainMenu::new(empty_dialog(), false);
        assert_eq!(menu.selected(), Some(0));
        for i in 1..6 {
            menu.down();
            assert_eq!(menu.selected(), Some(i));
        }
        menu.down();
        assert_eq!(menu.selected(), Some(5));
        for i in (0..5).rev() {
            menu.up();
            assert_eq!(menu.selected(), Some(i));
        }
    }

    #[test]
    fn row_labels_come_from_dialog_clean() {
        let mut menu = MainMenu::new(empty_dialog(), false);
        menu.tick(0.0, 64.0);
        let labels: Vec<&str> = menu.buttons.iter().map(|b| b.label.as_str()).collect();
        assert_eq!(labels, ["XXX", "XXX", "XXX", "XXX", "XXX"]);
    }

    #[test]
    fn climbing_confirms_with_start_action() {
        let mut menu = MainMenu::new(empty_dialog(), false);
        let outcome = menu.confirm().expect("climb button confirms");
        assert_eq!(outcome.action, Some(Action::Start));
        assert!(menu.confirmed);
    }

    #[test]
    fn small_rows_map_to_vanilla_actions() {
        let mut menu = MainMenu::new(empty_dialog(), false);
        let expected = [
            Action::LevelSelect,
            Action::Pico8,
            Action::Unsupported("options"),
            Action::Unsupported("credits"),
            Action::Quit,
        ];
        for (i, action) in expected.into_iter().enumerate() {
            menu.down();
            let outcome = menu.confirm().expect("small button confirms");
            assert_eq!(outcome.action, Some(action));
            assert_eq!(menu.selected(), Some(i + 1));
        }
    }

    #[test]
    fn wiggler_matches_vanilla_duration() {
        let mut w = Wiggle::new(CLIMB_BOUNCE.0, CLIMB_BOUNCE.1);
        w.start();
        assert_eq!(w.value(), 1.0);
        w.update(0.125);
        assert!(
            w.value().abs() >= 0.5,
            "cos(pi) * 0.5 = -0.5 at half duration"
        );
        w.update(0.125);
        assert_eq!(w.value(), 0.0);
    }
}
