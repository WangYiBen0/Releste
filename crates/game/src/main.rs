//! `releste` - the game binary.
//!
//! CLI follows ROADMAP Appendix B where it is already unambiguous
//! (`--help` suffices, `--verbose`/`--log`/`--no-color`, user error vs bug).
//! The sub-command tree from Appendix B lands with Phase 4; right now the
//! default action *is* `play`.

#![deny(warnings)]

mod app;
mod backdrop;
mod commands;
mod console;
mod death_effect;
mod devtools;
mod dialog;
mod filmstrip;
use releste_kernel::log as logging;
mod mountain;
mod overlay;
mod particles;
mod paths;
mod pico8;
mod player;
mod save;
mod service;
mod session;
mod settings;
mod shake;
mod skin;
mod sprites;
mod tiles;
mod triggers;
mod ui;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use clap::{ArgAction, Parser};
use releste_kernel::Kernel;

use crate::app::GameApp;
use crate::paths::Paths;
use crate::service::{GameService, boot_plugins, watch_maps};
use crate::session::Session;

/// The `releste` command line.
#[derive(Parser, Debug)]
#[command(
    name = "releste",
    version,
    about = "Releste - a 2D precision platformer engine",
    long_about = "Releste - a 2D precision platformer engine.\n\n\
                  Run with no flags to open the default map (the lexicographically\n\
                  smallest `.map` under `maps/`) in a window.\n\
                  Use `--headless --frames 600` for a smoke test that needs no display."
)]
struct Args {
    /// Map to load, relative to `maps/` (extension optional).
    ///
    /// Defaults to the **lexicographically smallest** `.map` under the resolved maps
    /// directory (`Paths::default_map`), so no map name is baked into the binary.
    #[arg(value_name = "MAP")]
    map: Option<String>,

    /// Asset root; defaults to the first of exe dir / repo / cwd that
    /// actually contains maps.
    #[arg(long, value_name = "DIR")]
    root: Option<PathBuf>,

    /// Config file. Defaults to `$XDG_CONFIG_HOME/releste/config.toml`
    /// (`RELESTE_CONFIG_FILE` overrides it, this flag overrides both). The
    /// compiled-in `config.toml` and `<root>/settings.toml` still layer under it.
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,

    /// Write the resolved settings to the config path (current values, seeded
    /// from the compiled-in default when the file does not exist yet) and exit.
    #[arg(long)]
    write_config: bool,

    /// Override the skin from `<config>/[skin]` (an atlas sub-namespace such as
    /// `Foxeline`). Prefer the `[skin]` setting: this flag exists for tests and
    /// for one-off runs, and it is not hot reloaded.
    #[arg(long, value_name = "SKIN")]
    skin: Option<String>,

    /// Do not scan `plugins/`.
    #[arg(long)]
    no_plugins: bool,

    /// Start with the `~` debug overlay (player hitbox + text readout) enabled.
    ///
    /// `~` toggles it at runtime; this flag exists so a `--screenshot` run can capture it.
    #[arg(long)]
    debug_overlay: bool,

    /// Start with the interactive debug console open.
    #[arg(long)]
    console: bool,

    /// Open the 3D mountain view immediately (for visual verification / screenshots).
    #[arg(long)]
    mountain: bool,

    /// Open the pause menu immediately (for visual verification / screenshots).
    #[arg(long)]
    pause_menu: bool,

    /// Serve a remote command channel while headless: `unix:<path>` or `tcp:<port>`.
    ///
    /// Connect with any terminal client (`nc -U /run/releste.sock`,
    /// `nc 127.0.0.1 7778`) and you get the full console line editor: arrows,
    /// Tab completion, Ctrl+R reverse search, Ctrl+W. The server owns the editor,
    /// so no client binary is needed.
    #[arg(long, value_name = "SPEC")]
    commands: Option<String>,

    /// Simulate without a window, print a frame report, and exit.
    #[arg(long)]
    headless: bool,

    /// How many ticks `--headless` simulates; with `--screenshot`, how
    /// many rendered frames to wait before capturing.
    #[arg(long, value_name = "N")]
    frames: Option<u64>,

    /// Render a real frame and save it to this PNG, then exit.
    ///
    /// Needs a window (the headless loop never draws). Useful to inspect
    /// the actual renderer output from scripts and CI.
    #[arg(long, value_name = "PATH")]
    screenshot: Option<PathBuf>,

    /// Write a per-tick player trace (JSONL) to this path. Needs `--headless`.
    ///
    /// First line is a self-describing schema banner (`releste.trace.v1`),
    /// then one object per tick. Deterministic for a given map + no input.
    #[arg(long, value_name = "PATH")]
    trace: Option<PathBuf>,

    /// Replay a TOML scenario (inputs + assertions) and exit.
    ///
    /// Deterministic: no plugins, no hot reload. Assertion failures print
    /// `tick=... field: expected ... got ...` and exit 1. See `tests/scenarios/`.
    #[arg(long, value_name = "PATH")]
    script: Option<PathBuf>,

    /// Compose a PNG strip of the player without a GPU (needs `--script`).
    ///
    /// Frames come from the engine's own draw list, so this shows exactly what the
    /// renderer would draw: handy on headless machines for animation/hair checks.
    #[arg(long, value_name = "PATH")]
    filmstrip: Option<PathBuf>,

    /// How many frames `--filmstrip` composes (default 8).
    #[arg(long, value_name = "N")]
    filmstrip_frames: Option<usize>,

    /// Compose a `--filmstrip` frame every N ticks (default 6).
    #[arg(long, value_name = "N")]
    filmstrip_every: Option<u64>,

    /// Integer upscale for `--filmstrip` (default 1; 4+ makes 1px offsets visible).
    #[arg(long, value_name = "N")]
    filmstrip_zoom: Option<u32>,

    /// Run this many ticks before the first `--filmstrip` sample (default 0).
    #[arg(long, value_name = "N")]
    filmstrip_start: Option<u64>,

    /// `--filmstrip` canvas size, `WxH` (default 160x120; centre = hitbox centre).
    #[arg(long, value_name = "WxH")]
    filmstrip_size: Option<String>,

    /// Dump the map as the runtime parsed it (JSON) and exit.
    ///
    /// Complements `releste-map --example dump_rooms` (raw file view):
    /// this is what the engine actually loaded - spawn, atlas, tile rows.
    #[arg(long, value_name = "PATH")]
    dump_map: Option<PathBuf>,

    /// Render one room's tile layers to a PNG without a GPU and exit.
    ///
    /// Offscreen: it uses the same draw list the GPU would get, so it shows the
    /// map-wide autotile stitching - useful to check a room seam headlessly.
    #[arg(long, value_name = "PATH")]
    render_room: Option<PathBuf>,

    /// Room to render for `--render-room` (default: the spawn room).
    #[arg(long, value_name = "NAME")]
    room: Option<String>,

    /// Integer upscale for `--render-room` (default 4).
    #[arg(long, value_name = "N")]
    render_zoom: Option<u32>,

    /// Raise verbosity: `-v` = debug, `-vv` = trace. Ignored when `--log`/`RUST_LOG` is set.
    #[arg(short, long, action = ArgAction::Count, global = true)]
    verbose: u8,

    /// Explicit log level; overrides `RUST_LOG` and `--verbose`.
    #[arg(long, value_name = "LEVEL", global = true)]
    log: Option<String>,

    /// Disable ANSI colours (`NO_COLOR` is honoured too).
    #[arg(long, global = true)]
    no_color: bool,

    /// Do not write `log.txt` (vanilla's `--nolog`).
    ///
    /// The console keeps logging normally; only the file is silenced. Set
    /// `RELESTE_LOG_FILENAME` to choose a different file instead.
    #[arg(long, global = true)]
    no_log_file: bool,
}

impl Args {
    /// Effective log filter: `--log` > `RUST_LOG` > `--verbose` > the default tier.
    fn filter(&self) -> String {
        if let Some(level) = &self.log {
            return level.clone();
        }
        if let Ok(env) = std::env::var("RUST_LOG")
            && !env.trim().is_empty()
        {
            return env;
        }
        match self.verbose {
            0 => Self::default_filter().to_string(),
            1 => "debug,releste=debug,releste_=debug".to_string(),
            _ => "trace,releste=trace,releste_=trace".to_string(),
        }
    }

    /// Effective tick count: headless defaults to 600; `--screenshot` defaults to
    /// 30 ticks so plugins start and the follow camera moves toward its target.
    fn frame_count(&self) -> u64 {
        self.frames
            .unwrap_or(if self.screenshot.is_some() { 30 } else { 600 })
    }

    /// Default tier.
    ///
    /// A RELEASE build talks at WARN only: a shipped game must stay quiet unless something is wrong.
    /// A debug build keeps INFO for this project, because that is what a developer is looking for; it
    /// would otherwise also need `-v` to see the engine's own progress lines.
    ///
    /// Without the WARN floor, wgpu-hal would spew every line of the Vulkan loader to the screen
    /// (ROADMAP Appendix A: logs must be human-friendly). EnvFilter targets match with `starts_with`,
    /// so a bare prefix suffices and no `*` is needed.
    ///
    /// The log FILE is not affected by this: it always uses `log::FILE_FILTER`, vanilla's Info tier,
    /// so a user can still send a useful log after a release run.
    fn default_filter() -> &'static str {
        if cfg!(debug_assertions) {
            "warn,releste=info,releste_=info,plugins=info"
        } else {
            "warn"
        }
    }
}

fn main() -> ExitCode {
    let args = Args::parse();

    // The log format is shared by every binary (releste-kernel::log), so the
    // editor, the server and the pipeline look exactly like the game.
    let log_file = if args.no_log_file {
        None
    } else {
        Some(logging::LogFile::resolve(executable_dir()))
    };
    logging::init_full_with_file(
        args.no_color,
        Some(args.filter().as_str()),
        logging::Timestamp::Off,
        log_file.as_ref(),
    );

    install_panic_hook();

    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // The full user-visible error chain; exit code 1 = usage/resource problem (Appendix B rule 5).
            tracing::error!("releste failed: {e:#}");
            ExitCode::FAILURE
        }
    }
}

/// The single `run`: after loading the map it branches to headless / window / dev tools.
fn run(args: &Args) -> anyhow::Result<()> {
    if args.headless && args.screenshot.is_some() {
        anyhow::bail!(
            "--screenshot needs a rendered window; the headless loop never draws. \
             Drop --headless (and optionally set --frames N to choose the capture moment)."
        );
    }
    if args.trace.is_some() && !args.headless {
        anyhow::bail!(
            "--trace needs --headless: the windowed loop ticks in real time, so its \
             per-tick trace is not reproducible. Use `--headless --frames N --trace out.jsonl`."
        );
    }
    if args.script.is_some() && (args.headless || args.screenshot.is_some() || args.trace.is_some())
    {
        anyhow::bail!(
            "--script drives its own deterministic tick loop: drop --headless/--screenshot/\
             --trace and put the trace path in the scenario (`[scenario] trace = \"out.jsonl\"`)."
        );
    }
    if args.dump_map.is_some()
        && (args.script.is_some() || args.headless || args.screenshot.is_some())
    {
        anyhow::bail!("--dump-map only loads and dumps the map; drop the simulation flags.");
    }
    if args.render_room.is_some()
        && (args.script.is_some()
            || args.headless
            || args.screenshot.is_some()
            || args.dump_map.is_some())
    {
        anyhow::bail!("--render-room only loads and renders the map; drop the other flags.");
    }

    let paths = Paths::resolve(args.root.as_deref());
    info_paths(&paths);
    let config = settings::config_location(args.config.as_deref(), paths.root());

    // Settings are a layer stack (compiled-in `config.toml` < user config <
    // `<root>/settings.toml`); `--skin` overrides `[skin]` for this run only.
    let settings = settings::Settings::load_resolved(&config, paths.root());
    if args.write_config {
        settings.save(&config.path)?;
        println!("ok: config written to {}", config.path.display());
        return Ok(());
    }
    tracing::info!(
        config = %config.path.display(),
        read = %config.read_path(paths.root()).display(),
        skin = %settings.skin,
        "config file"
    );
    let skin_name = match &args.skin {
        Some(prefix) => prefix.clone(),
        None => settings.skin.clone(),
    };
    let skin = if skin_name.is_empty() {
        None
    } else {
        Some(skin_name.as_str())
    };

    // The script is parsed before the map is resolved: a scenario may name the map it
    // expects (`[scenario] map = ...`), and that name then selects the map to load.
    let script = match &args.script {
        Some(path) => Some(devtools::load_script(path)?),
        None => None,
    };

    // The map name, in order of precedence: the explicit `--map`, the map the scenario
    // declares, else the lexicographically smallest `.map` under the resolved maps
    // directory (no name is hardcoded in the binary).
    let map_name = match &args.map {
        Some(name) => name.clone(),
        None => match script.as_ref().and_then(|s| s.scenario.map.clone()) {
            Some(name) => name,
            None => paths.default_map().ok_or_else(|| {
                anyhow::anyhow!("no `.map` found under {}", paths.maps().display())
            })?,
        },
    };

    let session = Session::load_with_skin(&map_name, skin, &paths)?;

    if let Some(out) = &args.dump_map {
        devtools::dump_session_json(&session, out)?;
        println!("ok: map dump written to {}", out.display());
        return Ok(());
    }

    if let Some(out) = &args.render_room {
        let room = args
            .room
            .clone()
            .unwrap_or_else(|| session.spawn_room.clone());
        devtools::render_room_png(&session, &room, out, args.render_zoom.unwrap_or(4), None)?;
        println!("ok: room `{room}` rendered to {}", out.display());
        return Ok(());
    }

    if let Some(path) = &args.script {
        let script = script.expect("the script was parsed above");
        if let Some(note) = &script.scenario.note {
            tracing::info!(note = %note, "scenario");
        }
        let filmstrip = args.filmstrip.as_ref().map(|out| {
            filmstrip::FilmstripOptions::build(
                out.clone(),
                args.filmstrip_frames,
                args.filmstrip_every,
                args.filmstrip_zoom,
                args.filmstrip_start,
                args.filmstrip_size.as_deref().and_then(parse_size),
            )
        });
        let outcome = devtools::run_script(&script, session, &paths, &map_name, filmstrip)?;
        for failure in &outcome.failures {
            println!("FAIL {failure}");
        }
        println!("{}", outcome.summary());
        if !outcome.failures.is_empty() {
            anyhow::bail!(
                "scenario {}: {} failed check(s) - see the FAIL lines above",
                path.display(),
                outcome.failures.len()
            );
        }
        return Ok(());
    }

    if args.headless {
        return run_headless(args, &paths, session, skin, &map_name, &settings);
    }

    let plugins = !args.no_plugins;
    let app = GameApp::new(
        paths,
        session,
        map_name,
        plugins,
        args.screenshot.clone(),
        args.frame_count(),
        config,
        args.skin.clone(),
    )
    .with_debug_overlay(args.debug_overlay)
    .with_mountain(args.mountain)
    .with_pause_menu(args.pause_menu)
    .with_console(args.console);
    app.run()
}

/// Apply what a console line asked for, in headless mode.
///
/// The console parses; this function is the only place that touches engine state, which
/// is what lets the same parser sit behind a socket.
fn apply_headless_action(kernel: &mut Kernel, outcome: crate::console::Outcome, quit: &mut bool) {
    let action = outcome.action;
    if !outcome.output.is_empty() {
        println!("{}", outcome.output);
    }
    if let Some(on) = action.overlay
        && let Some(service) = kernel.resolve_mut::<GameService>()
    {
        service.debug_open = on;
    }
    if let Some(on) = action.pause
        && let Some(service) = kernel.resolve_mut::<GameService>()
    {
        service.paused = on;
    }
    if let Some(ticks) = action.step {
        for _ in 0..ticks {
            kernel.tick();
        }
    }
    if action.quit {
        *quit = true;
    }
}

/// Headless smoke test: run `--frames` ticks, print a report, exit.
fn run_headless(
    args: &Args,
    paths: &Paths,
    session: Session,
    skin: Option<&str>,
    map_name: &str,
    settings: &settings::Settings,
) -> anyhow::Result<()> {
    let host = if args.no_plugins {
        None
    } else {
        boot_plugins(paths)
    };
    let watcher = watch_maps(paths);
    let mut service = GameService::new(session, host, watcher, None);
    if let Some(prefix) = skin {
        service.skin = crate::skin::PlayerHairSkin::from_prefix(prefix.to_string());
    }
    service.debug_open = args.debug_overlay;
    service.smooth_motion = settings.smooth_motion;
    service.screen_shake = settings.screen_shake;
    service.invincible = settings.invincible;

    let mut kernel = Kernel::new().with(service);
    let mut trace = match &args.trace {
        Some(path) => Some(devtools::TraceWriter::create(path, map_name, paths.root())?),
        None => None,
    };
    // Remote command channel: a plain terminal gets the full line editor because the
    // server owns it (see `commands`). Only wired in headless mode, where there is no
    // window to type into.
    let server = match &args.commands {
        Some(spec) => {
            let server = commands::serve(spec)?;
            println!("commands: {}", server.address);
            Some(server)
        }
        None => None,
    };
    let mut console = crate::console::Console::new();
    let mut quit = false;
    let started = Instant::now();
    let frames = args.frame_count();
    for tick in 1..=frames {
        if let Some(server) = server.as_ref() {
            for event in server.try_events() {
                if commands::apply(&mut console, &event) {
                    let outcome = console.submit();
                    server.broadcast(&format!("{}\r\n", outcome.output));
                    apply_headless_action(&mut kernel, outcome, &mut quit);
                }
                // Echo the edited line so a plain terminal client shows what it typed.
                server.broadcast(&commands::redraw(&console));
            }
        }
        if quit {
            break;
        }
        kernel.tick();
        if let Some(trace) = trace.as_mut()
            && let Some(svc) = kernel.resolve::<GameService>()
        {
            let room = svc.room_name();
            let snap = svc.player.snapshot(tick, room);
            // At `-v` also print a human timeline; JSONL is always the primary data.
            tracing::debug!("{}", snap.to_line());
            trace.write(&snap)?;
        }
    }
    if let Some(server) = server.as_ref() {
        server.stop();
    }
    let elapsed = started.elapsed();
    let traced = trace
        .as_ref()
        .map(devtools::TraceWriter::ticks)
        .unwrap_or(0);
    if let Some(trace) = trace {
        trace.finish()?;
    }
    // Report data is taken after the run: hot reload may happen while running (the document is swapped and
    // reloads increases), and a snapshot before the ticks would report them all as 0.
    let (rooms, entities, room, plugins, reloads) = kernel
        .resolve::<GameService>()
        .map(|s| {
            let (rooms, entities, room) = s.session.summary();
            (rooms, entities, room, s.plugin_count(), s.reloads())
        })
        .unwrap_or((0, 0, "<gone>".into(), 0, 0));
    kernel.shutdown();

    let us_per_tick = if frames == 0 {
        0
    } else {
        elapsed.as_micros() / frames as u128
    };
    println!(
        "ok: {} ticks in {:.2?} ({us_per_tick} us/tick); {rooms} rooms, {entities} entities; \
         spawn room {room}; {plugins} plugins; {reloads} hot reloads; {traced} traced",
        frames, elapsed,
    );
    Ok(())
}

/// Startup path overview: when assets are not found this log line saves a lot of guessing.
fn info_paths(paths: &Paths) {
    tracing::info!(
        root = %paths.root().display(),
        maps = %paths.maps().display(),
        atlas = %paths.atlas_dir().display(),
        plugins = %paths.plugins().display(),
        "resolving assets relative to"
    );
}

/// panic -> a `[FATAL]` line + the original hook output.
///
/// The directory the log lives in: beside the executable, never a hard-coded path.
///
/// Vanilla writes `log.txt` in the game directory (`references/Celeste.dll.cs.d/Celeste/Celeste.cs:312`),
/// and AGENTS.md 3 resolves every runtime path relative to the executable. The current directory is the
/// fallback when the executable path cannot be read at all.
fn executable_dir() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(std::path::Path::to_path_buf))
        .unwrap_or_else(|| std::path::PathBuf::from("."))
}

fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info: &std::panic::PanicHookInfo<'_>| {
        let payload = info.payload();
        let message = if let Some(s) = payload.downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = payload.downcast_ref::<String>() {
            s.clone()
        } else {
            "panic with a non-string payload".to_string()
        };
        let message = match info.location() {
            Some(loc) => format!("{message} (at {loc})"),
            None => message,
        };
        logging::print_fatal("releste", &message);
        previous(info);
    }));
}

/// `WxH` (or `W,H`) for `--filmstrip-size`.
fn parse_size(text: &str) -> Option<(u32, u32)> {
    let (w, h) = text.split_once(['x', 'X', ','])?;
    Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
}
