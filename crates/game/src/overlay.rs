//! `~` debug overlay, interactive debug console, and vanilla `TextMenu` presentation.
//!
//! Toggling lives in the host (`crate::app` sets [`GameService::debug_open`]); the draws
//! are produced here and appended to the batch at [`Layer::Ui`], i.e. above every other
//! layer, so nothing in the scene can cover them.
//!
//! The debug readout and console use two sprites already in the gameplay atlas, so they
//! need no new asset and no font pipeline:
//! - `util\pixel` -- a 3x3 opaque white block, used for every solid fill and for the
//!   one-pixel edges of a hollow box.
//! - `pico8\font` -- a 30x2 sheet of 4x5 glyph cells with a fixed 4px advance and the
//!   lowercase charset `abcdefghijklmnopqrstuvwxyz0123456789~!@#4%^&*()_+-=?:.`.
//!
//! The console is drawn as a pinned base-pixel input bar (vanilla `Celeste.Commands`).
//!
//! The menu, by contrast, is drawn through [`VanillaFont`] using vanilla `TextMenu`
//! layout, colours, outlines and wiggles:
//! `references/Celeste.exe.cs.d/Celeste/TextMenu.cs:142-151,175-189,299-335,574-587,
//! 645-659,729-735,741,852-898,999-1020,1025-1060`.
//! Everything in the menu is authored in vanilla's 1920x1080 HUD space
//! (`references/Celeste.exe.cs.d/Celeste/TextMenu.cs:741`,
//! `references/Celeste.exe.cs.d/Celeste/HudRenderer.cs:17`); [`VanillaFont`] converts to
//! the engine's 320x180 base screen space with `HUD_SCALE = 1/6`.

use crate::console::{ConsoleSpan, ConsoleStyle};
use crate::player::PlayerPhase;

/// An atlas texture id paired with the UV rectangle of a sprite on that page.
type AtlasUv = (u32, ((f32, f32), (f32, f32)));
use crate::ui::textmenu::{self, Kind};
use crate::ui::vanilla_font::VanillaFont;
use releste_math::{Fx, Vec2};
use releste_render::{Camera, GpuRenderer, Layer, Sprite, SpriteDraw};

use crate::service::GameService;
use crate::sprites::group_id;

/// Opaque white block used for solid fills and for box edges.
const PIXEL_SPRITE: &str = "util\\pixel";
/// Debug font sheet (30 columns x 2 rows of 4x5 cells, lowercase only).
const FONT_SPRITE: &str = "pico8\\font";
/// Width of one glyph cell, in base pixels.
const GLYPH_W: f32 = 4.0;
/// Height of one glyph cell, in base pixels.
const GLYPH_H: f32 = 5.0;
/// Glyphs per font-sheet row.
const GLYPH_COLS: usize = 30;
/// Vertical pitch between font-sheet rows: a 5px cell plus a 1px blank separator.
const ROW_PITCH: f32 = 6.0;
/// Advance per character: vanilla's `print` advances a flat 4px with no kerning.
const ADVANCE: f32 = 4.0;
/// Line advance: one glyph cell plus a blank row.
const LINE_H: f32 = 6.0;
/// Padding around the text panel, in base pixels.
const PAD: f32 = 3.0;
/// Glyph order of the font sheet, cell by cell (the pico8 charset).
const FONT_MAP: &str = "abcdefghijklmnopqrstuvwxyz0123456789~!@#4%^&*()_+-=?:.";

/// Translucent black panel background (premultiplied: rgb stays 0).
const PANEL: [f32; 4] = [0.0, 0.0, 0.0, 0.8];
/// Text and hitbox colors.
const TEXT: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
/// A solid, collidable hitbox (vanilla draws those red).
const HITBOX: [f32; 4] = [1.0, 0.0, 0.0, 1.0];
/// Dimmed prompt color.
const PROMPT: [f32; 4] = [0.55, 0.55, 0.55, 1.0];
/// Command-word color.
const COMMAND: [f32; 4] = [0.45, 0.85, 1.0, 1.0];
/// Tab-completion candidate color.
const COMPLETION: [f32; 4] = [1.0, 0.85, 0.4, 1.0];
/// Divider between the scrollback and the pinned input bar.
const BAR_LINE: [f32; 4] = [0.25, 0.25, 0.25, 1.0];
/// Rows the console region holds: the pinned input bar plus the scrollback above it.
const CONSOLE_ROWS: usize = 7;

/// Vanilla `HudRenderer.BackgroundFade` darkening factor:
/// `references/Celeste.exe.cs.d/Celeste/HudRenderer.cs:17` `Color.Black * BackgroundFade * 0.7f`,
/// approached at `8f * Engine.RawDeltaTime` toward `Paused ? 1f : 0f`
/// (`references/Celeste.exe.cs.d/Celeste/Level.cs:1896`).
const PAUSE_DIM: [f32; 4] = [0.0, 0.0, 0.0, 0.7];
/// Vanilla `TextMenu.ItemSpacing = 4f` (`references/Celeste.exe.cs.d/Celeste/TextMenu.cs:649`).
const ITEM_SPACING: f32 = 4.0;
/// Vanilla `TextMenu` vertical justification (`references/Celeste.exe.cs.d/Celeste/TextMenu.cs:741`).
const JUSTIFY_Y: f32 = 0.5;
/// Vanilla `TextMenu.ScrollableMinSize => Engine.Height - 300`
/// (`references/Celeste.exe.cs.d/Celeste/TextMenu.cs:697`).
const SCROLLABLE_MIN_SIZE: f32 = 1080.0 - 300.0;
/// Vanilla scroll clamp margin: `Engine.Height - 150` (top) and `150f` (bottom)
/// (`references/Celeste.exe.cs.d/Celeste/TextMenu.cs:729-735`).
const SCROLL_MARGIN: f32 = 150.0;
/// Vanilla `TextMenu` highlight flash interval (`references/Celeste.exe.cs.d/Celeste/TextMenu.cs:1001`).
const FLASH_INTERVAL: f32 = 0.1;

/// Append this frame's overlay draws (hitbox + readout) to `out`.
///
/// `alpha` interpolates the player position the same way the sprite does, so the box
/// tracks the drawn body instead of lagging a tick behind it. `font` is the loaded
/// runtime `.font` atlas used to render the vanilla `TextMenu` when `menu` is present.
#[allow(clippy::too_many_arguments)]
pub(crate) fn push_overlay(
    out: &mut Vec<SpriteDraw>,
    service: &GameService,
    gpu: &GpuRenderer,
    camera: &Camera,
    alpha: f32,
    console: &crate::console::Console,
    menu: Option<&dyn crate::ui::MenuSurface>,
    font: Option<&VanillaFont>,
) {
    // The menu is a HUD pass, independent of the debug sprites: it still draws if
    // `util\pixel` or `pico8\font` are absent from the atlas.
    if let Some(menu) = menu {
        let dim = service
            .session
            .atlas
            .sprite(PIXEL_SPRITE)
            .map(|(group, sprite)| {
                let atlas = group_id(&service.session.atlas, group);
                let size = gpu
                    .texture_size(atlas)
                    .map_or(Vec2::ZERO, |(w, h)| Vec2::from_f32s(w as f32, h as f32));
                (atlas, GpuRenderer::uv_for_sprite(sprite, size))
            });
        push_menu(out, camera, menu, font, dim);
    }

    let Some((pixel_group, pixel_sprite)) = service.session.atlas.sprite(PIXEL_SPRITE) else {
        return;
    };
    let pixel_atlas = group_id(&service.session.atlas, pixel_group);
    let Some((pw, ph)) = gpu.texture_size(pixel_atlas) else {
        return;
    };
    let pixel_uv = GpuRenderer::uv_for_sprite(pixel_sprite, Vec2::from_f32s(pw as f32, ph as f32));
    let zoom = camera.zoom;

    // Player hitbox: the interpolated position, plus the ducking box's top-left offset.
    let a = Fx::from_f32(alpha.clamp(0.0, 1.0));
    let pos = service.player.prev_pos + (service.player.pos - service.player.prev_pos) * a;
    let (w, h, y_off) = service.player.box_dims();
    let world = Vec2::from_f32s(pos.x.to_f32(), pos.y.to_f32() + y_off as f32);
    // `hollow_box` takes base-screen pixels, while the hitbox is a world rectangle (vanilla
    // strokes it inside the camera matrix), so project it first.
    let top_left = camera.world_to_screen(world);
    hollow_box(
        out,
        camera,
        pixel_atlas,
        pixel_uv,
        zoom,
        top_left,
        w as f32,
        h as f32,
        HITBOX,
    );

    // Text readout at the top-left corner. The interactive console takes the
    // bottom strip, so the player state stays visible above it.
    let Some((font_group, font_sprite)) = service.session.atlas.sprite(FONT_SPRITE) else {
        return;
    };
    let font_atlas = group_id(&service.session.atlas, font_group);
    let Some((fw, fh)) = gpu.texture_size(font_atlas) else {
        return;
    };
    let tex = Vec2::from_f32s(fw as f32, fh as f32);
    let lines = readout_lines(service);
    let widest = lines.iter().map(|l| l.chars().count()).max().unwrap_or(0) as f32;
    let panel_w = PAD * 2.0 + widest * ADVANCE;
    let panel_h = PAD * 2.0 + lines.len() as f32 * LINE_H;
    screen_quad(
        out,
        camera,
        pixel_atlas,
        pixel_uv,
        zoom,
        0.0,
        0.0,
        panel_w,
        panel_h,
        PANEL,
    );
    for (row, line) in lines.iter().enumerate() {
        let y = PAD + row as f32 * LINE_H;
        for (col, ch) in line.chars().enumerate() {
            let Some(cell) = glyph_cell(ch) else {
                continue;
            };
            let uv = glyph_uv(font_sprite, cell, tex);
            let x = PAD + col as f32 * ADVANCE;
            screen_quad(
                out, camera, font_atlas, uv, zoom, x, y, GLYPH_W, GLYPH_H, TEXT,
            );
        }
    }

    // The interactive console is rendered in the same base-pixel coordinate system as
    // the readout, as a pinned input bar: the live prompt is always on the bottom row,
    // the scrollback scrolls above it, and a Tab-completion hint row sits between the
    // two when the registry leaves the command word ambiguous.
    if console.is_open() {
        let rows = console.render_rows();
        let completion = console.completion_candidates();
        let show_completion = completion.len() > 1;
        let completion_rows = usize::from(show_completion);
        let scrollback = rows.len().saturating_sub(1);
        let content_rows = scrollback.min(CONSOLE_ROWS - completion_rows);
        let panel_h = PAD * 2.0 + (content_rows + completion_rows) as f32 * LINE_H;
        let panel_y = 180.0 - panel_h;
        screen_quad(
            out,
            camera,
            pixel_atlas,
            pixel_uv,
            zoom,
            0.0,
            panel_y,
            320.0,
            panel_h,
            PANEL,
        );
        let row_y = panel_y + PAD;
        for (index, row) in rows
            .iter()
            .skip(scrollback - content_rows)
            .take(content_rows)
            .enumerate()
        {
            draw_styled_row(
                out,
                camera,
                font_atlas,
                font_sprite,
                tex,
                zoom,
                PAD,
                row_y + index as f32 * LINE_H,
                &row.spans,
            );
        }
        if show_completion {
            let hint = ConsoleSpan {
                text: fit_text(&completion.join("  "), 30),
                style: ConsoleStyle::Completion,
            };
            let index = content_rows;
            draw_styled_row(
                out,
                camera,
                font_atlas,
                font_sprite,
                tex,
                zoom,
                PAD,
                row_y + index as f32 * LINE_H,
                &[hint],
            );
        }
        // The input bar sits on the bottom row, separated from the scrollback by a rule.
        let bar_y = row_y + (content_rows + completion_rows) as f32 * LINE_H;
        screen_quad(
            out,
            camera,
            pixel_atlas,
            pixel_uv,
            zoom,
            PAD,
            bar_y,
            320.0 - PAD * 2.0,
            1.0,
            BAR_LINE,
        );
        if let Some(live) = rows.last() {
            draw_styled_row(
                out,
                camera,
                font_atlas,
                font_sprite,
                tex,
                zoom,
                PAD,
                bar_y + 1.0,
                &live.spans,
            );
            // The cursor is a block, like a terminal: it sits under the char the next
            // typed character would push right, and at the end of the line it follows the
            // last char. The prompt occupies the first span, so it is added to the column.
            let prompt_len = live
                .spans
                .first()
                .map(|span| span.text.chars().count())
                .unwrap_or(0);
            let cursor_x = PAD + (prompt_len + console.cursor()) as f32 * ADVANCE;
            screen_quad(
                out,
                camera,
                pixel_atlas,
                pixel_uv,
                zoom,
                cursor_x,
                bar_y + 1.0 + GLYPH_H,
                GLYPH_W,
                1.0,
                TEXT,
            );
        }
    }
}

/// Draw the menu in vanilla's `HudRenderer` 1920x1080 pass.
///
/// The dim backdrop matches `HudRenderer.RenderContent`
/// (`references/Celeste.exe.cs.d/Celeste/HudRenderer.cs:17-20`); the item layout,
/// colours, outlines and selection animation follow
/// `references/Celeste.exe.cs.d/Celeste/TextMenu.cs:142-151,175-189,299-335,574-587,
/// 729-735,852-898,999-1020,1025-1060`. Subpixel placement is intentional for HUD text
/// (`crates/render/src/batch.rs:305-310`).
fn push_menu(
    out: &mut Vec<SpriteDraw>,
    camera: &Camera,
    menu: &dyn crate::ui::MenuSurface,
    font: Option<&VanillaFont>,
    dim: Option<AtlasUv>,
) {
    let Some(font) = font else {
        return;
    };
    let layer = Layer::Ui.value();
    let alpha = 1.0f32;
    let stroke_color = textmenu::with_alpha(textmenu::BLACK, alpha * alpha * alpha);

    // `HudRenderer.RenderContent`: `Draw.Rect(-1f, -1f, 1922f, 1082f, Color.Black * BackgroundFade * 0.7f)`.
    // Base pixel units are 1/6 of vanilla HUD units (vanilla rect -> -1/6, -1/6, 1922/6, 1082/6).
    let hud_scale = crate::ui::textmenu::HUD_SCALE;
    // `util\pixel` is a 3x3 white pixel in the 4096x4096 Gameplay atlas (`Gameplay.atlas`).
    // Sample its interior with a UV inset so nearest-neighbour sampling cannot bleed in
    // neighbouring transparent texels at the quad edges.
    let (dim_atlas, dim_uv) = dim.unwrap_or_else(|| {
        const INSET: f32 = 1.5 / 4096.0;
        (0, ((INSET, INSET), (1.0 - INSET, 1.0 - INSET)))
    });
    // `SpriteDraw::with_color` documents premultiplied RGBA; XNA's `Color.Black * 0.7`
    // is straight alpha (0, 0, 0, 0.7), whose premultiplied form is identical.
    screen_quad(
        out,
        camera,
        dim_atlas,
        dim_uv,
        camera.zoom,
        -hud_scale,
        -hud_scale,
        1922.0 * hud_scale,
        1082.0 * hud_scale,
        PAUSE_DIM,
    );

    // `TextMenu.RecalculateSize`: compute column widths from every item (including hidden
    // ones, vanilla's `IncludeWidthInMeasurement`) and the height from visible ones
    // (`references/Celeste.exe.cs.d/Celeste/TextMenu.cs:852-865`).
    let mut left_width = 0.0f32;
    let mut right_width = 0.0f32;
    let mut height = 0.0f32;
    for item in menu.items() {
        if item.include_width_in_measurement {
            left_width = left_width.max(item_left_width(item, font));
            right_width = right_width.max(item_right_width(item, font));
        }
        if item.visible {
            height += item_height(item, font) + ITEM_SPACING;
        }
    }
    let width = left_width + right_width;
    let height = (height - ITEM_SPACING).max(0.0);

    // `TextMenu.ScrollTargetY` (`references/Celeste.exe.cs.d/Celeste/TextMenu.cs:729-735`), with
    // `AutoScroll` (`TextMenu.cs:1012-1020`): when the menu fits, Position.Y is pinned to 540.
    let mut center_y = 540.0f32;
    if height > SCROLLABLE_MIN_SIZE {
        let offset = get_y_offset_of(menu.items(), menu.selected(), font);
        let min = (1080.0 - SCROLL_MARGIN) - height * JUSTIFY_Y;
        let max = SCROLL_MARGIN + height * JUSTIFY_Y;
        center_y = (540.0 + height * JUSTIFY_Y - offset).clamp(min, max);
    }
    // `TextMenu.Render`: `Position - Justify * (Width, Height)` with
    // `Position = (Engine.Width, Engine.Height) / 2f` (960, 540) and `Justify = (0.5, 0.5)`
    // (`references/Celeste.exe.cs.d/Celeste/TextMenu.cs:742,1028`).
    let left_x = 960.0 - width * 0.5;
    let mut y = center_y - height * JUSTIFY_Y;

    // `TextMenu.Update` alternates HighlightColor between A and B every 0.1s raw
    // (`references/Celeste.exe.cs.d/Celeste/TextMenu.cs:999-1010`). The wiggler phase is
    // a deterministic raw-time clock available from the immutable menu surface.
    let highlight_time = menu
        .items()
        .get(menu.selected().unwrap_or(usize::MAX))
        .map_or(0.0, |item| item.select_wiggler.elapsed());
    let highlight = if (highlight_time / FLASH_INTERVAL).floor() % 2.0 == 0.0 {
        textmenu::HIGHLIGHT_A
    } else {
        textmenu::HIGHLIGHT_B
    };

    for (index, item) in menu.items().iter().enumerate() {
        if !item.visible {
            continue;
        }
        let item_h = item_height(item, font);
        let selected = menu.selected() == Some(index);
        // `item.Render(vector2 + (0, item.Height() * 0.5f + SelectWiggler.Value * 8f), ...)`
        // (`references/Celeste.exe.cs.d/Celeste/TextMenu.cs:1036-1040`).
        let item_y = y + item_h * 0.5 + item.select_wiggler.value() * 8.0;
        if !item.above_all {
            draw_item(
                out,
                font,
                item,
                item_y,
                left_x,
                width,
                selected,
                highlight,
                stroke_color,
                layer,
            );
        }
        y += item_h + ITEM_SPACING;
    }
    // `AboveAll` items render in a second pass (`TextMenu.cs:1043-1059`).
    y = center_y - height * JUSTIFY_Y;
    for item in menu.items().iter().filter(|i| i.visible) {
        let item_h = item_height(item, font);
        if item.above_all {
            draw_item(
                out,
                font,
                item,
                y + item_h * 0.5,
                left_x,
                width,
                false,
                highlight,
                stroke_color,
                layer,
            );
        }
        y += item_h + ITEM_SPACING;
    }
}

/// `TextMenu.RecalculateSize` column widths, using the real `ActiveFont.Measure`
/// (`references/Celeste.exe.cs.d/Celeste/TextMenu.cs:137-140,170-173,297-310,570-572`).
fn item_left_width(item: &textmenu::Item, font: &VanillaFont) -> f32 {
    match &item.kind {
        Kind::Header { text } => font.measure(text).0 * 2.0,
        Kind::SubHeader { text, .. } => font.measure(text).0 * 0.6,
        Kind::Button { text, .. } | Kind::SubMenu { text, .. } => font.measure(text).0,
        Kind::Option { text, .. } => font.measure(text).0 + 32.0,
    }
}

/// `TextMenu.Option.RightWidth`: widest value plus the 120px arrow gutter
/// (`references/Celeste.exe.cs.d/Celeste/TextMenu.cs:302-310`).
fn item_right_width(item: &textmenu::Item, font: &VanillaFont) -> f32 {
    match &item.kind {
        Kind::Option { values, .. } => {
            values
                .iter()
                .map(|v| font.measure(v).0)
                .fold(0.0f32, f32::max)
                + 120.0
        }
        _ => 0.0,
    }
}

/// `TextMenu.Item.Height` (`references/Celeste.exe.cs.d/Celeste/TextMenu.cs:142-145,
/// 175-178,312-315,573-575`).
fn item_height(item: &textmenu::Item, font: &VanillaFont) -> f32 {
    let line_height = font.line_height();
    match &item.kind {
        Kind::Header { .. } => line_height * 2.0,
        Kind::SubHeader { text, top_padding } => {
            let title = if text.is_empty() {
                0.0
            } else {
                line_height * 0.6
            };
            title + if *top_padding { 48.0 } else { 0.0 }
        }
        Kind::Button { .. } | Kind::Option { .. } | Kind::SubMenu { .. } => line_height,
    }
}

/// `TextMenu.GetYOffsetOf` (`references/Celeste.exe.cs.d/Celeste/TextMenu.cs:879-897`).
fn get_y_offset_of(items: &[textmenu::Item], selection: Option<usize>, font: &VanillaFont) -> f32 {
    let Some(target) = selection else {
        return 0.0;
    };
    let mut offset = 0.0f32;
    for (index, item) in items.iter().enumerate() {
        if item.visible {
            offset += item_height(item, font) + ITEM_SPACING;
        }
        if index == target {
            break;
        }
    }
    offset - item_height(&items[target], font) * 0.5 - ITEM_SPACING
}

/// Draw one `TextMenu.Item` at its centre line (`references/Celeste.exe.cs.d/Celeste/
/// TextMenu.cs:146-151,179-188,317-335,577-586`).
#[allow(clippy::too_many_arguments)]
fn draw_item(
    out: &mut Vec<SpriteDraw>,
    font: &VanillaFont,
    item: &textmenu::Item,
    item_y: f32,
    left_x: f32,
    width: f32,
    highlighted: bool,
    highlight: [f32; 4],
    stroke_color: [f32; 4],
    layer: i32,
) {
    let alpha = 1.0f32;
    match &item.kind {
        Kind::Header { text } => {
            // `DrawEdgeOutline(Title, position + (Width * 0.5f, 0f), (0.5, 0.5),
            // One * 2f, Color.Gray * alpha, 4f, Color.DarkSlateBlue * alpha, 2f, strokeColor)`.
            font.draw_edge_outline(
                out,
                text,
                (left_x + width * 0.5, item_y),
                (0.5, 0.5),
                2.0,
                textmenu::with_alpha(textmenu::GRAY, alpha),
                4.0,
                textmenu::with_alpha(textmenu::DARK_SLATE_BLUE, alpha),
                2.0,
                stroke_color,
                layer,
            );
        }
        Kind::SubHeader { text, top_padding } => {
            if text.is_empty() {
                return;
            }
            // `position + (Width * 0.5f, TopPadding ? 32 : 0)`, scale 0.6, Gray * alpha.
            let y = item_y + if *top_padding { 32.0 } else { 0.0 };
            font.draw_outline(
                out,
                text,
                (left_x + width * 0.5, y),
                (0.5, 0.5),
                0.6,
                textmenu::with_alpha(textmenu::GRAY, alpha),
                2.0,
                stroke_color,
                layer,
            );
        }
        Kind::Button { text, .. } | Kind::SubMenu { text, .. } => {
            let color = row_color(item, highlighted, highlight, alpha);
            // One-column `TextMenu` centres buttons (`TextMenu.cs:577-586`).
            font.draw_outline(
                out,
                text,
                (left_x + width * 0.5, item_y),
                (0.5, 0.5),
                1.0,
                color,
                2.0,
                stroke_color,
                layer,
            );
        }
        Kind::Option {
            text,
            values,
            index,
            ..
        } => {
            let color = row_color(item, highlighted, highlight, alpha);
            // Left-justified label, vertically centred (`TextMenu.cs:322`).
            font.draw_outline(
                out,
                text,
                (left_x, item_y),
                (0.0, 0.5),
                1.0,
                color,
                2.0,
                stroke_color,
                layer,
            );
            if values.is_empty() {
                return;
            }
            let index = (*index).min(values.len() - 1);
            let right = item_right_width(item, font);
            let wiggle = item.value_wiggler.value();
            // Value: `position + (Width - RightWidth() * 0.5f + lastDir * ValueWiggler.Value * 8f, 0)`,
            // scale 0.8, centred (`TextMenu.cs:326`).
            font.draw_outline(
                out,
                &values[index],
                (
                    left_x + width - right * 0.5 + item.last_dir as f32 * wiggle * 8.0,
                    item_y,
                ),
                (0.5, 0.5),
                0.8,
                color,
                2.0,
                stroke_color,
                layer,
            );
            // Arrow sine wobble (`TextMenu.cs:327`): `highlighted ? Sin(sine * 4f) * 4f : 0f`.
            let sine_wobble = if highlighted {
                (item.sine * 4.0).sin() * 4.0
            } else {
                0.0
            };
            let can_left = index > 0;
            let left_color = if can_left {
                color
            } else {
                textmenu::with_alpha(textmenu::DARK_SLATE_GRAY, alpha)
            };
            let arrow_left_x = left_x + width - right
                + 40.0
                + if item.last_dir < 0 {
                    -wiggle * 8.0
                } else {
                    0.0
                }
                - if can_left { sine_wobble } else { 0.0 };
            font.draw_outline(
                out,
                "<",
                (arrow_left_x, item_y),
                (0.5, 0.5),
                1.0,
                left_color,
                2.0,
                stroke_color,
                layer,
            );
            let can_right = index + 1 < values.len();
            let right_color = if can_right {
                color
            } else {
                textmenu::with_alpha(textmenu::DARK_SLATE_GRAY, alpha)
            };
            let arrow_right_x = left_x + width - 40.0
                + if item.last_dir > 0 { wiggle * 8.0 } else { 0.0 }
                + if can_right { sine_wobble } else { 0.0 };
            font.draw_outline(
                out,
                ">",
                (arrow_right_x, item_y),
                (0.5, 0.5),
                1.0,
                right_color,
                2.0,
                stroke_color,
                layer,
            );
        }
    }
}

/// `Disabled ? Color.DarkSlateGray : ((highlighted ? HighlightColor : Color.White) * alpha)`
/// (`references/Celeste.exe.cs.d/Celeste/TextMenu.cs:319,583`).
fn row_color(
    item: &textmenu::Item,
    highlighted: bool,
    highlight: [f32; 4],
    alpha: f32,
) -> [f32; 4] {
    if item.disabled {
        textmenu::with_alpha(textmenu::DARK_SLATE_GRAY, alpha)
    } else {
        textmenu::with_alpha(
            if highlighted {
                highlight
            } else {
                textmenu::WHITE
            },
            alpha,
        )
    }
}

/// The overlay's text lines: room, position, velocity, and player state.
fn readout_lines(service: &GameService) -> Vec<String> {
    let p = &service.player;
    let (pos_x, pos_y) = p.pos.to_f32s();
    let (vel_x, vel_y) = p.vel.to_f32s();
    vec![
        format!("room {}", service.room_name()),
        format!("pos {pos_x:.1},{pos_y:.1}"),
        format!("vel {vel_x:.1},{vel_y:.1}"),
        format!("anim {}", p.anim_id),
        format!(
            "dash {}/{} ground {} duck {}",
            p.dashes, p.max_dashes, p.on_ground, p.ducking
        ),
        format!("stamina {:.0}", p.stamina.to_f32()),
        format!(
            "phase {}",
            match p.phase() {
                PlayerPhase::Alive => "alive",
                PlayerPhase::Dying => "dying",
                PlayerPhase::Respawning => "respawning",
            }
        ),
    ]
}

/// Cell index of `ch` in the font sheet; unknown characters (including space) draw nothing.
///
/// The sheet is lowercase-only, so uppercase input folds down first -- the same way the
/// glyph map is consulted in the Pico-8 renderer.
fn glyph_cell(ch: char) -> Option<usize> {
    let lower = ch.to_ascii_lowercase();
    FONT_MAP.chars().position(|c| c == lower)
}

/// UV rectangle of one 4x5 glyph cell inside the font sheet.
fn glyph_uv(font: &Sprite, cell: usize, tex: Vec2) -> ((f32, f32), (f32, f32)) {
    let col = cell % GLYPH_COLS;
    let row = cell / GLYPH_COLS;
    let x = f32::from(font.x) + col as f32 * GLYPH_W;
    let y = f32::from(font.y) + row as f32 * ROW_PITCH;
    (
        (x / tex.x.to_f32(), y / tex.y.to_f32()),
        (
            (x + GLYPH_W) / tex.x.to_f32(),
            (y + GLYPH_H) / tex.y.to_f32(),
        ),
    )
}

/// Map a console style to its overlay color.
fn console_color(style: ConsoleStyle) -> [f32; 4] {
    match style {
        ConsoleStyle::Prompt => PROMPT,
        ConsoleStyle::Command => COMMAND,
        ConsoleStyle::Argument | ConsoleStyle::Output => TEXT,
        ConsoleStyle::Completion => COMPLETION,
    }
}

/// Draw one styled console row, advancing a flat 4px per glyph like vanilla's print.
#[allow(clippy::too_many_arguments)]
fn draw_styled_row(
    out: &mut Vec<SpriteDraw>,
    camera: &Camera,
    font_atlas: u32,
    font_sprite: &Sprite,
    tex: Vec2,
    zoom: Fx,
    x: f32,
    y: f32,
    spans: &[ConsoleSpan],
) {
    let mut x = x;
    for span in spans {
        let color = console_color(span.style);
        for ch in span.text.chars() {
            let Some(cell) = glyph_cell(ch) else {
                continue;
            };
            let uv = glyph_uv(font_sprite, cell, tex);
            screen_quad(
                out, camera, font_atlas, uv, zoom, x, y, GLYPH_W, GLYPH_H, color,
            );
            x += ADVANCE;
        }
    }
}

/// Fit text into at most max glyph columns, marking a cut with a trailing ellipsis.
fn fit_text(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let keep = max.saturating_sub(2);
    let head: String = text.chars().take(keep).collect();
    format!("{head}..")
}

/// Push a one-pixel hollow box around `rect` (vanilla `Draw.HollowRect`): four edges, and
/// the far edges are inset by one pixel so they stay inside the rectangle.
#[allow(clippy::too_many_arguments)]
fn hollow_box(
    out: &mut Vec<SpriteDraw>,
    camera: &Camera,
    atlas: u32,
    uv: ((f32, f32), (f32, f32)),
    zoom: Fx,
    rect: Vec2,
    w: f32,
    h: f32,
    color: [f32; 4],
) {
    // Vanilla truncates the box to whole pixels before stroking it.
    let x = rect.x.to_f32().floor();
    let y = rect.y.to_f32().floor();
    let w = w.max(2.0);
    let h = h.max(2.0);
    screen_quad(out, camera, atlas, uv, zoom, x, y, w, 1.0, color);
    screen_quad(out, camera, atlas, uv, zoom, x, y + h - 1.0, w, 1.0, color);
    screen_quad(out, camera, atlas, uv, zoom, x, y, 1.0, h, color);
    screen_quad(out, camera, atlas, uv, zoom, x + w - 1.0, y, 1.0, h, color);
}

/// Push one quad given in base screen pixels.
#[allow(clippy::too_many_arguments)]
fn screen_quad(
    out: &mut Vec<SpriteDraw>,
    _camera: &Camera,
    atlas: u32,
    uv: ((f32, f32), (f32, f32)),
    _zoom: Fx,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: [f32; 4],
) -> usize {
    // `SpriteDraw::with_screen(true)` consumes base screen pixels directly
    // (`crates/render/src/batch.rs:309-326`); converting through `screen_to_world` here
    // would subtract the camera position a second time and push the overlay off-screen.
    out.push(
        SpriteDraw::new(atlas, Vec2::from_f32s(x, y), Vec2::from_f32s(w, h), uv)
            .with_screen(true)
            .with_layer(Layer::Ui.value())
            .with_color(color),
    );
    out.len() - 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_glyph_sheet_covers_lowercase_digits_and_punctuation() {
        assert_eq!(glyph_cell('a'), Some(0));
        assert_eq!(glyph_cell('z'), Some(25));
        assert_eq!(glyph_cell('0'), Some(26));
        assert_eq!(glyph_cell('9'), Some(35));
        assert_eq!(glyph_cell('.'), Some(53));
        // Uppercase folds down; space and anything unknown draw nothing.
        assert_eq!(glyph_cell('A'), Some(0));
        assert_eq!(glyph_cell(' '), None);
        assert_eq!(glyph_cell('\t'), None);
    }

    #[test]
    fn the_font_map_is_exactly_the_54_glyphs_the_sheet_holds() {
        assert_eq!(FONT_MAP.chars().count(), 54);
        // Every mapped glyph has its own cell, and no cell is skipped.
        let first: Vec<usize> = FONT_MAP.chars().filter_map(glyph_cell).collect();
        let last = *first.last().expect("glyphs");
        assert_eq!(last, 53);
        // 30 cells per row: the last glyph of row 0 is `9`, the first of row 1 is `~`.
        assert_eq!(glyph_cell('9'), Some(35));
        assert_eq!(glyph_cell('~'), Some(36));
    }

    #[test]
    fn glyph_uvs_step_four_pixels_per_column_and_six_per_row() {
        let font = Sprite {
            name: "pico8\\font".to_string(),
            x: 1168,
            y: 288,
            w: 119,
            h: 11,
            origin_x: 0,
            origin_y: 0,
            frame_w: 120,
            frame_h: 12,
            source: None,
        };
        let tex = Vec2::from_f32s(4096.0, 4096.0);
        let first = glyph_uv(&font, 0, tex);
        assert_eq!(first.0, (1168.0 / 4096.0, 288.0 / 4096.0));
        assert_eq!(first.1, ((1168.0 + 4.0) / 4096.0, (288.0 + 5.0) / 4096.0));
        // Second column.
        let second = glyph_uv(&font, 1, tex);
        assert_eq!(second.0, (1172.0 / 4096.0, 288.0 / 4096.0));
        // First cell of the second band: 5px cell + a 1px blank separator row.
        let wrapped = glyph_uv(&font, 30, tex);
        assert_eq!(wrapped.0, (1168.0 / 4096.0, 294.0 / 4096.0));
    }

    #[test]
    fn a_screen_quad_lands_on_the_base_pixel_it_was_asked_for() {
        // `SpriteDraw::with_screen(true)` takes base screen pixels directly, so the camera
        // must not move the quad even when it is far from the origin.
        let camera = Camera::at(Vec2::from_f32s(123.5, 45.25));
        let mut out = Vec::new();
        screen_quad(
            &mut out,
            &camera,
            7,
            ((0.0, 0.0), (1.0, 1.0)),
            camera.zoom,
            12.0,
            34.0,
            8.0,
            11.0,
            TEXT,
        );
        assert_eq!(out.len(), 1);
        let draw = out[0];
        assert_eq!(draw.atlas, 7);
        assert_eq!(draw.layer, Layer::Ui.value());
        assert!(draw.screen);
        assert_eq!(draw.position.to_f32s(), (12.0, 34.0));
        assert_eq!(draw.size.to_f32s(), (8.0, 11.0));
    }

    #[test]
    fn a_hollow_box_draws_four_edges_inside_the_rectangle() {
        let camera = Camera::at(Vec2::ZERO);
        let mut out = Vec::new();
        hollow_box(
            &mut out,
            &camera,
            1,
            ((0.0, 0.0), (1.0, 1.0)),
            camera.zoom,
            Vec2::from_f32s(10.0, 20.0),
            8.0,
            11.0,
            HITBOX,
        );
        assert_eq!(out.len(), 4);
        let quad = |d: &SpriteDraw| {
            (
                d.position.to_f32s().0,
                d.position.to_f32s().1,
                d.size.to_f32s().0,
                d.size.to_f32s().1,
            )
        };
        // Top edge, bottom edge (inset by one), left edge, right edge (inset by one).
        assert_eq!(quad(&out[0]), (10.0, 20.0, 8.0, 1.0));
        assert_eq!(quad(&out[1]), (10.0, 30.0, 8.0, 1.0));
        assert_eq!(quad(&out[2]), (10.0, 20.0, 1.0, 11.0));
        assert_eq!(quad(&out[3]), (17.0, 20.0, 1.0, 11.0));
    }
}
