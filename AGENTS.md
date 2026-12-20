# Releste Project Agent Constraints

## 1. Project Goals

Releste is a **from-scratch rewrite** of a 2D precision platformer engine with
the following objectives:

- **Pixel-level parity in platforming play** - once in normal gameplay (not
  menus or the editor), the same input and a fixed RNG seed reproduce vanilla
  Celeste frames at 99% pixel identity.
- **Hot-reloadable maps as a first-class citizen** - change `.map` files while
  running and they take effect in seconds without restarting the process.
- **Reuse original Celeste art, audio, and map data** - convert once offline,
  load only the engine-native format at runtime.
- **Client-authoritative networking** - the server is a pure relay; world state
  is not synchronized by default. "Unsynchronized worlds" are a feature, not a
  bug.
- **Cross-platform** (Windows, Linux, macOS, and potentially Wasm).
- **Full control** - not built on Everest, FNA, or MonoGame.

**This is not a Celeste remake.** The entity system, map format, scripting layer
and networking layer are redesigned; the deliberate differences from vanilla are
listed in `docs/intentional-deviations.md`, with player-level deviations in
`docs/player-parity.md` 2.

## 2. Locked Technology Stack

| Layer | Technology | Notes |
|---|---|---|
| Language | **Rust** (stable, edition 2024) | Unified across the project |
| Rendering | **wgpu** + **winit** | No OpenGL, no SDL rendering layer |
| Audio | **kira** (cpal transport) | Open source, wasm-capable. FMOD is an optional runtime plugin only - see 4.7 |
| Scripting | **mlua** (feature = `luajit`, `vendored`) | Cutscenes + per-room logic |
| Networking (transport) | **laminar** (default) / **quinn** (optional) | Semi-reliable UDP / QUIC |
| Server | **tokio** + **laminar** | Pure relay |
| Serialization | **serde** + **bincode** (runtime) / **toml** (config) | No JSON for binary data |
| Editor UI | **egui** | Auto-generate panels from entity schemas |
| Logging | **tracing** + **tracing-subscriber** | Structured with spans |
| Errors | **thiserror** (libraries) / **anyhow** (applications) | Libraries must not expose anyhow |
| Testing | **cargo test** + **proptest** | Use proptest for critical algorithms |
| CLI | **clap** | - |

**Prohibited:** `bevy_ecs`, `godot`, `macroquad`, `piston`, or any library binding
to MonoGame/XNA/FNA.

### 2.1 Rust versions

- **Edition 2024.** Adopt a new stable edition as soon as it ships; never
  downgrade without an issue.
- `rust-toolchain.toml` pins the development toolchain and is the single source
  for Cargo and Nix. Keep it on the latest stable release.
- `Cargo.toml` `rust-version` is the **MSRV** and tracks the edition floor
  (1.88, needed for edition-2024 let-chains). Raise it when the code
  uses a newer feature; do not raise it casually.
- Do not add `#![feature(...)]`; the workspace builds on stable.

## 3. Repository Structure

```text
releste/
  AGENTS.md         # cross-crate rules (this file)
  crates/           # kernel, world, map, reload, render, audio, input, script,
                    #   plugin-host, net-client, net-server, editor, game, math
  tools/            # content-pipeline (vanilla assets -> engine formats)
  plugins-src/      # sample plugin sources (standalone cdylib workspace)
  docs/             # design notes, parity ledgers, implementation status
  plugins/          # runtime plugin manifests + .wasm / .so (hot-plugged)
  maps/<ns>/        # authored maps
  resources/<ns>/   # atlas/, audio/, dialog/, skins/ material packs
  libs/             # optional user-provided native libraries
```

- **Namespaces are shared.** `maps/<namespace>/` and `resources/<namespace>/`
  use the same namespace string; a missing namespace warns, never crashes.
- **Nothing under `plugins/`, `resources/` or `libs/` is compiled into the
  binary.** They are read at runtime, which is what makes them hot-pluggable.
- **Cargo workspace.** One `Cargo.lock`, versions in
  `[workspace.dependencies]` (see 4.8).
- **Rules nest.** Module contracts live in `crates/*/AGENTS.md` and
  `tools/content-pipeline/AGENTS.md`, and load only when that area is read. Link
  to them instead of restating a module rule here.

Full annotated tree and the distribution layout: `docs/repository-layout.md`.

## 4. Core Invariants

Violating any of the following is an automatic rejection in code review.
Rationale and failure modes: `docs/core-invariants.md`.

### 4.1 Kernel must not know game logic

`crates/kernel/` must not depend on `world`, `render`, `audio`, `script`, `map`
or any business crate. It knows only `Service`, `EventBus` and `FrameId`.

### 4.2 Maps are data, not code

`.map` files contain no logic. Entities reference the registry by
`EntityKindId`; map Lua may only use the high-level host surface (`world`,
`camera`, `audio`, and the queueing helpers `spawn`, `set_player_state`,
`end_cutscene`).

### 4.3 Hot reload must not restart or lose session state

After a `.map` edit, player position, velocity, state and carried objects are
preserved, static entities are diffed by stable ID, and the camera is
recalculated but not reset. If a change cannot be a patch, extend the patch set;
never restart the process.

### 4.4 Worlds are not synchronized by default

The server is a relay: avatars, cooperative protocol messages and explicitly
declared sync events only. Synchronization is opt-in per entity through a map
`sync_rule`; do not add "sync everything" fallbacks.

### 4.5 Cutscenes must not touch simulation

Lua queues `SimCommand` values on the `CutsceneBridge`; the simulation consumes
them next tick. Lua never holds `&mut World` and never modifies physics.

### 4.6 Original formats only appear at build time

Runtime crates must not parse `.bin`, `.xnb`, `.meta` or FMOD `.bank`. Those
formats exist only in `tools/content-pipeline/`.

### 4.7 FMOD is optional and user-provided (legacy path)

The default stack is kira + cpal. FMOD exists only as an optional runtime
plugin: do not vendor it, do not link/probe/`dlopen` it at build time, and fall
back to kira with the documented `tracing::warn` when the user library is
missing. Sound must keep working from converted assets.

### 4.8 Dependency additions

`[workspace.dependencies]` is the allow-list. Add a dependency there first (or
open an issue to discuss); do not add a direct per-crate dependency outside it.

## 5. Code Style

Examples and rationale: `docs/code-style.md`.

### 5.1 Rust

- `#![deny(warnings)]` in CI; any local `#[allow]` needs a reason.
- All public APIs have doc comments; `unsafe` blocks carry `// SAFETY:`.
- `thiserror` for library errors; libraries must not panic - propagate `Result`.
  The one allowed panic is startup wiring (`Kernel::with` with a duplicate
  service id, `crates/kernel/AGENTS.md`). Applications may use `anyhow` with
  context.
- **Simulation uses `Fx` (fixed-point), never `f32`.** Convert at the render or
  input boundary only.
- Never swallow errors; log at least `tracing::warn` with context.
- Prefer `flume` / `crossbeam` channels over shared mutable state.
- Avoid allocations on hot paths (pre-allocate, `SmallVec`, object pools).
- Use SIMD only when a profile shows the stage over budget (8.1).

### 5.2 Naming

- Types `PascalCase`; functions/variables/modules `snake_case`; constants
  `SCREAMING_SNAKE_CASE`.
- No Hungarian notation, no `_t` / `_p` suffixes; modules name their content,
  not their layer (`mixer`, `batch`, not `utils`).

### 5.3 Commits

- One logical change per commit.
- **Conventional Commits**: `type(scope)!: imperative summary`, subject <= 72
  characters, no trailing period.
  - Types: `build` `chore` `ci` `docs` `feat` `fix` `perf` `refactor` `revert`
    `style` `test`.
  - Scope is the crate/module (`player`, `map`, `render`, ...), `workspace` or
    `repo`; several scopes are comma-separated (`fix(game,render): ...`).
  - `!` marks a breaking change.
- The `commit-msg` hook (`nix/hooks.nix`,
  `nix/scripts/releste-check-commit-msg.sh`) enforces this. Merge commits,
  git-generated `Revert "..."` and `fixup!` / `squash!` / `amend!` are exempt.
- Asset-conversion commits include the source asset path(s).

### 5.4 Text and encoding

- Every tracked file is **ASCII** (`0x00`-`0x7F`). Localisation catalogs under
  `locales/`, `CONTRIBUTING-i18n.md` and the Chinese translations (`*.zh.md`)
  are exempt (the hook also exempts `*l10n*`, `*i18n*`, `*locale*`, `*.po`,
  `*.ftl`, `*.zh.md`).
- Comments, docs and commit messages are English; a `*.zh.md` file is a
  translation of its English original, which stays authoritative.
- Use `->`, `x`, `<=` / `>=`, `...`, `-`, and `AGENTS.md 5.4` instead of the
  corresponding Unicode glyphs; draw trees with ASCII (`|--`, `` `-- ``, `|`).
- `nix build .#checks.<system>.pre-commit` runs the ascii, whitespace, eof,
  line-ending, nixfmt and rustfmt hooks over the whole tree.

## 6. Common Commands

```bash
# Build
cargo build --workspace
cargo build -p releste-editor --release

# Run
cargo run -p releste-editor                       # map editor
cargo run -p releste-net-server -- --port 7777    # server
cargo run --bin releste                           # game

# Content pipeline (run once)
cargo run -p releste-content-pipeline -- \
  --source ../assets-src \
  --output ../assets \
  --namespace Gameplay \
  --verify

# Test
cargo test --workspace
cargo test -p releste-game -- --ignored           # print-only rendering diagnostics

# Lint / format
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
nix build .#checks.<system>.pre-commit

# Profiling
cargo flamegraph --bin releste
```

## 7. Module Contracts

Only the cross-crate invariants are listed here; each contract file has the
types, rules and verification commands.

- **7.1 `kernel`** - `crates/kernel/AGENTS.md`. `dt` is always `Fx` and `1/60`.
- **7.2 `world`** - `crates/world/AGENTS.md`. Entity ID is
  `blake3(area_id || room_name || kind_id || x || y)`, first 8 bytes.
- **7.3 `map`** - `crates/map/AGENTS.md`. Format is normative in ROADMAP
  Appendix E; a schema change is a `MAP_VERSION` bump + chained migration +
  golden fixture.
- **7.4 `reload`** - `crates/reload/AGENTS.md`. Hot reload preserves player and
  carried state and never restarts the process (4.3).
- **7.5 `script`** - `crates/script/AGENTS.md`. Lua queues `SimCommand` and never
  touches `World` (4.5).
- **7.6 `net-client`** - `crates/net-client/AGENTS.md`. `Up` / `Down` /
  `CarryMode`, carry state machine, client-authoritative relay (4.4).
- **7.7 `content-pipeline`** - `tools/content-pipeline/AGENTS.md`. Asset mapping,
  `.atlas` layout, `--flat`, bank decoding (4.6).

## 8. Performance and Testing

### 8.1 Budgets

Target frame time: 16.67ms (60 FPS).

| Stage | Budget | Monitoring |
|---|---|---|
| Input sampling | < 0.1ms | `tracing::span` |
| Simulation tick | < 2ms | `tracing::span` |
| Lua cutscene | < 0.5ms | `mlua` internal timing |
| Render submission | < 4ms | `wgpu` timestamp query |
| Audio | < 0.5ms | kira mixer callback timing |
| Networking | < 0.5ms | custom counters |

Use `tracing` spans in production with 1% sampling. If a stage exceeds its budget
by 2x, open an issue to discuss.

### 8.2 Testing strategy

| Layer | Strategy |
|---|---|
| `kernel` | Unit + property tests (monotonic frame IDs, event order) |
| `world` | Unit + snapshot roundtrip (`snapshot` -> `restore` is idempotent) |
| `map` | Roundtrip (parse -> serialize -> parse equals the document) |
| `reload` | Property tests (random patch sequences, world invariants hold) |
| `content-pipeline` | Golden tests (original samples -> expected output) |
| End-to-end | Headless client x 2 on local network, cooperative scenarios |

**Exception:** pure rendering and pure UI code get a manual checklist instead
(linked from the crate's `AGENTS.md`).

## 9. Hot Reload Workflow

This is the core capability of the project. **No PR may regress it.**

1. The user edits a `.map` in the editor and saves.
2. `reload`'s `FileWatcher` triggers (100ms debounce).
3. `map` parses the new file.
4. `reload::diff(old, new)` yields `Vec<Patch>`.
5. `Reload::apply(&mut world, patches)` applies the batch: player/carried state
   preserved, static entities diffed by ID, conflicts resolved
   (`crates/reload/AGENTS.md`).
6. `render` receives `WorldChanged` and rebuilds affected GPU resources.
7. The user sees the change with the session uninterrupted.

**Acceptance:** move a wall corner, save, see the change, player not ejected, no
frame drops.

## 10. Documentation and Status

### 10.1 Status lives in `docs/`

This file is **normative**: it states what must be true, not what is implemented
today. Implementation status, open TODOs, known defects and "not done yet"
caveats live in `docs/implementation-status.md`; the plan lives in `ROADMAP.md`.

- Do not add checkboxes, status tables, dates, counts or "currently / not yet"
  notes to this file.
- When a rule cannot be met yet, implement the smallest real step, keep the rule,
  and add an honest row to `docs/implementation-status.md` in the same commit.
- A test, hook or CI check is the only proof a rule holds; if none can express
  the rule, say so in the section that states it.

### 10.2 Reference material

- Vanilla behaviour is the reference; its structure is not. A ported behaviour
  records the source it follows in the implementing comment, so the port can be
  audited (`docs/player-parity.md`).
- Reference material lives under `references/`. Only `references/README.md`
  (ASCII-only), the `references/*.png` screenshots, and git submodule links
  declared in `.gitmodules` are tracked; vanilla binaries, decompiled sources,
  and other third-party content stay local and gitignored. Reference code,
  assets, and strings never enter the build, a commit message, or a runtime
  crate (4.6).
- Third-party networking designs are informational only. Releste is not
  compatible with any of them, adopts no rollback or world-sync model (4.4),
  and a paper or a link is not a dependency.

---

**Final note:** If any rule here blocks the right thing, open an issue to discuss
changing this file instead of bypassing it.
