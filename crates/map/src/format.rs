//! `.map` file format definition.
//!
//! The on-disk layout is the field declaration order (bincode is not self-describing, ROADMAP Appendix E.6):
//! **append only at the end, never insert in the middle, never delete**. Any change is a
//! [`MAP_VERSION`] bump plus one frozen copy kept in [`crate::legacy`] plus
//! one `v_n -> v_{n+1}` migration.
//!
//! Appended in v2 relative to v1 (all at the end of their respective structs):
//! - [`MapDocument::style`] -- area-level parallax background (`<Style>`, `references/Celeste.exe.cs.d/Celeste/MapData.cs:153-174`);
//! - [`Room::bg_decals`] / [`Room::fg_decals`] -- decals (`references/Celeste.exe.cs.d/Celeste/LevelData.cs:268-298`);
//! - [`Room::bg_scenery`] / [`Room::fg_scenery`] -- `Scenery` decoration layer overrides (`references/Celeste.exe.cs.d/Celeste/LevelLoader.cs:283-292`);
//! - [`EntityData::nodes`] -- entity nodes (the `introCrusher` endpoint, the `wire` polyline, the `bridge` piers).
//!
//! Appended in v3 relative to v2 (all at the end of [`Backdrop`]):
//! - [`Backdrop::only_in`] / [`Backdrop::exclude_from`] -- room filtering
//!   (vanilla `Backdrop.OnlyIn` / `ExcludeFrom`, `references/Celeste.exe.cs.d/Celeste/Backdrop.cs:72-75`, from
//!   `only=` / `exclude=`, `references/Celeste.exe.cs.d/Celeste/MapData.cs:585-598`; wildcards are expanded at conversion time, see
//!   `ParseLevelsList`, `references/Celeste.exe.cs.d/Celeste/MapData.cs:744-761`);
//! - [`Backdrop::instant_in`] / [`Backdrop::instant_out`] -- transition visibility
//!   (vanilla `InstantIn` / `InstantOut`, `references/Celeste.exe.cs.d/Celeste/Backdrop.cs:77-84`, from
//!   `instantIn=` / `instantOut=`, `references/Celeste.exe.cs.d/Celeste/MapData.cs:620-630`).
//!
//! Appended in v4 relative to v3 (at the end of [`Room`] and [`TriggerData`]):
//! - [`Room::camera_offset_x`] / [`Room::camera_offset_y`] -- vanilla `cameraOffsetX` / `cameraOffsetY`
//!   (`references/Celeste.exe.cs.d/Celeste/LevelData.cs:162-168`), in units of
//!   `CameraOffsetXInterval = 48f` / `CameraOffsetYInterval = 32f` px
//!   (`references/Celeste.exe.cs.d/Celeste/Level.cs:103-111`, applied at
//!   `references/Celeste.exe.cs.d/Celeste/Level.cs:437-439`);
//! - [`Room::disable_down_transition`] -- vanilla `disableDownTransition`: the room may not be left
//!   downwards (`references/Celeste.exe.cs.d/Celeste/LevelData.cs:203`, enforced at
//!   `references/Celeste.exe.cs.d/Celeste/Level.cs:2800-2806`);
//! - [`Backdrop::fade_in`] / [`Backdrop::fade_x`] / [`Backdrop::fade_y`] -- backdrop fading
//!   (`references/Celeste.exe.cs.d/Celeste/Backdrop.cs:9-44`, `references/Celeste.exe.cs.d/Celeste/Parallax.cs:15-59`,
//!   `references/Celeste.exe.cs.d/Celeste/MapData.cs:665-740`);
//! - [`TriggerData::nodes`] -- trigger `<node>` children
//!   (`references/Celeste.exe.cs.d/Celeste/LevelData.cs:372-386`), the `CameraTargetTrigger` anchor
//!   (`references/Celeste.exe.cs.d/Celeste/CameraTargetTrigger.cs:34`).
//!
//! At the same time `properties` / `Props.fields` moves from `HashMap` to `BTreeMap`:
//! `HashMap` iterates in `RandomState` order, so two serializations of the same map
//! differ byte for byte and content hashing is therefore unusable (ROADMAP E.8 / E.9 #3),
//! and since `HashMap`'s `PartialEq` ignores order the roundtrip test in AGENTS.md 8.2 never caught it.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use releste_math::{Rect, Vec2};
use releste_world::{EntityData, FieldValue};

/// Magic bytes: `"RELMAP\0\0"`
pub const MAP_MAGIC: &[u8; 8] = b"RELMAP\x00\x00";

/// Current `.map` format version.
///
/// v3: room filtering (`only` / `exclude`) and transition visibility for backdrops
/// (`instantIn` / `instantOut`).
///
/// v4: room camera offset (`cameraOffsetX` / `cameraOffsetY`), `disableDownTransition`,
/// trigger nodes and backdrop fade-in / FadeX / FadeY data.
///
/// v5: document-level `load_seed`.
///
/// v6: `MapStyle::darkness_alpha`, the area's lighting darkening
/// (`references/Celeste.exe.cs.d/Celeste/AreaData.cs:46`).
///
/// v7: `MapStyle::max_dashes`, the area's starting dash count
/// (`references/Celeste.exe.cs.d/Celeste/PlayerInventory.cs:6-22`).
pub const MAP_VERSION: u32 = 7;

/// `MapStyle.darkness_alpha` default: vanilla `AreaData.DarknessAlpha = 0.05f`
/// (`references/Celeste.exe.cs.d/Celeste/AreaData.cs:46`).
pub const DEFAULT_DARKNESS_ALPHA: f32 = 0.05;

/// Serde default hook for [`MapStyle::darkness_alpha`]; delegates to
/// [`DEFAULT_DARKNESS_ALPHA`] so the value is written down once.
fn default_darkness_alpha() -> f32 {
    DEFAULT_DARKNESS_ALPHA
}

/// `MapStyle.max_dashes` default: vanilla `PlayerInventory` default of 1 dash
/// (`references/Celeste.exe.cs.d/Celeste/PlayerInventory.cs:6`).
pub const DEFAULT_MAX_DASHES: u8 = 1;

/// Serde default hook for [`MapStyle::max_dashes`]; delegates to
/// [`DEFAULT_MAX_DASHES`] so the value is written down once.
fn default_max_dashes() -> u8 {
    DEFAULT_MAX_DASHES
}

/// Complete structure of a `.map` file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MapDocument {
    pub area: String,
    pub rooms: Vec<Room>,
    /// Sync rules (present in v1 already; the declaration position stays the same).
    #[serde(default)]
    pub sync_rules: Vec<SyncRule>,
    /// Area-level style: clear color and parallax background (appended in v2).
    #[serde(default)]
    pub style: MapStyle,
    /// Vanilla `MapData.LoadSeed` (`references/Celeste.exe.cs.d/Celeste/MapData.cs:49`), appended in v5.
    ///
    /// Vanilla pushes it as the autotiler's RNG state once per level load
    /// (`references/Celeste.exe.cs.d/Celeste/LevelLoader.cs:267` `Calc.PushRandom(mapData.LoadSeed)`), which is
    /// what makes tile variants and animation phases **stable across reloads while still
    /// matching vanilla for a given map**: the seed is map data, not a clock.
    ///
    /// The engine currently derives variant choice from a position hash instead (see
    /// `crate::autotiler`); this field is what a future port needs to reproduce the exact
    /// vanilla sequence, and it is carried now so that conversion does not cost another
    /// schema version.
    #[serde(default)]
    pub load_seed: i32,
}

/// Style of a single map (from the vanilla `<Style>` element in `MapData`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MapStyle {
    /// Clear color (RGB).
    ///
    /// Vanilla default is `Color.Black`; only `<Style color="...">` overrides it
    /// (default at `references/Celeste.exe.cs.d/Celeste/MapData.cs:35`, override at `references/Celeste.exe.cs.d/Celeste/MapData.cs:157-160`).
    #[serde(default)]
    pub background_color: [u8; 3],
    /// How far the level is darkened before lights are added back
    /// (vanilla `AreaData.DarknessAlpha`, `references/Celeste.exe.cs.d/Celeste/AreaData.cs:46`).
    ///
    /// Vanilla feeds it to `LightingRenderer.Alpha`
    /// (`references/Celeste.exe.cs.d/Celeste/LevelLoader.cs:59-60`), which subtracts a light map of at
    /// most that strength from the finished gameplay buffer. The default here is the same
    /// 0.05 the vanilla field defaults to, so a map without the value is not pitch black.
    #[serde(default = "default_darkness_alpha")]
    pub darkness_alpha: f32,
    /// Number of dashes the player starts with on each spawn in this area
    /// (vanilla `PlayerInventory.Dashes`,
    /// `references/Celeste.exe.cs.d/Celeste/PlayerInventory.cs:6-22`).
    ///
    /// 0 for the prologue (0-Intro), 2 for The Summit / Core. The default is
    /// the vanilla 1 so a map without the value behaves as before.
    #[serde(default = "default_max_dashes")]
    pub max_dashes: u8,
    /// Backgrounds drawn **before** the world (vanilla `<Backgrounds>`).
    #[serde(default)]
    pub backgrounds: Vec<Backdrop>,
    /// Foregrounds drawn **after** the world (vanilla `<Foregrounds>`).
    #[serde(default)]
    pub foregrounds: Vec<Backdrop>,
}

impl Default for MapStyle {
    fn default() -> Self {
        Self {
            background_color: [0; 3],
            darkness_alpha: DEFAULT_DARKNESS_ALPHA,
            max_dashes: DEFAULT_MAX_DASHES,
            backgrounds: Vec::new(),
            foregrounds: Vec::new(),
        }
    }
}

/// One background / foreground layer.
///
/// `kind` is the vanilla element name (`"parallax"`, `"snowBg"`, `"snowFg"`...);
/// the engine decides behavior from it; every field not written in the file falls back to the vanilla default.
///
/// Default value sources: `references/Celeste.exe.cs.d/Celeste/Backdrop.cs:7-96` (`Backdrop` field defaults),
/// `references/Celeste.exe.cs.d/Celeste/MapData.cs:345-625` (`ParseBackdrop` per-attribute overrides).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Backdrop {
    /// Element name (compared lowercased, same as `ParseBackdrop`).
    pub kind: String,
    /// Texture name (`parallax texture="..."`).
    #[serde(default)]
    pub texture: String,
    /// Source atlas of the texture: `"game"` / `"gui"` / `"misc"` (`references/Celeste.exe.cs.d/Celeste/MapData.cs:360-371`).
    #[serde(default)]
    pub atlas: String,
    /// Position (`x` / `y`, default 0).
    #[serde(default)]
    pub x: f32,
    #[serde(default)]
    pub y: f32,
    /// Scroll factor (`scrollx` / `scrolly`, default 1 -- i.e. it follows the camera).
    #[serde(default)]
    pub scroll_x: f32,
    #[serde(default)]
    pub scroll_y: f32,
    /// Self-drift speed (`speedx` / `speedy`, default 0).
    #[serde(default)]
    pub speed_x: f32,
    #[serde(default)]
    pub speed_y: f32,
    /// Color (`color`, default white).
    #[serde(default)]
    pub color: [u8; 4],
    /// Whether to loop on X / Y (`loopx` / `loopy`; vanilla default is **true for both**).
    #[serde(default)]
    pub loop_x: bool,
    #[serde(default)]
    pub loop_y: bool,
    /// Whether it is flipped (`flipx` / `flipy`).
    #[serde(default)]
    pub flip_x: bool,
    #[serde(default)]
    pub flip_y: bool,
    /// Wind multiplier (`wind`).
    #[serde(default)]
    pub wind: f32,
    /// Blend mode: `"alphablend"` (default) or `"additive"` (`references/Celeste.exe.cs.d/Celeste/MapData.cs:383-398`).
    #[serde(default)]
    pub blend: String,
    /// Render only in these rooms (appended in v3; vanilla `Backdrop.OnlyIn`, `references/Celeste.exe.cs.d/Celeste/Backdrop.cs:72`,
    /// `only=`, `references/Celeste.exe.cs.d/Celeste/MapData.cs:585-598`). Wildcards were already expanded to concrete room names at conversion time.
    #[serde(default)]
    pub only_in: Vec<String>,
    /// Do not render in these rooms (appended in v3; vanilla `Backdrop.ExcludeFrom`, `references/Celeste.exe.cs.d/Celeste/Backdrop.cs:75`,
    /// `exclude=`, `references/Celeste.exe.cs.d/Celeste/MapData.cs:580-585`).
    #[serde(default)]
    pub exclude_from: Vec<String>,
    /// Immediately visible when a transition cuts in (appended in v3; vanilla `InstantIn`, default `true`,
    /// `references/Celeste.exe.cs.d/Celeste/Backdrop.cs:77`, `references/Celeste.exe.cs.d/Celeste/MapData.cs:620-625`).
    #[serde(default = "default_true")]
    pub instant_in: bool,
    /// Immediately hidden when a transition cuts out (appended in v3; vanilla `InstantOut`, default `false`,
    /// `references/Celeste.exe.cs.d/Celeste/Backdrop.cs:79`, `references/Celeste.exe.cs.d/Celeste/MapData.cs:625-630`).
    #[serde(default)]
    pub instant_out: bool,
    /// Fade the image in/out over time instead of toggling instantly (appended in v4; vanilla
    /// `Parallax.DoFadeIn`, `references/Celeste.exe.cs.d/Celeste/Parallax.cs:15`,
    /// from `fadeIn=`, `references/Celeste.exe.cs.d/Celeste/MapData.cs:376`).
    #[serde(default)]
    pub fade_in: bool,
    /// Horizontal fade bands (appended in v4; vanilla `Backdrop.FadeX`,
    /// `references/Celeste.exe.cs.d/Celeste/Backdrop.cs:69`, from `fadex=`,
    /// `references/Celeste.exe.cs.d/Celeste/MapData.cs:665-702`).
    #[serde(default)]
    pub fade_x: Vec<FadeSegment>,
    /// Vertical fade bands (appended in v4; `Backdrop.FadeY`,
    /// `references/Celeste.exe.cs.d/Celeste/Backdrop.cs:71`, from `fadey=`,
    /// `references/Celeste.exe.cs.d/Celeste/MapData.cs:703-740`).
    #[serde(default)]
    pub fade_y: Vec<FadeSegment>,
}

/// One fade band of a backdrop (`Backdrop.Fader.Segment`,
/// `references/Celeste.exe.cs.d/Celeste/Backdrop.cs:11-20`).
///
/// `Value(position)` multiplies `ClampedMap(position, pos_from, pos_to, from, to)` over every
/// segment (`references/Celeste.exe.cs.d/Celeste/Backdrop.cs:36-44`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct FadeSegment {
    /// Segment start on the fade axis, in px from the viewport centre.
    pub pos_from: f32,
    /// Segment end on the fade axis.
    pub pos_to: f32,
    /// Fade value at `pos_from`.
    pub from: f32,
    /// Fade value at `pos_to`.
    pub to: f32,
}

/// serde default helper: `true`.
///
/// Public so the frozen v3 backdrop copy in `crate::legacy` can reuse the same default.
pub(crate) fn default_true_for_serde() -> bool {
    default_true()
}

/// serde default helper: `true`.
fn default_true() -> bool {
    true
}

impl Backdrop {
    /// Vanilla default color: white (`references/Celeste.exe.cs.d/Celeste/MapData.cs:518`).
    pub const WHITE: [u8; 4] = [255, 255, 255, 255];

    /// Create a new one (an empty color means "use the vanilla default white").
    pub fn new(kind: impl Into<String>) -> Self {
        Backdrop {
            kind: kind.into(),
            texture: String::new(),
            atlas: "game".to_string(),
            x: 0.0,
            y: 0.0,
            scroll_x: 1.0,
            scroll_y: 1.0,
            speed_x: 0.0,
            speed_y: 0.0,
            color: [0, 0, 0, 0],
            loop_x: true,
            loop_y: true,
            flip_x: false,
            flip_y: false,
            wind: 0.0,
            blend: "alphablend".to_string(),
            only_in: Vec::new(),
            exclude_from: Vec::new(),
            instant_in: true,
            instant_out: false,
            // Vanilla defaults: `DoFadeIn = false` (`references/Celeste.exe.cs.d/Celeste/Parallax.cs:15`),
            // no fade bands (`references/Celeste.exe.cs.d/Celeste/Backdrop.cs:69-71`),
            // so the alpha multiplier is 1.
            fade_in: false,
            fade_x: Vec::new(),
            fade_y: Vec::new(),
        }
    }

    /// Effective color: all-zero ("unset") is treated as the vanilla default white.
    pub fn effective_color(&self) -> [u8; 4] {
        if self.color == [0, 0, 0, 0] {
            Self::WHITE
        } else {
            self.color
        }
    }
}

/// A single decal (vanilla `DecalData`, `references/Celeste.exe.cs.d/Celeste/DecalData.cs:5-12`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Decal {
    /// Texture name (relative to `decals/`, may carry a `.png` suffix; vanilla strips it).
    pub texture: String,
    pub x: f32,
    pub y: f32,
    /// Scale; `scale_x == -1` means horizontal mirror (vanilla feeds it straight to `SpriteBatch.Draw`'s `scale`).
    pub scale_x: f32,
    pub scale_y: f32,
}

/// A single room.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Room {
    pub name: String,
    pub bounds: RectDef,
    pub tiles: Tileset,
    #[serde(default)]
    pub bg: Tileset,
    #[serde(default)]
    pub entities: Vec<EntityData>,
    #[serde(default)]
    pub triggers: Vec<TriggerData>,
    #[serde(default)]
    pub script: Option<PathBuf>,
    /// Background decals (vanilla `bgdecals`, Depth 9000, `references/Celeste.exe.cs.d/Celeste/Level.cs:1293-1296`).
    #[serde(default)]
    pub bg_decals: Vec<Decal>,
    /// Foreground decals (vanilla `fgdecals`, Depth -10500, `references/Celeste.exe.cs.d/Celeste/Level.cs:1289-1292`).
    #[serde(default)]
    pub fg_decals: Vec<Decal>,
    /// `bgtiles` decoration layer (`Scenery` atlas, `references/Celeste.exe.cs.d/Celeste/LevelLoader.cs:283-287`).
    #[serde(default)]
    pub bg_scenery: Tileset,
    /// `fgtiles` decoration layer (same as above, `references/Celeste.exe.cs.d/Celeste/LevelLoader.cs:288-293`).
    #[serde(default)]
    pub fg_scenery: Tileset,
    /// Vanilla `cameraOffsetX` (`references/Celeste.exe.cs.d/Celeste/LevelData.cs:162-168`), in units of
    /// `CameraOffsetXInterval = 48f` px (`references/Celeste.exe.cs.d/Celeste/Level.cs:103-111`).
    ///
    /// Vanilla multiplies the pair by `(48, 32)` once at load
    /// (`references/Celeste.exe.cs.d/Celeste/Level.cs:437-439` `CameraOffset = new Vector2(48f, 32f) * levelData.CameraOffset`)
    /// and adds it to the unclamped camera target
    /// (`references/Celeste.exe.cs.d/Celeste/Player.cs:805-816`); use [`Room::camera_offset_px`].
    #[serde(default)]
    pub camera_offset_x: f32,
    /// Vanilla `cameraOffsetY`, in units of `CameraOffsetYInterval = 32f` px
    /// (`references/Celeste.exe.cs.d/Celeste/Level.cs:103-111`).
    #[serde(default)]
    pub camera_offset_y: f32,
    /// Vanilla `disableDownTransition` (`references/Celeste.exe.cs.d/Celeste/LevelData.cs:203`): the room may not be
    /// left downwards. Vanilla only blocks the exit when the flag is set and the player is *not* falling onto
    /// solid ground (`references/Celeste.exe.cs.d/Celeste/Level.cs:2800-2806`).
    #[serde(default)]
    pub disable_down_transition: bool,
}

impl Room {
    /// World coordinate of the room's top-left corner.
    pub fn origin(&self) -> Vec2 {
        Vec2::from_f32s(self.bounds.x, self.bounds.y)
    }

    /// Camera offset in px: `(48, 32) * (camera_offset_x, camera_offset_y)`.
    ///
    /// `references/Celeste.exe.cs.d/Celeste/Level.cs:437-439` `CameraOffset = new Vector2(48f, 32f) * levelData.CameraOffset`.
    pub fn camera_offset_px(&self) -> Vec2 {
        Vec2::from_f32s(self.camera_offset_x * 48.0, self.camera_offset_y * 32.0)
    }

    /// Whether vanilla treats this room as a *dummy* room: `Dummy = Spawns.Count <= 0`
    /// (`references/Celeste.exe.cs.d/Celeste/LevelData.cs:318` `Dummy = Spawns.Count <= 0;`).
    ///
    /// Releste lowers vanilla `Spawns` to `player` entities (see `vanilla_start` in `crates/game/src/session.rs`),
    /// so a room is dummy exactly when it holds no `player` entity. Vanilla refuses to transition into a dummy
    /// room (`references/Celeste.exe.cs.d/Celeste/MapData.cs:92-99` `return !transitionTarget.Dummy;`).
    pub fn is_dummy(&self) -> bool {
        !self.entities.iter().any(|e| e.kind == "player")
    }
}

/// Rectangle definition (f32, map coordinates).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct RectDef {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectDef {
    pub fn to_rect(self) -> Rect {
        Rect::new(
            Vec2::from_f32s(self.x, self.y),
            Vec2::from_f32s(self.x + self.w, self.y + self.h),
        )
    }
}

/// Tile set definition.
///
/// Row-major grid of tile indices; `0` means empty. The meaning of an index is
/// decided by `atlas` (the engine interprets it in the render layer; the map layer does not understand art).
///
/// The convention that `0` is "empty" is Releste's own (AGENTS.md 4.2: the map layer does not
/// understand art); the converter is responsible for squashing the vanilla `-1` ("do not override") into `0`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Tileset {
    /// Texture atlas name (e.g. `"Gameplay"`).
    #[serde(default)]
    pub atlas: String,
    /// Grid width (in tiles).
    #[serde(default)]
    pub width: u32,
    /// Grid height (in tiles).
    #[serde(default)]
    pub height: u32,
    /// Row-major tile indices; the length should be `width * height`.
    ///
    /// `u16` rather than `u8`: decoration layer indices count the whole `tilesets/scenery`
    /// (the flat index of `Tileset.this[int]`, `references/Celeste.exe.cs.d/Monocle/Tileset.cs:13-24`);
    /// the vanilla image has 360 cells (30x12), and `5-MirrorTemple` uses indices up to 352.
    /// The solid layers (`solids`/`bg`) use the 0-9a-z alphabet, max 35, which fits.
    #[serde(default)]
    pub tiles: Vec<u16>,
}

impl Tileset {
    /// Create a new grid.
    pub fn new(atlas: impl Into<String>, width: u32, height: u32) -> Self {
        Tileset {
            atlas: atlas.into(),
            width,
            height,
            tiles: vec![0; (width as usize) * (height as usize)],
        }
    }

    /// Get a tile.
    pub fn get(&self, x: u32, y: u32) -> Option<u16> {
        if x >= self.width || y >= self.height {
            return None;
        }
        self.tiles
            .get((y as usize) * (self.width as usize) + (x as usize))
            .copied()
    }

    /// Set a tile.
    pub fn set(&mut self, x: u32, y: u32, value: u16) {
        if x < self.width && y < self.height {
            let idx = (y as usize) * (self.width as usize) + (x as usize);
            if let Some(slot) = self.tiles.get_mut(idx) {
                *slot = value;
            }
        }
    }

    /// Whether there is any non-empty tile.
    pub fn is_empty(&self) -> bool {
        self.tiles.iter().all(|t| *t == 0)
    }
}

/// Trigger data.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TriggerData {
    pub kind: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub properties: BTreeMap<String, String>,
    /// `<node x= y=>` children (`references/Celeste.exe.cs.d/Celeste/LevelData.cs:372-386`), room-local px.
    ///
    /// Appended in v4. `CameraTargetTrigger` uses the first node as its anchor
    /// (`references/Celeste.exe.cs.d/Celeste/CameraTargetTrigger.cs:34`
    /// `Target = data.Nodes[0] + offset - new Vector2(320f, 180f) * 0.5f`).
    #[serde(default)]
    pub nodes: Vec<(f32, f32)>,
}

/// Sync rule.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SyncRule {
    pub kind: String,
    pub mode: SyncMode,
    #[serde(default)]
    pub flag: Option<String>,
}

/// Sync mode.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum SyncMode {
    Flag,
    Full,
    Event,
}

/// Entity property set (used by diff).
///
/// `BTreeMap` rather than `HashMap`: see the byte-determinism note at the top of this module.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Props {
    pub fields: BTreeMap<String, FieldValue>,
}

impl Props {
    /// Extract properties from entity data.
    pub fn from_entity(entity: &EntityData) -> Self {
        Props {
            fields: entity.properties.clone(),
        }
    }
}
