//! `releste-render`: wgpu renderer, camera, batching.
//!
//! # Layering
//! - [`camera`]: world <-> screen/NDC transforms (pure math, tested).
//! - [`atlas`]: loads the `.atlas` descriptors produced by content-pipeline.
//! - [`batch`]: merges draw calls by layer and texture (pure logic, tested).
//! - [`gpu`]: wgpu device / pipeline / texture upload (needs a GPU, manual checklist).

#![deny(warnings)]

pub mod atlas;
pub mod batch;
pub mod camera;
pub mod gpu;
pub mod lighting;
pub mod mesh3d;

pub use atlas::{AtlasDescriptor, AtlasError, Sprite, SpriteAtlas, TextureGroup, TextureKind};
pub use batch::{BatchError, BatchRange, SpriteBatch, SpriteDraw, SpriteVertex};
pub use camera::{BASE_HEIGHT, BASE_WIDTH, Camera};
pub use gpu::{GpuRenderer, GpuRendererConfig, RenderError};
pub use lighting::{LightSource, MAX_LIGHTS};
pub use mesh3d::{CullMode, Draw3D, Mesh3DVertex};

/// Draw layer. Lower values draw first.
///
/// The values are vanilla's depths **negated** and offset, because the two engines sort
/// in opposite directions: Monocle draws the *larger* depth first
/// (`references/Celeste.exe.cs.d/Monocle/EntityList.cs:26`
/// `Math.Sign(b.actualDepth - a.actualDepth)`), while
/// [`SpriteBatch::sort`](crate::batch::SpriteBatch::sort) draws *smaller* layer values first.
/// So `layer = -depth` reproduces vanilla's occlusion exactly, and the numbers below can be
/// checked against the original one by one:
///
/// | layer | vanilla depth | source |
/// |---|---|---|
/// | `Background` | (parallax) | drawn by `BackdropRenderer`, before the level |
/// | `BgDecal` | 9000 | `references/Celeste.exe.cs.d/Celeste/Level.cs:1295` |
/// | `BgTiles` | 10000 | `references/Celeste.exe.cs.d/Celeste/BackgroundTiles.cs:17` |
/// | `Wire` | 2000 | `references/Celeste.exe.cs.d/Celeste/Wire.cs:20` |
/// | `Tiles` | -10000 | `references/Celeste.exe.cs.d/Celeste/SolidTiles.cs:22` |
/// | `WireAbove` | -8500 | `references/Celeste.exe.cs.d/Celeste/Wire.cs:20` |
/// | `Particles` | -8000 | `references/Celeste.exe.cs.d/Celeste/LevelLoader.cs:80` |
/// | `Tiles`..`Entities` gap | -1 | `Spikes` (`references/Celeste.exe.cs.d/Celeste/Spikes.cs:42`) |
/// | `Entities` | 0 | `Entity.Depth` default |
/// | `PlayerHair` | 0 | hair is a component of the player, drawn just before it |
/// | `Player` | 0 | `references/Celeste.exe.cs.d/Celeste/Player.cs:1121` |
/// | `Foreground` | (parallax) | `BackdropRenderer` with `Foreground` |
/// | `FgDecal` | -10500 | `references/Celeste.exe.cs.d/Celeste/Level.cs:1291` |
/// | `IntroCrusher` | -10501 | `references/Celeste.exe.cs.d/Celeste/IntroCrusher.cs:25` |
/// | `Effects` | -50000 | `ParticlesFG`, `references/Celeste.exe.cs.d/Celeste/LevelLoader.cs:87` |
/// | `Ui` | HUD | `HudRenderer`, a separate 1920x1080 pass |
///
/// Note the surprising part, which this table makes explicit: **vanilla draws the solid
/// tiles in front of the player** (`-10000` is drawn last). The engine used to do the
/// opposite, which showed at wall-hugging, at one-way ledges and wherever the player clips
/// a corner. Keeping every value here derivable from a vanilla line is the point: do not
/// hand-tune these numbers, re-derive them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(i32)]
pub enum Layer {
    /// Parallax background: behind every in-level layer.
    ///
    /// Vanilla reaches the same result through compositing order rather than depth: it
    /// clears the level target with `BackgroundColor`, draws `Background.Render`
    /// (`references/Celeste.exe.cs.d/Celeste/Level.cs:2033-2034`), and only then layers the gameplay
    /// buffer on top (`Distort.Render(...)`, `references/Celeste.exe.cs.d/Celeste/Level.cs:2035`). So the
    /// background is genuinely *under* the tiles, and sorting it first here is faithful --
    /// this is not a deviation.
    Background = -40_000,
    /// Background tiles: vanilla `BackgroundTiles.Depth = 10000`.
    BgTiles = -10_000,
    /// Background decals: vanilla `Depth = 9000`.
    BgDecal = -9_000,
    /// `wire` with `above = false`: vanilla `Depth = 2000`.
    Wire = -2_000,
    /// Solid tiles: vanilla `SolidTiles.Depth = -10000`.
    Tiles = 10_000,
    /// `wire` with `above = true`: vanilla `Depth = -8500`.
    WireAbove = 8_500,
    /// Vanilla `Particles` (dust, trails): `Depth = -8000`.
    Particles = 8_000,
    /// Entities with no explicit depth: vanilla `Entity.Depth` default `0`.
    ///
    /// The player also has depth `0`; this engine keeps the two apart so the player can
    /// be drawn after the hair deterministically (vanilla relies on component order
    /// inside one entity). `Player` therefore sorts immediately after `Entities`.
    Entities = -2,
    /// Player hair: drawn immediately before the body (`PlayerHair` is a component).
    PlayerHair = -1,
    /// The player: vanilla `Depth = 0`.
    Player = 0,
    /// Foreground parallax: drawn after every world layer, before the HUD
    /// (`Level.Foreground` is the last `BackdropRenderer`, `references/Celeste.exe.cs.d/Celeste/LevelLoader.cs:49`).
    Foreground = 60_000,
    /// Foreground decals: vanilla `Depth = -10500`.
    FgDecal = 10_500,
    /// `introCrusher`: vanilla `Depth = -10501`.
    IntroCrusher = 10_501,
    /// `ParticlesFG`: vanilla `Depth = -50000`.
    Effects = 50_000,
    /// UI / HUD. In vanilla this is a separate hires pass; see `HudRenderer`.
    Ui = 90_000,
}

impl Layer {
    /// The layer value as used by [`SpriteDraw`].
    pub const fn value(self) -> i32 {
        self as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The draw order must be vanilla's occlusion, not "whatever looks plausible".
    ///
    /// Vanilla sorts *descending* by depth (`references/Celeste.exe.cs.d/Monocle/EntityList.cs:26`),
    /// this engine sorts *ascending* by layer, so the list below is the line-by-line
    /// translation of the depths in `Player`, `SolidTiles`, `BackgroundTiles`, `Wire`,
    /// `LevelLoader` and `IntroCrusher`.
    #[test]
    fn draw_order_matches_vanilla_depths() {
        let order = [
            Layer::Background,   // parallax behind the room
            Layer::BgTiles,      // BackgroundTiles.Depth = 10000
            Layer::BgDecal,      // Level.cs:1295 -> 9000
            Layer::Wire,         // Wire.cs:20 -> 2000
            Layer::Entities,     // Entity.Depth default 0
            Layer::PlayerHair,   // hair component, before the body
            Layer::Player,       // Player.cs:1121 -> 0
            Layer::Particles,    // LevelLoader.cs:80 -> -8000
            Layer::Tiles,        // SolidTiles.cs:22 -> -10000
            Layer::FgDecal,      // Level.cs:1291 -> -10500
            Layer::IntroCrusher, // IntroCrusher.cs:25 -> -10501
            Layer::Effects,      // ParticlesFG (LevelLoader.cs:87) -> -50000
            Layer::Foreground,   // Level.Foreground backdrop, rendered after the world
            // (Level.cs:2037, after Bloom and Glitch)
            Layer::Ui, // HudRenderer
        ];
        for pair in order.windows(2) {
            assert!(
                pair[0].value() < pair[1].value(),
                "{:?} ({}) must draw before {:?} ({})",
                pair[0],
                pair[0].value(),
                pair[1],
                pair[1].value()
            );
        }
    }

    /// The one behaviour that changed: solid tiles now cover the player, like vanilla.
    #[test]
    fn solid_tiles_are_drawn_in_front_of_the_player() {
        assert!(Layer::Tiles.value() > Layer::Player.value());
        assert!(Layer::Tiles.value() > Layer::PlayerHair.value());
    }

    /// Dust is `Level.Particles`, not `ParticlesFG`: over the player, under the walls.
    #[test]
    fn dust_sits_between_the_player_and_the_walls() {
        assert!(Layer::Player.value() < Layer::Particles.value());
        assert!(Layer::Particles.value() < Layer::Tiles.value());
    }
}
