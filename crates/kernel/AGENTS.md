# Kernel Agent Constraints

Rules for `crates/kernel`. Root invariants: `AGENTS.md` 4.1 and 7.1.

## Scope

- Owns the main loop, `ServiceRegistry`, `EventBus` and `FrameId`.
- **Must not** depend on `world`, `render`, `audio`, `script`, `map` or any other
  business crate (AGENTS.md 4.1).
- No game logic, map parsing, rendering, audio, networking or file watching.

## Contract

```rust
pub trait Service: 'static {
    fn id(&self) -> ServiceId;
    fn attach(&mut self, ctx: &mut Context);
    fn update(&mut self, ctx: &mut Context, frame: FrameId, dt: Fx);
    fn dispose(&mut self) {}
}

impl Kernel {
    pub fn new() -> Self;
    pub fn with<S: Service>(self, svc: S) -> Self;
    pub fn tick(&mut self);
    pub fn run(&mut self) -> !;
}
```

- `dt` is always `Fx` (fixed-point) and always `1/60`; never accept a variable
  timestep (AGENTS.md 5.1).
- Frame IDs are monotonic.
- A service declared twice is a configuration error; `Kernel::with` panics with
  the duplicate name.

## Verification

- `cargo test -p releste-kernel`
- Property tests for monotonic frame IDs and event order (AGENTS.md 8.2).
