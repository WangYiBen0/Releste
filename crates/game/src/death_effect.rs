//! Vanilla `DeathEffect` (the radial hair "fireworks" shown on death).
//!
//! Every formula and constant below comes from
//! `references/Celeste.exe.cs.d/Celeste/DeathEffect.cs`, driven by
//! `references/Celeste.exe.cs.d/Celeste/PlayerDeadBody.cs` and
//! `references/Celeste.exe.cs.d/Celeste/Player.cs`.
//!
//! The effect draws eight `characters/player/hair00` pieces with a 4-direction
//! black outline around their centre. Both the outline and the coloured pass share
//! one radius, angle and scale, and alternate between the hair colour and white
//! every 0.1 of the effect (`floor(ease * 10) % 2`).

use releste_math::{Fx, Vec2};
use releste_render::{GpuRenderer, SpriteDraw};
use tracing::warn;

use crate::session::Session;
use crate::sprites;

/// `public float Duration = 0.834f;`
/// (references/Celeste.exe.cs.d/Celeste/DeathEffect.cs:15 `public float Duration = 0.834f;`)
pub(crate) const DURATION: Fx = Fx::from_ratio(417, 500);

/// Number of radial pieces in each pass
/// (references/Celeste.exe.cs.d/Celeste/DeathEffect.cs:57 `for (int i = 0; i < 8; i++)`).
const COUNT: usize = 8;

/// `Ease.CubeOut(ease) * 24f`
/// (references/Celeste.exe.cs.d/Celeste/DeathEffect.cs:59 `Ease.CubeOut(ease) * 24f`).
const RADIUS_PX: Fx = Fx::from_int(24);

/// The 4 outline offsets `(-1,0), (1,0), (0,-1), (0,1)`
/// (references/Celeste.exe.cs.d/Celeste/DeathEffect.cs:60-63 `new Vector2(-1f, 0f)`).
const OUTLINE_OFFSETS: [(Fx, Fx); 4] = [
    (Fx::from_int(-1), Fx::zero()),
    (Fx::from_int(1), Fx::zero()),
    (Fx::zero(), Fx::from_int(-1)),
    (Fx::zero(), Fx::from_int(1)),
];

/// `Color.Black` outline
/// (references/Celeste.exe.cs.d/Celeste/DeathEffect.cs:60 `Color.Black`).
const BLACK: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
/// `Color.White` flash
/// (references/Celeste.exe.cs.d/Celeste/DeathEffect.cs:54 `Color.White`).
const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];

/// `pi / 2` in Q16.16 (`references/Celeste.exe.cs.d/Monocle/Calc.cs:854-857`
/// `AngleToVector` takes an angle in radians, one full turn being `2*pi`).
const QUARTER_TURN: Fx = Fx::from_bits(102_944);
/// `pi / 4` in Q16.16, one eighth of a full turn.
const EIGHTH_TURN: Fx = Fx::from_bits(51_472);

/// `Ease.CubeOut(t) = Invert(CubeIn) = 1 - (1 - t)^3`
/// (references/Celeste.exe.cs.d/Monocle/Ease.cs:23 `public static readonly Easer CubeIn = (float t) => t * t * t;`,
/// references/Celeste.exe.cs.d/Monocle/Ease.cs:25 `public static readonly Easer CubeOut = Invert(CubeIn);`).
fn cube_out(t: Fx) -> Fx {
    let inv = Fx::one() - t;
    Fx::one() - inv * inv * inv
}

/// `Calc.AngleToVector(angle, length)`
/// (references/Celeste.exe.cs.d/Monocle/Calc.cs:854-857 `(float)Math.Cos(angleRadians) * length`)
/// via `Fx::sin`.
fn angle_to_vector(angle: Fx, length: Fx) -> Vec2 {
    // `(pi/2 - angle).sin() = cos(angle)`, `(angle).sin() = sin(angle)`.
    Vec2::new((QUARTER_TURN - angle).sin() * length, angle.sin() * length)
}

/// Piece scale for one `ease` value.
/// `float num = ((ease < 0.5f) ? (0.5f + ease) : Ease.CubeOut(1f - (ease - 0.5f) * 2f));`
/// (references/Celeste.exe.cs.d/Celeste/DeathEffect.cs:56 `0.5f + ease`).
pub(crate) fn piece_scale(ease: Fx) -> Fx {
    let e = ease.clamp(Fx::zero(), Fx::one());
    if e < Fx::from_ratio(1, 2) {
        Fx::from_ratio(1, 2) + e
    } else {
        cube_out(Fx::one() - (e - Fx::from_ratio(1, 2)) * Fx::from_int(2))
    }
}

/// Colour of the main pass:
/// `Math.Floor(ease * 10f) % 2.0 == 0.0 ? color : Color.White`
/// (references/Celeste.exe.cs.d/Celeste/DeathEffect.cs:54 `Math.Floor(ease * 10f) % 2.0 == 0.0`).
pub(crate) fn pass_color(ease: Fx, hair_color: [f32; 4]) -> [f32; 4] {
    let e = ease.clamp(Fx::zero(), Fx::one());
    if (e * Fx::from_int(10)).floor().rem_euclid(2) == 0 {
        hair_color
    } else {
        WHITE
    }
}

/// Position of piece `i` in Q16.16:
/// `Calc.AngleToVector(((float)i / 8f + ease * 0.25f) * (Math.PI * 2f), Ease.CubeOut(ease) * 24f)`
/// (references/Celeste.exe.cs.d/Celeste/DeathEffect.cs:59 `ease * 0.25f`).
pub(crate) fn piece_offset(i: usize, ease: Fx) -> Vec2 {
    let e = ease.clamp(Fx::zero(), Fx::one());
    // (i / 8 + ease / 4) * 2*pi = i * (pi/4) + ease * (pi/2)
    let angle = Fx::from_int(i as i32) * EIGHTH_TURN + e * QUARTER_TURN;
    angle_to_vector(angle, cube_out(e) * RADIUS_PX)
}

/// Append the draws of `DeathEffect.Draw(position, color, ease)`
/// (references/Celeste.exe.cs.d/Celeste/DeathEffect.cs:52 `public static void Draw`)
/// at `layer`. `position` is the effect centre (`Entity.Position + Position` in
/// `DeathEffect.Render`, references/Celeste.exe.cs.d/Celeste/DeathEffect.cs:49
/// `Draw(Entity.Position + Position, Color, Percent);`; called with
/// `Center + deadOffset` in `Player.Render`,
/// references/Celeste.exe.cs.d/Celeste/Player.cs:1370 `DeathEffect.Draw(Center + deadOffset, Hair.Color, introEase);`
/// and `Center - Position` in `PlayerDeadBody.DeathRoutine`,
/// references/Celeste.exe.cs.d/Celeste/PlayerDeadBody.cs:102 `new DeathEffect(initialHairColor, Center - Position);`).
pub(crate) fn push_draws(
    out: &mut Vec<SpriteDraw>,
    session: &Session,
    gpu: &GpuRenderer,
    position: Vec2,
    hair_color: [f32; 4],
    ease: Fx,
    layer: i32,
) {
    let e = ease.clamp(Fx::zero(), Fx::one());
    let scale = piece_scale(e);
    let color = pass_color(e, hair_color);
    let Some((group, sprite)) = session.atlas.sprite(sprites::PLAYER_HAIR_SPRITE) else {
        if session.warn_once("death-effect:hair00") {
            warn!(
                texture = %sprites::PLAYER_HAIR_SPRITE,
                "death effect sprite not found in atlas; skipping it"
            );
        }
        return;
    };
    let atlas_id = sprites::group_id(&session.atlas, group);
    let Some((tw, th)) = gpu.texture_size(atlas_id) else {
        return;
    };
    let uv = GpuRenderer::uv_for_sprite(sprite, Vec2::from_f32s(tw as f32, th as f32));
    // `MTexture.DrawCentered` uses `origin = Center - DrawOffset`
    // (references/Celeste.exe.cs.d/Monocle/MTexture.cs:231-234 `DrawCentered`),
    // where `Center = (W,H)/2`
    // (references/Celeste.exe.cs.d/Monocle/MTexture.cs:93 `new Vector2(Width, Height) * 0.5f`)
    // is the **logical frame** centre (10x10 for hair00, see frame_w/frame_h
    // in Gameplay.atlas). `sprite.origin()` is `-DrawOffset`, so
    // `origin_in_trim` maps that logical centre into the cropped rect.
    let frame_center = (
        f32::from(sprite.frame_w) * 0.5,
        f32::from(sprite.frame_h) * 0.5,
    );
    let origin = sprites::origin_in_trim(sprite, frame_center);
    let (fw, fh) = (f32::from(sprite.w), f32::from(sprite.h));
    let size = Vec2::from_f32s(fw * scale.to_f32(), fh * scale.to_f32());
    let offset = Vec2::from_f32s(origin.0 * scale.to_f32(), origin.1 * scale.to_f32());

    // First pass: 8 pieces x 4 black outline copies
    // (references/Celeste.exe.cs.d/Celeste/DeathEffect.cs:57-64 `mTexture.DrawCentered(position + vector`).
    for i in 0..COUNT {
        let centre = position + piece_offset(i, e);
        for (dx, dy) in OUTLINE_OFFSETS {
            let at = centre + Vec2::new(dx, dy) - offset;
            out.push(
                SpriteDraw::new(atlas_id, at, size, uv)
                    .with_layer(layer)
                    .with_color(BLACK),
            );
        }
    }
    // Second pass: the 8 coloured pieces
    // (references/Celeste.exe.cs.d/Celeste/DeathEffect.cs:65-69 `mTexture.DrawCentered(position + vector2, color2`).
    for i in 0..COUNT {
        let at = position + piece_offset(i, e) - offset;
        out.push(
            SpriteDraw::new(atlas_id, at, size, uv)
                .with_layer(layer + 1)
                .with_color(color),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Duration = 0.834f` (references/Celeste.exe.cs.d/Celeste/DeathEffect.cs:15 `public float Duration = 0.834f;`)
    #[test]
    fn duration_matches_vanilla() {
        assert!((DURATION.to_f32() - 0.834).abs() < 1e-4);
    }

    /// `floor(ease * 10) % 2` alternates hair / white every 0.1 of the effect
    /// (references/Celeste.exe.cs.d/Celeste/DeathEffect.cs:54 `Math.Floor(ease * 10f) % 2.0 == 0.0`).
    #[test]
    fn color_alternates_every_tenth() {
        let hair = crate::sprites::hair_color::NORMAL;
        assert_eq!(pass_color(Fx::zero(), hair), hair);
        assert_eq!(pass_color(Fx::from_ratio(9, 100), hair), hair);
        assert_eq!(pass_color(Fx::from_ratio(101, 1000), hair), WHITE);
        assert_eq!(pass_color(Fx::from_ratio(21, 100), hair), hair);
        assert_eq!(pass_color(Fx::from_ratio(99, 100), hair), WHITE);
    }

    /// Piece scale rises from 0.5 to 1.0 at `ease = 0.5`, then CubeOuts back to 0
    /// (references/Celeste.exe.cs.d/Celeste/DeathEffect.cs:56 `0.5f + ease`).
    #[test]
    fn scale_matches_vanilla_shape() {
        let half = Fx::from_ratio(1, 2);
        assert_eq!(piece_scale(Fx::zero()), half);
        assert_eq!(piece_scale(half), Fx::one());
        assert_eq!(piece_scale(Fx::one()), Fx::zero());
        assert!(piece_scale(Fx::from_ratio(1, 4)) > half);
        assert!(piece_scale(Fx::from_ratio(3, 4)) < Fx::one());
    }

    /// At `ease = 0.5` (`ease * 0.25` = 1/8 turn), the pieces sit at radius
    /// `CubeOut(0.5) * 24 = 21` px and advance by 45 degrees per index
    /// (references/Celeste.exe.cs.d/Celeste/DeathEffect.cs:59 `ease * 0.25f`).
    #[test]
    fn eight_pieces_rotate_and_expand() {
        assert_eq!(piece_offset(0, Fx::zero()), Vec2::ZERO);
        assert_eq!(
            piece_offset(1, Fx::zero()),
            Vec2::ZERO,
            "radius is zero at ease = 0"
        );
        let half = Fx::from_ratio(1, 2);
        let at_half = piece_offset(0, half);
        let expected = angle_to_vector(EIGHTH_TURN, Fx::from_int(21));
        assert!((at_half.x - expected.x).abs() <= Fx::from_ratio(1, 100));
        assert!((at_half.y - expected.y).abs() <= Fx::from_ratio(1, 100));
        // Index 8 is one full turn back to index 0.
        let eighth = piece_offset(8, half);
        assert!((eighth.x - at_half.x).abs() <= Fx::from_ratio(1, 100));
        assert!((eighth.y - at_half.y).abs() <= Fx::from_ratio(1, 100));
        // Index 2 is a quarter turn past index 0: (x, y) -> (-y, x).
        let quarter = piece_offset(2, half);
        assert!((quarter.x + at_half.y).abs() <= Fx::from_ratio(1, 100));
        assert!((quarter.y - at_half.x).abs() <= Fx::from_ratio(1, 100));
        // Vanilla's `Ease.CubeOut(ease)` reaches 1 at ease = 1, so piece 0 lands
        // 24 px along the quarter-turn direction (`ease * 0.25f * 2*pi = pi/2`).
        let full = piece_offset(0, Fx::one());
        let expected_full = angle_to_vector(QUARTER_TURN, RADIUS_PX);
        assert!((full.x - expected_full.x).abs() <= Fx::from_ratio(1, 100));
        assert!((full.y - expected_full.y).abs() <= Fx::from_ratio(1, 100));
    }
}
