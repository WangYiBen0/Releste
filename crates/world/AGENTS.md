# World Agent Constraints

Rules for `crates/world`. Root invariants: `AGENTS.md` 4.3, 4.4 and 7.2.

## Scope

- ECS storage, entity registry, schemas, components and overlap resolution.
- Does not render, mix audio, run scripts, parse maps or own the main loop.

## Factory contract

```rust
pub trait EntityFactory: Send + Sync {
    fn id(&self) -> EntityKindId;
    fn build(&self, data: &EntityData, ctx: &mut BuildCtx) -> Entity;
    fn schema(&self) -> &Schema;
    fn persistence(&self) -> Persistence;
}

pub enum Persistence {
    Rebuild,    // Rebuild on hot reload (walls, decorations)
    Preserve,   // Preserve state, only update properties (pickups)
    Persistent, // Never unload (player, camera)
}
```

## Stable IDs

Every entity spawned from map data has a stable ID:

```
blake3(area_id || room_name || kind_id || x || y) -> first 8 bytes
```

The ID survives hot reload and is the key the reload patches address. Never
derive identity from slot-map iteration order.

## Rules

- Hot reload must preserve player and carried-object state (AGENTS.md 4.3).
- Do not assume an entity needs network synchronization; sync is opt-in
  (AGENTS.md 4.4).
- Properties that are serialized use deterministic containers (`BTreeMap`, not
  `HashMap`).

## Verification

- `cargo test -p releste-world`
- Snapshot -> restore must be idempotent (AGENTS.md 8.2).
