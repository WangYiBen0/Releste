# Reload Agent Constraints

Rules for `crates/reload`. Root invariants: `AGENTS.md` 4.3, 7.4 and 10.

## Scope

- `FileWatcher` (100 ms debounce), batch application, conflict resolution and
  rollback.
- `diff` and `Patch` are defined in `crates/map/src/diff.rs`; this crate
  re-exports them so consumers only depend on `releste-reload`.
- Never restarts the process and never reloads the whole session on a patch.

## Contract

```rust
impl Reload {
    pub fn apply(&mut self, world: &mut World, patches: Vec<Patch>)
        -> Result<ApplyReport, ReloadError>;
}
```

`Patch` variants (`AddEntity`, `RemoveEntity`, `UpdateEntity`, `MoveEntity`,
`ReplaceTiles`, `UpdateSync`, `UpdateStyle`, `UpdateRoomMetadata`,
`UpdateTriggers`, `UpdateEntityNodes`) are defined in `crates/map/src/diff.rs`;
do not duplicate the enum here.

## Conflict resolution

1. A patch referencing an ID that no longer exists logs a warning, records the
   entry in `ApplyReport::skipped`, and leaves the rest of the batch intact.
2. With strict bounds enabled, the player's centre is re-checked after every
   patch; leaving the room bounds rolls back the whole batch
   (`ReloadError::RolledBack`).
3. After the batch, a player overlapping a newly added entity is pushed apart
   (`World::resolve_overlap`).

`ApplyReport` also carries the added / removed / updated / moved counters, the
skipped entries and the pushed entities, so hot reload can be logged and tested.

## Rules

- Player position, velocity, state and carried objects are preserved in all
  cases (AGENTS.md 4.3).
- Patches only affect entities they explicitly mention.
- Errors are not swallowed: a skipped patch warns, a rollback errors
  (AGENTS.md 5.1).

## Verification

- `cargo test -p releste-reload` (includes `tests/hot_reload.rs`, a real
  filesystem + `FileWatcher` end-to-end test).
- Property tests with random patch sequences: world invariants must hold
  (required by AGENTS.md 8.2).
