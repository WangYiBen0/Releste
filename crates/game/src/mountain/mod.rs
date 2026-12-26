//! HiDef 3D mountain view: port of vanilla `MountainRenderer` + `MountainModel`.
//!
//! Vanilla sets `GraphicsProfile.HiDef` and `Depth24Stencil8` at startup
//! (references/Celeste.exe.cs.d/Monocle/Engine.cs:116-118) and renders the mountain
//! with a `WorldViewProj` shader into a depth-enabled render target
//! (references/Celeste.exe.cs.d/Celeste/MountainModel.cs:245-353), then blits the
//! buffer and its Gaussian blur to the screen (:448-455). Releste mirrors that
//! with a wgpu depth24plus pipeline, a 5-tap Gaussian blur and a full-screen composite.
#![allow(dead_code)]

pub mod camera;
pub mod math3d;
pub mod mesh;
pub mod model;
mod snow;
pub mod texture;

use anyhow::Result;
use releste_math::Vec2;
use releste_render::{Camera, GpuRenderer, Layer, SpriteBatch, SpriteDraw, mesh3d::Draw3D};
use winit::keyboard::KeyCode;

use crate::player::Input;
use model::{MountainAssets, MountainModel};
use snow::HiresSnow;

const BASE_W: f32 = 320.0;
const BASE_H: f32 = 180.0;
/// Reserved texture id for the Overworld vignette uploaded from its `.data` payload.
const VIGNETTE_TEXTURE_ID: u32 = 0x7000_0003;
/// Reserved texture id for the HiresSnow snowflake sprite (0x7000_0006).
const SNOWFLAKE_TEXTURE_ID: u32 = GpuRenderer::SNOW_OVERLAY_TEXTURE_ID + 1;

/// The mountain scene owned by GameApp while active.
pub struct MountainSession {
    pub model: MountainModel,
    assets: MountainAssets,
    /// Set when the player confirms Quit (Escape).
    pub leaving: bool,
    prev_pressed: std::collections::HashSet<KeyCode>,
    uploaded: bool,
    vignette: Option<texture::Texture>,
    snow: HiresSnow,
}

impl MountainSession {
    /// Create a mountain session from the runtime resource root.
    pub fn new(resource_root: &std::path::Path) -> Result<Self> {
        let assets = MountainAssets::load(resource_root);
        let mut model = MountainModel::new();
        // OuiMainMenu.cs:171-173: SnapCamera(-1, MountainCamera((0, 6, 12), RotateLookAt))
        // then GotoRotationMode(). The constructor already starts in rotation mode
        // (MountainRenderer.cs:61-65); snap to the front camera as the menu does.
        model.snap(0, camera::MountainState::Summit);
        model.camera = camera::MountainCamera::new(
            math3d::Vec3::new(0.0, 6.0, 12.0),
            math3d::Vec3::new(0.0, 7.0, 0.0),
        );
        // MountainRenderer.cs:340: GotoRotationMode derives rotateTimer from the
        // camera's (X, Z) vector, i.e. atan2(12, 0) for (0, 6, 12).
        model.rotation_angle = (12.0f32).atan2(0.0);
        let vignette_path = resource_root.join("atlas/Overworld/Overworld/vignette.data");
        let vignette = match std::fs::read(&vignette_path) {
            Ok(bytes) => match texture::decode(&bytes) {
                Ok(t) => Some(t),
                Err(e) => {
                    tracing::warn!(error = %e, "overworld vignette decode failed");
                    None
                }
            },
            Err(e) => {
                tracing::warn!(error = %e, "overworld vignette read failed");
                None
            }
        };
        let snow = HiresSnow::load(resource_root);
        Ok(Self {
            model,
            assets,
            leaving: false,
            prev_pressed: std::collections::HashSet::new(),
            uploaded: false,
            vignette,
            snow,
        })
    }

    /// Advance one fixed tick (vanilla MountainRenderer.Update + Model.Update).
    pub fn tick(&mut self, keys: &Input, down: &[KeyCode]) {
        let pressed: Vec<KeyCode> = down
            .iter()
            .copied()
            .filter(|k| !self.prev_pressed.contains(k))
            .collect();
        self.prev_pressed = down.iter().copied().collect();
        if pressed.contains(&KeyCode::Escape) {
            self.leaving = true;
            return;
        }
        let aim = if keys.right {
            1.0
        } else if keys.left {
            -1.0
        } else {
            0.0
        };
        if pressed.contains(&KeyCode::KeyC) {
            let next = (self.model.state.index() + 1) % 4;
            self.model
                .snap(next.min(2), camera::MountainState::from_index(next));
        }
        self.model.update(1.0 / 60.0, aim);
        self.snow.update(1.0 / 60.0);
    }

    /// Render the 3D mountain with the HiDef depth pipeline and composite it.
    pub fn render(&mut self, gpu: &mut GpuRenderer, batch: &mut SpriteBatch, _camera: &Camera) {
        if !self.uploaded {
            self.upload(gpu);
            self.uploaded = true;
        }
        let mut sink = model::GpuSink(gpu);
        let draws: Vec<Draw3D> = self.model.draws(&self.assets, &mut sink);
        if let Err(e) = gpu.render_scene3d(&draws) {
            tracing::warn!(error = %e, "mountain 3D scene failed");
        }
        // MountainRenderer.cs:252-269: Model.Render() then vignette White * 0.2
        // with LinearClamp and ScreenMatrix. MountainModel.cs:448-455: both the
        // sharp buffer (num = ViewWidth / buffer.Width) and blurB (num * 2 over its
        // half-res bounds) cover the same game area; under Engine.ScreenMatrix that
        // is the base 320x180 rect.
        // HiresSnow.cs:80-135: additive snow overlay + 50 additive snowflakes
        // drawn under Engine.ScreenMatrix, before the vignette.
        let hud_base = Layer::Ui.value();
        batch.begin();
        // MountainModel.cs:448-455: blurB at twice the scale of the sharp buffer;
        // both buffers are drawn in the HUD pass after the 3D scene is rendered.
        let _ = batch.push(
            SpriteDraw::new(
                GpuRenderer::SCENE3D_TEXTURE_ID,
                Vec2::ZERO,
                Vec2::from_f32s(BASE_W, BASE_H),
                ((0.0, 0.0), (1.0, 1.0)),
            )
            .with_screen(true)
            .with_layer(hud_base),
        );
        // MountainModel.cs:448-455: blurB at twice the scale of the sharp buffer.
        let _ = batch.push(
            SpriteDraw::new(
                GpuRenderer::SCENE3D_BLUR_TEXTURE_ID,
                Vec2::ZERO,
                Vec2::from_f32s(BASE_W, BASE_H),
                ((0.0, 0.0), (1.0, 1.0)),
            )
            .with_screen(true)
            .with_layer(hud_base + 1),
        );
        self.snow.render(batch, hud_base + 2);
        if self.vignette.is_some() {
            let _ = batch.push(
                SpriteDraw::new(
                    VIGNETTE_TEXTURE_ID,
                    Vec2::ZERO,
                    Vec2::from_f32s(BASE_W, BASE_H),
                    ((0.0, 0.0), (1.0, 1.0)),
                )
                .with_screen(true)
                .with_color([1.0, 1.0, 1.0, 0.2])
                .with_layer(hud_base + 3),
            );
        }
        batch.sort();
    }

    /// Upload the decoded mountain meshes and textures once per session.
    fn upload(&mut self, gpu: &mut GpuRenderer) {
        self.assets.upload(gpu);
        if let Some(v) = self.vignette.as_ref()
            && let Err(e) = gpu.upload_rgba(VIGNETTE_TEXTURE_ID, v.width, v.height, &v.rgba)
        {
            tracing::warn!(error = %e, "vignette upload failed");
        }
        if let Some(t) = self.snow.overlay()
            && let Err(e) = gpu.upload_rgba(
                GpuRenderer::SNOW_OVERLAY_TEXTURE_ID,
                t.width,
                t.height,
                &t.rgba,
            )
        {
            tracing::warn!(error = %e, "snow overlay upload failed");
        }
        if let Some(t) = self.snow.flake()
            && let Err(e) = gpu.upload_rgba(SNOWFLAKE_TEXTURE_ID, t.width, t.height, &t.rgba)
        {
            tracing::warn!(error = %e, "snowflake upload failed");
        }
    }
}
