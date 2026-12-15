# Core invariants - rationale and examples

Chinese translation: [`core-invariants.zh.md`](core-invariants.zh.md).

`AGENTS.md` 4 states the rules in one line each. This file explains why they
exist and what violating them looks like. When the two disagree, `AGENTS.md`
wins.

## 4.1 Kernel must not know game logic

`crates/kernel` is the only crate every subsystem depends on, so it must stay at
the bottom of the dependency graph. It may depend on `math` only. Anything that
needs to know about players, maps, rendering, audio, scripting or networking
belongs in a `Service` implementation in another crate.

The test is mechanical: `cargo tree -p releste-kernel` must not list a business
crate. If a kernel feature needs one, the feature belongs outside the kernel.

## 4.2 Maps are data, not code

A `.map` file declares rooms, tiles, entities, triggers and sync rules. It does
not declare behaviour. Entities reference an `EntityKindId` that the engine
registry resolves; Lua in a map may only call the high-level host surface
(`world`, `camera`, `audio`, and the queueing helpers `spawn`,
`set_player_state`, `end_cutscene`).

This keeps maps portable across engine versions and makes them safe to hot
reload: parsing a map can never execute arbitrary logic.

## 4.3 Hot reload must not restart or lose session state

A save in the editor is a patch, not a reload. The player keeps position,
velocity, state and carried objects; static entities are diffed by stable ID;
the camera is recalculated but not reset. Conflicts (a room shrinking around the
player, an entity disappearing) are handled by `crates/reload` - see
`crates/reload/AGENTS.md`.

If a map edit cannot be expressed as a patch, the answer is to extend the patch
set, not to restart the process. Discuss a restart-only change before writing it.

## 4.4 Worlds are not synchronized by default

The server is a relay. It knows about players, avatars, the cooperative
protocol and explicitly declared sync events - nothing else. Any entity that
needs synchronization says so in the map:

```toml
[[sync_rule]]
kind = "SharedDoor"
mode = "flag"
flag = "door_open"
```

Do not add hidden "just sync everything" fallbacks: client-authoritative worlds
are a feature, and synchronization is opt-in.

## 4.5 Cutscenes must not touch simulation

Lua runs on the script side of a command queue. `CutsceneBridge` collects
`SimCommand` values; the simulation consumes them on the next tick. Lua never
holds a `&mut World`, never sets a position and never steps physics.

That boundary is what makes scripts safe to reload and impossible to desync from
the fixed timestep.

## 4.6 Original formats only appear at build time

Runtime crates must not contain parsers for `.bin`, `.xnb`, `.meta` or FMOD
`.bank` data. Those formats are converted by `tools/content-pipeline` (see
`tools/content-pipeline/AGENTS.md`) into engine formats: `.map`, `.atlas`,
`.toml`, `.ogg`, `.font`.

A runtime dependency on a vanilla format would resurrect the FNA/MonoGame stack
the rewrite exists to remove.

## 4.7 FMOD is optional and user-provided (legacy path)

The default stack is open source (kira over cpal). FMOD survives only as an
optional runtime plugin for bit-exact vanilla mixing and for mods that ship
FMOD banks. The core workspace must never link, probe or `dlopen` FMOD at build
time; only the plugin may load a user-supplied library. When it is missing, log
the error required by `AGENTS.md` 4.7 and fall back to kira - the game must stay
fully playable with sound, because converted assets cover the vanilla sound set.

Full rationale and migration plan: `docs/audio-de-fmod.md`.

## 4.8 Dependency additions

`[workspace.dependencies]` is the allow-list. A crate that needs something new
gets it added there first (one discussion, one version), not as a direct
per-crate dependency. This is how the workspace keeps a single `Cargo.lock` and
one copy of each library.
