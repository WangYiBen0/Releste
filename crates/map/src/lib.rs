//! `releste-map`: `.map` binary format parsing / serialization / diff.
//!
//! - Custom binary (`bincode`), with the version number in the header.
//! - Backward compatibility goes through **explicit migration functions** (one frozen struct
//!   per historical version in [`legacy`] plus one `v_n -> v_{n+1}` step). `#[serde(default)]` does not
//!   fire under bincode and cannot replace the compatibility layer.
//! - `diff(old, new)` produces a `Vec<Patch>` for hot reload.

#![deny(warnings)]

pub mod autotiler;
mod diff;
mod format;
pub mod legacy;
mod loader;
mod tilesets;

pub use diff::{Patch, diff};
pub use format::{
    Backdrop, DEFAULT_DARKNESS_ALPHA, DEFAULT_MAX_DASHES, Decal, FadeSegment, MAP_MAGIC,
    MAP_VERSION, MapDocument, MapStyle, Props, RectDef, Room, SyncMode, SyncRule, Tileset,
    TriggerData,
};
pub use loader::{MapError, load_map, load_map_bytes, save_map, to_bytes};
pub use tilesets::{
    AnimatedTileDef, AnimatedTilesDoc, MaskEntry, TILE_ALPHABET, TilesetDef, TilesetsDoc,
    TilesetsError, tile_char,
};
