# Player parity with vanilla Celeste

Status: in progress. This is a behavior ledger, not a claim of full vanilla
equivalence. Implemented movement, room transitions, camera triggers and
backdrops are compared with the cited vanilla source below; world-interaction
states (boost, bounce, pickup, dream dash and wind) are not ported yet.

Authority: `references/Celeste.exe.cs.d` (decompiled vanilla), which is the only
behavioural reference. Port: `crates/game/src/player.rs` for the simulation,
`crates/game/src/service.rs` for the room/camera lifecycle,
`crates/game/src/session.rs` for hair, backdrop and sprite drawing.

Vanilla citations use full split-source `path.cs:LINE` references. The audit
tool resolves every reference, but performs an exact source-text comparison
only where the citation also carries an expected snippet; a bare path and line
range is not mechanical proof of parity.

---

## 1. Ported behavior and vanilla anchors

| Mechanic | Vanilla anchor | Notes |
|---|---|---|
| Run / air control | references/Celeste.exe.cs.d/Celeste/Player.cs:135-141 | `MaxRun` 90, `RunAccel` 1000, `RunReduce` 400, `AirMult` 0.65 |
| Gravity and fall caps | references/Celeste.exe.cs.d/Celeste/Player.cs:125-131 | 900, `MaxFall` 160, `FastMaxFall` 240, `HalfGravThreshold` 40 |
| Jump | references/Celeste.exe.cs.d/Celeste/Player.cs:2439-2479 | `Speed.Y = -105` + `Speed.X += 40 * moveX` (references/Celeste.exe.cs.d/Celeste/Player.cs:2453-2454); declared references/Celeste.exe.cs.d/Celeste/Player.cs:163-167 |
| varJump clamp | references/Celeste.exe.cs.d/Celeste/Player.cs:3791-3797 | hold-to-rise, released -> timer cleared |
| Jump buffer / coyote | references/Celeste.exe.cs.d/Celeste/Input.cs:153-154, references/Celeste.exe.cs.d/Celeste/Player.cs:1581-1588 | 0.08s buffered press, 0.1s grace; release clears jump/dash buffers and frozen scenes still sample input (references/Celeste.exe.cs.d/Monocle/VirtualButton.cs:107-126, references/Celeste.exe.cs.d/Monocle/Engine.cs:229,266-274) |
| Super jump | references/Celeste.exe.cs.d/Celeste/Player.cs:2487-2526 | |
| Wall jump / super wall jump | references/Celeste.exe.cs.d/Celeste/Player.cs:2528-2626 | includes the anti-re-grab `forceMoveX` window |
| Climb | references/Celeste.exe.cs.d/Celeste/Player.cs:2651-4153 | `ClimbJump` references/Celeste.exe.cs.d/Celeste/Player.cs:2651, `ClimbCheck` references/Celeste.exe.cs.d/Celeste/Player.cs:3564, `ClimbBegin` references/Celeste.exe.cs.d/Celeste/Player.cs:3889, `ClimbUpdate` references/Celeste.exe.cs.d/Celeste/Player.cs:3933, `ClimbHop` references/Celeste.exe.cs.d/Celeste/Player.cs:4129, `SlipCheck` references/Celeste.exe.cs.d/Celeste/Player.cs:4153 |
| Duck / unduck | references/Celeste.exe.cs.d/Celeste/Player.cs:3620-3651,3753-3762 | duck hitbox 8x6 at +5 (references/Celeste.exe.cs.d/Celeste/Player.cs:607); ducked wall slide requires `CanUnDuck` and clears `Ducking` before sliding |
| Pose probes | references/Celeste.exe.cs.d/Celeste/Player.cs:1030-1044, references/Celeste.exe.cs.d/Celeste/Player.cs:2917-2936 | `CanUnDuck`, `CanUnDuckAt`, `DuckFreeAt` (normal vs duck hitbox) |
| Dash | references/Celeste.exe.cs.d/Celeste/Player.cs:4480-4580 | eight-way, 0.15s at 240 px/s, attack window 0.3s, cooldown 0.2s; frozen input keeps updating aim until the coroutine consumes it (references/Celeste.exe.cs.d/Celeste/Player.cs:1657-1666,4480-4494); DashUpdate consumes a held jump before the coroutine starts speed, so freeze does not delay a grounded SuperJump (references/Celeste.exe.cs.d/Monocle/StateMachine.cs:168-177) |
| Wall-speed retention | references/Celeste.exe.cs.d/Celeste/Player.cs:1667-1681,3217-3227 | horizontal collision saves speed, clears the dash-attack timer and arms 0.06s; reverse input cancels and leaving the wall restores the retained component |
| State begin/end hooks | references/Celeste.exe.cs.d/Monocle/StateMachine.cs:35-62 | previous-state End runs before new-state Begin; Normal/Dash/Climb hooks reset fall, wall-slide, wall-boost, retention and hop state (references/Celeste.exe.cs.d/Celeste/Player.cs:3538-3547,3918-3926,4293-4297) |
| Dash refill | references/Celeste.exe.cs.d/Celeste/Player.cs:1594-1612,4293-4294 | ground refill uses the 0.1s refill cooldown; the separate CanDash cooldown is 0.2s |
| Dash end speed | references/Celeste.exe.cs.d/Celeste/Player.cs:4573 | `DashDir * 160` |
| Hyper / wavedash | references/Celeste.exe.cs.d/Celeste/Player.cs:3326-3331 | a landed down-diagonal dash converts to a horizontal one; upward Speed.Y forbids onGround at the next update head, with no phantom grounded/coyote frame after launch (references/Celeste.exe.cs.d/Celeste/Player.cs:1504-1525) |
| Corner correction | references/Celeste.exe.cs.d/Celeste/Player.cs:3184-3208, references/Celeste.exe.cs.d/Celeste/Player.cs:3285-3305, references/Celeste.exe.cs.d/Celeste/Player.cs:3374-3414 | dash corner, air-dash landing, ceiling corner, plus the varJump cut |
| Animation ids | references/Celeste.exe.cs.d/Monocle/Sprite.cs:366-367, references/Celeste.exe.cs.d/Celeste/PlayerSprite.cs:169-182 | `Sprite.Play` writes `LastAnimationID` from the new id |
| Atlas frame lookup | references/Celeste.exe.cs.d/Monocle/Atlas.cs:324-342,350-366 | indexed prefixes stop at the first missing frame; frame zero prefers the exact name before numeric suffixes and extra leading zeroes |
| Hair metadata and colours | references/Celeste.exe.cs.d/Celeste/PlayerSprite.cs:246-274, references/Celeste.exe.cs.d/Celeste/Player.cs:2007-2020 | per-frame `hair="dx,dy[:frame]"`, `AC3232` normal |
| Hair simulation | references/Celeste.exe.cs.d/Celeste/PlayerHair.cs:60-85 | spring approach and segment-length constraints in player.rs |
| Hair rendering | references/Celeste.exe.cs.d/Celeste/PlayerHair.cs:101-151 | outline pass then fill, bangs at node 0 |
| Room transitions | references/Celeste.exe.cs.d/Celeste/Level.cs:1492-1633, references/Celeste.exe.cs.d/Monocle/Coroutine.cs:35-82 | glide, camera pan, 0.65s duration, one coroutine step per update, `Player.OnTransition` on arrival |
| Transition entry hooks | references/Celeste.exe.cs.d/Celeste/Player.cs:2321-2357, references/Celeste.exe.cs.d/Celeste/Player.cs:2306-2312 | upward transitions restore Normal and pin `varJumpSpeed = -105` with the 0.2s dash cooldown; reaching the target rounds `Speed` to whole px/s |
| Camera targets | references/Celeste.exe.cs.d/Celeste/Player.cs:807-884, references/Celeste.exe.cs.d/Celeste/Level.cs:437-439 | `Position + (-160,-90)` (plus the room `CameraOffset`), clamped top-left; the engine camera stores the viewport centre |
| Camera triggers | references/Celeste.exe.cs.d/Celeste/CameraTargetTrigger.cs:24-41, references/Celeste.exe.cs.d/Celeste/CameraOffsetTrigger.cs:12-20 | `cameraTargetTrigger` anchor blend and `cameraOffsetTrigger` offset, evaluated both while following and at the transition endpoint (references/Celeste.exe.cs.d/Celeste/Level.cs:1655-1672) |
| Room bounds | references/Celeste.exe.cs.d/Celeste/Level.cs:2727-2817 | hard left/right clamp, 24px top clamp that clears `Speed.Y`, `disableDownTransition`, dummy rooms refused |
| Parallax backdrops | references/Celeste.exe.cs.d/Celeste/Parallax.cs:42-115 | top-left camera, `fadeIn`, `FadeX`/`FadeY` bands, additive blend, flip, room filtering |

## 2. Not ported yet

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

## 3. Declared deviations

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
- **`var_jump < 9`** approximates `varJumpTimer < 0.15f` (references/Celeste.exe.cs.d/Celeste/Player.cs:3411-3414) within
  one tick, because the port decrements the timer earlier in the tick.

## 4. How to re-audit

```bash
RELESTE_FMOD_ALLOW_MISSING=1 cargo run -p releste-game --example citation_audit -- --all --coverage
RELESTE_FMOD_ALLOW_MISSING=1 cargo run -p releste-game --example citation_audit -- --find Jump
```

The `releste-vanilla-audit` skill (`.agents/skills/releste-vanilla-audit/SKILL.md`)
documents the full recipe, including the deterministic tooling this document
relies on: `--trace` (JSONL snapshots), `--script` (TOML replay with
assertions), `--dump-map`, and the GPU-free filmstrip screenshots.
