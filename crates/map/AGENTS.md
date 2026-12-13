# Map Agent Constraints

Rules for `crates/map`. Root invariants: `AGENTS.md` 4.2, 4.6 and 7.3.

## Scope

- `.map` parsing, serialization and diffing. The normative format spec is
  `ROADMAP.md` Appendix E (container layout, encoding, field schema, identity,
  versioning and the known defect list).
- Never contains game logic, rendering or runtime state.

## Document

```rust
pub struct MapDocument {
    pub area: String,
    pub rooms: Vec<Room>,
    pub sync_rules: Vec<SyncRule>,
    pub style: MapStyle, // appended in v2
    pub load_seed: i32,  // appended in v5
}

pub struct Room {
    pub name: String,
    pub bounds: RectDef,
    pub tiles: Tileset,
    pub bg: Tileset,
    pub entities: Vec<EntityData>,
    pub triggers: Vec<TriggerData>,
    pub script: Option<PathBuf>,
    // bg_decals, fg_decals, bg_scenery, fg_scenery and the camera offsets
    // were appended in later versions - see `crates/map/src/format.rs`.
}
```

## Rules

- `.map` is a custom binary format (`bincode`) with a version header.
- **Backward compatibility requires an explicit migration.** `bincode` is not
  self-describing, so `#[serde(default)]` never fires; adding a field breaks
  every existing file. Any schema change is a `MAP_VERSION` bump, a chained
  `v_n -> v_{n+1}` migration and a golden fixture (Appendix E).
- **Serialization must be byte-deterministic.** Property maps use `BTreeMap`,
  never `HashMap`; otherwise the same map hashes differently run to run.
- Maps are data, not code (AGENTS.md 4.2).
- Runtime crates must never parse `.bin`, `.xnb` or `.meta` (AGENTS.md 4.6).

## Verification

- `cargo test -p releste-map`
- Roundtrip: parse -> serialize -> parse yields an equal document; every
  historical version decodes through its migration chain (AGENTS.md 8.2).
