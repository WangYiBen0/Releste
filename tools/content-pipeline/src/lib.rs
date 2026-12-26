//! Asset pipeline: vanilla Celeste assets -> engine format.
//!
//! # Core invariant (AGENTS.md 4.6)
//! **Original formats appear only at build time.** Runtime `crates/` must not contain
//! parsing code for `.bin` / `.xnb` / `.meta` -- only this tool may.
//!
//! # Conversion map (AGENTS.md 7.7)
//! ```text
//! assets-src/                        assets/
//!   Graphics/Atlases/    ->            atlas/*.atlas
//!   Graphics/ForegroundTiles.xml ->    atlas/tilesets.toml
//!   Graphics/AnimatedTiles.xml   ->    atlas/animated_tiles.toml
//!   Maps/*.bin           ->            maps/*.map
//!   Dialog/*.txt         ->            dialog/*.toml
//!   Fonts/*.fnt          ->            fonts/*.font
//!   FMOD/Desktop/*.bank  ->            audio/*.bank (copied verbatim)
//! ```

#![deny(warnings)]

mod animated_tiles;
mod atlas;
mod data;
mod dialog;
mod error;
pub mod font;
mod mapbin;
mod mesh;
mod pipeline;
pub mod skin;
pub mod skinpack;
pub mod sprites_xml;
mod tilesets;
mod xml;

pub use atlas::{AtlasBuild, SpriteRegion};
pub use data::{DecodedTexture, decode};
pub use dialog::{DialogDocument, DialogEntry};
pub use error::PipelineError;
pub use mapbin::{MapBin, MapBinElement};
pub use mesh::{Mesh, convert_file as convert_mesh_file, from_obj as mesh_from_obj};
pub use pipeline::{
    Pipeline, PipelineConfig, PipelineReport, default_sync_rules, example_sync_rule,
};
pub use skinpack::{PackStats, convert_zip};
