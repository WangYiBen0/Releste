//! MountainModel port: builds HiDef 3D draw lists matching vanilla render order.
//!
//! Every matrix and parameter below cites its vanilla counterpart:
//! references/Celeste.exe.cs.d/Celeste/MountainModel.cs:245-353 (BeforeRender),
//! :448-455 (Render), references/Celeste.exe.cs.d/Celeste/Ring.cs,
//! references/Celeste.exe.cs.d/Celeste/Skybox.cs,
//! references/Celeste.exe.cs.d/Celeste/MountainRenderer.cs:72-235 (Update).
//! Rendering itself is performed by the depth-enabled wgpu pipeline in
//! `releste_render::gpu::GpuRenderer::render_scene3d`.

use releste_render::{
    GpuRenderer,
    mesh3d::{CullMode, Draw3D, Shading},
};

use super::camera::{MountainCamera, MountainState, area_camera};
use super::math3d::{Mat4, Vec3};
use super::mesh::Mesh;
use super::texture::{Texture, decode};

const BASE_W: f32 = 320.0;
const BASE_H: f32 = 180.0;
const FOV: f32 = std::f32::consts::FRAC_PI_4;
const NEAR: f32 = 0.25;
const FAR: f32 = 50.0;
/// Reserved GPU texture ids for the mountain atlas textures.
const TEX_BASE: u32 = 0x7100_0000;
/// Reserved GPU mesh ids for the mountain OBJ meshes.
const MESH_BASE: u32 = 0x7200_0000;
/// Base id for per-frame baked ring meshes.
const RING_MESH_BASE: u32 = 0x7300_0000;
/// Index into the texture id list.
const TEX_TERRAIN: usize = 0;
const TEX_BUILDINGS: usize = 3;
const TEX_SKYBOX: usize = 6;
const TEX_FOG: usize = 9;
const TEX_MOON: usize = 10;
const TEX_SPACE: usize = 11;
const TEX_SPACESTARS: usize = 12;
const TEX_STARSTREAM: usize = 13;
const TEX_COUNT: usize = 14;
const MESH_MOUNTAIN: u32 = 0;
const MESH_WALL: u32 = 1;
const MESH_BUILDINGS: u32 = 2;
const MESH_MOON: u32 = 3;
const MESH_BIRD: u32 = 4;
const MESH_SKYBOX: u32 = 5;

/// All decoded mountain assets, loaded once at session start.
pub struct MountainAssets {
    pub mountain: Mesh,
    pub wall: Mesh,
    pub buildings: Mesh,
    pub moon: Mesh,
    pub bird: Mesh,
    pub textures: [Option<Texture>; TEX_COUNT],
    skybox_mesh: Vec<f32>,
}

impl MountainAssets {
    /// Load meshes and pixel-RLE textures from the engine-native asset tree.
    pub fn load(root: &std::path::Path) -> Self {
        let mesh_dir = root.join("mountain");
        let tex_dir = root.join("atlas/Mountain/Mountain");
        let mesh = |name: &str| {
            super::mesh::load_mesh(&mesh_dir.join(format!("{name}.mesh"))).unwrap_or_else(|e| {
                tracing::warn!(error = %e, name, "mountain mesh load failed");
                Mesh::default()
            })
        };
        let tex = |name: &str| -> Option<Texture> {
            let path = tex_dir.join(format!("{name}.data"));
            match std::fs::read(&path) {
                Ok(bytes) => match decode(&bytes) {
                    Ok(t) => Some(t),
                    Err(e) => {
                        tracing::warn!(error = %e, name, "mountain texture decode failed");
                        None
                    }
                },
                Err(e) => {
                    tracing::warn!(error = %e, name, "mountain texture read failed");
                    None
                }
            }
        };
        let mut textures: [Option<Texture>; TEX_COUNT] = std::array::from_fn(|_| None);
        for i in 0..3 {
            textures[TEX_TERRAIN + i] = tex(&format!("mountain_{i}"));
            textures[TEX_BUILDINGS + i] = tex(&format!("buildings_{i}"));
            textures[TEX_SKYBOX + i] = tex(&format!("skybox_{i}"));
        }
        textures[TEX_FOG] = tex("fog");
        textures[TEX_MOON] = tex("moon");
        textures[TEX_SPACE] = tex("space");
        textures[TEX_SPACESTARS] = tex("spacestars");
        textures[TEX_STARSTREAM] = tex("starstream");
        Self {
            mountain: mesh("mountain"),
            wall: mesh("mountain_wall"),
            buildings: mesh("buildings"),
            moon: mesh("moon"),
            bird: mesh("bird"),
            textures,
            skybox_mesh: skybox_mesh(),
        }
    }

    /// Upload all meshes and textures to the GPU once when the session starts.
    pub fn upload(&self, gpu: &mut GpuRenderer) {
        for (id, stream) in [
            (MESH_MOUNTAIN, self.mountain.vertices.as_slice()),
            (MESH_WALL, self.wall.vertices.as_slice()),
            (MESH_BUILDINGS, self.buildings.vertices.as_slice()),
            (MESH_MOON, self.moon.vertices.as_slice()),
            (MESH_BIRD, self.bird.vertices.as_slice()),
            (MESH_SKYBOX, self.skybox_mesh.as_slice()),
        ] {
            if let Err(e) = gpu.register_mesh3d(MESH_BASE + id, stream) {
                tracing::warn!(error = %e, id, "mountain mesh upload failed");
            }
        }
        for (i, tex) in self.textures.iter().enumerate() {
            if let Some(t) = tex
                && let Err(e) = gpu.upload_rgba(TEX_BASE + i as u32, t.width, t.height, &t.rgba)
            {
                tracing::warn!(error = %e, index = i, "mountain texture upload failed");
            }
        }
    }
}

/// Sink for dynamically generated ring meshes (GpuSink uploads to wgpu; NoopSink for tests).
pub trait MeshSink {
    fn register_mesh(&mut self, id: u32, stream: &[f32]);
}
/// Uploads generated meshes to the GPU.
pub struct GpuSink<'a>(pub &'a mut GpuRenderer);
impl MeshSink for GpuSink<'_> {
    fn register_mesh(&mut self, id: u32, stream: &[f32]) {
        if let Err(e) = self.0.register_mesh3d(id, stream) {
            tracing::warn!(error = %e, id, "mountain ring mesh upload failed");
        }
    }
}
/// Discards generated meshes (used by unit tests without a GPU).
pub struct NoopSink;
impl MeshSink for NoopSink {
    fn register_mesh(&mut self, _id: u32, _stream: &[f32]) {}
}

/// Runtime state of the mountain view (vanilla MountainRenderer + MountainModel fields).
pub struct MountainModel {
    pub camera: MountainCamera,
    pub state: MountainState,
    /// Vanilla `currState` / `nextState` / `targetState` / `easeState`
    /// (references/Celeste.exe.cs.d/Celeste/MountainModel.cs:100-140).
    curr_state: usize,
    next_state: usize,
    target_state: usize,
    ease_state: f32,
    pub area: usize,
    pub star_ease: f32,
    pub rotation_angle: f32,
    pub user_offset_y: f32,
    pub near_fog_alpha: f32,
    pub fog_rotation: f32,
    pub starstream_rotation: f32,
    pub bird_timer: f32,
    pub door: f32,
}

impl MountainModel {
    pub fn new() -> Self {
        Self {
            camera: area_camera(0),
            state: MountainState::Summit,
            curr_state: 0,
            next_state: 0,
            target_state: 0,
            ease_state: 1.0,
            area: 0,
            star_ease: 0.0,
            rotation_angle: std::f32::consts::FRAC_PI_2,
            user_offset_y: 0.0,
            near_fog_alpha: 1.0,
            fog_rotation: 0.0,
            starstream_rotation: 0.0,
            bird_timer: 0.0,
            door: 0.0,
        }
    }

    /// Snap to an area and state (vanilla SnapCamera plus SnapState).
    pub fn snap(&mut self, area: usize, state: MountainState) {
        self.area = area;
        self.camera = area_camera(area);
        self.state = state;
        // MountainModel.cs:119-127 SnapState: curr = next = target = state % 4, ease = 1.
        self.curr_state = state.index() % 4;
        self.next_state = self.curr_state;
        self.target_state = self.curr_state;
        self.ease_state = 1.0;
        self.star_ease = if state == MountainState::Space {
            1.0
        } else {
            0.0
        };
    }

    /// Vanilla `MountainModel.EaseState` (MountainModel.cs:129-132).
    pub fn ease_state(&mut self, state: MountainState) {
        self.target_state = state.index() % 4;
    }

    /// Advance animation (vanilla MountainRenderer.Update:72-235, MountainModel.Update:141-177).
    pub fn update(&mut self, dt: f32, aim_x: f32) {
        // MountainRenderer.cs:76-77: userOffset approaches -Input.MountainAim * 0.8f.
        let vector = -aim_x * 0.8;
        self.user_offset_y += (vector - self.user_offset_y) * (1.0 - 0.01_f32.powf(dt));
        // MountainRenderer.cs:92-99: rotateAroundCenter mode (GotoRotationMode at :335-343).
        self.rotation_angle -= dt * 0.1;
        let radius = 15.0;
        let target = Vec3::new(0.0, 7.0 + self.user_offset_y, 0.0);
        let pos = Vec3::new(
            self.rotation_angle.cos() * radius,
            3.0,
            self.rotation_angle.sin() * radius,
        );
        let blend = 1.0 - 0.1_f32.powf(dt);
        self.camera.position = self
            .camera
            .position
            .add(pos.sub(self.camera.position).scale(blend));
        self.camera.target = target;
        // MountainModel.cs:156: StarEase approaches 1 on state 3, 0 otherwise.
        // MountainModel.cs:141-150: easeState / currState / nextState / targetState.
        if self.curr_state != self.next_state {
            let rate = if self.next_state == self.target_state {
                1.0
            } else {
                4.0
            };
            self.ease_state = (self.ease_state + rate * dt).min(1.0);
            if self.ease_state >= 1.0 {
                self.curr_state = self.next_state;
            }
        } else if self.next_state != self.target_state {
            self.next_state = self.target_state;
            self.ease_state = 0.0;
        }
        self.state = MountainState::from_index(self.next_state);
        let target_star = if self.next_state == 3 { 1.0 } else { 0.0 };
        let speed = if target_star > self.star_ease {
            1.5
        } else {
            1.0
        };
        if self.star_ease < target_star {
            self.star_ease = (self.star_ease + speed * dt).min(target_star);
        } else if self.star_ease > target_star {
            self.star_ease = (self.star_ease - speed * dt).max(target_star);
        }
        // MountainModel.cs:169-176: ring UV rotation and bird timer.
        self.fog_rotation -= dt * 0.01;
        self.starstream_rotation += dt * 0.01;
        self.bird_timer += dt;
        // MountainRenderer.cs:212-214: core wall door and near fog alpha.
        self.door = approach(self.door, 0.0, dt);
        self.near_fog_alpha = approach(self.near_fog_alpha, 1.0, dt);
    }

    /// Build the ordered 3D draw list for one frame (vanilla BeforeRender:245-353).
    pub fn draws<D: MeshSink>(&self, _assets: &MountainAssets, sink: &mut D) -> Vec<Draw3D> {
        let mut out = Vec::new();
        self.draws_inner(sink, &mut out);
        out
    }

    /// Convenience wrapper for tests without a GPU.
    pub fn draws_without_gpu(&self, assets: &MountainAssets) -> Vec<Draw3D> {
        self.draws(assets, &mut NoopSink)
    }

    fn draws_inner<D: MeshSink>(&self, sink: &mut D, out: &mut Vec<Draw3D>) {
        // MountainModel.cs:247: Matrix.CreatePerspectiveFieldOfView(PI/4,
        // (float)Engine.Width / Engine.Height, 0.25, 50) with logical 320x180.
        let proj = Mat4::perspective(FOV, BASE_W / BASE_H, NEAR, FAR);
        let pos = self.camera.position;
        // MountainCamera.cs:18/24: Rotation = LookAt(default, Position, Target, Up),
        // i.e. CreateFromRotationMatrix(CreateLookAt(Position, Target, Up)).
        // MountainModel.cs:253-255: viewProj = Translation(-Position) * rotation * proj.
        let rotation = Mat4::look_at_rotation(pos, self.camera.target, Vec3::new(0.0, 1.0, 0.0));
        let matrix3 = Mat4::translation(-pos.x, -pos.y, -pos.z)
            .multiply(rotation)
            .multiply(proj);
        // MountainModel.cs:163: fog.TopColor = Color.Lerp(states[curr].FogColor, states[next].FogColor, easeState).
        let fog_curr = state_fog_color(self.curr_state);
        let fog_next = state_fog_color(self.next_state);
        let fog_uniform = [
            (fog_curr[0] as f32 + (fog_next[0] - fog_curr[0]) as f32 * self.ease_state) / 255.0,
            (fog_curr[1] as f32 + (fog_next[1] - fog_curr[1]) as f32 * self.ease_state) / 255.0,
            (fog_curr[2] as f32 + (fog_next[2] - fog_curr[2]) as f32 * self.ease_state) / 255.0,
            1.0,
        ];
        // MountainModel.cs:258-269: skybox curr + next * easeState; :276-302: FxMountain
        // Easing blends next terrain/building textures with `ease`.
        let terrain_tex = textures(TEX_TERRAIN + self.next_state.min(2));
        let building_tex = textures(TEX_BUILDINGS + self.next_state.min(2));
        // MountainModel.cs:258-269: skybox cube,
        // Matrix.CreateTranslation(0, 5 - Camera.Position.Y * 1.1, 0) * rotation * proj.
        if self.star_ease < 1.0 {
            let sky = Mat4::translation(0.0, 5.0 - self.camera.position.y * 1.1, 0.0)
                .multiply(rotation)
                .multiply(proj);
            let mut sky_draw = |index: usize, alpha: f32| {
                out.push(Draw3D {
                    mesh: MESH_BASE + MESH_SKYBOX,
                    texture: textures(TEX_SKYBOX + index.min(2)),
                    wvp: sky.0,
                    // MountainModel.cs:268: Color.White * easeState scales all RGBA channels.
                    tint: [alpha, alpha, alpha, alpha],
                    fog: [0.0, 0.0, 0.0, 0.0],
                    shading: Shading::Texture,
                    cull: CullMode::None,
                });
            };
            sky_draw(self.curr_state, 1.0);
            if self.curr_state != self.next_state {
                sky_draw(self.next_state, self.ease_state);
            }

            // MountainModel.cs:279-302: MTN.MountainTerrain, CoreWall, MountainBuildings.
            out.push(Draw3D {
                mesh: MESH_BASE + MESH_MOUNTAIN,
                texture: terrain_tex,
                wvp: matrix3.0,
                tint: [1.0, 1.0, 1.0, self.ease_state],
                fog: fog_uniform,
                shading: Shading::Mountain,
                cull: CullMode::Clockwise,
            });
            // MountainRenderer.cs:213: CoreWallPosition = Lerp(Zero, -(-1.5, 1.5, 1), CubeInOut(door)).
            let wall =
                Mat4::translation(1.5 * self.door, -1.5 * self.door, -self.door).multiply(matrix3);
            out.push(Draw3D {
                mesh: MESH_BASE + MESH_WALL,
                texture: terrain_tex,
                wvp: wall.0,
                tint: [1.0, 1.0, 1.0, self.ease_state],
                fog: fog_uniform,
                shading: Shading::Mountain,
                cull: CullMode::Clockwise,
            });
            out.push(Draw3D {
                mesh: MESH_BASE + MESH_BUILDINGS,
                texture: building_tex,
                wvp: matrix3.0,
                tint: [1.0, 1.0, 1.0, self.ease_state],
                fog: fog_uniform,
                shading: Shading::Mountain,
                cull: CullMode::Clockwise,
            });
            // MountainModel.cs:113, :303: fog ring (6, -1, 20), drawn with
            // Ring.Draw default CullCCRasterizer (Ring.cs:78) using the state's
            // FogColor as its vertex colour (MountainModel.cs:171).
            draw_ring(
                sink,
                out,
                6.0,
                -1.0,
                20.0,
                0.0,
                24,
                1.0,
                fog_uniform,
                textures(TEX_FOG),
                matrix3,
                self.fog_rotation,
                CullMode::CounterClockwise,
            );
        }

        // MountainModel.cs:305-332: the space finale star/moon/bird layers.
        if self.star_ease > 0.0 {
            // MountainModel.cs:305-306: Draw.Rect(0,0,buffer.W,buffer.H,Black *
            // Ease.CubeInOut(ClampedMap(StarEase, 0, 0.6))). The 3D draws below
            // belong to the star field and are gated by the same fade.
            let star_alpha = cube_in_out(clamp01(self.star_ease / 0.6));
            let star_center = Vec3::new(0.0, 32.0, 0.0);
            let star_translation = Mat4::translation(
                -pos.x + star_center.x,
                -pos.y + star_center.y,
                -pos.z + star_center.z,
            );
            let star_view = star_translation.multiply(rotation).multiply(proj);
            draw_ring(
                sink,
                out,
                18.0,
                -18.0,
                20.0,
                0.0,
                24,
                1.0,
                [star_alpha, star_alpha, star_alpha, star_alpha],
                textures(TEX_SPACE),
                star_view,
                0.0,
                CullMode::CounterClockwise,
            );
            draw_ring(
                sink,
                out,
                10.0,
                -18.0,
                19.5,
                0.0,
                24,
                1.0,
                [
                    2.0 / 255.0 * star_alpha,
                    9.0 / 255.0 * star_alpha,
                    21.0 / 255.0 * star_alpha,
                    star_alpha,
                ],
                textures(TEX_FOG),
                star_view,
                self.fog_rotation,
                CullMode::CounterClockwise,
            );
            draw_ring(
                sink,
                out,
                16.0,
                -18.0,
                19.0,
                0.0,
                24,
                4.0,
                [star_alpha, star_alpha, star_alpha, star_alpha],
                textures(TEX_SPACESTARS),
                star_view,
                0.0,
                CullMode::CounterClockwise,
            );
            for &(radius, bottom, wavy, tint) in &[
                (5.0f32, -8.0f32, 0.2f32, [0.0f32, 0.0f32, 0.0f32, 1.0f32]),
                (4.0, -6.0, 1.0, [0.5725, 0.1569, 0.8863, 0.5]),
                (3.0, -4.0, 1.4, [0.1882, 1.0, 1.0, 0.5]),
            ] {
                draw_ring(
                    sink,
                    out,
                    radius,
                    bottom,
                    18.5,
                    wavy,
                    80,
                    1.0,
                    [
                        tint[0] * star_alpha,
                        tint[1] * star_alpha,
                        tint[2] * star_alpha,
                        tint[3] * star_alpha,
                    ],
                    textures(TEX_STARSTREAM),
                    star_view,
                    self.starstream_rotation,
                    CullMode::CounterClockwise,
                );
            }
            out.push(Draw3D {
                mesh: MESH_BASE + MESH_MOON,
                texture: textures(TEX_MOON),
                wvp: matrix3.0,
                tint: [1.0, 1.0, 1.0, 1.0],
                fog: fog_uniform,
                shading: Shading::Mountain,
                cull: CullMode::Clockwise,
            });
            // MountainModel.cs:327-331: bird orbit transform.
            let num = self.bird_timer * 0.2;
            let bird = Mat4::translation(
                num.cos() * 2.2,
                31.0 + (num * 2.0).sin() * 0.8,
                num.sin() * 2.2,
            )
            .multiply(rotation_y(-num - std::f32::consts::FRAC_PI_2))
            .multiply(rotation_x(0.4 + num.sin() * 0.05))
            .multiply(rotation_z((num * 2.0).cos() * 0.5))
            .multiply(scale(0.25))
            .multiply(matrix3);
            out.push(Draw3D {
                mesh: MESH_BASE + MESH_BIRD,
                texture: textures(TEX_SPACE),
                wvp: bird.0,
                tint: [1.0, 1.0, 1.0, 1.0],
                fog: fog_uniform,
                shading: Shading::Mountain,
                cull: CullMode::Clockwise,
            });
        }
        // MountainModel.cs:334-337: fog2 ring in front of the mountain.
        if self.star_ease < 1.0 {
            // MountainModel.cs:173: Color.White * 0.3f * NearFogAlpha.
            let alpha = 0.3 * self.near_fog_alpha;
            draw_ring(
                sink,
                out,
                6.0,
                -4.0,
                10.0,
                0.0,
                24,
                1.0,
                [alpha, alpha, alpha, alpha],
                textures(TEX_FOG),
                matrix3,
                self.fog_rotation,
                CullMode::Clockwise,
            );
        }
    }
}

fn state_fog_color(index: usize) -> [u8; 3] {
    // MountainModel.cs:92-95: 010817 / 13203E / 281A35 / 010817.
    match index % 4 {
        1 => [0x13, 0x20, 0x3E],
        2 => [0x28, 0x1A, 0x35],
        _ => [0x01, 0x08, 0x17],
    }
}

fn textures(index: usize) -> Option<u32> {
    Some(TEX_BASE + index as u32)
}

fn approach(current: f32, target: f32, delta: f32) -> f32 {
    if current < target {
        (current + delta).min(target)
    } else {
        (current - delta).max(target)
    }
}

fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

/// Vanilla `Ease.CubeInOut` (references/Celeste.exe.cs.d/Monocle/Ease.cs).
fn cube_in_out(t: f32) -> f32 {
    let t = clamp01(t);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

fn rotation_x(a: f32) -> Mat4 {
    let (s, c) = a.sin_cos();
    Mat4([
        [1.0, 0.0, 0.0, 0.0],
        [0.0, c, -s, 0.0],
        [0.0, s, c, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ])
}
fn rotation_y(a: f32) -> Mat4 {
    let (s, c) = a.sin_cos();
    Mat4([
        [c, 0.0, s, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [-s, 0.0, c, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ])
}
fn rotation_z(a: f32) -> Mat4 {
    let (s, c) = a.sin_cos();
    Mat4([
        [c, -s, 0.0, 0.0],
        [s, c, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ])
}
fn scale(s: f32) -> Mat4 {
    Mat4([
        [s, 0.0, 0.0, 0.0],
        [0.0, s, 0.0, 0.0],
        [0.0, 0.0, s, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ])
}

/// Append one Ring draw (vanilla Ring.cs:23-63) to `out`.
///
/// Ring geometry is baked per instance because `top`, `bottom`, `distance`, `wavy`,
/// `steps` and `texScale` all affect vertex positions and UVs. `rotation` adds to
/// the U coordinate (`Ring.cs:66-72`). The parameter list mirrors `Ring.Draw`
/// (`Ring.cs:74-98`), so the whole set is passed through verbatim.
#[allow(clippy::too_many_arguments)]
fn draw_ring<D: MeshSink>(
    sink: &mut D,
    out: &mut Vec<Draw3D>,
    top: f32,
    bottom: f32,
    distance: f32,
    wavy: f32,
    steps: usize,
    tex_scale: f32,
    tint: [f32; 4],
    texture: Option<u32>,
    matrix: Mat4,
    rotation: f32,
    cull: CullMode,
) {
    let v0 = (1.0 - tex_scale) * 0.5 + 0.01;
    let v1 = 1.0 - (1.0 - tex_scale) * 0.5;
    let mut stream = Vec::with_capacity(steps * 6 * 8);
    let wave = |ang: f32| -> f32 {
        if wavy > 0.0 {
            (ang * 3.0 + wavy).sin() * (top - bottom).abs() * 0.4
        } else {
            0.0
        }
    };
    for i in 0..steps {
        let a = ((i as f32 - 1.0) / steps as f32) * std::f32::consts::TAU;
        let b = (i as f32 / steps as f32) * std::f32::consts::TAU;
        let u0 = (i as f32 - 1.0) / steps as f32 * tex_scale + rotation;
        let u1 = i as f32 / steps as f32 * tex_scale + rotation;
        let w0 = wave(a);
        let w1 = wave(b);
        let p0 = Vec3::new(a.cos() * distance, top + w0, a.sin() * distance);
        let p1 = Vec3::new(b.cos() * distance, top + w1, b.sin() * distance);
        let p2 = Vec3::new(b.cos() * distance, bottom + w1, b.sin() * distance);
        let p3 = Vec3::new(a.cos() * distance, bottom + w0, a.sin() * distance);
        let vert = |p: Vec3, u: f32, v: f32| [p.x, p.y, p.z, u, v, 0.0, 1.0, 0.0];
        for v in [
            vert(p0, u0, v0),
            vert(p1, u1, v0),
            vert(p2, u1, v1),
            vert(p0, u0, v0),
            vert(p2, u1, v1),
            vert(p3, u0, v1),
        ] {
            stream.extend_from_slice(&v);
        }
    }
    let mesh = RING_MESH_BASE + out.len() as u32;
    sink.register_mesh(mesh, &stream);
    out.push(Draw3D {
        mesh,
        texture,
        wvp: matrix.0,
        tint,
        fog: [0.0, 0.0, 0.0, 0.0],
        shading: Shading::Texture,
        cull,
    });
}

/// The vanilla 5-face skybox cube (`Skybox.cs:13-51`, size 25).
fn skybox_mesh() -> Vec<f32> {
    let s = 25.0;
    let p = [
        Vec3::new(-s, s, -s),
        Vec3::new(s, s, -s),
        Vec3::new(s, s, s),
        Vec3::new(-s, s, s),
        Vec3::new(-s, -s, -s),
        Vec3::new(s, -s, -s),
        Vec3::new(s, -s, s),
        Vec3::new(-s, -s, s),
    ];
    // Skybox.cs:20-44 assigns face 0 -> x=0, face 1 -> x=2460,
    // face 2 -> x=820, face 3 -> x=3280 (width 819), face 4 -> x=1640.
    let faces: [(usize, [usize; 4], u32, u32); 5] = [
        (0, [0, 1, 2, 3], 0, 820),
        (1, [1, 0, 4, 5], 2460, 820),
        (2, [3, 2, 6, 7], 820, 820),
        (3, [2, 1, 5, 6], 3280, 819),
        (4, [0, 3, 7, 4], 1640, 820),
    ];
    let mut out = Vec::new();
    for (_, [a, b, c, d], x, w) in faces {
        // Skybox.cs:46-49 insets each face by one texel on every side.
        let u0 = (x + 1) as f32 / 4096.0;
        let u1 = (x + w - 1) as f32 / 4096.0;
        let v0 = 1.0 / 820.0;
        let v1 = 819.0 / 820.0;
        let vert = |q: Vec3, u: f32, v: f32| [q.x, q.y, q.z, u, v, 0.0, 1.0, 0.0];
        for v in [
            vert(p[a], u0, v0),
            vert(p[b], u1, v0),
            vert(p[c], u1, v1),
            vert(p[a], u0, v0),
            vert(p[c], u1, v1),
            vert(p[d], u0, v1),
        ] {
            out.extend_from_slice(&v);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_without_assets() {
        let assets = MountainAssets {
            mountain: Mesh::default(),
            wall: Mesh::default(),
            buildings: Mesh::default(),
            moon: Mesh::default(),
            bird: Mesh::default(),
            textures: std::array::from_fn(|_| None),
            skybox_mesh: skybox_mesh(),
        };
        let mut model = MountainModel::new();
        for _ in 0..3 {
            model.update(1.0 / 60.0, 0.0);
        }
        let draws = model.draws_without_gpu(&assets);
        assert!(
            draws.len() >= 5,
            "expected skybox, terrain, wall, buildings, fog"
        );
    }

    #[test]
    fn loads_and_builds_real_gameplay_assets() {
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let root = manifest.join("../../resources/Gameplay");
        if !root.join("mountain/mountain.mesh").is_file() {
            eprintln!("skipping: mountain assets absent at {}", root.display());
            return;
        }
        let assets = MountainAssets::load(&root);
        assert!(
            assets.mountain.triangle_count() > 0,
            "mountain mesh is empty"
        );
        assert!(
            assets.textures[TEX_TERRAIN].is_some(),
            "mountain_0 did not decode"
        );
        assert!(
            assets.textures[TEX_SKYBOX].is_some(),
            "skybox_0 did not decode"
        );
        assert!(assets.textures[TEX_FOG].is_some(), "fog did not decode");
        let mut model = MountainModel::new();
        for _ in 0..3 {
            model.update(1.0 / 60.0, 0.0);
        }
        assert!(model.draws_without_gpu(&assets).len() >= 5);
    }

    #[test]
    fn perspective_depth_matches_wgpu_ndc() {
        let proj = Mat4::perspective(FOV, 16.0 / 9.0, 0.25, 50.0);
        let near = proj.transform_point(Vec3::new(0.0, 0.0, -0.25));
        let far = proj.transform_point(Vec3::new(0.0, 0.0, -50.0));
        assert!(
            (near[2] / near[3] - 0.0).abs() < 1e-5,
            "near depth: {:?}",
            near
        );
        assert!((far[2] / far[3] - 1.0).abs() < 1e-5, "far depth: {:?}", far);
        assert!(
            near[3] > 0.0 && far[3] > 0.0,
            "w must be positive: {:?} {:?}",
            near,
            far
        );
        let mid = proj.transform_point(Vec3::new(0.0, 0.0, -10.0));
        assert!(
            mid[2] / mid[3] > 0.0 && mid[2] / mid[3] < 1.0,
            "mid depth: {:?}",
            mid
        );
    }
}
