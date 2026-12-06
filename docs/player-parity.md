# Player parity with vanilla Celeste

Status: in progress. This is a **gap ledger only** - what is still missing or
deliberately different. Ported behaviour is not listed here any more: the code
carries the vanilla citations inline, and
`cargo run -p releste-game --example citation_audit -- --all --coverage`
verifies them mechanically.

Authority: `references/Celeste.exe.cs.d` (decompiled vanilla), which is the only
behavioural reference. Port: `crates/game/src/player.rs` for the simulation,
`crates/game/src/service.rs` for the room/camera lifecycle,
`crates/game/src/session.rs` for hair, backdrop and sprite drawing.

---

## 1. Not ported yet

Ordered by how quickly a player would notice, not by difficulty.

1. **Wind zones** (`WindMove`).
2. **Dash assist** (`DashAssistInit`).
3. **Dream dash** (`DreamDashBegin/Update/End`, `DreamDashCheck`,
   `DreamDashedIntoSolid`).
4. **JumpThru** (`JumpThruBoostBlockedCheck`; the `CollideCheckOutside<JumpThru>`
   branch of `OnGround`, references/Celeste.exe.cs.d/Celeste/Actor.cs:136-155): the tile format has no JumpThru kind.
5. **Entity interactions**: `ExplodeLaunch`, `Boost`/`RedBoost`,
   `Bounce`/`BounceCheck`/`SuperBounce`/`PointBounce`/`SideBounce`,
   `Rebound`/`ReflectBounce`, `HiccupJump`, `WallBoosterCheck`,
   `BadelineBoostLaunch`.
6. **Holdable / carry**: `Pickup`, `Throw`, `Drop`, `UpdateCarry` (`Holding`).
7. **Colliders and blocks**: `OnDashCollide` (`DashBlock`, `DreamBlock`),
   `LedgeBlocker` (`DashCorrectCheck` is a stub that returns false),
   `ClimbBlocker.EdgeCheck`.
8. **Triggers and lifecycle**: `CleanUpTriggers`, `ClimbTrigger`, `OnSquish`,
   `SceneEnd`, `Die` and the complete death/respawn flow. The boundary hooks
   (`OnBoundsH/V`) themselves are ported as part of the room-bounds clamp; only
   `Die` and the respawn flow are missing, so falling out of the bottom of the
   world is reported once per room and then clamped instead of killing the player.
9. **Triggers as entities**: only `cameraTargetTrigger` and `cameraOffsetTrigger`
   are evaluated (from `service.rs`, not from a trigger entity). `eventTrigger`,
   `musicTrigger`, `windTrigger`, `changeRespawnTrigger` and the rest of the
   switch in references/Celeste.exe.cs.d/Celeste/Level.cs:1184-1260 are inert data.
10. **Effects**: `CreateTrail`, `CreateSplitParticles` and
   `PlaySweatEffectDangerOverride`.
11. **Whole states** (vanilla `StateMachine.SetCallbacks`, references/Celeste.exe.cs.d/Celeste/Player.cs:1146-1168):
    3 Swim, 4 Boost, 5 RedDash, 6 HitSquash, 7 Launch, 8 Pickup, 9 DreamDash,
    10 SummitLaunch, 11 Dummy, 12-15 intro coroutines, 16 BirdDashTutorial,
    18 ReflectionFall, 19 StarFly, 20 TempleFall. `Player::step` falls back to
    Normal for all of them.
12. **Misc**: `CorrectDashPrecision`, `UpdateChaserStates`, `IsRiding` (moving
    solids), `UnderwaterMusicCheck`, `FrozenUpdate`, `Swat`, `Throw`.

## 2. Declared deviations

- **Continuous world**: collision covers every room the hitbox touches
  (`hit_in_box`), and landings snap to world cell edges (player.rs:10-24).
- **Anchor**: `pos` is the hitbox **top-left**; vanilla's `Position` is the
  bottom centre (references/Celeste.exe.cs.d/Celeste/Player.cs:605). The collision box is the same 8x11.
- **Movement step**: a fixed 1/2px advance per iteration (`STEP`) replaces
  vanilla's `MoveH`/`MoveV` integer remainder (`movementCounter`).
- **`grounded_at`** has no JumpThru branch (section 2.4).
- **`DashCorrectCheck`** always returns false (no `LedgeBlocker` registered).
- **No death or chapter state**: the session never restarts, so `Die` is
  absent. `Level.EnforceBounds`' death branch (top below `Bounds.Bottom + 4`,
  references/Celeste.exe.cs.d/Celeste/Level.cs:2809-2816) is therefore replaced by a
  one-time warning per room plus the world clamp.
- **Backdrop subtypes**: only `parallax` and the snow effects are drawn; the
  other types in references/Celeste.exe.cs.d/Celeste/MapData.cs:378-457
  (`windsnow`, `dreamstars`, `stars`, `mirrorfg`, `reflectionfg`, `godrays`,
  `tentacles`, `northernlights`, `bossStarField`, `petals`, `heatwave`,
  `corestarsfg`, `starfield`, `planets`, `rain`, `stardust`, `blackhole`) are
  warned about once per kind and skipped.
- **Backdrop flags**: `flag=` / `notflag=` / `always=` / `dreaming=` need the
  session flag and dream state, which this engine does not model; the converter
  warns instead of dropping them silently. Room filtering (`only=` /
  `exclude=`), transition visibility (`instantIn` / `instantOut`), `fadeIn` and
  the `fadex` / `fadey` bands *are* ported.
- **`Level.Wind`**: not modelled, so `Parallax.WindMultiplier`
  (references/Celeste.exe.cs.d/Celeste/Parallax.cs:31) and the wind chapters' drift
  are inert.
- **Draw order**: layers are `-vanilla_depth`, so the solid tiles now draw **in front
  of** the player, like vanilla (`SolidTiles.Depth = -10000`, drawn last by
  `EntityList.CompareDepth`). Dust goes to `Level.Particles` (-8000): over the player,
  under the walls. The parallax background also sorts behind the room, which matches
  vanilla: it clears the level target, draws the background, and only then layers the
  gameplay buffer on top (references/Celeste.exe.cs.d/Celeste/Level.cs:2033-2035).
- **Autotiler RNG**: variant and animation-frame choice use a position hash
  instead of `Calc.PushRandom(LoadSeed)` (references/Celeste.exe.cs.d/Celeste/LevelLoader.cs:267).
  `MapDocument::load_seed` now carries the vanilla value (schema v5), so switching the
  autotiler over costs no further version bump, but the sequences still differ.
- **CameraLockMode / CameraUpwardMaxY**: not ported. They are only ever assigned by
  `CameraLocker` components owned by `BadelineBoost`
  (references/Celeste.exe.cs.d/Celeste/BadelineBoost.cs:71) and `FinalBoss`
  (references/Celeste.exe.cs.d/Celeste/FinalBoss.cs:96), and neither entity exists in
  this engine, so there is nothing to set the mode. The Killbox framing rule
  (references/Celeste.exe.cs.d/Celeste/Player.cs:893-899) *is* ported, because it derives from
  map data alone.
- **CameraAdvanceTargetTrigger** is ported with its per-axis strengths and position
  modes (references/Celeste.exe.cs.d/Celeste/CameraAdvanceTargetTrigger.cs:20-35); its
  `OnLeave` re-scan for a still-overlapping trigger is folded into the per-tick
  `camera_anchor_at` recomputation, which reaches the same result.
- **Pause menu**: the model (rows, cursor) and the input stack match vanilla's
  `TextMenu` + `Tags.PauseUpdate` split, but the list is only resume/quit; retry,
  options, save-and-quit and the chapter-specific rows are not ported.
- **`var_jump < 9`** approximates `varJumpTimer < 0.15f` (references/Celeste.exe.cs.d/Celeste/Player.cs:3411-3414) within
  one tick, because the port decrements the timer earlier in the tick.

## 3. How to re-audit

```bash
cargo run -p releste-game --example citation_audit -- --all --coverage
cargo run -p releste-game --example citation_audit -- --find Jump
```

The `releste-vanilla-audit` skill (`.agents/skills/releste-vanilla-audit/SKILL.md`)
documents the full recipe, including the deterministic tooling this document
relies on: `--trace` (JSONL snapshots), `--script` (TOML replay with
