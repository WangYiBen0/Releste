# Releste

A from-scratch rewrite of a 2D precision platformer engine (Rust).

- **Hot-reloadable maps are a first-class citizen**: edit a `.map` while the game runs, see it take effect within a second, no process restart
- **Reuses vanilla Celeste art / audio / map data**: converted offline once, read at runtime only in our own formats
- **Client-authoritative networking**: the server is a pure relay and world state is not synced by default
- **Cross-platform**: Windows / Linux / macOS (aarch64)

See [`AGENTS.md`](AGENTS.md) for the full set of design constraints.

## Building with Nix (recommended)

Every build and check goes through a flake output and is **identical to CI**.

```bash
# Everything (format / clippy / docs / tests / hooks / binaries)
nix flake check

# Individual checks
nix build .#checks.x86_64-linux.fmt            # rustfmt + nixfmt --check
nix build .#checks.x86_64-linux.clippy         # -D warnings
nix build .#checks.x86_64-linux.doc            # rustdoc -D warnings
nix build .#checks.x86_64-linux.unit-tests     # workspace unit/integration tests
nix build .#checks.x86_64-linux.lua-tests      # script engine tests with the lua feature on
nix build .#checks.x86_64-linux.fmod-probe     # FMOD generation detection
nix build .#checks.x86_64-linux.pre-commit     # git hooks
nix build .#checks.x86_64-linux.nextest        # cargo-nextest

# Executables
nix build                                # all binaries -> result/bin/{releste,releste-editor,releste-net-server,releste-content-pipeline,smh2releste}
nix build .#packages.x86_64-linux.full   # additionally enables the lua + gamepad features

# Development shell (installs the git hooks)
nix develop

# Formatting
nix fmt
```

**Why Nix**: the `lua` feature needs `make` to build vendored LuaJIT, and
`gamepad` needs `udev` + `pkg-config`. The flake supplies all of it, so a
complete build reproduces on any machine instead of depending on whatever the
host happens to have installed.

### Pinned toolchain

`rust-toolchain.toml` is the **single source of truth shared by Cargo and Nix**:

```toml
[toolchain]
channel = "1.98.1"
components = ["rustfmt", "clippy", "rust-analyzer", "rust-src"]
```

The flake reads it through fenix's `fromToolchainFile`, so `cargo fmt`
(local) and `nix build .#checks.*.fmt` (CI) use the **same pinned rustfmt**.
The pre-commit `rustfmt` hook uses that toolchain too.

This avoids a trap we already hit: nixpkgs and a second Rust overlay can ship
different rustfmt binaries, which rewrite each other's output and produce
"green locally, red in CI".

## Building with Cargo (fast iteration)

```bash
cargo r                            # run the game (same bin `nix run .` uses)
cargo r -- --headless --frames 600 # headless CI smoke: prints a frame report, exits 0
cargo build --workspace
cargo test --workspace             # default-feature workspace tests
cargo run -p releste-editor
cargo run -p releste-net-server -- --port 7777
cargo run -p releste-content-pipeline -- \
    --source references/Celeste/Content --output . --namespace Gameplay --verify
# Repackage an Everest Skin Mod Helper skin into the shipped `resources/<namespace>/`
# layout (ROADMAP Appendix C). Accepts a `.zip` or an extracted mod directory;
# `--namespace` is the id `--skin` selects and defaults to the archive / folder name.
cargo run -p releste-content-pipeline --bin smh2releste -- \
    path/to/Skin.zip --resources-root resources --namespace MySkin
cargo r -- --skin MySkin           # play with that skin
```

The conversion command writes the normal development runtime directly into the
repository root: `resources/Gameplay/{atlas,audio,dialog,skins}` and
`maps/Gameplay/*.map`. Together with the tracked `plugins/` directory and the
optional user-provided `libs/`, this is the Appendix C layout. After conversion,
`cargo r` needs neither `--root` nor `--map`; old scenario files that use a bare
map name still resolve inside a single namespace. Use `--flat` only when
intentionally producing the legacy layout.

## Crate layout

| Crate                    | Responsibility                                       | Status              |
| ------------------------ | ---------------------------------------------------- | ------------------- |
| `crates/math`            | fixed-point `Fx` (16.16), `Vec2`, `Rect`             | yes                  |
| `crates/kernel`          | `Service`, `EventBus`, `FrameId`, main loop          | yes                  |
| `crates/world`           | ECS, stable entity IDs, Schema, overlap resolution   | yes                  |
| `crates/map`             | `.map` binary format (version header), diff          | yes                  |
| `crates/reload`          | FileWatcher (debounce), Patch, rollback              | yes                  |
| `crates/input`           | virtual buttons, edge detection, input buffering     | yes                  |
| `crates/script`          | `CutsceneBridge`, `SimCommand` queue                 | yes                  |
| `crates/render`          | camera, atlases, batching, wgpu backend              | yes                  |
| `crates/audio`           | bus mixing, per-tick command dispatch, priority preemption, FMOD backend | yes |
| `crates/net-client`      | collaboration protocol, carry state machine, session interpolation | yes |
| `crates/net-server`      | pure relay (does not understand map content)         | yes                  |
| `crates/plugin-host`     | `.so` plugin loader: manifest, Fiber, scope, registry, ABI | yes             |
| `crates/game`            | the `releste` binary: window loop, sim, plugin boot, map hot-reload | [~] |
| `crates/editor`          | egui editor, auto-generated Schema panels, undo stack | yes                 |
| `tools/content-pipeline` | vanilla assets -> engine formats                     | yes                  |
| `plugins-src/clock`      | sample standalone plugin (cdylib built against the ABI) | yes               |

## Debugging (LLM-friendly tools)

Deterministic, machine-readable tools for chasing behaviour differences from
vanilla Celeste. Full guide: `.agents/skills/releste-vanilla-audit` 6.

```bash
# Per-tick player trace (JSONL, self-describing banner, px/s alongside px/tick)
cargo run --bin releste -- --headless --frames 600 --trace .devtmp/run.jsonl

# Deterministic scenario replay with assertions (exit 1 on mismatch)
cargo run --bin releste -- --script crates/game/tests/scenarios/walk_and_stop.toml

# What the runtime actually parsed (spawn, atlas, tile rows, entities)
cargo run --bin releste -- --dump-map .devtmp/map.json

# Player hitbox + live readout overlay (press `~` in game to toggle)
cargo run --bin releste -- --debug-overlay --screenshot .devtmp/overlay.png --frames 3

# Verify split-source citations (path, line range, optional snippet)
cargo run -p releste-game --example citation_audit -- --coverage
cargo run -p releste-game --example citation_audit -- --find "private void ClimbHop"
```

Scenarios live in `crates/game/tests/scenarios/` - expectations must be
derivable from `references/Celeste.exe.cs.d` (cite file and line), not copied from
whatever the engine currently prints.

### Logging

The console level and the file level are independent, exactly like vanilla: the
console stays quiet in a shipped build while the file keeps the verbosity needed
to diagnose a report.

| Where | Debug build | Release build |
|---|---|---|
| Console | WARN everywhere, INFO for this project | WARN only |
| `log.txt` | INFO | INFO |

- `log.txt` is written next to the executable, like vanilla, and the previous
  session is moved to `LogHistory/log_<yyyyMMdd_HHmmss>.txt` on the next start
  (an empty log is deleted instead of archived). UTC is used for the timestamp
  because the engine carries no timezone database.
- `RELESTE_LOG_FILENAME` picks a different file (vanilla's
  `EVEREST_LOG_FILENAME`); an overridden name is never rotated.
- `--no-log-file` skips the file entirely (vanilla's `--nolog`); the console is
  unaffected.
- `-v` / `-vv` raise the console level to debug / trace, and `--log <directive>`
  or `RUST_LOG` overrides the console directive outright. The file keeps the
  vanilla tier either way, so a lowered console never costs you the log.

## Configuration

Settings are layered, lowest precedence first. Every layer is merged field by
field, and every layer is re-read while the game runs -- no restart:

1. the **compiled-in `config.toml`** (`crates/game/config.toml`, shipped inside
   the binary). It is the complete default, so nothing is hardcoded in Rust;
2. the **user configuration**:
   `$XDG_CONFIG_HOME/releste/config.toml` (fallback `~/.config/releste/config.toml`),
   `~/Library/Application Support/releste/config.toml` on macOS,
   `%APPDATA%\releste\config.toml` on Windows;
3. `<root>/settings.toml` -- a portable / per-install override that deliberately
   beats the user configuration.

`--config <PATH>` or `RELESTE_CONFIG_FILE` replaces layers 2 and 3 with that one
file; layer 1 still applies underneath.

```toml
# Releste configuration.
[keys]
left = ["ArrowLeft"]
right = ["ArrowRight"]
up = ["ArrowUp"]
down = ["ArrowDown"]
jump = ["KeyC"]
dash = ["KeyX"]
grab = ["KeyZ", "KeyV", "ShiftLeft"]

[skin]
# Atlas namespace of the player reskin, e.g. "Foxeline" or "Niko".
# Empty is the vanilla player. Convert a mod with smh2releste first.
name = ""
```

Key names are winit `KeyCode` names and bind by physical position (vanilla
`TranslateKeys`, references/Celeste.exe.cs.d/Celeste/Settings.cs:288). An action may list several keys.

- Editing any layer while the game runs applies it live: `[keys]` takes effect on
  the next key event, `[skin]` rebuilds the atlas and animation table from disk
  and re-uploads the textures, with the player state untouched.
- A missing file, a missing action or an unknown key name falls back to the value
  from the layer below and logs a warning; nothing panics. An empty `[skin] name`
  is not an override either, so a local file that only touches keys keeps the
  user's skin.
- `--skin <NAME>` overrides `[skin]` for one run (tests, quick experiments). A
  pinned `--skin` is *not* hot reloaded.
- `releste --write-config` writes the resolved settings (current values, seeded
  from the compiled-in default when the file does not exist yet) and exits --
  the quickest way to get an editable starting point.
- Writing always targets the user configuration path or an explicit
  `--config`/`RELESTE_CONFIG_FILE`, never `<root>/settings.toml`, which may live
  in a read-only install directory.

## Measured results

`releste-content-pipeline` runs end to end over **every vanilla Celeste asset**, and the
output is read back and validated by the runtime loaders:

```
atlases           : 22
sprites           : 8371
dialogs           : 10
dialog entries    : 5450
maps              : 27
rooms             : 824
entities          : 56440
FMOD banks copied : 7
verified          : 27 maps, 824 rooms, 56440 entities reload OK
```

## What the repository does not contain

Because of distribution licensing, the following is **not committed** (passively
ignored by `.gitignore` and actively blocked by the pre-commit
`restricted-content` hook):

- `references/` (~13 GB): vanilla Celeste executables / DLLs / decompiled source
- `assets/`, `assets-src/`, `resources/`, `maps/Gameplay/`: art / audio / maps derived from vanilla assets
- `libfmod.so` and other shared libraries: FMOD is proprietary, supply your own
- our own binary formats such as `.map`
- any build output

Get `libfmod.so` yourself from <https://www.fmod.com/download> and point
`RELESTE_FMOD_LIB` at it.

## FMOD support

No FMOD binary is vendored (AGENTS.md 4.7). With the `fmod` feature enabled:

- **At build time**: no FMOD library is required or probed. The backend uses
  runtime dynamic loading, so every workspace target builds without the SDK.
- **At run time**: `FmodBackend::new` opens the library with `libloading` and
  **identifies the API generation from its symbols** - the three generations
  have mutually incompatible ABIs, and getting it wrong fails silently:

  | Generation      | Key symbol                  |
  | --------------- | --------------------------- |
  | FMOD Studio     | `FMOD_Studio_System_Create` |
  | FMOD Ex (4.x)   | `FMOD_System_Create`        |
  | FMOD 3.x        | `FSOUND_Init`               |

  Only the Studio generation is directly supported by the engine; the others are
  detected and reported explicitly.

- **Bitness must match**: a 32-bit `.so` cannot be loaded by a 64-bit process and
  vice versa. That case reports `FmodUnusable` with the original `dlopen` error.

### Three traps when using an older FMOD

Older FMOD shared libraries found in the wild frequently hit several of these at
once. Check before launching:

```bash
# 1) Bitness must match the process
file libfmod.so            # ELF 32-bit -> only a 32-bit process can load it
readelf -h libfmod.so | grep -E "Class|Machine"

# 2) Confirm the API generation (this decides whether it can be used at all)
readelf --dyn-syms -W libfmod.so | grep -oE "FMOD_Studio_System_Create|FMOD_System_Create|FSOUND_Init" | sort -u

# 3) Whether it demands an executable stack (modern glibc/kernel refuse, with an obscure error)
readelf -lW libfmod.so | grep GNU_STACK   # RWE means an executable stack is required
```

The symptom of the third is `dlopen` reporting
`cannot enable executable stack as shared object requires: Invalid argument`.
It is the result of **security hardening**, not a corrupt file: you can clear the
flag with `execstack -c libfmod.so` (which modifies the proprietary binary) or
use an older environment that permits executable stacks. The engine does **not**
make that modification on the user's behalf.

Without the `fmod` feature the engine uses `NullBackend`, and the **mixing logic
(preemption / bus volume) remains fully functional and test-covered**. Audio
commands are drained once per game tick; repeated events are not deduplicated.

### The full pipeline has been verified against vanilla Celeste libraries

`crates/audio/src/fmod_studio.rs` is a hand-written FMOD Studio binding built on
`libloading` (symbols resolved at run time, no link-time dependency). Measured
against `references/Celeste/lib64/`:

| Library                     | Architecture | Generation  | Usable           |
| --------------------------- | ------------ | ----------- | ---------------- |
| `lib64/libfmodstudio.so.10` | x86-64       | Studio      | yes               |
| `lib64/libfmod.so.10`       | x86-64       | Ex / low-level | yes            |
| `lib/libfmod.so.10` (32-bit)| i386         | 3.x         | no see above     |

The complete sequence exercised with `libfmodstudio.so.10`:

```
Studio_System_Create(headerversion=0x00011014) -> 0
Studio_System_Initialize                        -> 0
LoadBankFile(Master Bank.bank)                  -> 0
LoadBankFile(Master Bank.strings.bank)          -> 0
LoadBankFile(sfx.bank)                          -> 0   (527 entries)
GetEvent(event:/char/badeline/boss_prefight_getup) -> 0
EventDescription_CreateInstance                 -> 0
EventInstance_Start                             -> 0
System_Update                                   -> 0
```

In other words: **banks produced by the content pipeline load and play in real
FMOD Studio**. (21 of those 527 entries are `snapshot:/...`, which are FMOD
mixing snapshots rather than events.)

The headerversion is not hardcoded: different FMOD releases number it
differently, so `KNOWN_HEADER_VERSIONS` is tried newest to oldest and the one
actually accepted is recorded.

To reproduce (the library is not committed, copy it out of `references/`):

```bash
mkdir -p .fmod && cp references/Celeste/lib64/libfmod*.so.10 .fmod/
cd .fmod && ln -sf libfmod.so.10 libfmod.so && cd ..

RELESTE_FMOD_STUDIO_LIB="$PWD/.fmod/libfmodstudio.so" \
RELESTE_FMOD_BANKS="$PWD/resources/Gameplay/audio" \
LD_LIBRARY_PATH="$PWD/.fmod" \
  cargo test -p releste-audio --features fmod full_studio_pipeline -- --nocapture
```

## Lua cutscene scripts

The `lua` feature enables mlua + vendored LuaJIT (which needs `make` at build
time).

Scripts **cannot touch physics state directly** (AGENTS.md 4.5): `world.*` /
`camera.*` / `audio.*` / `spawn` / `set_player_state` only push `SimCommand`
values onto a queue, which is handed to `CutsceneBridge` once the chunk finishes
and consumed by the simulation on the next frame.

See [`maps/example_cutscene.lua`](maps/example_cutscene.lua).

## Crunch / `.data` payloads (AGENTS.md 13 TODO)

The vanilla `.data` payloads are **not Crunch** - Monocle's `Crunch*` branches
actually read `.png`. They are per-command **pixel RLE**, and
`tools/content-pipeline/src/data.rs` decodes the *packed* atlas pages
(`AtlasData.Packer`) to PNG at build time, so those render directly. The
`PackerNoAtlas` per-sprite pages are still payload-copied (multi-page packer +
per-sprite texture binding not done). The pipeline reports exactly which
textures still need decoding.

## Core invariants

- **Maps are data, not code**: there is no logic inside a `.map`
- **Hot reload never restarts or drops the session**: player position / velocity /
  state / carried objects are all preserved
- **The world is not synced by default**: syncing is declared explicitly with a
  map's `[[sync_rule]]`
- **Lua never touches the simulation**: every side effect is queued as a `SimCommand`
- **Vanilla formats only appear at build time**: the runtime reads only our own formats
- **The simulation uses fixed point**: `dt` is always `Fx` and always 1/60

## Tests

```bash
nix flake check                    # everything (recommended)
cargo test --workspace             # default-feature workspace tests
cargo test --workspace --features releste-script/lua,releste-input/gamepad
                                   # + lua/gamepad (needs make/udev/pkg-config)
cargo test -p releste-reload         # includes hot reload end-to-end (real file watching)
```
