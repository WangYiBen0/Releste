# Releste tools

Standalone developer tools for conversion, parity checks and coverage audits.
Everything here lives outside the runtime crates: no tool links
`releste-game`, and nothing imports code from an external project
(`AGENTS.md` 4.6 and 10.2).

| Path | Package / binary | Reads | Purpose |
| --- | --- | --- | --- |
| `content-pipeline/` | `releste-content-pipeline`, `smh2releste` | vanilla assets, Everest skin packs | Offline conversion into engine formats |
| `entity-audit/` | `releste-entity-audit` | `releste.mapdump.v1` JSON | Entity/trigger coverage and status audit |
| `map-compare/` | `releste-map-compare` | `releste.mapdump.v1` JSON, collector geometry JSON | Room bounds, solid tiles, spawn, entities, triggers and colliders |
| `trace-compare/` | `releste-trace-compare` | `releste.trace.v2` JSONL (legacy v1 accepted), external trace JSON/JSONL | Per-frame player-state comparison |
| `scenario-from-trace/` | `releste-scenario-from-trace` | external trace JSON/JSONL | Convert external inputs into a Releste scenario TOML |

The four parity/audit tools consume saved data only. The real-game capture
process that feeds `releste-map-compare` and `releste-trace-compare` is
described in [`../docs/celeste-next-gym.md`](../docs/celeste-next-gym.md) 3.3;
the collector and mod are not part of this workspace and are not vendored.

## Common conventions

- Run Cargo commands from the repository root. Each tool is its own workspace
  member and can also be built directly:
  `cargo build -p releste-trace-compare`.
- Generated dumps, traces, observations and converted assets are disposable
  test artifacts. Put them under `/tmp/` or an ignored directory and never
  commit them.
- The audit/compare tools print a human summary by default and a JSON report
  on stdout with `--json`. Diagnostics go to stderr.
- Exit codes for `releste-entity-audit`, `releste-map-compare` and
  `releste-trace-compare`: `0` success/matched/allowed, `1` mismatch or a
  denied audit status, `2` invalid input, path, schema or I/O error.
  `releste-scenario-from-trace` uses `0` success and `2` input/conversion
  error.
- `releste-content-pipeline` is the only tool allowed to parse original
  `.bin`, `.xnb`, `.meta` or FMOD `.bank` files; the other tools read only
  converted JSON/JSONL/TOML.

## Quick recipe

### 1. Dump a converted map

```bash
cargo run --bin releste -- Gameplay/0-Intro \
  --dump-map /tmp/mapdump.json --no-log-file --no-color
```

`--dump-map` exits after writing the runtime-parsed map as
`releste.mapdump.v1` JSON. The map argument is relative to `maps/` (extension
optional); `cargo run` must execute from the repository root or a root that
contains `maps/`.

### 2. Audit entity and trigger coverage

```bash
cargo run -p releste-entity-audit -- /tmp/mapdump.json
cargo run -p releste-entity-audit -- /tmp/mapdump.json \
  --deny placeholder,unknown
```

The second form exits `1` if any `placeholder` or `unknown` kind is present in
the dump, so it can be used as a narrow regression gate.

### 3. Replay an external trace and compare

Convert external per-frame inputs into a deterministic Releste scenario:

```bash
cargo run -p releste-scenario-from-trace -- \
  --external trace.json \
  --out /tmp/scenario.toml \
  --map 0-Intro.map \
  --trace /tmp/releste.jsonl \
  --note "imported trace"
```

Replay it (the scenario's `trace` field writes the output trace):

```bash
cargo run --bin releste -- --script /tmp/scenario.toml --no-log-file
```

Compare:

```bash
cargo run -p releste-trace-compare -- \
  --releste /tmp/releste.jsonl \
  --external trace.json \
  --tol 0.01 --max-diffs 5
```

The scenario converter translates inputs only. For a meaningful comparison
the external and Releste sessions must start in the same room, spawn point and
player state, and the tick/input alignment rules below must hold.

### 4. Compare converted geometry with a real-game observation

After capturing a collector `gym_reset` observation (see
[`../docs/celeste-next-gym.md`](../docs/celeste-next-gym.md) 3.3):

```bash
cargo run -p releste-map-compare -- \
  --releste /tmp/mapdump.json \
  --external /tmp/observation.json \
  --room lvl_0 \
  --tol 0 --max-diffs 20 --json
```

If the collector's room name differs from the Releste room name (for example
external `0` versus Releste `lvl_0`), pass `--room` explicitly. Without it the
tool uses the external `room` field when present.

## `releste-entity-audit`

```text
releste-entity-audit [OPTIONS] <DUMP>...
```

Accepts one or more `releste.mapdump.v1` dumps. Every entity and trigger kind
occurring in the dumps is listed with its occurrence count, property-name
counts and support status from the embedded manifest
(`entity-audit/manifest.json`). The built-in manifest covers `player` plus the
161 top-level `Level.cs` entity kinds and all 29 trigger kinds, grounded in
`docs/implementation-status.md`.

| Option | Meaning |
| --- | --- |
| `--manifest <PATH>` | Replace the embedded manifest with a custom status manifest JSON |
| `--json` | Print the JSON report instead of the human summary |
| `--deny <STATUS,...>` | Comma-separated statuses that make the run exit `1` when present; default is none |

Statuses are `supported`, `partial`, `placeholder`, `unsupported`,
`informational` and `unknown`. `--deny` accepts any subset; unknown status
names are an input error.

The audit checks map kinds and declared coverage statuses only. It does not
run the engine, inspect runtime behavior, convert maps or parse original
files. Update the manifest when a kind's actual implementation status changes;
`--manifest` exists for testing and experiments without editing the embedded
copy.

## `releste-map-compare`

```text
releste-map-compare [OPTIONS] --releste <PATH> --external <PATH>
```

`--releste` is a `releste.mapdump.v1` dump. `--external` may be a full
collector response wrapping `observation`, a gym observation carrying
`room_geometry`, or a bare `GymRoomGeometry` object.

| Option | Meaning |
| --- | --- |
| `--room <NAME>` | Releste room to compare; defaults to the external `room` field |
| `--tol <TOL>` | Absolute tolerance in pixels for bounds, spawn, entity/trigger positions and colliders; default `0` |
| `--max-diffs <N>` | Maximum number of differing tiles kept in the report; default `10` |
| `--json` | Print the JSON report instead of the human summary |

Checks:

- **Bounds:** external `bounds = [x, y, width, height]` against Releste room
  `{x, y, w, h}`, each coordinate within `--tol`.
- **Dimensions:** external `width x height` tiles must equal the Releste tile
  dimensions exactly, and external `tile_size` must be `8`.
- **Solid grid:** external `solids[y][x] == '1'` against a non-zero Releste tile
  id at the same cell, exact over the overlapping cells.
- **Spawn:** external `player.pos` against the Releste room `player` entity
  nearest the room's bottom-left, within `--tol`. Both use the hitbox
  bottom-centre anchor.
- **Entities and triggers:** matched by vanilla runtime class (derived from
  `Level.cs` mapping, not the map kind name) and nearest position, within
  `--tol`; external trigger runtime classes are separated from regular
  entities. Unmapped kinds/classes are listed in the report and do not by
  themselves fail the run.
- **Colliders:** for classes with a known local rectangle (all triggers,
  `introCrusher`, `jumpThru` as height `5`, `killbox` as height `32`), the
  external `[left, top, width, height]` relative to entity position is
  compared as a world rectangle within `--tol`.

Limits: one room per run; only the collider rectangles above are derived;
runtime fields other than entity position/collider (IDs, properties, state,
speed) are ignored; external `tile_origin` is validated but not compared
because vanilla stores tiles in one map-wide grid while Releste rooms own
their grids.

## `releste-trace-compare`

```text
releste-trace-compare [OPTIONS] --releste <PATH> --external <PATH>
```

`--releste` is `releste.trace.v2` JSONL (schema banner then one snapshot per
tick, ticks 1-based); legacy `releste.trace.v1` traces without `dead` are
accepted as well. `--external` accepts:

- `celeste-next-gym-trace` v1 JSON bundle: requires
  `states.len() == inputs.len() + 1`, compares Releste tick N with
  `states[N]` (the initial `states[0]` is dropped).
- `TasFrameTrace` JSONL: skips rows whose `scene` is not `Level` or that have
  no `p` object, counting skipped rows.

| Option | Meaning |
| --- | --- |
| `--tol <TOL>` | Absolute tolerance for position (px), speed (px/s) and stamina; default `0.01` |
| `--max-diffs <N>` | Maximum mismatching frames kept in the report; default `5` |
| `--json` | Print the JSON report instead of the human summary |

Normalized fields:

| Field | Releste | External | Rule |
| --- | --- | --- | --- |
| position | `(x + 4, y + 11)` | bundle `pos`, TAS `p.Position` | each axis error `<= --tol` |
| speed | `(vx_ps, vy_ps)` | bundle `speed`, TAS `p.Speed` | each axis error `<= --tol` |
| state | numeric `state` | bundle `state`, TAS `state` | exact after name-to-id mapping |
| facing | `facing` (`-1`/`1`) | boolean, `Left`/`Right`, or `-1`/`1` | exact normalized value |
| dashes | `dashes` | bundle `dashes`, TAS `p.Dashes` | exact |
| stamina | `stamina` | bundle `stamina`, TAS `p.Stamina` | absolute error `<= --tol` |
| grounded | `on_ground` | bundle `on_ground`, TAS `p.onGround` | exact |
| ducking | `ducking` | bundle/TAS `ducking` | exact; uncompared when absent |
| death | `dead` | bundle `dead`, TAS `p.<Dead>k__BackingField` | exact; uncompared when absent (legacy v1) |

The `(4, 11)` offset converts Releste's hitbox top-left anchor to vanilla's
bottom-centre `Player.Position`. State names map to vanilla ids 0-25; unknown
or unsupported state ids/strings are counted separately and still compared on
other fields. Reports group frames by Releste room and by external
`(sid, mode, room)` segment keys where present.

Limits: frames are aligned by order only; Releste inputs are not read from a
trace, so external traces must start from the same pre-input state and use the
same input sequence. The tool does not restore checkpoints or replay TAS
segments and does not inspect animation/timers/wind/entity state. Legacy
`releste.trace.v1` traces lack `dead`, so death is listed under
`uncompared_fields` for those; `releste.trace.v2` traces include it.

## `releste-scenario-from-trace`

```text
releste-scenario-from-trace [OPTIONS] --external <PATH>
```

Converts external inputs from either trace format above into `[scenario]` +
`[[input]]` TOML segments consumable by `releste --script`.

| Option | Meaning |
| --- | --- |
| `--external <PATH>` | External v1 bundle JSON or `TasFrameTrace` JSONL |
| `--out <PATH>` | Write TOML to this path; omit to print TOML to stdout |
| `--map <NAME>` | Optional `[scenario] map = ...` value |
| `--trace <PATH>` | Optional `[scenario] trace = ...` output path for the game |
| `--note <TEXT>` | Optional `[scenario] note = ...` text |

Input mapping:

- `move_x` becomes `left`/`right` and `move_y` becomes `up`/`down` (negative is
  left/up).
- `jump` is true when held or pressed (`jump_held || jump_pressed`; TAS
  `in.jump` or `in.jumpP0`/`in.jumpP`).
- `dash` is true on dash press or crouch-dash press (TAS `in.dash`,
  `in.dashP0`/`in.dashP`, `in.cdash`, `in.cdashP0`/`in.cdashP`).
- `grab` uses the held grab state.
- Consecutive identical frames merge into `from`/`to` inclusive segments;
  all-false frames emit no segment.
- Non-`Level` and playerless TAS rows are skipped using the same alignment as
  `releste-trace-compare`.
- Fields with no Releste equivalent (`talk_pressed`, TAS aim/feather/talk
  inputs) are ignored; booleans that are read must have the right type.

The tool never translates positions, states, spawn points or room metadata.
The generated scenario starts from the Releste map's default spawn; a trace
comparison is meaningful only when the external run started from compatible
state.

## `releste-content-pipeline`

Offline asset conversion is the original purpose of `tools/`. Full conversion
rules live in [`content-pipeline/AGENTS.md`](content-pipeline/AGENTS.md) and
the repository [`../README.md`](../README.md).

Main vanilla converter:

```bash
cargo run -p releste-content-pipeline -- \
  --source ../assets-src \
  --output ../assets \
  --namespace Gameplay \
  --verify
```

Useful options include `--only <atlas|dialog|fonts|maps|audio>`,
`--dry-run`, `--flat` (legacy layout), and `--mesh-out <DIR>` for mountain
meshes. `--verify` reads every written `.map` back through the runtime loader.

Skin converter (`--bin smh2releste`, accepts a `.zip` or extracted directory):

```bash
cargo run -p releste-content-pipeline --bin smh2releste -- \
  path/to/Skin.zip --resources-root resources --namespace MySkin
```

Then select the skin with `cargo run --bin releste -- --skin MySkin`.

## Testing and lint

```bash
cargo test -p releste-entity-audit -p releste-map-compare \
  -p releste-scenario-from-trace -p releste-trace-compare
cargo clippy -p releste-entity-audit -p releste-map-compare \
  -p releste-scenario-from-trace -p releste-trace-compare \
  --all-targets -- -D warnings
cargo test -p releste-content-pipeline
cargo fmt --all -- --check
```

The audit/compare/scenario packages have CLI integration tests under
`tests/cli.rs`; use those fixtures as schema examples when adding fields.

## Provenance and boundaries

`celeste-next-gym` is a measurement and testing reference only. Do not copy
its code, documentation, binary packs or converted assets into Releste, and do
not add an Everest/FNA/MonoGame dependency to any runtime crate. Reference
checkouts and installed Celeste/Everest trees stay local under `references/`;
real-game collector captures are disposable artifacts outside version control.
