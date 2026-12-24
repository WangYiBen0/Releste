//! Port of references/Celeste.exe.cs.d/Celeste/Pico8/Emulator.cs.
//!
//! Owns the 128x128 framebuffer, boot sequence, input/pause/audio host, and the
//! screen-space presentation (console background + framebuffer + pause overlay).
//! Simulation logic lives in super::classic::Classic.
//!
//! The host state is a separate struct owned by Emulator so Classic::update/draw
//! can borrow the host mutably without conflicting with the framebuffer or game.

use anyhow::Result;
use releste_audio::{AudioRequest, SoundPriority};
use releste_math::Vec2;
use releste_render::lighting::Lighting;
use releste_render::{Camera, GpuRenderer, Layer, SpriteAtlas, SpriteBatch, SpriteDraw};
use tracing::warn;
use winit::keyboard::KeyCode;

use crate::pico8::classic::Classic;
use crate::pico8::data::{FRAMEBUFFER, SCREEN_SCALE, TILEMAP_HEX, boot};
use crate::pico8::draw::{Framebuffer, PicoAtlas};
use crate::settings::ScreenShake;
use crate::sprites::group_id;

/// Framebuffer texture id reserved in the GPU renderer (above the atlas groups).
pub const PICO8_TEXTURE_ID: u32 = 0x7000_0000;
/// Console background atlas sprite.
pub const CONSOLE_BG: &str = r"pico8\consolebg";
/// Vanilla 1920x1080 virtual viewport; the engine base screen is 320x180 (1/6).
const BASE_W: f32 = 320.0;
const BASE_H: f32 = 180.0;
/// Emulator.Render (Emulator.cs:341-353): 128*6=768 centered in 1920x1080.
const SCREEN_X: f32 = ((1920 - FRAMEBUFFER * SCREEN_SCALE) / 2 / SCREEN_SCALE) as f32;
const SCREEN_Y: f32 = ((1080 - FRAMEBUFFER * SCREEN_SCALE) / 2 / SCREEN_SCALE) as f32;
/// pauseFade targets 0.75 (Emulator.cs:186).
const PAUSE_FADE_TARGET: f32 = 0.75;
/// pauseFade approach speed (Emulator.cs:186).
const PAUSE_FADE_SPEED: f32 = 6.0;
/// gameDelay on unpause (Emulator.cs:415).
const UNPAUSE_DELAY: f32 = 0.1;

/// music(index) mapping (Emulator.cs:430-450).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MusicIndex {
    None,
    Level, // 0
    Mus03, // 10
    Mus02, // 20
    Sfx61, // 30
    Title, // 40
}

/// Host surface handed to Classic (mirrors Emulator helper methods).
pub trait Host {
    fn rnd(&mut self, max: f32) -> f32;
    fn btn(&self, index: i32) -> bool;
    fn dash_dir_x(&self, facing: i32) -> i32;
    fn dash_dir_y(&self, facing: i32) -> i32;
    fn sin(&self, a: f32) -> f32;
    fn cos(&self, a: f32) -> f32;
    fn sfx(&mut self, num: i32);
    fn music(&mut self, index: MusicIndex);
    fn mget(&self, tx: i32, ty: i32) -> u8;
    fn tilemap(&self) -> &[u8];
    fn camera(&mut self, x: f32, y: f32);
    fn screen_shake(&self) -> ScreenShake;
}

/// Input snapshot collected from the engine key state.
#[derive(Debug, Clone, Copy, Default)]
pub struct PicoInput {
    pub left: bool,
    pub right: bool,
    pub up: bool,
    pub down: bool,
    pub jump: bool,
    pub dash: bool,
    pub pause: bool,
    pub esc: bool,
    pub confirm: bool,
}

/// The three pause menu rows (Emulator.CreatePauseMenu, Emulator.cs:361-428).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PauseChoice {
    Continue,
    Restart,
    Quit,
}

/// Audio sink, so the console can be driven by the real AudioManager or a no-op in tests.
pub trait AudioSink {
    fn request(&mut self, req: AudioRequest);
    fn stop_gameplay_sfx(&mut self);
    fn play_ambience(&mut self, event: &str);
}

/// No-op audio sink used in headless tests.
#[derive(Debug, Default)]
pub struct SilentAudio;

impl AudioSink for SilentAudio {
    fn request(&mut self, _req: AudioRequest) {}
    fn stop_gameplay_sfx(&mut self) {}
    fn play_ambience(&mut self, _event: &str) {}
}

/// The input/audio/RNG/camera state that Classic borrows through [`Host`].
pub struct RuntimeHost<A: AudioSink> {
    tilemap: [u8; 8192],
    offset_x: f32,
    offset_y: f32,
    rng: u64,
    input: PicoInput,
    audio: A,
    screen_shake: ScreenShake,
    sfx_enabled: bool,
}

impl<A: AudioSink> RuntimeHost<A> {
    fn new(audio: A) -> Self {
        Self {
            tilemap: decode_tilemap(),
            offset_x: 0.0,
            offset_y: 0.0,
            rng: 0x9E37_79B9_7F4A_7C15,
            input: PicoInput::default(),
            audio,
            screen_shake: ScreenShake::Full,
            sfx_enabled: true,
        }
    }

    fn next_rand(&mut self, limit: usize) -> i32 {
        self.rng = self
            .rng
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.rng >> 33) as usize % limit) as i32
    }

    /// aimVector (Emulator.cs:507-537): 8-way cardinal/diagonal snap.
    fn aim_vector(&self, facing: i32) -> (f32, f32) {
        let mut x: f32 = 0.0;
        let mut y: f32 = 0.0;
        if self.input.left {
            x -= 1.0;
        }
        if self.input.right {
            x += 1.0;
        }
        if self.input.up {
            y -= 1.0;
        }
        if self.input.down {
            y += 1.0;
        }
        if x == 0.0 && y == 0.0 {
            return (facing as f32, 0.0);
        }
        let angle = y.atan2(x);
        let tol = std::f32::consts::FRAC_PI_8 - if angle < 0.0 { 0.08726646 } else { 0.0 };
        let step = std::f32::consts::FRAC_PI_4;
        let snapped = (angle / step).round() * step;
        if (angle - snapped).abs() <= tol {
            (snapped.cos(), snapped.sin())
        } else {
            let sx = if x > 0.0 {
                1.0
            } else if x < 0.0 {
                -1.0
            } else {
                0.0
            };
            let sy = if y > 0.0 {
                1.0
            } else if y < 0.0 {
                -1.0
            } else {
                0.0
            };
            (sx, sy)
        }
    }
}

impl<A: AudioSink> Host for RuntimeHost<A> {
    /// Calc.Random.NextFloat(max) (Emulator.cs:459-461).
    fn rnd(&mut self, max: f32) -> f32 {
        self.rng = self
            .rng
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let f = ((self.rng >> 40) as f32) / ((1u32 << 24) as f32);
        f * max
    }

    /// btn(index) (Emulator.cs:491-505).
    fn btn(&self, index: i32) -> bool {
        match index {
            0 => self.input.left,
            1 => self.input.right,
            2 => self.input.up,
            3 => self.input.down,
            4 => self.input.jump,
            5 => self.input.dash,
            _ => false,
        }
    }

    fn dash_dir_x(&self, facing: i32) -> i32 {
        let dir = self.aim_vector(facing);
        if dir.0 > f32::EPSILON {
            1
        } else if dir.0 < -f32::EPSILON {
            -1
        } else {
            0
        }
    }

    fn dash_dir_y(&self, facing: i32) -> i32 {
        let dir = self.aim_vector(facing);
        if dir.1 > f32::EPSILON {
            1
        } else if dir.1 < -f32::EPSILON {
            -1
        } else {
            0
        }
    }

    /// sin(a) = Math.Sin((1 - a) * 2 * pi) (Emulator.cs:471-473).
    fn sin(&self, a: f32) -> f32 {
        ((1.0 - a) * std::f32::consts::TAU).sin()
    }

    /// cos(a) = Math.Sin((1 - a) * 2 * pi + pi/2) (Emulator.cs:475-477).
    fn cos(&self, a: f32) -> f32 {
        ((1.0 - a) * std::f32::consts::TAU + std::f32::consts::FRAC_PI_2).sin()
    }

    /// sfx(num) (Emulator.cs:452-454).
    fn sfx(&mut self, num: i32) {
        if !self.sfx_enabled {
            return;
        }
        self.audio.request(AudioRequest::play_sfx(
            format!("event:/classic/sfx{num}"),
            1.0,
            SoundPriority::Normal,
        ));
    }

    /// music(index) (Emulator.cs:430-450).
    fn music(&mut self, index: MusicIndex) {
        let event = match index {
            MusicIndex::None => {
                self.audio
                    .request(AudioRequest::StopMusic { allow_fade: true });
                return;
            }
            MusicIndex::Level => "event:/classic/pico8_mus_01",
            MusicIndex::Mus03 => "event:/classic/pico8_mus_03",
            MusicIndex::Mus02 => "event:/classic/pico8_mus_02",
            MusicIndex::Sfx61 => "event:/classic/sfx61",
            MusicIndex::Title => "event:/classic/pico8_mus_00",
        };
        self.audio.request(AudioRequest::play_music(event, 1.0));
    }

    /// mget(tx, ty) (Emulator.cs:567-570).
    fn mget(&self, tx: i32, ty: i32) -> u8 {
        if !(0..128).contains(&tx) || !(0..64).contains(&ty) {
            0
        } else {
            self.tilemap[(ty as usize) * 128 + tx as usize]
        }
    }

    fn tilemap(&self) -> &[u8] {
        &self.tilemap
    }

    /// camera(x, y) (Emulator.cs:586-592).
    fn camera(&mut self, x: f32, y: f32) {
        self.offset_x = x.round();
        self.offset_y = y.round();
    }

    fn screen_shake(&self) -> ScreenShake {
        self.screen_shake
    }
}

/// The PICO-8 virtual console.
pub struct Emulator<A: AudioSink> {
    pub fb: Framebuffer,
    art: Option<PicoAtlas>,
    host: RuntimeHost<A>,
    pub game: Option<Classic>,
    game_frame: i64,
    game_active: bool,
    game_delay: f32,
    boot_level: (i32, i32),
    pub leaving: bool,
    skip_frame: bool,
    pause_menu: Option<usize>,
    pause_fade: f32,
    mirror: bool,
}

impl<A: AudioSink> Emulator<A> {
    /// Emulator constructor (Emulator.cs:99-141).
    pub fn new(boot_level: Option<(i32, i32)>, audio: A) -> Self {
        let mut e = Self {
            fb: Framebuffer::default(),
            art: None,
            host: RuntimeHost::new(audio),
            game: None,
            game_frame: 0,
            game_active: true,
            game_delay: 0.0,
            boot_level: boot_level.unwrap_or((0, 0)),
            leaving: false,
            skip_frame: true,
            pause_menu: None,
            pause_fade: 0.0,
            mirror: false,
        };
        e.reset_screen();
        e.host.music(MusicIndex::None);
        e.host
            .audio
            .play_ambience("event:/env/amb/03_pico8_closeup");
        e
    }

    pub fn with_art(mut self, atlas: &SpriteAtlas) -> Result<Self> {
        self.art = Some(PicoAtlas::load(atlas)?);
        Ok(self)
    }

    pub fn set_mirror(&mut self, mirror: bool) {
        self.mirror = mirror;
    }

    pub fn set_screen_shake(&mut self, shake: ScreenShake) {
        self.host.screen_shake = shake;
    }

    pub fn set_input(&mut self, input: PicoInput) {
        self.host.input = input;
    }

    pub fn pause_choice(&self) -> Option<PauseChoice> {
        self.pause_menu.map(|i| match i {
            0 => PauseChoice::Continue,
            1 => PauseChoice::Restart,
            _ => PauseChoice::Quit,
        })
    }

    /// End (Emulator.cs:151-159).
    pub fn end(&mut self) {
        self.host.audio.stop_gameplay_sfx();
        self.host
            .audio
            .request(AudioRequest::StopAmbience { allow_fade: false });
    }

    /// ResetScreen (Emulator.cs:163-175).
    pub fn reset_screen(&mut self) {
        self.fb.clear_screen();
    }

    /// Emulator.Update (Emulator.cs:177-336).
    pub fn update(&mut self, dt: f32) {
        if self.pause_menu.is_some() {
            self.update_pause_menu();
        } else if !self.leaving && (self.host.input.pause || self.host.input.esc) {
            self.create_pause_menu();
        }
        let target = if self.pause_menu.is_some() {
            PAUSE_FADE_TARGET
        } else {
            0.0
        };
        self.pause_fade = approach(self.pause_fade, target, dt * PAUSE_FADE_SPEED);
        self.skip_frame = !self.skip_frame;
        if self.skip_frame {
            return;
        }
        self.game_delay -= dt;
        if !self.game_active || self.game_delay > 0.0 {
            return;
        }
        if self.game.is_none() {
            self.update_boot();
            return;
        }
        self.game_frame += 1;
        self.game.as_mut().expect("checked").update(&mut self.host);
        if self.game.as_ref().expect("checked").freeze > 0 {
            return;
        }
        self.fb.clear_color(0);
        let (ox, oy) = (self.host.offset_x, self.host.offset_y);
        self.host.camera(-ox, -oy);
        if let Some(art) = self.art.as_ref() {
            self.game
                .as_mut()
                .expect("checked")
                .draw(&mut self.fb, art, &mut self.host);
        }
    }

    /// Boot stripe/checker/noise/smear/logo sequence (Emulator.cs:194-303).
    fn update_boot(&mut self) {
        self.game_frame += 1;
        let num = self.game_frame - boot::FRAME_OFFSET;
        match num {
            boot::STRIPES => {
                for i in 0..FRAMEBUFFER {
                    let mut j = 2;
                    while j < FRAMEBUFFER {
                        let c = self.host.next_rand(4) + (i as f32 / 32.0) as i32;
                        self.fb.pixels[j * FRAMEBUFFER + i] = c as u8;
                        j += 8;
                    }
                }
            }
            boot::CHECKER => {
                let mut k = 0;
                while k < FRAMEBUFFER {
                    let mut l = 0;
                    while l < FRAMEBUFFER {
                        self.fb.pixels[l * FRAMEBUFFER + k] = (6 + (((l + k) / 8) & 7)) as u8;
                        l += 4;
                    }
                    k += 2;
                }
            }
            boot::NOISE => {
                let mut m = 0;
                while m < FRAMEBUFFER {
                    let mut n = 2;
                    while n < FRAMEBUFFER {
                        self.fb.pixels[n * FRAMEBUFFER + m] = (10 + self.host.next_rand(4)) as u8;
                        n += 4;
                    }
                    m += 3;
                }
            }
            boot::SMEAR => {
                for row in 0..FRAMEBUFFER {
                    let mut col = 1;
                    while col < FRAMEBUFFER - 1 {
                        self.fb.pixels[row * FRAMEBUFFER + col] =
                            self.fb.pixels[row * FRAMEBUFFER + col + 1];
                        col += 2;
                    }
                }
            }
            boot::SCANLINES => {
                for row in 0..FRAMEBUFFER {
                    if (row & 3) > 0 {
                        for col in 0..FRAMEBUFFER {
                            self.fb.pixels[row * FRAMEBUFFER + col] = 0;
                        }
                    }
                }
            }
            boot::CLEAR => self.fb.clear_color(0),
            boot::LOGO | boot::VERSION | boot::BOOTING_TEXT => {
                if num == boot::BOOT_SFX {
                    self.host.audio.request(AudioRequest::play_sfx(
                        "event:/classic/pico8_boot",
                        1.0,
                        SoundPriority::Normal,
                    ));
                }
                self.fb.clear_color(0);
                if let Some(art) = self.art.as_ref() {
                    self.fb.blit_logo(art, 1, 1);
                    if num >= boot::VERSION {
                        self.fb.print(art, "pico-8 0.1.9B", 1.0, 18.0, 6);
                    }
                    if num >= boot::BOOTING_TEXT {
                        self.fb
                            .print(art, "(c) 2014-16 lexaloffle games llp", 1.0, 24.0, 6);
                        self.fb.print(art, "booting cartridge..", 1.0, 36.0, 6);
                    }
                }
            }
            boot::START_GAME => {
                self.game_frame = 0;
                let mut game = Classic::new(&mut self.host);
                if self.boot_level != (0, 0) {
                    let (x, y) = self.boot_level;
                    game.load_room(x, y, &mut self.host);
                }
                self.game = Some(game);
            }
            _ => {}
        }
    }

    /// CreatePauseMenu (Emulator.cs:361-428).
    fn create_pause_menu(&mut self) {
        self.host.audio.request(AudioRequest::play_sfx(
            "event:/ui/game/pause",
            1.0,
            SoundPriority::Normal,
        ));
        self.pause_menu = Some(0);
        self.game_active = false;
    }

    pub fn pause_menu_move(&mut self, delta: i32) {
        if let Some(choice) = self.pause_menu {
            self.pause_menu = Some((choice as i32 + delta).rem_euclid(3) as usize);
        }
    }

    pub fn pause_menu_confirm(&mut self) {
        let Some(choice) = self.pause_menu else {
            return;
        };
        match choice {
            0 => self.resume(),
            1 => self.restart(),
            _ => self.quit(),
        }
    }

    /// Cancel/ESC/Pause handler (Emulator.cs:416-421).
    pub fn pause_menu_cancel(&mut self) {
        self.resume();
    }

    fn resume(&mut self) {
        self.pause_menu = None;
        self.game_delay = UNPAUSE_DELAY;
        self.game_active = true;
    }

    fn restart(&mut self) {
        self.pause_menu = None;
        self.host.music(MusicIndex::None);
        self.host.audio.stop_gameplay_sfx();
        self.reset_screen();
        self.game = None;
        self.game_frame = 0;
        self.game_active = true;
        self.game_delay = 0.0;
    }

    fn quit(&mut self) {
        self.leaving = true;
        self.game_active = false;
        self.pause_menu = None;
        self.host.music(MusicIndex::None);
        self.host.audio.stop_gameplay_sfx();
        self.end();
    }

    fn update_pause_menu(&mut self) {
        if self.host.input.down {
            self.pause_menu_move(1);
        } else if self.host.input.up {
            self.pause_menu_move(-1);
        } else if self.host.input.confirm {
            self.pause_menu_confirm();
        } else if self.host.input.pause || self.host.input.esc {
            self.pause_menu_cancel();
        }
    }

    /// Emulator.Render (Emulator.cs:338-359).
    pub fn render(
        &self,
        gpu: &mut GpuRenderer,
        batch: &mut SpriteBatch,
        camera: &Camera,
        atlas: &SpriteAtlas,
    ) {
        let rgba = self.fb.to_rgba();
        let _ = gpu.upload_rgba(
            PICO8_TEXTURE_ID,
            FRAMEBUFFER as u32,
            FRAMEBUFFER as u32,
            &rgba,
        );
        batch.begin();
        if let Some((group, sprite)) = atlas.sprite(CONSOLE_BG) {
            let atlas_id = group_id(atlas, group);
            if let Some((w, h)) = gpu.texture_size(atlas_id) {
                let uv = GpuRenderer::uv_for_sprite(sprite, Vec2::from_f32s(w as f32, h as f32));
                let _ = batch.push(
                    SpriteDraw::new(atlas_id, Vec2::ZERO, Vec2::from_f32s(BASE_W, BASE_H), uv)
                        .with_screen(true)
                        .with_layer(Layer::Ui.value()),
                );
            }
        }
        let pos = Vec2::from_f32s(SCREEN_X, SCREEN_Y);
        let size = Vec2::from_f32s(FRAMEBUFFER as f32, FRAMEBUFFER as f32);
        let _ = batch.push(
            SpriteDraw::new(PICO8_TEXTURE_ID, pos, size, ((0.0, 0.0), (1.0, 1.0)))
                .with_screen(true)
                .with_layer(Layer::Ui.value() + 1)
                .with_flip_x(self.mirror),
        );
        if self.pause_fade > 0.0 {
            let shade = [0.0, 0.0, 0.0, self.pause_fade];
            let _ = batch.push(
                SpriteDraw::new(
                    PICO8_TEXTURE_ID,
                    Vec2::from_f32s(-1.0, -1.0),
                    Vec2::from_f32s(BASE_W + 2.0, BASE_H + 2.0),
                    ((0.0, 0.0), (0.0, 0.0)),
                )
                .with_screen(true)
                .with_layer(Layer::Ui.value() + 2)
                .with_color(shade),
            );
        }
        batch.sort();
        let _ = gpu.render(batch, camera, &Lighting::none());
    }
}

/// Calc.Approach used by pauseFade (Emulator.cs:186).
fn approach(val: f32, target: f32, max_delta: f32) -> f32 {
    if val < target {
        (val + max_delta).min(target)
    } else {
        (val - max_delta).max(target)
    }
}

/// Decode the 128x64 tilemap hex (Emulator.cs:113-123).
pub fn decode_tilemap() -> [u8; 8192] {
    let clean: String = TILEMAP_HEX.chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = clean.as_bytes();
    let mut out = [0u8; 8192];
    let mut k = 0;
    while k + 1 < bytes.len() && k / 2 < out.len() {
        let a = bytes[k] as char;
        let b = bytes[k + 1] as char;
        let s = if k < bytes.len() / 2 {
            format!("{a}{b}")
        } else {
            format!("{b}{a}")
        };
        out[k / 2] = u8::from_str_radix(&s, 16).unwrap_or(0);
        k += 2;
    }
    out
}

/// Audio sink owned by the console session.
///
/// The console runs on its own `AudioManager` instance so it does not have to
/// borrow the main [`crate::service::GameService`] (which the simulation owns).
pub struct PicoAudio {
    audio: Option<releste_audio::AudioManager>,
}

impl PicoAudio {
    /// Wrap an audio manager; `None` keeps the console silent.
    pub fn new(audio: Option<releste_audio::AudioManager>) -> Self {
        Self { audio }
    }
}

impl AudioSink for PicoAudio {
    fn request(&mut self, req: AudioRequest) {
        if let Some(audio) = self.audio.as_mut()
            && let Err(error) = audio.request(req)
        {
            warn!(%error, "pico8 audio request failed");
        }
    }
    fn stop_gameplay_sfx(&mut self) {
        self.request(AudioRequest::StopAll);
    }
    fn play_ambience(&mut self, event: &str) {
        self.request(AudioRequest::PlayAmbience {
            event: event.to_string(),
            volume: 1.0,
        });
    }
}

/// Key translation from the engine key set to PicoInput.
pub fn input_from_keys(
    keys: &crate::player::Input,
    pause: bool,
    esc: bool,
    confirm: bool,
    up: bool,
    down: bool,
) -> PicoInput {
    PicoInput {
        left: keys.left,
        right: keys.right,
        up: keys.up || up,
        down: keys.down || down,
        jump: keys.jump,
        dash: keys.dash,
        pause,
        esc,
        confirm,
    }
}

/// Physical key code used by the PICO-8 pause menu (vanilla Input.Pause/ESC).
pub fn is_pause_key(code: KeyCode) -> bool {
    matches!(code, KeyCode::Escape | KeyCode::Enter)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tilemap_has_expected_size() {
        let map = decode_tilemap();
        assert_eq!(map.len(), 8192);
        // The first tile is 0x23 (the vanilla tilemap starts with solid wall tiles).
        assert_eq!(map[0], 0x23);
    }

    #[test]
    fn boot_reaches_classic_game() {
        let mut emu = Emulator::new(None, SilentAudio);
        for _ in 0..400 {
            emu.update(1.0 / 60.0);
        }
        assert!(emu.game.is_some());
    }

    #[test]
    fn pause_menu_cycles_and_resumes() {
        let mut emu = Emulator::new(None, SilentAudio);
        emu.set_input(PicoInput {
            pause: true,
            ..Default::default()
        });
        emu.update(1.0 / 60.0);
        assert_eq!(emu.pause_choice(), Some(PauseChoice::Continue));
        emu.pause_menu_move(1);
        assert_eq!(emu.pause_choice(), Some(PauseChoice::Restart));
        emu.pause_menu_cancel();
        assert_eq!(emu.pause_choice(), None);
        assert!(emu.game_active);
    }
}
