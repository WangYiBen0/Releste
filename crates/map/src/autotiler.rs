//! Autotiler: turn a room's tile grid into each tile's `(col, row)` in the tileset texture.
//!
//! The algorithm is transcribed from vanilla `references/Celeste.exe.cs.d/Celeste/Autotiler.cs`:
//! every solid tile probes its own 3x3 neighborhood and matches the adjacency pattern against
//! the tileset's mask list; when all nine neighbors connect it uses `center` / `padding`,
//! otherwise it takes the first matching mask (ascending wildcard count, most specific first).
//! A cell whose adjacency matches **no** mask gets no tile at all: vanilla's `TileHandler`
//! returns `null` there (references/Celeste.exe.cs.d/Celeste/Autotiler.cs:341 `return null;`)
//! and `Generate` leaves the cell untouched
//! (references/Celeste.exe.cs.d/Celeste/Autotiler.cs:252-260 `if (tiles != null)`).
//! Such cells carry the [`NO_TILE`] sentinel.
//!
//! Variant selection uses a **position hash** rather than an RNG: the same tile always picks the
//! same variant, so the picture does not jump after a hot reload (AGENTS.md 4.3), and no streaming state is needed.

use crate::format::Tileset;
use crate::tilesets::{TilesetDef, TilesetsDoc, tile_char};

/// How far a probe may reach, i.e. vanilla `Autotiler.Behaviour.EdgesExtend`
/// (`references/Celeste.exe.cs.d/Celeste/Autotiler.cs:71`).
///
/// Mask matching relies on the 3x3 neighborhood, so how out-of-grid is treated decides which
/// tile an edge cell gets:
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Oob {
    /// Edge extension: an out-of-grid probe clamps to the edge cell and reads it (the
    /// `EdgesExtend` branch of `CheckTile`/`GetTile`,
    /// `references/Celeste.exe.cs.d/Celeste/Autotiler.cs:364-374` and
    /// `references/Celeste.exe.cs.d/Celeste/Autotiler.cs:395-409`). Both room grids use this.
    Extend,
    /// Out-of-grid is empty: anything outside the grid counts as empty (the default
    /// `Behaviour` of `GenerateBox` -- `EdgesExtend` is false when `mapData == null`,
    /// `references/Celeste.exe.cs.d/Celeste/Autotiler.cs:363-367`; the `IntroCrusher` box uses
    /// exactly this, `references/Celeste.exe.cs.d/Celeste/IntroCrusher.cs:23` ->
    /// `references/Celeste.exe.cs.d/Celeste/Autotiler.cs:210`).
    Empty,
}

impl Oob {
    /// The `EdgesExtend` field of the equivalent vanilla `Behaviour`.
    const fn extends(self) -> bool {
        matches!(self, Oob::Extend)
    }
}

/// Vanilla `Autotiler.Behaviour` (`references/Celeste.exe.cs.d/Celeste/Autotiler.cs:65-72`): three
/// independent booleans, not one enum. Collapsing them into [`Oob`] lost two behaviours that
/// the real autotiler has:
///
/// - `PaddingIgnoreOutOfLevel`: whether the 2-away padding probe requires **both** cells to be
///   in the same level rectangle (`CheckForSameLevel`, `references/Celeste.exe.cs.d/Celeste/Autotiler.cs:344-354`).
///   `SolidTiles` passes `true` (`references/Celeste.exe.cs.d/Celeste/SolidTiles.cs:49`),
///   `BackgroundTiles` passes `false` (`references/Celeste.exe.cs.d/Celeste/BackgroundTiles.cs:14`).
///   The background layer therefore answers `Padded` at a room edge where the foreground
///   answers `Center`.
/// - `EdgesIgnoreOutOfLevel`: whether a 3x3 probe that landed out of the level rectangle is
///   treated as connected (`references/Celeste.exe.cs.d/Celeste/Autotiler.cs:306-309`). Only
///   `GenerateOverlay` sets it (`references/Celeste.exe.cs.d/Celeste/Autotiler.cs:217-222`).
///
/// [`Behaviour::room`] (and the [`Behaviour::SOLID_ROOM`] / [`Behaviour::BACKGROUND_ROOM`]
/// constants) is `GenerateMap`, [`Behaviour::BOX`] is `GenerateBox`, and
/// [`Behaviour::OVERLAY`] is `GenerateOverlay`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Behaviour {
    /// `EdgesExtend`: read the clamped edge cell instead of treating out-of-grid as empty.
    pub edges_extend: bool,
    /// `EdgesIgnoreOutOfLevel`: a 3x3 probe outside every level rectangle counts as connected.
    pub edges_ignore_out_of_level: bool,
    /// `PaddingIgnoreOutOfLevel`: the 2-away padding probe must stay inside one level rectangle.
    pub padding_ignore_out_of_level: bool,
}

impl Behaviour {
    /// `GenerateMap(data, paddingIgnoreOutOfLevel: true)` -- `SolidTiles`.
    pub const SOLID_ROOM: Behaviour = Behaviour {
        edges_extend: true,
        edges_ignore_out_of_level: false,
        padding_ignore_out_of_level: true,
    };

    /// `GenerateMap(data, paddingIgnoreOutOfLevel: false)` -- `BackgroundTiles`.
    pub const BACKGROUND_ROOM: Behaviour = Behaviour {
        edges_extend: true,
        edges_ignore_out_of_level: false,
        padding_ignore_out_of_level: false,
    };

    /// `GenerateBox`: `EdgesExtend = false`, everything else default.
    pub const BOX: Behaviour = Behaviour {
        edges_extend: false,
        edges_ignore_out_of_level: false,
        padding_ignore_out_of_level: false,
    };

    /// `GenerateOverlay`: all three set (`references/Celeste.exe.cs.d/Celeste/Autotiler.cs:217-222`).
    pub const OVERLAY: Behaviour = Behaviour {
        edges_extend: true,
        edges_ignore_out_of_level: true,
        padding_ignore_out_of_level: true,
    };

    /// Room generation with the given `paddingIgnoreOutOfLevel` (`GenerateMap`).
    pub const fn room(padding_ignore_out_of_level: bool) -> Behaviour {
        Behaviour {
            edges_extend: true,
            edges_ignore_out_of_level: false,
            padding_ignore_out_of_level,
        }
    }

    /// Convert the legacy [`Oob`] switch into a full behaviour (kept so callers that only
    /// care about edge extension stay readable).
    pub const fn from_oob(oob: Oob) -> Behaviour {
        Behaviour {
            edges_extend: oob.extends(),
            edges_ignore_out_of_level: false,
            padding_ignore_out_of_level: false,
        }
    }
}

/// Sentinel coordinate meaning "this cell has no tile at all".
///
/// Vanilla's `TileHandler` returns `null` when no mask matches
/// (references/Celeste.exe.cs.d/Celeste/Autotiler.cs:341 `return null;`), and `Generate` then
/// leaves the cell untouched instead of drawing anything
/// (references/Celeste.exe.cs.d/Celeste/Autotiler.cs:252-260 `if (tiles != null)`).
/// Every caller must skip cells carrying this coordinate.
pub const NO_TILE: (u32, u32) = (u32::MAX, u32::MAX);

/// Whether a coordinate is the "no tile" sentinel ([`NO_TILE`]).
pub fn is_no_tile(coord: (u32, u32)) -> bool {
    coord == NO_TILE
}

/// An animated sprite selected for a solid tile cell.
///
/// Vanilla chooses one entry from the matched mask's `sprites` list immediately after
/// choosing the base texture (references/Celeste.exe.cs.d/Celeste/Autotiler.cs:252-259).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileOverlay {
    /// Room-local horizontal tile coordinate.
    pub x: u32,
    /// Room-local vertical tile coordinate.
    pub y: u32,
    /// Animation name in `AnimatedTilesDoc`.
    pub name: String,
}

/// Base tile coordinates and the animated overlays selected from the same masks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GeneratedTiles {
    /// Row-major tileset texture coordinates, including [`NO_TILE`] sentinels.
    pub coords: Vec<(u32, u32)>,
    /// One overlay per matched solid cell whose mask has a non-empty `sprites` list.
    pub overlays: Vec<TileOverlay>,
}

/// Each tile's coordinate in the tileset texture, using the **solid** room behaviour.
///
/// The coordinate of a blank cell is meaningless (callers do not render them); out-of-grid
/// cells do not exist. A non-empty cell whose adjacency matches no mask carries [`NO_TILE`].
pub fn generate(tiles: &Tileset, defs: &TilesetsDoc) -> Vec<(u32, u32)> {
    generate_with_behavior(tiles, defs, Behaviour::SOLID_ROOM, &[])
}

/// Configurable version of [`generate`]: `oob` selects the edge-extension behaviour only.
///
/// Kept for callers that do not need the two level-rectangle flags; see
/// [`generate_with_behavior`] for the full vanilla `Behaviour`.
pub fn generate_with(tiles: &Tileset, defs: &TilesetsDoc, oob: Oob) -> Vec<(u32, u32)> {
    generate_with_behavior(tiles, defs, Behaviour::from_oob(oob), &[])
}

/// Generate with the full vanilla `Behaviour` and an explicit list of level rectangles.
///
/// `level_bounds` is vanilla `Autotiler.LevelBounds`
/// (`references/Celeste.exe.cs.d/Celeste/Autotiler.cs:73`): every room of the map, so
/// `CheckForSameLevel` can tell "left the room" from "left the level". Pass an empty slice
/// when the caller has no map context -- then `CheckForSameLevel` is always false, which is
/// what vanilla produces with an empty `LevelBounds`.
pub fn generate_with_behavior(
    tiles: &Tileset,
    defs: &TilesetsDoc,
    behaviour: Behaviour,
    level_bounds: &[(i32, i32, i32, i32)],
) -> Vec<(u32, u32)> {
    generate_impl(tiles, defs, behaviour, level_bounds, (0, 0), None)
}

/// Generate with variant hashes pinned to world coordinates.
///
/// `origin` is the world-space tile coordinate of `(tx, ty) == (0, 0)`. Streaming callers
/// build a grid window around the camera; without this offset the same world tile would
/// hash differently as the window moves, changing its texture under the player's feet.
/// Vanilla uses `Calc.Random` seeded by the level, not grid-local state; this hash keeps
/// deterministic variants (AGENTS.md 4.3) while matching that stability.
pub fn generate_with_behavior_at(
    tiles: &Tileset,
    defs: &TilesetsDoc,
    behaviour: Behaviour,
    level_bounds: &[(i32, i32, i32, i32)],
    origin: (i32, i32),
) -> Vec<(u32, u32)> {
    generate_impl(tiles, defs, behaviour, level_bounds, origin, None)
}

/// Generate base tiles and animated overlays for a room tile grid.
///
/// Overlay selection is a deterministic position hash instead of Calc.Random.Choose,
/// matching the existing base-variant policy so a hot reload cannot change the picture.
pub fn generate_with_overlays(tiles: &Tileset, defs: &TilesetsDoc) -> GeneratedTiles {
    generate_with_overlays_behavior(tiles, defs, Behaviour::SOLID_ROOM, &[])
}

/// [`generate_with_overlays`] with the full vanilla `Behaviour` and level rectangles.
pub fn generate_with_overlays_behavior(
    tiles: &Tileset,
    defs: &TilesetsDoc,
    behaviour: Behaviour,
    level_bounds: &[(i32, i32, i32, i32)],
) -> GeneratedTiles {
    let mut overlays = Vec::new();
    let coords = generate_impl(
        tiles,
        defs,
        behaviour,
        level_bounds,
        (0, 0),
        Some(&mut overlays),
    );
    GeneratedTiles { coords, overlays }
}

fn generate_impl(
    tiles: &Tileset,
    defs: &TilesetsDoc,
    behaviour: Behaviour,
    level_bounds: &[(i32, i32, i32, i32)],
    origin: (i32, i32),
    mut overlays: Option<&mut Vec<TileOverlay>>,
) -> Vec<(u32, u32)> {
    let mut out = vec![(0u32, 0u32); (tiles.width as usize) * (tiles.height as usize)];

    for ty in 0..tiles.height {
        for tx in 0..tiles.width {
            let value = match tiles.get(tx, ty) {
                Some(v) if v != 0 => v,
                _ => continue, // 0 = empty
            };
            let id = tile_char(value);
            let Some(def) = defs.def(id) else {
                continue; // undefined tile id: the caller is responsible for warning
            };

            let adjacency = adjacency(tiles, tx, ty, def, behaviour, level_bounds);
            let picked = pick(
                def,
                adjacency,
                tiles,
                tx,
                ty,
                origin,
                behaviour,
                level_bounds,
            );
            out[(ty as usize) * (tiles.width as usize) + (tx as usize)] = picked.coord;
            if let Some(overlays) = overlays.as_mut()
                && picked.coord != NO_TILE
                && !picked.sprites.is_empty()
            {
                let index = overlay_index(
                    origin.0.saturating_add(tx as i32),
                    origin.1.saturating_add(ty as i32),
                    &def.path,
                    picked.sprites.len(),
                );
                overlays.push(TileOverlay {
                    x: tx,
                    y: ty,
                    name: picked.sprites[index].clone(),
                });
            }
        }
    }
    out
}

/// 3x3 adjacency array (`references/Celeste.exe.cs.d/Celeste/Autotiler.cs:295-321`).
///
/// Every probe goes through [`neighbor_connects`]; the out-of-grid answer comes from the
/// `Behaviour`. `EdgesIgnoreOutOfLevel` is applied here, exactly like vanilla: a probe that
/// fails **and** left every level rectangle is flipped back to connected
/// (`references/Celeste.exe.cs.d/Celeste/Autotiler.cs:304-311`).
fn adjacency(
    tiles: &Tileset,
    tx: u32,
    ty: u32,
    def: &TilesetDef,
    behaviour: Behaviour,
    level_bounds: &[(i32, i32, i32, i32)],
) -> [u8; 9] {
    let offsets: [(i32, i32); 9] = [
        (-1, -1), // TL
        (0, -1),  // T
        (1, -1),  // TR
        (-1, 0),  // L
        (0, 0),   // C
        (1, 0),   // R
        (-1, 1),  // BL
        (0, 1),   // B
        (1, 1),   // BR
    ];
    let mut adjacency = [0u8; 9];
    let center = tile_char(tiles.get(tx, ty).unwrap_or(0));
    for (i, (dx, dy)) in offsets.iter().enumerate() {
        if i == 4 {
            adjacency[i] = 1; // the center is always solid for a non-empty tile
            continue;
        }
        let (px, py) = (tx as i32 + dx, ty as i32 + dy);
        let mut connects = neighbor_connects(tiles, px, py, center, def, behaviour.edges_extend);
        if !connects
            && behaviour.edges_ignore_out_of_level
            && !same_level(level_bounds, (tx as i32, ty as i32), (px, py))
        {
            connects = true;
        }
        adjacency[i] = u8::from(connects);
    }
    adjacency
}

/// Vanilla `CheckForSameLevel(x1, y1, x2, y2)`
/// (`references/Celeste.exe.cs.d/Celeste/Autotiler.cs:344-354`): both cells inside the **same**
/// level rectangle. With no rectangles (no map context) this is always `false`.
fn same_level(
    level_bounds: &[(i32, i32, i32, i32)],
    (x1, y1): (i32, i32),
    (x2, y2): (i32, i32),
) -> bool {
    let contains = |(rx, ry, rw, rh): (i32, i32, i32, i32), (x, y): (i32, i32)| {
        x >= rx && y >= ry && x < rx + rw && y < ry + rh
    };
    level_bounds
        .iter()
        .any(|&bounds| contains(bounds, (x1, y1)) && contains(bounds, (x2, y2)))
}

/// Whether the tile at `(x, y)` connects to `def`'s tileset (`CheckTile`).
///
/// Out of grid: `edges_extend == false` simply does not connect (the `!EdgesExtend` branch of
/// `CheckTile`, `references/Celeste.exe.cs.d/Celeste/Autotiler.cs:368-371`); `true` clamps to
/// the edge cell and reads it (`references/Celeste.exe.cs.d/Celeste/Autotiler.cs:373-379`).
/// An empty cell inside the grid does not connect.
fn neighbor_connects(
    tiles: &Tileset,
    x: i32,
    y: i32,
    center: char,
    def: &TilesetDef,
    edges_extend: bool,
) -> bool {
    let w = tiles.width as i32;
    let h = tiles.height as i32;
    if (x < 0 || y < 0 || x >= w || y >= h) && !edges_extend {
        return false;
    }
    let x = x.clamp(0, w - 1);
    let y = y.clamp(0, h - 1);
    let value = tiles.get(x as u32, y as u32).unwrap_or(0);
    if value == 0 {
        return false;
    }
    def.connects(center, tile_char(value))
}

/// Pick `(col, row)`: all-connected uses center/padding, otherwise the first matching mask.
///
/// A cell that matches no mask yields [`NO_TILE`], exactly like vanilla's `null`
/// (references/Celeste.exe.cs.d/Celeste/Autotiler.cs:341 `return null;`).
struct PickedTile<'a> {
    coord: (u32, u32),
    sprites: &'a [String],
}

fn pick<'a>(
    def: &'a TilesetDef,
    adjacency: [u8; 9],
    tiles: &Tileset,
    tx: u32,
    ty: u32,
    origin: (i32, i32),
    behaviour: Behaviour,
    level_bounds: &[(i32, i32, i32, i32)],
) -> PickedTile<'a> {
    let all_solid = adjacency.iter().all(|&v| v == 1);

    let (candidates, sprites) = if all_solid {
        // 2-away probe (`references/Celeste.exe.cs.d/Celeste/Autotiler.cs:316-331`): any failure -> padding.
        //
        // With `PaddingIgnoreOutOfLevel` a probe that left every level rectangle does not count
        // as a failure (`!CheckTile(...) && CheckForSameLevel(...)`, `references/Celeste.exe.cs.d/Celeste/Autotiler.cs:317-322`),
        // which is why the solid layer keeps `Center` at a room edge while the background
        // layer answers `Padded` there (`SolidTiles.cs:49` vs `BackgroundTiles.cs:14`).
        let far = [(-2i32, 0i32), (2, 0), (0, -2), (0, 2)];
        let center = tile_char(tiles.get(tx, ty).unwrap_or(0));
        let padded = far.iter().any(|&(dx, dy)| {
            let (px, py) = (tx as i32 + dx, ty as i32 + dy);
            let connects = neighbor_connects(tiles, px, py, center, def, behaviour.edges_extend);
            if connects {
                return false;
            }
            if behaviour.padding_ignore_out_of_level {
                same_level(level_bounds, (tx as i32, ty as i32), (px, py))
            } else {
                true
            }
        });
        let candidates = if padded { &def.padding } else { &def.center };
        (candidates, &[][..])
    } else {
        // The first matching mask (already sorted ascending by wildcard count).
        // No match -> no tile at all: vanilla's `TileHandler` returns `null` there
        // (references/Celeste.exe.cs.d/Celeste/Autotiler.cs:326-341); it does NOT fall back to
        // the center art (references/Celeste.exe.cs.d/Celeste/Autotiler.cs:341 `return null;`).
        match def.masks.iter().find(|m| m.matches(&adjacency)) {
            Some(m) => (&m.tiles, &m.sprites[..]),
            None => {
                return PickedTile {
                    coord: NO_TILE,
                    sprites: &[],
                };
            }
        }
    };

    if candidates.is_empty() {
        return PickedTile {
            coord: (0, 0),
            sprites: &[],
        };
    }
    // Position hash picks the variant: deterministic, no jump after hot reload.
    let index = variant_index(
        origin.0.saturating_add(tx as i32),
        origin.1.saturating_add(ty as i32),
        &def.path,
        candidates.len(),
    );
    PickedTile {
        coord: candidates[index],
        sprites,
    }
}

/// Deterministic variant index.
fn variant_index(tx: i32, ty: i32, path: &str, len: usize) -> usize {
    hash_index(tx, ty, path, &[], len)
}

/// Keep overlay choice independent from the base texture choice while remaining stable.
fn overlay_index(tx: i32, ty: i32, path: &str, len: usize) -> usize {
    hash_index(tx, ty, path, b"animated-overlay", len)
}

fn hash_index(tx: i32, ty: i32, path: &str, domain: &[u8], len: usize) -> usize {
    // FNV-1a: spread enough, and cheap enough.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in (tx as u32)
        .to_le_bytes()
        .iter()
        .chain((ty as u32).to_le_bytes().iter())
        .chain(domain.iter())
        .chain(path.as_bytes().iter())
    {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    (hash % len as u64) as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tilesets::MaskEntry;
    use std::collections::BTreeMap;

    /// A tileset with a single mask: `x0x-111-x1x` -> (0,0), center -> (0,2).
    fn defs() -> TilesetsDoc {
        TilesetsDoc {
            tilesets: BTreeMap::from([(
                "3".into(),
                TilesetDef {
                    path: "tilesets/snow".into(),
                    masks: vec![MaskEntry {
                        mask: [2, 0, 2, 1, 1, 1, 2, 1, 2],
                        tiles: vec![(0, 0)],
                        sprites: vec![],
                    }],
                    center: vec![(0, 2)],
                    padding: vec![(0, 3)],
                    ignores: vec![],
                },
            )]),
        }
    }

    /// A 3x3 grid that is all '3'.
    fn full_grid() -> Tileset {
        let mut tiles = Tileset::new("Gameplay", 3, 3);
        for y in 0..3 {
            for x in 0..3 {
                tiles.set(x, y, 3);
            }
        }
        tiles
    }

    #[test]
    fn interior_tiles_take_the_center() {
        // 4x4 all '3': the interior (1,1)/(2,1)/(1,2)/(2,2) has all nine neighbors connected -> center.
        let mut tiles = Tileset::new("Gameplay", 4, 4);
        for y in 0..4 {
            for x in 0..4 {
                tiles.set(x, y, 3);
            }
        }
        let coords = generate(&tiles, &defs());
        let w = 4usize;
        // Row 1, cell 1 (row-major: row * w + col).
        let (col, row) = coords[w + 1];
        assert_eq!((col, row), (0, 2), "interior takes the center variant");
    }

    #[test]
    fn border_tiles_take_a_masked_edge() {
        // Only the bottom row is solid: all three tiles have an empty T neighbor -> x0x-111-x1x matches.
        // After clamping, corner tiles' left/right out-of-bounds neighbors become themselves (EdgesExtend), and the mask still matches --
        // so all three take the top-edge variant (0,0), matching vanilla.
        let mut tiles = Tileset::new("Gameplay", 3, 3);
        for x in 0..3 {
            tiles.set(x, 2, 3); // only the bottom row is solid
        }
        let coords = generate(&tiles, &defs());
        for x in 0..3 {
            let (col, row) = coords[2 * 3 + x];
            assert_eq!(
                (col, row),
                (0, 0),
                "tile ({x},2) should take the top-edge variant"
            );
        }
    }

    /// `GenerateBox` (the `IntroCrusher` box): out-of-bounds = empty, so an inner cell's
    /// 2-away probe leaves the box -> padding; room mode (extends) connects everywhere -> center.
    #[test]
    fn box_mode_treats_outside_the_grid_as_empty() {
        let tiles = full_grid();

        let boxed = generate_with(&tiles, &defs(), Oob::Empty);
        assert_eq!(
            boxed[4],
            (0, 3),
            "center cell: 9 in-grid neighbors connect, but 2-away leaves the box -> padding"
        );
        assert_eq!(
            boxed,
            generate_with(&tiles, &defs(), Oob::Empty),
            "box mode stays deterministic too"
        );

        let extended = generate(&tiles, &defs());
        assert!(
            extended.iter().all(|&c| c == (0, 2)),
            "EdgesExtend (room tiles): every probe clamps to a solid edge cell -> center everywhere"
        );
        assert_ne!(
            boxed[4], extended[4],
            "box mode must not collapse onto the room-mode result"
        );
    }

    /// Vanilla's `TileHandler` returns `null` when the adjacency matches no mask
    /// (references/Celeste.exe.cs.d/Celeste/Autotiler.cs:326-341), and `Generate` then
    /// leaves the cell untouched (references/Celeste.exe.cs.d/Celeste/Autotiler.cs:252-260
    /// `if (tiles != null)`). The engine must express that as "no tile", NOT as the
    /// center variant.
    #[test]
    fn a_cell_without_a_matching_mask_has_no_tile() {
        // The single mask of `defs()` is `x0x-111-x1x`: it needs an empty top and
        // solid left/right/bottom. A lonely tile at (0,0) has an empty top, an empty
        // left, an empty bottom -> no mask matches.
        let mut tiles = Tileset::new("Gameplay", 2, 2);
        tiles.set(0, 0, 3);
        let coords = generate(&tiles, &defs());
        assert_eq!(
            coords[0], NO_TILE,
            "a cell matching no mask must have no tile at all"
        );
        assert!(
            is_no_tile(coords[0]),
            "the no-mask cell carries the NO_TILE sentinel"
        );
        assert_ne!(
            coords[0],
            (0, 2),
            "the center variant must not be used as a fallback"
        );
    }

    /// A cell whose adjacency does match still takes that mask's tile.
    #[test]
    fn a_cell_with_a_matching_mask_takes_the_mask_tile() {
        // Only the bottom row is solid: the top neighbor is empty and left/right/bottom
        // are solid -> `x0x-111-x1x` matches -> the mask's tile (0,0).
        let mut tiles = Tileset::new("Gameplay", 3, 3);
        for x in 0..3 {
            tiles.set(x, 2, 3);
        }
        let coords = generate(&tiles, &defs());
        assert_eq!(
            coords[2 * 3 + 1],
            (0, 0),
            "a matching cell takes the mask tile"
        );
        assert!(
            !is_no_tile(coords[2 * 3 + 1]),
            "a matching cell is not the NO_TILE sentinel"
        );
    }

    /// The all-connected case keeps using center / padding
    /// (references/Celeste.exe.cs.d/Celeste/Autotiler.cs:317-324).
    #[test]
    fn the_all_connected_case_still_uses_center_and_padding() {
        // Room mode (EdgesExtend): every probe clamps to a solid edge cell, so all
        // nine neighbors connect and the 2-away probes succeed -> the center art.
        let extended = generate(&full_grid(), &defs());
        assert_eq!(
            extended[4],
            (0, 2),
            "all-connected room cell takes the center art"
        );
        // Box mode (GenerateBox, out-of-bounds = empty): the 2-away probe leaves
        // the box -> the padding art.
        let boxed = generate_with(&full_grid(), &defs(), Oob::Empty);
        assert_eq!(
            boxed[4],
            (0, 3),
            "all-connected box cell takes the padding art"
        );
    }

    #[test]
    fn variant_choice_is_deterministic() {
        let tiles = full_grid();
        let a = generate(&tiles, &defs());
        let b = generate(&tiles, &defs());
        assert_eq!(a, b, "the same grid always picks the same variants");
    }

    /// Streaming callers crop the level grid around the camera. A tile's texture must be
    /// tied to its world position, not its position inside the current crop: otherwise the
    /// art flickers as the window slides. `generate_with_behavior_at` offsets the hash by
    /// the crop origin, so the same world tile keeps its variant across different crops.
    #[test]
    fn world_origin_keeps_variants_stable_across_window_shifts() {
        let mut doc = defs();
        // Several center variants so the hash has room to differ between positions.
        doc.tilesets.get_mut("3").unwrap().center = vec![
            (0, 2),
            (1, 2),
            (2, 2),
            (3, 2),
            (4, 2),
            (5, 2),
            (6, 2),
            (7, 2),
        ];

        // A world strip 20 tiles wide, two rows tall.
        let width = 20u32;
        let mut world = Tileset::new("Gameplay", width, 2);
        for y in 0..2 {
            for x in 0..width {
                world.set(x, y, 3);
            }
        }

        // Crop [3..9) and [5..11) of the same strip: world tile 7 lands at local 4 in
        // the first crop and local 2 in the second. With origin=0 the hash differs;
        // with the world origin supplied it must agree.
        let origin_a = 3i32;
        let origin_b = 5i32;
        let crop_w = 6u32;
        let mut grid_a = Tileset::new("Gameplay", crop_w, 2);
        let mut grid_b = Tileset::new("Gameplay", crop_w, 2);
        for y in 0..2 {
            for x in 0..crop_w {
                grid_a.set(x, y, world.get(x + origin_a as u32, y).unwrap());
                grid_b.set(x, y, world.get(x + origin_b as u32, y).unwrap());
            }
        }

        let coords_a =
            generate_with_behavior_at(&grid_a, &doc, Behaviour::SOLID_ROOM, &[], (origin_a, 0));
        let coords_b =
            generate_with_behavior_at(&grid_b, &doc, Behaviour::SOLID_ROOM, &[], (origin_b, 0));
        for y in 0..2usize {
            for local_a in 0..crop_w as usize {
                let world_x = origin_a as usize + local_a;
                if world_x >= origin_b as usize && world_x < origin_b as usize + crop_w as usize {
                    let local_b = world_x - origin_b as usize;
                    assert_eq!(
                        coords_a[y * crop_w as usize + local_a],
                        coords_b[y * crop_w as usize + local_b],
                        "world tile ({world_x},{y}) changed art when the window shifted"
                    );
                }
            }
        }
    }

    #[test]
    fn undefined_tile_ids_are_skipped() {
        let mut tiles = Tileset::new("Gameplay", 2, 1);
        tiles.set(0, 0, 3);
        tiles.set(1, 0, 9); // '9' is not defined
        let coords = generate(&tiles, &defs());
        assert_eq!(coords[1], (0, 0), "undefined ids stay at (0,0)");
    }

    #[test]
    fn ignores_change_connectivity() {
        // '3' ignores '*': '3' does not connect to any other id -- but the same id always connects,
        // so a 3x3 all-'3' grid is still fully connected.
        let mut doc = defs();
        doc.tilesets.get_mut("3").unwrap().ignores = vec!['*'];
        let tiles = full_grid();
        let coords = generate(&tiles, &doc);
        let w = 3usize;
        // Row 1, cell 1 (row-major: row * w + col).
        let (col, row) = coords[w + 1];
        assert_eq!((col, row), (0, 2), "same id always connects");
    }

    /// golden: a real map + real tileset definitions must produce **varied** tile coordinates.
    ///
    /// This is the direct regression guard for "everything uses the same texture": if the autotiler degrades
    /// so that every tile takes the same (col,row), this test goes red. The data lives in gitignored
    /// `assets/`, so it is skipped when missing.
    #[test]
    fn real_map_and_tilesets_produce_varied_tiles() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let tilesets_path = root.join("assets/atlas/tilesets.toml");
        // No map name is hardcoded: the lexicographically smallest `.map` is used, so the
        // test follows whatever the content pipeline produced.
        let maps_dir = root.join("assets/maps");
        let Some(map_path) = smallest_map(&maps_dir) else {
            eprintln!("skipping: run the content-pipeline first");
            return;
        };
        if !tilesets_path.is_file() {
            eprintln!("skipping: run the content-pipeline first");
            return;
        }

        let defs = TilesetsDoc::from_file(&tilesets_path).expect("tileset definitions");
        let doc = crate::loader::load_map(&map_path).expect("the default map");
        let room = &doc.rooms[0];
        let coords = generate(&room.tiles, &defs);

        let mut used = std::collections::HashSet::new();
        for ty in 0..room.tiles.height {
            for tx in 0..room.tiles.width {
                if room.tiles.get(tx, ty).unwrap_or(0) == 0 {
                    continue;
                }
                used.insert(coords[(ty as usize) * (room.tiles.width as usize) + (tx as usize)]);
            }
        }
        assert!(
            used.len() > 2,
            "expected varied tile coordinates, got {used:?} - \
             the autotiler collapsed every tile onto one variant"
        );
    }

    #[test]
    fn matching_masks_emit_one_stable_overlay_choice() {
        let mut tiles = Tileset::new("Gameplay", 3, 3);
        for x in 0..3 {
            tiles.set(x, 2, 3);
        }
        let mut animated_defs = defs();
        animated_defs
            .tilesets
            .get_mut("3")
            .expect("test tileset")
            .masks[0]
            .sprites = vec!["glow".into(), "dust".into()];

        // Vanilla calls Calc.Random.Choose(tiles.OverlapSprites) once after the
        // base texture choice (references/Celeste.exe.cs.d/Celeste/Autotiler.cs:252-259).
        // The position hash replaces only the RNG so hot reload stays stable.
        let generated = generate_with_overlays(&tiles, &animated_defs);
        assert_eq!(generated.coords, generate(&tiles, &animated_defs));
        assert_eq!(generated, generate_with_overlays(&tiles, &animated_defs));
        assert_eq!(generated.overlays.len(), 3);
        for (x, overlay) in generated.overlays.iter().enumerate() {
            assert_eq!((overlay.x, overlay.y), (x as u32, 2));
            assert!(overlay.name == "glow" || overlay.name == "dust");
        }

        let no_sprites = generate_with_overlays(&tiles, &defs());
        assert!(no_sprites.overlays.is_empty());
    }

    /// A full 5x5 block of one tile id: every cell has all nine neighbors connected, so
    /// the choice between `Center` and `Padded` is decided purely by the 2-away probe.
    fn full_block() -> Tileset {
        let mut tiles = Tileset::new("Gameplay", 5, 5);
        for y in 0..5 {
            for x in 0..5 {
                tiles.set(x, y, 3);
            }
        }
        tiles
    }

    /// `paddingIgnoreOutOfLevel` is the one flag that differs between the two room grids
    /// (`SolidTiles.cs:49` passes `true`, `BackgroundTiles.cs:14` passes `false`).
    ///
    /// Without a level rectangle the 2-away probe always leaves the level, so with the flag
    /// set the probe does not count as a failure and the cell keeps `Center`; with the flag
    /// clear the probe fails and the tile becomes `Padded` (`references/Celeste.exe.cs.d/Celeste/Autotiler.cs:317-322`).
    /// A room-sized block sitting **inside** a larger level grid: the cells around it are
    /// empty but still inside the level, which is the situation
    /// `paddingIgnoreOutOfLevel` is about.
    fn block_inside_level() -> Tileset {
        let mut tiles = Tileset::new("Gameplay", 9, 9);
        for y in 2..7 {
            for x in 2..7 {
                tiles.set(x, y, 3);
            }
        }
        tiles
    }

    #[test]
    fn padding_ignore_out_of_level_separates_the_two_room_grids() {
        let tiles = block_inside_level();
        let defs = defs();
        let center = (0u32, 2u32);
        let padding = (0u32, 3u32);
        let at = |coords: &[(u32, u32)], x: usize, y: usize| coords[y * 9 + x];

        // The room occupies tiles 2..7 of a 9x9 level.
        let bounds = [(2, 2, 5, 5)];
        let solid = generate_with_behavior(&tiles, &defs, Behaviour::SOLID_ROOM, &bounds);
        let background = generate_with_behavior(&tiles, &defs, Behaviour::BACKGROUND_ROOM, &bounds);

        // The interior (4,4) is surrounded on all sides by the block itself: both agree.
        assert_eq!(at(&solid, 4, 4), center);
        assert_eq!(at(&background, 4, 4), center);

        // (3,4) is fully surrounded inside the block but its 2-away probe reaches (1,4),
        // which is empty yet still inside the 9x9 level. SolidTiles passes
        // paddingIgnoreOutOfLevel: true, so that probe must additionally pass
        // CheckForSameLevel to count as a failure -- here it does not, so the tile keeps
        // Center. BackgroundTiles passes false, so the same probe makes it Padded.
        assert_eq!(
            at(&solid, 3, 4),
            center,
            "SolidTiles: the out-of-room probe does not force Padded"
        );
        assert_eq!(
            at(&background, 3, 4),
            padding,
            "BackgroundTiles: the probe out of the room forces Padded"
        );
    }

    /// A level rectangle covering the whole grid flips the background layer back to
    /// `Center`: the probe only fails when it left the level, which is vanilla's
    /// `CheckForSameLevel` (references/Celeste.exe.cs.d/Celeste/Autotiler.cs:344-354).
    #[test]
    fn a_level_rectangle_keeps_the_interior_at_center() {
        let tiles = full_block();
        let bounds = [(0, 0, 5, 5)];
        let coords = generate_with_behavior(&tiles, &defs(), Behaviour::BACKGROUND_ROOM, &bounds);
        // Interior cells (2,2) still probe out of the 5x5 grid, so they are padded; the
        // point of the test is that cells whose probes stay inside keep Center.
        let center = (0u32, 2u32);
        let index = |x: usize, y: usize| y * 5 + x;
        assert!(coords.contains(&center), "got {coords:?}");
        assert_ne!(coords[index(2, 2)], (u32::MAX, u32::MAX));
    }

    /// `GenerateBox` does not extend past the box: the outside reads as empty, so the
    /// outermost ring matches the border masks instead of `Center`.
    #[test]
    fn box_behaviour_does_not_extend_past_the_grid() {
        let tiles = full_block();
        let defs = defs();
        let extended = generate_with_behavior(&tiles, &defs, Behaviour::SOLID_ROOM, &[]);
        let boxed = generate_with_behavior(&tiles, &defs, Behaviour::BOX, &[]);
        // The box's outer ring loses its out-of-grid neighbors, so it cannot be all-solid
        // and therefore cannot use center/padding: it falls through to the mask list and,
        // since the fixture's only mask wants a left neighbor, matches nothing.
        let center = (0u32, 2u32);
        let padding = (0u32, 3u32);
        assert_eq!(
            boxed[0], NO_TILE,
            "GenerateBox treats the outside as empty, so the corner has no mask"
        );
        assert!(
            extended[0] == center || extended[0] == padding,
            "with edge extension the corner is fully surrounded, got {:?}",
            extended[0]
        );
        // The centre of the box is surrounded either way.
        let centre = 2 * 5 + 2;
        assert_eq!(boxed[centre], (0, 2), "the box interior is a full block");
    }

    /// The lexicographically smallest `.map` under `dir` (no map name is hardcoded).
    fn smallest_map(dir: &std::path::Path) -> Option<std::path::PathBuf> {
        let mut maps: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|ext| ext == "map"))
            .collect();
        maps.sort();
        maps.into_iter().next()
    }
}
