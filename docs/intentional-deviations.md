# Intentional deviations from vanilla Celeste

Chinese translation: [`intentional-deviations.zh.md`](intentional-deviations.zh.md).

Releste reuses Celeste's assets and map data, and ports behaviour where that is
the goal. It is **not** a Celeste remake: the engine, the data formats, the
scripting layer and the networking layer are redesigned. This page lists the
deliberate differences so that a later audit does not "fix" one of them by
accident.

Player-level differences (anchor, continuous world, missing states, draw order,
autotiler RNG, ...) are listed in
[`docs/player-parity.md`](player-parity.md) 2. Ranked/netcode deviations are in
ROADMAP 8.4. Implementation status for everything here is in
[`docs/implementation-status.md`](implementation-status.md).

## Architecture

- **No Everest, FNA or MonoGame.** The engine is Rust + wgpu + winit. Mods are
  plugins with a manifest and a stable ABI, not MonoMod patches.
  Mod-provided maps and assets go through the content pipeline.
- **Entities are data-driven.** A map entity references an `EntityKindId` and a
  property schema; behaviour lives in registered factories, not in map code.
  Vanilla's `EntityList` plus C# subclasses is not reproduced.
- **The kernel knows no game logic.** Main loop, services and the event bus are
  separate from world, render, audio and script (AGENTS.md 4.1).
- **Plugin host instead of runtime patching.** `.so` and `.wasm` plugins get
  declared capabilities; the engine core ships no gameplay, renderer specifics
  or audio backend (ROADMAP Phase 3).

## Data formats

- **`.map` is a versioned `bincode` container** with explicit `v_n -> v_{n+1}`
  migrations, not vanilla's `.bin` plus XML metadata. A schema change bumps
  `MAP_VERSION` and adds a golden fixture (ROADMAP Appendix E).
- **Assets are converted once, offline.** The runtime only reads engine formats
  (`.atlas`, `.toml`, `.ogg`, `.font`); original `.bin`, `.xnb`, `.meta` and
  `.bank` files never reach `crates/` (AGENTS.md 4.6).
- **Namespaces are shared between maps and resources.** `maps/<ns>/` and
  `resources/<ns>/` resolve together, instead of vanilla's global content tree.

## Simulation

- **Fixed-point, fixed-step simulation.** `Fx` (16.16) and a constant 1/60 `dt`
  replace `float` gameplay time; the render side interpolates. This makes
  replays, tests and network sessions deterministic.
- **Hot reload is a session-preserving patch.** Editing a `.map` diffs it into
  `Patch` values and applies them to the live world; vanilla has no equivalent
  and needs a level reload.
- **Lua drives cutscenes through a command queue.** Scripts enqueue
  `SimCommand`s; they never touch `World` or physics directly (AGENTS.md 4.5).

## Networking

- **Client-authoritative worlds over a relay server.** The server does not
  simulate and does not parse maps; synchronization is opt-in per entity via
  `sync_rule` (AGENTS.md 4.4). This deliberately rejects the "synchronize
  everything" assumption of CelesteNet-style mods.
- **Carry is a small protocol with explicit modes** (`Grab`, `Tether`, `Ride`,
  `Launch`) instead of vanilla's single Holdable path.

## Audio

- **kira is the default backend**; FMOD is an optional runtime plugin for
  bit-exact vanilla mixing and mods that ship banks (AGENTS.md 4.7).
- **Banks are decoded offline** into `samples/*.ogg` plus a declarative
  `events.toml`; a proprietary bank never ships. The migration, including what
  is lost by leaving FMOD Studio's mixer, is in
  [`docs/audio-de-fmod.md`](audio-de-fmod.md).

## Rendering

- **wgpu with an explicit 320x180 target**, upscaled with nearest-neighbour;
  vanilla's XNA/FNA pipeline is not modelled.
- **Only the effects that are implemented are drawn.** Bloom, displacement,
  glitch, color grading and the water/mirror surfaces are listed as missing in
  `docs/implementation-status.md`; a system that draws without simulating is a
  bug, not a feature.
