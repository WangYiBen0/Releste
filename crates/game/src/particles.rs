//! Particles: the port of vanilla's `Monocle.ParticleSystem` and the `Dust` type.
//!
//! Vanilla runs three systems per level -- `Level.Particles` (depth -8000, 400 slots),
//! `Level.ParticlesBG` (depth 8000) and `Level.ParticlesFG` (depth -50000, 800 slots)
//! -- and `Dust.Burst` emits into whichever one the caller picks
//! (`references/Celeste.exe.cs.d/Monocle/ParticleSystem.cs`, `Celeste/Dust.cs`).
//! Only the player-facing `Particles` system and the `Dust` particle type are ported
//! here; every player dust call site in `crate::player` feeds it.
//!
//! Simulation state is `Fx` (16.16 fixed point) and turns into `f32` only at draw
//! time, mirroring [`crate::backdrop`]. Emission randomness comes from a local
//! splitmix64 PRNG so a fixed input sequence always reproduces the same frames.
//!
//! Two documented deviations:
//!
//! - Vanilla rotates each particle about the sprite centre; [`SpriteDraw`] only
//!   rotates about its top-left corner, so rotation is dropped for now (dust puffs
//!   are round, the missing spin is not visible).
//! - Vanilla has a per-tile "surface index" that swaps in `SparkyDust` on a handful of
//!   tile kinds (`Player.DustParticleFromSurfaceIndex`). releste has no surface table,
//!   so every burst uses plain `Dust`, like the vanilla default.

use releste_math::{Fx, Rect, Vec2};
use releste_render::{GpuRenderer, SpriteDraw};
use tracing::warn;

use crate::session::Session;
use crate::sprites;

/// Top-left corner and size of one particle quad.
///
/// `cropped` is the **clip rect** size (not the frame size) and `origin` the centre of that
/// rect in its own space, so a trimmed puff scales by its real pixels instead of being
/// stretched to the frame. Matches `Particle.Render`'s
/// `SpriteBatch.Draw(..., Source.ClipRect, ..., Source.Center, Size, ...)`
/// (references/Celeste.exe.cs.d/Monocle/Particle.cs:150-155).
fn particle_quad(
    position: (f32, f32),
    cropped: (f32, f32),
    origin: (f32, f32),
    scale: f32,
) -> ((f32, f32), (f32, f32)) {
    (
        (position.0 - origin.0 * scale, position.1 - origin.1 * scale),
        (cropped.0 * scale, cropped.1 * scale),
    )
}
/// Ring capacity (vanilla `Level.Particles = new ParticleSystem(-8000, 400)`).
const MAX_PARTICLES: usize = 400;

/// The four dust sources vanilla picks from (`ParticleTypes.Dust.SourceChooser`).
const SOURCES: [&str; 4] = [
    "particles\\smoke0",
    "particles\\smoke1",
    "particles\\smoke2",
    "particles\\smoke3",
];

/// `2 * pi` in Q16.16, the range `Calc.Random.NextAngle()` covers.
const FX_TWO_PI: i32 = 411_775;

/// `pi / 2` in Q16.16.
const PI_OVER_2: Fx = Fx::from_bits(102_944);

// ---- `ParticleTypes.Dust` (`references/Celeste.exe.cs.d/Celeste/ParticleTypes.cs:24-38`) ----
/// `Acceleration = new Vector2(0f, 4f)` -- downward, px/s^2.
const DUST_ACCELERATION: (Fx, Fx) = (Fx::zero(), Fx::from_int(4));
/// `LifeMin` / `LifeMax` in seconds.
const DUST_LIFE_MIN: Fx = Fx::from_ratio(3, 10);
const DUST_LIFE_MAX: Fx = Fx::from_ratio(5, 10);
/// `Size = 0.7f`, `SizeRange = 0.2f`.
const DUST_SIZE: Fx = Fx::from_ratio(7, 10);
const DUST_SIZE_RANGE: Fx = Fx::from_ratio(2, 10);
/// `Direction = MathHelper.PiOver2`, `DirectionRange = 0.5f`.
const DUST_DIRECTION_RANGE: Fx = Fx::from_ratio(1, 2);
/// `SpeedMin = 5f` / `SpeedMax = 15f`.
const DUST_SPEED_MIN: Fx = Fx::from_int(5);
const DUST_SPEED_MAX: Fx = Fx::from_int(15);

/// One `Dust.Burst(...)` request raised by the player during a tick.
///
/// Vanilla emits straight into the level's particle system; the player and the
/// particle system are owned by different modules here, so the player queues bursts
/// and the service drains them after the physics step.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Burst {
    /// Emission centre in world coordinates.
    pub position: Vec2,
    /// Emission direction in radians (`Dust.Burst`'s `direction` argument).
    pub direction: Fx,
    /// Number of particles (`Dust.Burst`'s `count`).
    pub count: u8,
    /// Emit into the foreground system instead of the normal one (`Dust.BurstFG`).
    pub foreground: bool,
}

impl Burst {
    /// Convenience constructor for the player's call sites.
    pub(crate) const fn new(position: Vec2, direction: Fx, count: u8) -> Self {
        Self {
            position,
            direction,
            count,
            foreground: false,
        }
    }

    /// `Dust.BurstFG` variant.
    // No caller yet: kept alongside `background` so the two `Dust.Burst` forms stay
    // symmetric and the vanilla variant is not lost.
    #[allow(dead_code)]
    pub(crate) const fn foreground(position: Vec2, direction: Fx, count: u8) -> Self {
        Self {
            position,
            direction,
            count,
            foreground: true,
        }
    }
}

/// One live particle (vanilla `Monocle.Particle`).
#[derive(Debug, Clone, Copy)]
struct Particle {
    active: bool,
    position: Vec2,
    speed: Vec2,
    /// Remaining life in seconds.
    life: Fx,
    /// Life at spawn (for the `Life / StartLife` ratio).
    start_life: Fx,
    size: Fx,
    start_size: Fx,
    /// Index into [`SOURCES`].
    source: u8,
    /// Spin angle in radians (`ParticleType.RotationModes.Random` -> `Calc.Random.NextAngle()`).
    rotation: Fx,
}

impl Particle {
    const fn empty() -> Self {
        Self {
            active: false,
            position: Vec2::ZERO,
            speed: Vec2::ZERO,
            life: Fx::zero(),
            start_life: Fx::one(),
            size: Fx::zero(),
            start_size: Fx::zero(),
            source: 0,
            rotation: Fx::zero(),
        }
    }
}

/// Deterministic PRNG (splitmix64), identical to the backdrop one so replays and
/// screenshots stay byte-stable. AGENTS.md 4.8 forbids adding a `rand` crate.
#[derive(Debug, Clone, Copy)]
struct SplitMix64(u64);

impl SplitMix64 {
    const fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `0..1` at 16.16 resolution (`Calc.Random.NextFloat()`).
    fn next_fx(&mut self) -> Fx {
        let top = (self.next_u64() >> 40) as u32; // 24 bits
        Fx::from_bits(((u64::from(top) * 65_536) >> 24) as i32)
    }

    /// Uniform in `0..1` shifted to `-0.5..0.5` (`Calc.Random.NextFloat() - 0.5f`).
    fn next_signed(&mut self) -> Fx {
        self.next_fx() - Fx::from_ratio(1, 2)
    }

    /// Uniform integer in `0..bound` (vanilla `Calc.Random.Next(bound)`).
    fn next_below(&mut self, bound: u32) -> i32 {
        if bound == 0 {
            return 0;
        }
        (self.next_u64() % u64::from(bound)) as i32
    }
}

/// `Calc.AngleToVector(angle, length)` = `(cos, sin) * length`; the math crate exposes
/// `sin` only, so cosine is the quarter-turn shift.
fn angle_to_vector(angle: Fx, length: Fx) -> Vec2 {
    Vec2::new((angle + PI_OVER_2).sin() * length, angle.sin() * length)
}

/// `Ease.CubeOut(t) = 1 - (1 - t)^3`.
fn cube_out(t: Fx) -> Fx {
    let inv = Fx::one() - t;
    Fx::one() - inv * inv * inv
}

/// One source sprite resolved for drawing: `(atlas id, frame size, uv range, trim origin)`.
type ResolvedSource = (u32, (f32, f32), ((f32, f32), (f32, f32)), (f32, f32));

/// The normal particle system (vanilla `Level.Particles`).
#[derive(Debug, Clone)]
pub(crate) struct ParticleSystem {
    particles: Vec<Particle>,
    next_slot: usize,
    rng: SplitMix64,
}

impl ParticleSystem {
    /// Fresh system with a fixed seed.
    pub(crate) fn new() -> Self {
        Self {
            particles: vec![Particle::empty(); MAX_PARTICLES],
            next_slot: 0,
            rng: SplitMix64::new(0x0D15_7A11_0BEE_F00D),
        }
    }

    /// Drain the player's queued bursts (`Dust.Burst`).
    pub(crate) fn emit(&mut self, bursts: &mut Vec<Burst>) {
        for burst in bursts.drain(..) {
            if burst.foreground {
                // No foreground system is ported yet; the only foreground call site in
                // `Player` is the bangs puff, which is decorative.
                continue;
            }
            for _ in 0..burst.count {
                self.emit_one(burst);
            }
        }
    }

    /// `Dust.Burst`'s per-particle path: scatter inside the perpendicular spread box,
    /// then `ParticleSystem.Emit` (`references/Celeste.exe.cs.d/Celeste/Dust.cs:9-27`).
    fn emit_one(&mut self, burst: Burst) {
        // `vector = Calc.AngleToVector(direction - PiOver2, 4f)`, absolute components.
        let spread = angle_to_vector(burst.direction - PI_OVER_2, Fx::from_int(4)).abs();
        let offset = Vec2::new(
            spread.x * self.rng.next_signed() * Fx::from_int(2),
            spread.y * self.rng.next_signed() * Fx::from_int(2),
        );
        self.create(burst.position + offset, burst.direction);
    }

    /// `ParticleType.Create` for the `Dust` type (`references/Celeste.exe.cs.d/Monocle/ParticleType.cs:138-195`).
    fn create(&mut self, position: Vec2, direction: Fx) {
        let slot = self.next_slot;
        self.next_slot = (self.next_slot + 1) % MAX_PARTICLES;

        let size = DUST_SIZE - DUST_SIZE_RANGE * Fx::from_ratio(1, 2)
            + self.rng.next_fx() * DUST_SIZE_RANGE;
        let life = DUST_LIFE_MIN + self.rng.next_fx() * (DUST_LIFE_MAX - DUST_LIFE_MIN);
        let angle = direction - DUST_DIRECTION_RANGE * Fx::from_ratio(1, 2)
            + self.rng.next_fx() * DUST_DIRECTION_RANGE;
        let speed = DUST_SPEED_MIN + self.rng.next_fx() * (DUST_SPEED_MAX - DUST_SPEED_MIN);

        self.particles[slot] = Particle {
            active: true,
            position,
            speed: angle_to_vector(angle, speed),
            life,
            start_life: life,
            size,
            start_size: size,
            source: self.rng.next_below(SOURCES.len() as u32) as u8,
            // `Calc.Random.NextAngle()`: a full turn in radians.
            rotation: self.rng.next_fx() * Fx::from_bits(FX_TWO_PI),
        };
    }

    /// One `ParticleSystem.Update` pass (`references/Celeste.exe.cs.d/Monocle/Particle.cs:57-137`).
    pub(crate) fn update(&mut self, dt: Fx) {
        for particle in &mut self.particles {
            if !particle.active {
                continue;
            }
            // `float num2 = Life / StartLife; Life -= num; if (Life <= 0f) { Active = false; return; }`.
            let ratio = particle.life / particle.start_life;
            particle.life -= dt;
            if particle.life <= Fx::zero() {
                particle.active = false;
                continue;
            }
            particle.position += particle.speed * dt;
            particle.speed += Vec2::new(DUST_ACCELERATION.0, DUST_ACCELERATION.1) * dt;
            // `ScaleOut` -> `Size = StartSize * Ease.CubeOut(num2)`.
            particle.size = particle.start_size * cube_out(ratio);
            // Dust has zero friction (`Friction = 0f`) and zero spin, so the
            // `Calc.Approach(Speed, Zero, Friction * dt)` step is a no-op.
        }
    }

    /// Clear every particle outside `bounds`, using vanilla's strict interior test.
    ///
    /// `Level.TransitionRoutine` inflates the new room by 16 px and calls
    /// `Particles.ClearRect(bounds, inside: false)` on arrival
    /// (`references/Celeste.exe.cs.d/Celeste/Level.cs:1619-1623`). Vanilla
    /// `ParticleSystem.ClearRect` treats points on the rectangle edges as outside
    /// (`references/Celeste.exe.cs.d/Monocle/ParticleSystem.cs:26-35`).
    pub(crate) fn clear_outside(&mut self, bounds: Rect) {
        for particle in &mut self.particles {
            let p = particle.position;
            let strictly_inside = p.x > bounds.min.x
                && p.y > bounds.min.y
                && p.x < bounds.max.x
                && p.y < bounds.max.y;
            if !strictly_inside {
                particle.active = false;
            }
        }
    }

    /// Append this system's draws at `layer`.
    ///
    /// `Particle.Render` truncates the position to whole pixels and draws the source
    /// sprite scaled about its **centre** (`references/Celeste.exe.cs.d/Monocle/Particle.cs:139-166`), so the quad
    /// top-left is `floor(position) - origin_in_trim * size`. `smooth_motion` keeps the
    /// fractional position instead (`crate::settings::Settings::smooth_motion`).
    pub(crate) fn push_draws(
        &self,
        out: &mut Vec<SpriteDraw>,
        session: &Session,
        gpu: &GpuRenderer,
        layer: i32,
        smooth_motion: bool,
    ) {
        let mut resolved: [Option<ResolvedSource>; SOURCES.len()] = [None; SOURCES.len()];
        for (slot, name) in SOURCES.iter().enumerate() {
            let Some((group, sprite)) = session.atlas.sprite(name) else {
                if session.warn_once(&format!("particle-tex:{name}")) {
                    warn!(texture = %name, "particle sprite not found in atlas; skipping it");
                }
                continue;
            };
            let atlas_id = sprites::group_id(&session.atlas, group);
            let Some((tw, th)) = gpu.texture_size(atlas_id) else {
                continue;
            };
            let uv = GpuRenderer::uv_for_sprite(sprite, Vec2::from_f32s(tw as f32, th as f32));
            // The **cropped** rect, not the frame: vanilla `Particle.Render` passes
            // `Source.ClipRect` with `Source.Center` as the origin and `Size` as the scale
            // (`references/Celeste.exe.cs.d/Monocle/Particle.cs:150-155`), so a trimmed puff like
            // `smoke0` (7x6 inside an 8x8 frame) is scaled to 7*size by 6*size. Using the frame
            // size stretched every trimmed particle into a square.
            let (fw, fh) = (f32::from(sprite.w), f32::from(sprite.h));
            // `MTexture.Center` is the centre of the clipped rect in frame space, i.e.
            // `center + DrawOffset`; subtracting the frame centre instead reproduces it.
            let origin = sprites::origin_in_trim(sprite, (fw * 0.5, fh * 0.5));
            resolved[slot] = Some((atlas_id, (fw, fh), uv, origin));
        }

        for particle in &self.particles {
            if !particle.active {
                continue;
            }
            let Some((atlas_id, (fw, fh), uv, origin)) = resolved[particle.source as usize] else {
                continue;
            };
            let (px, py) = particle.position.to_f32s();
            // Vanilla `Vector2 position = new Vector2((int)Position.X, (int)Position.Y);`
            // (Monocle/Particle.cs Render): a positive position truncates the same way
            // `floor` does. `smooth_motion` keeps the fractional position.
            let (px, py) = if smooth_motion {
                (px, py)
            } else {
                (px.trunc(), py.trunc())
            };
            let (top_left, quad) =
                particle_quad((px, py), (fw, fh), origin, particle.size.to_f32());
            // `RotationModes.Random` (references/Celeste.exe.cs.d/Celeste/ParticleTypes.cs:37) sets
            // `particle.Rotation = Calc.Random.NextAngle()`. `SpriteDraw` rotates about its
            // top-left corner, so shift the anchor by the rotated half-extent to spin about
            // the centre, which is where vanilla rotates (`Source.Center`).
            let angle = particle.rotation.to_f32();
            let (sin, cos) = angle.sin_cos();
            let (hw, hh) = (quad.0 * 0.5, quad.1 * 0.5);
            let anchor = (
                top_left.0 + hw - (hw * cos - hh * sin),
                top_left.1 + hh - (hw * sin + hh * cos),
            );
            out.push(
                SpriteDraw::new(
                    atlas_id,
                    Vec2::from_f32s(anchor.0, anchor.1),
                    Vec2::from_f32s(quad.0, quad.1),
                    uv,
                )
                .with_layer(layer)
                .with_rotation(angle),
            );
        }
    }

    /// Number of live particles (tests).
    #[cfg(test)]
    pub(crate) fn alive(&self) -> usize {
        self.particles.iter().filter(|p| p.active).count()
    }
}

impl Default for ParticleSystem {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: Fx = Fx::from_bits(Fx::DT_ONE_SIXTIETH);

    /// A burst activates exactly `count` particles.
    #[test]
    fn a_burst_activates_the_requested_count() {
        let mut system = ParticleSystem::new();
        let mut bursts = vec![Burst::new(Vec2::ZERO, PI_OVER_2, 4)];
        system.emit(&mut bursts);
        assert_eq!(system.alive(), 4);
        assert!(bursts.is_empty(), "emit must drain the queue");
    }

    /// Dust spawns above the emit point (direction -Pi/2 after the PiOver2 default) and
    /// accelerates downward, expiring between 0.3 and 0.5 seconds.
    #[test]
    fn dust_rises_then_falls_and_expires() {
        let mut system = ParticleSystem::new();
        let mut bursts = vec![Burst::new(Vec2::ZERO, -PI_OVER_2, 1)];
        system.emit(&mut bursts);
        // First tick: the particle has moved upward (negative y).
        system.update(DT);
        assert!(system.particles[0].position.y < Fx::zero());
        // After 0.5s of updates every particle is gone.
        for _ in 0..30 {
            system.update(DT);
        }
        assert_eq!(system.alive(), 0);
    }

    /// The ring overwrites the oldest slot instead of growing without bound.
    #[test]
    fn the_ring_never_exceeds_its_capacity() {
        let mut system = ParticleSystem::new();
        let mut bursts = vec![Burst::new(Vec2::ZERO, PI_OVER_2, 255); 4];
        system.emit(&mut bursts);
        assert_eq!(system.alive(), MAX_PARTICLES);
    }

    /// Arrival retains only the strict interior of the 16 px inflated room.
    #[test]
    fn transition_clear_uses_inflated_bounds_and_strict_edges() {
        let mut system = ParticleSystem::new();
        system.particles[0].active = true;
        system.particles[0].position = Vec2::from_f32s(160.0, 90.0);
        system.particles[1].active = true;
        system.particles[1].position = Vec2::from_f32s(-100.0, 90.0);
        system.particles[2].active = true;
        system.particles[2].position = Vec2::from_f32s(-16.0, 90.0);
        let bounds = Rect::from_origin_size(Vec2::ZERO, Vec2::from_f32s(320.0, 180.0))
            .inflate(Fx::from_int(16));

        system.clear_outside(bounds);

        assert!(system.particles[0].active);
        assert!(!system.particles[1].active);
        assert!(
            !system.particles[2].active,
            "the edge is outside in vanilla"
        );
        assert_eq!(system.alive(), 1);
    }

    /// A trimmed puff scales by its **clip rect**, not by its frame.
    ///
    /// `smoke0` is 7x6 inside an 8x8 frame. Scaling by the frame size (as the engine used
    /// to) stretched it to a square 8x8*size, which is what made dust blocks poke past the
    /// pixel grid: a 7px-wide sprite drawn 8px wide bleeds into the neighbouring column.
    #[test]
    fn a_trimmed_puff_scales_by_its_clip_rect() {
        // smoke0 geometry from the converted atlas.
        let (position, size) = particle_quad((100.0, 50.0), (7.0, 6.0), (3.5, 3.0), 0.7);
        assert!(
            (size.0 - 4.9).abs() < 1e-4,
            "width is 7 * 0.7, got {}",
            size.0
        );
        assert!(
            (size.1 - 4.2).abs() < 1e-4,
            "height is 6 * 0.7, got {}",
            size.1
        );
        // Centred on the particle position.
        assert!((position.0 - (100.0 - 3.5 * 0.7)).abs() < 1e-4);
        assert!((position.1 - (50.0 - 3.0 * 0.7)).abs() < 1e-4);
        // The frame size must NOT be used: 8 * 0.7 = 5.6 would be visibly wider.
        assert!(
            size.0 < 5.6,
            "a 7px clip rect cannot be as wide as an 8px frame"
        );
    }

    /// CubeOut(0) = 0, CubeOut(1) = 1, and it is monotonic in between.
    #[test]
    fn cube_out_matches_the_vanilla_easing() {
        assert_eq!(cube_out(Fx::zero()), Fx::zero());
        assert_eq!(cube_out(Fx::one()), Fx::one());
        assert!(cube_out(Fx::from_ratio(1, 2)) > Fx::from_ratio(1, 2));
    }
}
