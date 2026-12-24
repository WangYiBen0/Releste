//! HiDef 3D mesh rendering (depth-tested, textured triangle lists).
//!
//! Vanilla selects the HiDef graphics profile and a 24-bit depth buffer at startup:
//! Graphics.GraphicsProfile = GraphicsProfile.HiDef
//! (references/Celeste.exe.cs.d/Monocle/Engine.cs:116) and
//! PreferredDepthStencilFormat = DepthFormat.Depth24Stencil8
//! (references/Celeste.exe.cs.d/Monocle/Engine.cs:118). The mountain is then drawn
//! with a WorldViewProj shader and a clockwise face-culling rasterizer state
//! (references/Celeste.exe.cs.d/Celeste/MountainModel.cs:25-46, :279-302).
//!
//! This module exposes the GPU half of that pipeline. Simulation code never uses
//! f32 (AGENTS.md 5.1); these types live at the render boundary only.

use bytemuck::{Pod, Zeroable};

/// A vertex in a 3D mesh: position (xyz), UV (uv), normal (xyz).
///
/// Matches the interleaved .mesh stream written by the content pipeline
/// (8 f32 per vertex), so a converted OBJ can be uploaded without conversion.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct Mesh3DVertex {
    pub position: [f32; 3],
    pub uv: [f32; 2],
    pub normal: [f32; 3],
}

impl Mesh3DVertex {
    /// Interpret an interleaved .mesh float stream as GPU vertices.
    pub fn from_stream(stream: &[f32]) -> Vec<Self> {
        stream
            .as_chunks::<8>()
            .0
            .iter()
            .map(|v| Self {
                position: [v[0], v[1], v[2]],
                uv: [v[3], v[4]],
                normal: [v[5], v[6], v[7]],
            })
            .collect()
    }
}

/// Back-face culling mode (vanilla CullMode, MountainModel.cs:25-46).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CullMode {
    /// Vanilla CullNoneRasterizer (MountainModel.cs:31-33).
    None,
    /// Vanilla CullClockwiseFace, used by the mountain rasterizer
    /// (MountainModel.cs:25-27).
    Clockwise,
    /// Vanilla CullCounterClockwiseFace (MountainModel.cs:37-39).
    CounterClockwise,
}

impl CullMode {
    /// Index into the renderer's three prebuilt pipelines.
    pub fn index(self) -> usize {
        match self {
            Self::None => 0,
            Self::Clockwise => 1,
            Self::CounterClockwise => 2,
        }
    }
}

/// Which vanilla effect shades a 3D draw.
///
/// Vanilla keeps two effects for the mountain: `MountainRender.fx` (terrain, wall,
/// buildings, moon, bird) and `Texture.fx` (skybox, rings, billboards).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shading {
    /// Vanilla `Texture.fx`: sample * vertex color, no flip, no fog.
    /// Used by `Skybox.Draw` and `Ring.Draw` (Skybox.cs:53-66, Ring.cs:74-98).
    Texture,
    /// Vanilla `MountainRender.fx`: v-flipped sample, xz-distance fog,
    /// opaque alpha, no lighting (MountainRender.fx PS_Mountain / PS_Single).
    Mountain,
}

impl Shading {
    /// Index into the renderer's two shader sets.
    pub fn index(self) -> usize {
        match self {
            Self::Texture => 0,
            Self::Mountain => 1,
        }
    }
}

/// One 3D draw: a mesh, an optional texture and a transform.
#[derive(Debug, Clone, Copy)]
pub struct Draw3D {
    /// Id passed to GpuRenderer::register_mesh3d.
    pub mesh: u32,
    /// Texture id registered by GpuRenderer::upload_rgba.
    /// None draws flat white tinted geometry.
    pub texture: Option<u32>,
    /// WorldViewProj matrix in row-major order, exactly as the engine builds it.
    ///
    /// XNA multiplies row vectors on the left (clip = p * WVP). WGSL reads a
    /// `mat4x4` in column-major order, so uploading the row-major bytes directly
    /// makes `W * p == p * WVP` hold without an explicit transpose.
    pub wvp: [[f32; 4]; 4],
    /// Vertex/fragment tint, multiplied into the sampled texel (Texture shading).
    pub tint: [f32; 4],
    /// rgb = fog colour. Vanilla feeds fog.TopColor to the mountain effect
    /// (MountainModel.cs:293); the blend factor is derived from object-space xz
    /// distance in the shader.
    pub fog: [f32; 4],
    /// Which vanilla effect shades this draw.
    pub shading: Shading,
    pub cull: CullMode,
}

impl Draw3D {
    /// A draw with no texture, no fog, Texture shading.
    pub fn untextured(mesh: u32, wvp: [[f32; 4]; 4], tint: [f32; 4]) -> Self {
        Self {
            mesh,
            texture: None,
            wvp,
            tint,
            fog: [0.0, 0.0, 0.0, 0.0],
            shading: Shading::Texture,
            cull: CullMode::None,
        }
    }
}

/// Per-draw uniform. Must stay a multiple of 16 bytes for WGSL.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct MeshUniform {
    pub wvp: [[f32; 4]; 4],
    pub tint: [f32; 4],
    pub fog: [f32; 4],
}

/// Dynamic-offset slot size. wgpu requires 256-byte alignment.
pub(crate) const MESH_UNIFORM_STRIDE: u64 = 256;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_converts_to_vertices() {
        let stream = [1.0, 2.0, 3.0, 0.25, 0.75, 0.0, 1.0, 0.0];
        let v = Mesh3DVertex::from_stream(&stream);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].position, [1.0, 2.0, 3.0]);
        assert_eq!(v[0].uv, [0.25, 0.75]);
        assert_eq!(v[0].normal, [0.0, 1.0, 0.0]);
    }

    #[test]
    fn shading_indexes_pipelines() {
        assert_eq!(Shading::Texture.index(), 0);
        assert_eq!(Shading::Mountain.index(), 1);
    }
}
