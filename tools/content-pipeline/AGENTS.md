# Content Pipeline Agent Constraints

Rules for `tools/content-pipeline`. Root invariants: `AGENTS.md` 4.6 and 12.

## Scope

- Offline conversion of original Celeste assets into engine formats.
- **Original formats appear only here.** Runtime crates must never contain
  parsing code for `.bin`, `.xnb`, `.meta` or FMOD `.bank` (AGENTS.md 4.6).

## Mapping

```
assets-src/                              assets/
  Graphics/Atlases/                      ->  resources/<ns>/atlas/*.atlas + PNG pages
  Graphics/ForegroundTiles.xml           ->  resources/<ns>/atlas/tilesets.toml
  Graphics/BackgroundTiles.xml           ->  resources/<ns>/atlas/bg_tilesets.toml
  Graphics/AnimatedTiles.xml             ->  resources/<ns>/atlas/animated_tiles.toml
  Maps/*.bin                             ->  maps/<ns>/*.map
  Dialog/*.txt                           ->  resources/<ns>/dialog/*.toml
  Fonts/*.fnt                            ->  resources/<ns>/fonts/*.font
  FMOD/Desktop/*.bank                    ->  resources/<ns>/audio/samples/*.ogg
                                             + resources/<ns>/audio/events.toml
```

- `.atlas` is one TOML descriptor plus one or more PNG pages; the descriptor
  lists every texture page and, per sprite, its rect, draw origin and frame
  size.
- `--flat` writes the legacy flat layout and exists only for compatibility;
  new work uses the namespaced layout (`resources/<ns>/`, `maps/<ns>/`).
- Banks are decoded at build time (FSB5 -> `.ogg`, FEV event graph ->
  declarative `events.toml`); a proprietary bank never reaches `assets/` or the
  runtime tree.

## Rules

- Output is deterministic: the same input produces byte-identical files.
- A missing or malformed input is a warning, not a crash (AGENTS.md 15.9).
- Every path written stays inside the output root.
- No network access, no GPU, no game runtime.

## Verification

- `cargo test -p releste-content-pipeline`
- `nix build .#checks.x86_64-linux.content-pipeline-smoke`
- `cargo run -p releste-content-pipeline -- --source ../assets-src --output ../assets --namespace Gameplay --verify`
