# Script Agent Constraints

Rules for `crates/script`. Root invariants: `AGENTS.md` 4.5, 7.5 and 15.7.

## Scope

- `mlua` integration and `CutsceneBridge`; per-room and cutscene scripts run
  here.
- Scripts drive the simulation only through `SimCommand` values queued on the
  bridge and consumed by the simulation on the next frame.

## Contract

```rust
pub struct CutsceneBridge {
    pending: VecDeque<SimCommand>,
    active: Vec<ActiveCommand>,
}

pub enum SimCommand {
    DummyWalkTo { actor: EntityId, target: Vec2, duration: DurationFrames },
    SetPlayerState(PlayerState),
    CameraZoom { target: Vec2, zoom: f32, duration: DurationFrames },
    SpawnActor { kind: ActorKind, pos: Vec2 },
    Wait { frames: u32 },
    PlayAudio { event: String, volume: f32 },
    EndCutscene,
}
```

## Rules

- **Lua must never directly manipulate `World` or physics state** (AGENTS.md
  4.5). Every side effect is a queued `SimCommand`.
- Durations are `DurationFrames` (fixed 60 Hz frames), never seconds of `f32`
  simulation time (AGENTS.md 15.7).
- A script cannot block the frame; commands are drained on the next tick.
- Script errors are logged with `tracing::warn`; they never panic the game
  (AGENTS.md 15.9).

## Verification

- `cargo test -p releste-script`
- `cargo test -p releste-script --features lua` (the `lua` feature builds
  vendored LuaJIT and needs `make`).
