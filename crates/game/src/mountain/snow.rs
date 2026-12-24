//! Vanilla HiresSnow particle + scrolling atmospheric overlay.
//!
//! Source: references/Celeste.exe.cs.d/Celeste/HiresSnow.cs:1-135,
//! Monocle/MTexture.cs:45-120,145-154,236-244, Monocle/Atlas.cs:199-230.

use releste_math::{Fx, Vec2};
use releste_render::{GpuRenderer, SpriteBatch, SpriteDraw};

use super::SNOWFLAKE_TEXTURE_ID;
use super::texture::{self, Texture};

const PARTICLE_COUNT: usize = 50;
const OVERLAY_ALPHA: f32 = 0.45;
/// Vanilla Engine.Width / Engine.Height (Celeste.cs:63, Engine.cs:107-108): the
/// virtual resolution is 1920x1080, so HiresSnow particles live in that space.
const VIRTUAL_W: f32 = 1920.0;
const VIRTUAL_H: f32 = 1080.0;
/// Base (320x180) units per virtual pixel, i.e. 1 / 6 (Engine.ScreenMatrix).
const BASE_PER_VIRTUAL: f32 = super::BASE_W / VIRTUAL_W;
const OVERLAY_W: f32 = 1920.0;
const OVERLAY_H: f32 = 1080.0;
/// Vanilla `OVR.Atlas["snow"].GetSubtexture(1, 1, 254, 254)`:
/// ClipRect = (1,1)-(134,126), Center - DrawOffset = (128,128) - (59,68) = (69,60).
const SNOW_W: f32 = 134.0;
const SNOW_H: f32 = 126.0;
const SNOW_ORIGIN_X: f32 = 69.0;
const SNOW_ORIGIN_Y: f32 = 60.0;

struct Particle {
    scale: f32,
    speed: f32,
    position: Vec2,
    sin: f32,
    rotation: f32,
    color: [f32; 4],
}

impl Particle {
    /// HiresSnow.cs:16-43: `num = rand^4`, Scale = Map(num,0,1,.05,.8),
    /// Speed = Scale * Range(2500,5000), Color = Lerp(White, Transparent, num*.8).
    fn reset(&mut self, rng: &mut Rng, scatter: bool) {
        let num = rng.next().powi(4);
        self.scale = 0.05 + num * 0.75;
        self.speed = self.scale * rng.range(2500.0, 5000.0);
        self.position = if scatter {
            Vec2::from_f32s(rng.next() * VIRTUAL_W, rng.next() * VIRTUAL_H)
        } else {
            Vec2::from_f32s(VIRTUAL_W + 128.0, rng.next() * VIRTUAL_H)
        };
        self.sin = rng.next() * std::f32::consts::TAU;
        self.rotation = rng.next() * std::f32::consts::TAU;
        let fade = num * 0.8;
        self.color = [1.0 - fade, 1.0 - fade, 1.0 - fade, 1.0 - fade];
    }
}

/// Small deterministic PRNG so the snow looks like vanilla without an external RNG crate.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f32 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 40) as u32 as f32) / (1u32 << 24) as f32
    }

    fn range(&mut self, min: f32, max: f32) -> f32 {
        min + (max - min) * self.next()
    }
}

/// Runtime state of the snow overlay and its 50 particles.
pub struct HiresSnow {
    overlay: Option<Texture>,
    flake: Option<Texture>,
    particles: Vec<Particle>,
    timer: f32,
}

impl HiresSnow {
    /// Load the Overworld `overlay.data` and `snow.data` payloads.
    pub fn load(resource_root: &std::path::Path) -> Self {
        let dir = resource_root.join("atlas/Overworld/Overworld");
        let load_tex = |name: &str| match std::fs::read(dir.join(name)) {
            Ok(bytes) => match texture::decode(&bytes) {
                Ok(t) => Some(t),
                Err(e) => {
                    tracing::warn!(error = %e, name, "overworld snow texture decode failed");
                    None
                }
            },
            Err(e) => {
                tracing::warn!(error = %e, name, "overworld snow texture read failed");
                None
            }
        };
        let overlay = load_tex("overlay.data");
        let flake = load_tex("snow.data");
        let mut rng = Rng(0x5EED_C0DE_1234_5678);
        let mut particles = Vec::with_capacity(PARTICLE_COUNT);
        for _ in 0..PARTICLE_COUNT {
            let mut p = Particle {
                scale: 0.0,
                speed: 0.0,
                position: Vec2::ZERO,
                sin: 0.0,
                rotation: 0.0,
                color: [1.0; 4],
            };
            p.reset(&mut rng, true);
            particles.push(p);
        }
        Self {
            overlay,
            flake,
            particles,
            timer: 0.0,
        }
    }

    /// Decoded overlay texture (1920x1080 RGBA8).
    pub fn overlay(&self) -> Option<&Texture> {
        self.overlay.as_ref()
    }

    /// Decoded snowflake texture (134x126 RGBA8).
    pub fn flake(&self) -> Option<&Texture> {
        self.flake.as_ref()
    }

    /// HiresSnow.cs:88-102: advance particles with `Direction = (-1, 0)` and timer.
    pub fn update(&mut self, dt: f32) {
        for p in &mut self.particles {
            p.position.x -= Fx::from_f32(p.speed * dt);
            p.position.y += Fx::from_f32(p.sin.sin() * 100.0 * dt);
            p.sin += dt;
            if p.position.x < Fx::from_f32(-128.0)
                || p.position.x > Fx::from_f32(VIRTUAL_W + 128.0)
                || p.position.y < Fx::from_f32(-128.0)
                || p.position.y > Fx::from_f32(VIRTUAL_H + 128.0)
            {
                p.reset(
                    &mut Rng(0x9E37_79B9_7F4A_7C15
                        ^ (p.position.x.bits() as u32 as u64)
                        ^ ((p.position.y.bits() as u32 as u64) << 32)),
                    false,
                );
            }
        }
        self.timer += dt;
    }

    /// HiresSnow.cs:104-134: additive snowflakes followed by the scrolling overlay.
    pub fn render(&self, batch: &mut SpriteBatch, layer: i32) {
        if self.flake.is_some() {
            // MTexture.GetSubtexture(1, 1, 254, 254) clamps the source rect to the
            // 134x126 texture, so the whole texture is drawn
            // (references/Celeste.exe.cs.d/Monocle/MTexture.cs:145-154).
            let uv = ((0.0, 0.0), (1.0, 1.0));
            for p in &self.particles {
                // MTexture.DrawCentered draws the 134x126 source rect with origin
                // Center - DrawOffset = (69, 60) (MTexture.cs:236-244), scaled by
                // `scale` in 1920x1080 virtual space; Engine.ScreenMatrix maps that
                // to the 320x180 base grid by a factor of 1/6.
                let size = Vec2::from_f32s(
                    SNOW_W * p.scale * BASE_PER_VIRTUAL,
                    SNOW_H * p.scale * BASE_PER_VIRTUAL,
                );
                let pos = Vec2::from_f32s(
                    (p.position.x.to_f32() - SNOW_ORIGIN_X * p.scale) * BASE_PER_VIRTUAL,
                    (p.position.y.to_f32() - SNOW_ORIGIN_Y * p.scale) * BASE_PER_VIRTUAL,
                );
                let origin = Vec2::from_f32s(
                    SNOW_ORIGIN_X * p.scale * BASE_PER_VIRTUAL,
                    SNOW_ORIGIN_Y * p.scale * BASE_PER_VIRTUAL,
                );
                let _ = batch.push(
                    SpriteDraw::new(SNOWFLAKE_TEXTURE_ID, pos, size, uv)
                        .with_color(p.color)
                        .with_rotation(p.rotation)
                        .with_origin(origin)
                        .with_additive(true)
                        .with_screen(true)
                        .with_layer(layer),
                );
            }
        }
        if self.overlay.is_some() {
            // HiresSnow.cs:132-135: overlay drawn with a scrolling 1920x1080 source rect
            // at Vector2.Zero; ScreenMatrix maps it to the full 320x180 game area.
            let u0 = (self.timer * 32.0 % OVERLAY_W) / OVERLAY_W;
            let v0 = (self.timer * 20.0 % OVERLAY_H) / OVERLAY_H;
            let _ = batch.push(
                SpriteDraw::new(
                    GpuRenderer::SNOW_OVERLAY_TEXTURE_ID,
                    Vec2::ZERO,
                    Vec2::from_f32s(super::BASE_W, super::BASE_H),
                    ((u0, v0), (u0 + 1.0, v0 + 1.0)),
                )
                .with_color([OVERLAY_ALPHA, OVERLAY_ALPHA, OVERLAY_ALPHA, OVERLAY_ALPHA])
                .with_additive(true)
                .with_screen(true)
                .with_layer(layer + 1),
            );
        }
    }
}
