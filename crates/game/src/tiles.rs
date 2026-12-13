//! Runtime animated overlays selected by foreground tile masks.
//!
//! Vanilla selects one OverlapSprites entry after selecting a base tile
//! (references/Celeste.exe.cs.d/Celeste/Autotiler.cs:252-259). AnimatedTiles.Set
//! chooses an initial integer frame, Update adds DeltaTime / Delay, and rendering
//! truncates and wraps that frame (references/Celeste.exe.cs.d/Celeste/AnimatedTiles.cs:38-54,
//! references/Celeste.exe.cs.d/Celeste/AnimatedTiles.cs:87-105,
//! references/Celeste.exe.cs.d/Celeste/AnimatedTiles.cs:112-128).

use std::collections::{HashMap, HashSet};

use releste_map::{AnimatedTileDef, AnimatedTilesDoc, Room, Tileset, TilesetsDoc, autotiler};
use releste_math::{Fx, Rect, Vec2};
use releste_render::{Layer, atlas::SpriteAtlas, batch::SpriteDraw, gpu::GpuRenderer};
use tracing::warn;

use crate::sprites::group_id;

const TILE_SIZE: f32 = 8.0;
const WHITE: [f32; 4] = [1.0; 4];

#[derive(Debug, Clone)]
struct Animation {
    delay: Fx,
    offset: Vec2,
    origin: Vec2,
    frames: Vec<Frame>,
}

#[derive(Debug, Clone)]
struct Frame {
    atlas: u32,
    size: Vec2,
    draw_offset: Vec2,
    uv: ((f32, f32), (f32, f32)),
}

#[derive(Debug, Clone)]
struct OverlayTile {
    animation: usize,
    x: u32,
    y: u32,
    anchor: Vec2,
    layer: i32,
    frame: Fx,
}

struct LayerSpec<'a> {
    tiles: &'a Tileset,
    covered_by: Option<&'a Tileset>,
    layer: Layer,
}

/// Per-room animated tile overlays, rebuilt with the static tile batches.
///
/// Selection and initial phase use stable hashes instead of Calc.Random so a hot
/// reload does not reshuffle art. Frame advancement itself is fixed-point and
/// follows the vanilla DeltaTime / Delay rule. No animated document, missing
/// atlas frames, and invalid art parameters produce an empty runtime rather than
/// a panic.
#[derive(Debug, Default)]
pub struct AnimatedTiles {
    animations: Vec<Animation>,
    tiles: Vec<OverlayTile>,
    origin: Vec2,
    draws: Vec<SpriteDraw>,
    dirty: bool,
}

impl AnimatedTiles {
    /// Build overlays from the same tile masks used by the static tile batch.
    ///
    /// The texture-size callback has the same contract as Session::push_tiles.
    /// Foreground scenery replaces overlays just as it replaces the base tile art.
    /// Vanilla attaches SpriteOverlay only to SolidTiles, not BackgroundTiles
    /// (references/Celeste.exe.cs.d/Celeste/SolidTiles.cs:49-60 and
    /// references/Celeste.exe.cs.d/Celeste/BackgroundTiles.cs:10-24).
    pub fn build(
        doc: &AnimatedTilesDoc,
        room: &Room,
        tilesets: &TilesetsDoc,
        atlas: &SpriteAtlas,
        tex_size: &dyn Fn(u32) -> Option<(u32, u32)>,
    ) -> Self {
        if doc.animations.is_empty() {
            return Self::default();
        }

        let mut runtime = Self {
            origin: room.origin(),
            ..Self::default()
        };
        let mut by_name = HashMap::new();
        for def in &doc.animations {
            if by_name.contains_key(&def.name) {
                continue;
            }
            if let Some(animation) = Animation::compile(def, atlas, tex_size) {
                by_name.insert(def.name.clone(), runtime.animations.len());
                runtime.animations.push(animation);
            }
        }

        let mut warned = HashSet::new();
        runtime.add_layer(
            room,
            LayerSpec {
                tiles: &room.tiles,
                covered_by: Some(&room.fg_scenery),
                layer: Layer::Tiles,
            },
            tilesets,
            &by_name,
            &mut warned,
        );
        runtime.dirty = !runtime.tiles.is_empty();
        runtime
    }

    /// Advance overlays inside the camera clip rectangle, expanded by one tile.
    ///
    /// Vanilla clamps to floor(left / 8) - 1 and ceil(right / 8) + 1, then uses
    /// Frame += Engine.DeltaTime / Delay
    /// (references/Celeste.exe.cs.d/Celeste/AnimatedTiles.cs:58-105). Clip bounds
    /// round the signed Q16.16 coordinates directly; the frame step uses Fx::div
    /// truncation. Each accumulator is reduced modulo its frame cycle to prevent
    /// overflow.
    pub fn advance(&mut self, dt: Fx, clip: Rect) {
        if self.tiles.is_empty() || dt == Fx::zero() {
            return;
        }
        let mut advanced = false;
        for tile in &mut self.tiles {
            if !inside_extended_clip(tile, self.origin, clip) {
                continue;
            }
            let Some(animation) = self.animations.get(tile.animation) else {
                continue;
            };
            let Ok(frame_count) = i64::try_from(animation.frames.len()) else {
                continue;
            };
            let Some(cycle) = frame_count.checked_mul(i64::from(Fx::ONE)) else {
                continue;
            };
            if cycle <= 0 {
                continue;
            }
            let numerator = i64::from(dt.bits()) << Fx::FRACTIONAL_BITS;
            let step = numerator / i64::from(animation.delay.bits());
            let next = (i64::from(tile.frame.bits()) + step).rem_euclid(cycle);
            tile.frame = Fx::from_bits(next as i32);
            advanced = true;
        }
        if advanced {
            self.dirty = true;
        }
    }

    /// Return current sprite draws, rebuilding only after construction or a tick.
    pub fn draws(&mut self) -> &[SpriteDraw] {
        if self.dirty {
            self.rebuild_draws();
        }
        &self.draws
    }

    fn add_layer(
        &mut self,
        room: &Room,
        spec: LayerSpec<'_>,
        defs: &TilesetsDoc,
        by_name: &HashMap<String, usize>,
        warned: &mut HashSet<String>,
    ) {
        let generated = autotiler::generate_with_overlays(spec.tiles, defs);
        for overlay in generated.overlays {
            if spec
                .covered_by
                .is_some_and(|cover| cover.get(overlay.x, overlay.y).unwrap_or(0) != 0)
            {
                continue;
            }
            let Some(&animation_index) = by_name.get(&overlay.name) else {
                if warned.insert(overlay.name.clone()) {
                    warn!(
                        animation = %overlay.name,
                        "animated tile has no usable animation; skipping overlays"
                    );
                }
                continue;
            };
            let Some(animation) = self.animations.get(animation_index) else {
                continue;
            };
            let frame_count = animation.frames.len();
            let initial =
                initial_frame(&room.name, overlay.x, overlay.y, &overlay.name, frame_count);
            let Ok(initial) = i32::try_from(initial) else {
                continue;
            };
            let anchor = room.origin()
                + Vec2::from_f32s(
                    (overlay.x as f32 + 0.5) * TILE_SIZE,
                    (overlay.y as f32 + 0.5) * TILE_SIZE,
                )
                + animation.offset;
            self.tiles.push(OverlayTile {
                animation: animation_index,
                x: overlay.x,
                y: overlay.y,
                anchor,
                layer: spec.layer.value(),
                frame: Fx::from_int(initial),
            });
        }
    }

    fn rebuild_draws(&mut self) {
        self.draws.clear();
        self.draws.reserve(self.tiles.len());
        for tile in &self.tiles {
            let Some(animation) = self.animations.get(tile.animation) else {
                continue;
            };
            let Ok(frame_count) = i32::try_from(animation.frames.len()) else {
                continue;
            };
            if frame_count <= 0 {
                continue;
            }
            let index = tile.frame.floor().rem_euclid(frame_count) as usize;
            let Some(frame) = animation.frames.get(index) else {
                continue;
            };
            // AnimatedTiles.RenderAt supplies animation.Origin. MTexture.Draw
            // supplies origin - DrawOffset; the converted Sprite origin is already
            // -DrawOffset (tools/content-pipeline/src/pipeline.rs:1571-1578).
            let position = tile.anchor - animation.origin + frame.draw_offset;
            self.draws.push(
                SpriteDraw::new(frame.atlas, position, frame.size, frame.uv)
                    .with_layer(tile.layer)
                    .with_color(WHITE),
            );
        }
        self.dirty = false;
    }
}

impl Animation {
    fn compile(
        def: &AnimatedTileDef,
        atlas: &SpriteAtlas,
        tex_size: &dyn Fn(u32) -> Option<(u32, u32)>,
    ) -> Option<Self> {
        if !def.delay.is_finite()
            || def.delay <= 0.0
            || !def.offset_x.is_finite()
            || !def.offset_y.is_finite()
            || !def.origin_x.is_finite()
            || !def.origin_y.is_finite()
        {
            warn!(
                animation = %def.name,
                delay = def.delay,
                "invalid animated tile parameters; skipping animation"
            );
            return None;
        }

        let delay = Fx::from_f32(def.delay);
        if delay <= Fx::zero() {
            warn!(
                animation = %def.name,
                delay = def.delay,
                "animated tile delay is below fixed-point precision; skipping animation"
            );
            return None;
        }

        let sources: Vec<_> = atlas.sprites_with_prefix(&def.path).collect();
        if sources.is_empty() {
            warn!(
                animation = %def.name,
                path = %def.path,
                "animated tile has no consecutive atlas frames; skipping animation"
            );
            return None;
        }
        let mut frames = Vec::with_capacity(sources.len());
        for (group, sprite) in sources {
            if sprite.w <= 0 || sprite.h <= 0 {
                warn!(animation = %def.name, "animated tile frame has invalid size");
                return None;
            }
            let atlas_id = group_id(atlas, group);
            let (tw, th) = tex_size(atlas_id)?;
            if tw == 0 || th == 0 {
                return None;
            }
            let (origin_x, origin_y) = sprite.origin();
            frames.push(Frame {
                atlas: atlas_id,
                size: Vec2::from_f32s(f32::from(sprite.w), f32::from(sprite.h)),
                draw_offset: Vec2::from_f32s(-origin_x, -origin_y),
                uv: GpuRenderer::uv_for_sprite(sprite, Vec2::from_f32s(tw as f32, th as f32)),
            });
        }
        if frames.is_empty() {
            return None;
        }
        Some(Self {
            delay,
            offset: Vec2::from_f32s(def.offset_x, def.offset_y),
            origin: Vec2::from_f32s(def.origin_x, def.origin_y),
            frames,
        })
    }
}

fn floor_tile_delta(delta: Fx) -> i64 {
    let tile_bits = i64::from(Fx::ONE) * TILE_SIZE as i64;
    i64::from(delta.bits()).div_euclid(tile_bits)
}

fn ceil_tile_delta(delta: Fx) -> i64 {
    let tile_bits = i64::from(Fx::ONE) * TILE_SIZE as i64;
    -(-i64::from(delta.bits())).div_euclid(tile_bits)
}

fn inside_extended_clip(tile: &OverlayTile, origin: Vec2, clip: Rect) -> bool {
    let left = floor_tile_delta(clip.min.x - origin.x) - 1;
    let top = floor_tile_delta(clip.min.y - origin.y) - 1;
    let right = ceil_tile_delta(clip.max.x - origin.x) + 1;
    let bottom = ceil_tile_delta(clip.max.y - origin.y) + 1;
    let x = i64::from(tile.x);
    let y = i64::from(tile.y);
    x >= left && x < right && y >= top && y < bottom
}

fn initial_frame(room: &str, x: u32, y: u32, name: &str, frame_count: usize) -> usize {
    if frame_count == 0 {
        return 0;
    }
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in room
        .as_bytes()
        .iter()
        .chain(x.to_le_bytes().iter())
        .chain(y.to_le_bytes().iter())
        .chain(name.as_bytes().iter())
    {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    (hash % frame_count as u64) as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use releste_map::{MaskEntry, TilesetDef};
    use releste_render::atlas::{AtlasDescriptor, Sprite, TextureGroup, TextureKind};
    use std::{collections::BTreeMap, path::Path};

    fn animation(name: &str, delay: f32) -> AnimatedTileDef {
        AnimatedTileDef {
            name: name.into(),
            path: "overlay".into(),
            delay,
            offset_x: 1.0,
            offset_y: 2.0,
            origin_x: 3.0,
            origin_y: 4.0,
        }
    }

    fn atlas() -> SpriteAtlas {
        let sprites = [0, 1, 2, 4]
            .into_iter()
            .map(|index| Sprite {
                name: format!("overlay{index}"),
                x: index * 8,
                y: 0,
                w: 8,
                h: 8,
                origin_x: 1,
                origin_y: 2,
                frame_w: 8,
                frame_h: 8,
                source: None,
            })
            .collect();
        SpriteAtlas::new(
            AtlasDescriptor {
                name: "Gameplay".into(),
                version: 1,
                links: vec![],
                textures: vec![TextureGroup {
                    name: "gameplay".into(),
                    kind: TextureKind::Png,
                    source: "gameplay.png".into(),
                    width: Some(64),
                    height: Some(64),
                    sprites,
                }],
            },
            Path::new("."),
        )
    }

    fn defs(sprites: Vec<String>) -> TilesetsDoc {
        TilesetsDoc {
            tilesets: BTreeMap::from([(
                "3".into(),
                TilesetDef {
                    path: "tilesets/snow".into(),
                    masks: vec![MaskEntry {
                        mask: [2, 0, 2, 1, 1, 1, 2, 1, 2],
                        tiles: vec![(0, 0)],
                        sprites,
                    }],
                    center: vec![(0, 2)],
                    padding: vec![(0, 3)],
                    ignores: vec![],
                },
            )]),
        }
    }

    fn room() -> Room {
        let mut room = Room {
            name: "animated-test".into(),
            ..Room::default()
        };
        room.tiles = Tileset::new("Gameplay", 3, 3);
        for x in 0..3 {
            room.tiles.set(x, 2, 3);
        }
        room
    }

    fn build_runtime(doc: &AnimatedTilesDoc, room: &Room, defs: &TilesetsDoc) -> AnimatedTiles {
        AnimatedTiles::build(doc, room, defs, &atlas(), &|_| Some((64, 64)))
    }

    fn room_clip() -> Rect {
        Rect::from_origin_size(Vec2::ZERO, Vec2::from_f32s(24.0, 24.0))
    }

    #[test]
    fn mask_overlays_are_produced_and_scenery_replaces_them() {
        let doc = AnimatedTilesDoc {
            animations: vec![animation("glow", 0.1)],
        };
        let defs = defs(vec!["glow".into()]);
        let mut room = room();
        let mut runtime = build_runtime(&doc, &room, &defs);
        assert_eq!(runtime.tiles.len(), 3);
        assert_eq!(runtime.draws().len(), 3);

        room.fg_scenery = Tileset::new("Gameplay", 3, 3);
        room.fg_scenery.set(1, 2, 1);
        let mut runtime = build_runtime(&doc, &room, &defs);
        assert_eq!(runtime.tiles.len(), 2);
        assert_eq!(runtime.draws().len(), 2);
        assert!(
            runtime
                .tiles
                .iter()
                .all(|tile| tile.layer == Layer::Tiles.value())
        );
    }

    #[test]
    fn background_tiles_do_not_produce_animated_overlays() {
        let doc = AnimatedTilesDoc {
            animations: vec![animation("glow", 0.1)],
        };
        let defs = defs(vec!["glow".into()]);
        let mut room = room();
        room.tiles = Tileset::new("Gameplay", 3, 3);
        room.bg = Tileset::new("Gameplay", 3, 3);
        for x in 0..3 {
            room.bg.set(x, 2, 3);
        }
        let mut runtime = build_runtime(&doc, &room, &defs);
        assert!(runtime.tiles.is_empty());
        assert!(runtime.draws().is_empty());
    }

    #[test]
    fn consecutive_frames_advance_at_sixty_hz_with_fx() {
        let doc = AnimatedTilesDoc {
            animations: vec![animation("glow", 0.1)],
        };
        let defs = defs(vec!["glow".into()]);
        let mut runtime = build_runtime(&doc, &room(), &defs);
        runtime.tiles[0].frame = Fx::zero();
        runtime.dirty = true;

        // Atlas frame order is 0, 1, 2; the nonconsecutive overlay4 is not a frame
        // (references/Celeste.exe.cs.d/Monocle/Atlas.cs:324-342).
        assert_eq!(runtime.animations[0].frames.len(), 3);
        assert_eq!(runtime.draws()[0].uv_min, (0.0, 0.0));
        let dt = Fx::from_ratio(1, 60);
        for _ in 0..6 {
            runtime.advance(dt, room_clip());
        }
        assert_eq!(runtime.draws()[0].uv_min, (0.0, 0.0));
        runtime.advance(dt, room_clip());
        assert_eq!(runtime.draws()[0].uv_min, (0.125, 0.0));
        for _ in 0..6 {
            runtime.advance(dt, room_clip());
        }
        assert_eq!(runtime.draws()[0].uv_min, (0.25, 0.0));
        for _ in 0..6 {
            runtime.advance(dt, room_clip());
        }
        assert_eq!(runtime.draws()[0].uv_min, (0.0, 0.0));
    }

    #[test]
    fn only_camera_clip_plus_one_tile_advances() {
        let doc = AnimatedTilesDoc {
            animations: vec![animation("glow", 1.0 / 60.0)],
        };
        let defs = defs(vec!["glow".into()]);
        let mut runtime = build_runtime(&doc, &room(), &defs);
        for tile in &mut runtime.tiles {
            tile.frame = Fx::zero();
        }
        let dt = Fx::from_ratio(1, 60);
        let size = Vec2::from_f32s(8.0, 8.0);

        runtime.advance(
            dt,
            Rect::from_origin_size(Vec2::from_f32s(-64.0, -64.0), size),
        );
        assert!(runtime.tiles.iter().all(|tile| tile.frame == Fx::zero()));

        // The overlays occupy row 2. With bottom = 8, ceil(8 / 8) + 1 = 2
        // is the exclusive bound, so row 2 remains frozen.
        runtime.advance(dt, Rect::from_origin_size(Vec2::ZERO, size));
        assert!(runtime.tiles.iter().all(|tile| tile.frame == Fx::zero()));

        // With right = bottom = 16, the exclusive bounds become 3, including
        // column and row 2 through the vanilla one-tile extension.
        runtime.advance(
            dt,
            Rect::from_origin_size(Vec2::ZERO, Vec2::from_f32s(16.0, 16.0)),
        );
        assert!(runtime.tiles.iter().all(|tile| tile.frame == Fx::one()));

        for tile in &mut runtime.tiles {
            tile.frame = Fx::zero();
        }
        // left = 16 gives floor(16 / 8) - 1 = 1: column 0 is outside,
        // while columns 1 and 2 advance.
        runtime.advance(
            dt,
            Rect::from_origin_size(Vec2::from_f32s(16.0, 16.0), size),
        );
        let frame_at = |x| {
            runtime
                .tiles
                .iter()
                .find(|tile| tile.x == x)
                .expect("test overlay exists")
                .frame
        };
        assert_eq!(frame_at(0), Fx::zero());
        assert_eq!(frame_at(1), Fx::one());
        assert_eq!(frame_at(2), Fx::one());
    }

    #[test]
    fn clip_rounding_preserves_negative_subtile_coordinates() {
        assert_eq!(floor_tile_delta(Fx::from_bits(-1)), -1);
        assert_eq!(floor_tile_delta(Fx::from_bits(-8 * Fx::ONE - 1)), -2);
        assert_eq!(ceil_tile_delta(Fx::from_bits(1)), 1);
        assert_eq!(ceil_tile_delta(Fx::from_bits(-1)), 0);
        assert_eq!(ceil_tile_delta(Fx::from_bits(8 * Fx::ONE)), 1);
    }

    #[test]
    fn no_animated_document_is_a_noop() {
        let defs = defs(vec!["glow".into()]);
        let mut runtime = build_runtime(&AnimatedTilesDoc::default(), &room(), &defs);
        runtime.advance(Fx::from_ratio(1, 60), room_clip());
        assert!(runtime.draws().is_empty());
    }

    #[test]
    fn vanilla_offset_origin_and_draw_offset_are_applied() {
        let doc = AnimatedTilesDoc {
            animations: vec![animation("glow", 0.1)],
        };
        let defs = defs(vec!["glow".into()]);
        let mut room = room();
        room.bounds.x = 16.0;
        room.bounds.y = 24.0;
        let mut runtime = build_runtime(&doc, &room, &defs);
        let draw = runtime.draws()[0];
        // Tile (0,2): room origin + cell center + animation offset
        // - animation origin - sprite origin.
        assert_eq!(draw.position.x, Fx::from_int(17));
        assert_eq!(draw.position.y, Fx::from_int(40));
    }
}
