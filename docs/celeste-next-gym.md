# Celeste Next Gym: integration assessment

Status: reference note. Nothing from the external project is vendored or linked
into Releste. The source inspected was `std-microblock/celeste-next-gym` at
commit `8a833d6` (2026-12-22), cloned outside the repository for reading only.
The concrete integrations are four standalone Rust tools: `tools/trace-compare/`
(trace comparison), `tools/map-compare/` (map geometry, spawn, entity/trigger
and collider comparison), `tools/entity-audit/` (entity/trigger coverage
audit) and `tools/scenario-from-trace/` (external trace inputs to a Releste
scenario TOML). None links the game crate or imports external code. Usage,
inputs, report fields and exit codes for all tools are documented in
[`tools/README.md`](../tools/README.md).

The short version: **borrow the measurement infrastructure and the test
methodology, not the simulator implementation.** The external physics core is a
source-informed subset, while Releste deliberately uses fixed-point simulation
and different collision semantics.

## 1. What the external project is

`celeste-next-gym` is a Celeste physics research and training project, not
another engine. Its main parts are:

| Part | What it does | Relevance to Releste |
| --- | --- | --- |
| `crates/celeste-physics` | Pure-Rust deterministic Celeste physics subset (`sim.rs` is about 36,000 lines), map decoder and binary packer | Behavioural reference checklist only; not a drop-in oracle |
| `crates/celeste-wasm` + `web` | Browser WASM bridge and training UI | Delivery/RPC ideas only |
| `mods/CelesteGymCollector` + `services/collector` | Everest mod and loopback service that inject inputs and capture real-game player/entity state | Highest-value part: a real-game ground-truth path |
| `tools/celestetas-trace` | Instrumented CelesteTAS build exporting every executed frame as JSONL | Template for future real-game TAS traces |
| `tools/tas-fidelity` | Replays TAS room segments through `celeste-physics`, compares nine fields, reports first mismatch and coverage | Best process model for a future Releste parity harness |
| `tools/gym-cli` | Agent-oriented CLI for simulation, TAS, fuzz, map checks and rendering | Useful ergonomics; dependent on the external physics API |
| `interactive-recorder` | Shared `celeste-next-gym-trace` v1 format and comparer for web and real-game recordings | Directly compatible with the new Releste trace comparison tool |
| `crates/celeste-fuzz` | Constrained input/timeline search with Rhai expressions | Later idea for automatic regression search |
| Mod entity decoder | Decodes vanilla plus installed mod entity types and marks unknown ones | Audit idea, not a data-model match |

The external project states its fidelity label explicitly:
`source_informed_subset`. It is **not 1:1** with vanilla Celeste. Its own
`docs/architecture.md` lists gaps including corner corrections, DashSlide,
special states, entity coroutines, platform carrying, full input buffering and
systematic real-game regression coverage.

## 2. The boundary: measurement is transferable, physics is not

Releste intentionally differs from vanilla and from the external simulator in
ways that make bit-exact or frame-exact matching impossible by design:

- Releste simulation uses `Fx` fixed-point, fixed 1/60 `dt`, and a fixed 1/2 px
  collision step instead of vanilla's `f32` `movementCounter` remainder
  (`docs/player-parity.md` 2, `docs/intentional-deviations.md`).
- Releste collision is continuous across room boundaries and each room owns
  its tile grid; vanilla lets the player move inside one map-wide grid and
  changes rooms through transitions.
- Releste has implemented states 0 Normal, 1 Climb and 2 Dash. States 3-25 fall
  back to Normal, while vanilla trace rows can legitimately carry those states.
- Releste models death as a dead-body/respawn ease, not `Level.Reload` with the
  full session/room lifecycle. Wind, JumpThru, Boost/Bounce, holdable carry and
  many entity interactions are still missing.
- Releste's anchor is the hitbox top-left; vanilla `Player.Position` is the
  hitbox bottom centre, so a comparison must add `(4, 11)` to Releste `(x, y)`
  before comparing positions.

Consequences for any comparison against real Celeste:

1. Compare normalized fields with a tolerance; do not assert byte identity.
2. Report the first divergent frame and the category of mismatch, rather than
   only pass/fail.
3. Treat unsupported states/features as explicit mismatches or skipped cases,
   never as silent agreement.
4. Do not import the external `celeste-physics` implementation into Releste or
   change Releste's fixed-point design to chase f32 frame identity.

## 3. Practical integration paths, in priority order

### 3.1 Trace comparison now (implemented)

`tools/trace-compare/` contains `releste-trace-compare`, a standalone Rust
binary that reads existing traces without depending on the game crate:

```bash
cargo run -p releste-trace-compare -- \
  --releste .devtmp/releste.jsonl \
  --external path/to/trace.json
```

It accepts:

- Releste `releste.trace.v2` JSONL: schema banner first, then one snapshot per
  tick (`tick` is 1-based and names the state after that tick). Legacy
  `releste.trace.v1` traces are accepted too; they lack `dead`, so death stays
  reported as uncompared for those.
- `celeste-next-gym-trace` v1 JSON bundles. `states[0]` is the initial state
  before any input, so the tool requires `states.len() == inputs.len() + 1` and
  compares Releste ticks against `states[1..]`.
- `TasFrameTrace` JSONL. Rows whose `scene` is not `Level`, or that have no
  `p` object, are skipped and counted. Non-skipped rows are compared in order
  against Releste ticks.

Usage examples:

```bash
# Human report; exit 0 = within tolerance, 1 = mismatch, 2 = bad input/path.
cargo run -p releste-trace-compare -- \
  --releste out.jsonl --external trace.json

# Machine-readable report with a wider tolerance and more listed mismatches.
cargo run -p releste-trace-compare -- \
  --releste out.jsonl --external trace-202.jsonl \
  --tol 0.05 --max-diffs 20 --json
```

Normalized comparison surface:

| Field | Releste source | External source | Rule |
| --- | --- | --- | --- |
| position | `(x + 4, y + 11)` | bundle `pos`; TAS `p.Position` | max component error <= `--tol` |
| speed | `(vx_ps, vy_ps)` | bundle `speed`; TAS `p.Speed` | max component error <= `--tol` |
| state | numeric `state` | bundle `state`; TAS top-level `state` | exact id after name mapping |
| facing | `facing` (-1 or 1) | boolean, `Left`/`Right`, or -1/1 | exact normalized value |
| dashes | `dashes` | bundle `dashes`; TAS `p.Dashes` | exact |
| stamina | `stamina` | bundle `stamina`; TAS `p.Stamina` | absolute error <= `--tol` |
| grounded | `on_ground` | bundle `on_ground`; TAS `p.onGround` | exact |
| ducking | `ducking` | bundle `ducking`; TAS top-level `ducking` | exact; uncompared if absent |
| death | `dead` | bundle `dead`; TAS `p.<Dead>k__BackingField` | exact; uncompared when absent (legacy v1 traces) |

State names map to vanilla ids from `references/Celeste.exe.cs.d/Celeste/Player.cs:349-397`
(`StNormal`/`Normal` = 0 through `StIntroThinkForABit` = 25). Unknown external
state strings remain strings, so they produce a visible mismatch instead of
being guessed.

The report also accounts for transfer context:

- **Room segments.** Compared frames are grouped by the Releste `room` field,
  reporting frame count, mismatching frames and max position/speed error per
  room. External `(sid, mode, room)` segment keys (bundle `map`, TAS top-level
  fields) are grouped separately; bundle traces expose `map.sid`/`map.room`,
  `mode` is `None`.
- **Unsupported states.** Releste dispatches only states 0 Normal, 1 Climb and
  2 Dash. State ids outside that set (or named states and unknown strings) in
  either trace are counted under `unsupported_releste_states` /
  `unsupported_external_states` with a human warning, so a run cannot silently
  look clean by falling back to Normal. Unsupported-state frames are still
  compared on the other fields.

Current limits of the tool:

- It compares only these fields plus the segment/unsupported-state accounting.
  Animation, input edges, timers, wind and entity state are not part of the
  report yet.
- It aligns by frame order; it does not read Releste inputs from the trace.
  External traces must therefore start at the same pre-input state and use the
  same per-tick input sequence. The bundle format's initial state is dropped
  automatically; `TasFrameTrace` rows are already post-update.
- It does not restore state at room-segment boundaries or replay TAS inputs;
  segment keys are reporting/grouping only. Full TAS replay needs the missing
  Releste room-transition and save-state surface described in 3.4.
- Legacy `releste.trace.v1` traces lack `dead`, so `death` is reported under
  `uncompared_fields` for those. Current traces use `releste.trace.v2` and
  emit `dead` from `Player.Dead` semantics (true only during the dead-body
  routine).
- The default `0.01` tolerance is the external comparer's default, not a
  Releste acceptance criterion. Use it first to find the first divergence, then
  classify fixed-point/deferred-feature differences before loosening it.

#### Input bridge to a Releste scenario

`tools/scenario-from-trace/` (`releste-scenario-from-trace`) converts the
input frames of the same two external trace formats into a Releste scenario
TOML consumable by `releste --script`:

```bash
cargo run -p releste-scenario-from-trace -- \
  --external trace.json --out scenario.toml \
  --map 0-Intro.map --trace out.jsonl --note "imported trace"
cargo run --bin releste -- --script scenario.toml
cargo run -p releste-trace-compare -- --releste out.jsonl --external trace.json
```

Mapping rules:

- `move_x` becomes `left`/`right` and `move_y` becomes `up`/`down` (vanilla
  `MoveX`/`MoveY` sign convention: negative is left/up).
- `jump` is true when the external frame is held or pressed (`jump_held ||
  jump_pressed`; TAS `in.jump` OR `in.jumpP0`/`in.jumpP`), so press edges are
  not lost. `grab` is the held grab state.
- `dash` is true on `dash_pressed` or `crouch_dash_pressed`; TAS uses `in.dash`,
  `in.dashP0`/`in.dashP`, `in.cdash`, `in.cdashP0`/`in.cdashP`. Releste has one
  dash button, so the crouch variant relies on the mapped down direction.
- Consecutive equal frames merge into `from`/`to` inclusive `[[input]]`
  segments; all-false frames emit no segment. Skipped non-`Level` or
  playerless TAS rows match `releste-trace-compare`'s alignment, so tick N of
  the scenario corresponds to the compared external frame N.
- `talk_pressed` (bundle extra) and TAS `gly`/aim/feather/talk fields are
  ignored; boolean fields the tool does read must still have the right type.
  The tool translates inputs only, not states; starting room, spawn and session
  state must still match before a trace comparison is meaningful.

### 3.2 Map geometry comparison now (implemented)

`tools/map-compare/` contains `releste-map-compare`, another standalone Rust
binary that never links the game crate. It compares a Releste map dump
(`releste ... --dump-map PATH`, schema `releste.mapdump.v1`) with one room
geometry from the external collector (`GymRoomGeometry` in
`mods/CelesteGymCollector/Source/Protocol.cs` and `GymCapture.cs`). Accepted
external files are a collector response wrapping `observation`, an observation
carrying `room_geometry`, or a bare room geometry object:

```bash
cargo run -p releste-map-compare -- \
  --releste mapdump.json --external reset-response.json

cargo run -p releste-map-compare -- \
  --releste mapdump.json --external geometry.json \
  --room lvl_0 --tol 0.0 --max-diffs 20 --json
```

The external `room` field selects the Releste room by name; `--room` overrides
it and is required for a bare geometry when the dump has more than one room.

| Check | External source | Releste source | Rule |
| --- | --- | --- | --- |
| bounds | `bounds` = `[x, y, w, h]` | room `bounds` `{x, y, w, h}` | each absolute error <= `--tol` (default `0.0` px) |
| dimensions | `width`, `height` | `tiles.width`, `tiles.height` | exact |
| solid grid | `solids[y][x] == '1'` | tile id at row `y`, cell `x` is non-zero | exact over the overlapping cells |
| tile size | `tile_size` | implicit 8 px grid | must be 8 |
| spawn | `player.pos` | room `player` entity nearest room bottom-left, in world space | each axis error <= `--tol`; `player.pos` is the same bottom-centre anchor as the spawn |
| entities | `entities` excluding trigger runtime classes | room `entities` excluding `player` | same vanilla runtime class, paired by nearest position; position error <= `--tol` |
| triggers | `entities` whose runtime class is a trigger | room `triggers` | same runtime class, paired by nearest position; position error <= `--tol` |
| collider | `entities[].collider` = `[left, top, width, height]` relative to entity position | known local rect: triggers `(0, 0, w, h)`, `introCrusher` `(0, 0, w, h)`, `jumpThru` `(0, 0, w, 5)`, `killbox` `(0, 0, w, 32)` | world rect error <= `--tol` when both sides have a known rect |

Entity matching uses the vanilla `Level.cs` loader class, not the map kind
name: 156 of the 161 top-level entity kinds map statically to one runtime class
(so e.g. `spikesUp` and `spikesDown` both compare as `Spikes`); the five
one-to-many/dynamic kinds (`npc`, `rotatingPlatforms`, `yellowBlocks`,
`redBlocks`, `greenBlocks`) plus any unknown kind are reported as unmapped
instead of guessed. All 29 trigger kinds map to their runtime class. Unmapped
kinds/types are listed in the report and do not by themselves fail the run.

When the external JSON has no `entities` array (for example a bare geometry
fixture), entity, trigger and collider checks are reported as not present and
are not failures. Spawn is compared only when both `player.pos` and a Releste
room spawn exist. For matched runtime classes with no collider on either side,
no collider check is counted.

The report contains the matched/mismatched verdict, room names, bounds error,
dimension comparison, cell count, total differing-tile count and the first
`--max-diffs` differing tiles with coordinates, both sides' solidity and the
Releste tile id, plus spawn status, entity/trigger pairing counts, collider
errors, unmatched items and unmapped kind maps. Exit codes match
`releste-trace-compare`: `0` matched, `1` mismatch (including spawn, entity,
trigger or collider mismatch), `2` bad input.

Current limits:

- It compares one room at a time. Only the collider rects listed above are
  derived; other entity classes are position-checked only, and colliderless
  entities only compare positions.
- External `tile_origin` is validated as `[x, y]` but not compared: vanilla
  stores room tiles inside one map-wide grid, while Releste rooms own separate
  tile grids and use world-space room bounds.
- It does not inspect `observation` runtime state such as `entities[].id`,
  entity properties, speed or component state; matching is by runtime class and
  nearest position.
- It reads only the converted JSON dump and a saved geometry JSON. It does not
  launch Celeste, install the collector or parse `.bin` files (AGENTS.md 4.6).
  Fixtures prove the schema and normalization rules; the real-game capture path
  in 3.3 supplies the conversion oracle and its current mismatches.

### 3.3 Real-game collector path (later; highest long-term value)

The external collector is the most useful piece to reproduce for Releste.
It runs a real Celeste/Everest process, injects inputs per physics frame and
observes the genuine game state. Its mature parts are:

- **Input injection and observation.** The mod accepts typed frame inputs
  (`move_x`, `move_y`, `jump_pressed`, `jump_held`, `dash_pressed`,
  `crouch_dash_pressed`, `grab_held`, `talk_pressed`) and returns player fields
  from reflection plus room geometry and entity state. Note the distinction
  between buffered `VirtualButton.Pressed` and the pre-consumption press edges:
  the exporter added separate `*P0` values because `BoostUpdate` consumes dash
  press mid-frame. Any future Releste input comparison must make the same
  press/held distinction explicit.
- **Fast batches.** The collector patches FNA's fixed-step loop so one request
  can execute a batch of physics updates without rendering; its docs report
  both normal-loop and fast-batch consistency measurements. This is useful for
  differential testing throughput, but it is an Everest/FNA-specific technique
  and should not influence Releste's simulation loop.
- **Isolation and ownership.** Each game process gets its own save/tmp paths,
  loopback port, log file and run nonce. The launcher only terminates child
  processes it created after verifying executable path/creation time and
  process identity. This pattern is worth copying for any Releste real-game
  harness.
- **Map geometry as an oracle for conversion.** `gym_reset` returns the 8 px
  solid grid, room bounds, `player.pos` and runtime entity colliders.
  `releste-map-compare` (3.2) now diffs all of these against Releste
  `--dump-map` output: tile solids, bounds, room spawn, runtime entity/trigger
  sets and the known collider rectangles. This catches content-pipeline
  conversion errors even before player physics is compared; only the capture
  itself still needs the real game.

Important caveat: the checked-in E2E runner is still Windows-oriented: it
validates a repository-local `vendor/celeste-game/Celeste.exe`, uses
PowerShell process identity queries and dynamic port exclusion, and builds mod
references from `$(CelesteRoot)..\..\..\vendor\celeste-game`. Those scripts
were not ported.

The mod and collector service themselves were built and smoke-tested on Linux
in a disposable copy of the local Everest install, using Nix-provided Node 24
and .NET SDK 8 without modifying `references/Celeste-with-Everest`:

- Build: `npm ci` and `npm run build` in `services/collector`; `dotnet build
  mods/CelesteGymCollector/Source/CelesteGymCollector.csproj -c Release
  -p:CelesteRoot=<absolute path to the Everest install>`.
- Install: reflink-copy the install without `Mods/` to a scratch directory and
  copy the built `CelesteGymCollector.dll` plus `everest.yaml` into
  `Mods/CelesteGymCollector/` (manifest at the mod root, DLL under `Code/`).
- Launch: run `./Celeste --disable-splash --loglevel info` under a private Xvfb
  display (Mesa llvmpipe OpenGL works) with `EVEREST_SAVEPATH`,
  `EVEREST_TMPDIR`, `CELESTE_GYM_COLLECTOR_PORT`, `CELESTE_GYM_RUN_NONCE` and
  `LIBGL_ALWAYS_SOFTWARE=1`; start `dist/src/index.js` with
  `COLLECTOR_BACKEND=everest`, the matching `EVEREST_COLLECTOR_PORT`,
  `EVEREST_RUN_NONCE`, `EVEREST_PROCESS_ID` (the re-execed child reported by
  `ping`) and `EVEREST_AREA_ID`.
- Verified: `GET /health` reported `ready: true`; `POST /api/simulate` on
  `1-ForsakenCity` returned 17 states for 16 inputs and moved the player from
  `[19, 144]` to `[42, 144]`; `POST /api/gym/reset` loaded area 1 room `1`
  (`320x180`, 52 entities) and area 0 room `0` (`448x180` bounds, 56 entities),
  and `step` (16 frames), `observe` and `close` all succeeded.
- Real-observation limits found: `releste-map-compare` on the captured
  `0-Intro`/`lvl_0` observation matched all 1288 solid cells, the 56x23 room
  dimensions and spawn `[-32, 136]`. It reported a 4 px bounds height
  difference (external 180 vs Releste 184) and five `Wire` position mismatches:
  vanilla `Wire.Position` is `[0, 0]` because its geometry lives in nodes,
  while Releste's dump carries authored coordinates. The external room name
  `0` also differs from Releste's `lvl_0`, so `--room lvl_0` is required on
  this map until map naming or Wire handling is settled.

### 3.4 TAS replay and segment fidelity (later; gate after game parity grows)

The external `TasFrameTrace` + `tas-fidelity` pipeline is the right eventual
regression gate, but most of it is not reachable in Releste yet:

1. `TasFrameTrace` is an append-only exporter patch for CelesteTAS. It emits
   both pre-consumption input edges and all declared fields reachable from
   `Celeste.Player` by walking the base chain, plus a `Level` tail
   (`wind`, `freezeTimer`, `transitioning`, `inventory`, `flags`, collider,
   etc.). Local `references/CelesteTAS-EverestInterop` is a starting point,
   but the patch has not been applied or built here.
2. `tas-fidelity` groups rows into segments by `(sid, mode, room)`, restores a
   snapshot at the first row where `Player.Update` ran, replays row inputs, and
   compares the same nine-field surface. It skips leading transition rows,
   still steps freeze rows so input buffers decay correctly, and reports
   unsupported states separately.
3. Releste cannot yet support that whole loop: there is no in-process library
   API for scenario stepping from arbitrary state, no state restore/save-state
   surface, no room transition/coroutine lifecycle and no Level.Reload death
   flow. Releste traces are per tick from a fresh deterministic session.

Useful methodology to copy even before full TAS replay exists:

- Room-segment anchoring instead of assuming one continuous run.
- Explicit `unsupported` accounting for unimplemented states.
- Separating "leading frames where the player did not update" from real
  physics mismatches; freeze and transitions need distinct treatment.
- Keeping the trace exporter append-only so consumers can ignore unknown keys.

### 3.5 Smaller borrowings

- **Entity coverage audit (implemented in `tools/entity-audit/`).** The
  external project audits the 27 vanilla maps for `Solid`/`Trigger` subclasses
  it does not decode, and its `undecoded-entities` report separates coverage
  hints from evidence from TAS runs. `releste-entity-audit` reads one or more
  `releste.mapdump.v1` dumps and reports every entity/trigger kind occurrence,
  its property names, and an explicit status from the embedded manifest:
  `supported`, `partial`, `placeholder`, `unsupported`, `informational` or
  `unknown`. The manifest covers all 162 entity kinds (161 top-level `Level.cs`
  cases plus `player`) and all 29 trigger kinds; `--manifest PATH` overrides it,
  `--json` emits a machine-readable report, and `--deny placeholder,unknown`
  exits `1` when a denied status is present. The manifest is grounded in
  `docs/implementation-status.md` and the source, not in the external enum
  decoder or the 29-mod compatibility table; keep it updated when a kind moves
  out of placeholder/unsupported. Example:

  ```bash
  cargo run -p releste-entity-audit -- mapdump.json --deny placeholder,unknown
  ```
- **Input-space search.** The external `celeste-fuzz` searches input timelines
  with declarative objectives. A smaller version could search Releste scenario
  inputs (for example, reach a position or peak jump height under constraints)
  once the game is callable as a library or through a stable headless command
  interface. Today Releste's CLI can only replay fixed TOML scenarios from the
  spawn point, so this is a later tool.
- **Interactive recorder / timeline UX.** Checkpointed timelines, contact
  sheets and single-JSON CLI output are useful references for ROADMAP Phase 8
  ghost/replay and for future CelesteTAS-style tooling. They are presentation
  work, not a prerequisite for parity testing.

## 4. Licensing, provenance and repository rules

- The inspected checkout has no root `LICENSE` file; its `Cargo.toml` declares
  MIT. Until that is clarified, do not copy external code, data or documentation
  text into Releste. Use the project as a behavioural/tooling reference only.
- Reference code and decompiled vanilla behavior stay under `references/` and
  `tools/`; they never enter runtime crates or converted assets
  (AGENTS.md 4.6, 10.2). The content pipeline remains the only place that reads
  original `.bin`/`.xnb`/`.meta`/FMOD inputs.
- A real-game collector is a test harness, not an engine dependency. It must
  not add an Everest/FNA/MonoGame dependency to the game binary.
- Any new comparison claim should include the map/room/input segment, the
  tolerance, the exact trace paths and whether the row was a Level frame with
  an actual `Player.Update`. Build-generated or gitignored traces stay out of
  the repository.

## 5. Recommended next steps

1. Use `releste-trace-compare` and `releste-scenario-from-trace` on the
   existing deterministic scenario traces and external web/example traces to
   shake out schema, anchor, unit and state mapping mistakes. This needs no
   real game; segment and unsupported-state accounting makes room transitions
   and unimplemented states visible.
2. Run `releste-entity-audit` over the converted map dumps to prioritize which
   placeholder/partial/unsupported kinds actually occur, and use `--deny` as a
   regression gate once the manifest classifications match a release target.
3. Run `releste-map-compare` over captured real `gym_reset` observations per
   room to validate bounds, solid tiles, spawn, entity/trigger presence and
   known colliders. The first Linux capture (`0-Intro`/`lvl_0`) already found
   the Wire position and 4 px bounds-height differences noted in 3.3; resolve
   whether each is a conversion gap or a comparison rule.
4. Port the Windows-only E2E runner checks (repository-local `Celeste.exe`,
   PowerShell process identity, dynamic port exclusion) or add a documented
   Linux wrapper around the manual smoke path. Do not wire it into CI until
   that works reliably.
5. Trace schema v2 now emits `dead`, and scenario assertions can check
   `facing`, `ducking` and `dead` (plus the existing state/position fields).
   Add further trace fields (for example phase, wind or dash timers) only when
   the simulation has a real value to report; keep optional fields explicit
   and never fake agreement.
6. Revisit TAS replay after room transitions, more player states and a
   save/restore or in-process room-step API exist. At that point the
   `TasFrameTrace` exporter contract and segment-diff report shape are the
   right blueprint for a gate.
