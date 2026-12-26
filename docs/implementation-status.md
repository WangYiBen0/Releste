# Implementation status: half-finished systems

This is the **honest inventory** of systems that are partially in the engine. A system
listed here is not claiming parity: read the note before trusting the behaviour.

Rule for adding an entry: if the engine draws something but does not simulate it, or
simulates part of a vanilla feature, it belongs here. Silent partial support is the
failure mode this file exists to prevent (AGENTS.md 5.1).

`docs/player-parity.md` covers the player specifically; this file covers everything
else.

---

## Legend

| Mark | Meaning |
|---|---|
| `drawn` | Something is rendered for it |
| `sim` | Simulation behaviour exists |
| `data` | Map data / format carries it |
| `warn` | Reports itself as unsupported at runtime |

---

## Entities

An entity marked `drawn` but not `sim` renders a **static frame** and does nothing else.
That is a placeholder, not an implementation -- see the note on each row.

| Kind | drawn | sim | Notes |
|---|---|---|---|
| `player` | yes | yes | See `docs/player-parity.md` for the state gaps. |
| `lamp` | yes | yes | Static scenery; vanilla adds only a `BloomPoint` (`references/Celeste.exe.cs.d/Celeste/Lamp.cs:18`), which the lighting system renders. |
| `introCar` | yes | partial | Body + wheels drawn. Vanilla's `IntroCar` also has a collision body and a wake-up trigger; neither is simulated. |
| `wire` | yes | yes | Own renderer (16-segment Bezier, `Wire.cs:32-43`). |
| `introCrusher` | yes | partial | Autotiled box is drawn (`IntroCrusher.cs:23`); the crushing movement is not simulated. |
| `bridge` | yes | partial | Planks drawn; the sag/wobble state is not simulated. |
| `flutterbird` | yes | **no** | Draws `idle00` **forever**. Vanilla animates and flees (`references/Celeste.exe.cs.d/Celeste/FlutterBird.cs`). Static image = placeholder. |
| `bird` | yes | **no** | Draws `crow00` forever. Vanilla flies a path, carries a player and carries a `VertexLight` (`BirdNPC.cs:79`). The light is attached separately by the lighting system, not by a simulated entity. |
| `npc` | **no** | no | No sprite mapping; warns once and skips. |
| `hahaha` | no | no | Deliberately draws nothing at spawn (`Hahaha.cs:19`); no simulation. |
| `jumpThru` | **no** | no | Warns `no built-in sprite`; collision has no `JumpThru` kind either. |
| `trigger` | n/a | partial | See below. |

**Known placeholder risk**: `flutterbird` and `bird` are the two entities that look
alive but are frozen. If you see them in a room, they are scenery.

---

## Triggers

`crates/game/src/triggers.rs` classifies what the engine acts on. Everything else warns
once per kind.

| Kind | Fires | Notes |
|---|---|---|
| `eventTrigger` | log only | No cutscene host yet, so the event name is recorded and logged; nothing plays. |
| `changeRespawnTrigger` | **yes** | Actually moves the respawn point, snapped to the nearest room spawn like vanilla `ChangeRespawnTrigger.Added`. |
| `respawnTargetTrigger` | **yes** (transition only) | Classified as `TriggerKind::RespawnTarget`, which is inert on overlap (vanilla `RespawnTargetTrigger` has no `OnEnter`, `references/Celeste.exe.cs.d/Celeste/RespawnTargetTrigger.cs:1-18`); its target is consumed when a transition ends, where it becomes the `Session.RespawnPoint`. |
| `musicTrigger` | log only | No music runtime wired to it. |
| `altMusicTrigger` | log only | Same. |
| `windTrigger` | log only | `Level.Wind` is not modelled, so the pattern is recorded but not applied. |
| all other 13 kinds | **warn** | `bloomFadeTrigger`, `lightFadeTrigger`, `musicFadeTrigger`, `ambienceParamTrigger`, `checkpointBlockerTrigger`, `creditsTrigger`, `interactTrigger`, `lookoutBlocker`, `minitextboxTrigger`, `noRefillTrigger`, `oshiroTrigger`, `stopBoostTrigger`, `windAttackTrigger`. Data is inert but no longer silent. |

---

## Rendering

| System | Status | Notes |
|---|---|---|
| Sprite / tile batching | done | `crates/render/src/batch.rs` |
| Offscreen 320x180 + blit | done | World pixel grid survives any window size |
| Lighting + bloom blit pass | partial | Lighting and bloom are evaluated in a 320x180 pass before the display-resolution blit (`crates/render/src/gpu.rs`), reducing the per-frame fragment count from ~1.07M to 57,600 at 1920x1080 (XNA/Celeste fixed 320x180 buffer, `references/Celeste.exe.cs.d/Celeste/Celeste.cs:68`). The full `BloomRenderer` pass chain is still absent. |
| Level-wide tile grid | partial | The merged grid, autotile result, tile draws and light occluders are bounded to a camera-sized window (`crates/game/src/session.rs`, `crates/game/src/service.rs`), matching the vanilla camera clip (`references/Celeste.exe.cs.d/Monocle/TileGrid.cs:140-171`). Long levels such as Farewell no longer allocate the whole `18433x2440` grid or overflow the sprite batch. Variant hashes are pinned to world tile coordinates (`generate_with_behavior_at`), so a tile keeps its texture as the camera window slides. Room containment still uses wrapped `Fx` coordinates, so gameplay in rooms past x=32767px is a separate known gap. |
| Lighting (holes + bloom) | partial | `crates/render/src/lighting.rs` and `crates/render/src/gpu.rs` reproduce vanilla's per-slot channel mask (`LightingRenderer.GetMask`), the player's `VertexLight`, the `GaussianBlur` 9-tap kernel for both the light map and the bloom mask, and the `DarknessAlpha` reverse-subtract. Still missing: the full `BloomRenderer` screen-brightness pass chain, custom bloom / `EffectCutout` masks, and `LightOcclude` geometry (solid tiles are used as an approximation). |
| Bloom | **no** | Vanilla has a full bloom pipeline (`BloomRenderer.cs`); only the lighting glow exists here. |
| Displacement | **no** | `DisplacementRenderer` (water wobble, `SlashFx`) is absent. |
| Glitch | **no** | `Glitch.Apply` absent. |
| Color grading | **no** | `ColorGrade` absent. |
| Water / mirror / glass surfaces | **no** | Their renderers are absent. |
| Backdrop subtypes | partial | Only `parallax` + snow; the rest warn once (`docs/player-parity.md` 2). |

---

## Audio

| System | Status | Notes |
|---|---|---|
| kira mixer + decoded samples | **no** | `kira` (0.11) is in `[workspace.dependencies]` but no crate uses it; `crates/audio` ships the backend-agnostic `Mixer` / `AudioBackend` core plus `NullBackend` (silent). Target: kira + decoded samples (AGENTS.md 2, `docs/audio-de-fmod.md` 3). |
| FMOD plugin path | **no** | AGENTS.md 4.7 requires an optional runtime plugin at `plugins-src/audio-fmod/`. Today FMOD is still a compile-time `fmod` feature of `crates/audio`, force-enabled by `crates/game` on non-wasm; the relocation is step 5 of `docs/audio-de-fmod.md` 6. |
| Positional / snapshot / ducking | **no** | Vanilla leans on FMOD snapshots. |

---

## World / session

| System | Status | Notes |
|---|---|---|
| Death and respawn | partial | `Die`, the dead-body slide and the respawn ease to the respawn point are implemented (`Player::die`/`Player::respawn`, `crates/game/src/player.rs`), and the service counts deaths in the session. Death is triggered by the vanilla room-bounds fall-out branch (`Level.EnforceBounds`, `references/Celeste.exe.cs.d/Celeste/Level.cs:2808-2816`), the Invincible assist bounces at the room bottom, the respawn point is tracked on `changeRespawnTrigger` and on transition end, and `DeathsInCurrentLevel` resets on a room transition. Missing: the other `Die` callers, `PlayerDeadBody`'s screen wipe and `Level.Reload` (`references/Celeste.exe.cs.d/Celeste/Level.cs:1400-1434`), and the chapter/area lifecycle. |
| Death fireworks | done | `DeathEffect.Draw` (`crates/game/src/death_effect.rs`) draws the eight rotating, expanding hair/white pieces with four-direction black outline and alternating flash, at vanilla duration 417/500 s and radius 24 px (`references/Celeste.exe.cs.d/Celeste/DeathEffect.cs:52-69`); hooked into the player death branch of `GameService::draw` (`crates/game/src/service.rs`). Screen wipe on death is still missing, as noted above. |
| `Level.Wind` | **no** | Wind zones and their drift are inert. |
| Flags / session flags | **no** | Nothing gates on flags yet. |
| `objtiles` layer | **no** | Not in the map format, so not drawn. |
| `Filler` (room gaps) | **no** | Not in the map format. |
| Cutscenes (Lua) | partial | `crates/script` exists; no scene drives it yet. |

---

## Menus, save data and level select

| System | Status | Notes |
|---|---|---|
| Main menu | partial | Start / level select / options / save-and-quit / exit rows on the UI stack (`crates/game/src/ui/main_menu.rs`), in vanilla's button order (`references/Celeste.exe.cs.d/Celeste/OuiMainMenu.cs:40-70`). The title screen is not ported: the main menu opens over a freshly loaded session and owns the keyboard. |
| Main menu HUD | partial | The mountain-mode main menu draws vanilla Gui icons, localised dialog labels, climber bounce/rotate wigglers and bottom-right confirm/cancel button UI (`crates/game/src/ui/main_menu.rs`, `crates/game/src/ui/dialog_font.rs`, `crates/game/src/ui/vanilla_font.rs`), following `OuiMainMenu.cs:53-105`, `MainMenuClimb.cs:51-71`, `MainMenuSmallButton.cs` and `Overworld.cs:60-85`. Mountain framing/brightness still differs from `references/1-MainMenu.png`, and the non-mountain menu background is not ported. |
| Pause menu | partial | Resume, options (screen shake, invincibility) and save-and-quit are wired; retry, restart area and the chapter-specific rows are not (`crates/game/src/ui/pause.rs`). |
| HD pause / console overlay | partial | The overlay draws the pause menu with vanilla `TextMenu` layout (960 HUD X anchor, `Position - Justify * (Width, Height)`, per-item heights and wiggle), a dimmed backdrop (`HudRenderer.cs:17`), the Chinese dialog catalog via the engine-native `*.font` + PNG pages, and the styled debug console (`crates/game/src/overlay.rs`). Missing: live assist/variant submenu values, the frozen-gameplay frames and controller button prompts. |
| Save data | partial | Engine-native bincode file at `saves/releste.bin` (`crates/game/src/save.rs`), holding the name, the cumulative death counter, the last map loaded and the Invincible / InvisibleMotion flags. Missing: vanilla's save slots, the strawberry / heart-gem / cassette counters, unlocked areas and the area-stat shape (`references/Celeste.exe.cs.d/Celeste/SaveData.cs:7-30`, `references/Celeste.exe.cs.d/Celeste/UserIO.cs:15-60`). |
| Level select | partial | Lists the `.map` files under the maps directory (`crates/game/src/ui/level_select.rs`); it is the engine's stand-in for vanilla's chapter select (`OuiChapterSelect` / `OuiChapterPanel`). Missing: the area / mode / checkpoint hierarchy. |

---

## Developer console

| System | Status | Notes |
|---|---|---|
| In-game console | done | The overlay draws the console as a pinned bottom input bar: the live prompt sits on the bottom row under a divider, the scrollback scrolls above it, and a Tab-completion hint row appears when the command word is ambiguous (`crates/game/src/overlay.rs`). Rows carry a styled render model - prompt, command word, arguments, output and completion spans - so the line reads like a TTY (`Console::render_rows`, `crates/game/src/console.rs`). The registry, history, reverse search and completion are shared with the headless shell; the registry keeps vanilla's command names and help text, and commands whose subsystem is absent say so instead of failing silently. Engine-native developer tool, not a Monocle port. |

---

## Per-area inventory

| System | Status | Notes |
|---|---|---|
| Starting dash count | done | `MapStyle::max_dashes` (`.map` v7) carries the area's `PlayerInventory.Dashes` from conversion (`tools/content-pipeline/src/pipeline.rs`), and the player spawns/refills with it on load and hot reload (`Player::new_with_dashes` / `set_max_dashes`). 0 for 0-Intro, 2 for 7-Summit / 8-Epilogue / 9-Core, 1 elsewhere (`references/Celeste.exe.cs.d/Celeste/AreaData.cs`, `PlayerInventory.cs`); unit-tested for 0 and 2 dashes. Missing: checkpoint overrides (`CheckpointData.Inventory`, e.g. CH6End) and `dreamDash` / `noRefills` flags. |

---

## Plugins

Short answer to "which systems are not implemented as plugins": every system that
currently ships a behaviour. The plugin host can load a shared library, but the game
only calls `PluginHost::tick` and counts what is loaded (`crates/game/src/service.rs:1800`,
`:811`); no simulation, renderer, map loader, menu or console step resolves through it.

### What a plugin can actually do today

| Capability (`crates/plugin-host/src/abi.rs`) | Works? | Notes |
|---|---|---|
| `HostApi.log` | yes | The `plugins-src/clock` sample prints once per second of game time. |
| `provide_service` / `revoke_service` | registry only | Services land in `Registry`, but nothing in the game injects them. |
| `register_entity_kind` | registry only | `Registry::entity_kind` is never consulted by `Session::push_entities`, so a plugin kind cannot spawn from a `.map`. |
| `tick(frame)` | yes | Called from `GameService::update`. |
| `unload` + fiber/scope preemption | host-supported | No gameplay consumer observes an epoch change yet. |
| Entity schemas, editor panels, render hooks, audio hooks | **no** | No ABI exists; a plugin cannot draw, mix, or read input. |

The PICO-8 virtual console is now a built-in (`crates/game/src/pico8/`), not a plugin
service: a 128x128 palette-index framebuffer and the vanilla draw primitives
(`draw.rs`), a faithful port of the Celeste Classic game logic (`classic.rs`), and
the emulator loop, boot sequence, pause menu and input routing (`emulator.rs`).
It is launched from the main menu's `pico-8` row, the `pico [x] [y]` debug
console command, and by grabbing the in-world cabinet in 3-CelestialResort
(`PicoConsole`). The `plugins-src/pico8-shell/` cdylib still publishes its
shell presentation data, but the game no longer depends on it; the render/input
ABI remains absent, so plugins still cannot draw or mix audio.

The 3D mountain view is a built-in (`crates/game/src/mountain/`), ported from vanilla
`MountainRenderer` / `MountainModel` (`references/Celeste.exe.cs.d/Celeste/Mountain*.cs`).
The wgpu renderer has a depth24plus mesh pipeline (`crates/render/src/gpu.rs`,
`mesh3d.rs`): the mountain renders into a depth-enabled scene target at the game-area
display resolution (`MountainModel.ResetRenderTargets`), a 5-tap separable Gaussian blur
(`Samples.Five`, fade 0.75) runs over half-resolution targets, and the HUD pass
composites the sharp buffer and blur, then `HiresSnow` additive snowflakes plus the
scrolling additive overlay and the vignette, all clipped to the game area. The mesh
shaders, FNA blend states (including `Additive` = SourceAlpha/One), ring/skybox tints
and snow overlay use the vanilla equations and colour values; the remaining brightness
and framing difference from `references/1-MainMenu.png` is the orbit phase / state
shown in that still, not a live pipeline gap. The port
also covers the camera presets, orbit animation, four fog/terrain states with
`easeState` blending, skybox, core wall, buildings, fog rings, the space star layers
and the moon/bird transforms. Meshes are converted from the vanilla OBJ files at build
time by `releste-content-pipeline --mesh-out` into engine-native `.mesh` files under
`resources/Gameplay/mountain/`; the runtime never parses `.obj`. Textures are decoded
from the engine-native pixel-RLE `.data` files. It is launched from the main menu's
`mountain` row or the `mountain` debug console command.

### What is hardwired instead

`player`, `camera`, `session` (map, rooms, tile grid, triggers, entity spawn),
`crates/render`, `crates/audio`, `crates/game/src/ui` (pause menu, text menu, main menu, level select),
`crates/game/src/console`, and `crates/game/src/lighting` are all compiled into the
binary and called directly. Turning any of them into a plugin is a refactor of the
call graph first and an ABI second; registering a name is not enough.

The one plugin-shaped system that already exists is the FMOD audio backend
(`docs/audio-de-fmod.md`), but it is loaded by `crates/audio` with `libloading`
rather than by `plugin-host`, so it shares neither the ABI nor the registry.

---


## Pipeline, tests and tooling

This is the state home for the gaps that are **not** subsystem behaviour: the
asset pipeline, the test/bench scaffolding and the deferred tooling. AGENTS.md 10.1
is rules-only and points here.

| System | Status | Notes |
|---|---|---|
| Atlas conversion (`PackerNoAtlas`) | partial | Packed pages (`AtlasData.Packer`) are pixel-RLE decoded to PNG at build time (`tools/content-pipeline/src/data.rs`). Per-sprite pages are still copied as raw `.data`; needs a multi-page packer plus runtime per-sprite texture binding. |
| Font conversion | done | `tools/content-pipeline/src/font.rs` converts `Dialog/Fonts/*.fnt` plus page PNGs into engine-native `resources/<ns>/fonts/*.font` (TOML with face, size, line height, glyph metrics and kerning) and page PNGs; the game loads these at runtime without `.fnt` parsing (`crates/game/src/ui/vanilla_font.rs`). The editor still loads system fonts (`crates/editor/src/fonts.rs`). |
| FMOD bank conversion | **no** | `copy_banks` copies the seven `.bank` files verbatim into `resources/<ns>/audio/` (~650 MB). The target is FSB5 -> `samples/*.ogg` + `events.toml` (ROADMAP 7.2, `docs/audio-de-fmod.md`). |
| Property tests (`kernel`, `reload`) | **no** | `proptest` is a workspace dependency, but no property test exists. AGENTS.md 8.2 still requires them. |
| Benchmarks | **no** | No `cargo bench` target; the AGENTS.md 8.1 budgets are targets, not measurements. |
| Tracing spans | **no** | No `tracing::span` / `#[instrument]` in the workspace yet, so the per-stage budgets cannot be read from a run. AGENTS.md 8.1 asks for spans with 1% sampling. |
| Lua chunk hot reload | **no** | A reload rebuilds the whole room/map context; the Lua chunk is not reloaded separately. |
| Carry protocol disconnect | **no** | `crates/net-client/src/carry.rs` does not handle a peer leaving mid-carry. |
| Server heartbeat / timeout | **no** | Liveness is not tracked; the server only polls with `recv_timeout`. |
| Editor schema panel at scale | unknown | Form descriptions are cacheable; not measured with hundreds of entities (`crates/editor/src/schema_panel.rs`). |
| MSAA / visual parity | **no** | No MSAA; the missing render passes are listed under Rendering above. |
| Tooling parity | **no** | CelesteTAS (TAS replay, savestates, overlays), ExtendedVariantMode and desk-madeline are deferred. Prerequisites: a data-driven player and the rebinding UI (ROADMAP 13.7). The checkouts live only in `references/`. |
| Celeste Next Gym tooling | partial | Four standalone workspace tools in `tools/` (`releste-trace-compare`, `releste-map-compare`, `releste-entity-audit`, `releste-scenario-from-trace`) consume saved traces and map dumps without linking the game crate (`docs/celeste-next-gym.md`). Main `--trace` uses `releste.trace.v2` (adds `dead` from vanilla `Player.Dead`; legacy v1 is still accepted) and `--script` can assert `facing`, `ducking` and `dead`. The external collector service and Everest mod were built and smoke-tested on Linux in a disposable copy of `references/Celeste-with-Everest` using Nix-provided Node 24 and .NET SDK 8; `/health`, `/api/simulate` and gym reset/step/observe/close returned real observations. Not wired into CI; the upstream E2E runner remains Windows-only. |

### Last full pipeline run

Validated against every vanilla Celeste asset, with the runtime loaders reading
the output back:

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

The bank line records the **current** verbatim copy; the Phase 7 decode required
by AGENTS.md 7.7 will change it.

---

## How to keep this honest

When you implement part of something, update the row in the same commit. When you
notice a system draws without simulating, add it here rather than leaving it to be
discovered by a player. Status belongs here, never in `AGENTS.md`.
