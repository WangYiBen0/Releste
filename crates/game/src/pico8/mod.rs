//! Celeste PICO-8 virtual console (port of `references/Celeste.exe.cs.d/Celeste/Pico8/`).
//!
//! `data.rs` holds the cartridge presentation data, `draw.rs` the 128x128
//! palette-indexed framebuffer and draw primitives, `classic.rs` the Classic.cs game
//! logic, and `emulator.rs` the boot/input/pause/audio host and presentation.
//
// This is a faithful port of the PICO-8 cartridge: the full API surface
// (presentation constants, audio/test helpers, settings accessors and a few
// Classic entity methods) is retained so the port can be audited line by line
// against `references/Celeste.exe.cs.d/Celeste/Pico8/`, even when a given item
// is not exercised by the current console integration.
#![allow(dead_code)]

pub mod classic;
pub mod data;
pub mod draw;
pub mod emulator;

use anyhow::Result;
use releste_audio::AudioManager;
use releste_render::{Camera, GpuRenderer, SpriteAtlas, SpriteBatch};
use winit::keyboard::KeyCode;

use crate::player::Input;
use crate::settings::ScreenShake;
use emulator::Emulator;
use emulator::PicoAudio;

/// Which PICO-8 scene is currently active in `GameApp`.
pub struct Pico8Session {
    pub emulator: Emulator<PicoAudio>,
    pub pause_overlay: bool,
    pub mirror: bool,
    pub screen_shake: ScreenShake,
    /// Set when the pause menu's Quit row was confirmed.
    pub leaving: bool,
    /// Pressed keys from the previous tick, used for edge detection.
    prev_pressed: std::collections::HashSet<KeyCode>,
}

impl Pico8Session {
    /// Construct a console session from the loaded atlas, input and audio state.
    pub fn new(
        atlas: &SpriteAtlas,
        boot_level: Option<(i32, i32)>,
        audio: Option<AudioManager>,
        mirror: bool,
        screen_shake: ScreenShake,
    ) -> Result<Self> {
        let sink = PicoAudio::new(audio);
        let mut emulator: Emulator<PicoAudio> = Emulator::new(boot_level, sink).with_art(atlas)?;
        emulator.set_mirror(mirror);
        emulator.set_screen_shake(screen_shake);
        Ok(Self {
            emulator,
            pause_overlay: false,
            mirror,
            screen_shake,
            leaving: false,
            prev_pressed: std::collections::HashSet::new(),
        })
    }

    /// Advance one fixed simulation tick.
    pub fn tick(&mut self, keys: &Input, down: &[KeyCode]) {
        let pressed: Vec<KeyCode> = down
            .iter()
            .copied()
            .filter(|k| !self.prev_pressed.contains(k))
            .collect();
        self.prev_pressed = down.iter().copied().collect();
        let pause = pressed.contains(&KeyCode::Enter) || pressed.contains(&KeyCode::Escape);
        let esc = pressed.contains(&KeyCode::Escape);
        let confirm = pressed.contains(&KeyCode::KeyC) || pressed.contains(&KeyCode::Enter);
        let up = down.contains(&KeyCode::ArrowUp);
        let down_key = down.contains(&KeyCode::ArrowDown);
        let input = emulator::input_from_keys(keys, pause, esc, confirm, up, down_key);
        self.emulator.set_input(input);
        self.emulator.update(1.0 / 60.0);
        self.pause_overlay = self.emulator.pause_choice().is_some();
        self.leaving = self.emulator.leaving;
    }

    /// Draw the console background, framebuffer and pause overlay.
    pub fn render(
        &self,
        gpu: &mut GpuRenderer,
        batch: &mut SpriteBatch,
        camera: &Camera,
        atlas: &SpriteAtlas,
    ) {
        self.emulator.render(gpu, batch, camera, atlas);
    }

    pub fn set_screen_shake(&mut self, shake: ScreenShake) {
        self.screen_shake = shake;
        self.emulator.set_screen_shake(shake);
    }

    pub fn set_mirror(&mut self, mirror: bool) {
        self.mirror = mirror;
        self.emulator.set_mirror(mirror);
    }

    /// Stop the cartridge's music and ambience when the session is torn down.
    pub fn leave(&mut self) {
        self.emulator.end();
    }
}
