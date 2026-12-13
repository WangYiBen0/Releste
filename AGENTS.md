# Releste Project Agent Constraints

## 1. Project Goals

Releste is a **from-scratch rewrite** of a 2D precision platformer engine with the following objectives:

- **Hot-reloadable maps as a first-class citizen** - change `.map` files while running and they take effect in seconds without restarting the process.
- **Reuse original Celeste art, audio, and map data** - convert once offline, load only the engine-native format at runtime.
- **Client-authoritative networking** - the server is a pure relay; world state is not synchronized by default. "Unsynchronized worlds" are a feature, not a bug.
- **Cross-platform** (Windows, Linux, macOS, and potentially Wasm).
- **Full control** - not built on Everest, FNA, or MonoGame.

**This is not a Celeste remake.** Celeste is a reference. The entity system, map format, scripting layer, and networking layer are all redesigned.

## 2. Locked Technology Stack

| Layer | Technology | Notes |
|---|---|---|
| Language | **Rust** (stable, edition 2024) | Unified across the project |
| Rendering | **wgpu** + **winit** | No OpenGL, no SDL rendering layer |
| Audio | **kira** (cpal transport) | Open source, wasm-capable. FMOD is an optional runtime plugin only - see 4.7 and `docs/audio-de-fmod.md` |
| Scripting | **mlua** (feature = `luajit`, `vendored`) | Cutscenes + per-room logic |
| Networking (transport) | **laminar** (default) / **quinn** (optional) | Semi-reliable UDP / QUIC |
| Server | **tokio** + **laminar** | Pure relay |
| Serialization | **serde** + **bincode** (runtime) / **toml** (config) | No JSON for binary data |
| Editor UI | **egui** | Auto-generate panels from entity schemas |
| Logging | **tracing** + **tracing-subscriber** | Structured with spans |
| Errors | **thiserror** (libraries) / **anyhow** (applications) | Libraries must not expose anyhow |
| Testing | **cargo test** + **proptest** | Use proptest for critical algorithms |
| CLI | **clap** | - |

**Prohibited:** `bevy_ecs`, `godot`, `macroquad`, `piston`, or any library binding to MonoGame/XNA/FNA.

## 3. Repository Structure

```text
releste/
  Cargo.toml            # workspace
  Cargo.lock
  AGENTS.md             # this file
  CONTRIBUTING-i18n.md  # localisation workflow (contains catalog examples)
  ROADMAP.md            # phased plan + Appendix A-E specs
  README.md
  flake.nix / flake.lock
  rust-toolchain.toml
  nix/                  # flake modules + lint scripts (pre-commit hooks, toolchain)
  docs/                 # design notes: audio-de-fmod, i18n, player-parity, status
  locales/<locale>/     # editor UI catalogs; the only non-ASCII files 5.4 allows

  crates/
    kernel/             # main loop, ServiceRegistry, EventBus, FrameId
    world/              # ECS, EntityRegistry, Schema, components
    map/                # map parsing/serialization/diff
    reload/             # FileWatcher, Patch, conflict resolution
    render/             # wgpu renderer, camera, batching
    audio/              # mixer + backend trait (kira default, FMOD optional plugin)
    input/              # input sampling (1kHz), virtual buttons
    script/             # mlua integration, CutsceneBridge
    plugin-host/        # plugin loader, Fiber/scope, capability registry
    net-client/         # client networking (avatar, coop protocol)
    net-server/         # server (binary crate)
    editor/             # egui map editor (binary crate)
    game/               # the `releste` game binary (window, sim, plugin boot)
    math/               # fixed-point Fx, Vec2, Rect

  tools/
    content-pipeline/   # original assets -> engine format (binary crate)

  plugins-src/          # sample plugin sources (standalone cdylib crates,
                        #   own workspace; see plugins-src/clock/README.md)

  # ---- runtime / distribution layout (ROADMAP Appendix C) ------------
  # What the shipped tree looks like. The game resolves all of these
  # relative to its own executable -- never a hard-coded absolute path.
  plugins/              # plugin manifests + .wasm / .so artifacts, hot-plugged
  maps/<namespace>/     # authored maps; namespace matches the atlas namespace
  resources/<namespace>/ # material packs: atlas/, dialog/, audio/, skins/
  libs/                 # optional user-provided native libs (only the legacy
                        #   FMOD plugin needs them)

  # ---- build inputs (gitignored) ------------------------------------
  assets-src/           # original Celeste assets (user-provided)
  assets/               # converted output (gitignored; see README)
  references/           # vanilla Celeste binaries/decompiled sources (~13 GB, not committed)
```

**Namespaces are shared.** `maps/<namespace>/` and `resources/<namespace>/` use the *same* namespace string, so an atlas and the rooms consuming it resolve together. A missing namespace is a warning, never a crash.

**Nothing here may be compiled into the binary.** `plugins/`, `resources/` and `libs/` are read at runtime - that is what makes them hot-pluggable (see ROADMAP Appendix D).

**Cargo workspace.** All crates share one `Cargo.lock`; use `[workspace.dependencies]` to unify versions.

**Rules nest.** This root file holds the cross-crate invariants. Module contracts live next to the code (`crates/kernel/AGENTS.md`, `crates/world/AGENTS.md`, `crates/map/AGENTS.md`, `crates/reload/AGENTS.md`, `crates/script/AGENTS.md`, `crates/net-client/AGENTS.md`, `tools/content-pipeline/AGENTS.md`) and are loaded only when that area is read. Do not restate a module rule here - link to the nested file.

## 4. Core Invariants

Violating any of the following is an automatic rejection in code review.

### 4.1 Kernel Must Not Know Game Logic

`crates/kernel/` **must not** depend on `world`, `render`, `audio`, `script`, or any business crate. The kernel only knows the `Service` trait, `EventBus`, and `FrameId`.

### 4.2 Maps Are Data, Not Code

`.map` files must **never** contain logic. Entities only reference the engine registry via `EntityKindId`. Lua scripts in maps may only interact with high-level APIs such as `world`, `camera`, and `audio`.

### 4.3 Hot Reload Must Not Restart or Lose Session State

After modifying a `.map` file:

- Player position, velocity, and state **must be preserved**.
- Carried objects **must be preserved**.
- Static entities are diffed by ID.
- The camera is recalculated but not reset.

If any map change requires a restart to take effect, discuss it before implementing.

### 4.4 Worlds Are Not Synchronized by Default

The networking layer must **not** assume that any entity needs to be synchronized. Synchronization must be explicitly declared in the map:

```toml
[[sync_rule]]
kind = "SharedDoor"
mode = "flag"
flag = "door_open"
```

The server **does not understand** map content. It only relays: player avatars, cooperative protocol messages, and explicitly synchronized events.

### 4.5 Cutscenes Must Not Touch Simulation

Lua scripts drive the simulation via the `CutsceneBridge` command queue. **Lua must never directly modify physics state.**

### 4.6 Original Formats Only Appear at Build Time

Runtime crates (`crates/`) must **not** contain parsing code for `.bin`, `.xnb`, `.meta`, or FMOD `.bank` files. These only appear in `tools/content-pipeline/`.

### 4.7 FMOD Is Optional and User-Provided (Legacy Path)

The default audio stack is fully open source (kira + cpal, AGENTS.md 2).
FMOD survives only as an **optional runtime plugin**
(`plugins-src/audio-fmod/`, see `docs/audio-de-fmod.md`) for bit-exact
vanilla mixing and for mods that ship FMOD banks. Rules for that plugin:

- Do not vendor FMOD binaries. The core workspace must not link, probe, or
  dlopen FMOD at build time; only the plugin may `libloading`-open it.
- If the plugin is selected but the library is missing, log the error
  below with `tracing::warn` and fall back to the kira backend:

```
error: FMOD library not found.
Download from https://www.fmod.com/download
Place libfmod.so / fmod.dll / libfmod.dylib in:
  - Linux: /usr/local/lib/ or $LD_LIBRARY_PATH
  - Windows: alongside the .exe
  - macOS: /usr/local/lib/ or DYLD_LIBRARY_PATH
```

- The game must remain fully playable with sound when the plugin is absent
  (converted assets cover the vanilla sound set; unconverted mod banks are
  the only loss).

## 5. Code Style

### 5.1 Rust

- `#![deny(warnings)]` in CI; if locally allowing warnings with `#[allow]`, include a clear reason.
- All public APIs must have doc comments.
- Use `thiserror` for error types; **libraries must not panic** - propagate errors with `Result`. The one intentional exception is startup wiring (`Kernel::with` on a duplicate service id), documented in `crates/kernel/AGENTS.md`.
- Applications (`bin`) may use `anyhow`, but must include context.
- Prefer `crossbeam` or `flume` channels for concurrency; **avoid shared mutable state**.
- Avoid allocations on hot paths (pre-allocate `Vec`s, use `SmallVec`, use object pools).
- Only use SIMD if profiling proves it necessary.

### 5.2 Naming

- Types: `PascalCase`; functions/variables: `snake_case`.
- Constants: `SCREAMING_SNAKE_CASE`.
- Modules: `snake_case`.
- **No Hungarian notation**; do not use `_t` or `_p` suffixes.

### 5.3 Commits

- One logical change per commit.
- **Conventional Commits**: `type(scope): imperative summary`, subject <= 72 chars,
  no trailing period.
  - `type`: any Conventional Commits type - `build` `chore` `ci` `docs` `feat`
    `fix` `perf` `refactor` `revert` `style` `test`. Add `!` before `:` for a
    breaking change (`feat(map)!: ...`).
  - `scope`: optional; the affected crate/module (`player`, `map`, `render`, ...),
    or `workspace` / `repo` for tree-wide changes. Several scopes are allowed,
    comma-separated: `fix(game,render): ...`.
  - `fix(player): collide across room seams and snap to world-cell edges`
  - `feat(map): add dump_rooms example for seam analysis`
  - `chore(workspace): normalize all package and binary names to releste`
- The `commit-msg` hook (`nix/hooks.nix`, script in
  `nix/scripts/releste-check-commit-msg.sh`) rejects a subject that breaks this
  rule. Merge commits, git-generated `Revert "..."` and temporary
  `fixup!` / `squash!` / `amend!` subjects are exempt.
- For commits involving original asset conversion, include the source asset path(s).

### 5.4 Text and encoding

- Every tracked file is **ASCII-only** (`0x00`-`0x7F`). The editor's localisation
  catalogs under `locales/<locale>/` are the only exception; the ASCII gate
  exempts paths matching `*l10n*`, `*i18n*`, `*locale*`, `*.po` and `*.ftl`.
- Comments, documentation and commit messages are written in English.
- Use ASCII forms: `->` instead of an arrow glyph, `x` instead of a
  multiplication sign, `<=` / `>=` instead of the comparison glyphs, `...`
  instead of an ellipsis, `-` instead of an em dash, and `15.7` (or
  `AGENTS.md 15.7`) instead of a section sign.
- Box-drawing characters are not allowed either: draw trees and diagrams with
  ASCII (`|--`, `` `-- ``, `|`) and keep the columns aligned.
- The `ascii` pre-commit hook checks every staged file, and
  `nix build .#checks.<system>.pre-commit` runs the same check over the whole
  tree. Run `grep -nP '[^\x00-\x7F]' <files>` before committing.

## 6. Common Commands

```bash
# Build
cargo build --workspace
cargo build -p releste-editor --release

# Run
cargo run -p releste-editor                       # map editor
cargo run -p releste-net-server -- --port 7777    # server
cargo run --bin releste                   # game

# Content pipeline (run once)
cargo run -p releste-content-pipeline -- \
  --source ../assets-src \
  --output ../assets \
  --namespace Gameplay \
  --verify

# Test
cargo test --workspace
cargo test -p releste-game -- --ignored          # print-only rendering diagnostics

# Profiling
cargo flamegraph --bin releste
```

## 7. Key Module Contracts

Detailed contracts live next to the code and load only when that area is read.
Only the cross-crate invariants stay here.

### 7.1 `kernel`

Contract: `crates/kernel/AGENTS.md`. `dt` is always `Fx` and always `1/60`; the
kernel knows no game logic (4.1).

### 7.2 `world`

Contract: `crates/world/AGENTS.md`. Every map entity has a stable ID:
`blake3(area_id || room_name || kind_id || x || y)`, first 8 bytes.

### 7.3 `map`

Contract: `crates/map/AGENTS.md`. The format is normative in ROADMAP Appendix E;
a schema change is a `MAP_VERSION` bump + chained migration + golden fixture.

### 7.4 `reload`

Contract: `crates/reload/AGENTS.md`. Hot reload preserves player and carried
state and never restarts the process (4.3).

### 7.5 `script`

Contract: `crates/script/AGENTS.md`. Lua queues `SimCommand`; it never touches
`World` or physics directly (4.5).

## 8. Performance Budget

Target frame time: 16.67ms (60 FPS). Budgets:

| Stage | Budget | Monitoring |
|---|---|---|
| Input sampling | < 0.1ms | `tracing::span` |
| Simulation tick | < 2ms | `tracing::span` |
| Lua cutscene | < 0.5ms | `mlua` internal timing |
| Render submission | < 4ms | `wgpu` timestamp query |
| Audio | < 0.5ms | kira mixer callback timing |
| Networking | < 0.5ms | custom counters |

**If any stage exceeds its budget by 2x, open an issue to discuss.** Use `tracing` spans in production with 1% sampling.

## 9. Testing Strategy

| Layer | Strategy |
|---|---|
| `kernel` | Unit tests + property tests (monotonic frame IDs, event order) |
| `world` | Unit tests + snapshot roundtrip (`snapshot` -> `restore` must be idempotent) |
| `map` | Roundtrip (parse -> serialize -> parse, results equal) |
| `reload` | Property tests (random patch sequences, world invariants hold) |
| `content-pipeline` | Golden tests (original samples -> expected output) |
| End-to-end | Headless client x 2, local network, run cooperative scenarios |

**Exception for not writing tests:** pure rendering code, pure UI code. In those cases, maintain a manual checklist.

## 10. Hot Reload Workflow

This is the core capability of the project. **No PR may regress it.**

1. User edits `.map` in the editor and saves.
2. `reload` crate's `FileWatcher` triggers (100ms debounce).
3. `map` crate parses the new file.
4. `reload::diff(old, new)` generates `Vec<Patch>`.
5. `Reload::apply(&mut world, patches)` applies the batch:
   - Player/carried state preserved.
   - Static entities diffed by ID.
   - Conflicts handled per 7.4.
6. `render` receives `WorldChanged` event and rebuilds affected GPU resources.
7. User sees changes; **session is uninterrupted.**

**Acceptance:** move a wall corner, save, see change, player not ejected, no frame drops.

## 11. Cooperative Networking Protocol

Client-authoritative, server relay; synchronization is opt-in (4.4). Message
enums, `CarryMode` and the carry rules live in `crates/net-client/AGENTS.md`.

## 12. Asset Pipeline

**Convert once offline; do not do this at runtime.** Original formats never
reach `crates/` (4.6). The mapping, `.atlas` layout, `--flat` rule and bank
decoding contract live in `tools/content-pipeline/AGENTS.md`.

## 13. Status Lives in `docs/`

This file is **normative**: it states what must be true, not what is implemented
today. Implementation status, open TODOs, known defects and "not done yet"
caveats live in `docs/implementation-status.md` (per subsystem) and the phases in
`ROADMAP.md`.

- Do not add checkboxes, status tables, dates, counts or "currently / not yet"
  notes to this file.
- State the required end state here; record the gap in `docs/` and link it from
  the code or design note that owns the gap.
- When a rule cannot be met yet, implement the smallest real step, keep the rule,
  and add an honest row to `docs/implementation-status.md` in the same commit.
- A test, hook or CI check is the only proof a rule holds; if none can express
  the rule, say so explicitly in the section that states it.

## 14. References

- Original Celeste decompiled source (`src.cs`) - **behavioral reference only**, not structural reference for code.
- CelesteNet / MiaoNet protocol design - **networking reference only**; do not adopt their "world sync" assumptions.
- GGPO rollback paper - **not adopted, but worth reading**.

## 15. Hard Constraints for AI Agents

1. **Do not add new crates** unless already listed in `[workspace.dependencies]`, or first open an issue to discuss.
2. **Keep `Cargo.toml` on the newest stable edition** (currently 2024) and let `rust-version` track the edition floor; do not downgrade either without an issue.
3. **Do not import any business crate** in `crates/kernel/`.
4. **Do not put logic in maps** - only data.
5. **Do not write hot-reload code** that requires restart to take effect.
6. **Do not assume world synchronization** - sync is opt-in.
7. **Do not use `f32` for simulation** - use `Fx` (fixed-point).
8. **Do not panic** - use `Result`.
9. **Do not silently swallow errors** - at minimum use `tracing::warn`.
10. **Do not commit unformatted code** - run `cargo fmt` and `cargo clippy` first.

Violating any of these results in PR rejection and required fixes.

---

**Final note:** This file evolves with the project. If any rule blocks the right thing, **open an issue to discuss modifying this file** rather than bypassing it.
