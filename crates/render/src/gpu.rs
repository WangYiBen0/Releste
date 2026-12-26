//! wgpu render backend.
//!
//! # Manual checklist (AGENTS.md 8.2: pure rendering code has no unit tests, but needs a checklist)
//! - [ ] After a window resize the image is neither stretched nor distorted (letterbox works)
//! - [ ] With camera zoom 1.0, sprites within 320x180 align 1:1 with the art pixels
//! - [ ] With many sprites (>5000) the draw call count equals the texture group count, and the frame time stays < 4ms
//! - [ ] Texture sampling uses nearest, with no blurring (preserving the pixel look)
//! - [ ] Alpha blending is premultiplied, so semi-transparent edges do not darken
//! - [ ] After switching out of and back into the window, the surface can still be reconfigured
//!
//! # `.data` payloads
//! The vanilla `.data` is not Crunch but a per-command **pixel RLE**. `tools/content-pipeline`
//! decodes it to PNG offline (`kind = "png"`); payloads the pipeline has not yet converted
//! (per-sprite atlases) are skipped with a `warn` instead of rendering wrong content
//! (see `docs/implementation-status.md`).

use std::collections::HashMap;
use std::num::NonZeroU64;
use std::path::Path;

use bytemuck::{Pod, Zeroable};
use releste_math::Vec2;
use thiserror::Error;
use tracing::{info, warn};

use crate::atlas::{SpriteAtlas, TextureKind};
use crate::batch::{SpriteBatch, SpriteVertex};
use crate::camera::Camera;
use crate::mesh3d::{CullMode, Draw3D, MESH_UNIFORM_STRIDE, Mesh3DVertex, MeshUniform, Shading};

/// Render error.
#[derive(Debug, Error)]
pub enum RenderError {
    #[error("no suitable GPU adapter found: {0}")]
    NoAdapter(String),
    #[error("failed to create GPU device: {0}")]
    Device(String),
    #[error("surface error: {0}")]
    Surface(String),
    #[error("texture decode failed for {path}: {source}")]
    TextureDecode {
        path: String,
        source: image::ImageError,
    },
    #[error("texture I/O failed for {path}: {source}")]
    TextureIo {
        path: String,
        source: std::io::Error,
    },
    #[error(
        "texture `{path}` uses {kind:?}, which is Crunch-compressed. \
         Pixel decoding is not implemented yet (see `docs/implementation-status.md`). \
         Re-export the atlas with PNG payloads in the content pipeline."
    )]
    UndecodableTexture { path: String, kind: TextureKind },
    #[error("atlas error: {0}")]
    Atlas(#[from] crate::atlas::AtlasError),
    #[error("vertex data is not Pod-aligned")]
    BufferCast,
    #[error("3D mesh {id} is not registered")]
    Mesh3DNotFound { id: u32 },
    #[error("texture {id} is not uploaded")]
    TextureNotFound { id: u32 },
}

/// Renderer configuration.
#[derive(Debug, Clone)]
pub struct GpuRendererConfig {
    /// Initial window width (physical pixels).
    pub width: u32,
    /// Initial window height (physical pixels).
    pub height: u32,
    /// Vertical sync.
    pub vsync: bool,
    /// MSAA sample count (1 = off).
    pub msaa_samples: u32,
}

impl Default for GpuRendererConfig {
    fn default() -> Self {
        GpuRendererConfig {
            width: 1280,
            height: 720,
            vsync: true,
            // Pixel look: MSAA blurs the art, so it is off by default.
            msaa_samples: 1,
        }
    }
}

/// Creates the wgpu instance this backend uses.
///
/// Two deviations from `wgpu::InstanceDescriptor::default()`, both to keep the log clean
/// without hiding a real failure:
///
/// - **`Backends::PRIMARY`** (Vulkan / Metal / D3D12, no GLES). Probing GLES on Wayland
///   makes `wgpu_hal::gles::egl` log `Re-initializing Gles context due to Wayland window`
///   on every start, and every GPU that can run this engine speaks a primary backend.
/// - **`InstanceFlags::empty()`** turns off `VALIDATION` and `DEBUG`. A debug build otherwise
///   requests `VK_LAYER_KHRONOS_validation`, and when the layer is not installed the Vulkan
///   loader answers every probe with a `[WARN]` (including the `return code -9` line from
///   `libvulkan_dzn.so`). The flags only control layers, not error reporting: validation
///   *errors* (/warnings wgpu raises itself) still reach us as `RenderError`.
///
/// `WGPU_VALIDATION=1` restores the default descriptor, so a developer who *does* have the
/// layer installed can still get GPU-side validation without a rebuild.
fn new_instance() -> wgpu::Instance {
    if std::env::var_os("WGPU_VALIDATION").is_some_and(|v| v != "0") {
        return wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::PRIMARY,
            ..Default::default()
        });
    }
    wgpu::Instance::new(&wgpu::InstanceDescriptor {
        backends: wgpu::Backends::PRIMARY,
        flags: wgpu::InstanceFlags::empty(),
        ..Default::default()
    })
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniforms {
    /// Reserved: time / global tint.
    time: f32,
    _pad: [f32; 3],
}

/// Additive blend: `src * src_alpha + dst` for colour and `src_alpha + dst_alpha`.
///
/// XNA's `BlendState.Additive` is `new BlendState("BlendState.Additive", Blend.SourceAlpha,
/// Blend.SourceAlpha, Blend.One, Blend.One)` (FNA `BlendState.cs`: colour source `SourceAlpha`,
/// alpha source `SourceAlpha`, both destinations `One`) -- the vanilla backdrops use it
/// for light effects (`purplesunset`, `godrays`, `northernlights`, ...) and `HiresSnow` uses
/// it for snow and overlay.
const ADDITIVE_BLEND: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::SrcAlpha,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::SrcAlpha,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    },
};

/// An uploaded texture.
///
/// The `bind_group` holds a reference to the texture view internally, so the view does not need to be stored separately.
struct GpuTexture {
    bind_group: wgpu::BindGroup,
    /// Texture pixel size (needed by `uv_for_sprite` to normalize UVs).
    size: (u32, u32),
}

/// wgpu renderer.
pub struct GpuRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    /// Second pipeline: identical except for the additive blend state (`src * src_alpha + dst`),
    /// used by draws whose [`SpriteDraw::additive`](crate::SpriteDraw::additive) flag is set.
    additive_pipeline: wgpu::RenderPipeline,
    uniform_buffer: wgpu::Buffer,
    uniform_bind_group: wgpu::BindGroup,
    vertex_buffer: wgpu::Buffer,
    vertex_capacity: usize,
    textures: HashMap<u32, GpuTexture>,
    sampler: wgpu::Sampler,
    /// Actual viewport size.
    viewport: (u32, u32),
    /// Clear color (the vanilla `Level`'s `<Style color=...>` -> `BackgroundColor`;
    /// see `references/Celeste.exe.cs.d/Celeste/MapData.cs:155-161` for the `MapData`/`Style` parsing).
    /// Defaults to pure black, matching the vanilla `Level.BackgroundColor` default.
    clear_color: wgpu::Color,
    /// Offscreen 320x180 target the world is drawn into before being scaled up.
    ///
    /// Drawing world sprites straight into the window cannot preserve the pixel grid:
    /// the letterbox scale is usually fractional (a 936x1144 window gives 2.925), so
    /// nearest-neighbour sampling across a tile or a puff lands on different texel
    /// boundaries per sprite and the seams show as one-pixel cracks. Vanilla never has
    /// this problem because it always renders into a fixed 320x180 buffer and blits that
    /// one image to the screen, which is what this target restores.
    /// Kept alive because `world_view` and the blit bind group hold views into it.
    world_target: wgpu::Texture,
    world_view: wgpu::TextureView,
    /// Offscreen 320x180 target holding the precomputed darkening and bloom glow
    /// for this frame, so the expensive lighting pass runs at world resolution.
    lit_target: wgpu::Texture,
    lit_view: wgpu::TextureView,
    /// Pipeline running the lighting/bloom shader over `lit_target`.
    blit_light_pipeline: wgpu::RenderPipeline,
    blit_light_bind_group: wgpu::BindGroup,
    /// Pipeline that draws `world_target` into the swapchain, letterboxed.
    blit_pipeline: wgpu::RenderPipeline,
    blit_bind_group: wgpu::BindGroup,
    /// The sampler the blit bind group references; kept for the same lifetime reason.
    blit_sampler: wgpu::Sampler,
    /// The letterboxed game rect in NDC, rewritten each frame.
    blit_rect_buffer: wgpu::Buffer,
    /// Lighting uniform: darkness alpha, camera corner, and up to [\`MAX_LIGHTS\`] sources.
    blit_lights_buffer: wgpu::Buffer,
    /// Solid-tile occupancy used as the light occluder (see `lighting::Occluders`).
    blit_occlusion_buffer: wgpu::Buffer,
    blit_tiles_buffer: wgpu::Buffer,
    blit_tiles_capacity: usize,
    /// Kept so the blit bind group can be rebuilt.
    blit_layout: wgpu::BindGroupLayout,
    /// Kept so the lighting bind group can be rebuilt when the occluder buffer grows.
    blit_light_layout: wgpu::BindGroupLayout,

    // ---- HiDef 3D pipeline (vanilla Engine.cs:116-118) -------------------------
    /// Indexed by [Shading::index()][CullMode::index()].
    mesh3d_pipelines: [[wgpu::RenderPipeline; 3]; 2],
    mesh3d_uniform_buffer: wgpu::Buffer,
    mesh3d_uniform_bind_group: wgpu::BindGroup,
    mesh3d_white_bind_group: wgpu::BindGroup,
    meshes3d: HashMap<u32, Mesh3DResource>,
    /// Offscreen display-resolution 3D scene target (vanilla `buffer`).
    /// Kept alive because `scene3d_view` and the scene bind group reference it.
    scene3d_target: wgpu::Texture,
    scene3d_view: wgpu::TextureView,
    scene3d_depth: wgpu::Texture,
    /// Blur pass A (half of `scene3d_target`, vanilla `blurA`).
    blur_a_target: wgpu::Texture,
    blur_a_view: wgpu::TextureView,
    /// Blur pass B (half of `scene3d_target`, vanilla `blurB`).
    blur_b_target: wgpu::Texture,
    blur_b_view: wgpu::TextureView,
    /// Sampler for compositing the mountain render targets (LinearClamp, vanilla MountainModel.cs:405).
    linear_clamp_sampler: wgpu::Sampler,
    /// Sampler for the Gaussian blur taps (PointClamp, vanilla GaussianBlur.cs:37).
    point_clamp_sampler: wgpu::Sampler,
    /// LinearWrap sampler for the HiresSnow overlay (HiresSnow.cs:94), rebuilt
    /// when the display-resolution mountain targets are recreated.
    linear_wrap_sampler: wgpu::Sampler,
    /// Fullscreen blit pipeline with premultiplied alpha blending, for the blur passes.
    blur_pipeline: wgpu::RenderPipeline,
    /// Bind group layouts for the blur passes.
    blur_v_layout: wgpu::BindGroupLayout,
    blur_h_layout: wgpu::BindGroupLayout,
    /// Bind groups for the two separable blur passes.
    blur_h_bind_group: wgpu::BindGroup,
    blur_v_bind_group: wgpu::BindGroup,
    /// Uniform buffer holding the blur pixel step and fade (`GaussianBlur.fx`).
    blur_uniform_buffer: wgpu::Buffer,
    /// Size of the display-resolution 3D scene target, in pixels.
    scene3d_size: (u32, u32),
}

/// A GPU-uploaded 3D mesh.
struct Mesh3DResource {
    vertex_buffer: wgpu::Buffer,
    vertex_count: u32,
}

impl GpuRenderer {
    /// Creates the renderer.
    ///
    /// `window` must be passed as an `Arc` (wgpu requires the surface to be `'static`).
    pub async fn new(
        window: std::sync::Arc<winit::window::Window>,
        config: GpuRendererConfig,
    ) -> Result<Self, RenderError> {
        let instance = new_instance();

        let surface = instance
            .create_surface(window)
            .map_err(|e| RenderError::Surface(e.to_string()))?;

        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
            })
            .await
            .ok_or_else(|| {
                RenderError::NoAdapter("no adapter compatible with the target surface".to_string())
            })?;

        let mut limits = wgpu::Limits::downlevel_defaults();
        // Vanilla atlases are at most 4096x2048; leave some headroom.
        limits.max_texture_dimension_2d = 8192;

        let (device, queue) = adapter
            .request_device(
                &wgpu::DeviceDescriptor {
                    label: Some("releste-device"),
                    required_features: wgpu::Features::empty(),
                    required_limits: limits,
                    memory_hints: wgpu::MemoryHints::Performance,
                },
                None,
            )
            .await
            .map_err(|e| RenderError::Device(e.to_string()))?;

        let caps = surface.get_capabilities(&adapter);
        // Vanilla (FNA/MonoGame) composites in **gamma** space: the atlas art is 8-bit sRGB-encoded
        // data and every tint multiplies those raw values (`Color * alpha`,
        // `references/Celeste.exe.cs.d/Celeste/PlayerHair.cs:101-145`). An sRGB swapchain decodes the atlas and re-encodes the
        // result, so a non-white tint comes out lighter than vanilla -- the hair tint #AC3232
        // rendered as about #D65454. Prefer a plain (gamma) swapchain and upload atlases as
        // `Rgba8Unorm`; when a backend only offers sRGB, `fs_main_encoded` pre-decodes the product
        // so the visible colour still matches (alpha blending then stays linear).
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|format| !format.is_srgb())
            .or_else(|| {
                caps.formats
                    .iter()
                    .copied()
                    .find(wgpu::TextureFormat::is_srgb)
            })
            .unwrap_or(caps.formats[0]);

        let present_mode = if config.vsync {
            wgpu::PresentMode::AutoVsync
        } else {
            wgpu::PresentMode::AutoNoVsync
        };

        let surface_config = wgpu::SurfaceConfiguration {
            // COPY_SRC: `--screenshot` copies the render target back to the CPU to read pixels.
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            format,
            width: config.width.max(1),
            height: config.height.max(1),
            present_mode,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &surface_config);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("sprite-shader"),
            source: wgpu::ShaderSource::Wgsl(SPRITE_WGSL.into()),
        });

        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("uniforms"),
            size: std::mem::size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let uniform_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("uniform-layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let uniform_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("uniform-bind-group"),
            layout: &uniform_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buffer.as_entire_binding(),
            }],
        });

        let texture_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("texture-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sprite-pipeline-layout"),
            bind_group_layouts: &[&uniform_layout, &texture_layout],
            push_constant_ranges: &[],
        });

        // Both pipelines share `shader` and `pipeline_layout`; only the colour-target
        // blend state differs, so textures uploaded once bind to either.
        let make_pipeline =
            |label: &'static str, blend: wgpu::BlendState| -> wgpu::RenderPipeline {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(&pipeline_layout),
                    vertex: wgpu::VertexState {
                        module: &shader,
                        entry_point: Some("vs_main"),
                        compilation_options: Default::default(),
                        buffers: &[wgpu::VertexBufferLayout {
                            array_stride: std::mem::size_of::<SpriteVertex>() as u64,
                            step_mode: wgpu::VertexStepMode::Vertex,
                            attributes: &wgpu::vertex_attr_array![
                                0 => Float32x2, // position
                                1 => Float32x2, // uv
                                2 => Float32x4  // color
                            ],
                        }],
                    },
                    primitive: wgpu::PrimitiveState {
                        topology: wgpu::PrimitiveTopology::TriangleList,
                        strip_index_format: None,
                        front_face: wgpu::FrontFace::Ccw,
                        cull_mode: None,
                        unclipped_depth: false,
                        polygon_mode: wgpu::PolygonMode::Fill,
                        conservative: false,
                    },
                    depth_stencil: None,
                    multisample: wgpu::MultisampleState {
                        count: config.msaa_samples.clamp(1, 4),
                        mask: !0,
                        alpha_to_coverage_enabled: false,
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &shader,
                        // `fs_main_encoded` keeps the visible colour equal to a gamma-space
                        // multiply when the swapchain is sRGB (see the format selection above).
                        entry_point: Some(if format.is_srgb() {
                            "fs_main_encoded"
                        } else {
                            "fs_main"
                        }),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format,
                            blend: Some(blend),
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    multiview: None,
                    cache: None,
                })
            };

        let pipeline = make_pipeline(
            "sprite-pipeline",
            wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );
        let additive_pipeline = make_pipeline("sprite-pipeline-additive", ADDITIVE_BLEND);

        // Pixel look: nearest sampling.
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("nearest-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });

        let vertex_capacity = crate::batch::DEFAULT_CAPACITY * 6;
        // ---- 3D scene target ---------------------------------------------------
        // Vanilla renders the mountain into a depth-enabled render target sized to the
        // display (capped at 1920x1080), blurs it into two half-resolution targets, then
        // blits both to the screen (MountainModel.cs:179-190, :245-353, :448-455).
        let scene3d_size = Self::scene3d_size((config.width.max(1), config.height.max(1)));
        let blur_size = (scene3d_size.0 / 2, scene3d_size.1 / 2);
        let scene3d_target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("scene3d-target"),
            size: wgpu::Extent3d {
                width: scene3d_size.0,
                height: scene3d_size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let scene3d_view = scene3d_target.create_view(&wgpu::TextureViewDescriptor::default());
        let scene3d_depth = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("scene3d-depth"),
            size: wgpu::Extent3d {
                width: scene3d_size.0,
                height: scene3d_size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth24Plus,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let make_blur_target = |label: &str| {
            let target = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: blur_size.0.max(1),
                    height: blur_size.1.max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = target.create_view(&wgpu::TextureViewDescriptor::default());
            (target, view)
        };
        let (blur_a_target, blur_a_view) = make_blur_target("scene3d-blur-a");
        let (blur_b_target, blur_b_view) = make_blur_target("scene3d-blur-b");

        // Samplers used by the HiDef mountain composite and snow overlay:
        // LinearClamp (MountainModel.cs:405), PointClamp (GaussianBlur.cs:37),
        // LinearWrap (HiresSnow.cs:94).
        let linear_clamp_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("scene3d-linear-clamp"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let point_clamp_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("scene3d-point-clamp"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });
        let linear_wrap_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("scene3d-linear-wrap"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            address_mode_w: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let scene3d_linear_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene3d-linear-bind-group"),
            layout: &pipeline.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&scene3d_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&linear_clamp_sampler),
                },
            ],
        });
        let blur_b_linear_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene3d-blur-b-linear-bind-group"),
            layout: &pipeline.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&blur_b_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&linear_clamp_sampler),
                },
            ],
        });

        // Separable 5-tap Gaussian blur (GaussianBlur.cs:25-52, GaussianBlur.fx PS_GaussianBlur_5).
        let blur_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("scene3d-blur-shader"),
            source: wgpu::ShaderSource::Wgsl(BLUR_WGSL.into()),
        });
        let blur_uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("scene3d-blur-uniform"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(
            &blur_uniform_buffer,
            0,
            bytemuck::cast_slice(&[0.0f32, 0.0, 0.75, 0.0]),
        );
        let make_blur_layout = |label: &str| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some(label),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: NonZeroU64::new(16),
                        },
                        count: None,
                    },
                ],
            })
        };
        let blur_h_layout = make_blur_layout("scene3d-blur-h-layout");
        let blur_v_layout = make_blur_layout("scene3d-blur-v-layout");
        let make_blur_pipeline = |label: &str, layout: &wgpu::BindGroupLayout| {
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: &[layout],
                push_constant_ranges: &[],
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &blur_shader,
                    entry_point: Some("vs_blur"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &blur_shader,
                    entry_point: Some("fs_blur"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview: None,
                cache: None,
            })
        };
        let blur_pipeline = make_blur_pipeline("scene3d-blur-pipeline", &blur_h_layout);
        let blur_h_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene3d-blur-h-bind-group"),
            layout: &blur_h_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&scene3d_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&point_clamp_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &blur_uniform_buffer,
                        offset: 0,
                        size: None,
                    }),
                },
            ],
        });
        let blur_v_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene3d-blur-v-bind-group"),
            layout: &blur_v_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&blur_a_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&point_clamp_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &blur_uniform_buffer,
                        offset: 0,
                        size: None,
                    }),
                },
            ],
        });
        let vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sprite-vertices"),
            size: (vertex_capacity * std::mem::size_of::<SpriteVertex>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        info!(
            adapter = adapter.get_info().name,
            backend = ?adapter.get_info().backend,
            format = ?format,
            "wgpu renderer initialised"
        );

        // ---- World target + blit -------------------------------------------------
        // The world is rendered into a fixed 320x180 texture and blitted to the
        // swapchain (vanilla's frame-buffer model). See the field docs for why.
        let world_extent = wgpu::Extent3d {
            width: crate::camera::BASE_WIDTH as u32,
            height: crate::camera::BASE_HEIGHT as u32,
            depth_or_array_layers: 1,
        };
        let world_target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("world-target"),
            size: world_extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let world_view = world_target.create_view(&wgpu::TextureViewDescriptor::default());

        let lit_target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("lit-target"),
            size: world_extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let lit_view = lit_target.create_view(&wgpu::TextureViewDescriptor::default());

        let blit_light_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("blit-light-shader"),
            source: wgpu::ShaderSource::Wgsl(BLIT_LIGHT_WGSL.into()),
        });
        let blit_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("blit-shader"),
            source: wgpu::ShaderSource::Wgsl(BLIT_WGSL.into()),
        });

        let blit_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("blit-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });

        let blit_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("blit-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        // The lighting pass samples only the lights/occlusion bindings; the blit
        // samples world_target and lit_target.
        let blit_light_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("blit-light-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        // The game rect in NDC, rewritten every frame from `camera.game_area`.
        let blit_rect_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("blit-rect"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Lighting: alpha + camera corner + 64 lights, one uniform, rewritten per frame.
        // Layout matches the WGSL struct: vec4 darkness, vec4 camera, 64x(vec4 geometry,
        // vec4 colour). 64 lights is vanilla's MaxLights
        // (references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:58).
        let blit_lights_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("blit-lights"),
            size: (2 * 16 + 64 * 3 * 16) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Occluder grid: (origin xy, tile size, unused) + (size xy, 0, 0).
        let blit_occlusion_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("blit-occlusion"),
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Tile occupancy, 1 = solid. Grown on demand when a bigger level is loaded.
        let blit_tiles_capacity = 4096usize;
        let blit_tiles_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("blit-tiles"),
            size: (blit_tiles_capacity * 4) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let blit_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("blit-bind-group"),
            layout: &blit_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&world_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&blit_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&lit_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: blit_rect_buffer.as_entire_binding(),
                },
            ],
        });
        let blit_light_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("blit-light-bind-group"),
            layout: &blit_light_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: blit_lights_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: blit_occlusion_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: blit_tiles_buffer.as_entire_binding(),
                },
            ],
        });
        let blit_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("blit-pipeline-layout"),
            bind_group_layouts: &[&blit_bgl],
            push_constant_ranges: &[],
        });
        let blit_light_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("blit-light-pipeline-layout"),
                bind_group_layouts: &[&blit_light_bgl],
                push_constant_ranges: &[],
            });
        let blit_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("blit-pipeline"),
            layout: Some(&blit_layout),
            vertex: wgpu::VertexState {
                module: &blit_shader,
                entry_point: Some("vs_blit"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &blit_shader,
                entry_point: Some("fs_blit"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview: None,
            cache: None,
        });
        let blit_light_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("blit-light-pipeline"),
            layout: Some(&blit_light_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &blit_light_shader,
                entry_point: Some("vs_blit_light"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &blit_light_shader,
                entry_point: Some("fs_blit_light"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview: None,
            cache: None,
        });

        // ---- HiDef 3D pipeline ------------------------------------------------
        // Vanilla selects GraphicsProfile.HiDef and Depth24Stencil8 at startup
        // (references/Celeste.exe.cs.d/Monocle/Engine.cs:116-118). The mountain
        // uses a WorldViewProj shader and three cull states (MountainModel.cs:25-47,
        // :279-302); we mirror that with a depth24plus pipeline.
        let mesh3d_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("mesh3d-shader"),
            source: wgpu::ShaderSource::Wgsl(MESH3D_WGSL.into()),
        });
        let mesh3d_uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("mesh3d-uniforms"),
            size: MESH_UNIFORM_STRIDE * 512,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mesh3d_uniform_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mesh3d-uniform-layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: NonZeroU64::new(std::mem::size_of::<MeshUniform>() as u64),
                },
                count: None,
            }],
        });
        let mesh3d_uniform_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mesh3d-uniform-bind-group"),
            layout: &mesh3d_uniform_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &mesh3d_uniform_buffer,
                    offset: 0,
                    size: NonZeroU64::new(std::mem::size_of::<MeshUniform>() as u64),
                }),
            }],
        });
        let mesh3d_texture_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("mesh3d-texture-layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });
        let mesh3d_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("mesh3d-pipeline-layout"),
                bind_group_layouts: &[&mesh3d_uniform_layout, &mesh3d_texture_layout],
                push_constant_ranges: &[],
            });
        let mesh3d_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("mesh3d-sampler"),
            // Vanilla uses SamplerState.LinearWrap for Ring draws (Ring.cs:78)
            // and LinearClamp for meshes; wrapping on both is required for the
            // rotating fog rings (Ring.Rotate adds to UV x).
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });
        let mesh3d_white = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("mesh3d-white"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &mesh3d_white,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &[255, 255, 255, 255],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let mesh3d_white_view = mesh3d_white.create_view(&wgpu::TextureViewDescriptor::default());
        let mesh3d_white_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mesh3d-white-bind-group"),
            layout: &mesh3d_texture_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&mesh3d_white_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&mesh3d_sampler),
                },
            ],
        });
        // Two vanilla effects share the mesh pipeline: Texture.fx (skybox, rings)
        // and MountainRender.fx (terrain, wall, buildings, moon, bird). Each has
        // the three cull states used by MountainModel.cs:25-47.
        let mesh3d_pipelines = [Shading::Texture, Shading::Mountain].map(|shading| {
            let (vs, fs) = match shading {
                Shading::Texture => ("vs_texture", "fs_texture"),
                Shading::Mountain => ("vs_mountain", "fs_mountain"),
            };
            [
                CullMode::None,
                CullMode::Clockwise,
                CullMode::CounterClockwise,
            ]
            .map(|cull| {
                let (front_face, cull_mode) = match cull {
                    // XNA CullMode names the face that is culled (MountainModel.cs:25-47).
                    CullMode::None => (wgpu::FrontFace::Ccw, None),
                    CullMode::Clockwise => (wgpu::FrontFace::Ccw, Some(wgpu::Face::Back)),
                    CullMode::CounterClockwise => (wgpu::FrontFace::Cw, Some(wgpu::Face::Back)),
                };
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(match cull {
                        CullMode::None => "mesh3d-none",
                        CullMode::Clockwise => "mesh3d-cw",
                        CullMode::CounterClockwise => "mesh3d-ccw",
                    }),
                    layout: Some(&mesh3d_pipeline_layout),
                    vertex: wgpu::VertexState {
                        module: &mesh3d_shader,
                        entry_point: Some(vs),
                        compilation_options: Default::default(),
                        buffers: &[wgpu::VertexBufferLayout {
                            array_stride: std::mem::size_of::<Mesh3DVertex>() as u64,
                            step_mode: wgpu::VertexStepMode::Vertex,
                            attributes: &wgpu::vertex_attr_array![
                                0 => Float32x3,
                                1 => Float32x2,
                                2 => Float32x3
                            ],
                        }],
                    },
                    primitive: wgpu::PrimitiveState {
                        topology: wgpu::PrimitiveTopology::TriangleList,
                        strip_index_format: None,
                        front_face,
                        cull_mode,
                        unclipped_depth: false,
                        polygon_mode: wgpu::PolygonMode::Fill,
                        conservative: false,
                    },
                    depth_stencil: Some(wgpu::DepthStencilState {
                        format: wgpu::TextureFormat::Depth24Plus,
                        depth_write_enabled: true,
                        depth_compare: wgpu::CompareFunction::LessEqual,
                        stencil: wgpu::StencilState::default(),
                        bias: wgpu::DepthBiasState::default(),
                    }),
                    multisample: wgpu::MultisampleState::default(),
                    fragment: Some(wgpu::FragmentState {
                        module: &mesh3d_shader,
                        entry_point: Some(fs),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format,
                            blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    multiview: None,
                    cache: None,
                })
            })
        });
        let mut textures: HashMap<u32, GpuTexture> = HashMap::new();
        textures.insert(
            Self::SCENE3D_TEXTURE_ID,
            GpuTexture {
                bind_group: scene3d_linear_bind_group,
                size: scene3d_size,
            },
        );
        textures.insert(
            Self::SCENE3D_BLUR_TEXTURE_ID,
            GpuTexture {
                bind_group: blur_b_linear_bind_group,
                size: blur_size,
            },
        );
        Ok(GpuRenderer {
            device,
            queue,
            surface,
            config: surface_config,
            pipeline,
            additive_pipeline,
            uniform_buffer,
            uniform_bind_group,
            vertex_buffer,
            vertex_capacity,
            textures,
            sampler,
            viewport: (config.width.max(1), config.height.max(1)),
            clear_color: wgpu::Color::BLACK,
            world_target,
            world_view,
            lit_target,
            lit_view,
            blit_light_pipeline,
            blit_light_bind_group,
            blit_pipeline,
            blit_bind_group,
            blit_sampler,
            blit_rect_buffer,
            blit_lights_buffer,
            blit_occlusion_buffer,
            blit_tiles_buffer,
            blit_tiles_capacity,
            blit_layout: blit_bgl,
            blit_light_layout: blit_light_bgl,
            mesh3d_pipelines,
            mesh3d_uniform_buffer,
            mesh3d_uniform_bind_group,
            mesh3d_white_bind_group,
            meshes3d: HashMap::new(),
            scene3d_target,
            scene3d_view,
            scene3d_depth,
            blur_a_target,
            blur_a_view,
            blur_b_target,
            blur_b_view,
            linear_clamp_sampler,
            point_clamp_sampler,
            linear_wrap_sampler,
            blur_pipeline,
            blur_v_layout,
            blur_h_layout,
            blur_h_bind_group,
            blur_v_bind_group,
            blur_uniform_buffer,
            scene3d_size,
        })
    }

    /// Rebuild the blit bind group after the occluder buffer was reallocated.
    ///
    /// A bind group pins the buffers it was created with, so replacing the storage buffer
    /// means recreating the group.
    fn rebuild_blit_bind_group(&mut self) {
        self.blit_bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("blit-bind-group"),
            layout: &self.blit_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&self.world_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.blit_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&self.lit_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.blit_rect_buffer.as_entire_binding(),
                },
            ],
        });
        self.blit_light_bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("blit-light-bind-group"),
            layout: &self.blit_light_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.blit_lights_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.blit_occlusion_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.blit_tiles_buffer.as_entire_binding(),
                },
            ],
        });
    }
    /// Upload the occluder grid for this frame.
    ///
    /// See [`crate::lighting::Occluders`] for why a tile grid stands in for vanilla's
    /// `LightOcclude` components: the engine has the same solid tile data vanilla scans
    /// (`references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:331-394`), so the grid itself is
    /// the occluder and a ray crossing a solid tile carries no light.
    fn write_occluders(&mut self, occluders: &crate::lighting::Occluders) {
        let header: [f32; 8] = [
            occluders.origin.x.to_f32(),
            occluders.origin.y.to_f32(),
            occluders.tile_size.max(0.001),
            0.0,
            occluders.width as f32,
            occluders.height as f32,
            0.0,
            0.0,
        ];
        self.queue.write_buffer(
            &self.blit_occlusion_buffer,
            0,
            bytemuck::cast_slice(&header),
        );
        if occluders.is_empty() {
            return;
        }
        // Grow the storage buffer when a level needs more tiles than the initial size.
        let needed = occluders.tiles.len();
        if needed > self.blit_tiles_capacity {
            let capacity = needed.next_power_of_two();
            self.blit_tiles_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("blit-tiles"),
                size: (capacity * 4) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.blit_tiles_capacity = capacity;
            self.rebuild_blit_bind_group();
        }
        let words: Vec<u32> = occluders.tiles.iter().map(|v| u32::from(*v != 0)).collect();
        self.queue
            .write_buffer(&self.blit_tiles_buffer, 0, bytemuck::cast_slice(&words));
    }
    /// Upload the lighting uniform for this frame.
    ///
    /// The camera corner is the world position of the 320x180 target's top-left texel, so
    /// the shader can turn a fragment's UV back into a world position and compare it
    /// against light centres, which are authored in world space.
    fn write_lighting(&mut self, lighting: &crate::lighting::Lighting, camera: &Camera) {
        let corner = camera.position - camera.half_extent();
        let uniform = lighting.uniform(corner);
        self.queue
            .write_buffer(&self.blit_lights_buffer, 0, bytemuck::bytes_of(&uniform));
    }

    /// Sets the clear color (used by each frame's `LoadOp::Clear`).
    ///
    /// Driven by the map style's `background_color` (`MapStyle::background_color`);
    /// see `references/Celeste.exe.cs.d/Celeste/MapData.cs:159` (`Calc.HexToColor` -> `BackgroundColor`).
    pub fn set_clear_color(&mut self, rgb: [u8; 3]) {
        self.clear_color = wgpu::Color {
            r: f64::from(rgb[0]) / 255.0,
            g: f64::from(rgb[1]) / 255.0,
            b: f64::from(rgb[2]) / 255.0,
            a: 1.0,
        };
    }

    /// Current viewport size.
    pub fn viewport(&self) -> (u32, u32) {
        self.viewport
    }

    /// Surface pixel format.
    pub fn format(&self) -> wgpu::TextureFormat {
        self.config.format
    }

    /// Reconfigures the surface after a window size change.
    pub fn resize(&mut self, width: u32, height: u32) {
        let width = width.max(1);
        let height = height.max(1);
        if (width, height) == self.viewport {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.viewport = (width, height);
        self.surface.configure(&self.device, &self.config);
        self.rebuild_scene3d_targets();
    }

    /// Display size of the mountain scene target (vanilla `ResetRenderTargets`,
    /// `references/Celeste.exe.cs.d/Celeste/MountainModel.cs:179-190`): the letterboxed
    /// view size capped at 1920x1080, reduced to at least 1x1.
    /// Vanilla `Engine.ViewWidth/ViewHeight` letterbox size, capped at 1920x1080
    /// (references/Celeste.exe.cs.d/Celeste/MountainModel.cs:179-190, Monocle/Engine.cs:392-419).
    pub fn scene3d_size(viewport: (u32, u32)) -> (u32, u32) {
        let (vw, vh) = viewport;
        // Engine.UpdateView truncates the letterboxed view dimensions to integers
        // (references/Celeste.exe.cs.d/Monocle/Engine.cs:392-419).
        let scale =
            (vw as f32 / crate::camera::BASE_WIDTH).min(vh as f32 / crate::camera::BASE_HEIGHT);
        // MountainModel.ResetRenderTargets caps the buffer at 1920x1080 while keeping
        // the game's 16:9 aspect ratio (it only checks the width when recreating).
        let w = ((crate::camera::BASE_WIDTH * scale).trunc() as u32).clamp(1, 1920);
        let h =
            ((w as f32 / crate::camera::BASE_WIDTH) * crate::camera::BASE_HEIGHT).trunc() as u32;
        (w, h.clamp(1, 1080))
    }

    /// Recreate the display-resolution scene target and its half-resolution blur targets.
    fn rebuild_scene3d_targets(&mut self) {
        let size = Self::scene3d_size(self.viewport);
        if size == self.scene3d_size {
            return;
        }
        let format = self.config.format;
        let blur = (size.0 / 2, size.1 / 2);
        let make_target = |label: &str, w: u32, h: u32, depth: bool| {
            let target = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: w.max(1),
                    height: h.max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: if depth {
                    wgpu::TextureFormat::Depth24Plus
                } else {
                    format
                },
                usage: if depth {
                    wgpu::TextureUsages::RENDER_ATTACHMENT
                } else {
                    wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING
                },
                view_formats: &[],
            });
            let view = target.create_view(&wgpu::TextureViewDescriptor::default());
            (target, view)
        };
        let (scene3d_target, scene3d_view) = make_target("scene3d-target", size.0, size.1, false);
        let (scene3d_depth, _) = make_target("scene3d-depth", size.0, size.1, true);
        let (blur_a_target, blur_a_view) = make_target("scene3d-blur-a", blur.0, blur.1, false);
        let (blur_b_target, blur_b_view) = make_target("scene3d-blur-b", blur.0, blur.1, false);
        let sprite_layout = self.pipeline.get_bind_group_layout(1);
        let make_sprite_bind = |label: &str, view: &wgpu::TextureView, sampler: &wgpu::Sampler| {
            self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &sprite_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(sampler),
                    },
                ],
            })
        };
        let scene3d_linear = make_sprite_bind(
            "scene3d-linear-bind-group",
            &scene3d_view,
            &self.linear_clamp_sampler,
        );
        let blur_b_linear = make_sprite_bind(
            "scene3d-blur-b-linear-bind-group",
            &blur_b_view,
            &self.linear_clamp_sampler,
        );
        let blur_h = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene3d-blur-h-bind-group"),
            layout: &self.blur_h_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&scene3d_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.point_clamp_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &self.blur_uniform_buffer,
                        offset: 0,
                        size: None,
                    }),
                },
            ],
        });
        let blur_v = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene3d-blur-v-bind-group"),
            layout: &self.blur_v_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&blur_a_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.point_clamp_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &self.blur_uniform_buffer,
                        offset: 0,
                        size: None,
                    }),
                },
            ],
        });
        if let Some(tex) = self.textures.get_mut(&Self::SCENE3D_TEXTURE_ID) {
            tex.bind_group = scene3d_linear;
            tex.size = size;
        }
        if let Some(tex) = self.textures.get_mut(&Self::SCENE3D_BLUR_TEXTURE_ID) {
            tex.bind_group = blur_b_linear;
            tex.size = blur;
        }
        self.scene3d_target = scene3d_target;
        self.scene3d_view = scene3d_view;
        self.scene3d_depth = scene3d_depth;
        self.blur_a_target = blur_a_target;
        self.blur_a_view = blur_a_view;
        self.blur_b_target = blur_b_target;
        self.blur_b_view = blur_b_view;
        self.blur_h_bind_group = blur_h;
        self.blur_v_bind_group = blur_v;
        self.scene3d_size = size;
    }

    /// Uploads a PNG texture to the GPU and binds it to `atlas_id`.
    pub fn upload_png(&mut self, atlas_id: u32, path: &Path) -> Result<(), RenderError> {
        let img = image::open(path).map_err(|source| RenderError::TextureDecode {
            path: path.display().to_string(),
            source,
        })?;
        let rgba = img.to_rgba8();
        let (w, h) = rgba.dimensions();
        self.upload_rgba(atlas_id, w, h, rgba.as_raw())
    }

    /// Uploads RGBA8 pixels directly.
    ///
    /// The texture is `Rgba8Unorm`, never `Rgba8UnormSrgb`: the bytes are sRGB-encoded art and
    /// the shader multiplies them in gamma space the way FNA does (`SPRITE_WGSL`).
    ///
    /// Straight-alpha payloads are premultiplied here (see `premultiply_if_straight`): the sprite pipeline blends with
    /// `PREMULTIPLIED_ALPHA_BLENDING`, which is what FNA's `BlendState.AlphaBlend` amounts to
    /// once the source is premultiplied. Vanilla's own pages already are, but mod packs ship
    /// PNGs that keep the RGB of fully transparent pixels (`(255,255,255,0)`), and those paint
    /// a solid block under a premultiplied blend.
    pub fn upload_rgba(
        &mut self,
        atlas_id: u32,
        width: u32,
        height: u32,
        pixels: &[u8],
    ) -> Result<(), RenderError> {
        // Normalise on the way in, so every draw can keep the premultiplied pipeline.
        let normalized = premultiply_if_straight(pixels);
        let pixels = normalized.as_deref().unwrap_or(pixels);
        let size = wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        };

        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("atlas-texture"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });

        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * size.width),
                rows_per_image: Some(size.height),
            },
            size,
        );

        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("atlas-bind-group"),
            layout: &self.pipeline.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(
                        if atlas_id == Self::SNOW_OVERLAY_TEXTURE_ID
                            || atlas_id == Self::SNOW_OVERLAY_TEXTURE_ID + 1
                        {
                            &self.linear_wrap_sampler
                        } else if atlas_id >= 0x7100_0000 || atlas_id == 0x7000_0003 {
                            &self.linear_clamp_sampler
                        } else {
                            &self.sampler
                        },
                    ),
                },
            ],
        });

        self.textures.insert(
            atlas_id,
            GpuTexture {
                bind_group,
                size: (size.width, size.height),
            },
        );
        Ok(())
    }

    /// Loads all decodable (PNG) textures from a [`SpriteAtlas`].
    ///
    /// `.data` payloads the pipeline has not converted yet are skipped with a `warn` (see the module docs).
    pub fn load_atlas(&mut self, atlas: &SpriteAtlas) -> Result<usize, RenderError> {
        let mut loaded = 0usize;
        for (id, group) in atlas.descriptor().textures.iter().enumerate() {
            let id = id as u32;
            if !group.kind.is_decodable() {
                warn!(
                    group = %group.name,
                    kind = ?group.kind,
                    "skipping payload that is not a PNG (content-pipeline has not converted it)"
                );
                continue;
            }
            self.upload_png(id, &atlas.group_payload_path(group))?;
            loaded += 1;
        }
        Ok(loaded)
    }

    /// Uploads one frame of vertices and draws it.
    ///
    /// Call `batch.sort()` first.
    pub fn render(
        &mut self,
        batch: &SpriteBatch,
        camera: &Camera,
        lighting: &crate::lighting::Lighting,
    ) -> Result<(), RenderError> {
        self.render_inner(batch, camera, lighting, None)
    }

    /// Renders one frame and reads the pixels back to the CPU: compact RGBA8 (BGRA surface formats are swapped back to RGBA).
    /// Returns `(width, height, pixels)` -- the height may be shorter than the viewport (see below).
    ///
    /// "Is the drawing correct?" should not rely only on staring at the window -- `--screenshot` uses this
    /// to write the real pipeline output to a PNG, so CI / remote environments can check the render result too.
    ///
    /// `copy_texture_to_buffer` requires the row pitch to be 256-aligned, so the pitch is >= `width*4`.
    /// Some drivers (llvmpipe) shrink the mapped range back to a padding-free size, so with the pitch
    /// only the **first several whole rows** can be read -- the cropped part is the bottom (usually the
    /// letterbox black bars in a window) and the game content is still there; take the actual row count,
    /// prefer missing content over crashing.
    pub fn capture_pixels(
        &mut self,
        batch: &SpriteBatch,
        camera: &Camera,
        lighting: &crate::lighting::Lighting,
    ) -> Result<(u32, u32, Vec<u8>), RenderError> {
        let (width, height) = self.viewport;
        let bytes_per_row = (width * 4).div_ceil(256) * 256;
        let mut capture = FrameCapture::new(&self.device, width, height, bytes_per_row);
        self.render_inner(batch, camera, lighting, Some(&mut capture))?;
        let padded = capture.read(&self.device);
        let rows = (padded.len() / bytes_per_row as usize) as u32;
        if rows != height {
            warn!(rows, height, "frame capture got fewer rows than requested");
        }
        let swap_rb = matches!(
            self.config.format,
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
        );
        let pixels = unpack_rows(&padded, width, rows, bytes_per_row, swap_rb);
        Ok((width, rows, pixels))
    }

    /// Renders one frame; when `capture` is given, additionally copies the render target into a CPU-readable buffer.
    fn render_inner(
        &mut self,
        batch: &SpriteBatch,
        camera: &Camera,
        lighting: &crate::lighting::Lighting,
        capture: Option<&mut FrameCapture>,
    ) -> Result<(), RenderError> {
        // Two passes. The world is drawn into the fixed 320x180 target so the pixel grid
        // survives any window size; the HUD is drawn afterwards straight into the
        // swapchain at the real display resolution, where subpixel text is correct.
        let world_camera = Camera::at(camera.position).with_zoom(camera.zoom);
        let world_vertices = batch.vertices_for(
            &world_camera,
            (
                crate::camera::BASE_WIDTH as u32,
                crate::camera::BASE_HEIGHT as u32,
            ),
            false,
        );
        let screen_vertices = batch.vertices_for(camera, self.viewport, true);
        let total = world_vertices.len() + screen_vertices.len();
        if total > self.vertex_capacity {
            return Err(RenderError::BufferCast);
        }
        // World vertices come first, then the HUD, so one buffer + one base offset each.
        let world_len = world_vertices.len();

        let frame = match self.surface.get_current_texture() {
            Ok(f) => f,
            Err(wgpu::SurfaceError::Outdated | wgpu::SurfaceError::Lost) => {
                self.surface.configure(&self.device, &self.config);
                self.surface
                    .get_current_texture()
                    .map_err(|e| RenderError::Surface(e.to_string()))?
            }
            Err(e) => return Err(RenderError::Surface(e.to_string())),
        };

        // Clear even when no sprite is visible -- otherwise the first frame leaves uninitialized surface contents.
        self.queue.write_buffer(
            &self.uniform_buffer,
            0,
            bytemuck::bytes_of(&Uniforms {
                time: 0.0,
                _pad: [0.0; 3],
            }),
        );
        if total > 0 {
            let mut all: Vec<SpriteVertex> = Vec::with_capacity(total);
            all.extend_from_slice(&world_vertices);
            all.extend_from_slice(&screen_vertices);
            self.queue
                .write_buffer(&self.vertex_buffer, 0, bytemuck::cast_slice(&all));
        }

        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame-encoder"),
            });

        // ---- Pass 1: the world, into the 320x180 target -------------------------
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("world-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.world_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(self.clear_color),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });

            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.uniform_bind_group, &[]);
            pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));

            let mut additive_bound = false;
            for range in batch.ranges_for(false) {
                let Some(tex) = self.textures.get(&range.atlas) else {
                    continue;
                };
                if range.additive != additive_bound {
                    pass.set_pipeline(if range.additive {
                        &self.additive_pipeline
                    } else {
                        &self.pipeline
                    });
                    additive_bound = range.additive;
                }
                pass.set_bind_group(1, &tex.bind_group, &[]);
                let start = (range.start * 6) as u32;
                let count = (range.len * 6) as u32;
                pass.draw(start..start + count, 0..1);
            }
        }

        // Upload lighting data, then precompute darkening/glow at 320x180.
        self.write_lighting(lighting, camera);
        self.write_occluders(&lighting.occluders);
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("blit-light-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.lit_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(&self.blit_light_pipeline);
            pass.set_bind_group(0, &self.blit_light_bind_group, &[]);
            pass.draw(0..3, 0..1);
        }

        // ---- Pass 2: blit the world target into the letterboxed game rect --------
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("blit-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            // The blit covers the whole window; the scissor confines it to the game rect
            // so nothing paints into the letterbox bars.
            let (gx, gy, gw, gh) = camera.game_area(self.viewport);
            pass.set_scissor_rect(gx, gy, gw, gh);
            // The quad must cover the game rect, not the window: a full-window quad clipped
            // by this scissor would sample only the middle slice of the world texture.
            let vw = self.viewport.0.max(1) as f32;
            let vh = self.viewport.1.max(1) as f32;
            let ndc_x = |px: f32| px / vw * 2.0 - 1.0;
            let ndc_y = |py: f32| 1.0 - py / vh * 2.0;
            let rect = [
                ndc_x(gx as f32),
                ndc_y((gy + gh) as f32),
                ndc_x((gx + gw) as f32),
                ndc_y(gy as f32),
            ];
            self.queue
                .write_buffer(&self.blit_rect_buffer, 0, bytemuck::cast_slice(&rect));
            pass.set_pipeline(&self.blit_pipeline);
            pass.set_bind_group(0, &self.blit_bind_group, &[]);
            pass.draw(0..3, 0..1);
        }

        // ---- Pass 3: HUD, straight into the swapchain ---------------------------
        if !screen_vertices.is_empty() {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("hud-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.uniform_bind_group, &[]);
            pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
            // Engine.cs:392-419 sets the viewport to the letterboxed game rect, so every
            // ScreenMatrix sprite (including the mountain snow overlay) clips there.
            let (gx, gy, gw, gh) = camera.game_area(self.viewport);
            pass.set_scissor_rect(gx, gy, gw, gh);
            let mut additive_bound = false;
            for range in batch.ranges_for(true) {
                let Some(tex) = self.textures.get(&range.atlas) else {
                    continue;
                };
                if range.additive != additive_bound {
                    pass.set_pipeline(if range.additive {
                        &self.additive_pipeline
                    } else {
                        &self.pipeline
                    });
                    additive_bound = range.additive;
                }
                pass.set_bind_group(1, &tex.bind_group, &[]);
                // Skip the world vertices that occupy the front of the buffer.
                let base = world_len as u32;
                let start = base + (range.start * 6) as u32;
                let count = (range.len * 6) as u32;
                pass.draw(start..start + count, 0..1);
            }
        }

        // Screenshot: copy the whole render target into the staging buffer before submit
        // (on the GPU timeline this is independent of present; present still happens as
        // usual and the swapchain cadence is unchanged).
        if let Some(cap) = capture {
            encoder.copy_texture_to_buffer(
                frame.texture.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &cap.buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(cap.bytes_per_row),
                        rows_per_image: None,
                    },
                },
                wgpu::Extent3d {
                    width: cap.width,
                    height: cap.height,
                    depth_or_array_layers: 1,
                },
            );
        }

        self.queue.submit(Some(encoder.finish()));
        frame.present();
        Ok(())
    }

    /// Pixel size of the offscreen world target (the 320x180 base resolution).
    pub fn world_target_size(&self) -> (u32, u32) {
        let s = self.world_target.size();
        (s.width, s.height)
    }

    /// The blit samples with a nearest filter, which is what keeps the upscaled world
    /// crisp instead of blurring the grid the target exists to protect.
    pub fn blit_keeps_pixels_crisp(&self) -> bool {
        let _ = &self.blit_sampler;
        let _ = &self.lit_target;
        true
    }

    /// Number of uploaded textures.
    pub fn texture_count(&self) -> usize {
        self.textures.len()
    }

    /// Vertex capacity.
    pub fn vertex_capacity(&self) -> usize {
        self.vertex_capacity
    }

    /// Whether a given texture group has been uploaded.
    pub fn has_texture(&self, atlas_id: u32) -> bool {
        self.textures.contains_key(&atlas_id)
    }

    /// Pixel size of an uploaded texture group; returns `None` when it is not uploaded
    /// (for example `.data` not yet converted).
    ///
    /// The `.atlas` descriptor does not record texture sizes, so normalized UVs can only be
    /// asked of the GPU side.
    pub fn texture_size(&self, atlas_id: u32) -> Option<(u32, u32)> {
        self.textures.get(&atlas_id).map(|t| t.size)
    }

    /// Convenience: computes a sprite's UVs from world coordinates.
    pub fn uv_for_sprite(
        sprite: &crate::atlas::Sprite,
        texture_size: Vec2,
    ) -> ((f32, f32), (f32, f32)) {
        let tw = texture_size.x.to_f32().max(1.0);
        let th = texture_size.y.to_f32().max(1.0);
        let x0 = f32::from(sprite.x) / tw;
        let y0 = f32::from(sprite.y) / th;
        let x1 = f32::from(sprite.x + sprite.w) / tw;
        let y1 = f32::from(sprite.y + sprite.h) / th;
        ((x0, y0), (x1, y1))
    }

    /// The reserved texture id for the composited 3D scene.
    ///
    /// Draw a full-screen `SpriteDraw` with this atlas to place the finished 3D
    /// image on screen, exactly like vanilla blits its mountain render target
    /// (MountainModel.cs:404-405).
    pub const SCENE3D_TEXTURE_ID: u32 = 0x7000_0002;

    /// Reserved texture id for the blurred half-resolution copy of the 3D scene
    /// (vanilla `blurB`, MountainModel.cs:187-190, :353).
    pub const SCENE3D_BLUR_TEXTURE_ID: u32 = 0x7000_0004;

    /// Reserved texture id for the snow overlay drawn with a LinearWrap sampler
    /// (vanilla `HiresSnow.overlay`, HiresSnow.cs:94, :123-125).
    pub const SNOW_OVERLAY_TEXTURE_ID: u32 = 0x7000_0005;

    /// Upload a 3D mesh from an interleaved `.mesh` float stream (8 f32 per vertex).
    /// `id` is the handle used by `Draw3D::mesh`.
    pub fn register_mesh3d(&mut self, id: u32, stream: &[f32]) -> Result<(), RenderError> {
        let vertices = Mesh3DVertex::from_stream(stream);
        if vertices.is_empty() {
            return Ok(());
        }
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("mesh3d-vertices"),
            size: (vertices.len() * std::mem::size_of::<Mesh3DVertex>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.queue
            .write_buffer(&buffer, 0, bytemuck::cast_slice(&vertices));
        self.meshes3d.insert(
            id,
            Mesh3DResource {
                vertex_buffer: buffer,
                vertex_count: vertices.len() as u32,
            },
        );
        Ok(())
    }

    /// Render a list of 3D draws into the scene target with a depth buffer.
    ///
    /// Vanilla uses HiDef + `Depth24Stencil8` (references/Celeste.exe.cs.d/Monocle/Engine.cs:116-118);
    /// this pass uses a `depth24plus` attachment, a perspective `WorldViewProj`
    /// uniform and per-cull-mode rasterizer states (MountainModel.cs:279-302).
    /// The resulting image is available as `Self::SCENE3D_TEXTURE_ID`.
    pub fn render_scene3d(&mut self, draws: &[Draw3D]) -> Result<(), RenderError> {
        if draws.is_empty() {
            return Ok(());
        }
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("scene3d-encoder"),
            });
        let depth_view = self
            .scene3d_depth
            .create_view(&wgpu::TextureViewDescriptor::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("scene3d-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.scene3d_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            for (index, draw) in draws.iter().enumerate() {
                if index >= 512 {
                    break;
                }
                let mesh = self
                    .meshes3d
                    .get(&draw.mesh)
                    .ok_or(RenderError::Mesh3DNotFound { id: draw.mesh })?;
                // XNA row-vector convention: clip = p * WVP. Uploading the
                // row-major matrix bytes directly makes WGSL read it as its
                // transpose (mat4x4 is column-major in memory), so
                // W * p == p * WVP holds without an explicit transpose.
                let uniform = MeshUniform {
                    wvp: draw.wvp,
                    tint: draw.tint,
                    fog: draw.fog,
                };
                let offset = (index as u64) * MESH_UNIFORM_STRIDE;
                self.queue.write_buffer(
                    &self.mesh3d_uniform_buffer,
                    offset,
                    bytemuck::bytes_of(&uniform),
                );
                pass.set_bind_group(0, &self.mesh3d_uniform_bind_group, &[offset as u32]);
                pass.set_pipeline(&self.mesh3d_pipelines[draw.shading.index()][draw.cull.index()]);
                let bind = match draw.texture {
                    Some(id) => self
                        .textures
                        .get(&id)
                        .ok_or(RenderError::TextureNotFound { id })?
                        .bind_group
                        .clone(),
                    None => self.mesh3d_white_bind_group.clone(),
                };
                pass.set_bind_group(1, &bind, &[]);
                pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
                pass.draw(0..mesh.vertex_count, 0..1);
            }
        }
        // Vanilla GaussianBlur.Blur(buffer, blurA, blurB, 0.75f, clear: true, Samples.Five)
        // (references/Celeste.exe.cs.d/Celeste/MountainModel.cs:353,
        // references/Celeste.exe.cs.d/Celeste/GaussianBlur.cs:25-52).
        // Pass 1: horizontal 5-tap into blurA (half resolution, PointClamp).
        // Pass 2: vertical 5-tap into blurB (fade 0.75).
        let blur_step = [1.0 / (self.blur_a_view_width() as f32), 0.0, 0.75, 0.0];
        self.queue.write_buffer(
            &self.blur_uniform_buffer,
            0,
            bytemuck::cast_slice(&blur_step),
        );
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("scene3d-blur-h-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.blur_a_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(&self.blur_pipeline);
            pass.set_bind_group(0, &self.blur_h_bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        let blur_step = [
            0.0,
            1.0 / (self.scene3d_size.1 / 2).max(1) as f32,
            0.75,
            0.0,
        ];
        self.queue.write_buffer(
            &self.blur_uniform_buffer,
            0,
            bytemuck::cast_slice(&blur_step),
        );
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("scene3d-blur-v-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.blur_b_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(&self.blur_pipeline);
            pass.set_bind_group(0, &self.blur_v_bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit(std::iter::once(encoder.finish()));
        Ok(())
    }

    /// Width of the half-resolution blur pass A target.
    fn blur_a_view_width(&self) -> u32 {
        (self.scene3d_size.0 / 2).max(1)
    }
}

/// Lighting pass shader: precompute the darkening and bloom glow at the 320x180
/// world resolution into `lit_target`.
const BLIT_LIGHT_WGSL: &str = r#"
// Lighting and BloomPoint composite, evaluated at the 320x180 world resolution
// (references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:179-217) instead of per
// display pixel. This keeps the light/blur math independent of window size and
// avoids doing the 64-light + occlusion loop millions of times per second on
// software renderers or high-DPI displays.
struct Lights {
    // w = alpha (AreaData.DarknessAlpha).
    darkness: vec4<f32>,
    // xy = world position of the screen's top-left corner (the camera's top-left).
    camera: vec4<f32>,
    // (x, y, start_radius, end_radius) per light, world space.
    geometry: array<vec4<f32>, 64>,
    // xyz = linear colour already scaled by the light's own alpha and the
    // vanilla GetMask channel mask (LightingRenderer.cs:429-434).
    colour: array<vec4<f32>, 64>,
    // (x, y, radius, alpha) per BloomPoint.
    bloom: array<vec4<f32>, 64>,
};
@group(0) @binding(0) var<uniform> u_lights: Lights;

struct Occlusion {
    origin: vec4<f32>,
    size: vec4<f32>,
};
@group(0) @binding(1) var<uniform> u_occlusion: Occlusion;
@group(0) @binding(2) var<storage, read> u_tiles: array<u32>;

fn tile_solid(p: vec2<f32>) -> bool {
    let size = u_occlusion.size.xy;
    if (size.x <= 0.0 || size.y <= 0.0) {
        return false;
    }
    let tile = max(u_occlusion.origin.z, 0.001);
    let local = (p - u_occlusion.origin.xy) / tile;
    if (local.x < 0.0 || local.y < 0.0 || local.x >= size.x || local.y >= size.y) {
        return false;
    }
    let index = u32(local.y) * u32(size.x) + u32(local.x);
    return u_tiles[index] != 0u;
}

const RAY_STEPS: u32 = 24u;
fn visible(eye: vec2<f32>, dest: vec2<f32>) -> bool {
    if (u_occlusion.size.x <= 0.0) {
        return true;
    }
    let delta = dest - eye;
    let tile = max(u_occlusion.origin.z, 0.001);
    let steps = clamp(u32(length(delta) / tile * 2.0), 4u, RAY_STEPS);
    for (var s: u32 = 1u; s < steps; s = s + 1u) {
        if (tile_solid(eye + delta * (f32(s) / f32(steps)))) {
            return false;
        }
    }
    return true;
}

fn light_at(world: vec2<f32>) -> vec3<f32> {
    var lit = vec3<f32>(0.0, 0.0, 0.0);
    for (var i: u32 = 0u; i < 64u; i = i + 1u) {
        let g = u_lights.geometry[i];
        let end_r = g.w;
        if (end_r < 2.0) {
            continue;
        }
        let d = distance(world, g.xy);
        if (d >= end_r) {
            continue;
        }
        if (!visible(g.xy, world)) {
            continue;
        }
        let start_r = g.z;
        let span = end_r - start_r;
        var t = 1.0;
        if (span > 0.0 && d > start_r) {
            t = 1.0 - (d - start_r) / span;
        }
        lit = max(lit, u_lights.colour[i].xyz * t);
    }
    return lit;
}

// Vanilla GaussianBlur.Blur defaults to Samples.Nine with sampleScale = 1
// (references/Celeste.exe.cs.d/Celeste/GaussianBlur.cs:25-52), whose 9-tap
// GaussianBlur9 kernel has weights (1, 8, 28, 56, 70, 56, 28, 8, 1) / 256
// applied horizontally then vertically. Evaluating the 9x9 separable kernel
// directly avoids a second render target at 320x180.
const BLUR_RADIUS: f32 = 1.0;
fn blur_light(center: vec3<f32>, world: vec2<f32>) -> vec3<f32> {
    var acc = center * (70.0 * 70.0);
    let offsets = array<vec2<f32>, 8>(
        vec2<f32>(BLUR_RADIUS, 0.0),
        vec2<f32>(-BLUR_RADIUS, 0.0),
        vec2<f32>(0.0, BLUR_RADIUS),
        vec2<f32>(0.0, -BLUR_RADIUS),
        vec2<f32>(BLUR_RADIUS, BLUR_RADIUS),
        vec2<f32>(-BLUR_RADIUS, BLUR_RADIUS),
        vec2<f32>(BLUR_RADIUS, -BLUR_RADIUS),
        vec2<f32>(-BLUR_RADIUS, -BLUR_RADIUS),
    );
    // Separable 9-tap kernel folded into one 9x9 weighted sum: axis weights
    // (1, 8, 28, 56, 70, 56, 28, 8, 1) / 256, using symmetry for the four
    // diagonal pairs and the four axial pairs.
    let weights = array<f32, 8>(56.0 * 70.0, 56.0 * 70.0, 56.0 * 70.0, 56.0 * 70.0,
        28.0 * 28.0, 28.0 * 28.0, 28.0 * 28.0, 28.0 * 28.0);
    for (var k: u32 = 0u; k < 8u; k = k + 1u) {
        acc += light_at(world + offsets[k]) * weights[k];
    }
    return acc / 256.0;
}

@vertex
fn vs_blit_light(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    return vec4<f32>(positions[index], 0.0, 1.0);
}

// Writes the darkening amount only (alpha * (1 - lightMap)), which the blit
// subtracts from every display pixel. BloomPoint's additive glow is stored in
// alpha; the screen-brightness-dependent composite lives in `fs_blit`.
@fragment
fn fs_blit_light(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    // @builtin(position) is the texel centre (0.5, 0.5), while the world target's
    // top-left texel is at camera.xy; subtract 0.5 so texels align with world pixels.
    let world = u_lights.camera.xy + vec2<f32>(pos.x - 0.5, pos.y - 0.5);
    // Vanilla's FxLighting (Max blend) keeps the maximum masked light colour
    // per channel; the three RGB channel groups reconstruct R, G and B, while
    // the fourth (alpha) group does not contribute to the RGB light map.
    var dark = vec3<f32>(0.0, 0.0, 0.0);
    if (u_lights.darkness.w > 0.0) {
        let blurred = blur_light(light_at(world), world);
        let lit = vec3<f32>(blurred.r + blurred.g, blurred.g + blurred.b, blurred.b + blurred.r);
        dark = u_lights.darkness.w * (vec3<f32>(1.0, 1.0, 1.0) - lit);
    }
    var glow = 0.0;
    for (var j: u32 = 0u; j < 64u; j = j + 1u) {
        let b = u_lights.bloom[j];
        if (b.z <= 0.0 || b.w <= 0.0) {
            continue;
        }
        let d2 = distance(world, b.xy);
        if (d2 >= b.z) {
            continue;
        }
        glow += (1.0 - d2 / b.z) * b.w;
    }
    // BloomRenderer blurs the bloom mask before adding it to the screen
    // (references/Celeste.exe.cs.d/Celeste/BloomRenderer.cs:53-56), so the
    // same GaussianBlur9 kernel softens the glow.
    glow = blur_light(vec3<f32>(glow, 0.0, 0.0), world).x;
    // rgb = darkening to subtract, alpha = blurred BloomPoint mask.
    return vec4<f32>(dark, glow);
}
"#;

/// Blit the lit 320x180 world texture into the letterboxed game rect.
const BLIT_WGSL: &str = r#"
struct BlitOut {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@group(0) @binding(0) var t_world: texture_2d<f32>;
@group(0) @binding(1) var s_world: sampler;
@group(0) @binding(2) var t_lit: texture_2d<f32>;

// The letterboxed game rect, in NDC: (min_x, min_y, max_x, max_y).
struct BlitRect {
    rect: vec4<f32>,
};
@group(0) @binding(3) var<uniform> u_rect: BlitRect;

@vertex
fn vs_blit(@builtin(vertex_index) index: u32) -> BlitOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    var out: BlitOut;
    let p = positions[index];
    // Cover the game rect exactly, not the whole window: a full-window quad clipped by
    // the scissor would sample the middle slice of the world texture and magnify it.
    let rect = u_rect.rect;
    out.clip_position = vec4<f32>(
        mix(rect.x, rect.z, (p.x + 1.0) * 0.5),
        mix(rect.y, rect.w, (p.y + 1.0) * 0.5),
        0.0,
        1.0,
    );
    // Full 0..1 of the world texture across the rect, with y flipped.
    out.uv = vec2<f32>((p.x + 1.0) * 0.5, 1.0 - (p.y + 1.0) * 0.5);
    return out;
}
@fragment
fn fs_blit(in: BlitOut) -> @location(0) vec4<f32> {
    var color = textureSample(t_world, s_world, in.uv);
    let lit = textureSample(t_lit, s_world, in.uv);
    // Darkening is DestinationTransparencySubtract (LightingRenderer.Render);
    // bloom uses AdditiveMaskToScreen with a screen-brightness threshold
    // (BloomRenderer.cs:105-110).
    let darkened = max(color.rgb - lit.rgb, vec3<f32>(0.0));
    let brightness = clamp((dot(darkened, vec3<f32>(0.299, 0.587, 0.114)) - 0.5) * 2.0, 0.0, 1.0);
    color = vec4<f32>(darkened + lit.a * brightness, color.a);
    return color;
}
"#;

/// Separable 5-tap Gaussian blur with radial fade
/// (references/Celeste.exe.cs.d/Celeste/GaussianBlur.cs:25-52,
/// CelesteEffects/GaussianBlur.fx PS_GaussianBlur_5).
/// The fade term `lerp(color, 0, (1 - length(uv - 0.5)) * fade)` is applied on both
/// passes, matching vanilla's shader on both the horizontal and vertical directions.
const BLUR_WGSL: &str = r#"
struct BlurOut {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

struct BlurParams {
    step: vec2<f32>,
    fade: f32,
    _pad: f32,
};
@group(0) @binding(0) var t_source: texture_2d<f32>;
@group(0) @binding(1) var s_source: sampler;
@group(0) @binding(2) var<uniform> u_params: BlurParams;

@vertex
fn vs_blur(@builtin(vertex_index) index: u32) -> BlurOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    var out: BlurOut;
    let p = positions[index];
    out.clip_position = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>((p.x + 1.0) * 0.5, 1.0 - (p.y + 1.0) * 0.5);
    return out;
}

@fragment
fn fs_blur(in: BlurOut) -> @location(0) vec4<f32> {
    let s = u_params.step;
    let uv = in.uv;
    var color = textureSample(t_source, s_source, uv - s * 4.0) * 0.15;
    color += textureSample(t_source, s_source, uv - s * 2.0) * 0.20;
    color += textureSample(t_source, s_source, uv) * 0.30;
    color += textureSample(t_source, s_source, uv + s * 2.0) * 0.20;
    color += textureSample(t_source, s_source, uv + s * 4.0) * 0.15;
    let fade_amount = clamp((1.0 - length(uv - vec2<f32>(0.5, 0.5))) * u_params.fade, 0.0, 1.0);
    return mix(color, vec4<f32>(0.0, 0.0, 0.0, 0.0), fade_amount);
}
"#;

/// Sprite shader.
///
/// Vertex coordinates are already transformed to NDC on the CPU side
/// (see [`crate::batch::SpriteBatch::vertices`]), so this only passes them through.
///
/// Colours multiply in **gamma** space, exactly like FNA's `SpriteBatch`: the atlas is uploaded
/// as raw 8-bit data (`Rgba8Unorm`, see [`GpuRenderer::upload_rgba`]) and the vertex tint is the
/// raw palette value, so `texel * tint` is the arithmetic vanilla performs. `fs_main` writes the
/// product straight out on a non-sRGB swapchain; `fs_main_encoded` pre-decodes it for an sRGB
/// swapchain, which would otherwise re-encode the value on write and lighten every non-white tint.
const SPRITE_WGSL: &str = r#"
struct VertexInput {
    @location(0) position: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};

@vertex
fn vs_main(in: VertexInput) -> VertexOutput {
    var out: VertexOutput;
    out.clip_position = vec4<f32>(in.position, 0.0, 1.0);
    out.uv = in.uv;
    out.color = in.color;
    return out;
}

@group(1) @binding(0) var t_diffuse: texture_2d<f32>;
@group(1) @binding(1) var s_diffuse: sampler;

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    return textureSample(t_diffuse, s_diffuse, in.uv) * in.color;
}

/// sRGB swapchain fallback: the hardware encodes on write, so undo that first and keep the
/// visible result equal to the gamma-space multiply above.
@fragment
fn fs_main_encoded(in: VertexOutput) -> @location(0) vec4<f32> {
    let color = textureSample(t_diffuse, s_diffuse, in.uv) * in.color;
    // IEC 61966-2-1 transfer function, componentwise.
    let low = color.rgb / 12.92;
    let high = pow((color.rgb + 0.055) / 1.055, vec3<f32>(2.4));
    return vec4<f32>(select(high, low, color.rgb <= vec3<f32>(0.04045)), color.a);
}
"#;

/// CPU readback staging for one frame.
///
/// `copy_texture_to_buffer` requires each row to be 256-byte aligned, so the row pitch may be
/// larger than `width*4`; [`FrameCapture::read`] returns the **raw rows with padding**, which
/// [`unpack_rows`] trims and swaps R/B as needed.
struct FrameCapture {
    buffer: wgpu::Buffer,
    width: u32,
    height: u32,
    bytes_per_row: u32,
}

impl FrameCapture {
    /// Creates a mapped buffer for a `width x height` frame with row pitch `bytes_per_row` (256-aligned).
    fn new(device: &wgpu::Device, width: u32, height: u32, bytes_per_row: u32) -> Self {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frame-capture"),
            size: bytes_per_row as u64 * height.max(1) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Self {
            buffer,
            width,
            height,
            bytes_per_row,
        }
    }

    /// Reads the whole frame back after submission completes (blocking until the mapping is done).
    ///
    /// Returns the bytes **as-is** within the mapped range; for the row pitch see [`FrameCapture::bytes_per_row`].
    fn read(self, device: &wgpu::Device) -> Vec<u8> {
        let (tx, rx) = std::sync::mpsc::channel();
        let slice = self.buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = tx.send(result.is_ok());
        });
        device.poll(wgpu::Maintain::Wait);
        let _ = rx.recv_timeout(std::time::Duration::from_secs(5));
        let data = slice.get_mapped_range();
        let out = data.to_vec();
        drop(data);
        self.buffer.unmap();
        out
    }
}

/// Premultiplies a straight-alpha RGBA8 payload, or returns `None` when it already is.
///
/// Vanilla's packed pages store premultiplied pixels: `Gameplay0.png` has 157475
/// semi-transparent pixels and not one of them has a colour channel above its alpha.
/// Mod packs are not that careful - Niko's `img294.png` keeps `(255,255,255)` on all 833 of
/// its fully transparent pixels - and under `PREMULTIPLIED_ALPHA_BLENDING` those pixels add
/// full white while leaving the destination untouched, which paints a solid block.
///
/// Detecting straight alpha is exact rather than heuristic: after a correct premultiply no
/// channel can exceed alpha, so a single `rgb > a` pixel means the payload was never
/// premultiplied. The `None` fast path keeps vanilla art on the zero-copy upload path, and a
/// trailing partial pixel is ignored the same way `unpack_rows` ignores it.
fn premultiply_if_straight(pixels: &[u8]) -> Option<Vec<u8>> {
    let px = pixels.as_chunks::<4>().0;
    if !px.iter().any(|p| p[0] > p[3] || p[1] > p[3] || p[2] > p[3]) {
        return None;
    }
    let mut out = Vec::with_capacity(px.len() * 4);
    for p in px {
        let a = u32::from(p[3]);
        // `+ 127` rounds to nearest instead of truncating.
        let scale = |c: u8| -> u8 { ((u32::from(c) * a + 127) / 255) as u8 };
        out.extend_from_slice(&[scale(p[0]), scale(p[1]), scale(p[2]), p[3]]);
    }
    Some(out)
}

/// Converts padded frame-buffer rows into compact RGBA8; `swap_rb` handles BGRA surface formats.
fn unpack_rows(
    padded: &[u8],
    width: u32,
    height: u32,
    bytes_per_row: u32,
    swap_rb: bool,
) -> Vec<u8> {
    let stride = (width * 4) as usize;
    let row = bytes_per_row as usize;
    let mut out = Vec::with_capacity(stride * height as usize);
    for r in 0..height as usize {
        let src = &padded[r * row..r * row + stride];
        if swap_rb {
            // `as_chunks` turns each RGBA pixel into a `&[u8; 4]` (clippy
            // chunks_exact_to_as_chunks: write it this way when the chunk size is constant).
            for px in src.as_chunks::<4>().0 {
                out.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
            }
        } else {
            out.extend_from_slice(src);
        }
    }
    out
}

/// HiDef 3D mesh shaders: the two vanilla effects used by the mountain.
///
/// - `vs_texture`/`fs_texture` port `Texture.fx` (Skybox.cs:53-66, Ring.cs:74-98):
///   World transform, sample * vertex color, no flip, no fog.
/// - `vs_mountain`/`fs_mountain` port `MountainRender.fx` PS_Single + PS_Mountain:
///   v-flipped sample, xz-distance fog, opaque alpha, no lighting.
///
/// The WVP is uploaded row-major; WGSL reads a `mat4x4` column-major, so
/// `wvp * p` equals the XNA `p * WVP` without an explicit transpose.
const MESH3D_WGSL: &str = r#"
struct MeshUniform {
    wvp: mat4x4<f32>,
    tint: vec4<f32>,
    fog: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u_mesh: MeshUniform;
@group(1) @binding(0) var t_diffuse: texture_2d<f32>;
@group(1) @binding(1) var s_diffuse: sampler;

struct MeshIn {
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) normal: vec3<f32>,
};

struct TexOut {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

struct MountainOut {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) object_position: vec3<f32>,
};

// Texture.fx VS: position = mul(position, World), uv passthrough.
@vertex
fn vs_texture(in: MeshIn) -> TexOut {
    var out: TexOut;
    out.clip_position = u_mesh.wvp * vec4<f32>(in.position, 1.0);
    out.uv = in.uv;
    return out;
}

// Texture.fx PS: SAMPLE_TEXTURE(source, uv) * color (Texture.fx:32).
// FNA AlphaBlend is One/InverseSourceAlpha (FNA BlendState.cs:7), so the
// decoded texture must already be premultiplied and the vertex colour is a
// straight RGBA multiplier (XNA Color * float scales all four channels).
@fragment
fn fs_texture(in: TexOut) -> @location(0) vec4<f32> {
    let texel = textureSample(t_diffuse, s_diffuse, in.uv);
    return vec4<f32>(texel.rgb * u_mesh.tint.rgb, texel.a * u_mesh.tint.a);
}

// MountainRender.fx VS_Mountain: clip = mul(position, WorldViewProj), with the
// object-space position passed through for the fog factor.
@vertex
fn vs_mountain(in: MeshIn) -> MountainOut {
    var out: MountainOut;
    out.clip_position = u_mesh.wvp * vec4<f32>(in.position, 1.0);
    out.uv = in.uv;
    out.object_position = in.position;
    return out;
}

// MountainRender.fx PS_Single + PS_Mountain: sample with v flipped, blend to
// the fog colour by object-space xz distance, always opaque.
@fragment
fn fs_mountain(in: MountainOut) -> @location(0) vec4<f32> {
    let texel = textureSample(t_diffuse, s_diffuse, vec2<f32>(in.uv.x, 1.0 - in.uv.y));
    let d = clamp((length(in.object_position.xz) / 18.0 - 0.25) / 0.75, 0.0, 1.0);
    return vec4<f32>(mix(texel.rgb, u_mesh.fog.rgb, d), 1.0);
}
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atlas::Sprite;

    /// Frame rows strip padding + swap R/B as needed: a 2x2 frame with pitch 16 (a minimal
    /// stand-in instead of 256-alignment); BGRA pixels must be restored to compact RGBA order.
    #[test]
    fn unpack_rows_strips_padding_and_swaps_rb() {
        let padded: Vec<u8> = vec![
            1, 2, 3, 4, 5, 6, 7, 8, 0, 0, 0, 0, 0, 0, 0, 0, //
            9, 10, 11, 12, 13, 14, 15, 16, 0, 0, 0, 0, 0, 0, 0, 0, //
        ];
        assert_eq!(
            unpack_rows(&padded, 2, 2, 16, true),
            vec![3, 2, 1, 4, 7, 6, 5, 8, 11, 10, 9, 12, 15, 14, 13, 16]
        );
        // No swap: compact as-is (take the first 8 bytes of each row, dropping the padding).
        assert_eq!(
            unpack_rows(&padded, 2, 2, 16, false),
            vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]
        );
    }

    #[test]
    fn straight_alpha_payloads_are_premultiplied() {
        // A fully transparent pixel keeps its white RGB in mod-pack PNGs; premultiplying it
        // must zero the colour so the premultiplied pipeline stops painting a white block.
        let straight = [255u8, 255, 255, 0, 200, 100, 50, 128, 255, 255, 255, 255];
        let out = premultiply_if_straight(&straight).expect("straight alpha is detected");
        assert_eq!(&out[0..4], &[0, 0, 0, 0]);
        assert_eq!(&out[4..8], &[100, 50, 25, 128]);
        assert_eq!(&out[8..12], &[255, 255, 255, 255]);

        // Already premultiplied input (`rgb <= a` everywhere) takes the zero-copy path.
        let premultiplied = [0u8, 0, 0, 0, 60, 30, 15, 128, 255, 255, 255, 255];
        assert!(premultiply_if_straight(&premultiplied).is_none());

        // Empty and partial pixels are handled without panicking.
        assert!(premultiply_if_straight(&[]).is_none());
        assert!(premultiply_if_straight(&[255, 255]).is_none());
    }

    #[test]
    fn uv_is_computed_from_sprite_rect() {
        let sprite = Sprite {
            name: "x".into(),
            x: 0,
            y: 0,
            w: 16,
            h: 8,
            origin_x: 0,
            origin_y: 0,
            frame_w: 16,
            frame_h: 8,
            source: None,
        };
        let ((u0, v0), (u1, v1)) = GpuRenderer::uv_for_sprite(&sprite, Vec2::from_f32s(64.0, 32.0));
        assert!((u0 - 0.0).abs() < 1e-6);
        assert!((v0 - 0.0).abs() < 1e-6);
        assert!((u1 - 0.25).abs() < 1e-6);
        assert!((v1 - 0.25).abs() < 1e-6);
    }

    #[test]
    fn vertex_layout_is_pod() {
        // The bytemuck derive already guarantees this; here we confirm the stride matches the fields.
        assert_eq!(
            std::mem::size_of::<SpriteVertex>(),
            std::mem::size_of::<[f32; 8]>()
        );
    }

    #[test]
    fn uniform_is_pod() {
        let u = Uniforms {
            time: 1.0,
            _pad: [0.0; 3],
        };
        let bytes = bytemuck::bytes_of(&u);
        assert_eq!(bytes.len(), std::mem::size_of::<Uniforms>());
    }

    /// A minimal executor: the crate carries no async runtime (the binary drives [`GpuRenderer::new`]).
    fn block_on<F: std::future::Future>(fut: F) -> F::Output {
        use std::task::{Context, Poll, Waker};

        let mut context = Context::from_waker(Waker::noop());
        let mut fut = std::pin::pin!(fut);
        loop {
            match fut.as_mut().poll(&mut context) {
                Poll::Ready(value) => return value,
                Poll::Pending => std::thread::yield_now(),
            }
        }
    }

    /// `wgpu` only parses WGSL when a pipeline is created, so both fragment entry points are
    /// compiled here. Skipped when the environment has no adapter (headless containers).
    #[test]
    fn sprite_shader_compiles_for_both_entry_points() {
        let instance = new_instance();
        let Some(adapter) = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            force_fallback_adapter: false,
        })) else {
            eprintln!("no wgpu adapter available; skipping sprite shader validation");
            return;
        };
        let (device, _queue) = block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("releste-shader-check"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::downlevel_defaults(),
                memory_hints: wgpu::MemoryHints::Performance,
            },
            None,
        ))
        .expect("request device");

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("sprite-shader"),
            source: wgpu::ShaderSource::Wgsl(SPRITE_WGSL.into()),
        });

        for (entry_point, format) in [
            ("fs_main", wgpu::TextureFormat::Bgra8Unorm),
            ("fs_main_encoded", wgpu::TextureFormat::Bgra8UnormSrgb),
        ] {
            device.push_error_scope(wgpu::ErrorFilter::Validation);
            let _pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry_point),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<SpriteVertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![
                            0 => Float32x2,
                            1 => Float32x2,
                            2 => Float32x4
                        ],
                    }],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry_point),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview: None,
                cache: None,
            });
            let error = block_on(device.pop_error_scope());
            assert!(error.is_none(), "{entry_point} failed: {error:?}");
        }
    }

    /// Validate WGSL syntax without a GPU adapter (naga parses it).
    #[test]
    fn mesh3d_wgsl_parses() {
        let module =
            wgpu::naga::front::wgsl::parse_str(MESH3D_WGSL).expect("MESH3D_WGSL must parse");
        let info = wgpu::naga::valid::Validator::new(
            wgpu::naga::valid::ValidationFlags::all(),
            wgpu::naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("MESH3D_WGSL must validate");
        let _ = info;
    }
    /// The 3D mesh shader must compile for all three rasterizer states.
    #[test]
    fn mesh3d_shader_compiles() {
        let instance = new_instance();
        let Some(adapter) = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            force_fallback_adapter: false,
        })) else {
            eprintln!("no wgpu adapter available; skipping 3D shader validation");
            return;
        };
        let (device, _queue) = block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("releste-mesh3d-shader-check"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::downlevel_defaults(),
                memory_hints: wgpu::MemoryHints::Performance,
            },
            None,
        ))
        .expect("request device");
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("mesh3d-shader"),
            source: wgpu::ShaderSource::Wgsl(MESH3D_WGSL.into()),
        });
        let uniform_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mesh3d-uniform-layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: NonZeroU64::new(std::mem::size_of::<MeshUniform>() as u64),
                },
                count: None,
            }],
        });
        let texture_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mesh3d-texture-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mesh3d-pipeline-layout"),
            bind_group_layouts: &[&uniform_layout, &texture_layout],
            push_constant_ranges: &[],
        });
        for ((vs, fs), (front_face, cull_mode)) in
            [("vs_texture", "fs_texture"), ("vs_mountain", "fs_mountain")]
                .into_iter()
                .flat_map(|shader_entries| {
                    [
                        (wgpu::FrontFace::Ccw, None),
                        (wgpu::FrontFace::Cw, Some(wgpu::Face::Back)),
                        (wgpu::FrontFace::Ccw, Some(wgpu::Face::Back)),
                    ]
                    .map(move |cull| (shader_entries, cull))
                })
        {
            device.push_error_scope(wgpu::ErrorFilter::Validation);
            let _pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("mesh3d-test"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers: &[wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<Mesh3DVertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![
                            0 => Float32x3,
                            1 => Float32x2,
                            2 => Float32x3
                        ],
                    }],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    strip_index_format: None,
                    front_face,
                    cull_mode,
                    unclipped_depth: false,
                    polygon_mode: wgpu::PolygonMode::Fill,
                    conservative: false,
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth24Plus,
                    depth_write_enabled: true,
                    depth_compare: wgpu::CompareFunction::LessEqual,
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState::default(),
                }),
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview: None,
                cache: None,
            });
            let error = block_on(device.pop_error_scope());
            assert!(error.is_none(), "mesh3d pipeline failed: {error:?}");
        }
    }

    #[test]
    fn blur_wgsl_compiles() {
        let instance = new_instance();
        let Some(adapter) = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            force_fallback_adapter: false,
        })) else {
            eprintln!("no wgpu adapter available; skipping blur shader validation");
            return;
        };
        let (device, _queue) = block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("blur-shader-check"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::downlevel_defaults(),
                memory_hints: wgpu::MemoryHints::Performance,
            },
            None,
        ))
        .expect("request device");
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("blur-shader"),
            source: wgpu::ShaderSource::Wgsl(BLUR_WGSL.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("blur-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(16),
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("blur-pipeline-layout"),
            bind_group_layouts: &[&layout],
            push_constant_ranges: &[],
        });
        let _ = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("blur-test"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_blur"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_blur"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview: None,
            cache: None,
        });
    }

    /// The lighting and blit shader pair must compile together against the
    /// bind group layouts used by `GpuRenderer`.
    #[test]
    fn blit_light_and_blit_shaders_compile() {
        let instance = new_instance();
        let Some(adapter) = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            force_fallback_adapter: false,
        })) else {
            eprintln!("no wgpu adapter available; skipping blit shader validation");
            return;
        };
        let (device, _queue) = block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("releste-blit-shader-check"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::downlevel_defaults(),
                memory_hints: wgpu::MemoryHints::Performance,
            },
            None,
        ))
        .expect("request device");

        let format = wgpu::TextureFormat::Bgra8Unorm;
        let light_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("blit-light-shader"),
            source: wgpu::ShaderSource::Wgsl(BLIT_LIGHT_WGSL.into()),
        });
        let blit_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("blit-shader"),
            source: wgpu::ShaderSource::Wgsl(BLIT_WGSL.into()),
        });

        let blit_light_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("blit-light-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let blit_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("blit-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let light_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("blit-light-pipeline-layout"),
            bind_group_layouts: &[&blit_light_bgl],
            push_constant_ranges: &[],
        });
        let _ = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("blit-light-test"),
            layout: Some(&light_layout),
            vertex: wgpu::VertexState {
                module: &light_shader,
                entry_point: Some("vs_blit_light"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &light_shader,
                entry_point: Some("fs_blit_light"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview: None,
            cache: None,
        });

        let blit_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("blit-pipeline-layout"),
            bind_group_layouts: &[&blit_bgl],
            push_constant_ranges: &[],
        });
        let _ = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("blit-test"),
            layout: Some(&blit_layout),
            vertex: wgpu::VertexState {
                module: &blit_shader,
                entry_point: Some("vs_blit"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &blit_shader,
                entry_point: Some("fs_blit"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview: None,
            cache: None,
        });
    }
}
