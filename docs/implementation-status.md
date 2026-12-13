# Implementation status: half-finished systems

This is the **honest inventory** of systems that are partially in the engine. A system
listed here is not claiming parity: read the note before trusting the behaviour.

Rule for adding an entry: if the engine draws something but does not simulate it, or
simulates part of a vanilla feature, it belongs here. Silent partial support is the
failure mode this file exists to prevent (AGENTS.md 15.9).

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
| `lamp` | yes | yes | Static scenery; vanilla adds only a `BloomPoint`
  (`references/Celeste.exe.cs.d/Celeste/Lamp.cs:18`), which the lighting system renders. |
| `introCar` | yes | partial | Body + wheels drawn. Vanilla's `IntroCar` also has a
  collision body and a wake-up trigger; neither is simulated. |
| `wire` | yes | yes | Own renderer (16-segment Bezier, `Wire.cs:32-43`). |
| `introCrusher` | yes | partial | Autotiled box is drawn (`IntroCrusher.cs:23`); the
  crushing movement is not simulated. |
| `bridge` | yes | partial | Planks drawn; the sag/wobble state is not simulated. |
| `flutterbird` | yes | **no** | Draws `idle00` **forever**. Vanilla animates and flees
  (`references/Celeste.exe.cs.d/Celeste/FlutterBird.cs`). Static image = placeholder. |
| `bird` | yes | **no** | Draws `crow00` forever. Vanilla flies a path, carries a player
  and carries a `VertexLight` (`BirdNPC.cs:79`). The light is currently attached
  separately by the lighting system, not by a simulated entity. |
| `npc` | **no** | no | No sprite mapping; warns once and skips. |
| `hahaha` | no | no | Deliberately draws nothing at spawn (`Hahaha.cs:19`); no simulation. |
| `jumpThru` | **no** | no | Warns `no built-in sprite`; collision has no `JumpThru` kind either |
| `trigger` | n/a | partial | See below. |

**Known placeholder risk**: `flutterbird` and `bird` are the two entities that look
alive but are frozen. If you see them in a room, they are scenery.

---

## Triggers

`crates/game/src/triggers.rs` classifies what the engine acts on. Everything else warns
once per kind.

| Kind | Fires | Notes |
|---|---|---|
| `eventTrigger` | log only | No cutscene host yet, so the event name is recorded and
  logged; nothing plays. |
| `changeRespawnTrigger` | **yes** | Actually moves the respawn point, snapped to the
  nearest room spawn like vanilla `ChangeRespawnTrigger.Added`. |
| `respawnTargetTrigger` | **yes** (transition only) | Classified as `TriggerKind::RespawnTarget`,
  which is inert on overlap (vanilla `RespawnTargetTrigger` has no `OnEnter`,
  `references/Celeste.exe.cs.d/Celeste/RespawnTargetTrigger.cs:1-18`); its target is consumed
  when a transition ends, where it becomes the `Session.RespawnPoint`. |
| `musicTrigger` | log only | No music runtime wired to it. |
| `altMusicTrigger` | log only | Same. |
| `windTrigger` | log only | `Level.Wind` is not modelled, so the pattern is recorded
  but not applied. |
| all other 13 kinds | **warn** | `bloomFadeTrigger`, `lightFadeTrigger`,
  `musicFadeTrigger`, `ambienceParamTrigger`, `checkpointBlockerTrigger`,
  `creditsTrigger`, `interactTrigger`, `lookoutBlocker`, `minitextboxTrigger`,
  `noRefillTrigger`, `oshiroTrigger`, `stopBoostTrigger`,
  `windAttackTrigger`. Data is inert but no longer silent. |

---

## Rendering

| System | Status | Notes |
|---|---|---|
| Sprite / tile batching | done | `crates/render/src/batch.rs` |
| Offscreen 320x180 + blit | done | World pixel grid survives any window size |
| Lighting (holes + bloom) | partial | See `docs/lighting.md` |
| Bloom | **no** | Vanilla has a full bloom pipeline (`BloomRenderer.cs`); only the
  lighting glow exists here. |
| Displacement | **no** | `DisplacementRenderer` (water wobble, `SlashFx`) is absent. |
| Glitch | **no** | `Glitch.Apply` absent. |
| Color grading | **no** | `ColorGrade` absent. |
| Water / mirror / glass surfaces | **no** | Their renderers are absent. |
| Backdrop subtypes | partial | Only `parallax` + snow; the rest warn once |
  (`docs/player-parity.md` 2). |

---

## Audio

| System | Status | Notes |
|---|---|---|
| kira mixer + decoded samples | done | `crates/audio` |
| FMOD plugin path | optional | User-provided library only (AGENTS.md 4.7) |
| Positional / snapshot / ducking | **no** | Vanilla leans on FMOD snapshots. |

---

## World / session

| System | Status | Notes |
|---|---|---|
| Death and respawn | partial | `Die`, the dead-body slide and the respawn ease to the respawn point are implemented (`Player::die`/`Player::respawn`, `crates/game/src/player.rs`), and the service counts deaths in the session. Death is triggered by the vanilla room-bounds fall-out branch (`Level.EnforceBounds`, `references/Celeste.exe.cs.d/Celeste/Level.cs:2808-2816`), the Invincible assist bounces at the room bottom, the respawn point is tracked on `changeRespawnTrigger` and on transition end, and `DeathsInCurrentLevel` resets on a room transition. Missing: the other `Die` callers, `PlayerDeadBody`'s screen wipe and `Level.Reload` (`references/Celeste.exe.cs.d/Celeste/Level.cs:1400-1434`), and the chapter/area lifecycle. |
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
| Pause menu | partial | Resume, options (screen shake, invincibility) and save-and-quit are wired; retry, restart area and the chapter-specific rows are not (`crates/game/src/ui/pause.rs`). |
| Save data | partial | Engine-native bincode file at `saves/releste.bin` (`crates/game/src/save.rs`), holding the name, the cumulative death counter, the last map loaded and the Invincible / InvisibleMotion flags. Missing: vanilla's save slots, the strawberry / heart-gem / cassette counters, unlocked areas and the area-stat shape (`references/Celeste.exe.cs.d/Celeste/SaveData.cs`, `UserIO.cs:15-60`). |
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


## How to keep this honest

When you implement part of something, update the row in the same commit. When you
notice a system draws without simulating, add it here rather than leaving it to be
discovered by a player.
