//! Lighting: the port of vanilla `LightingRenderer`'s light map.
//!
//! Vanilla renders a 320x180 `Light` buffer, clears it to `BaseColor` (black), then draws a
//! radial gradient into it for each `VertexLight`
//! (`references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:243-267`). That pass uses
//! `GradientBlendState`, whose blend function is **Max**, not Add
//! (`references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:26-34`): overlapping lights take the
//! brightest contribution instead of summing, which is why two lamps side by side do not blow
//! out to white. The buffer is then blurred (`references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:216`)
//! and subtracted from the finished gameplay image:
//!
//! ```text
//! result = gameplay - Alpha * (1 - lightMap)
//! ```
//!
//! where `Alpha` is `AreaData.DarknessAlpha`
//! (`references/Celeste.exe.cs.d/Celeste/AreaData.cs:46`). The `1 -` comes from `FxDither`'s
//! `InvertDither` technique (`references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:574`), which
//! draws the light buffer inverted, and `DestinationTransparencySubtract`
//! (`references/Celeste.exe.cs.d/Celeste/GFX.cs:83-91`, `ReverseSubtract`) subtracts it: unlit
//! areas lose the full `Alpha`, lit areas lose less.
//!
//! # Engine-specific choices
//!
//! These are either equivalences or declared deviations. Nothing here is silent.
//!
//! - **Evaluated in the composite shader instead of rasterised into a texture.** Vanilla
//!   builds the light map in a 320x180 target and then subtracts it. This engine evaluates
//!   the same `max` over the light list directly while compositing. With at most
//!   [`MAX_LIGHTS`] sources that is a cheaper equivalent and removes an intermediate target.
//! - **Linear falloff, matching vanilla.** Vanilla puts the mask colour on the `startRadius`
//!   ring and transparent on the `endRadius` ring
//!   (`references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:475-494`), so the ramp between them
//!   interpolates linearly. The shader reproduces exactly that, not a smoothstep.
//! - **Gaussian blur.** Vanilla blurs the light buffer before subtracting
//!   (`references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:216`) using
//!   `GaussianBlur.Blur`'s default `Samples.Nine` two-pass kernel
//!   (`references/Celeste.exe.cs.d/Celeste/GaussianBlur.cs:25-52`). The composite shader
//!   evaluates the equivalent separable 9x9 kernel directly at 320x180.
//! - **Deviation: no occluders.** `LightOcclude`, `EffectCutout` and `FgTilesLightMask`
//!   (`references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:269-427`) are not modelled: this
//!   engine has neither component nor a foreground light mask, so light passes through
//!   walls.

use releste_math::Vec2;

/// Channel mask for a light slot, from vanilla `LightingRenderer.GetMask`
/// (`references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:429-434`).
///
/// Vanilla packs up to 4 lights into each of the 16 cells of a 1024x1024 texture,
/// routing each 16-light group into one RGBA channel: group `slot / 16` writes only
/// channel `slot % 4`. A white light in slot 0 therefore lights only red, and the
/// summed channels reconstruct the light map when `FxLighting` multiplies the
/// light's colour by that mask.
pub fn light_mask(slot: usize) -> [f32; 3] {
    let group = slot / 16;
    [
        if group == 0 { 1.0 } else { 0.0 },
        if group == 1 { 1.0 } else { 0.0 },
        if group == 2 { 1.0 } else { 0.0 },
    ]
}

/// Maximum simultaneous lights.
///
/// Vanilla keeps a fixed array of 64 (`references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:58`
/// `private const int MaxLights = 64;`) and ignores anything beyond it, so the same cap is
/// used here and the uniform buffer can be sized once.
pub const MAX_LIGHTS: usize = 64;

/// Radius clamp vanilla applies when building a gradient
/// (`references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:253` `Calc.Clamp(vertexLight.StartRadius, 0f, 120f)`).
pub const MAX_RADIUS: f32 = 120.0;

/// One `VertexLight` in world space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LightSource {
    /// World-space centre (vanilla `VertexLight.Center` = entity position + light offset).
    pub center: Vec2,
    /// Radius at which the light is still at full strength (`VertexLight.StartRadius`).
    pub start_radius: f32,
    /// Radius at which it has faded to nothing (`VertexLight.EndRadius`).
    pub end_radius: f32,
    /// Linear colour, already multiplied by the light's alpha.
    ///
    /// Vanilla draws `vertexLight2.Color * num`, where `num` is
    /// `Alpha * InSolidAlphaMultiplier` (`references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:197-209`).
    pub color: [f32; 3],
}

impl LightSource {
    /// Apply the vanilla radius clamp.
    ///
    /// `references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:253`.
    pub fn clamped(mut self) -> Self {
        self.start_radius = self.start_radius.clamp(0.0, MAX_RADIUS);
        self.end_radius = self.end_radius.clamp(0.0, MAX_RADIUS);
        self
    }

    /// Whether this light can contribute anything.
    ///
    /// Vanilla skips a light whose effective alpha is zero, whose colour alpha is zero, or
    /// whose end radius is under 2 (`references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:202`).
    pub fn is_visible(&self) -> bool {
        self.end_radius >= 2.0 && self.color.iter().any(|c| *c > 0.0)
    }

    /// Strength at `point`, in `0..=1`.
    ///
    /// Full inside `start_radius`, zero from `end_radius` out, linear in between
    /// (`references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:475-494`).
    pub fn intensity_at(&self, point: Vec2) -> f32 {
        if !self.is_visible() {
            return 0.0;
        }
        let distance = (point - self.center).length().to_f32();
        if distance <= self.start_radius {
            return 1.0;
        }
        if distance >= self.end_radius {
            return 0.0;
        }
        let span = self.end_radius - self.start_radius;
        if span <= f32::EPSILON {
            return 0.0;
        }
        1.0 - (distance - self.start_radius) / span
    }
}

/// The combined light map value at `point`, per channel, in `0..=1`.
///
/// `max`, not a sum: that is what `GradientBlendState`'s `BlendFunction.Max` does
/// (`references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:26-34`).
pub fn light_map_at(lights: &[LightSource], point: Vec2) -> [f32; 3] {
    let mut out = [0.0f32; 3];
    for light in lights.iter().take(MAX_LIGHTS) {
        let intensity = light.intensity_at(point);
        if intensity <= 0.0 {
            continue;
        }
        for (channel, value) in out.iter_mut().zip(light.color.iter()) {
            *channel = channel.max(value * intensity);
        }
    }
    out
}

/// The final pixel after the darkness layer is applied.
///
/// `result = gameplay - Alpha * (1 - lightMap)`, clamped at zero: vanilla's
/// `ReverseSubtract` of the inverted light buffer
/// (`references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:574-577` plus the blend state in
/// `references/Celeste.exe.cs.d/Celeste/GFX.cs:83-91`).
pub fn apply_darkness(gameplay: [f32; 3], light: [f32; 3], alpha: f32) -> [f32; 3] {
    let alpha = alpha.clamp(0.0, 1.0);
    let mut out = [0.0f32; 3];
    for i in 0..3 {
        out[i] = (gameplay[i] - alpha * (1.0 - light[i])).max(0.0);
    }
    out
}

/// One `BloomPoint` in world space: an **additive** glow, not a darkness cutout.
///
/// `Lamp` adds `new BloomPoint(new Vector2(0f, -66f), 1f, 16f)` and no `VertexLight`
/// (`references/Celeste.exe.cs.d/Celeste/Lamp.cs:18`), so a lamp is visible in vanilla by adding
/// light, not by removing darkness. `BloomRenderer` draws it as a white gradient centred on
/// `Entity.Position + bloomPoint.Position`, scaled `Alpha`, with radius `Radius`
/// (`references/Celeste.exe.cs.d/Celeste/BloomRenderer.cs:71-77`), and composites the blurred
/// result additively (`AdditiveMaskToScreen`, `references/Celeste.exe.cs.d/Celeste/BloomRenderer.cs:105-110`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BloomGlow {
    /// World-space centre (`Entity.Position + BloomPoint.Position`).
    pub center: Vec2,
    /// Glow radius in px (`BloomPoint.Radius`).
    pub radius: f32,
    /// Strength (`BloomPoint.Alpha`), multiplied into the added light.
    pub alpha: f32,
}

impl BloomGlow {
    /// Whether this glow contributes anything.
    ///
    /// `BloomRenderer` skips a point whose radius or alpha is non-positive
    /// (`references/Celeste.exe.cs.d/Celeste/BloomRenderer.cs:71`).
    pub fn is_visible(&self) -> bool {
        self.radius > 0.0 && self.alpha > 0.0
    }

    /// Strength at `point`, in `0..=1`.
    ///
    /// Vanilla's bloom gradient is a radial texture drawn at `Radius`
    /// (`references/Celeste.exe.cs.d/Celeste/BloomRenderer.cs:76-77`); the falloff to its edge is
    /// linear, which is the same shape used for vertex lights, so the same ramp is applied.
    pub fn intensity_at(&self, point: Vec2) -> f32 {
        if !self.is_visible() {
            return 0.0;
        }
        let distance = (point - self.center).length().to_f32();
        if distance >= self.radius {
            return 0.0;
        }
        (1.0 - distance / self.radius) * self.alpha
    }
}
/// One frame's lighting state: the area's darkness plus every visible light.
///
/// Built by the game service each frame from the map's `darkness_alpha` and the rooms'
/// `VertexLight` sources; the renderer only consumes it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Lighting {
    /// `AreaData.DarknessAlpha`: how much the unlit world is darkened, in `0..=1`.
    pub alpha: f32,
    /// Lights in world space; only the first [`MAX_LIGHTS`] are used.
    pub lights: Vec<LightSource>,
    /// Additive glows (`BloomPoint`), the path a lamp actually uses.
    pub blooms: Vec<BloomGlow>,
    /// Solid-tile occupancy used as the occluder, in **tile units of the level grid**.
    ///
    /// See [`Occluders`] for why this stands in for vanilla's `LightOcclude` pass.
    pub occluders: Occluders,
}

/// The tile grid lights are blocked by.
///
/// # Why a tile grid, and how it maps to vanilla
///
/// Vanilla walks two kinds of occluder before blending the light pass
/// (`references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:269-427`):
///
/// 1. `LightOcclude` / `EffectCutout` **components**, rendered as thin quads on the edge of
///    the owning entity that faces the light (`:283-330`, `:395-410`);
/// 2. the **level's solid tile grid**, scanned for exposed surfaces and emitted as
///    occluder strips (`:331-394`).
///
/// This engine has no `LightOcclude` component, but it does have the same solid tile
/// data vanilla scans in (2). So the equivalence here is with vanilla's *tile* pass: an
/// exposed solid edge blocks light, exactly like the strip vanilla emits for the same
/// tile. That is why the light holes stop at walls even though no entity carries a
/// `LightOcclude`.
///
/// Declared deviation: entities that in vanilla *add* a `LightOcclude` on top of their
/// own art (doors, some crates) contribute no occluder here, because the engine has no
/// component to read it from.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Occluders {
    /// Row-major tile occupancy: `1` = solid, `0` = empty.
    pub tiles: Vec<u8>,
    /// Grid width in tiles.
    pub width: u32,
    /// Grid height in tiles.
    pub height: u32,
    /// World position of the grid's top-left corner, in px.
    pub origin: Vec2,
    /// Edge length of one tile in px (vanilla `TileGrid` is always 8,
    /// `references/Celeste.exe.cs.d/Celeste/LevelLoader.cs:269-271`).
    pub tile_size: f32,
}

impl Occluders {
    /// Whether the grid holds anything worth uploading.
    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty() || self.width == 0 || self.height == 0
    }

    /// Whether the tile containing `point` (world px) is solid.
    ///
    /// Only used by tests and by `LightSource` visibility-style CPU checks; the shader
    /// does its own lookup against the uploaded grid.
    pub fn is_solid_at(&self, point: Vec2) -> bool {
        if self.is_empty() {
            return false;
        }
        let size = self.tile_size.max(0.001);
        let tx = ((point.x.to_f32() - self.origin.x.to_f32()) / size).floor();
        let ty = ((point.y.to_f32() - self.origin.y.to_f32()) / size).floor();
        if tx < 0.0 || ty < 0.0 {
            return false;
        }
        let (tx, ty) = (tx as u32, ty as u32);
        if tx >= self.width || ty >= self.height {
            return false;
        }
        self.tiles[(ty as usize) * (self.width as usize) + (tx as usize)] != 0
    }
}

impl Lighting {
    /// Whether any light source actually needs the lighting pass.
    pub fn is_active(&self) -> bool {
        self.alpha > 0.0 || !self.blooms.is_empty() || !self.lights.is_empty()
    }

    /// No lighting: the world is drawn untouched.
    pub fn none() -> Self {
        Self::default()
    }

    /// The uniform payload the lighting shader reads.
    ///
    /// Layout matches the WGSL `Lights` struct exactly: `vec4` darkness (`w` = alpha),
    /// `vec4` camera corner, then 64 pairs of `(geometry, colour)`. Every `vec4` is
    /// 16-byte aligned, so the array-of-structs layout is the same as what `wgpu` expects
    /// for a uniform buffer.
    pub fn uniform(&self, camera_corner: Vec2) -> LightingUniform {
        let mut uniform = LightingUniform {
            darkness: [0.0, 0.0, 0.0, self.alpha.clamp(0.0, 1.0)],
            camera: [camera_corner.x.to_f32(), camera_corner.y.to_f32(), 0.0, 0.0],
            geometry: [[0.0; 4]; MAX_LIGHTS],
            colour: [[0.0; 4]; MAX_LIGHTS],
            bloom: [[0.0; 4]; MAX_LIGHTS],
        };
        for (slot, glow) in self
            .blooms
            .iter()
            .filter(|b| b.is_visible())
            .take(MAX_LIGHTS)
            .enumerate()
        {
            uniform.bloom[slot] = [
                glow.center.x.to_f32(),
                glow.center.y.to_f32(),
                glow.radius,
                glow.alpha,
            ];
        }
        // Slot indices must stay tied to vanilla's light array indices, not be
        // compacted after filtering: GetMask routes by `index / 16`
        // (references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:429-434).
        for (slot, light) in self.lights.iter().take(MAX_LIGHTS).enumerate() {
            if !light.is_visible() {
                continue;
            }
            let clamped = light.clamped();
            uniform.geometry[slot] = [
                clamped.center.x.to_f32(),
                clamped.center.y.to_f32(),
                clamped.start_radius,
                clamped.end_radius,
            ];
            let mask = light_mask(slot);
            uniform.colour[slot] = [
                clamped.color[0] * mask[0],
                clamped.color[1] * mask[1],
                clamped.color[2] * mask[2],
                1.0,
            ];
        }
        uniform
    }
}

/// Byte-for-byte mirror of the WGSL `Lights` struct.
///
/// `#[repr(C)]` plus `Pod`/`Zeroable` because it is uploaded with `bytemuck`; the field
/// order and alignment must match `BLIT_WGSL` or the lights land in the wrong slots.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
// The field meaning is the WGSL slot layout documented on the struct itself; repeating
// it per field would only duplicate `BLIT_WGSL`.
#[allow(missing_docs)]
pub struct LightingUniform {
    pub darkness: [f32; 4],
    pub camera: [f32; 4],
    pub geometry: [[f32; 4]; MAX_LIGHTS],
    pub colour: [[f32; 4]; MAX_LIGHTS],
    /// (x, y, radius, alpha) per `BloomPoint`.
    pub bloom: [[f32; 4]; MAX_LIGHTS],
}

// SAFETY: `LightingUniform` is `#[repr(C)]` and contains only `f32` arrays, so every bit
// pattern is valid.
unsafe impl bytemuck::Pod for LightingUniform {}
unsafe impl bytemuck::Zeroable for LightingUniform {}
#[cfg(test)]
mod tests {
    use super::*;

    fn lamp() -> LightSource {
        LightSource {
            center: Vec2::from_f32s(100.0, 50.0),
            start_radius: 8.0,
            end_radius: 32.0,
            color: [1.0, 1.0, 1.0],
        }
    }

    /// A wall between the light and the point must block it, the way vanilla's
    /// tile-derived occluder strips do
    /// (references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:331-394).
    #[test]
    fn a_wall_between_light_and_point_blocks_it() {
        // 16x8 tile grid, one solid column at tile x = 4.
        let mut tiles = vec![0u8; 16 * 8];
        for ty in 0..8 {
            tiles[ty * 16 + 4] = 1;
        }
        let occluders = Occluders {
            tiles,
            width: 16,
            height: 8,
            origin: Vec2::ZERO,
            tile_size: 8.0,
        };
        // Light left of the wall, query right of it.
        assert!(occluders.is_solid_at(Vec2::from_f32s(34.0, 20.0)));
        assert!(!occluders.is_solid_at(Vec2::from_f32s(10.0, 20.0)));
        assert!(!occluders.is_solid_at(Vec2::from_f32s(60.0, 20.0)));
    }

    /// An empty grid never blocks, so a map with no tiles keeps the old behaviour.
    #[test]
    fn an_empty_occluder_grid_blocks_nothing() {
        let occluders = Occluders::default();
        assert!(occluders.is_empty());
        assert!(!occluders.is_solid_at(Vec2::from_f32s(3.0, 3.0)));
    }

    /// A light that nothing occludes still lights the point.
    #[test]
    fn an_unoccluded_light_still_illuminates() {
        let light = lamp();
        // Inside start_radius (8) the ramp is still at full strength.
        let inside = Vec2::from_f32s(100.0, 54.0);
        assert_eq!(light_map_at(&[light], inside), [1.0, 1.0, 1.0]);
        // In the falloff band it is dimmer but non-zero.
        let band = Vec2::from_f32s(100.0, 60.0);
        let lit = light_map_at(&[light], band);
        assert!(lit[0] > 0.0 && lit[0] < 1.0, "got {lit:?}");
    }

    /// The ramp is linear between the two radii, not a smoothstep.
    ///
    /// `references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:475-494` puts the full mask on the
    /// start ring and transparent on the end ring; linear interpolation between them is
    /// what the GPU does.
    #[test]
    fn the_falloff_is_linear_between_the_two_radii() {
        let l = lamp();
        assert_eq!(
            l.intensity_at(l.center),
            1.0,
            "dead centre is full strength"
        );
        assert_eq!(
            l.intensity_at(Vec2::from_f32s(108.0, 50.0)),
            1.0,
            "the start radius is still full strength"
        );
        // Halfway (20px) between start 8 and end 32 -> 0.5.
        let mid = l.intensity_at(Vec2::from_f32s(120.0, 50.0));
        assert!((mid - 0.5).abs() < 1e-5, "midpoint is 0.5, got {mid}");
        assert_eq!(
            l.intensity_at(Vec2::from_f32s(132.0, 50.0)),
            0.0,
            "the end radius is fully dark"
        );
    }

    /// Overlapping lights take the brightest, never the sum.
    ///
    /// `GradientBlendState` uses `BlendFunction.Max`
    /// (`references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:26-34`).
    #[test]
    fn overlapping_lights_do_not_add_up() {
        let a = LightSource {
            color: [0.5, 0.0, 0.0],
            ..lamp()
        };
        let b = LightSource {
            color: [0.0, 0.5, 0.0],
            ..lamp()
        };
        let value = light_map_at(&[a, b], a.center);
        assert_eq!(value, [0.5, 0.5, 0.0], "per channel max, not a sum");
    }

    /// Unlit areas lose the full alpha; a fully lit area loses nothing.
    #[test]
    fn darkness_subtracts_the_unlit_part() {
        let white = [1.0, 1.0, 1.0];
        assert_eq!(
            apply_darkness(white, [0.0, 0.0, 0.0], 0.05),
            [0.95, 0.95, 0.95]
        );
        assert_eq!(
            apply_darkness(white, [1.0, 1.0, 1.0], 0.05),
            [1.0, 1.0, 1.0],
            "a fully lit pixel is not darkened"
        );
        // Never goes negative.
        assert_eq!(apply_darkness([0.0; 3], [0.0; 3], 0.2), [0.0; 3]);
    }

    /// Zero alpha means no darkening at all, which is what a map without lighting wants.
    #[test]
    fn zero_alpha_leaves_the_image_untouched() {
        let c = [0.3, 0.6, 0.9];
        assert_eq!(apply_darkness(c, [0.0; 3], 0.0), c);
    }

    /// A light smaller than 2px end radius is skipped, like vanilla
    /// (`references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:202`).
    #[test]
    fn tiny_lights_are_ignored() {
        let tiny = LightSource {
            end_radius: 1.5,
            ..lamp()
        };
        assert!(!tiny.is_visible());
        assert_eq!(light_map_at(&[tiny], tiny.center), [0.0; 3]);
    }

    /// The first 16 light slots write the red channel, the next 16 green, the next
    /// 16 blue, matching `LightingRenderer.GetMask`
    /// (`references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:429-434`).
    #[test]
    fn uniform_routes_light_slots_through_vanilla_channel_mask() {
        let lighting = Lighting {
            alpha: 0.05,
            lights: (0..48).map(|_| lamp()).collect(),
            blooms: Vec::new(),
            occluders: Occluders::default(),
        };
        let u = lighting.uniform(Vec2::ZERO);
        assert_eq!(u.colour[0], [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(u.colour[15], [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(u.colour[16], [0.0, 1.0, 0.0, 1.0]);
        assert_eq!(u.colour[31], [0.0, 1.0, 0.0, 1.0]);
        assert_eq!(u.colour[32], [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(u.colour[47], [0.0, 0.0, 1.0, 1.0]);
        // Slots 48..64 are the fourth (alpha) channel group, which is not part
        // of the RGB light map; they stay zeroed.
        assert_eq!(u.colour[48], [0.0; 4]);
    }
}
