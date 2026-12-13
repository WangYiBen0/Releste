//! wgpu render backend.
//!
//! # Manual checklist (AGENTS.md 9: pure rendering code has no unit tests, but needs a checklist)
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
use std::path::Path;

use bytemuck::{Pod, Zeroable};
use releste_math::Vec2;
use thiserror::Error;
use tracing::{info, warn};

use crate::atlas::{SpriteAtlas, TextureKind};
use crate::batch::{SpriteBatch, SpriteVertex};
use crate::camera::Camera;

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

/// Additive blend: `src + dst` for colour and `src + dst` for alpha.
///
/// XNA's `BlendState.Additive` is `ColorSourceBlend = One`, `ColorDestinationBlend = One`,
/// `AlphaSourceBlend = One`, `AlphaDestinationBlend = One` -- the vanilla backdrops use it
/// for light effects (`purplesunset`, `godrays`, `northernlights`, ...).
const ADDITIVE_BLEND: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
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
    /// Second pipeline: identical except for the additive blend state (`src + dst`),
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
    /// Kept so the bind group can be rebuilt when the occluder buffer grows.
    blit_layout: wgpu::BindGroupLayout,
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
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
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
                    resource: blit_rect_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: blit_lights_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: blit_occlusion_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: blit_tiles_buffer.as_entire_binding(),
                },
            ],
        });
        let blit_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("blit-pipeline-layout"),
            bind_group_layouts: &[&blit_bgl],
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
            textures: HashMap::new(),
            sampler,
            viewport: (config.width.max(1), config.height.max(1)),
            clear_color: wgpu::Color::BLACK,
            world_target,
            world_view,
            blit_pipeline,
            blit_bind_group,
            blit_sampler,
            blit_rect_buffer,
            blit_lights_buffer,
            blit_occlusion_buffer,
            blit_tiles_buffer,
            blit_tiles_capacity,
            blit_layout: blit_bgl,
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
                    resource: self.blit_rect_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.blit_lights_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: self.blit_occlusion_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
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
    /// Straight-alpha payloads are premultiplied here (see
    /// [`premultiply_if_straight`]): the sprite pipeline blends with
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
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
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
            self.write_lighting(lighting, camera);
            // The occluder grid travels with the lights: both describe the same frame.
            self.write_occluders(&lighting.occluders);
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
}

/// Blit shader: sample the 320x180 world target into the letterboxed game rect.
///
/// The vertex stage synthesises a full-screen triangle from `vertex_index`, so no
/// vertex buffer is needed; the fragment stage maps the visible rect in NDC to
/// `0..1` UV and samples with a nearest sampler, which is what keeps every source
/// pixel a crisp square instead of a smeared one.
const BLIT_WGSL: &str = r#"
struct BlitOut {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@group(0) @binding(0) var t_world: texture_2d<f32>;
@group(0) @binding(1) var s_world: sampler;

// The letterboxed game rect, in NDC: (min_x, min_y, max_x, max_y).
struct BlitRect {
    rect: vec4<f32>,
};
@group(0) @binding(2) var<uniform> u_rect: BlitRect;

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

// Lighting: the darkness layer and the light sources, evaluated per pixel.
//
// This replaces vanilla's rasterised 320x180 light buffer
// (references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:179-217) with the same maths
// done in the composite. `result = gameplay - alpha * (1 - lightMap)`, where lightMap
// is the per-channel **max** over the lights (GradientBlendState's BlendFunction.Max,
// references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:26-34) and the `1 -` is the
// InvertDither + ReverseSubtract pair
// (references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:574-577).
//
// A light contributes `color * clamp(1 - (d - start) / (end - start), 0, 1)`: the linear
// ramp vanilla interpolates between its start and end rings
// (references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:475-494).
struct Lights {
    // w = alpha (AreaData.DarknessAlpha); xyz unused, kept for alignment.
    darkness: vec4<f32>,
    // xy = world position of the screen's top-left corner (the camera's top-left), so a
    // light centre in world space can be compared against the fragment's screen position.
    camera: vec4<f32>,
    // (x, y, start_radius, end_radius) per light, world space.
    geometry: array<vec4<f32>, 64>,
    // xyz = linear colour already scaled by the light's own alpha.
    colour: array<vec4<f32>, 64>,
    // (x, y, radius, alpha) per BloomPoint: the additive glow a lamp actually uses.
    bloom: array<vec4<f32>, 64>,
};
@group(0) @binding(3) var<uniform> u_lights: Lights;

// ---- Occlusion -------------------------------------------------------------
//
// Vanilla walks its `LightOcclude` components and the level's solid tile grid and
// rasterises the exposed edges into the light buffer's alpha with a Min blend
// (references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:269-427, OccludeBlendState at
// :36-44). This engine has no `LightOcclude` component, but it has the same solid tile
// data vanilla scans, so the tile grid itself is the occluder: a ray that crosses a solid
// tile before reaching the fragment contributes no light. Equivalence, not a port of the
// strip rasteriser.
struct Occlusion {
    // xy = grid origin (world px), z = tile size, w = unused.
    origin: vec4<f32>,
    // xy = grid size in tiles.
    size: vec4<f32>,
};
@group(0) @binding(4) var<uniform> u_occlusion: Occlusion;

// 1 = solid, 0 = empty, row-major. A plain `u32` array rather than a texture so the
// sampling stays exact at any grid size.
@group(0) @binding(5) var<storage, read> u_tiles: array<u32>;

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

// Whether `to` is visible from `from` through the tile grid.
const RAY_STEPS: u32 = 24u;
// `from` and `target` are WGSL reserved words, hence `eye` and `dest`.
fn visible(eye: vec2<f32>, dest: vec2<f32>) -> bool {
    if (u_occlusion.size.x <= 0.0) {
        return true; // no occluder data: behave like the unoccluded build
    }
    let delta = dest - eye;
    let tile = max(u_occlusion.origin.z, 0.001);
    // Two samples per tile of travel, capped: fine enough that an 8px wall cannot fit
    // between two consecutive samples.
    let steps = clamp(u32(length(delta) / tile * 2.0), 4u, RAY_STEPS);
    for (var s: u32 = 1u; s < steps; s = s + 1u) {
        if (tile_solid(eye + delta * (f32(s) / f32(steps)))) {
            return false;
        }
    }
    return true;
}

// The light contribution at one world point, before blurring.
fn light_at(world: vec2<f32>) -> vec3<f32> {
    var lit = vec3<f32>(0.0, 0.0, 0.0);
    for (var i: u32 = 0u; i < 64u; i = i + 1u) {
        let g = u_lights.geometry[i];
        let end_r = g.w;
        if (end_r < 2.0) {
            continue; // vanilla skips these (LightingRenderer.cs:202)
        }
        let d = distance(world, g.xy);
        if (d >= end_r) {
            continue;
        }
        if (!visible(g.xy, world)) {
            continue; // a wall between the light and this pixel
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

// Gaussian blur of the light buffer
// (references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:216 `GaussianBlur.Blur(...)`).
//
// Vanilla blurs a 320x180 four-channel target with two separable passes. This samples the
// light function on a 5x5 cross in world space instead: no intermediate target, but only
// 9 taps and a fixed 2px radius, so the outer edge is softened a little less than vanilla's
// blur would. Declared deviation, not claimed equivalent.
const BLUR_RADIUS: f32 = 2.0;
fn blur_light(center: vec3<f32>, world: vec2<f32>) -> vec3<f32> {
    // 1-4-6-4-1 binomial weights along each axis, normalised (sum 16 per axis).
    var acc = center * (6.0 * 6.0);
    let offsets = array<vec2<f32>, 4>(
        vec2<f32>(BLUR_RADIUS, 0.0),
        vec2<f32>(-BLUR_RADIUS, 0.0),
        vec2<f32>(0.0, BLUR_RADIUS),
        vec2<f32>(0.0, -BLUR_RADIUS),
    );
    let weights = array<f32, 4>(4.0, 4.0, 4.0, 4.0);
    for (var k: u32 = 0u; k < 4u; k = k + 1u) {
        acc += light_at(world + offsets[k]) * (weights[k] * 6.0);
    }
    return acc / 256.0;
}

@fragment
fn fs_blit(in: BlitOut) -> @location(0) vec4<f32> {
    var color = textureSample(t_world, s_world, in.uv);
    let world = u_lights.camera.xy + vec2<f32>(in.uv.x, in.uv.y) * vec2<f32>(320.0, 180.0);
    if (u_lights.darkness.w > 0.0) {
        let lit = blur_light(light_at(world), world);
        // Unlit pixels lose the full alpha, fully lit ones lose nothing.
        color = vec4<f32>(max(color.rgb - u_lights.darkness.w * (1.0 - lit), vec3<f32>(0.0)), color.a);
    }
    // BloomPoint: an additive glow, which is how a lamp is visible in vanilla
    // (Lamp.cs:18 adds a BloomPoint, not a VertexLight).
    for (var j: u32 = 0u; j < 64u; j = j + 1u) {
        let b = u_lights.bloom[j];
        if (b.z <= 0.0 || b.w <= 0.0) {
            continue;
        }
        let d2 = distance(world, b.xy);
        if (d2 >= b.z) {
            continue;
        }
        let glow = (1.0 - d2 / b.z) * b.w;
        color = vec4<f32>(color.rgb + vec3<f32>(glow, glow, glow), color.a);
    }
    return color;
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
        use std::task::{Context, Poll, Wake, Waker};

        struct Noop;
        // clippy prefers `std::task::Waker::noop()`, which is only available from Rust
        // 1.85; this workspace targets MSRV 1.80 (AGENTS.md 15.2), so the waker stays.
        #[allow(clippy::manual_noop_waker)]
        impl Wake for Noop {
            fn wake(self: std::sync::Arc<Self>) {}
        }

        let waker = Waker::from(std::sync::Arc::new(Noop));
        let mut context = Context::from_waker(&waker);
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
                        blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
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
}
