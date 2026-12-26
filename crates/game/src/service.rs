//! Game service: fixed-step advance of the player + plugins; the render step feeds snapshots to wgpu.
//!
//! It is the only bridge between the window host and [`releste_kernel`] (AGENTS.md 4.1:
//! the kernel only knows `Service`). Maps are data, editing a map does not restart (4.3).

#[cfg(not(target_arch = "wasm32"))]
use std::path::PathBuf;
use std::time::Instant;

#[cfg(not(target_arch = "wasm32"))]
use releste_audio::FmodStudio;
use releste_audio::{AudioManager, AudioRequest, SoundPriority};
use releste_kernel::{Context, FrameId, Service, ServiceId};
use releste_math::{Fx, Vec2};
use releste_plugin_host::PluginHost;
use releste_reload::FileWatcher;
use releste_render::{BASE_HEIGHT, BASE_WIDTH, Camera, GpuRenderer, SpriteBatch, SpriteDraw};
use tracing::{debug, info, warn};

use crate::paths::Paths;
use crate::player::{Input, PLAYER_H, PLAYER_H_PX, PLAYER_W, PLAYER_W_PX, Player};
use crate::session::{Session, SpriteUv, TileWindow};

/// Debounce window for `FileWatcher`, ROADMAP step 10: 100ms.
const WATCH_DEBOUNCE_MS: u64 = 100;
/// Vanilla camera follow coefficient (`Player.Update` references/Celeste.exe.cs.d/Celeste/Player.cs:1886-1894):
/// `pos += (target - pos) * (1 - 0.01^dt)`; with dt = 1/60 the coefficient is ~0.0739,
/// taking 19/256 = 0.0742 (the closest rational within the Fx 1/256 step).
const CAMERA_LERP: Fx = Fx::from_ratio(19, 256);

/// Room transition duration 0.65s = 39 ticks (`Level.NextTransitionDuration`,
/// references/Celeste.exe.cs.d/Celeste/Level.cs:57, Reset references/Celeste.exe.cs.d/Celeste/Level.cs:1638).
const TRANSITION_TICKS: u32 = 39;
/// Extra tile rows/columns around the camera kept in the batched tile grid.
///
/// The window is materialised with this margin so autotiling still sees the
/// neighbouring rooms' tiles at a seam, exactly like vanilla's level-wide
/// `VirtualMap` (references/Celeste.exe.cs.d/Celeste/LevelLoader.cs:96-128).
const STATIC_VIEW_MARGIN: i32 = 24;

/// Vanilla `Level.CameraOffsetXInterval` (`references/Celeste.exe.cs.d/Celeste/Level.cs:103`).
const CAMERA_OFFSET_X_INTERVAL: f32 = 48.0;
/// Vanilla `Level.CameraOffsetYInterval` (`references/Celeste.exe.cs.d/Celeste/Level.cs:105`).
const CAMERA_OFFSET_Y_INTERVAL: f32 = 32.0;

/// One `CameraTargetTrigger` effect on the camera target, in vanilla **top-left** space.
///
/// Vanilla keeps `player.CameraAnchor`, `CameraAnchorLerp`, `CameraAnchorIgnoreX` and
/// `CameraAnchorIgnoreY` (`references/Celeste.exe.cs.d/Celeste/Player.cs:805-854`) and blends the
/// unclamped target toward `CameraAnchor` by `CameraAnchorLerp`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct CameraAnchor {
    /// Anchor in vanilla top-left space; conversion to the engine's camera center
    /// happens only when the target is applied
    /// (`references/Celeste.exe.cs.d/Celeste/CameraTargetTrigger.cs:24`
    /// `Target = data.Nodes[0] + offset - new Vector2(320f, 180f) * 0.5f`).
    target: Vec2,
    /// Vanilla `CameraAnchorLerp` (**per axis**).
    ///
    /// `CameraTargetTrigger` sets both components to the same value
    /// (`references/Celeste.exe.cs.d/Celeste/CameraTargetTrigger.cs:37`), while
    /// `CameraAdvanceTargetTrigger` sets them independently
    /// (`references/Celeste.exe.cs.d/Celeste/CameraAdvanceTargetTrigger.cs:30-31`), so the
    /// field has to be a vector rather than a scalar.
    lerp: Vec2,
    /// Vanilla `CameraAnchorIgnoreX` (set from `yOnly`).
    ignore_x: bool,
    /// Vanilla `CameraAnchorIgnoreY` (set from `xOnly`).
    ignore_y: bool,
}

/// In-progress room transition (an explicit state version of the vanilla `Level.transition` coroutine).
#[derive(Debug, Clone, Copy)]
struct PlayerAudioSnapshot {
    on_ground: bool,
    vertical_speed: Fx,
    dashes: u8,
}

struct RoomTransition {
    /// Glide endpoint for the player hitbox top-left (vanilla `playerTo`).
    player_to: Vec2,
    /// Camera start point (viewport center, vanilla `cameraFrom`).
    camera_from: Vec2,
    /// Camera end point (the clamped target in the new room, vanilla `cameraTo`).
    camera_to: Vec2,
    /// Ticks elapsed (vanilla `cameraAt`, approaches 1 by dt/0.65).
    ticks: u32,
}

/// Plugin boot: scan and load every plugin under `plugins/`.
///
/// Any failure only `warn`s and the game keeps running (ROADMAP 3.6: `rm -rf plugins/`
/// must still start). A missing directory is warned about by `scan` itself.
pub fn boot_plugins(paths: &Paths) -> Option<PluginHost> {
    let mut host = PluginHost::new(paths.plugins());
    match host.scan() {
        Ok(count) => {
            info!(dir = %paths.plugins().display(), count, "plugin directory scanned");
        }
        Err(e) => {
            warn!(error = %e, "plugin scan failed; continuing without plugins");
            return None;
        }
    }

    let names: Vec<String> = host.scanned().map(str::to_string).collect();
    if names.is_empty() {
        return Some(host);
    }
    for name in names {
        match host.load(&name) {
            Ok(()) => info!(plugin = %name, "plugin loaded"),
            Err(e) => warn!(plugin = %name, error = %e, "plugin failed to load; skipping"),
        }
    }
    Some(host)
}

/// Open the `.map` watcher. Failure just means no hot reload, not a fatal error.
pub fn watch_maps(paths: &Paths) -> Option<FileWatcher> {
    match FileWatcher::new(paths.watch_dir(), WATCH_DEBOUNCE_MS) {
        Ok(w) => {
            info!(dir = %paths.watch_dir().display(), "watching maps for changes");
            Some(w)
        }
        Err(e) => {
            warn!(error = %e, "map hot-reload disabled");
            None
        }
    }
}

/// Start the real FMOD Studio backend for the windowed game.
///
/// Missing user-provided libraries, output devices, or converted banks disable
/// audio with a diagnostic instead of preventing the game from running.
///
/// Engine-specific: on `wasm32` there is no `dlopen` (the whole reason the `fmod`
/// feature is native-only in `crates/game/Cargo.toml`), so audio stays the silent
/// `NullBackend` the game already falls back to when FMOD is missing.
#[cfg(target_arch = "wasm32")]
pub fn boot_audio(_paths: &Paths) -> Option<AudioManager> {
    None
}

#[cfg(not(target_arch = "wasm32"))]
pub fn boot_audio(paths: &Paths) -> Option<AudioManager> {
    #[cfg(target_os = "windows")]
    const LIBRARY_NAMES: &[&str] = &["fmodstudio.dll"];
    #[cfg(target_os = "macos")]
    const LIBRARY_NAMES: &[&str] = &["libfmodstudio.dylib"];
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    const LIBRARY_NAMES: &[&str] = &["libfmodstudio.so", "libfmodstudio.so.10"];

    let libraries = if let Some(path) = std::env::var_os("RELESTE_FMOD_STUDIO_LIB") {
        vec![PathBuf::from(path)]
    } else {
        let libs = paths.root().join("libs");
        let mut candidates: Vec<PathBuf> = LIBRARY_NAMES
            .iter()
            .map(|name| libs.join(name))
            .filter(|path| path.is_file())
            .collect();
        candidates.extend(LIBRARY_NAMES.iter().map(PathBuf::from));
        candidates
    };
    let banks = std::env::var_os("RELESTE_FMOD_BANKS")
        .map(PathBuf::from)
        .or_else(|| paths.atlas_dir().parent().map(|root| root.join("audio")))
        .unwrap_or_else(|| PathBuf::from("audio"));

    let mut load_errors = Vec::new();
    for library in libraries {
        let mut studio = match FmodStudio::load(&library) {
            Ok(studio) => studio,
            Err(error) => {
                load_errors.push(format!("{}: {error}", library.display()));
                continue;
            }
        };
        // Engine-specific budget: FMOD's usual 1024 virtual channels; Mixer
        // separately caps the engine's simultaneous ordinary SFX voices at 32.
        if let Err(error) = studio.initialize(1024) {
            warn!(path = %library.display(), %error, "FMOD output initialization failed; audio disabled");
            return None;
        }
        let count = match studio.load_bank_directory(&banks) {
            Ok(count) => count,
            Err(error) => {
                warn!(directory = %banks.display(), %error, "converted FMOD banks could not be loaded; audio disabled");
                return None;
            }
        };
        info!(
            path = %library.display(),
            directory = %banks.display(),
            banks = count,
            header_version = format_args!("0x{:08x}", studio.header_version()),
            "FMOD Studio audio ready"
        );
        return Some(AudioManager::new(Box::new(studio)));
    }

    warn!(
        attempts = %load_errors.join("; "),
        "FMOD Studio library not found; audio disabled. Install FMOD, place libfmodstudio in libs/ or the system library path, or set RELESTE_FMOD_STUDIO_LIB"
    );
    None
}

/// The main game service.
pub struct GameService {
    /// Current map + atlas.
    pub session: Session,
    /// Player state (hot reload must preserve it, 4.3).
    pub player: Player,
    /// Input for this tick.
    pub input: Input,
    /// Paused (Esc menu).
    pub paused: bool,
    /// Camera (at render time interpolate from `prev` -> `cur`).
    camera: Camera,
    prev_camera: Camera,
    host: Option<PluginHost>,
    watcher: Option<FileWatcher>,
    /// Real audio in the windowed game; headless services remain silent.
    pub(crate) audio: Option<AudioManager>,
    /// Dash sound waits for the post-freeze tick when DashDir is known.
    pending_dash_audio: Option<bool>,
    static_draws: Vec<SpriteDraw>,
    /// The **previous room** static batch kept during a transition. Vanilla calls
    /// `UnloadEntities` on old-room entities at references/Celeste.exe.cs.d/Celeste/Level.cs:1617.
    transition_statics: Option<Vec<SpriteDraw>>,
    /// Previous room animated overlays, frozen and retained until the pan ends.
    transition_animated_tiles: Option<crate::tiles::AnimatedTiles>,
    /// Previous room name used to retain its dynamic banners and animated decals
    /// until the same unload point as the static batch.
    transition_previous_room: Option<String>,
    static_dirty: bool,
    /// Room the static batch currently corresponds to (rebuild on room change -- vanilla draws only one room at a time).
    built_room: String,
    /// Level-grid window the static batch was built for. Rebuilt when the camera
    /// leaves it, as vanilla clips the level-wide tile grid to the camera.
    built_window: Option<TileWindow>,
    /// Current room (vanilla `Session.Level` semantics: it switches to the new room as the transition starts,
    /// and camera clamping, room filtering and EnforceBounds all follow it).
    current_room: String,
    /// The player's current hair skin.
    ///
    /// This is a rendering/config-layer selection, so it is deliberately separate from
    /// the simulation: hot reload must preserve player state (4.3), and a skin swap is
    /// a pure re-render concern (it only changes which atlas names the hair resolves
    /// to, matching SkinModHelper's `GetHairTexture` override).
    pub skin: crate::skin::PlayerHairSkin,
    /// In-progress room transition; while `Some`, entities are frozen and only the player glide and camera pan run
    /// (vanilla `Level.Update`'s Transitioning branch, references/Celeste.exe.cs.d/Celeste/Level.cs:1869-1878).
    transition: Option<RoomTransition>,
    overflow_warned: bool,
    reloads: u64,
    /// Last reported room name (under `-v` a room switch logs a line only when this changes).
    reported_room: String,
    /// `~` debug overlay: player hitbox plus a text readout (see `crate::overlay`).
    ///
    /// It is a pure render flag owned by the host, so it never touches the simulation.
    pub debug_open: bool,
    /// Screen shake timer/direction state (vanilla `Level.shakeTimer`/`ShakeVector`).
    ///
    /// The vector is applied to the **render** camera only (`camera_pos`), never to
    /// `self.camera` -- vanilla restores `Camera.Position` in `Level.AfterRender`
    /// (references/Celeste.exe.cs.d/Celeste/Level.cs:414-418), so the simulation never sees the offset.
    shake: crate::shake::Shake,
    /// Dust/particle ring buffer (vanilla `Level.Particles`, 400 slots, Depth -8000).
    particles: crate::particles::ParticleSystem,
    /// Draw at fractional positions instead of snapping to whole pixels
    /// (`crate::settings::Settings::smooth_motion`). `false` is vanilla: the player
    /// floors `RenderPosition` (references/Celeste.exe.cs.d/Celeste/Player.cs:1366-1367) and particles truncate theirs
    /// (`Monocle/Particle.cs` Render).
    pub smooth_motion: bool,
    /// How hard the screen shakes (vanilla `Settings.Instance.ScreenShake`); see
    /// [`crate::settings::ScreenShake`] and [`crate::shake::Shake::amount`].
    pub screen_shake: crate::settings::ScreenShake,
    /// The Invincible assist (vanilla `SaveData.Instance.Assists.Invincible`).
    ///
    /// Vanilla blocks `Player.Die` while the assist is on
    /// (references/Celeste.exe.cs.d/Celeste/Player.cs:2865-2866) and bounces the player at the
    /// level bottom instead of killing them
    /// (references/Celeste.exe.cs.d/Celeste/Level.cs:2808-2812). The service owns the flag and
    /// pushes it into the player every tick.
    pub invincible: bool,
    /// `Level.CameraOffset` in px, **latched** after a `cameraOffsetTrigger` `OnEnter`
    /// (`references/Celeste.exe.cs.d/Celeste/CameraOffsetTrigger.cs:17-20`). `None` means the value from the
    /// room's own `cameraOffsetX/Y` (`references/Celeste.exe.cs.d/Celeste/Level.cs:437-439`, applied at load).
    /// Vanilla never resets it on leaving the trigger (there is no `OnLeave`), and `LoadLevel`
    /// re-assigns it from the new room - that is `start_transition`.
    camera_offset: Option<Vec2>,
    /// Indices (into the current room's triggers) of the `cameraOffsetTrigger` boxes the player overlapped
    /// on the previous tick, so `OnEnter` fires exactly once per overlap start
    /// (`references/Celeste.exe.cs.d/Celeste/Player.cs:1863-1881`).
    camera_offset_inside: Vec<usize>,
    /// Trigger indices already fired in this room, so `OnEnter` runs once per overlap
    /// (`references/Celeste.exe.cs.d/Celeste/Trigger.cs:30-42` `public virtual void OnEnter(Player player)`).
    triggers_fired: Vec<usize>,
    /// The player's respawn anchor (vanilla `Session.RespawnPoint`): the spawn point of the
    /// room the player enters, moved by `changeRespawnTrigger`
    /// (`references/Celeste.exe.cs.d/Celeste/ChangeRespawnTrigger.cs:30-44`) and by a
    /// `respawnTargetTrigger` the player overlaps when a transition ends
    /// (`references/Celeste.exe.cs.d/Celeste/Level.cs:1624-1625`). `Player::die` is given it
    /// through `Player::begin_respawn`, so a death eases the body in to it
    /// (`references/Celeste.exe.cs.d/Celeste/Level.cs:1303-1315`).
    respawn_point: Option<Vec2>,
    /// Total deaths this session (vanilla `Session.Deaths`).
    pub deaths: u64,
    /// Deaths since the current level/area started (vanilla `Session.DeathsInCurrentLevel`).
    pub deaths_in_current_level: u64,
}

impl GameService {
    /// Recover a camera center into the level-grid coordinate space used by
    /// `TileWindow` and `Session`'s merged tile grid.
    ///
    /// `Vec2` stores world pixels as `Fx` (Q16.16 i32), which wraps on levels
    /// wider than 32768 px (LostLevels reaches x=146384). The tile grid, by
    /// contrast, uses the room's true `f32` `bounds`. Both `center` and the
    /// room origin wrap identically, so their difference is the small,
    /// wrap-free camera offset within the room; adding it back to the true
    /// origin recovers the same coordinate epoch as the tile grid.
    fn wrapped_center_to_level_px(center: Vec2, room: &releste_map::Room) -> (f32, f32) {
        let fx_to_px = |v: Fx| v.bits() as f32 / releste_math::Fx::ONE as f32;
        let origin = Vec2::from_f32s(room.bounds.x, room.bounds.y);
        (
            room.bounds.x + (fx_to_px(center.x) - fx_to_px(origin.x)),
            room.bounds.y + (fx_to_px(center.y) - fx_to_px(origin.y)),
        )
    }

    /// Build the service. With `gpu` as `None` (headless) no static batch is built.
    pub fn new(
        session: Session,
        host: Option<PluginHost>,
        watcher: Option<FileWatcher>,
        gpu: Option<&GpuRenderer>,
    ) -> Self {
        // Vanilla: `new Player(Session.RespawnPoint.Value, ...)` (references/Celeste.exe.cs.d/Celeste/Level.cs:1315),
        // Position = spawn anchor = hitbox bottom-center; our Player stores the hitbox
        // top-left -> top-left = anchor - (W/2, H) (hitbox 8x11, offset (-4,-11),
        // references/Celeste.exe.cs.d/Celeste/Player.cs:605).
        let player = Player::new_with_dashes(
            session.spawn - Vec2::from_f32s(PLAYER_W * 0.5, PLAYER_H),
            session.doc.style.max_dashes,
        );
        let spawn_room = session.spawn_room.clone();
        let current_room = spawn_room.clone();
        // The initial camera placement is already clamped per vanilla (see `update_camera`).
        let anchor = player.pos + Vec2::from_f32s(PLAYER_W * 0.5, PLAYER_H);
        // Captured before `session` is moved into the struct: the initial respawn anchor is the
        // load-time spawn point (`references/Celeste.exe.cs.d/Celeste/Level.cs:1303-1315`).
        let initial_spawn = session.spawn;

        let (session, static_draws, built_room, built_window) = match gpu {
            Some(gpu) => {
                let mut session = session;
                let idx = session
                    .doc
                    .rooms
                    .iter()
                    .position(|r| r.name == spawn_room)
                    .unwrap_or(0);
                // The initial camera center is already clamped to the spawn room
                // (`Self::vanilla_camera_center`); use it to seed the static
                // tile window instead of materialising the whole level.
                let center = Self::vanilla_camera_center(&session, anchor, &spawn_room);
                let center_px = Self::wrapped_center_to_level_px(center, &session.doc.rooms[idx]);
                let window = TileWindow::around_camera(center_px, 1.0, STATIC_VIEW_MARGIN);
                let draws = session.build_static(gpu, idx, window);
                let built = session.doc.rooms[idx].name.clone();
                (session, draws, built, Some(window))
            }
            None => (session, Vec::new(), spawn_room.clone(), None),
        };
        // Clamp the camera into the spawn room (vanilla: the camera is always inside the room bounds).
        let camera = Camera::at(Self::vanilla_camera_center(&session, anchor, &spawn_room));

        GameService {
            session,
            player,
            input: Input::default(),
            paused: false,
            camera,
            prev_camera: camera,
            host,
            watcher,
            audio: None,
            pending_dash_audio: None,
            static_draws,
            transition_statics: None,
            transition_animated_tiles: None,
            transition_previous_room: None,
            static_dirty: gpu.is_none(),
            built_room,
            built_window,
            current_room,
            transition: None,
            overflow_warned: false,
            reloads: 0,
            reported_room: spawn_room,
            skin: crate::skin::PlayerHairSkin::VANILLA,
            debug_open: false,
            shake: crate::shake::Shake::new(),
            particles: crate::particles::ParticleSystem::new(),
            smooth_motion: false,
            screen_shake: crate::settings::ScreenShake::Full,
            invincible: false,
            // The load assigns `Level.CameraOffset` from the room
            // (`references/Celeste.exe.cs.d/Celeste/Level.cs:437-439`); no trigger has fired yet.
            camera_offset: None,
            camera_offset_inside: Vec::new(),
            triggers_fired: Vec::new(),
            // `LoadLevel` assigns `Session.RespawnPoint` before the player is created
            // (`references/Celeste.exe.cs.d/Celeste/Level.cs:1303-1315`); the load-time spawn
            // point is exactly the anchor vanilla starts the session with.
            respawn_point: Some(initial_spawn),
            deaths: 0,
            deaths_in_current_level: 0,
        }
    }

    /// Swap in a new map, rebuilding the player, static batch and camera.
    ///
    /// Vanilla loads another area through `LevelLoader` + `LoadLevel`
    /// (references/Celeste.exe.cs.d/Celeste/LevelLoader.cs:26,299). The engine keeps the
    /// service alive so the plugin host, the map watcher and the audio survive the change
    /// (AGENTS.md 4.3); what is rebuilt is exactly the per-map state `GameService::new`
    /// derives from the session: the player at the new spawn, the static batch, the camera,
    /// the room and the trigger/transition bookkeeping.
    pub fn load_map(&mut self, session: Session, gpu: Option<&GpuRenderer>) {
        let player = Player::new_with_dashes(
            session.spawn - Vec2::from_f32s(PLAYER_W * 0.5, PLAYER_H),
            session.doc.style.max_dashes,
        );
        let spawn_room = session.spawn_room.clone();
        let current_room = spawn_room.clone();
        let anchor = player.pos + Vec2::from_f32s(PLAYER_W * 0.5, PLAYER_H);
        let initial_spawn = session.spawn;
        let (session, static_draws, built_room, built_window) = match gpu {
            Some(gpu) => {
                let idx = session
                    .doc
                    .rooms
                    .iter()
                    .position(|r| r.name == spawn_room)
                    .unwrap_or(0);
                let mut session = session;
                let center = Self::vanilla_camera_center(&session, anchor, &spawn_room);
                let center_px = Self::wrapped_center_to_level_px(center, &session.doc.rooms[idx]);
                let window = TileWindow::around_camera(center_px, 1.0, STATIC_VIEW_MARGIN);
                let draws = session.build_static(gpu, idx, window);
                let built = session.doc.rooms[idx].name.clone();
                (session, draws, built, Some(window))
            }
            None => (session, Vec::new(), spawn_room.clone(), None),
        };
        let camera = Camera::at(Self::vanilla_camera_center(&session, anchor, &spawn_room));

        self.session = session;
        self.player = player;
        self.static_draws = static_draws;
        self.static_dirty = gpu.is_none();
        self.built_room = built_room;
        self.built_window = built_window;
        self.current_room = current_room;
        self.reported_room = spawn_room;
        self.camera = camera;
        self.prev_camera = camera;
        self.transition = None;
        self.transition_statics = None;
        self.transition_animated_tiles = None;
        self.transition_previous_room = None;
        self.camera_offset = None;
        self.camera_offset_inside.clear();
        self.triggers_fired.clear();
        self.overflow_warned = false;
        self.pending_dash_audio = None;
        self.particles = crate::particles::ParticleSystem::new();
        self.respawn_point = Some(initial_spawn);
        self.deaths_in_current_level = 0;
    }

    /// Vanilla camera center: `Player.CameraTarget` is the camera **center** of `Position + (-160,-90)`
    /// clamped into `[Left+160, Right-160] x [Top+90, Bottom-90]`
    /// (equivalent to vanilla clamping the camera top-left into `[Left, Top, Right-320, Bottom-180]`
    /// and adding half a screen back, `references/Celeste.exe.cs.d/Celeste/Player.cs:857-860`).
    ///
    /// The clamp uses XNA `MathHelper.Clamp(v, min, max)` per-value semantics -- when max <
    /// min (room narrower/shorter than the view), XNA clamps up to `max` first and then up to
    /// `min`, so the value always lands on `min`.
    ///
    /// `anchor` is the player's **bottom-center** (vanilla Position semantics), `room_name`
    /// is the target room. The engine `Camera.position` is the viewport center.
    fn vanilla_camera_center(session: &Session, anchor: Vec2, room_name: &str) -> Vec2 {
        let Some(room) = session.doc.rooms.iter().find(|r| r.name == room_name) else {
            return anchor;
        };
        Self::camera_target_center(
            room,
            anchor,
            room.camera_offset_px(),
            None,
            (Fx::zero(), Fx::zero(), Fx::zero(), Fx::zero()),
        )
    }

    /// Vanilla `Player.CameraTarget` in engine camera-**center** space.
    ///
    /// `references/Celeste.exe.cs.d/Celeste/Player.cs:807-863`: `vector = new Vector2(X - 160f, Y - 90f)`
    /// (top-left space), plus `level.CameraOffset`, then the `CameraAnchorLerp` blend, then
    /// `MathHelper.Clamp(vector.X, Bounds.Left, Bounds.Right - 320)` /
    /// `MathHelper.Clamp(vector.Y, Bounds.Top, Bounds.Bottom - 180)` while `EnforceLevelBounds`.
    ///
    /// `anchor` is the player bottom-center (vanilla `Position`), `camera_offset` is
    /// `Level.CameraOffset` in px (`references/Celeste.exe.cs.d/Celeste/Level.cs:437-439`), and
    /// `camera_anchor` is the `CameraAnchorTrigger` result in **top-left** space.
    #[allow(clippy::too_many_arguments)]
    fn camera_target_center(
        room: &releste_map::Room,
        anchor: Vec2,
        camera_offset: Vec2,
        camera_anchor: Option<CameraAnchor>,
        player_box: (Fx, Fx, Fx, Fx),
    ) -> Vec2 {
        let (player_top, _player_bottom, player_left, player_right) = player_box;
        let half = Vec2::from_f32s(BASE_WIDTH * 0.5, BASE_HEIGHT * 0.5);
        // `references/Celeste.exe.cs.d/Celeste/Player.cs:812-816`.
        let mut target = anchor - half + camera_offset;
        if let Some(anchor_trigger) = camera_anchor {
            // `references/Celeste.exe.cs.d/Celeste/Player.cs:835-854`: blend per axis with
            // `MathHelper.Lerp(vector, CameraAnchor, CameraAnchorLerp)`, honouring the ignore flags.
            if anchor_trigger.lerp.x > Fx::zero() || anchor_trigger.lerp.y > Fx::zero() {
                let (lerp_x, lerp_y) = (anchor_trigger.lerp.x, anchor_trigger.lerp.y);
                let blend_x = |from: Fx, to: Fx| from + (to - from) * lerp_x;
                let blend_y = |from: Fx, to: Fx| from + (to - from) * lerp_y;
                if anchor_trigger.ignore_x && !anchor_trigger.ignore_y {
                    target.y = blend_y(target.y, anchor_trigger.target.y);
                } else if !anchor_trigger.ignore_x && anchor_trigger.ignore_y {
                    target.x = blend_x(target.x, anchor_trigger.target.x);
                } else {
                    target.x = blend_x(target.x, anchor_trigger.target.x);
                    target.y = blend_y(target.y, anchor_trigger.target.y);
                }
            }
        }
        let b = &room.bounds;
        // XNA `MathHelper.Clamp` clamps to `max` first, then to `min` (so `max < min` yields `min`).
        let clamp_axis = |v: Fx, lo: f32, size: f32, view: f32| -> Fx {
            v.min(Fx::from_f32(lo + size - view)).max(Fx::from_f32(lo))
        };
        // `references/Celeste.exe.cs.d/Celeste/Player.cs:855-863` clamps the *top-left* target into the room.
        let mut top_left = Vec2::new(
            clamp_axis(target.x, b.x, b.w, BASE_WIDTH),
            clamp_axis(target.y, b.y, b.h, BASE_HEIGHT),
        );
        // `references/Celeste.exe.cs.d/Celeste/Player.cs:893-899`: while the player overlaps a Killbox,
        // the camera may not follow above it (`result.Y = Min(result.Y, entity.Top - 180f)`),
        // so the pit stays out of frame until the player actually falls in. The clamp runs
        // after the room clamp, exactly like vanilla, so it can pull the target *above* the
        // room's own top edge.
        for (top, bottom, left, right) in Self::killbox_boxes(room) {
            if player_top < bottom && player_right > left && player_left < right {
                top_left.y = top_left.y.min(top - Fx::from_f32(BASE_HEIGHT));
            }
        }
        top_left + half
    }

    /// World-space `(top, bottom, left, right)` of every `Killbox` in the room.
    ///
    /// `references/Celeste.exe.cs.d/Celeste/Killbox.cs:12-14`: the entity sits at `data.Position + offset`
    /// and its collider is `new Hitbox(data.Width, 32f)`, so the box is `width` wide and
    /// 32px tall. The engine has no collision for it yet (there is no death state), but the
    /// camera rule is independent of that and is what keeps a bottomless pit out of frame.
    fn killbox_boxes(room: &releste_map::Room) -> Vec<(Fx, Fx, Fx, Fx)> {
        let origin = room.origin();
        room.entities
            .iter()
            .filter(|e| e.kind == "killbox")
            .map(|e| {
                let left = origin.x + Fx::from_f32(e.x);
                let top = origin.y + Fx::from_f32(e.y);
                let width = Fx::from_f32(e.width.unwrap_or(32) as f32);
                (top, top + Fx::from_int(32), left, left + width)
            })
            .collect()
    }

    /// The trigger's world-space hitbox `(left, top, right, bottom)`.
    ///
    /// `references/Celeste.exe.cs.d/Celeste/Trigger.cs:27-30`: the trigger sits at
    /// `data.Position + offset` (the room origin) and its collider is `new Hitbox(data.Width, data.Height)`,
    /// whose `Left`/`Top` are the collider position (`references/Celeste.exe.cs.d/Monocle/Hitbox.cs:31-46`).
    fn trigger_world_box(
        room: &releste_map::Room,
        trigger: &releste_map::TriggerData,
    ) -> (Fx, Fx, Fx, Fx) {
        let origin = room.origin();
        let left = origin.x + Fx::from_f32(trigger.x);
        let top = origin.y + Fx::from_f32(trigger.y);
        (
            left,
            top,
            left + Fx::from_f32(trigger.width),
            top + Fx::from_f32(trigger.height),
        )
    }

    /// Whether the player's current hitbox overlaps the trigger (`player.CollideCheck(entity)`,
    /// `references/Celeste.exe.cs.d/Celeste/Level.cs:1661-1667`).
    fn player_in_trigger(
        player_pos: Vec2,
        room: &releste_map::Room,
        trigger: &releste_map::TriggerData,
    ) -> bool {
        let (left, top, right, bottom) = Self::trigger_world_box(room, trigger);
        let p_left = player_pos.x;
        let p_top = player_pos.y;
        let p_right = p_left + Fx::from_int(PLAYER_W_PX);
        let p_bottom = p_top + Fx::from_int(PLAYER_H_PX);
        // Strict AABB overlap (`references/Celeste.exe.cs.d/Monocle/Hitbox.cs:82-89`).
        p_left < right && p_right > left && p_top < bottom && p_bottom > top
    }

    /// The spawn point of `room` closest to `from`, or the room origin when the room declares
    /// no `<player>` entity.
    ///
    /// Vanilla `Level.GetSpawnPoint` -> `Session.GetSpawnPoint` ->
    /// `LevelData.Spawns.ClosestTo` (`references/Celeste.exe.cs.d/Celeste/Level.cs:1650-1653`,
    /// `references/Celeste.exe.cs.d/Celeste/Session.cs:256-259`). `Spawns` is every `<player>`
    /// child of the room as world coordinates
    /// (`references/Celeste.exe.cs.d/Celeste/LevelData.cs:230`) and `ClosestTo` keeps the first
    /// winner of a strict `<` distance-squared scan
    /// (`references/Celeste.exe.cs.d/Monocle/Calc.cs:430-444` `public static Vector2 ClosestTo(this List<Vector2> list, Vector2 to)`), which is what
    /// `session::room_spawn` implements.
    fn closest_spawn(room: &releste_map::Room, from: Vec2) -> Vec2 {
        crate::session::room_spawn(room, from).unwrap_or_else(|| {
            warn!(
                room = %room.name,
                "room has no spawn points; falling back to its origin"
            );
            room.origin()
        })
    }

    /// A numeric trigger property (`EntityData.Float`, `references/Celeste.exe.cs.d/Celeste/EntityData.cs:60-78`).
    fn trigger_f32(trigger: &releste_map::TriggerData, key: &str, default: f32) -> f32 {
        trigger
            .properties
            .get(key)
            .and_then(|value| value.parse::<f32>().ok())
            .unwrap_or(default)
    }

    /// A boolean trigger property (`EntityData.Bool`, `references/Celeste.exe.cs.d/Celeste/EntityData.cs:40-58`).
    fn trigger_bool(trigger: &releste_map::TriggerData, key: &str) -> bool {
        trigger
            .properties
            .get(key)
            .and_then(|value| value.parse::<bool>().ok())
            .unwrap_or(false)
    }

    /// Vanilla `Trigger.GetPositionLerp` (`references/Celeste.exe.cs.d/Celeste/Trigger.cs:46-58`
    /// `PositionModes.LeftToRight => Calc.ClampedMap(player.CenterX, Left, Right)`).
    ///
    /// `positionMode` is parsed case-insensitively and defaults to `NoEffect` (1.0)
    /// (`references/Celeste.exe.cs.d/Celeste/CameraTargetTrigger.cs:26`).
    fn trigger_position_lerp(
        trigger: &releste_map::TriggerData,
        room: &releste_map::Room,
        player_center: Vec2,
    ) -> f32 {
        Self::trigger_position_lerp_named(trigger, room, player_center, "positionMode")
    }

    /// `GetPositionLerp` for one named mode property.
    ///
    /// `CameraTargetTrigger` reads `positionMode`; `CameraAdvanceTargetTrigger` reads
    /// `positionModeX` and `positionModeY` separately
    /// (`references/Celeste.exe.cs.d/Celeste/CameraAdvanceTargetTrigger.cs:20-22`).
    fn trigger_position_lerp_named(
        trigger: &releste_map::TriggerData,
        room: &releste_map::Room,
        player_center: Vec2,
        property: &str,
    ) -> f32 {
        let mode = trigger
            .properties
            .get(property)
            .map(|value| value.to_ascii_lowercase())
            .unwrap_or_default();
        let (left, top, right, bottom) = Self::trigger_world_box(room, trigger);
        let clamped_map = |value: Fx, min: Fx, max: Fx| -> f32 {
            if max == min {
                return 0.0;
            }
            let t = (value - min).to_f32() / (max - min).to_f32();
            t.clamp(0.0, 1.0)
        };
        let center_x = (left + right) * Fx::from_ratio(1, 2);
        let center_y = (top + bottom) * Fx::from_ratio(1, 2);
        match mode.as_str() {
            "lefttoright" => clamped_map(player_center.x, left, right),
            "righttoleft" => clamped_map(player_center.x, right, left),
            "toptobottom" => clamped_map(player_center.y, top, bottom),
            "bottomtotop" => clamped_map(player_center.y, bottom, top),
            "horizontalcenter" => clamped_map(player_center.x, left, center_x).min(clamped_map(
                player_center.x,
                right,
                center_x,
            )),
            "verticalcenter" => clamped_map(player_center.y, top, center_y).min(clamped_map(
                player_center.y,
                bottom,
                center_y,
            )),
            _ => 1.0,
        }
    }

    /// The `CameraTargetTrigger` effect at a player position, if any.
    ///
    /// `references/Celeste.exe.cs.d/Celeste/CameraTargetTrigger.cs:24-40`:
    /// `Target = Nodes[0] + offset - (320, 180) * 0.5`,
    /// `CameraAnchorLerp = Clamp(LerpStrength * GetPositionLerp(...), 0, 1)`,
    /// `CameraAnchorIgnoreX = YOnly`, `CameraAnchorIgnoreY = XOnly`.
    ///
    /// Vanilla applies it once per colliding trigger, so the **last** one in tracker order wins.
    /// A `deleteFlag` guard has no flag system yet: such a trigger is skipped with a warning
    /// (declared deviation, `references/Celeste.exe.cs.d/Celeste/Level.cs:1215-1222` only creates the
    /// trigger while the flag is unset, so the flag-off case is "not created").
    fn camera_anchor_at(
        session: &Session,
        room: &releste_map::Room,
        player_pos: Vec2,
    ) -> Option<CameraAnchor> {
        let mut found = None;
        for (index, trigger) in room.triggers.iter().enumerate() {
            // Two trigger kinds write the same anchor fields on the player:
            // `CameraTargetTrigger` (CameraTargetTrigger.cs:24-38) and
            // `CameraAdvanceTargetTrigger` (CameraAdvanceTargetTrigger.cs:10-35), which
            // differs only in using per-axis lerp strengths and position modes.
            let is_target = trigger.kind.eq_ignore_ascii_case("cameraTargetTrigger");
            let is_advance = trigger
                .kind
                .eq_ignore_ascii_case("cameraAdvanceTargetTrigger");
            if !is_target && !is_advance {
                continue;
            }
            if !Self::player_in_trigger(player_pos, room, trigger) {
                continue;
            }
            if trigger
                .properties
                .get("deleteFlag")
                .is_some_and(|flag| !flag.is_empty())
            {
                if session.warn_once(&format!("camera-target-flag:{}:{}", room.name, index)) {
                    warn!(
                        room = %room.name,
                        flag = %trigger.properties.get("deleteFlag").map(String::as_str).unwrap_or(""),
                        "cameraTargetTrigger has a deleteFlag; flags are not modelled, skipping it"
                    );
                }
                continue;
            }
            let Some(&(nx, ny)) = trigger.nodes.first() else {
                if session.warn_once(&format!("camera-target-node:{}:{}", room.name, index)) {
                    warn!(
                        room = %room.name,
                        "cameraTargetTrigger has no node; vanilla would fail on Nodes[0], skipping it"
                    );
                }
                continue;
            };
            let origin = room.origin();
            let half = Vec2::from_f32s(BASE_WIDTH * 0.5, BASE_HEIGHT * 0.5);
            let target = Vec2::from_f32s(origin.x.to_f32() + nx, origin.y.to_f32() + ny) - half;
            let player_center = player_pos + Vec2::from_f32s(PLAYER_W * 0.5, PLAYER_H * 0.5);
            let lerp = if is_advance {
                // `CameraAdvanceTargetTrigger.OnStay` (CameraAdvanceTargetTrigger.cs:29-34):
                // separate `lerpStrengthX` / `lerpStrengthY`, each scaled by its own
                // `positionModeX` / `positionModeY`, then clamped to 0..1 per axis.
                let sx = Self::trigger_f32(trigger, "lerpStrengthX", 0.0)
                    * Self::trigger_position_lerp_named(
                        trigger,
                        room,
                        player_center,
                        "positionModeX",
                    );
                let sy = Self::trigger_f32(trigger, "lerpStrengthY", 0.0)
                    * Self::trigger_position_lerp_named(
                        trigger,
                        room,
                        player_center,
                        "positionModeY",
                    );
                Vec2::from_f32s(sx.clamp(0.0, 1.0), sy.clamp(0.0, 1.0))
            } else {
                let strength = Self::trigger_f32(trigger, "lerpStrength", 0.0)
                    * Self::trigger_position_lerp(trigger, room, player_center);
                let uniform = Fx::from_f32(strength.clamp(0.0, 1.0));
                Vec2::new(uniform, uniform)
            };
            found = Some(CameraAnchor {
                target,
                lerp,
                ignore_x: Self::trigger_bool(trigger, "yOnly"),
                ignore_y: Self::trigger_bool(trigger, "xOnly"),
            });
        }
        found
    }
    /// Register a death that started this tick. `Player::take_death_start` is cleared
    /// on read, so the guarded `Die` counts once per death (vanilla `session.Deaths++`
    /// and `session.DeathsInCurrentLevel++` inside `Player.Die`).
    fn register_deaths(&mut self) {
        if self.player.take_death_start() {
            self.deaths += 1;
            self.deaths_in_current_level += 1;
            info!(
                deaths = self.deaths,
                deaths_in_level = self.deaths_in_current_level,
                "player died"
            );
        }
    }

    /// Fire the trigger entities the player has walked into.
    ///
    /// Vanilla creates one entity per `LevelData.Triggers` entry and relies on the scene's
    /// `OnEnter` / `OnStay` / `OnLeave` bookkeeping (`references/Celeste.exe.cs.d/Celeste/Level.cs:1184-1260`).
    /// The engine has no generic entity callbacks, so the overlap test runs here and a
    /// trigger fires once per room visit; leaving and re-entering the room arms it again.
    ///
    /// Kinds the engine cannot honour are reported once per kind instead of being skipped
    /// silently (AGENTS.md 5.1).
    fn update_triggers(&mut self) {
        let Some(room) = self
            .session
            .doc
            .rooms
            .iter()
            .find(|r| r.name == self.current_room)
        else {
            return;
        };
        let pos = self.player.pos;
        let origin = room.origin();
        for (index, trigger) in room.triggers.iter().enumerate() {
            if !Self::player_in_trigger(pos, room, trigger) {
                continue;
            }
            let Some(kind) = crate::triggers::TriggerKind::parse(&trigger.kind) else {
                if self
                    .session
                    .warn_once(&format!("trigger-kind:{}", trigger.kind))
                {
                    warn!(
                        room = %room.name,
                        kind = %trigger.kind,
                        "trigger kind is not implemented; its data is inert"
                    );
                }
                continue;
            };
            if self.triggers_fired.contains(&index) {
                continue;
            }
            // `respawnTargetTrigger` is a plain `Entity` with no `OnEnter`
            // (`references/Celeste.exe.cs.d/Celeste/RespawnTargetTrigger.cs:1-18`); it only
            // matters when a transition ends, so it never fires on overlap.
            if kind == crate::triggers::TriggerKind::RespawnTarget {
                continue;
            }
            self.triggers_fired.push(index);
            let target_of = |t: &releste_map::TriggerData| {
                t.nodes.first().map(|&(nx, ny)| {
                    Vec2::from_f32s(origin.x.to_f32() + nx, origin.y.to_f32() + ny)
                })
            };
            let Some(event) = crate::triggers::event_for(kind, trigger, target_of) else {
                continue;
            };
            match event {
                crate::triggers::TriggerEvent::RespawnPoint { target } => {
                    // `ChangeRespawnTrigger.Added` snaps `Target` to the nearest spawn
                    // (`Target = SceneAs<Level>().GetSpawnPoint(Target)`,
                    // `references/Celeste.exe.cs.d/Celeste/ChangeRespawnTrigger.cs:22-27`, which
                    // resolves through `Level.GetSpawnPoint`,
                    // `references/Celeste.exe.cs.d/Celeste/Level.cs:1650-1653`) and `OnEnter`
                    // only moves the point when the target differs from the current one
                    // (`references/Celeste.exe.cs.d/Celeste/ChangeRespawnTrigger.cs:30-44`).
                    // If a death is already running, the queued anchor is updated too, so
                    // the dead body eases in to the point the player just touched.
                    let target = Self::closest_spawn(room, target);
                    self.respawn_point = Some(target);
                    self.player.begin_respawn(target);
                    info!(room = %room.name, x = target.x.to_f32(), y = target.y.to_f32(), "respawn point moved");
                }
                crate::triggers::TriggerEvent::Event { name, on_spawn } => {
                    info!(room = %room.name, event = %name, on_spawn, "trigger fired");
                }
                crate::triggers::TriggerEvent::Music { track, alt } => {
                    info!(room = %room.name, track = %track, alt, "music trigger fired");
                }
                crate::triggers::TriggerEvent::Wind { pattern } => {
                    info!(room = %room.name, pattern = %pattern, "wind trigger fired");
                }
            }
        }
    }
    /// The `CameraOffsetTrigger` value at a player position, if any.
    ///
    /// `references/Celeste.exe.cs.d/Celeste/CameraOffsetTrigger.cs:12-20`:
    /// `CameraOffset = (cameraX, cameraY) * (48, 32)`; `OnEnter` assigns it to `Level.CameraOffset`.
    /// The **last** colliding trigger wins, matching the per-trigger `OnEnter` order.
    fn camera_offset_at(room: &releste_map::Room, player_pos: Vec2) -> Option<Vec2> {
        let mut found = None;
        for trigger in &room.triggers {
            if !trigger.kind.eq_ignore_ascii_case("cameraOffsetTrigger") {
                continue;
            }
            if !Self::player_in_trigger(player_pos, room, trigger) {
                continue;
            }
            found = Some(Vec2::from_f32s(
                Self::trigger_f32(trigger, "cameraX", 0.0) * CAMERA_OFFSET_X_INTERVAL,
                Self::trigger_f32(trigger, "cameraY", 0.0) * CAMERA_OFFSET_Y_INTERVAL,
            ));
        }
        found
    }

    /// Total hot reloads.
    pub fn reloads(&self) -> u64 {
        self.reloads
    }

    /// How many sprites are drawn in the static batch.
    pub fn static_draw_count(&self) -> usize {
        self.static_draws.len()
    }

    /// Current room name.
    pub fn room_name(&self) -> &str {
        &self.current_room
    }

    /// Whether a room transition is running.
    ///
    /// Vanilla's `CanPause` refuses to open the pause menu mid-transition
    /// (`references/Celeste.exe.cs.d/Celeste/Level.cs:239-252` `&& !Transitioning && Wipe == null`).
    pub fn transition_active(&self) -> bool {
        self.transition.is_some()
    }

    /// Bounce the player, for the console's `bounce` command
    /// (`references/Celeste.exe.cs.d/Celeste/Commands.cs:62-67`).
    pub fn bounce_player(&mut self) {
        let from_y = self.player.pos.y + releste_math::Fx::from_int(crate::player::PLAYER_H_PX);
        self.player.bounce(from_y);
    }

    /// Play a UI sound effect (the pause menu's clicks).
    pub fn play_ui_sfx(&mut self, event: &str) {
        if let Some(audio) = self.audio.as_mut() {
            let request = releste_audio::AudioRequest::play_sfx(
                event,
                1.0,
                releste_audio::SoundPriority::Normal,
            );
            if let Err(error) = audio.request(request) {
                warn!(%error, "failed to play the UI sound");
            }
        }
    }
    /// Number of loaded plugins.
    pub fn plugin_count(&self) -> usize {
        self.host.as_ref().map(|h| h.loaded().count()).unwrap_or(0)
    }

    /// Render step: (re)build the static batch, fill `batch`, sort.
    ///
    /// `alpha` in [0, 1] is the interpolation progress from the previous tick to this one; the player position is
    /// linearly interpolated `prev_pos` -> `pos` from it, avoiding 60Hz simulation jitter on a 144Hz screen.
    pub fn render(
        &mut self,
        gpu: &mut GpuRenderer,
        alpha: f32,
        batch: &mut SpriteBatch,
        console: &crate::console::Console,
        menu: Option<&dyn crate::ui::MenuSurface>,
        font: Option<&crate::ui::vanilla_font::VanillaFont>,
    ) {
        // The clear color comes from the map style (`<Style color=...>` -> `MapStyle::background_color`).
        gpu.set_clear_color(self.session.clear_color());

        // Rebuild the static batch on hot reload, on room change, or when the
        // interpolated camera leaves the window the batch was built for.
        // Vanilla clips its level-wide tile grids to the camera each frame
        // (references/Celeste.exe.cs.d/Monocle/TileGrid.cs:140-171), so a
        // bounded, camera-following batch is the equivalent here; rebuilding
        // only when the camera crosses a whole window keeps it off the hot path.
        let room_name = self.current_room.clone();
        let room_idx = self
            .session
            .doc
            .rooms
            .iter()
            .position(|r| r.name == room_name)
            .unwrap_or(0);
        let view = self.camera_tile_window(alpha);
        let needs_rebuild = self.static_dirty
            || self.built_room != room_name
            || self
                .built_window
                .is_none_or(|built| !built.contains_window(view));
        if needs_rebuild {
            self.static_draws = self.session.build_static(gpu, room_idx, view);
            self.built_room = room_name;
            self.built_window = Some(view);
            self.static_dirty = false;
        }

        batch.begin();
        if let Some(prev) = &self.transition_statics {
            for draw in prev {
                if batch.push(*draw).is_err() {
                    if !self.overflow_warned {
                        self.overflow_warned = true;
                        warn!(
                            capacity = gpu.vertex_capacity(),
                            "sprite batch full during transition; previous-room draws dropped"
                        );
                    }
                    break;
                }
            }
        }
        if let Some(previous) = &mut self.transition_animated_tiles {
            for draw in previous.draws() {
                if batch.push(*draw).is_err() && !self.overflow_warned {
                    self.overflow_warned = true;
                    warn!("sprite batch full; previous-room animated tile draw dropped");
                }
            }
        }
        for draw in &self.static_draws {
            if batch.push(*draw).is_err() {
                if !self.overflow_warned {
                    self.overflow_warned = true;
                    warn!(
                        capacity = gpu.vertex_capacity(),
                        "sprite batch full; remaining draws are dropped"
                    );
                }
                break;
            }
        }
        for draw in self.session.animated_tiles.draws() {
            if batch.push(*draw).is_err() && !self.overflow_warned {
                self.overflow_warned = true;
                warn!("sprite batch full; animated tile draw dropped");
            }
        }
        let pixel = self.session.pixel_quad(gpu);
        self.push_backdrop_draws(batch, alpha, pixel, &|id| gpu.texture_size(id));
        self.push_dynamic_room_draws(batch, room_idx, alpha, &|id| gpu.texture_size(id));
        for draw in self.player_draws(gpu, alpha) {
            if batch.push(draw).is_err() && !self.overflow_warned {
                self.overflow_warned = true;
                warn!("sprite batch full; player draw dropped");
            }
        }
        // Dust goes to `Level.Particles`, **not** `ParticlesFG`
        // (`references/Celeste.exe.cs.d/Celeste/Dust.cs:21` emits into `level.Particles`), and that system has
        // `Depth = -8000` (`references/Celeste.exe.cs.d/Celeste/LevelLoader.cs:80`). Larger depth draws
        // first (`references/Celeste.exe.cs.d/Monocle/EntityList.cs:26`), so the dust lands **after** the
        // player (0) and **before** the solid tiles (-10000): dust is drawn over Madeline but
        // the walls still cover it. Using `Effects` (`ParticlesFG`, -50000) would put the
        // dust in front of the terrain, which vanilla never does.
        let mut dust = Vec::new();
        self.particles.push_draws(
            &mut dust,
            &self.session,
            gpu,
            releste_render::Layer::Particles.value(),
            self.smooth_motion,
        );
        for draw in dust {
            if batch.push(draw).is_err() && !self.overflow_warned {
                self.overflow_warned = true;
                warn!("sprite batch full; particle draw dropped");
            }
        }
        // The debug overlay sits at `Layer::Ui`, above every game layer, and is rebuilt
        // from the interpolated camera each frame so the readout tracks the drawn frame.
        if self.debug_open || console.is_open() || menu.is_some() {
            let camera = Camera::at(self.camera_pos(alpha));
            let mut overlay = Vec::new();
            crate::overlay::push_overlay(
                &mut overlay,
                self,
                gpu,
                &camera,
                alpha,
                console,
                menu,
                font,
            );
            for draw in overlay {
                if batch.push(draw).is_err() && !self.overflow_warned {
                    self.overflow_warned = true;
                    warn!("sprite batch full; debug overlay draw dropped");
                }
            }
        }
        batch.sort();
    }

    /// This frame's player draws (hair + body, position interpolated by alpha).
    fn player_draws(&self, gpu: &GpuRenderer, alpha: f32) -> Vec<SpriteDraw> {
        let a = Fx::from_f32(alpha.clamp(0.0, 1.0));
        let mut pos = self.player.prev_pos + (self.player.pos - self.player.prev_pos) * a;
        // Vanilla snaps the sprite to whole pixels once per frame and draws everything
        // from there: `Vector2 renderPosition = Sprite.RenderPosition;
        // Sprite.RenderPosition = Sprite.RenderPosition.Floor();` (Player.Render,
        // references/Celeste.exe.cs.d/Celeste/Player.cs:1366-1367, restored after the hair passes `base.Render()`).
        // `[render] smooth_motion = true` keeps the interpolated subpixel position instead.
        if !self.smooth_motion {
            pos = pos.floor();
        }
        // While the death effect is active, `PlayerDeadBody.Render` calls
        // `deathEffect.Render()` instead of drawing the body or hair
        // (references/Celeste.exe.cs.d/Celeste/PlayerDeadBody.cs:140-153 `deathEffect.Render();`).
        // The effect is added at the end of the bounce, offset by `Center - Position`
        // (references/Celeste.exe.cs.d/Celeste/PlayerDeadBody.cs:97 `Position += Vector2.UnitY * -5f;`,
        // references/Celeste.exe.cs.d/Celeste/PlayerDeadBody.cs:102 `new DeathEffect(initialHairColor, Center - Position);`),
        // so the centre follows the body's bounce offset and the -5f lift.
        if self.player.is_dying() {
            // `DeathEffect.Update`: `Percent = Calc.Approach(Percent, 1f, Engine.DeltaTime / Duration);`
            // (references/Celeste.exe.cs.d/Celeste/DeathEffect.cs:29-45 `Percent = Calc.Approach`).
            let ease = (Fx::from_f32(self.player.death_timer()) / crate::death_effect::DURATION)
                .clamp(Fx::zero(), Fx::one());
            let centre = pos + Vec2::new(Fx::zero(), Fx::from_int(-5));
            let mut out = Vec::with_capacity(40);
            crate::death_effect::push_draws(
                &mut out,
                &self.session,
                gpu,
                centre,
                self.player.hair_color(),
                ease,
                releste_render::Layer::Player.value(),
            );
            return out;
        }
        // While dying or respawning the player is drawn as the dead body: vanilla
        // removes the player from the scene and draws `PlayerDeadBody` carrying the
        // same sprite. Here the hitbox stays put and the death/respawn ease offset and
        // scale are applied as a presentation-only stand-in (see
        // [`Player::render_offset`] / [`Player::render_scale`]).
        if self.player.is_dead() {
            pos += self.player.render_offset();
        }
        self.session.player_draws(
            &|id| gpu.texture_size(id),
            pos,
            self.player.facing < 0,
            if self.player.is_dead() {
                self.player.render_scale()
            } else {
                self.player.sprite_scale()
            },
            self.player.hair_color(),
            self.player
                .anim_frame_texture(&self.session.anims)
                .as_deref(),
            self.player.anim_frame_hair(&self.session.anims),
            self.player.hair_nodes(),
            // The chain was simulated from `player.pos` this tick, while the body is drawn
            // at the interpolated `pos`; shift the nodes by the gap so the hair stays
            // attached when moving fast.
            pos - self.player.pos,
            self.skin.clone(),
            self.player.tired_flashing(),
        )
    }

    /// Submit backdrop draws using the render camera for wrapping but the unshaken
    /// simulation camera for Snow.Update's FadeX sample.
    fn push_backdrop_draws(
        &mut self,
        batch: &mut SpriteBatch,
        alpha: f32,
        pixel: Option<(u32, SpriteUv)>,
        tex_size: &dyn Fn(u32) -> Option<(u32, u32)>,
    ) {
        // Vanilla Camera.Position and Parallax.Render use the viewport top-left
        // (references/Celeste.exe.cs.d/Celeste/Parallax.cs:42-45); this camera stores its center.
        let half_viewport = Vec2::from_f32s(BASE_WIDTH * 0.5, BASE_HEIGHT * 0.5);
        let render_camera = self.camera_pos(alpha) - half_viewport;
        let simulation_camera = self.unshaken_camera_pos(alpha) - half_viewport;
        // Snow.Update runs before Level.BeforeRender applies ShakeVector:
        // linearFade = FadeX.Value((scene as Level).Camera.X + 160f);
        // (references/Celeste.exe.cs.d/Celeste/Snow.cs:64-71). The shaken position exists
        // only from BeforeRender through AfterRender
        // (references/Celeste.exe.cs.d/Celeste/Level.cs:2010-2014,2112-2115).
        for draw in self.session.backdrop_draws_headless(
            render_camera,
            simulation_camera.x.to_f32(),
            pixel,
            tex_size,
        ) {
            if batch.push(draw).is_err() && !self.overflow_warned {
                self.overflow_warned = true;
                warn!("sprite batch full; backdrop draw dropped");
            }
        }
    }

    /// Submit both rooms' dynamic decals during a transition, old room before new room.
    fn push_dynamic_room_draws(
        &mut self,
        batch: &mut SpriteBatch,
        room_idx: usize,
        alpha: f32,
        tex_size: &dyn Fn(u32) -> Option<(u32, u32)>,
    ) {
        // LoadLevel adds the new room while the old room's entities remain alive;
        // UnloadEntities removes that old set only after the camera pan
        // (references/Celeste.exe.cs.d/Celeste/Level.cs:1495-1509,1617-1618).
        let previous_dynamic_room = self.transition_previous_room.as_deref().and_then(|name| {
            self.session
                .doc
                .rooms
                .iter()
                .position(|room| room.name == name)
        });
        for dynamic_room in previous_dynamic_room
            .into_iter()
            .chain(std::iter::once(room_idx))
        {
            // Banner slices sway per frame (Decal.Banner,
            // references/Celeste.exe.cs.d/Celeste/Decal.cs:12-68).
            for draw in self
                .session
                .grass_draws_interpolated(tex_size, dynamic_room, alpha)
            {
                if batch.push(draw).is_err() && !self.overflow_warned {
                    self.overflow_warned = true;
                    warn!("sprite batch full; grass banner draw dropped");
                }
            }
            // Each animated decal owns its independent frame clock
            // (references/Celeste.exe.cs.d/Celeste/Decal.cs:130,140,505-510).
            for draw in
                self.session
                    .animated_decal_draws_interpolated(tex_size, dynamic_room, alpha)
            {
                if batch.push(draw).is_err() && !self.overflow_warned {
                    self.overflow_warned = true;
                    warn!("sprite batch full; animated decal draw dropped");
                }
            }
        }
    }

    /// Interpolated, unshaken simulation camera position (viewport center).
    fn unshaken_camera_pos(&self, alpha: f32) -> Vec2 {
        let a = Fx::from_f32(alpha.clamp(0.0, 1.0));
        self.prev_camera.position + (self.camera.position - self.prev_camera.position) * a
    }

    /// Interpolated render camera position (viewport center), including screen shake.
    fn camera_pos(&self, alpha: f32) -> Vec2 {
        let base = self.unshaken_camera_pos(alpha);
        // The screen shake is a render-only offset: vanilla adds `ShakeVector` to
        // `Camera.Position` in `BeforeRender` and floors it, then restores the position in
        // `AfterRender` (references/Celeste.exe.cs.d/Celeste/Level.cs:2010-2014,2112-2115). Flooring matters
        // because the offset is an integer pixel count and the parallax layers floor the
        // camera again themselves (`Parallax.Render`, references/Celeste.exe.cs.d/Celeste/Parallax.cs:42-115).
        (base + self.shake.offset()).floor()
    }

    /// Interpolated camera (for rendering).
    pub fn render_camera(&self, alpha: f32) -> Camera {
        Camera::at(self.camera_pos(alpha))
    }

    /// The level-grid window the interpolated camera can see this frame.
    ///
    /// `Camera::position` is the viewport **centre** in `Fx` world pixels and
    /// large levels exceed the `Fx` integer range, so the bits are converted
    /// with 64-bit math at this render boundary (AGENTS.md 5.1).
    fn camera_tile_window(&self, alpha: f32) -> TileWindow {
        let center = self.unshaken_camera_pos(alpha);
        let zoom = self.camera.zoom.bits() as f32 / releste_math::Fx::ONE as f32;
        let room_index = self
            .session
            .doc
            .rooms
            .iter()
            .position(|r| r.name == self.current_room)
            .unwrap_or(0);
        let center_px =
            Self::wrapped_center_to_level_px(center, &self.session.doc.rooms[room_index]);
        TileWindow::around_camera(center_px, zoom, STATIC_VIEW_MARGIN)
    }

    /// This frame's lighting: the area's darkness plus the current room's lights.
    ///
    /// Rebuilt every frame like the backdrop and grass draws, because hot reload can change
    /// both the room and the entities in it. Vanilla collects lights per frame in
    /// `LightingRenderer.BeforeRender` (`references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:115-178`).
    pub fn render_lighting(&self, alpha: f32) -> releste_render::lighting::Lighting {
        let darkness = self.session.darkness_alpha();
        let room_index = self
            .session
            .doc
            .rooms
            .iter()
            .position(|r| r.name == self.current_room)
            .unwrap_or(0);
        // Vanilla only scans the solid tiles around each light
        // (references/Celeste.exe.cs.d/Celeste/LightingRenderer.cs:331-394).
        // Uploading the whole level grid would be hundreds of MB on a large
        // map, so clip it to the camera (plus room bounds during a pan).
        let mut view = self.camera_tile_window(0.5);
        for room in &self.session.doc.rooms {
            let x0 = (room.bounds.x / crate::sprites::TILE_PX as f32).round() as i32;
            let y0 = (room.bounds.y / crate::sprites::TILE_PX as f32).round() as i32;
            let room_win = TileWindow::new(
                x0,
                y0,
                x0 + (room.bounds.w / crate::sprites::TILE_PX as f32).round() as i32,
                y0 + (room.bounds.h / crate::sprites::TILE_PX as f32).round() as i32,
            );
            if self.current_room == room.name
                || self.transition_previous_room.as_deref() == Some(room.name.as_str())
            {
                view = view.union(room_win);
            }
        }
        let mut lights = self.session.lights_in_room(room_index);
        lights.push(self.player_light(alpha));
        releste_render::lighting::Lighting {
            alpha: darkness,
            lights,
            blooms: self.session.blooms_in_room(room_index),
            // The tile grid stands in for vanilla's `LightOcclude` pass; see
            // `Session::occluders`.
            occluders: self.session.occluders(view),
        }
    }

    /// The player's `VertexLight`, which follows the interpolated player and its ducking
    /// state: `new VertexLight(normalLightOffset, Color.White, 1f, 32, 64)` with
    /// `normalLightOffset = (0, -8)` and `duckingLightOffset = (0, -3)`
    /// (`references/Celeste.exe.cs.d/Celeste/Player.cs:617-619,1178,1780-1786`).
    fn player_light(&self, alpha: f32) -> releste_render::LightSource {
        let a = Fx::from_f32(alpha.clamp(0.0, 1.0));
        let mut pos = self.player.prev_pos + (self.player.pos - self.player.prev_pos) * a;
        if !self.smooth_motion {
            pos = pos.floor();
        }
        if self.player.is_dead() {
            pos += self.player.render_offset();
        }
        let dy = if self.player.ducking { -3.0 } else { -8.0 };
        releste_render::LightSource {
            center: pos + Vec2::from_f32s(0.0, dy),
            start_radius: 32.0,
            end_radius: 64.0,
            color: [1.0, 1.0, 1.0],
        }
        .clamped()
    }

    /// Poll for `.map` changes; on success swap the document and rebuild the static batch.
    ///
    /// Player position/velocity/facing are **not reset** (AGENTS.md 4.3).
    fn poll_reload(&mut self) {
        let Some(watcher) = self.watcher.as_mut() else {
            return;
        };
        let Some(path) = watcher.poll() else {
            return;
        };

        let started = Instant::now();
        let doc = match releste_map::load_map(&path) {
            Ok(doc) => doc,
            Err(e) => {
                warn!(path = %path.display(), error = %e, "reload failed; keeping the current map");
                return;
            }
        };

        let patches = releste_map::diff(&self.session.doc, &doc);
        if patches.is_empty() {
            debug!(path = %path.display(), "reload produced no changes");
            return;
        }
        if self.session.doc.style.max_dashes != doc.style.max_dashes {
            // The area inventory changed (e.g. a prologue map gaining a dash).
            // Position/velocity are untouched; only the capacity and meter are refreshed.
            self.player.set_max_dashes(doc.style.max_dashes);
        }
        let current_triggers_changed = patches.iter().any(|patch| {
            matches!(
                patch,
                releste_map::Patch::UpdateTriggers { room, .. } if *room == self.current_room
            )
        });

        self.session.doc = doc;
        if current_triggers_changed {
            // TriggerData has no stable IDs, so the diff replaces the room's whole
            // list. Drop indices into the old list and re-evaluate OnEnter against
            // the new boxes on the next ordinary tick; player and camera position
            // remain untouched (AGENTS.md 4.3).
            self.camera_offset = None;
            self.camera_offset_inside.clear();
            self.triggers_fired.clear();
        }
        self.static_dirty = true;
        self.reloads += 1;
        info!(
            path = %path.display(),
            patches = patches.len(),
            ms = started.elapsed().as_millis() as u64,
            "map reloaded"
        );

        // `room_at` takes the hitbox top-left (it derives the center internally); here the same
        // center is used for the contains check, ensuring the "fall back + warn" decision uses the same point.
        let room = self.session.room_at(self.player.pos);
        let centre = self.player.pos + Vec2::from_f32s(PLAYER_W * 0.5, PLAYER_H * 0.5);
        if !room.bounds.to_rect().contains(centre) {
            warn!(
                room = %room.name,
                "the player is outside every room after the reload; it was left untouched (AGENTS.md 4.3)"
            );
        }
    }

    /// Emit SFX from committed state changes rather than raw button presses.
    fn emit_player_audio(&mut self, before: PlayerAudioSnapshot) {
        let after = PlayerAudioSnapshot {
            on_ground: self.player.on_ground,
            vertical_speed: self.player.vel.y,
            dashes: self.player.dashes,
        };

        if before.dashes > after.dashes {
            // Vanilla stores wasDashB before spending the dash
            // (references/Celeste.exe.cs.d/Celeste/Player.cs:4193-4210).
            self.pending_dash_audio = Some(before.dashes > 1);
        } else if let Some(pink) = self.pending_dash_audio.take() {
            // DashDir is chosen after the 3-tick startup freeze. Its X/Y signs,
            // not the input or facing, select the vanilla directional event
            // (references/Celeste.exe.cs.d/Celeste/Player.cs:4235-4263).
            let right = self.player.vel.x > Fx::zero() && self.player.vel.y >= Fx::zero();
            self.play_sfx(if pink && right {
                "event:/char/madeline/dash_pink_right"
            } else if pink {
                "event:/char/madeline/dash_pink_left"
            } else if right {
                "event:/char/madeline/dash_red_right"
            } else {
                "event:/char/madeline/dash_red_left"
            });
            return;
        }

        if self.pending_dash_audio.is_none()
            && before.dashes == after.dashes
            && before.on_ground
            && !after.on_ground
            && after.vertical_speed < Fx::zero()
        {
            // The normal jump event also remains the base layer for super jumps
            // (references/Celeste.exe.cs.d/Celeste/Player.cs:2443-2471).
            self.play_sfx("event:/char/madeline/jump");
        } else if self.pending_dash_audio.is_none()
            && !before.on_ground
            && after.on_ground
            && before.vertical_speed > Fx::zero()
        {
            // Landing is emitted by the grounded state machine, after collision
            // (references/Celeste.exe.cs.d/Celeste/Player.cs:3337-3351).
            self.play_sfx("event:/char/madeline/landing");
        }
    }

    fn play_sfx(&mut self, event: &'static str) {
        if let Some(audio) = self.audio.as_mut()
            && let Err(error) =
                audio.request(AudioRequest::play_sfx(event, 1.0, SoundPriority::Normal))
        {
            warn!(event, %error, "failed to play player sound");
        }
    }

    /// One simulation tick: during a transition only advance the coroutine; otherwise physics -> camera -> transition check ->
    /// backdrop visibility refresh.
    fn simulate_tick(&mut self) {
        // Capture this before advance_transition: the tick on which the coroutine
        // finishes is still a Transitioning update, so ordinary particles remain
        // suspended until the following tick (Level.cs:1887-1895).
        let was_transitioning = self.transition.is_some();
        // Vanilla `Celeste.Freeze(0.05f)` (dash startup, references/Celeste.exe.cs.d/Celeste/Player.cs:4289): the whole scene freezes for
        // 0.05s = 3 ticks (`Engine.FreezeTimer`, Update does not run meanwhile).
        if self.player.freeze_ticks > 0 {
            // `MInput.Update();` precedes `if (FreezeTimer > 0f)` and the skipped
            // `scene.Update()` (references/Celeste.exe.cs.d/Monocle/Engine.cs:229,266-274).
            // Keep button buffers and dash aim live without advancing the frozen player.
            self.player.sample_frozen_input(&self.input);
            self.player.freeze_ticks -= 1;
            return;
        }
        // Entities are frozen during a transition (vanilla `Level.Update`'s Transitioning branch,
        // references/Celeste.exe.cs.d/Celeste/Level.cs:1869-1878 runs only the transition coroutine), only the player glide and camera pan run.
        if self.transition.is_some() {
            self.pending_dash_audio = None;
            self.advance_transition();
        } else {
            let audio_before = PlayerAudioSnapshot {
                on_ground: self.player.on_ground,
                vertical_speed: self.player.vel.y,
                dashes: self.player.dashes,
            };
            // The service owns the Invincible assist flag (vanilla
            // `SaveData.Instance.Assists.Invincible`); the player only reads it.
            self.player.invincible = self.invincible;
            self.player.update(&self.input, &self.session);
            // `Player.Die` guards with `if (!Dead && ...)`, so each death is registered
            // exactly once; vanilla increments `session.Deaths` inside that guard
            // (references/Celeste.exe.cs.d/Celeste/Player.cs:2862-2915).
            self.register_deaths();
            self.emit_player_audio(audio_before);
            // UpdateSprite + Sprite.Update (references/Celeste.exe.cs.d/Celeste/Player.cs:1817/references/Celeste.exe.cs.d/Celeste/Player.cs:1573: per-frame animation advance).
            self.player
                .update_visuals(&self.session.anims, &self.input, &self.session.doc.rooms);
            // Banner (decal) clocks advance with the entity update, which vanilla
            // skips while a transition runs (`Level.Update`'s Transitioning branch,
            // references/Celeste.exe.cs.d/Celeste/Level.cs:1869-1878).
            self.session
                .advance_banner_time(Fx::from_bits(Fx::DT_ONE_SIXTIETH));
            // Each decal owns its frame and AnimationSpeed
            // (`references/Celeste.exe.cs.d/Celeste/Decal.cs:130,140,505-510`). Advance
            // only the active room; the previous transition room stays cached and
            // frozen until the old entity set is unloaded.
            if let Some(room_index) = self
                .session
                .doc
                .rooms
                .iter()
                .position(|room| room.name == self.current_room)
            {
                self.session.advance_decal_anim_time_in_room(
                    room_index,
                    Fx::from_bits(Fx::DT_ONE_SIXTIETH),
                );
            }
            // SpriteOverlay advances each clipped tile independently, including
            // one tile beyond the camera bounds
            // (`references/Celeste.exe.cs.d/Celeste/AnimatedTiles.cs:58-105`).
            let clip = self.camera.visible_rect();
            self.session
                .animated_tiles
                .advance(Fx::from_bits(Fx::DT_ONE_SIXTIETH), clip);
            // Vanilla's `Player.Update` runs the trigger `OnEnter`/`OnStay`/`OnLeave` bookkeeping
            // before it computes the camera (`references/Celeste.exe.cs.d/Celeste/Player.cs:1861-1894`), so an
            // entered `cameraOffsetTrigger` affects the very same tick.
            self.update_camera_offset_triggers();
            self.update_triggers();
            self.update_camera();
            // EnforceBounds: transition triggering/bounds clamping, after physics (references/Celeste.exe.cs.d/Celeste/Player.cs:1917).
            self.check_room_transition();
        }

        // Backdrop visibility refreshes every tick (the cadence of vanilla `Backdrop.Update`,
        // references/Celeste.exe.cs.d/Celeste/Backdrop.cs:134-155); room filtering uses the current room name (`Session.Level` semantics),
        // and during a transition it is kept or lit per the InstantIn/InstantOut rules.
        let transitioning = self.transition.is_some();
        let room = self.current_room.clone();
        self.session
            .update_backdrop_visibility(&room, transitioning);
        // Animated backdrops (snow) advance once per scene update, right after the
        // visibility refresh -- vanilla drives both from `BackdropRenderer.Update` via
        // `Scene.Update`, which is also skipped during a freeze and while paused
        // (`references/Celeste.exe.cs.d/Monocle/Engine.cs:264-273`, `references/Celeste.exe.cs.d/Monocle/Scene.cs:75-82`).
        self.session
            .update_backdrop_effects(Fx::from_bits(Fx::DT_ONE_SIXTIETH));

        // Ordinary ParticleSystem has no TransitionUpdate tag
        // (`references/Celeste.exe.cs.d/Monocle/ParticleSystem.cs:12-16`), so Level's
        // Transitioning branch suspends both emission and simulation
        // (`references/Celeste.exe.cs.d/Celeste/Level.cs:1887-1895`). Freeze frames
        // likewise skip Scene.Update before reaching this point.
        if !was_transitioning {
            self.particles.emit(self.player.dust());
            self.particles.update(Fx::from_bits(Fx::DT_ONE_SIXTIETH));
        }

        // Shake requests (vanilla `Level.DirectionalShake`, references/Celeste.exe.cs.d/Celeste/Level.cs:419-426) and the shake
        // tick (references/Celeste.exe.cs.d/Celeste/VertexLight.cs:110-139: re-rolled on `OnRawInterval(0.04f)`, amplitude
        // `Ceiling(shakeTimer * 10)`, timer drained by the raw delta).
        self.shake.amount = self.screen_shake;
        if let Some((dir, time)) = self.player.take_shake_request() {
            self.shake.directional(dir, time);
        }
        self.shake.update(Fx::from_bits(Fx::DT_ONE_SIXTIETH));

        // Room identity changed: at `-v` and above log a line to debug "which room the player is actually standing in".
        if room != self.reported_room {
            debug!(
                from = %self.reported_room,
                to = %room,
                x = self.player.pos.x.to_f32(),
                y = self.player.pos.y.to_f32(),
                "room changed"
            );
            self.reported_room = room;
        }
    }

    /// Regular-tick camera follow (vanilla `Player.Update` references/Celeste.exe.cs.d/Celeste/Player.cs:1882-1895):
    /// Target = the player anchor plus the room `CameraOffset`, blended toward any
    /// `CameraTargetTrigger` anchor, then clamped inside the current room and approached exponentially.
    fn update_camera(&mut self) {
        let target = self.camera_target_now();
        self.prev_camera = self.camera;
        let delta = target - self.camera.position;
        self.camera.position += delta * CAMERA_LERP;
    }

    /// The player's world hitbox as `(top, bottom, left, right)`.
    ///
    /// Vanilla reads `Top`/`Bottom`/`Left`/`Right` off the entity (bottom-centre anchor,
    /// references/Celeste.exe.cs.d/Celeste/Player.cs:605). This engine stores the hitbox
    /// **top-left** in `pos`, so the four edges are derived from it (the ducking box is
    /// shorter and offset, hence `box_dims`).
    fn player_box(&self) -> (Fx, Fx, Fx, Fx) {
        let (w, h, y_off) = self.player.box_dims();
        let top = self.player.pos.y + Fx::from_int(y_off);
        let left = self.player.pos.x;
        (top, top + Fx::from_int(h), left, left + Fx::from_int(w))
    }
    /// This tick's vanilla `Player.CameraTarget` (engine camera-center space) including the
    /// room `CameraOffset` and any `CameraTargetTrigger` / `CameraOffsetTrigger` the player is inside.
    fn camera_target_now(&self) -> Vec2 {
        let anchor = self.player.pos + Vec2::from_f32s(PLAYER_W * 0.5, PLAYER_H);
        let Some(room) = self
            .session
            .doc
            .rooms
            .iter()
            .find(|r| r.name == self.current_room)
        else {
            return anchor;
        };
        // `Level.CameraOffset` starts at the room's own offset at load
        // (`references/Celeste.exe.cs.d/Celeste/Level.cs:437-439`) and is overwritten by a `cameraOffsetTrigger`'s
        // `OnEnter`; it is never reset when the player leaves the trigger
        // (`references/Celeste.exe.cs.d/Celeste/CameraOffsetTrigger.cs:17-20` has no `OnLeave`), so the latched value
        // outlives the overlap. See [`GameService::update_camera_offset_triggers`].
        let camera_offset = self
            .camera_offset
            .unwrap_or_else(|| room.camera_offset_px());
        let camera_anchor = Self::camera_anchor_at(&self.session, room, self.player.pos);
        Self::camera_target_center(
            room,
            anchor,
            camera_offset,
            camera_anchor,
            self.player_box(),
        )
    }

    /// The trigger `OnEnter` bookkeeping for `cameraOffsetTrigger`
    /// (`references/Celeste.exe.cs.d/Celeste/Player.cs:1861-1882`: OnEnter on the overlap start, OnStay while
    /// overlapping, OnLeave when it ends). `CameraOffsetTrigger` overrides only `OnEnter`
    /// (`references/Celeste.exe.cs.d/Celeste/CameraOffsetTrigger.cs:17-20`), and `Level.CameraOffset` is not restored on
    /// `OnLeave` -- so the only thing to track is the start of an overlap, and the latched value outlives the box.
    fn update_camera_offset_triggers(&mut self) {
        // Snapshot the data before mutating `self`: the borrow of `session.doc.rooms` must end before
        // `self.camera_offset` is written.
        let entered: Vec<(usize, Vec2)> = if let Some(room) = self
            .session
            .doc
            .rooms
            .iter()
            .find(|r| r.name == self.current_room)
        {
            let pos = self.player.pos;
            room.triggers
                .iter()
                .enumerate()
                .filter(|(_, trigger)| trigger.kind.eq_ignore_ascii_case("cameraOffsetTrigger"))
                .filter(|(_, trigger)| Self::player_in_trigger(pos, room, trigger))
                .filter(|(index, _)| !self.camera_offset_inside.contains(index))
                .map(|(index, trigger)| {
                    (
                        index,
                        Vec2::from_f32s(
                            Self::trigger_f32(trigger, "cameraX", 0.0) * CAMERA_OFFSET_X_INTERVAL,
                            Self::trigger_f32(trigger, "cameraY", 0.0) * CAMERA_OFFSET_Y_INTERVAL,
                        ),
                    )
                })
                .collect()
        } else {
            Vec::new()
        };
        for (_, offset) in &entered {
            self.camera_offset = Some(*offset);
        }
        // The overlap set for the next tick's edge detection.
        self.camera_offset_inside = if let Some(room) = self
            .session
            .doc
            .rooms
            .iter()
            .find(|r| r.name == self.current_room)
        {
            let pos = self.player.pos;
            room.triggers
                .iter()
                .enumerate()
                .filter(|(_, trigger)| trigger.kind.eq_ignore_ascii_case("cameraOffsetTrigger"))
                .filter(|(_, trigger)| Self::player_in_trigger(pos, room, trigger))
                .map(|(index, _)| index)
                .collect()
        } else {
            Vec::new()
        };
    }

    /// Transition triggering and bounds clamping from vanilla `Level.EnforceBounds`
    /// (references/Celeste.exe.cs.d/Celeste/Level.cs:2727-2817). When the player hitbox crosses the current room bounds and the probe point lands in another
    /// room -> start a transition; otherwise clamp per vanilla (hard clamp left/right, 24px margin on top).
    ///
    /// When both sides are out of bounds at once only one triggers, per the vanilla if/else priority: left -> right -> top -> bottom.
    fn check_room_transition(&mut self) {
        // Copy what the branches need, so the immutable borrow of `self.session` ends before
        // `start_transition` needs `&mut self`.
        let Some((b, room_name, disable_down_transition)) = self
            .session
            .doc
            .rooms
            .iter()
            .find(|r| r.name == self.current_room)
            .map(|r| (r.bounds, r.name.clone(), r.disable_down_transition))
        else {
            return;
        };
        let (left, top, right, bottom) = (b.x, b.y, b.x + b.w, b.y + b.h);
        let pos = self.player.pos;
        let p_left = pos.x.to_f32();
        let p_top = pos.y.to_f32();
        let p_right = (pos.x + Fx::from_int(PLAYER_W_PX)).to_f32();
        let p_bottom = (pos.y + Fx::from_int(PLAYER_H_PX)).to_f32();
        let center = self.player.pos + Vec2::from_f32s(PLAYER_W * 0.5, PLAYER_H * 0.5);

        // Vanilla runs `EnforceBounds` only while the player is in control and alive
        // (`if (InControl && !Dead && StateMachine.State != 9 && EnforceLevelBounds)`,
        // `references/Celeste.exe.cs.d/Celeste/Player.cs:1914-1917`). The dead body is outside
        // that guard, so the fall-out branch below must not re-fire while the death animation
        // or the respawn ease is running.
        if self.player.is_dead() {
            return;
        }

        // Vanilla `CameraLockMode == FinalBoss` and the carrying `TheoCrystal` cases
        // (`references/Celeste.exe.cs.d/Celeste/Level.cs:2729-2755`) need entity state this engine does not model yet;
        // the plain room-bounds branches below are the ones that apply.
        if p_left < left && p_top >= top && p_bottom < bottom {
            let probe = center + Vec2::from_f32s(-8.0, 0.0);
            match self.room_can_be_entered_at(probe) {
                Some(next) => self.start_transition(next, (-1.0, 0.0)),
                None => {
                    // Vanilla clamp: `player.Left = bounds.Left; player.OnBoundsH();`
                    // (`references/Celeste.exe.cs.d/Celeste/Level.cs:2738-2740`); `OnBoundsH` clears `Speed.X`
                    // (`references/Celeste.exe.cs.d/Celeste/Player.cs:3491-3497`).
                    self.player.pos.x = Fx::from_f32(left);
                    self.player.vel.x = Fx::zero();
                }
            }
        } else if p_right > right && p_top >= top && p_bottom < bottom {
            let probe = center + Vec2::from_f32s(8.0, 0.0);
            match self.room_can_be_entered_at(probe) {
                Some(next) => self.start_transition(next, (1.0, 0.0)),
                None => {
                    // `player.Right = bounds.Right; player.OnBoundsH();`
                    // (`references/Celeste.exe.cs.d/Celeste/Level.cs:2749-2751`).
                    self.player.pos.x = Fx::from_f32(right - PLAYER_W);
                    self.player.vel.x = Fx::zero();
                }
            }
        }

        // Top: the center crosses the room top edge (references/Celeste.exe.cs.d/Celeste/Player.cs:1309-1326); with no target room clamp to
        // 24px above the top (letting the player peek upward).
        if center.y.to_f32() < top {
            let probe = center + Vec2::from_f32s(0.0, -12.0);
            match self.room_can_be_entered_at(probe) {
                Some(next) => {
                    self.player.before_up_transition();
                    self.start_transition(next, (0.0, -1.0));
                }
                None => {
                    if p_top < top - 24.0 {
                        self.player.pos.y = Fx::from_f32(top - 24.0);
                        // Player.OnBoundsV: Speed.Y = 0 (vanilla Level.EnforceBounds).
                        // references/Celeste.exe.cs.d/Celeste/Level.cs:2782-2785.
                        self.player.vel.y = Fx::zero();
                    }
                }
            }
        } else if p_bottom > bottom {
            // Vanilla bottom branch (`references/Celeste.exe.cs.d/Celeste/Level.cs:2800-2816`):
            //   `player.Bottom > bounds.Bottom && CanTransitionTo(player.Center + UnitY * 12) && !DisableDownTransition`
            //   -> and only when nothing solid is 4px below the feet -> `BeforeDownTransition(); NextLevel(...)`.
            //   `else if (player.Top > bounds.Bottom && SaveData.Instance.Assists.Invincible)`
            //   -> play the assist sound and `player.Bounce(bounds.Bottom)`.
            //   `else if (player.Top > (float)(bounds.Bottom + 4))` -> `player.Die(Vector2.Zero)`.
            // The two non-transition outcomes are implemented here. `Player::die` does not know
            // the anchor, so the queued `respawn_point` is passed through
            // `Player::begin_respawn` and `Player::advance_death` consumes it the way vanilla's
            // `Level.Reload` reads `Session.RespawnPoint` at `Player.IntroTypes.Respawn`
            // (`references/Celeste.exe.cs.d/Celeste/Level.cs:1303-1315`).
            let probe = center + Vec2::from_f32s(0.0, 12.0);
            let grounded_below =
                self.player
                    .hits(&self.session.doc.rooms, pos.x, pos.y + Fx::from_int(4));
            let target = self
                .room_can_be_entered_at(probe)
                .filter(|_| !disable_down_transition);
            match target {
                Some(next) if !grounded_below => {
                    self.player.before_down_transition();
                    self.start_transition(next, (0.0, 1.0));
                }
                _ => {
                    if disable_down_transition
                        && self
                            .session
                            .warn_once(&format!("disable-down-transition:{room_name}"))
                    {
                        debug!(
                            room = %room_name,
                            "disableDownTransition blocks the downward exit \
                             (references/Celeste.exe.cs.d/Celeste/Level.cs:2800-2806)"
                        );
                    }
                    // The assist is checked first: an invincible player bounces at the room
                    // bottom even when they have already passed the death threshold.
                    if p_top > bottom && self.invincible {
                        self.play_sfx("event:/game/general/assist_screenbottom");
                        self.player.bounce(Fx::from_f32(bottom));
                    } else if p_top > bottom + 4.0 {
                        let anchor = self.respawn_point.unwrap_or_else(|| {
                            self.player.pos + Vec2::from_f32s(PLAYER_W * 0.5, PLAYER_H)
                        });
                        self.player.begin_respawn(anchor);
                        self.player.die(0);
                    }
                }
            }
        }
    }

    /// The room a point is in (vanilla `MapData.GetAt`; no fallback).
    fn room_at_point(&self, point: Vec2) -> Option<&releste_map::Room> {
        self.session
            .doc
            .rooms
            .iter()
            .find(|r| r.bounds.to_rect().contains(point))
    }

    /// Vanilla `MapData.CanTransitionTo` (`references/Celeste.exe.cs.d/Celeste/MapData.cs:92-99`):
    /// the point's room exists and is **not** a dummy room.
    ///
    /// `references/Celeste.exe.cs.d/Celeste/MapData.cs:97` `return !transitionTarget.Dummy;`; a room is dummy when it
    /// has no spawns (`references/Celeste.exe.cs.d/Celeste/LevelData.cs:318` `Dummy = Spawns.Count <= 0;`),
    /// which in this engine means "no `player` entity" -- see [`releste_map::Room::is_dummy`].
    fn room_can_be_entered_at(&self, point: Vec2) -> Option<String> {
        self.room_at_point(point)
            .filter(|r| !r.is_dummy())
            .map(|r| r.name.clone())
    }

    /// Start a transition (the preparation part of vanilla `Level.TransitionRoutine` references/Celeste.exe.cs.d/Celeste/Level.cs:1492-1633):
    /// `Session.Level` switches to the new room immediately (the world/static batch is then rebuilt from the new room),
    /// and the player glide endpoint and camera start/end points are computed.
    fn start_transition(&mut self, next_room: String, direction: (f32, f32)) {
        let Some(next) = self
            .session
            .doc
            .rooms
            .iter()
            .find(|r| r.name == next_room)
            .cloned()
        else {
            return;
        };
        let nb = next.bounds;
        let dir = Vec2::from_f32s(direction.0, direction.1);
        // dirPad: direction * 4, for straight down it is * 12 (references/Celeste.exe.cs.d/Celeste/Level.cs:1555-1559).
        let dir_pad = if direction == (0.0, 1.0) {
            dir * Fx::from_int(12)
        } else {
            dir * Fx::from_int(4)
        };

        // playerTo: in the player **bottom-center** space (vanilla Position semantics).
        let (dir_x, _) = direction;
        let mut player_to = self.player.pos + Vec2::from_f32s(PLAYER_W * 0.5, PLAYER_H);
        if dir_x != 0.0 {
            // A horizontal transition first pulls the endpoint out of the floor (references/Celeste.exe.cs.d/Celeste/Level.cs:1561-1565).
            let nb_bottom = nb.y + nb.h;
            while player_to.y.to_f32() >= nb_bottom {
                player_to.y -= Fx::one();
            }
        }
        // Keep gliding along the direction until it lands in the new room (the padded check with dirPad,
        // `IsInBounds(Vector2, Vector2)` references/Celeste.exe.cs.d/Celeste/Level.cs:2851-2867).
        let mut guard = 0u32;
        while !Self::in_bounds_padded(player_to, dir_pad, &nb) {
            player_to += dir;
            guard += 1;
            if guard > 4096 {
                warn!(
                    from = %self.current_room,
                    to = %next_room,
                    "transition target never entered the next room; clamping the glide"
                );
                break;
            }
        }

        let camera_from = self.camera.position;
        // Vanilla `cameraTo = GetFullCameraTargetAt(player, playerTo)`
        // (`references/Celeste.exe.cs.d/Celeste/Level.cs:1529`): the target is evaluated **at the glide endpoint**, with
        // every `CameraTargetTrigger` / `CameraOffsetTrigger` there taking effect
        // (`references/Celeste.exe.cs.d/Celeste/Level.cs:1659-1673`).
        let endpoint_hitbox = player_to - Vec2::from_f32s(PLAYER_W * 0.5, PLAYER_H);
        let endpoint_offset = Self::camera_offset_at(&next, endpoint_hitbox)
            .unwrap_or_else(|| next.camera_offset_px());
        let endpoint_anchor = Self::camera_anchor_at(&self.session, &next, endpoint_hitbox);
        // The Killbox rule needs the player's box at the glide endpoint, not the current one.
        let endpoint_box = (
            endpoint_hitbox.y,
            endpoint_hitbox.y + Fx::from_f32(PLAYER_H),
            endpoint_hitbox.x,
            endpoint_hitbox.x + Fx::from_f32(PLAYER_W),
        );
        let camera_to = Self::camera_target_center(
            &next,
            player_to,
            endpoint_offset,
            endpoint_anchor,
            endpoint_box,
        );
        info!(
            from = %self.current_room,
            to = %next_room,
            "room transition"
        );
        // Vanilla unloads old-room entities when the transition ends
        // (`UnloadEntities(toRemove)`, Level.cs:1617-1618,1642-1648). Retain the
        // previous static batch and the room identity needed by its dynamic decals.
        self.transition_statics = Some(std::mem::take(&mut self.static_draws));
        self.transition_animated_tiles = Some(std::mem::take(&mut self.session.animated_tiles));
        self.transition_previous_room = Some(self.current_room.clone());
        // Both rooms are visible while the camera pans between them. Widen the
        // tile window to cover the whole pan, and force a rebuild so the new
        // room's tiles arrive alongside the retained previous-room batch.
        let from_center = camera_from;
        let to_center = camera_to;
        // The pan spans two adjacent rooms (<65536 px), so recovering both
        // centers relative to the from-room's true origin keeps them in the
        // same unwrapped epoch as the merged tile grid.
        let from_room = self
            .session
            .doc
            .rooms
            .iter()
            .find(|r| r.name == self.current_room)
            .cloned()
            .unwrap_or_else(|| self.session.doc.rooms[0].clone());
        let from_px = Self::wrapped_center_to_level_px(from_center, &from_room);
        let to_px = Self::wrapped_center_to_level_px(to_center, &from_room);
        let pan_window = TileWindow::around_camera(from_px, 1.0, STATIC_VIEW_MARGIN)
            .union(TileWindow::around_camera(to_px, 1.0, STATIC_VIEW_MARGIN));
        self.built_window = Some(pan_window);
        self.static_dirty = true;
        self.current_room = next_room;
        // `Session.DeathsInCurrentLevel = 0` as soon as the session's level becomes the new
        // room (`references/Celeste.exe.cs.d/Celeste/Level.cs:1508`); the counter lives on
        // this service, mirroring the session field it tracks.
        self.deaths_in_current_level = 0;
        // Vanilla `LoadLevel` re-assigns `CameraOffset` from the new room's data
        // (`references/Celeste.exe.cs.d/Celeste/Level.cs:437-439`), which clears a value the previous room's
        // trigger latched; the trigger overlap set belongs to the old room, so it restarts empty too.
        self.camera_offset = None;
        self.camera_offset_inside.clear();
        self.triggers_fired.clear();
        // hitbox top-left = bottom-center - (W/2, H).
        let player_to = player_to - Vec2::from_f32s(PLAYER_W * 0.5, PLAYER_H);
        self.transition = Some(RoomTransition {
            player_to,
            camera_from,
            camera_to,
            ticks: 0,
        });
    }

    /// Vanilla `IsInBounds(Vector2, Vector2 dirPad)` (references/Celeste.exe.cs.d/Celeste/Level.cs:2851-2867):
    /// whether the room rect contains the point after inset by the positive components of `dirPad` (right/bottom open intervals).
    fn in_bounds_padded(p: Vec2, dir_pad: Vec2, b: &releste_map::RectDef) -> bool {
        let zero = Fx::zero();
        let pad_l = dir_pad.x.max(zero);
        let pad_r = (-dir_pad.x).max(zero);
        let pad_t = dir_pad.y.max(zero);
        let pad_b = (-dir_pad.y).max(zero);
        let f = Fx::from_f32;
        let (l, t, r, bot) = (f(b.x), f(b.y), f(b.x + b.w), f(b.y + b.h));
        p.x >= l + pad_l && p.y >= t + pad_t && p.x < r - pad_r && p.y < bot - pad_b
    }

    /// Advance a transition (the per-frame part of vanilla `TransitionRoutine` + `Player.TransitionTo`
    /// references/Celeste.exe.cs.d/Celeste/Player.cs:2300-2315): the player glides toward the endpoint at 60 px/s (no collision, X first then Y),
    /// and the camera eases with CubeOut over 0.65s, snapping directly when > 0.9.
    ///
    /// All entities freeze during a transition (`Level.Update`'s Transitioning branch runs only
    /// the transition coroutine) and input is ignored -- matching vanilla.
    fn advance_transition(&mut self) {
        let Some(t) = self.transition.as_mut() else {
            return;
        };
        self.player.prev_pos = self.player.pos;
        // MoveTowardsX / MoveTowardsY: at most 1 px/tick per axis (60 px/s).
        let glide = |v: &mut Fx, to: Fx| {
            if *v < to {
                *v = (*v + Fx::one()).min(to);
            } else {
                *v = (*v - Fx::one()).max(to);
            }
        };
        glide(&mut self.player.pos.x, t.player_to.x);
        glide(&mut self.player.pos.y, t.player_to.y);
        let reached = self.player.pos == t.player_to;
        if reached {
            // TransitionTo rounds px/s to integers, while engine velocity is px/tick.
            // references/Celeste.exe.cs.d/Celeste/Player.cs:2306-2312.
            self.player.vel.x = Fx::from_f32((self.player.vel.x.to_f32() * 60.0).round() / 60.0);
            self.player.vel.y = Fx::from_f32((self.player.vel.y.to_f32() * 60.0).round() / 60.0);
        }

        // The hair chain keeps advancing rigidly while the player glides, matching vanilla
        // `Player.TransitionTo -> UpdateHair(applyGravity:false)` (references/Celeste.exe.cs.d/Celeste/Player.cs:2300-2301): node 0
        // follows the gliding head, the rest are only clamped (SimulateMotion=false), so the
        // hair drags behind as Madeline is carried across the seam instead of staying frozen
        // at the pre-transition pose (the body animation is correctly frozen, references/Celeste.exe.cs.d/Celeste/Level.cs:1869-1878).
        self.player.update_hair_rigid(&self.session.anims);

        // cameraAt = Approach(cameraAt, 1, dt / 0.65) (references/Celeste.exe.cs.d/Celeste/Level.cs:1576).
        // Easing is a render-side presentation (allowed by AGENTS.md 5.1); compute it in f32 then convert back to Fx.
        // The coroutine yields before advancing cameraAt, so the first transition tick keeps cameraAt=0.
        // references/Celeste.exe.cs.d/Celeste/Level.cs:1568-1577.
        let at = (t.ticks as f32 / TRANSITION_TICKS as f32).min(1.0);
        t.ticks += 1;
        let eased = 1.0 - (1.0 - at).powi(3); // Ease.CubeOut
        let eased_fx = Fx::from_f32(eased);
        // Vanilla snaps on the **raw** progress, not on the eased value (`references/Celeste.exe.cs.d/Celeste/Level.cs:1576`:
        // `cameraAt = Calc.Approach(cameraAt, 1f, ...); if (cameraAt > 0.9f) Camera.Position = cameraTo;`).
        // Testing `eased > 0.9` instead fires at cameraAt ~0.536, i.e. tick 21 of 39, which teleports the
        // last ~10% of the pan in a single frame -- the whole parallax backdrop jumps by tens of pixels.
        let snap = at > 0.9;
        self.prev_camera = self.camera;
        self.camera.position = if snap {
            t.camera_to
        } else {
            t.camera_from + (t.camera_to - t.camera_from) * eased_fx
        };

        if reached && t.ticks > TRANSITION_TICKS {
            self.player.prev_pos = self.player.pos;
            self.prev_camera = self.camera;
            self.transition = None;
            // Transition ends: the old-room entities are unloaded only here (the camera is now entirely in the new room, so
            // dropping the old batch is invisible, just like vanilla UnloadEntities).
            self.transition_statics = None;
            self.transition_animated_tiles = None;
            self.transition_previous_room = None;
            // On arrival vanilla inflates the new room by 16 px and clears every
            // ordinary particle outside that rectangle
            // (`references/Celeste.exe.cs.d/Celeste/Level.cs:1619-1623`).
            if let Some(room) = self
                .session
                .doc
                .rooms
                .iter()
                .find(|room| room.name == self.current_room)
            {
                self.particles
                    .clear_outside(room.bounds.to_rect().inflate(Fx::from_int(16)));
                // Vanilla ends the transition with
                // `Session.RespawnPoint = Session.LevelData.Spawns.ClosestTo(to);`
                // (`references/Celeste.exe.cs.d/Celeste/Level.cs:1624-1625`), where `to` is the
                // `RespawnTargetTrigger` the player overlaps, or the player's own position when it
                // overlaps none (`player.CollideFirst<RespawnTargetTrigger>()?.Target ?? player.Position`).
                // `Session.Level` was switched to the new room at the start of the transition
                // (`references/Celeste.exe.cs.d/Celeste/Level.cs:1506`), so the spawn list is the
                // **new** room's `<player>` entities.
                let anchor = self.player.pos + Vec2::from_f32s(PLAYER_W * 0.5, PLAYER_H);
                let to = room
                    .triggers
                    .iter()
                    .filter(|trigger| {
                        matches!(
                            crate::triggers::TriggerKind::parse(&trigger.kind),
                            Some(crate::triggers::TriggerKind::RespawnTarget)
                        ) && Self::player_in_trigger(self.player.pos, room, trigger)
                    })
                    .find_map(|trigger| {
                        trigger.nodes.first().map(|&(nx, ny)| {
                            Vec2::from_f32s(room.bounds.x + nx, room.bounds.y + ny)
                        })
                    })
                    .unwrap_or(anchor);
                let spawn = crate::session::room_spawn(room, to).unwrap_or_else(|| {
                    warn!(
                        room = %room.name,
                        "transition target room has no spawn points; using its origin"
                    );
                    room.origin()
                });
                info!(
                    room = %room.name,
                    x = spawn.x.to_f32(),
                    y = spawn.y.to_f32(),
                    "transition end sets the respawn point"
                );
                self.respawn_point = Some(spawn);
            }
            // Vanilla runs `player.OnTransition()` here (references/Celeste.exe.cs.d/Celeste/Level.cs:1626) right after
            // the old room's UnloadEntities: it refills the dash and stamina and re-arms the
            // wall slide. Without it a wave dash across a room seam kept the spent dash.
            self.player.on_transition();
        }
    }
}

impl Service for GameService {
    fn id(&self) -> ServiceId {
        ServiceId::new("game")
    }

    fn attach(&mut self, _ctx: &mut Context) {
        info!(
            room = %self.session.spawn_room,
            plugins = self.plugin_count(),
            "game service attached"
        );
    }

    fn update(&mut self, _ctx: &mut Context, frame: FrameId, _dt: Fx) {
        if let Some(audio) = self.audio.as_mut() {
            audio.tick();
        }
        self.poll_reload();

        if let Some(host) = self.host.as_mut() {
            host.tick(frame.get());
        }

        // Snapshot before both the pause guard and simulate_tick's freeze guard so
        // interpolation cannot keep moving while vanilla skips `Scene.Update`
        // (`references/Celeste.exe.cs.d/Monocle/Scene.cs:75-82`).
        self.session.sync_banner_interpolation();
        self.session.sync_decal_anim_interpolation();
        if self.paused {
            return;
        }
        self.simulate_tick();
    }

    fn dispose(&mut self) {
        if let Some(audio) = self.audio.as_mut() {
            if let Err(error) = audio.request(AudioRequest::StopAll) {
                warn!(%error, "failed to stop audio during shutdown");
            }
            audio.tick();
        }
        if let Some(host) = self.host.as_mut() {
            host.shutdown();
            info!("plugins unloaded");
        }
        debug!(reloads = self.reloads, "game service disposed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::Paths;
    use releste_map::{RectDef, Tileset};
    use releste_world::EntityData;

    /// A Killbox pins the camera above the pit.
    ///
    /// `references/Celeste.exe.cs.d/Celeste/Player.cs:893-899`:
    /// `if (Top < entity.Bottom && Right > entity.Left && Left < entity.Right)
    ///     result.Y = Math.Min(result.Y, entity.Top - 180f);`
    ///
    /// The rule keys on the **overlap**, so a player well above the box is unaffected.
    #[test]
    fn a_killbox_pins_the_camera_above_the_pit() {
        let mut room = releste_map::Room {
            name: "pit".into(),
            bounds: RectDef {
                x: 0.0,
                y: 0.0,
                w: 320.0,
                h: 400.0,
            },
            ..Default::default()
        };
        room.entities.push(EntityData {
            kind: "killbox".into(),
            x: 0.0,
            y: 300.0,
            width: Some(320),
            height: None,
            id: releste_world::EntityId::generate(0, "pit", 0, 0, 300),
            origin_x: 0.0,
            origin_y: 0.0,
            properties: Default::default(),
            nodes: Vec::new(),
        });
        // Killbox top is 300, so the camera's top may not go past 300 - 180 = 120.
        let camera_top = |player_y: f32| {
            let anchor = Vec2::from_f32s(160.0, player_y);
            let overlay = (
                Fx::from_f32(player_y - 11.0),
                Fx::from_f32(player_y),
                Fx::from_f32(156.0),
                Fx::from_f32(164.0),
            );
            let center =
                GameService::camera_target_center(&room, anchor, Vec2::ZERO, None, overlay);
            center.y.to_f32() - 90.0
        };

        // A player standing above the box: the camera follows normally and its top edge
        // sits well above the pit.
        let standing = camera_top(120.0);
        // A player hanging into the box: the camera must not follow past the pit.
        let hanging = camera_top(305.0);
        assert!(
            hanging <= 120.01,
            "the camera must stop at the Killbox top (300 - 180 = 120), got {hanging}"
        );
        assert!(
            standing < hanging,
            "a player above the pit must be allowed a higher camera: {standing} vs {hanging}"
        );
        // Unclamped, following the hanging player would put the top at 305 - 90 = 215,
        // i.e. 95px further down -- that is the framing the Killbox prevents.
        assert!(
            (hanging - 120.0).abs() < 0.01,
            "the clamp must be exact, got {hanging}"
        );
    }

    /// Self-contained test map: one room + one player spawn point.
    ///
    /// The real `assets/` is gitignored (Appendix C rule 6), and the nix/CI build
    /// sources do not have it -- tests must build their own data instead of depending on conversion output in the dev tree.
    fn fixture_doc() -> releste_map::MapDocument {
        let mut tiles = Tileset::new("Test", 8, 4);
        for x in 0..8 {
            tiles.set(x, 3, 1); // one row of floor
        }
        let player = EntityData::new("player", releste_world::EntityId::new(1), 16.0, 16.0);
        let trigger = releste_map::TriggerData {
            kind: "cameraTarget".into(),
            x: 48.0,
            y: 0.0,
            width: 8.0,
            height: 8.0,
            properties: std::collections::BTreeMap::new(),
            nodes: Vec::new(),
        };
        let backdrop = releste_map::Backdrop::new("parallax");
        releste_map::MapDocument {
            area: "test".into(),
            rooms: vec![releste_map::Room {
                name: "lvl_t".into(),
                bounds: RectDef {
                    x: 0.0,
                    y: 0.0,
                    w: 64.0,
                    h: 32.0,
                },
                tiles,
                bg: Tileset::new("Test", 8, 4),
                entities: vec![player],
                triggers: vec![trigger],
                script: None,
                ..Default::default()
            }],
            sync_rules: Vec::new(),
            style: releste_map::MapStyle {
                backgrounds: vec![backdrop],
                ..Default::default()
            },
            load_seed: 0,
        }
    }

    /// Build a minimal resource root: `maps/<map>` + `assets/atlas/{Test.atlas,tilesets.toml}`.
    /// Atlas with zero textures, tileset with zero definitions -- `Session::load_with_skin` only requires that the files parse.
    fn fixture_root() -> anyhow::Result<Paths> {
        let root = std::env::temp_dir().join("releste-game-hot-reload");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("maps"))?;
        let atlas_dir = root.join("assets/atlas");
        std::fs::create_dir_all(&atlas_dir)?;
        std::fs::write(
            atlas_dir.join("Test.atlas"),
            "name = \"Test\"\ntextures = []\n",
        )?;
        std::fs::write(atlas_dir.join("tilesets.toml"), "tileset = {}\n")?;
        releste_map::save_map(&fixture_doc(), &root.join("maps/reload-fixture.map"))?;
        Ok(Paths::resolve(Some(&root)))
    }

    #[test]
    fn dash_freeze_samples_live_aim_before_the_coroutine_consumes_it() {
        let session = Session::from_doc(fixture_doc(), "test");
        let mut service = GameService::new(session, None, None, None);
        service.input.right = true;
        service.input.dash = true;
        service.simulate_tick();
        assert_eq!(service.player.freeze_ticks, 3, "DashBegin freezes 0.05s");
        assert_eq!(service.player.last_aim, Vec2::new(Fx::one(), Fx::zero()));
        let frozen_pos = service.player.pos;

        // Change aim only after DashBegin. MInput still updates on each frozen engine
        // tick (Engine.cs:229 before Engine.cs:266-274), while the player does not move.
        service.input.right = false;
        service.input.up = true;
        service.input.dash = false;
        service.simulate_tick();
        assert_eq!(service.player.freeze_ticks, 2);
        assert_eq!(
            service.player.last_aim,
            Vec2::new(Fx::zero(), -Fx::one()),
            "the freeze branch samples aim before returning"
        );
        assert_eq!(service.player.pos, frozen_pos);
        service.simulate_tick();
        service.simulate_tick();
        assert_eq!(service.player.freeze_ticks, 0);
        assert_eq!(service.player.pos, frozen_pos);

        // DashCoroutine's post-yield segment reads lastAim and multiplies it by 240
        // (Player.cs:4482,4488-4494): upward at 60Hz is exactly -4 px/tick.
        service.simulate_tick();
        assert_eq!(service.player.vel, Vec2::new(Fx::zero(), Fx::from_int(-4)));
    }

    #[test]
    fn dash_freeze_preserves_jump_for_the_first_active_dash_tick() {
        let session = Session::from_doc(fixture_doc(), "test");
        let mut service = GameService::new(session, None, None, None);
        for _ in 0..20 {
            service.simulate_tick();
        }
        assert!(service.player.snapshot(0, "").on_ground);
        service.input.right = true;
        service.input.dash = true;
        service.simulate_tick();
        assert_eq!(service.player.freeze_ticks, 3);

        service.input.dash = false;
        service.simulate_tick();
        service.input.jump = true;
        service.simulate_tick();
        // Keep jump held through the first active tick. Releasing it while still
        // frozen clears the VirtualButton buffer, just as it does in vanilla.
        service.simulate_tick();
        assert_eq!(service.player.freeze_ticks, 0);
        assert_eq!(service.player.snapshot(0, "").state, 2);

        // StateMachine updates DashUpdate before DashCoroutine. The buffered press
        // therefore reaches SuperJump before the coroutine starts dash speed.
        service.simulate_tick();
        let snapshot = service.player.snapshot(0, "");
        assert_eq!(snapshot.state, 0);
        assert_eq!(
            service.player.vel,
            Vec2::new(Fx::from_ratio(13, 3), Fx::from_ratio(-7, 4)),
            "SuperJump uses 260 px/s horizontally and -105 px/s vertically"
        );
        assert_eq!(snapshot.jump_buffer, 0);
    }

    /// Hot reload: change one tile -> the document is swapped, the count goes +1, and the player stays put (4.3).
    ///
    /// The map and atlas are fully synthesized (see `fixture_root`), the debounce is 100ms,
    /// so after writing we wait a while before polling.
    #[test]
    fn map_hot_reload_swaps_the_doc_and_keeps_the_player() {
        let paths = fixture_root().expect("fixture root");
        let map_path = paths.map("reload-fixture.map");

        let session = Session::load_with_skin("reload-fixture.map", None, &paths)
            .expect("session from the fixture map");
        let spawn_before = session.spawn;
        let watcher = watch_maps(&paths).expect("watcher over the maps dir");
        let mut service = GameService::new(session, None, Some(watcher), None);

        // Change one tile and save -- this is the real change hot reload must pick up.
        let mut doc = releste_map::load_map(&map_path).expect("reload the fixture");
        let (room, tx, ty) = {
            let room = &mut doc.rooms[0];
            room.tiles.set(1, 1, 1);
            (room.name.clone(), 1, 1)
        };
        let before = doc.rooms[0].tiles.get(tx, ty);
        assert_eq!(before, Some(1), "the edit landed in the doc");
        releste_map::save_map(&doc, &map_path).expect("save the edited map");

        // The debounce starts from the moment the event is **seen**. Event delivery is the background thread's job
        // and may arrive late under parallel test load, so we cannot hard-code "poll twice" --
        // poll repeatedly until the deadline and pass as soon as a reload happens (exactly once).
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while service.reloads() == 0 && std::time::Instant::now() < deadline {
            service.poll_reload();
            if service.reloads() == 0 {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        }
        service.poll_reload(); // Wrap up: if the window ripened right between two polls, absorb it once more

        assert_eq!(service.reloads(), 1, "one debounced change = one reload");
        assert_eq!(
            service.session.doc.rooms[0].tiles.get(tx, ty),
            Some(1),
            "room {room} picked up the new tile"
        );
        assert_eq!(
            service.player.pos,
            spawn_before - Vec2::from_f32s(PLAYER_W * 0.5, PLAYER_H),
            "the player was left untouched by the reload (AGENTS.md 4.3); \
             the spawn anchor converts to a hitbox top-left per vanilla references/Celeste.exe.cs.d/Celeste/Level.cs:1315/references/Celeste.exe.cs.d/Celeste/Player.cs:605"
        );

        // Enter a non-default state before a second save. Only fields introduced in
        // map v4 change this time: room camera/transition flags, trigger nodes and
        // backdrop fade data. This exercises the same watcher and debounce path.
        service.input.right = true;
        service.input.dash = true;
        service.simulate_tick();
        service.input.right = false;
        service.input.dash = false;
        assert_eq!(
            service.player.snapshot(0, "").state,
            2,
            "dash state sentinel"
        );
        assert_eq!(service.player.dashes, 0, "spent-dash sentinel");
        service.player.pos = Vec2::from_f32s(20.0, 8.0);
        service.player.vel = Vec2::from_f32s(3.25, -2.5);
        service.player.facing = -1;
        service.player.ducking = true;
        let player_before = (
            service.player.pos,
            service.player.vel,
            service.player.facing,
            service.player.snapshot(0, "").state,
            service.player.dashes,
            service.player.ducking,
        );

        {
            let room = &mut doc.rooms[0];
            room.camera_offset_x = 1.25;
            room.camera_offset_y = -0.5;
            room.disable_down_transition = true;
            room.triggers[0].nodes = vec![(40.0, 24.0), (48.0, 16.0)];
        }
        {
            let backdrop = &mut doc.style.backgrounds[0];
            backdrop.fade_in = true;
            backdrop.fade_x = vec![releste_map::FadeSegment {
                pos_from: -160.0,
                pos_to: 160.0,
                from: 0.0,
                to: 1.0,
            }];
            backdrop.fade_y = vec![releste_map::FadeSegment {
                pos_from: -90.0,
                pos_to: 90.0,
                from: 1.0,
                to: 0.25,
            }];
        }
        releste_map::save_map(&doc, &map_path).expect("save the v4-only edits");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while service.reloads() == 1 && std::time::Instant::now() < deadline {
            service.poll_reload();
            if service.reloads() == 1 {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        }
        service.poll_reload();

        assert_eq!(service.reloads(), 2, "the second save must reload once");
        assert_eq!(
            service.session.doc, doc,
            "camera offsets, transition flag, trigger nodes and backdrop fades must survive v4 I/O"
        );
        let player_after = (
            service.player.pos,
            service.player.vel,
            service.player.facing,
            service.player.snapshot(0, "").state,
            service.player.dashes,
            service.player.ducking,
        );
        assert_eq!(
            player_after, player_before,
            "position, velocity, facing, state, dashes and ducking must survive reload"
        );

        let _ = std::fs::remove_dir_all(paths.root());
    }

    /// The minimal transition map of two edge-adjacent rooms (A x[0,320), B x[320,640), same floor height):
    /// the player walks right off A's right edge and must trigger a vanilla transition.
    fn seam_map() -> releste_map::MapDocument {
        let mut tiles = Tileset::new("Test", 40, 23);
        for x in 0..40 {
            tiles.set(x, 22, 1); // one row of floor (y 176..184)
        }
        let player = EntityData::new("player", releste_world::EntityId::new(1), 16.0, 176.0);
        let room = |name: &str, x: f32| releste_map::Room {
            name: name.into(),
            bounds: RectDef {
                x,
                y: 0.0,
                w: 320.0,
                h: 184.0,
            },
            tiles: tiles.clone(),
            bg: Tileset::new("Test", 40, 23),
            entities: vec![player.clone()],
            triggers: Vec::new(),
            script: None,
            ..Default::default()
        };
        releste_map::MapDocument {
            area: "test".into(),
            rooms: vec![room("lvl_a", 0.0), room("lvl_b", 320.0)],
            sync_rules: Vec::new(),
            ..Default::default()
        }
    }

    #[test]
    fn snow_fade_x_ignores_render_shake_at_the_minus_160_boundary() {
        let mut doc = seam_map();
        let mut snow = releste_map::Backdrop::new("snowBg");
        snow.fade_x = vec![releste_map::FadeSegment {
            pos_from: 0.0,
            pos_to: 1.0,
            from: 0.0,
            to: 1.0,
        }];
        doc.style.backgrounds.push(snow);
        let session = Session::from_doc(doc, "test");
        session.update_backdrop_visibility("lvl_a", false);
        let dt = Fx::from_bits(Fx::DT_ONE_SIXTIETH);
        session.update_backdrop_effects(dt);
        let mut service = GameService::new(session, None, None, None);
        service.camera = Camera::at(Vec2::new(Fx::zero(), Fx::from_int(90)));
        service.prev_camera = service.camera;
        let size = |_id| Some((1, 1));
        let pixel = Some((0, ((0.0, 0.0), (1.0, 1.0))));
        let mut batch = SpriteBatch::new(256);

        // Vanilla samples linearFade = FadeX.Value((scene as Level).Camera.X + 160f)
        // during Snow.Update (references/Celeste.exe.cs.d/Celeste/Snow.cs:64-71).
        // At top-left X=-160 the sample is 0, so no snow is visible.
        batch.begin();
        service.push_backdrop_draws(&mut batch, 1.0, pixel, &size);
        assert!(batch.is_empty(), "FadeX=0 must hide every snow particle");

        // DirectionalShake((-1, 0)) produces exactly +1 X on its first roll. Vanilla
        // applies Camera.Position += ShakeVector only in BeforeRender and restores
        // cameraPreShake in AfterRender
        // (references/Celeste.exe.cs.d/Celeste/Level.cs:2010-2014,2112-2115).
        service
            .shake
            .directional(Vec2::new(-Fx::one(), Fx::zero()), Fx::from_ratio(1, 10));
        service.shake.update(dt);
        assert_eq!(service.shake.offset().x, Fx::one());
        let half_viewport = Vec2::from_f32s(BASE_WIDTH * 0.5, BASE_HEIGHT * 0.5);
        assert_eq!(
            service.unshaken_camera_pos(1.0) - half_viewport,
            Vec2::new(Fx::from_int(-160), Fx::zero())
        );
        assert_eq!(
            service.camera_pos(1.0) - half_viewport,
            Vec2::new(Fx::from_int(-159), Fx::zero())
        );

        // Sensitivity control: the same boundary with the shaken X would produce
        // FadeX=1 and visible particles. The GameService path must still submit none.
        let shaken = service.camera_pos(1.0) - half_viewport;
        let control =
            service
                .session
                .backdrop_draws_headless(shaken, shaken.x.to_f32(), pixel, &size);
        assert!(
            !control.is_empty(),
            "the fixture must distinguish X=-159 from X=-160"
        );
        batch.begin();
        service.push_backdrop_draws(&mut batch, 1.0, pixel, &size);
        assert!(
            batch.is_empty(),
            "render shake must not change Snow.Update's simulation-camera FadeX"
        );
    }

    fn install_dynamic_decal_atlas(session: &mut Session) {
        use releste_render::atlas::{
            AtlasDescriptor, Sprite, SpriteAtlas, TextureGroup, TextureKind,
        };
        use std::path::Path;
        let sprite = |name: &str, y: i16| Sprite {
            name: name.into(),
            x: 0,
            y,
            w: 1,
            h: 1,
            origin_x: 0,
            origin_y: 0,
            frame_w: 1,
            frame_h: 1,
            source: None,
        };
        session.atlas = SpriteAtlas::new(
            AtlasDescriptor {
                name: "Test".into(),
                version: 0,
                links: Vec::new(),
                textures: vec![TextureGroup {
                    name: "Test0".into(),
                    kind: TextureKind::Png,
                    source: "atlas/Test/Test0.png".into(),
                    width: Some(4),
                    height: Some(4),
                    sprites: vec![
                        sprite(r"decals\generic\grass_a", 0),
                        sprite(r"decals\test\glitch_0", 1),
                        sprite(r"decals\test\glitch_1", 2),
                    ],
                }],
            },
            Path::new("/nonexistent"),
        );
    }

    #[test]
    fn transition_render_submits_old_then_new_grass_and_animated_decals() {
        let mut doc = seam_map();
        for (index, room) in doc.rooms.iter_mut().enumerate() {
            let offset = index as f32 * 20.0;
            room.fg_decals = vec![
                releste_map::Decal {
                    texture: "decals/generic/grass_a".into(),
                    x: 16.0,
                    y: 10.0 + offset,
                    scale_x: 1.0,
                    scale_y: 1.0,
                },
                releste_map::Decal {
                    texture: "decals/test/glitch_0".into(),
                    x: 32.0,
                    y: 20.0 + offset,
                    scale_x: 1.0,
                    scale_y: 1.0,
                },
            ];
        }
        let mut session = Session::from_doc(doc, "test");
        install_dynamic_decal_atlas(&mut session);
        let mut service = GameService::new(session, None, None, None);
        service.current_room = "lvl_b".into();
        service.transition_previous_room = Some("lvl_a".into());
        let size = |_id| Some((4, 4));
        let mut batch = SpriteBatch::new(16);

        // This is the production GameService submission helper, not a reimplementation.
        // One-pixel sprites make each decal exactly one identifiable quad.
        batch.begin();
        service.push_dynamic_room_draws(&mut batch, 1, 0.0, &size);
        batch.sort();
        let y: Vec<_> = batch
            .draws()
            .iter()
            .map(|draw| draw.position.y.to_f32())
            .collect();
        assert_eq!(
            y,
            vec![9.5, 19.5, 29.5, 39.5],
            "old grass, old animated, new grass, new animated submission order"
        );
        let uv_y: Vec<_> = batch.draws().iter().map(|draw| draw.uv_min.1).collect();
        assert_eq!(uv_y, vec![0.0, 0.25, 0.0, 0.25]);

        // Once the old-room lifetime ends, only the current room is submitted.
        service.transition_previous_room = None;
        batch.begin();
        service.push_dynamic_room_draws(&mut batch, 1, 0.0, &size);
        let y: Vec<_> = batch
            .draws()
            .iter()
            .map(|draw| draw.position.y.to_f32())
            .collect();
        assert_eq!(y, vec![29.5, 39.5]);
    }

    /// Walking off the room's right edge -> vanilla transition: the player freezes and glides into the new room, the camera pans with CubeOut
    /// for 0.65s, and afterwards the player lands on the new room's floor and the room identity has switched.
    #[test]
    fn walking_off_the_seam_starts_a_vanilla_transition() {
        let doc = seam_map();
        let session = Session::from_doc(doc, "test");
        let mut service = GameService::new(session, None, None, None);
        assert_eq!(service.current_room, "lvl_a");
        let start_x = service.player.pos.x;

        service.input.right = true;
        for _ in 0..240 {
            service.simulate_tick();
            if service.transition.is_some() {
                break;
            }
        }
        assert!(
            service.transition.is_some(),
            "the seam must start a transition"
        );
        assert_eq!(
            service.current_room, "lvl_b",
            "Session.Level switches at start"
        );
        assert_eq!(
            service.transition_previous_room.as_deref(),
            Some("lvl_a"),
            "old-room dynamic entities remain alive during the camera pan"
        );
        let from = service.player.pos;

        // Input is ignored during a transition (entities frozen): pressing the opposite way does not change the glide direction.
        service.input.right = false;
        service.input.left = true;
        for _ in 0..64 {
            service.simulate_tick();
            if service.transition.is_none() {
                break;
            }
        }
        assert!(service.transition.is_none(), "the glide must finish");
        assert_eq!(
            service.transition_previous_room, None,
            "old-room dynamic entities unload when the transition ends"
        );
        assert!(
            service.player.pos.x > from.x,
            "the player keeps gliding toward the next room despite input"
        );
        assert!(
            service.player.pos.x > start_x,
            "the player crossed the seam"
        );
        let px = service.player.pos.x.to_f32();
        assert!(
            (320.0..=328.0).contains(&px),
            "the player stops just inside lvl_b (padded by 4px), got {px}"
        );
        assert!(
            service.player.on_ground,
            "the player lands on lvl_b's floor"
        );
        assert_eq!(service.player.pos.y.to_f32(), 176.0 - PLAYER_H);
        // The camera lands on the clamped target in the new room (for the player's position in the new room).
        let anchor = service.player.pos + Vec2::from_f32s(PLAYER_W * 0.5, PLAYER_H);
        assert_eq!(
            service.camera.position,
            GameService::vanilla_camera_center(&service.session, anchor, "lvl_b")
        );
    }

    #[test]
    fn transition_particles_freeze_and_survive_inside_arrival_bounds() {
        let session = Session::from_doc(seam_map(), "test");
        let mut service = GameService::new(session, None, None, None);
        service
            .particles
            .emit(&mut vec![crate::particles::Burst::new(
                Vec2::from_f32s(480.0, 90.0),
                releste_math::Fx::zero(),
                1,
            )]);
        assert_eq!(service.particles.alive(), 1);
        service.start_transition("lvl_b".to_string(), (1.0, 0.0));

        // The complete transition exceeds every dust lifetime (0.3..0.5 s).
        // Stop on its completion tick so no ordinary particle update can run.
        let mut transition_ticks = 0;
        for _ in 0..512 {
            if service.transition.is_none() {
                break;
            }
            service.simulate_tick();
            transition_ticks += 1;
        }
        assert!(service.transition.is_none(), "the glide must finish");
        assert!(
            transition_ticks > 30,
            "the pan must outlive every dust particle"
        );
        assert_eq!(
            service.particles.alive(),
            1,
            "the frozen particle is inside lvl_b + 16 px and must not be cleared"
        );
    }

    #[test]
    fn transition_arrival_clears_particles_outside_the_new_room() {
        let session = Session::from_doc(seam_map(), "test");
        let mut service = GameService::new(session, None, None, None);
        service
            .particles
            .emit(&mut vec![crate::particles::Burst::new(
                Vec2::from_f32s(100.0, 90.0),
                releste_math::Fx::zero(),
                1,
            )]);
        service.start_transition("lvl_b".to_string(), (1.0, 0.0));
        for _ in 0..512 {
            if service.transition.is_none() {
                break;
            }
            service.simulate_tick();
        }
        assert!(service.transition.is_none(), "the glide must finish");
        assert_eq!(service.particles.alive(), 0);
    }

    /// Crossing a room seam must run `player.OnTransition()` (references/Celeste.exe.cs.d/Celeste/Level.cs:1626,
    /// references/Celeste.exe.cs.d/Celeste/Player.cs:2289-2296) and refill the spent dash. Regression: a wave dash over a seam used
    /// to carry the spent dash into the next room -- high horizontal speed, no refill.
    #[test]
    fn crossing_a_seam_refills_the_dash() {
        let doc = seam_map();
        let session = Session::from_doc(doc, "test");
        let mut service = GameService::new(session, None, None, None);
        // Spend the dash before walking off the seam.
        service.input.right = true;
        service.input.dash = true;
        service.simulate_tick();
        service.input.dash = false;
        assert_eq!(service.player.dashes, 0, "the dash is consumed");
        service.input.right = true;
        for _ in 0..240 {
            service.simulate_tick();
            if service.transition.is_some() {
                break;
            }
        }
        assert!(
            service.transition.is_some(),
            "the seam must start a transition"
        );
        for _ in 0..64 {
            service.simulate_tick();
            if service.transition.is_none() {
                break;
            }
        }
        assert!(service.transition.is_none(), "the glide must finish");
        assert_eq!(
            service.player.dashes, service.player.max_dashes,
            "crossing the seam refills the dash (OnTransition/RefillDash, references/Celeste.exe.cs.d/Celeste/Level.cs:1626/references/Celeste.exe.cs.d/Celeste/Player.cs:2295)"
        );
    }

    /// A map with `max_dashes = 0` (the 0-Intro prologue inventory) must not let the player dash.
    #[test]
    fn zero_dash_map_disables_dashing() {
        let mut doc = seam_map();
        doc.style.max_dashes = 0;
        let session = Session::from_doc(doc, "test");
        let service = GameService::new(session, None, None, None);
        assert_eq!(service.player.max_dashes, 0);
        assert_eq!(service.player.dashes, 0);
        let input = crate::player::Input {
            right: true,
            dash: true,
            ..Default::default()
        };
        let room = service.session.doc.rooms.first().unwrap().clone();
        let mut p = service.player.clone();
        for _ in 0..10 {
            p.step(&input, std::slice::from_ref(&room));
        }
        assert_eq!(p.dashes, 0, "0-Intro must not dash");
    }

    /// The camera follow coefficient must be vanilla `1 - 0.01^dt` (~0.074/tick), not the old
    /// 1/4 -- chasing too fast loses the vanilla "camera drag" feel.
    #[test]
    fn camera_follow_uses_the_vanilla_exponential_rate() {
        let doc = seam_map();
        let session = Session::from_doc(doc, "test");
        let mut service = GameService::new(session, None, None, None);
        let anchor = service.player.pos + Vec2::from_f32s(PLAYER_W * 0.5, PLAYER_H);
        let target = GameService::vanilla_camera_center(&service.session, anchor, "lvl_a");
        // Drag the camera elsewhere and run one tick: the displacement must be (target - pos) * 19/256.
        service.camera.position = Vec2::from_f32s(40.0, 90.0);
        service.update_camera();
        let expected =
            Vec2::from_f32s(40.0, 90.0) + (target - Vec2::from_f32s(40.0, 90.0)) * CAMERA_LERP;
        assert_eq!(service.camera.position, expected);
    }

    /// The transition camera must snap on the **raw** progress `cameraAt > 0.9`
    /// (`references/Celeste.exe.cs.d/Celeste/Level.cs:1576`), not on `Ease.CubeOut(cameraAt) > 0.9`. The eased form crosses
    /// 0.9 at `cameraAt ~= 0.536` (tick 21 of 39), which teleports the last ~10% of the
    /// pan in one frame -- observed as the whole parallax backdrop jumping tens of pixels
    /// mid-transition, because `Parallax.Render` is driven entirely by `Camera.Position`.
    #[test]
    fn the_transition_camera_snaps_at_ninety_percent_raw_progress() {
        let doc = seam_map();
        let session = Session::from_doc(doc, "test");
        let mut service = GameService::new(session, None, None, None);
        service.input.right = true;
        for _ in 0..240 {
            service.simulate_tick();
            if service.transition.is_some() {
                break;
            }
        }
        assert!(
            service.transition.is_some(),
            "the seam must start a transition"
        );
        let to = service.transition.as_ref().unwrap().camera_to;

        // The transition coroutine yields before it advances `cameraAt`
        // (references/Celeste.exe.cs.d/Celeste/Level.cs:1568-1577), so the first transition tick keeps
        // cameraAt = 0 and the advance only starts on the second one. Advance 36 of 39:
        // cameraAt = 35/39 = 0.897 < 0.9 -> still lerped, so not at the target.
        for _ in 0..36 {
            service.simulate_tick();
            assert!(service.transition.is_some(), "the pan ended early");
        }
        assert_ne!(
            service.camera.position, to,
            "cameraAt 0.897 is below vanilla's 0.9 snap threshold; the camera must still be easing"
        );

        // Advance 37 of 39: cameraAt = 36/39 = 0.923 > 0.9 -> vanilla assigns `Camera.Position = cameraTo`.
        service.simulate_tick();
        assert_eq!(
            service.camera.position, to,
            "cameraAt 0.923 crosses vanilla's raw 0.9 threshold, so the camera must snap to cameraTo"
        );
    }

    /// A transition must never teleport the camera: `Parallax.Render` derives every backdrop
    /// tile position from `Camera.Position`, so a one-tick camera jump shows up as the whole
    /// background snapping sideways. Vanilla's `Ease.CubeOut` pan over `0.65s` moves a
    /// 320px room by at most `3 * dt / 0.65 * 320 = 24.6px` in one tick (derivative maximal
    /// at `t = 0`); the previous `eased > 0.9` snap instead moved 37px on tick 21.
    #[test]
    fn the_transition_camera_never_jumps_more_than_vanilla_allows() {
        let doc = seam_map();
        let session = Session::from_doc(doc, "test");
        let mut service = GameService::new(session, None, None, None);
        service.input.right = true;
        for _ in 0..240 {
            service.simulate_tick();
            if service.transition.is_some() {
                break;
            }
        }
        assert!(
            service.transition.is_some(),
            "the seam must start a transition"
        );

        // The pan crosses one full 320px room, so the vanilla bound is 3 * (1/39) * 320.
        let pan = (service.transition.as_ref().unwrap().camera_to
            - service.transition.as_ref().unwrap().camera_from)
            .x
            .to_f32()
            .abs();
        assert!(
            (pan - 320.0).abs() < 1.0,
            "the fixture pans exactly one room width, got {pan}"
        );
        let vanilla_max_step = 3.0 * (1.0 / 39.0) * pan;

        let mut last = service.camera.position;
        let mut max_step: f32 = 0.0;
        let mut ticks = 0;
        while service.transition.is_some() {
            service.simulate_tick();
            let step = (service.camera.position - last).length().to_f32();
            max_step = max_step.max(step);
            last = service.camera.position;
            ticks += 1;
            assert!(ticks <= 64, "the transition never finished");
        }
        assert!(
            max_step <= vanilla_max_step + 0.5,
            "the camera jumped {max_step:.1}px in one tick during the transition; \
             vanilla's CubeOut pan allows at most {vanilla_max_step:.1}px (a larger step means \
             the backdrop visibly snaps)"
        );
    }

    /// During a room transition the body stays frozen but the hair chain keeps advancing
    /// rigidly (`Player.TransitionTo -> UpdateHair(applyGravity:false)`, references/Celeste.exe.cs.d/Celeste/Player.cs:2300-2301):
    /// node 0 re-anchors to the gliding head each tick instead of freezing at the
    /// pre-transition pose.
    #[test]
    fn the_hair_chain_follows_the_head_rigidly_during_a_transition() {
        let doc = seam_map();
        let session = Session::from_doc(doc, "test");
        let mut service = GameService::new(session, None, None, None);
        service.input.right = true;
        for _ in 0..240 {
            service.simulate_tick();
            if service.transition.is_some() {
                break;
            }
        }
        assert!(
            service.transition.is_some(),
            "the seam must start a transition"
        );
        let before = service.player.hair_nodes()[0];
        let head_before = service.player.pos;

        // The player glides toward the next room (X first, then Y, references/Celeste.exe.cs.d/Celeste/Player.cs:2302-2305). After a
        // handful of ticks the hair root (node 0) must have moved with the head rather than
        // staying at the pre-transition value -- the observable proof that the chain is still
        // being updated (rigidly) during the glide.
        for _ in 0..8 {
            service.simulate_tick();
            if service.transition.is_none() {
                break;
            }
        }
        assert!(
            service.player.pos != head_before,
            "the head must have glided toward the next room"
        );
        assert!(
            service.player.hair_nodes()[0] != before,
            "hair node 0 must follow the gliding head during a transition"
        );
    }

    /// C2: the room `cameraOffsetX` / `cameraOffsetY` are multiplied by (48, 32) px and added to the
    /// **unclamped** camera target before clamping
    /// (`references/Celeste.exe.cs.d/Celeste/Level.cs:437-439`,
    /// `references/Celeste.exe.cs.d/Celeste/Player.cs:812-816`).
    #[test]
    fn a_room_camera_offset_shifts_the_unclamped_camera_target() {
        let mut doc = seam_map();
        // Bounds chosen so the spawn anchor plus the offset stays inside the clamp range on both axes.
        doc.rooms[0].bounds = RectDef {
            x: -320.0,
            y: -184.0,
            w: 640.0,
            h: 400.0,
        };
        doc.rooms[0].camera_offset_x = 1.0;
        doc.rooms[0].camera_offset_y = 2.0;
        let session = Session::from_doc(doc, "test");
        let service = GameService::new(session, None, None, None);
        let room = &service.session.doc.rooms[0];
        assert_eq!(
            room.camera_offset_px(),
            Vec2::from_f32s(48.0, 64.0),
            "(48, 32) * (cameraOffsetX, cameraOffsetY) (references/Celeste.exe.cs.d/Celeste/Level.cs:437-439)"
        );
        // The top-left target (-112, -58) + (48, 64) = (-64, 6) sits inside the clamp box
        // x [-320, 0] / y [-184, 36], so the offset survives unchanged.
        let anchor = Vec2::from_f32s(48.0, 32.0);
        let target = GameService::camera_target_center(
            room,
            anchor,
            room.camera_offset_px(),
            None,
            (Fx::zero(), Fx::zero(), Fx::zero(), Fx::zero()),
        );
        let expected = anchor + Vec2::from_f32s(48.0, 64.0);
        assert_eq!(
            target, expected,
            "anchor - (160,90) + offset + (160,90) = anchor + offset, unclamped \
             (references/Celeste.exe.cs.d/Celeste/Player.cs:812-816)"
        );
    }

    /// C3: a `cameraOffsetTrigger` replaces `Level.CameraOffset` while the player is inside it
    /// (`references/Celeste.exe.cs.d/Celeste/CameraOffsetTrigger.cs:12-20`), and a
    /// `cameraTargetTrigger` blends the target toward `Nodes[0] - (160, 90)`
    /// (`references/Celeste.exe.cs.d/Celeste/CameraTargetTrigger.cs:24-40`).
    /// `CameraAdvanceTargetTrigger` drives the anchor **per axis**.
    ///
    /// `references/Celeste.exe.cs.d/Celeste/CameraAdvanceTargetTrigger.cs:29-34` sets
    /// `CameraAnchorLerp.X` and `.Y` from separate `lerpStrengthX` / `lerpStrengthY` and
    /// separate position modes, so a trigger can move the camera on one axis only.
    #[test]
    fn an_advance_target_drives_only_the_axis_it_has_strength_for() {
        let mut doc = seam_map();
        doc.rooms[0].bounds = RectDef {
            x: 0.0,
            y: 0.0,
            w: 640.0,
            h: 368.0,
        };
        doc.rooms[0].triggers = vec![releste_map::TriggerData {
            kind: "cameraAdvanceTargetTrigger".into(),
            x: 0.0,
            y: 0.0,
            width: 320.0,
            height: 184.0,
            properties: [
                ("lerpStrengthX".to_string(), "1".to_string()),
                ("lerpStrengthY".to_string(), "0".to_string()),
            ]
            .into_iter()
            .collect(),
            nodes: vec![(400.0, 200.0)],
        }];
        let session = Session::from_doc(doc, "test");
        let service = GameService::new(session, None, None, None);
        let room = &service.session.doc.rooms[0];
        let pos = service.player.pos;
        let anchor = GameService::camera_anchor_at(&service.session, room, pos)
            .expect("the spawn sits inside the trigger");
        assert_eq!(anchor.lerp.x, Fx::one(), "the X axis is fully driven");
        assert_eq!(anchor.lerp.y, Fx::zero(), "the Y axis is untouched");
    }

    #[test]
    fn camera_triggers_change_the_target_inside_their_box() {
        let mut doc = seam_map();
        doc.rooms[0].bounds = RectDef {
            x: 0.0,
            y: 0.0,
            w: 640.0,
            h: 368.0,
        };
        doc.rooms[0].camera_offset_x = 1.0;
        doc.rooms[0].triggers = vec![
            releste_map::TriggerData {
                kind: "cameraOffsetTrigger".into(),
                x: 0.0,
                y: 0.0,
                width: 320.0,
                height: 184.0,
                properties: [
                    ("cameraX".to_string(), "-2".to_string()),
                    ("cameraY".to_string(), "1".to_string()),
                ]
                .into_iter()
                .collect(),
                nodes: Vec::new(),
            },
            releste_map::TriggerData {
                kind: "cameraTargetTrigger".into(),
                x: 0.0,
                y: 0.0,
                width: 320.0,
                height: 184.0,
                properties: [
                    ("lerpStrength".to_string(), "1".to_string()),
                    ("xOnly".to_string(), "true".to_string()),
                ]
                .into_iter()
                .collect(),
                nodes: vec![(400.0, 200.0)],
            },
        ];
        let session = Session::from_doc(doc, "test");
        let service = GameService::new(session, None, None, None);
        let room = &service.session.doc.rooms[0];
        let pos = service.player.pos;
        assert!(
            GameService::player_in_trigger(pos, room, &room.triggers[0]),
            "the spawn must sit inside both triggers"
        );
        assert_eq!(
            GameService::camera_offset_at(room, pos),
            Some(Vec2::from_f32s(-96.0, 32.0)),
            "(cameraX, cameraY) * (48, 32) (references/Celeste.exe.cs.d/Celeste/CameraOffsetTrigger.cs:12-15)"
        );
        let anchor = GameService::camera_anchor_at(&service.session, room, pos)
            .expect("camera target trigger");
        assert_eq!(
            anchor.lerp,
            Vec2::new(Fx::one(), Fx::one()),
            "lerpStrength 1 with NoEffect position mode sets both axes"
        );
        assert!(anchor.ignore_y, "xOnly sets CameraAnchorIgnoreY");
        assert!(!anchor.ignore_x, "xOnly leaves CameraAnchorIgnoreX false");
        assert_eq!(
            anchor.target,
            Vec2::from_f32s(400.0 - BASE_WIDTH * 0.5, 200.0 - BASE_HEIGHT * 0.5),
            "Nodes[0] - (320, 180) * 0.5 (references/Celeste.exe.cs.d/Celeste/CameraTargetTrigger.cs:24)"
        );
    }

    /// `Level.CameraOffset` is **latched**: `CameraOffsetTrigger` overrides it on `OnEnter`
    /// and vanilla has no `OnLeave`, so the value survives after the player leaves the box
    /// (`references/Celeste.exe.cs.d/Celeste/CameraOffsetTrigger.cs:17-20`, overlap bookkeeping at
    /// `references/Celeste.exe.cs.d/Celeste/Player.cs:1861-1882`); entering a new room reloads the level and
    /// re-assigns the offset from that room's data
    /// (`references/Celeste.exe.cs.d/Celeste/Level.cs:437-439`).
    #[test]
    fn a_camera_offset_trigger_latches_past_its_box() {
        let mut doc = seam_map();
        // Widen lvl_a so a -96px offset keeps the target inside the clamp box.
        doc.rooms[0].bounds = RectDef {
            x: -320.0,
            y: 0.0,
            w: 640.0,
            h: 184.0,
        };
        doc.rooms[0].entities = vec![EntityData::new(
            "player",
            releste_world::EntityId::new(1),
            336.0,
            176.0,
        )];
        doc.rooms[1].bounds = RectDef {
            x: 320.0,
            y: 0.0,
            w: 320.0,
            h: 184.0,
        };
        doc.rooms[0].triggers = vec![releste_map::TriggerData {
            kind: "cameraOffsetTrigger".into(),
            x: 320.0,
            y: 0.0,
            width: 32.0,
            height: 184.0,
            properties: [("cameraX".to_string(), "-2".to_string())]
                .into_iter()
                .collect(),
            nodes: Vec::new(),
        }];
        let session = Session::from_doc(doc, "test");
        let mut service = GameService::new(session, None, None, None);
        assert!(service.camera_offset.is_none(), "no trigger has fired yet");

        // The player hitbox sits inside the trigger (spawn x = 336 - 4 = 332..340, box 320..352).
        service.update_camera_offset_triggers();
        assert_eq!(
            service.camera_offset,
            Some(Vec2::from_f32s(-96.0, 0.0)),
            "OnEnter assigns (cameraX * 48, cameraY * 32) to Level.CameraOffset"
        );

        // Walk away from the box: vanilla never restores the room offset, so the latch holds.
        service.player.pos.x = Fx::from_f32(100.0);
        service.update_camera_offset_triggers();
        assert_eq!(
            service.camera_offset,
            Some(Vec2::from_f32s(-96.0, 0.0)),
            "the offset survives leaving the trigger (there is no OnLeave)"
        );

        // Re-entering the world-space box (origin -320 + local 320 = world 0..32) re-arms the
        // overlap set, which is what gates the one-per-start `OnEnter`.
        service.player.pos.x = Fx::from_f32(12.0);
        service.update_camera_offset_triggers();
        assert!(
            service.camera_offset_inside.contains(&0),
            "the trigger overlap must be tracked per tick"
        );

        // A room switch reloads the level: the latched value is dropped with the old room.
        service.start_transition("lvl_b".to_string(), (1.0, 0.0));
        assert_eq!(
            service.camera_offset, None,
            "LoadLevel re-assigns CameraOffset"
        );
        assert!(service.camera_offset_inside.is_empty());
    }

    /// T6: `disableDownTransition` blocks the downward exit
    /// (`references/Celeste.exe.cs.d/Celeste/LevelData.cs:203`,
    /// `references/Celeste.exe.cs.d/Celeste/Level.cs:2800-2806`).
    #[test]
    fn disable_down_transition_blocks_the_downward_exit() {
        let player = EntityData::new("player", releste_world::EntityId::new(1), 16.0, 176.0);
        let room = |name: &str, y: f32, disable: bool| releste_map::Room {
            name: name.into(),
            bounds: RectDef {
                x: 0.0,
                y,
                w: 320.0,
                h: 184.0,
            },
            bg: Tileset::new("Test", 40, 23),
            entities: vec![player.clone()],
            triggers: Vec::new(),
            script: None,
            disable_down_transition: disable,
            ..Default::default()
        };
        let doc = releste_map::MapDocument {
            area: "test".into(),
            rooms: vec![room("lvl_a", 0.0, true), room("lvl_b", 184.0, false)],
            sync_rules: Vec::new(),
            ..Default::default()
        };
        let session = Session::from_doc(doc, "test");
        let mut service = GameService::new(session, None, None, None);
        for _ in 0..120 {
            service.simulate_tick();
            if service.transition.is_some() {
                break;
            }
        }
        assert!(
            service.transition.is_none(),
            "disableDownTransition must block the exit (references/Celeste.exe.cs.d/Celeste/Level.cs:2800-2806)"
        );
        assert_eq!(service.current_room, "lvl_a");

        // The same fall with the flag cleared must enter the lower room. A fresh service is
        // used because the blocked player keeps falling and ends up clamped at the bottom of
        // the lower room, which is not the situation this branch is about.
        let doc = releste_map::MapDocument {
            area: "test".into(),
            rooms: vec![room("lvl_a", 0.0, false), room("lvl_b", 184.0, false)],
            sync_rules: Vec::new(),
            ..Default::default()
        };
        let session = Session::from_doc(doc, "test");
        let mut service = GameService::new(session, None, None, None);
        for _ in 0..240 {
            service.simulate_tick();
            if service.transition.is_some() {
                break;
            }
        }
        assert!(
            service.transition.is_some(),
            "without the flag the downward exit is allowed"
        );
        assert_eq!(service.current_room, "lvl_b");
    }

    /// T7: a room without any spawn is a vanilla *dummy* room and can never be entered
    /// (`references/Celeste.exe.cs.d/Celeste/LevelData.cs:318`,
    /// `references/Celeste.exe.cs.d/Celeste/MapData.cs:92-99`).
    #[test]
    fn dummy_rooms_are_rejected_as_transition_targets() {
        let mut tiles = Tileset::new("Test", 40, 23);
        for x in 0..40 {
            tiles.set(x, 22, 1);
        }
        let player = EntityData::new("player", releste_world::EntityId::new(1), 16.0, 176.0);
        let room = |name: &str, x: f32, spawn: bool| releste_map::Room {
            name: name.into(),
            bounds: RectDef {
                x,
                y: 0.0,
                w: 320.0,
                h: 184.0,
            },
            tiles: tiles.clone(),
            bg: Tileset::new("Test", 40, 23),
            entities: if spawn {
                vec![player.clone()]
            } else {
                Vec::new()
            },
            triggers: Vec::new(),
            script: None,
            ..Default::default()
        };
        let doc = releste_map::MapDocument {
            area: "test".into(),
            rooms: vec![room("lvl_a", 0.0, true), room("lvl_b", 320.0, false)],
            sync_rules: Vec::new(),
            ..Default::default()
        };
        let session = Session::from_doc(doc, "test");
        let mut service = GameService::new(session, None, None, None);
        assert!(service.session.doc.rooms[1].is_dummy());
        service.input.right = true;
        for _ in 0..240 {
            service.simulate_tick();
            assert!(
                service.transition.is_none(),
                "a dummy room is never a transition target (references/Celeste.exe.cs.d/Celeste/MapData.cs:97)"
            );
            assert_eq!(service.current_room, "lvl_a");
        }
        assert!(
            service.player.pos.x.to_f32() <= 320.0 - PLAYER_W,
            "the player stays inside lvl_a, got {}",
            service.player.pos.x.to_f32()
        );
    }
}
