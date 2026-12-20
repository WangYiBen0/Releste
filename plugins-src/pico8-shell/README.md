# pico8-shell plugin

Runtime-loaded Releste plugin carrying the **presentation data** of the PICO-8
virtual console shell: 128x128 framebuffer geometry, the 16-colour palette,
sprite/tilemap/font layout, boot-sequence frame markers and the "PICO-8
unlocked" splash timing.

Scope is the shell only. Celeste Classic game logic and menu/console launch
integration are separate tasks. Every constant cites the decompiled vanilla
authority in `references/Celeste.exe.cs.d/Celeste/Pico8/Emulator.cs`,
`.../UnlockedPico8Message.cs` and `.../PicoConsole.cs`.

The host plugin ABI is data-only (logging, services, entity kinds); it has no
render or input hook, so this cdylib publishes the authority data under the
`pico8-shell` service. The game side owns the actual draw calls.

This is a standalone cdylib workspace, compiled separately from the main
workspace. Build it with:

```sh
cargo build --release --manifest-path plugins-src/pico8-shell/Cargo.toml
cp plugins-src/pico8-shell/target/release/libpico8_shell.so \
   plugins/pico8-shell/pico8-shell.so
```
