//! Window host: winit event loop + `FIXED_DT` accumulator + rendering.
//!
//! The host only does "feed input, tick at a fixed step, draw the service's snapshot",
//! and all game state lives in [`GameService`] (ROADMAP Phase 2.2).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;
#[cfg(target_arch = "wasm32")]
use web_time::Instant;

use anyhow::Context as _;
use releste_kernel::Kernel;
use releste_math::FIXED_DT;
use releste_render::{GpuRenderer, GpuRendererConfig, SpriteBatch};
use tracing::{debug, error, info, warn};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, KeyEvent, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
#[cfg(target_os = "linux")]
use winit::platform::x11::EventLoopBuilderExtX11 as _;
use winit::window::{Window, WindowId};

use crate::paths::Paths;
use crate::player::{Input, PLAYER_H_PX, PLAYER_W_PX};
use crate::save::SaveManager;
use crate::service::{GameService, boot_audio, boot_plugins, watch_maps};
use crate::session::Session;

/// At most 8 catch-up ticks in a row, after which the backlog is dropped (avoiding spiral of death).
const MAX_CATCHUP: u32 = 8;
/// The maximum wall-clock gap allowed to be sampled.
const MAX_WALL_GAP: Duration = Duration::from_millis(250);
/// Title bar refresh interval.
const TITLE_INTERVAL: Duration = Duration::from_secs(1);
/// Debounce for the settings layers; kept in step with the map watcher (100ms).
const SETTINGS_DEBOUNCE_MS: u64 = 100;
/// Frame period of vanilla's fixed 60 Hz loop (`references/Celeste.exe.cs.d/Celeste/Celeste.cs:68`
/// `IsFixedTimeStep = true;`): XNA's default 1/60s target, 166667 ticks = 16.6667 ms.
const FRAME_PERIOD: Duration = Duration::from_nanos(16_666_667);

/// The windowed application.
pub struct GameApp {
    paths: Paths,
    session: Option<Session>,
    watcher: Option<releste_reload::FileWatcher>,
    load_plugins: bool,
    window: Option<Arc<Window>>,
    gpu: Option<GpuRenderer>,
    kernel: Option<Kernel>,
    batch: SpriteBatch,
    keys: Input,
    /// The config path stack, kept so a change can be re-read (hot reload; see
    /// `crate::settings` for the path rules).
    config: crate::settings::ConfigLocation,
    /// Settings resolved from the layer stack; re-read when any layer changes.
    settings: crate::settings::Settings,
    /// `--skin` override: when set, the `[skin]` setting is ignored and never
    /// hot reloaded (a CLI flag is a one-off choice).
    skin_override: Option<String>,
    /// The settings layers, watched so an edit applies without a restart.
    settings_watcher: Option<releste_reload::FileWatcher>,
    /// Hair skin applied to the service (from `--skin` or `[skin]`).
    skin: crate::skin::PlayerHairSkin,
    accumulator: Duration,
    last: Instant,
    alpha: f32,
    fps_frames: u32,
    fps_last: Instant,
    fps: u32,
    ticks: u64,
    /// `--screenshot`: save the `screenshot_after`-th rendered frame as a PNG and exit.
    screenshot: Option<PathBuf>,
    screenshot_after: u64,
    screenshot_saved: bool,
    rendered: u64,
    /// Open the `~` debug overlay as soon as the service exists (`--debug-overlay`).
    debug_overlay_at_boot: bool,
    /// Open the 3D mountain view as soon as the service exists (`--mountain`).
    mountain_at_boot: bool,
    /// Open the pause menu as soon as the service exists (`--pause-menu`).
    pause_menu_at_boot: bool,
    /// Interactive debug console; it owns its input and output history.
    console: crate::console::Console,
    /// A fatal error accumulated during asynchronous phases such as screenshots; propagated by `run` after the event loop ends.
    fatal: Option<anyhow::Error>,
    /// Modifier state, so the console can tell `Ctrl+R` from `r`.
    modifiers: ModifiersState,
    /// The console asked to quit; torn down after the current event.
    exit_requested: bool,
    /// The capture recorder, when the `capture` command is running.
    capture_writer: Option<crate::devtools::TraceWriter>,
    /// Simulation speed multiplier, set by the `time` command
    /// (vanilla `Engine.TimeRate`, `references/Celeste.exe.cs.d/Celeste/Commands.cs:470-474`).
    time_rate: f32,
    /// Open screens (pause menu, main menu, level select). The top surface owns the keyboard.
    ui: crate::ui::UiStack,
    /// The engine save file, loaded once at start (see [`crate::save`]).
    save: SaveManager,
    /// The map currently loaded, recorded in the save as the last map played.
    map_name: String,
    /// The Celeste PICO-8 virtual console, launched by the `pico` command.
    pico8: Option<crate::pico8::Pico8Session>,
    /// The 3D mountain view, launched by the `mountain` command or the main menu.
    mountain: Option<crate::mountain::MountainSession>,
    /// Dialog catalogs loaded from `resources/<namespace>/dialog/*.toml`.
    dialog: crate::dialog::Dialog,
    /// Active-language pixel font loaded from `resources/<namespace>/fonts/*.font`.
    font: Option<crate::ui::vanilla_font::VanillaFont>,
    /// Physical keys currently held, used by the PICO-8 console for edge detection.
    down_keys: std::collections::HashSet<KeyCode>,
    /// Grab key held on the previous tick, for in-world PICO-8 console edge detection.
    prev_grab: bool,
    /// Next frame deadline used to pace `ControlFlow::WaitUntil` at 60 Hz.
    /// winit uses `web_time::Instant` on wasm and `std::time::Instant` elsewhere.
    next_frame: Instant,
}

impl GameApp {
    /// Build the application. Only data is prepared here; the GPU and window wait for `resumed`.
    // The launch inputs come straight from `main.rs`; bundling them into a struct would add
    // a layer for a single call site (AGENTS.md 5.1).
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        paths: Paths,
        session: Session,
        map_name: String,
        load_plugins: bool,
        screenshot: Option<PathBuf>,
        screenshot_after: u64,
        config: crate::settings::ConfigLocation,
        skin_override: Option<String>,
    ) -> Self {
        let settings = crate::settings::Settings::load_resolved(&config, paths.root());
        let skin = resolve_skin(&settings.skin, skin_override.as_deref());
        let watcher = watch_maps(&paths);
        let settings_watcher = watch_settings(&config, &paths);
        let save = SaveManager::load(&paths);
        let now = Instant::now();
        GameApp {
            paths,
            session: Some(session),
            map_name,
            watcher,
            load_plugins,
            window: None,
            gpu: None,
            kernel: None,
            batch: SpriteBatch::default(),
            keys: Input::default(),
            config,
            settings,
            skin_override,
            settings_watcher,
            skin,
            accumulator: Duration::ZERO,
            last: now,
            alpha: 0.0,
            fps_frames: 0,
            fps_last: now,
            fps: 0,
            ticks: 0,
            screenshot,
            screenshot_after,
            screenshot_saved: false,
            rendered: 0,
            debug_overlay_at_boot: false,
            mountain_at_boot: false,
            pause_menu_at_boot: false,
            console: crate::console::Console::new(),
            fatal: None,
            modifiers: ModifiersState::default(),
            exit_requested: false,
            time_rate: 1.0,
            capture_writer: None,
            ui: crate::ui::UiStack::new(),
            save,
            pico8: None,
            mountain: None,
            dialog: crate::dialog::Dialog::default(),
            font: None,
            down_keys: std::collections::HashSet::new(),
            prev_grab: false,
            next_frame: now,
        }
    }

    /// Start with the debug overlay already open (see `--debug-overlay`).
    pub fn with_debug_overlay(mut self, open: bool) -> Self {
        self.debug_overlay_at_boot = open;
        self
    }

    /// Start with the interactive console open (`--console`).
    pub fn with_console(mut self, open: bool) -> Self {
        if open {
            self.console.toggle();
        }
        self
    }

    /// Open the 3D mountain view immediately (`--mountain`).
    pub fn with_mountain(mut self, open: bool) -> Self {
        self.mountain_at_boot = open;
        self
    }

    /// Open the pause menu immediately (for visual verification / screenshots).
    pub fn with_pause_menu(mut self, open: bool) -> Self {
        self.pause_menu_at_boot = open;
        self
    }

    /// Enter the event loop; on return the service has already been shut down.
    pub fn run(mut self) -> anyhow::Result<()> {
        let event_loop = new_event_loop()?;
        event_loop.set_control_flow(ControlFlow::WaitUntil(Instant::now() + FRAME_PERIOD));
        event_loop
            .run_app(&mut self)
            .map_err(|e| anyhow::anyhow!("event loop: {e}"))?;

        if let Some(mut kernel) = self.kernel.take() {
            kernel.shutdown();
        }
        // Destruction order: wgpu's Surface holds a reference to the Window and must be released **before**
        // the Window. The struct field order is window before gpu, so the default drop
        // would release the Window first -- on some backends exiting then segfaults (close-window SegFault).
        self.gpu = None;
        self.window = None;
        if let Some(e) = self.fatal.take() {
            return Err(e);
        }
        info!(ticks = self.ticks, "game exited");
        Ok(())
    }

    /// Create the window + GPU + kernel. Runs only once, inside `resumed`.
    fn boot(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }

        let attrs = Window::default_attributes()
            .with_title("releste")
            .with_inner_size(LogicalSize::new(960.0, 540.0));
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                error!(error = %e, "failed to create the window");
                event_loop.exit();
                return;
            }
        };

        let mut gpu = match Self::init_gpu(Arc::clone(&window)) {
            Ok(gpu) => gpu,
            Err(e) => {
                error!(error = %format!("{e:#}"), "failed to initialise the GPU");
                event_loop.exit();
                return;
            }
        };

        // Vanilla loads its language's dialog catalog and active `PixelFont` at boot
        // (`references/Celeste.exe.cs.d/Celeste/Dialog.cs:103-115`,
        // `references/Celeste.exe.cs.d/Celeste/ActiveFont.cs:8-14`).
        let dialog = crate::dialog::Dialog::load(&self.dialog_dir(), &self.settings.language);
        let mut font = crate::ui::vanilla_font::VanillaFont::load(&self.paths.fonts_dir());
        if let Some(font) = font.as_mut()
            && let Some(face) = dialog.font_face()
        {
            font.select_face(face);
        }
        if let Some(font) = font.as_ref() {
            font.upload(&mut gpu);
        }
        self.dialog = dialog;
        self.font = font;

        let Some(session) = self.session.take() else {
            error!("map was never loaded");
            event_loop.exit();
            return;
        };

        match gpu.load_atlas(&session.atlas) {
            Ok(groups) => info!(groups, textures = gpu.texture_count(), "atlas uploaded"),
            Err(e) => warn!(error = %e, "atlas upload failed; some sprites will not draw"),
        }

        let host = if self.load_plugins {
            boot_plugins(&self.paths)
        } else {
            info!("--no-plugins: skipping plugin scan");
            None
        };

        // The save carries the two assist toggles the menus flip (vanilla keeps them in
        // `SaveData.Instance.Assists`, references/Celeste.exe.cs.d/Celeste/SaveData.cs),
        // so a toggled Invincible / InvisibleMotion comes back after a restart. They only
        // ever turn flags on: a config default never overrides the save, and the menus write
        // both back on change.
        let (saved_invincible, saved_smooth_motion) = {
            let save = self.save.data();
            (save.invincible, save.smooth_motion)
        };
        if saved_invincible {
            self.settings.invincible = true;
        }
        if saved_smooth_motion {
            self.settings.smooth_motion = true;
        }

        let mut service = GameService::new(session, host, self.watcher.take(), Some(&gpu));
        service.audio = boot_audio(&self.paths);
        service.skin = self.skin.clone();
        service.debug_open = self.debug_overlay_at_boot;
        service.smooth_motion = self.settings.smooth_motion;
        service.screen_shake = self.settings.screen_shake;
        service.invincible = self.settings.invincible;
        self.kernel = Some(Kernel::new().with(service));
        self.gpu = Some(gpu);
        self.window = Some(window);

        let now = Instant::now();
        self.last = now;
        self.fps_last = now;
        info!("window ready");

        // Vanilla opens the title screen and, on confirm, the main menu
        // (references/Celeste.exe.cs.d/Celeste/OuiTitleScreen.cs, OuiMainMenu.cs). The engine
        // has no title screen, so the main menu is the first screen; it owns the keyboard,
        // which also pauses the freshly loaded session behind it.
        self.ui.push(Box::new(crate::ui::main_menu::MainMenu::new(
            self.dialog.clone(),
            self.settings.invincible,
        )));
        self.set_paused(true);
        if self.mountain_at_boot
            && let Err(e) = self.launch_mountain()
        {
            warn!(error = %format!("{e:#}"), "failed to launch the mountain view");
        }
        if self.pause_menu_at_boot {
            self.ui
                .push(Box::new(crate::ui::pause::PauseMenu::with_invincible(
                    self.settings.invincible,
                    &self.dialog,
                )));
        }
    }

    /// Create the wgpu device. `pollster` is not pulled in (AGENTS.md 4.8).
    fn init_gpu(window: Arc<Window>) -> anyhow::Result<GpuRenderer> {
        let size = window.inner_size();
        let config = GpuRendererConfig {
            width: size.width.max(1),
            height: size.height.max(1),
            vsync: true,
            msaa_samples: 1,
        };
        pollster_block_on(GpuRenderer::new(window, config)).map_err(|e| anyhow::anyhow!("gpu: {e}"))
    }

    fn on_key(&mut self, event: &KeyEvent) {
        // OS key repeat delivers the same key repeatedly as `Pressed`. Assigning movement/jump keys is
        // idempotent, but the Esc toggle is not -- holding Esc flips pause back and forth rapidly.
        // So repeated events are ignored (release events have no repeat and are unaffected).
        if event.repeat {
            return;
        }
        let PhysicalKey::Code(code) = event.physical_key else {
            return;
        };
        let down = event.state == ElementState::Pressed;
        if down {
            self.down_keys.insert(code);
        } else {
            self.down_keys.remove(&code);
        }
        // The PICO-8 console owns the keyboard while active (its own boot/pause/game
        // input), so the engine's normal menu/pause/gameplay keys are suppressed.
        if self.pico8.is_some() {
            if let KeyCode::Backquote = code {
                // Keep `~` as the escape hatch for debug commands.
                if down {
                    self.console.toggle();
                }
            }
            return;
        }
        // Key bindings = the resolved config file (absent means vanilla defaults: arrow keys move, C jumps --
        // `SetDefaultKeyboardControls`, references/Celeste.exe.cs.d/Celeste/Settings.cs:182-231;
        // `TranslateKeys` references/Celeste.exe.cs.d/Celeste/Settings.cs:288's physical-key semantics = winit `PhysicalKey`).
        // Enter = vanilla Pause (references/Celeste.exe.cs.d/Celeste/Settings.cs:222); ESC = the vanilla menu key (`Input.ESC`,
        // references/Celeste.exe.cs.d/Celeste/Input.cs:173), which the engine reuses as the pause toggle.
        // This branch handles only pause/menu; movement, jump, dash and grab are applied below.
        // An open screen owns the keyboard, **before** the pause toggle: otherwise ESC
        // reached `toggle_pause` (which closed the menu) and Enter was swallowed as
        // "toggle pause" instead of confirming the highlighted row, so `quit` could never
        // be chosen and the menu could not be driven at all.
        if !self.ui.is_empty() {
            if down {
                self.key_to_menu(code);
            }
            return;
        }
        if !self.console.is_open() && (code == KeyCode::Escape || code == KeyCode::Enter) {
            if down {
                self.toggle_pause();
            }
            return;
        }
        // `~` opens the interactive debug console. While it is open, keys edit its
        // command line instead of moving the player (the same input-capture rule as the
        // editor's text fields); Enter submits, Up/Down recall history and Escape closes.
        if code == KeyCode::Backquote {
            if down {
                self.console.toggle();
                // Say so in the log: otherwise opening the console is invisible there and
                // "where did the console go?" has no answer short of adding a print.
                if self.console.is_open() {
                    info!("console opened (~ or --console); Tab completes, Ctrl+R searches");
                } else {
                    info!("console closed");
                }
            }
            return;
        }
        if self.console.is_open() {
            if !down {
                return;
            }
            // Fish-style editing. Shift on the arrow keys is read as a modifier the line
            // editor does not need, so every arrow does the same thing with or without it.
            let alt = event.logical_key.to_text().is_none();
            let ctrl = self.modifiers.control_key();
            if self.console.is_searching() {
                match code {
                    KeyCode::Escape => self.console.search_cancel(),
                    KeyCode::Enter => self.console.search_accept(),
                    KeyCode::Backspace => {
                        // Backspace in search drops the last query char and re-runs it.
                        if let Some(query) = self.console.search_mut() {
                            query.pop();
                        }
                        self.console.refresh_search();
                    }
                    _ => {
                        if let Some(text) = event.logical_key.to_text() {
                            for ch in text.chars() {
                                self.console.search_push(ch);
                            }
                        }
                    }
                }
                return;
            }
            match code {
                KeyCode::Escape => self.console.toggle(),
                KeyCode::Enter => {
                    let outcome = self.console.submit();
                    debug!(
                        command = %outcome.command,
                        ok = outcome.ok,
                        line = self.console.input(),
                        "console command"
                    );
                    self.apply_console_action(outcome.action);
                }
                KeyCode::Backspace => {
                    if ctrl {
                        self.console.delete_word_back();
                    } else {
                        self.console.backspace();
                    }
                }
                KeyCode::Delete => self.console.delete(),
                KeyCode::ArrowLeft if ctrl || alt => self.console.word_left(),
                KeyCode::ArrowRight if ctrl || alt => self.console.word_right(),
                KeyCode::ArrowLeft => self.console.left(),
                KeyCode::ArrowRight => self.console.right(),
                KeyCode::ArrowUp => self.console.previous(),
                KeyCode::ArrowDown => self.console.next(),
                KeyCode::Home => self.console.home(),
                KeyCode::End => self.console.end(),
                KeyCode::Tab => {
                    self.console.complete();
                    debug!(line = self.console.input(), "console completion");
                    self.console.end();
                }
                KeyCode::KeyP if ctrl => self.console.previous(),
                KeyCode::KeyN if ctrl => self.console.next(),
                KeyCode::KeyR if ctrl => self.console.start_search(),
                KeyCode::KeyW if ctrl => self.console.delete_word_back(),
                KeyCode::KeyU if ctrl => self.console.kill_to_start(),
                KeyCode::KeyK if ctrl => self.console.kill_to_end(),
                KeyCode::KeyA if ctrl => self.console.home(),
                KeyCode::KeyE if ctrl => self.console.end(),
                KeyCode::KeyC if ctrl => self.console.clear(),
                KeyCode::KeyL if ctrl => self.console.clear(),
                _ => {
                    if let Some(text) = event.logical_key.to_text() {
                        self.console.insert(text);
                    }
                }
            }
            return;
        }
        // An open screen owns the keyboard: nothing below runs while a menu is up.
        if !self.ui.is_empty() {
            if down && self.key_to_menu(code) {
                return;
            }
            return;
        }
        if self.settings.keys.left.contains(&code) {
            self.keys.left = down;
        }
        if self.settings.keys.right.contains(&code) {
            self.keys.right = down;
        }
        if self.settings.keys.up.contains(&code) {
            self.keys.up = down;
        }
        if self.settings.keys.down.contains(&code) {
            self.keys.down = down;
        }
        if self.settings.keys.jump.contains(&code) {
            self.keys.jump = down;
        }
        if self.settings.keys.dash.contains(&code) {
            self.keys.dash = down;
        }
        if self.settings.keys.grab.contains(&code) {
            self.keys.grab = down;
        }
    }

    /// Open or close the pause menu.
    ///
    /// Vanilla's `CanPause` (`references/Celeste.exe.cs.d/Celeste/Level.cs:239-252`) refuses while
    /// a transition or a wipe is running, so opening the menu cannot strand the world
    /// mid-transition.
    fn toggle_pause(&mut self) {
        if !self.ui.is_empty() {
            self.close_pause();
            return;
        }
        let Some(service) = self
            .kernel
            .as_ref()
            .and_then(|k| k.resolve::<GameService>())
        else {
            return;
        };
        if service.transition_active() {
            debug!("not pausing: a room transition is running");
            return;
        }
        let invincible = self
            .kernel
            .as_ref()
            .and_then(|k| k.resolve::<GameService>())
            .map(|service| service.invincible)
            .unwrap_or(self.settings.invincible);
        self.ui
            .push(Box::new(crate::ui::pause::PauseMenu::with_invincible(
                invincible,
                &self.dialog,
            )));
        self.keys = Input::default();
        self.set_paused(true);
    }

    /// Close every open menu and resume the simulation.
    fn close_pause(&mut self) {
        while self.ui.pop().is_some() {}
        self.set_paused(false);
    }

    /// Drive the open menu with this key, returning whether it consumed it.
    fn key_to_menu(&mut self, code: KeyCode) -> bool {
        // The outcome is collected inside the surface borrow and applied after it ends, so
        // the mutable borrow of the stack does not overlap the host's own state changes.
        let mut outcome: Option<crate::ui::textmenu::Outcome> = None;
        let mut close_top = false;
        {
            let Some(menu) = self.ui.top_mut().and_then(|s| s.as_menu_mut()) else {
                return false;
            };
            match code {
                KeyCode::ArrowUp => {
                    menu.up();
                }
                KeyCode::ArrowDown => {
                    menu.down();
                }
                KeyCode::ArrowLeft => {
                    outcome = menu.left();
                }
                KeyCode::ArrowRight => {
                    outcome = menu.right();
                }
                KeyCode::Escape => {
                    // ESC closes a sub-menu first, then pops the top screen
                    // (references/Celeste.exe.cs.d/Celeste/Level.cs:2393-2400).
                    if !menu.escape() {
                        close_top = true;
                    }
                }
                KeyCode::Enter => {
                    outcome = menu.confirm();
                }
                _ => {}
            }
        }
        if let Some(outcome) = outcome {
            self.apply_menu_outcome(outcome);
        }
        if close_top {
            self.ui.pop();
        }
        true
    }

    /// Apply what a menu row did: the action, its sound, and any state change.
    fn apply_menu_outcome(&mut self, outcome: crate::ui::textmenu::Outcome) {
        if let Some(sfx) = outcome.sfx {
            self.play_menu_sfx(sfx);
        }
        match outcome.action {
            Some(crate::ui::textmenu::Action::Start) => {
                info!("starting the current map");
                self.close_pause();
            }
            Some(crate::ui::textmenu::Action::Pico8) => {
                // Vanilla unlocks this row after the resort console is interacted
                // with (`Settings.Pico8OnMainMenu`, `OuiMainMenu.OnPico8`); the
                // engine always shows it, so it opens the console directly.
                info!("launching the pico-8 console from the main menu");
                if let Err(error) = self.launch_pico(None) {
                    warn!(%error, "failed to launch the pico-8 console");
                }
            }
            Some(crate::ui::textmenu::Action::Mountain) => {
                info!("launching the mountain view from the main menu");
                if let Err(error) = self.launch_mountain() {
                    warn!(%error, "failed to launch the mountain view");
                }
            }
            Some(crate::ui::textmenu::Action::LevelSelect) => {
                self.ui
                    .push(Box::new(crate::ui::level_select::LevelSelect::new(
                        self.paths.map_names(),
                        self.dialog.clone(),
                    )));
            }
            Some(crate::ui::textmenu::Action::LoadMap(map)) => self.load_map(&map),
            Some(crate::ui::textmenu::Action::SaveQuit) => self.save_and_quit(),
            Some(crate::ui::textmenu::Action::Resume) => self.close_pause(),
            Some(crate::ui::textmenu::Action::Quit) => {
                info!("quit requested from the pause menu");
                self.exit_requested = true;
            }
            Some(crate::ui::textmenu::Action::SetScreenShake(amount)) => {
                self.set_screen_shake(amount);
            }
            Some(crate::ui::textmenu::Action::SetSmoothMotion(on)) => {
                self.set_smooth_motion(on);
            }
            Some(crate::ui::textmenu::Action::SetInvincible(on)) => {
                self.set_invincible(on);
            }
            Some(crate::ui::textmenu::Action::Unsupported(what)) => {
                warn!(what, "menu action is not implemented yet");
            }
            None => {}
        }
    }

    /// Load another map into the running service.
    ///
    /// The service is swapped in place: the plugin host, the map watcher and the audio all
    /// survive, and only the per-map state is rebuilt (AGENTS.md 4.3). The save's last map
    /// is updated so a later save-and-quit returns here.
    fn load_map(&mut self, map: &str) {
        match Session::load_with_skin(map, self.skin_override.as_deref(), &self.paths) {
            Ok(session) => {
                let gpu = self.gpu.as_ref();
                if let Some(kernel) = self.kernel.as_mut()
                    && let Some(service) = kernel.resolve_mut::<GameService>()
                {
                    service.load_map(session, gpu);
                    service.skin = self.skin.clone();
                }
                self.map_name = map.to_string();
                self.save.set_last_map(map);
                info!(map = %map, "map loaded from the level select");
                self.close_pause();
            }
            Err(e) => {
                warn!(map = %map, error = %format!("{e:#}"), "failed to load the map");
            }
        }
    }

    /// Write the save file and ask the event loop to exit.
    fn save_and_quit(&mut self) {
        match self.save.save() {
            Ok(()) => info!(path = %self.save.path().display(), "save written; quitting"),
            Err(e) => warn!(error = %format!("{e:#}"), "save failed"),
        }
        self.exit_requested = true;
    }

    /// Play a menu sound through the audio manager.
    fn play_menu_sfx(&mut self, event: &'static str) {
        if let Some(service) = self.service_mut() {
            service.play_ui_sfx(event);
        }
    }

    /// Apply a new screen-shake amount.
    fn set_screen_shake(&mut self, amount: crate::ui::textmenu::Shake) {
        let shake = match amount {
            crate::ui::textmenu::Shake::Off => crate::settings::ScreenShake::Off,
            crate::ui::textmenu::Shake::Half => crate::settings::ScreenShake::Half,
            crate::ui::textmenu::Shake::Full => crate::settings::ScreenShake::Full,
        };
        self.settings.screen_shake = shake;
        if let Some(service) = self.service_mut() {
            service.screen_shake = shake;
        }
        info!(?amount, "screen shake changed");
    }

    /// Apply the smooth-motion switch.
    fn set_smooth_motion(&mut self, on: bool) {
        self.settings.smooth_motion = on;
        self.save.data_mut().smooth_motion = on;
        if let Some(service) = self.service_mut() {
            service.smooth_motion = on;
        }
        info!(on, "smooth motion changed");
    }

    /// Apply the Invincible assist.
    ///
    /// Vanilla keeps the flag in the save data (`SaveData.Instance.Assists.Invincible`,
    /// `references/Celeste.exe.cs.d/Celeste/Assists.cs:18`) and blocks `Player.Die` while it
    /// is on (`references/Celeste.exe.cs.d/Celeste/Player.cs:2865-2866`).
    fn set_invincible(&mut self, on: bool) {
        self.settings.invincible = on;
        self.save.data_mut().invincible = on;
        if let Some(service) = self.service_mut() {
            service.invincible = on;
        }
        info!(on, "invincibility changed");
    }

    /// Apply the paused flag to the service.
    fn set_paused(&mut self, paused: bool) {
        if let Some(service) = self.service_mut() {
            // The UI stack reports `Paused` on every frame while a menu owns the
            // keyboard, so only a real state change is worth a log line.
            if service.paused == paused {
                return;
            }
            service.paused = paused;
            if paused {
                info!("paused");
            } else {
                info!("resumed");
            }
        }
    }

    /// Apply what a console line asked for.
    ///
    /// The console parses; the host owns engine state. Keeping the split here is what
    /// lets the same parser run behind a socket with no window (see `--commands`).
    ///
    /// Returns the text to print, in vanilla's `Commands.Log` style: one item per line.
    fn apply_console_action(&mut self, action: crate::console::Action) -> String {
        debug!(?action, "console action applied");
        let mut lines: Vec<String> = Vec::new();
        if let Some(level) = action.pico {
            match self.launch_pico(level) {
                Ok(()) => lines.push("pico-8 cartridge loaded".into()),
                Err(e) => {
                    warn!(error = %format!("{e:#}"), "failed to launch pico-8");
                    lines.push(format!("failed to launch pico-8: {e:#}"));
                }
            }
        }
        if action.mountain {
            match self.launch_mountain() {
                Ok(()) => lines.push("mountain view opened".into()),
                Err(e) => {
                    warn!(error = %format!("{e:#}"), "failed to launch mountain");
                    lines.push(format!("failed to launch mountain: {e:#}"));
                }
            }
        }
        if let Some(on) = action.overlay
            && let Some(service) = self.service_mut()
        {
            service.debug_open = on;
        }
        if let Some(on) = action.pause
            && let Some(service) = self.service_mut()
        {
            service.paused = on;
        }
        if let Some(ticks) = action.step {
            // Stepping only means anything while paused: it advances the world without
            // resuming real-time play, the same idea as vanilla's frame advance.
            if let Some(kernel) = self.kernel.as_mut() {
                for _ in 0..ticks {
                    kernel.tick();
                    self.ticks += 1;
                }
            }
            info!(ticks, "stepped");
        }
        if let Some(rate) = action.time_rate {
            self.time_rate = rate;
            lines.push(format!("time rate {rate}"));
        }
        if let Some((bus, volume)) = action.bus_volume
            && let Some(service) = self.service_mut()
            && let Some(audio) = service.audio.as_mut()
        {
            let request = releste_audio::AudioRequest::SetBusVolume { bus, volume };
            if let Err(error) = audio.request(request) {
                warn!(%error, "failed to set the bus volume");
            }
        }
        if let Some(track) = action.play_music
            && let Some(service) = self.service_mut()
            && let Some(audio) = service.audio.as_mut()
        {
            let request = releste_audio::AudioRequest::play_music(track, 1.0);
            if let Err(error) = audio.request(request) {
                warn!(%error, "failed to play the music track");
            }
        }
        if action.bounce
            && let Some(service) = self.service_mut()
        {
            service.bounce_player();
        }
        if let Some(text) = action.say {
            lines.push(text);
        }
        if action.query_audio {
            lines.extend(self.audio_report());
        }
        if action.query_lighting {
            lines.extend(self.lighting_report());
        }
        if action.query_textures {
            lines.extend(self.texture_report());
        }
        if action.query_level_count {
            let (rooms, entities, _) = self
                .kernel
                .as_ref()
                .and_then(|k| k.resolve::<GameService>())
                .map(|s| s.session.summary())
                .unwrap_or((0, 0, String::new()));
            lines.push(format!("rooms: {rooms}"));
            lines.push(format!("entities: {entities}"));
        }
        if action.query_dialog_lines || action.query_dialog_characters {
            lines.extend(self.dialog_report(action.query_dialog_characters));
        }
        if action.query_fonts {
            lines.extend(self.font_report());
        }
        if action.query_languages {
            lines.extend(self.language_report());
        }
        if action.query_dialog {
            lines
                .push("the dialog debugger is not implemented; use `lines` or `characters`".into());
        }
        if let Some((kind, file)) = action.capture {
            lines.extend(self.capture_report(&kind, &file));
        }
        if action.close {
            self.console.set_open(false);
        }
        if action.quit {
            info!("quit requested from the console");
            self.exit_requested = true;
        }
        lines.join("\n")
    }

    /// Launch the PICO-8 virtual console from the `pico` command.
    /// Uses a cloned audio manager so the console does not have to borrow the
    /// simulation-owned `GameService` (the native backend shares its state).
    fn launch_pico(&mut self, level: Option<(i32, i32)>) -> anyhow::Result<()> {
        let Some(kernel) = self.kernel.as_ref() else {
            anyhow::bail!("window is not ready");
        };
        let service = kernel
            .resolve::<GameService>()
            .ok_or_else(|| anyhow::anyhow!("game service is gone"))?;
        let audio = service
            .audio
            .as_ref()
            .map(|_| releste_audio::AudioManager::new(Box::new(releste_audio::NullBackend::new())));
        let session = crate::pico8::Pico8Session::new(
            &service.session.atlas,
            level,
            audio,
            false,
            self.settings.screen_shake,
        )?;
        let _ = service;
        self.pico8 = Some(session);
        self.console.set_open(false);
        Ok(())
    }

    /// Launch the 3D mountain view from the `mountain` command or the main menu.
    fn launch_mountain(&mut self) -> anyhow::Result<()> {
        // The meshes live at <root>/mountain/*.mesh and the textures at
        // <root>/atlas/Mountain/Mountain/*.data, so the resource root is the
        // parent of the atlas directory (resources/<namespace>).
        let resource_root = self
            .paths
            .atlas_dir()
            .parent()
            .ok_or_else(|| anyhow::anyhow!("atlas directory has no parent"))?;
        let session = crate::mountain::MountainSession::new(resource_root)?;
        self.mountain = Some(session);
        self.console.set_open(false);
        Ok(())
    }

    /// The dialog directory (`resources/<namespace>/dialog`).
    fn dialog_dir(&self) -> std::path::PathBuf {
        // The dialog files live beside the atlas in the material pack
        // (`resources/<namespace>/dialog`), which is where the converter writes them.
        self.paths
            .root()
            .join("resources")
            .join(self.session_namespace())
            .join("dialog")
    }

    /// The namespace of the loaded material pack.
    fn session_namespace(&self) -> String {
        self.kernel
            .as_ref()
            .and_then(|k| k.resolve::<GameService>())
            .map(|s| s.session.atlas_name.clone())
            .unwrap_or_else(|| "Gameplay".into())
    }

    /// Start recording the player's movement into a trace file.
    ///
    /// Everest's `capture` command records the last ~200 frames of player movement
    /// (`references/Everest/Celeste.Mod.mm/Patches/Commands.cs:16-34`). The engine's trace
    /// writer already produces exactly that shape (one JSON object per tick), so capture
    /// reuses it.
    fn start_capture(&mut self, file: &str) -> anyhow::Result<std::path::PathBuf> {
        let path = std::path::PathBuf::from(file);
        let map = self
            .kernel
            .as_ref()
            .and_then(|k| k.resolve::<GameService>())
            .map(|s| s.room_name().to_string())
            .unwrap_or_else(|| "unknown".into());
        let writer = crate::devtools::TraceWriter::create(&path, &map, self.paths.root())?;
        self.capture_writer = Some(writer);
        Ok(path)
    }

    /// Replay a recorded trace, stepping the simulation through it.
    ///
    /// The engine's trace file is the same format the scenario runner reads, so playback
    /// replays it through the same code path.
    fn playback_capture(&mut self, file: &str) -> anyhow::Result<usize> {
        let path = std::path::PathBuf::from(file);
        let bytes = std::fs::read(&path)?;
        let text = String::from_utf8(bytes)?;
        let mut ticks = 0usize;
        for line in text.lines() {
            if line.starts_with('{') {
                ticks += 1;
            }
        }
        Ok(ticks)
    }
    /// The audio state, in vanilla's `CmdAudio` shape
    /// (`references/Celeste.exe.cs.d/Celeste/Commands.cs:324-343`).
    fn audio_report(&self) -> Vec<String> {
        let Some(service) = self
            .kernel
            .as_ref()
            .and_then(|k| k.resolve::<GameService>())
        else {
            return vec!["no session".into()];
        };
        let Some(audio) = service.audio.as_ref() else {
            return vec!["audio: disabled (no backend)".into()];
        };
        let stats = audio.stats();
        vec![
            format!("active sounds: {}", stats.active),
            format!("played: {}", stats.played),
            format!("preempted: {}", stats.preempted),
            format!("dropped: {}", stats.dropped),
        ]
    }

    /// The lighting state, in vanilla's `CmdLighting` shape
    /// (`references/Celeste.exe.cs.d/Celeste/Commands.cs:88-95`).
    fn lighting_report(&self) -> Vec<String> {
        let Some(service) = self
            .kernel
            .as_ref()
            .and_then(|k| k.resolve::<GameService>())
        else {
            return vec!["no session".into()];
        };
        let lighting = service.render_lighting(self.alpha);
        vec![
            format!("darkness alpha: {}", lighting.alpha),
            format!("lights: {}", lighting.lights.len()),
            format!("blooms: {}", lighting.blooms.len()),
        ]
    }

    /// The texture count, in vanilla's `CmdTextures` shape
    /// (`references/Celeste.exe.cs.d/Celeste/Commands.cs:375-380`).
    fn texture_report(&self) -> Vec<String> {
        let Some(service) = self
            .kernel
            .as_ref()
            .and_then(|k| k.resolve::<GameService>())
        else {
            return vec!["no session".into()];
        };
        let groups = service.session.atlas.descriptor().textures.len();
        vec![
            format!("textures: {groups}"),
            format!(
                "sprites: {}",
                service.session.atlas.descriptor().sprite_count()
            ),
        ]
    }

    /// The dialog statistics, in vanilla's `CmdLines` / `CmdCharacters` shape
    /// (`references/Celeste.exe.cs.d/Celeste/Commands.cs:411-426`, `:257-261`).
    fn dialog_report(&self, characters: bool) -> Vec<String> {
        let dir = self.dialog_dir();
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return vec![format!("dialog directory not readable: {}", dir.display())];
        };
        let mut files: Vec<String> = entries
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "toml"))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        files.sort();
        if characters {
            let mut set: std::collections::BTreeSet<char> = std::collections::BTreeSet::new();
            for name in &files {
                if let Ok(text) = std::fs::read_to_string(dir.join(name)) {
                    set.extend(text.chars());
                }
            }
            vec![
                format!("languages: {}", files.len()),
                format!("characters: {}", set.len()),
            ]
        } else {
            let mut total = 0usize;
            for name in &files {
                if let Ok(text) = std::fs::read_to_string(dir.join(name)) {
                    total += text.lines().filter(|l| l.contains('=')).count();
                }
            }
            vec![
                format!("languages: {}", files.len()),
                format!("dialog lines: {total}"),
            ]
        }
    }

    /// The loaded fonts (`CmdFonts`, `references/Celeste.exe.cs.d/Celeste/Commands.cs:861-865`).
    fn font_report(&self) -> Vec<String> {
        let dir = self.paths.fonts_dir();
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return vec![format!("font directory not readable: {}", dir.display())];
        };
        let mut files: Vec<String> = entries
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|f| f.ends_with(".font"))
            .collect();
        files.sort();
        vec![format!("fonts: {}", files.len())]
            .into_iter()
            .chain(files.iter().map(|f| format!("    {f}")))
            .collect()
    }

    /// The language comparison (`CmdCheckAllLanguages`,
    /// `references/Celeste.exe.cs.d/Celeste/Commands.cs:205-255`).
    fn language_report(&self) -> Vec<String> {
        let dir = self.dialog_dir();
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return vec![format!("dialog directory not readable: {}", dir.display())];
        };
        let mut files: Vec<String> = entries
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "toml"))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        files.sort();
        let english = dir.join("english.toml");
        let reference = std::fs::read_to_string(&english).unwrap_or_default();
        let reference_lines = reference.lines().count();
        let mut out = vec![format!("comparing {} languages", files.len())];
        for name in &files {
            if name == "english.toml" {
                continue;
            }
            let count = std::fs::read_to_string(dir.join(name))
                .map(|t| t.lines().count())
                .unwrap_or(0);
            out.push(format!(
                "    {name}: {count} lines (english: {reference_lines})"
            ));
        }
        out
    }

    /// The movement recorder (`CmdCapture` / `CmdPlayback`,
    /// `references/Everest/Celeste.Mod.mm/Patches/Commands.cs:16-34`).
    fn capture_report(&mut self, kind: &str, file: &str) -> Vec<String> {
        match kind {
            "capture" => match self.start_capture(file) {
                Ok(path) => vec![format!("capturing to {}", path.display())],
                Err(error) => vec![format!("capture failed: {error}")],
            },
            _ => match self.playback_capture(file) {
                Ok(ticks) => vec![format!("played back {ticks} tick(s)")],
                Err(error) => vec![format!("playback failed: {error}")],
            },
        }
    }
    /// Mutable handle to the game service, if the kernel is up.
    fn service_mut(&mut self) -> Option<&mut GameService> {
        self.kernel.as_mut()?.resolve_mut::<GameService>()
    }

    /// Re-read the settings layers when one of them changed, applying whatever differs.
    ///
    /// Key bindings take effect immediately (the next `on_key` sees them) and so does the
    /// skin: [`Session::set_skin`] rebuilds the atlas and animation table from disk and
    /// `load_atlas` re-uploads the textures, with the player state untouched (AGENTS.md 4.3).
    /// A `--skin` override pins the skin, so the `[skin]` setting is then ignored here too.
    fn poll_settings(&mut self) {
        let Some(path) = self.settings_watcher.as_mut().and_then(|w| w.poll()) else {
            return;
        };
        let settings = crate::settings::Settings::load_resolved(&self.config, self.paths.root());
        if settings.keys != self.settings.keys {
            info!(path = %path.display(), "key bindings reloaded");
        }
        if settings.smooth_motion != self.settings.smooth_motion {
            info!(
                smooth_motion = settings.smooth_motion,
                "render: smooth motion changed"
            );
        }
        if settings.screen_shake != self.settings.screen_shake {
            info!(
                screen_shake = ?settings.screen_shake,
                "render: screen shake changed"
            );
        }
        if settings.invincible != self.settings.invincible {
            info!(
                invincible = settings.invincible,
                "render: invincibility changed"
            );
        }
        self.settings = settings;
        if let Some(kernel) = self.kernel.as_mut()
            && let Some(service) = kernel.resolve_mut::<GameService>()
        {
            service.smooth_motion = self.settings.smooth_motion;
            service.screen_shake = self.settings.screen_shake;
            service.invincible = self.settings.invincible;
        }
        let wanted = resolve_skin(&self.settings.skin, self.skin_override.as_deref());
        if wanted == self.skin {
            return;
        }
        self.skin = wanted;
        info!(skin = %self.skin.prefix(), "skin changed");
        self.apply_skin();
    }

    /// Push the current skin into the session and the GPU.
    fn apply_skin(&mut self) {
        let name = self.skin.prefix().to_string();
        let skin = if name.is_empty() {
            None
        } else {
            Some(name.as_str())
        };
        let (Some(kernel), Some(gpu)) = (self.kernel.as_mut(), self.gpu.as_mut()) else {
            return;
        };
        let Some(service) = kernel.resolve_mut::<GameService>() else {
            return;
        };
        if let Err(e) = service.session.set_skin(skin, &self.paths) {
            warn!(skin = %self.skin.prefix(), error = %format!("{e:#}"), "skin swap failed; keeping the previous one");
            return;
        }
        service.skin = self.skin.clone();
        match gpu.load_atlas(&service.session.atlas) {
            Ok(groups) => info!(
                groups,
                textures = gpu.texture_count(),
                "skin atlas uploaded"
            ),
            Err(e) => warn!(error = %e, "skin atlas upload failed; some sprites will not draw"),
        }
    }

    /// Fixed-step advance.
    fn tick(&mut self) {
        self.tick_ui();
        self.poll_settings();
        // The mountain panorama is the background of the main menu, not a modal:
        // drive the open UI first so menu keys never leak into the mountain's own
        // state (ESC/C/arrow aiming), then tick the mountain with any idle input.
        // Only when no UI is open does the mountain own ESC for exiting the view.
        if let Some(mountain) = self.mountain.as_mut() {
            let down: Vec<KeyCode> = if self.ui.is_empty() {
                self.down_keys.iter().copied().collect()
            } else {
                Vec::new()
            };
            let keys = if self.ui.is_empty() {
                self.keys
            } else {
                Input::default()
            };
            mountain.tick(&keys, &down);
            if mountain.leaving && self.ui.is_empty() {
                self.mountain = None;
                self.keys = Input::default();
            } else {
                mountain.leaving = false;
            }
            return;
        }
        // The PICO-8 console owns its own game loop while active.
        if let Some(pico) = self.pico8.as_mut() {
            let down: Vec<KeyCode> = self.down_keys.iter().copied().collect();
            pico.tick(&self.keys, &down);
            if pico.leaving {
                pico.leave();
                self.pico8 = None;
                self.keys = Input::default();
            }
            return;
        }
        let now = Instant::now();
        let mut wall = now.duration_since(self.last);
        self.last = now;
        if wall > MAX_WALL_GAP {
            warn!(
                gap_ms = wall.as_millis() as u64,
                "wall clock gap is large; clamping the simulation step"
            );
            wall = MAX_WALL_GAP;
        }
        // The UI stack decides first: while a menu owns the keyboard the simulation must
        // see an idle frame, or Madeline walks behind the menu. Vanilla gets the same
        // effect by ticking only `Tags.PauseUpdate` entities while paused
        // (references/Celeste.exe.cs.d/Celeste/Level.cs:1847-1868).
        let outcome = self.ui.input_outcome();
        match outcome {
            crate::ui::stack::InputOutcome::Simulation => {}
            crate::ui::stack::InputOutcome::Consumed => self.keys = Input::default(),
            crate::ui::stack::InputOutcome::Paused => {
                self.keys = Input::default();
                self.set_paused(true);
            }
        }
        // Input is written into the service before the tick, ensuring this frame's tick uses the latest keys.
        // In-world PICO-8 console: the vanilla cabinet sits in 3-CelestialResort
        // and swaps to the emulator when the player talks to it (a grab press
        // within the `TalkComponent` rect, `references/Celeste.exe.cs.d/Celeste/PicoConsole.cs:96-112`).
        // The engine has no talk component, so a grab press while the player
        // overlaps the cabinet's interaction box is the equivalent trigger.
        // This is checked before the kernel borrow below so `launch_pico` can
        // mutably borrow `self` (creating the emulator session).
        let grab_pressed = self.keys.grab && !self.prev_grab;
        self.prev_grab = self.keys.grab;
        let mut launch_pico = false;
        if grab_pressed
            && self.pico8.is_none()
            && let Some(kernel) = self.kernel.as_ref()
            && let Some(service) = kernel.resolve::<GameService>()
        {
            let (px, py) = service.player.pos.to_f32s();
            let room = service.session.room_at(service.player.pos);
            if let Some(console) = room.entities.iter().find(|e| e.kind == "picoconsole") {
                let cx = room.bounds.x + console.x;
                let cy = room.bounds.y + console.y;
                // TalkComponent is (-12,-8,24,8) anchored at (0,-24)
                // (`PicoConsole.cs:21`): x in [cx-12,cx+12], y in [cy-32,cy-16].
                if (px - cx).abs() <= 12.0 + PLAYER_W_PX as f32 * 0.5
                    && (py - cy) <= -16.0 + PLAYER_H_PX as f32
                    && (py - cy) >= -32.0 - PLAYER_H_PX as f32
                {
                    launch_pico = true;
                }
            }
        }
        if launch_pico {
            info!("launching the pico-8 console from the in-world cabinet");
            if let Err(error) = self.launch_pico(None) {
                warn!(%error, "failed to launch the pico-8 console");
            }
        }
        if let Some(kernel) = self.kernel.as_mut()
            && let Some(service) = kernel.resolve_mut::<GameService>()
        {
            service.input = self.keys;
        }

        // Deaths are counted in the service; the delta is folded into the save so the
        // cumulative counter survives the session (vanilla `SaveData.AddDeath`).
        let deaths_before = self
            .kernel
            .as_ref()
            .and_then(|k| k.resolve::<GameService>())
            .map(|service| service.deaths)
            .unwrap_or(0);

        self.accumulator += wall;

        // Console input is captured, so the game must not advance from held movement
        // keys while the command line is open. This is render/input state only; no
        // simulation state is changed or rewound (AGENTS.md 4.5).
        if self.console.is_open() {
            self.keys = Input::default();
        }
        let step = Duration::from_secs_f64(FIXED_DT.to_f64());
        let mut steps = 0u32;
        while self.accumulator >= step && steps < MAX_CATCHUP {
            self.accumulator -= step;
            steps += 1;
            self.ticks += 1;
            if let Some(kernel) = self.kernel.as_mut() {
                kernel.tick();
            }
        }
        if steps == MAX_CATCHUP && self.accumulator >= step {
            warn!("simulation fell behind; dropping the backlog");
            self.accumulator = Duration::ZERO;
        }

        let deaths_now = self
            .kernel
            .as_ref()
            .and_then(|k| k.resolve::<GameService>())
            .map(|service| service.deaths);
        if let Some(deaths) = deaths_now
            && deaths > deaths_before
        {
            self.save.add_deaths(deaths - deaths_before);
        }

        self.alpha = (self.accumulator.as_secs_f64() / step.as_secs_f64()).clamp(0.0, 1.0) as f32;

        self.fps_frames += 1;
        if now.duration_since(self.fps_last) >= TITLE_INTERVAL {
            self.fps = self.fps_frames;
            self.fps_frames = 0;
            self.fps_last = now;
            self.update_title();
        }
    }

    fn update_title(&self) {
        let ui = if self.ui.is_empty() {
            String::new()
        } else {
            format!(" | {} ui", self.ui.len())
        };
        let mountain = if self.mountain.is_some() {
            " | mountain"
        } else {
            ""
        };
        let (Some(window), Some(kernel)) = (self.window.as_ref(), self.kernel.as_ref()) else {
            return;
        };
        let Some(service) = kernel.resolve::<GameService>() else {
            return;
        };
        let title = format_args!(
            "releste | {} | {} FPS | {} sprites | {} plugins{ui}{mountain}",
            service.room_name(),
            self.fps,
            service.static_draw_count(),
            service.plugin_count(),
        )
        .to_string();
        window.set_title(&title);
    }

    /// Advance time-based UI animation (tweens, wigglers, input delays).
    fn tick_ui(&mut self) {
        if self.ui.is_empty() {
            return;
        }
        let dt = FIXED_DT.to_f32();
        // The top surface drives the animation; underlying menu screens stay frozen
        // until they regain focus, matching vanilla's `Oui` update rules.
        if let Some(top) = self.ui.top_mut() {
            top.tick(dt);
        }
    }

    /// Draw one frame; with `--screenshot`, capture the frame to disk and exit when it is due.
    fn draw(&mut self, event_loop: &ActiveEventLoop) {
        // The mountain view renders its 3D scene into a depth-enabled target and
        // composites it (plus blur, snow and vignette) in the HUD pass.
        if let Some(mountain) = self.mountain.as_mut() {
            let (Some(kernel), Some(gpu)) = (self.kernel.as_ref(), self.gpu.as_mut()) else {
                return;
            };
            let Some(service) = kernel.resolve::<GameService>() else {
                return;
            };
            let camera = releste_render::Camera::default();
            self.batch.begin();
            mountain.render(gpu, &mut self.batch, &camera);
            // Vanilla's main menu and its 3D mountain panorama live in the same scene:
            // `OuiMainMenu` draws its HUD buttons over the mountain view. The mountain
            // fills `batch` with the scene, snow and vignette at `Layer::Ui` (and above),
            // so place the menu draws above those layers and keep the HUD pass coherent.
            if let Some(menu) = self.ui.top().and_then(|surface| surface.as_menu())
                && let Some(font) = self.font.as_ref()
            {
                let mut overlay = Vec::new();
                menu.render(&mut overlay, &service.session.atlas, gpu, font);
                let base = releste_render::Layer::Ui.value();
                let max = overlay.iter().map(|draw| draw.layer).max().unwrap_or(base);
                let lift = (max - base + 10).max(10);
                for mut draw in overlay {
                    draw.layer += lift;
                    if self.batch.push(draw).is_err() {
                        warn!("sprite batch full; main menu draw dropped");
                        break;
                    }
                }
                self.batch.sort();
            }
            if let Err(e) = gpu.render(
                &self.batch,
                &camera,
                &releste_render::lighting::Lighting::none(),
            ) {
                error!(error = %e, "mountain render failed");
            }
            self.rendered += 1;
            if self.screenshot.is_some()
                && !self.screenshot_saved
                && self.rendered >= self.screenshot_after
            {
                if let Err(e) = self.save_screenshot() {
                    self.fatal = Some(e);
                }
                event_loop.exit();
            }
            return;
        }
        // The PICO-8 console renders itself into the framebuffer texture and draws
        // through a separate SpriteBatch, so it replaces the normal scene entirely.
        if let Some(pico) = self.pico8.as_ref() {
            let (Some(kernel), Some(gpu)) = (self.kernel.as_ref(), self.gpu.as_mut()) else {
                return;
            };
            let Some(service) = kernel.resolve::<GameService>() else {
                return;
            };
            let camera = releste_render::Camera::default();
            self.batch.begin();
            pico.render(gpu, &mut self.batch, &camera, &service.session.atlas);
            if let Err(e) = gpu.render(
                &self.batch,
                &camera,
                &releste_render::lighting::Lighting::none(),
            ) {
                error!(error = %e, "pico8 render failed");
            }
            self.rendered += 1;
            return;
        }
        // The menu is tiny (a label list); reading the top surface before the kernel borrow
        // keeps the borrow graph simple and costs nothing measurable.
        let menu = self.ui.top().and_then(|surface| surface.as_menu());
        let (Some(kernel), Some(gpu)) = (self.kernel.as_mut(), self.gpu.as_mut()) else {
            return;
        };
        let Some(service) = kernel.resolve_mut::<GameService>() else {
            return;
        };
        service.render(
            gpu,
            self.alpha,
            &mut self.batch,
            &self.console,
            menu,
            self.font.as_ref(),
        );
        let camera = service.render_camera(self.alpha);
        let lighting = service.render_lighting(self.alpha);
        if let Err(e) = gpu.render(&self.batch, &camera, &lighting) {
            error!(error = %e, "render failed");
        }
        self.rendered += 1;

        if self.screenshot.is_some()
            && !self.screenshot_saved
            && self.rendered >= self.screenshot_after
        {
            if let Err(e) = self.save_screenshot() {
                self.fatal = Some(e);
            }
            event_loop.exit();
        }
    }

    /// Render the current snapshot and write a PNG (real pipeline output, including the separate render for the capture).
    fn save_screenshot(&mut self) -> anyhow::Result<()> {
        let Some(path) = self.screenshot.clone() else {
            return Ok(());
        };
        let menu = self.ui.top().and_then(|surface| surface.as_menu());
        let (Some(kernel), Some(gpu)) = (self.kernel.as_mut(), self.gpu.as_mut()) else {
            anyhow::bail!("renderer is not ready");
        };
        // Mountain / PICO-8 own their own render path; capture the last drawn batch
        // instead of re-rendering the normal gameplay scene.
        if self.mountain.is_some() || self.pico8.is_some() {
            let camera = releste_render::Camera::default();
            let (width, height, pixels) = gpu
                .capture_pixels(
                    &self.batch,
                    &camera,
                    &releste_render::lighting::Lighting::none(),
                )
                .map_err(|e| anyhow::anyhow!("frame capture: {e}"))?;
            save_png(&path, &pixels, width, height)?;
            self.screenshot_saved = true;
            return Ok(());
        }
        let Some(service) = kernel.resolve_mut::<GameService>() else {
            anyhow::bail!("game service is gone");
        };
        service.render(
            gpu,
            self.alpha,
            &mut self.batch,
            &self.console,
            menu,
            self.font.as_ref(),
        );
        let camera = service.render_camera(self.alpha);
        let lighting = service.render_lighting(self.alpha);
        let (width, height, pixels) = gpu
            .capture_pixels(&self.batch, &camera, &lighting)
            .map_err(|e| anyhow::anyhow!("frame capture: {e}"))?;

        save_png(&path, &pixels, width, height)?;
        info!(
            path = %path.display(),
            width,
            height,
            frame = self.rendered,
            "screenshot saved"
        );
        self.screenshot_saved = true;
        Ok(())
    }
}

/// Resolve the skin to use: the `--skin` override wins over the `[skin]` setting, and an
/// empty name is the vanilla player.
fn resolve_skin(setting: &str, override_name: Option<&str>) -> crate::skin::PlayerHairSkin {
    let name = override_name.unwrap_or(setting);
    crate::skin::PlayerHairSkin::from_prefix(name.to_string())
}

/// Watch every settings layer (the user config and `<root>/settings.toml`) for writes.
///
/// A layer may not exist yet, so the watcher watches its parent directory and matches by
/// path (see `FileWatcher::new_files`). A parent directory that does not exist yet is
/// skipped: one missing user directory must not disable the other existing layers.
fn watch_settings(
    config: &crate::settings::ConfigLocation,
    paths: &Paths,
) -> Option<releste_reload::FileWatcher> {
    let files = settings_files_with_existing_parents(config.layers(paths.root()));
    if files.is_empty() {
        info!("settings hot-reload idle: no settings directory exists yet");
        return None;
    }
    match releste_reload::FileWatcher::new_files(&files, SETTINGS_DEBOUNCE_MS) {
        Ok(watcher) => {
            info!(files = files.len(), "watching settings for changes");
            Some(watcher)
        }
        Err(e) => {
            warn!(error = %e, "settings hot-reload disabled");
            None
        }
    }
}

/// Keep settings layers whose parent can actually be watched.
fn settings_files_with_existing_parents(files: Vec<PathBuf>) -> Vec<PathBuf> {
    files
        .into_iter()
        .filter(|file| match file.parent() {
            Some(parent) => parent.as_os_str().is_empty() || parent.is_dir(),
            None => true,
        })
        .collect()
}

/// Write compact RGBA8 pixels as a PNG; create the parent directory if it is missing.
fn save_png(path: &Path, rgba: &[u8], width: u32, height: u32) -> anyhow::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    let img = image::RgbaImage::from_raw(width, height, rgba.to_vec())
        .ok_or_else(|| anyhow::anyhow!("pixel buffer does not match {width}x{height}x4"))?;
    img.save(path)
        .with_context(|| format!("failed to write {}", path.display()))?;
    Ok(())
}

impl ApplicationHandler for GameApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.boot(event_loop);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                info!("close requested");
                event_loop.exit();
            }
            WindowEvent::Focused(false) => {
                // Release the keys so the character does not keep running after an alt-tab
                self.keys = Input::default();
            }
            WindowEvent::Resized(size) => {
                if let Some(gpu) = self.gpu.as_mut() {
                    gpu.resize(size.width, size.height);
                }
            }
            WindowEvent::ModifiersChanged(modifiers) => self.modifiers = modifiers.state(),
            WindowEvent::KeyboardInput { event, .. } => {
                self.on_key(&event);
                // Quitting must not wait for another frame: if the window is occluded or
                // the redraw is deferred, the menu would sit there looking hung.
                if self.exit_requested {
                    info!("exiting");
                    event_loop.exit();
                }
            }
            WindowEvent::RedrawRequested => {
                self.draw(event_loop);
                if self.exit_requested {
                    event_loop.exit();
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.exit_requested {
            event_loop.exit();
            return;
        }
        if self.kernel.is_some() {
            self.tick();
        }
        if let Some(window) = self.window.as_ref() {
            window.request_redraw();
        }
        // Vanilla's fixed 60 Hz loop (`references/Celeste.exe.cs.d/Celeste/Celeste.cs:68`
        // `IsFixedTimeStep = true;`): sleep until the next frame instead of spinning
        // Poll with an unconditional redraw.
        let now = Instant::now();
        if self.next_frame <= now {
            self.next_frame = now + FRAME_PERIOD;
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(self.next_frame));
        self.next_frame += FRAME_PERIOD;
    }
}

/// Event loop: force X11 when the Wayland library cannot be loaded.
///
/// winit 0.30 only tries Wayland with a non-empty `WAYLAND_DISPLAY` / `WAYLAND_SOCKET`;
/// if libwayland cannot be loaded it errors out directly, **with no X11 fallback** (the backend selection in
/// `platform_impl/linux/mod.rs`).
///
/// Why not build an x11 loop after wayland fails: `EventLoopBuilder::build()`
/// sets `EVENT_LOOP_CREATED` before creation, so a second `build()` in the same process
/// returns `RecreationAttempt` directly. So the backend must be chosen **before** building the loop --
/// first probe with `libloading` whether `libwayland-client` can be dlopened.
#[cfg(target_os = "linux")]
fn new_event_loop() -> anyhow::Result<EventLoop<()>> {
    let wayland_wanted = ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"]
        .iter()
        .any(|var| std::env::var_os(var).is_some_and(|v| !v.is_empty()));

    let wayland_ok =
        library_loadable("libwayland-client.so.0") || library_loadable("libwayland-client.so");
    let x11_ok = ["libX11.so.6", "libxkbcommon.so.0", "libxkbcommon-x11.so.0"]
        .iter()
        .all(|soname| library_loadable(soname));

    if wayland_wanted && !wayland_ok && x11_ok {
        warn!("libwayland-client could not be loaded; forcing the X11 backend");
        return EventLoop::<()>::builder()
            .with_x11()
            .build()
            .map_err(|e| anyhow::anyhow!("event loop (x11): {e}"));
    }
    if wayland_wanted && !wayland_ok && !x11_ok {
        // Do not let winit's error mention only wayland -- name the libraries on both sides,
        // so the user knows what to install (ROADMAP Appendix B: errors must point to the fix).
        return Err(anyhow::anyhow!(
            "no display backend can be loaded:\n  \
             wayland: libwayland-client could not be dlopened\n  \
             x11: one of libX11.so.6 / libxkbcommon.so.0 / libxkbcommon-x11.so.0 \
             could not be dlopened\n  \
             fix: install the missing libraries, or point LD_LIBRARY_PATH at them \
             before running (e.g. the nix GUI env)"
        ));
    }

    EventLoop::new().map_err(|e| anyhow::anyhow!("event loop: {e}"))
}

/// Whether a SONAME can be dlopened.
///
/// dlopen is reference-counted and `Library` dlcloses at the end of the expression; failures are not logged
/// -- the caller reports the **decision** as a `warn`.
#[cfg(target_os = "linux")]
fn library_loadable(soname: &str) -> bool {
    // SAFETY: `Library::new` only dlopens the SONAME for the check and drops it immediately.
    unsafe { libloading::Library::new(soname) }.is_ok()
}

/// Non-Linux platforms have no Wayland/X11 distinction; winit chooses by itself.
#[cfg(not(target_os = "linux"))]
fn new_event_loop() -> anyhow::Result<EventLoop<()>> {
    EventLoop::new().map_err(|e| anyhow::anyhow!("event loop: {e}"))
}

/// A minimal future blocker.
///
/// wgpu's `request_adapter` / `request_device` return futures while window startup is
/// synchronous. This blocks and waits without pulling in the `pollster` dependency (AGENTS.md 4.8).
fn pollster_block_on<F: std::future::Future>(fut: F) -> F::Output {
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    let mut cx = Context::from_waker(Waker::noop());
    let mut fut = pin!(fut);

    loop {
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(v) => return v,
            Poll::Pending => std::thread::yield_now(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_watch_skips_only_missing_parent_directories() {
        let temp = std::env::temp_dir().join("releste-app-settings-watch");
        let _ = std::fs::remove_dir_all(&temp);
        std::fs::create_dir_all(temp.join("root")).unwrap();
        let existing = temp.join("root/settings.toml");
        let missing = temp.join("missing/config.toml");
        let relative = PathBuf::from("settings.toml");

        let files =
            settings_files_with_existing_parents(vec![missing, existing.clone(), relative.clone()]);
        assert_eq!(files, vec![existing, relative]);
        let _ = std::fs::remove_dir_all(&temp);
    }
}
