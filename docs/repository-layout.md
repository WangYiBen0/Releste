# Repository layout

Chinese translation: [`repository-layout.zh.md`](repository-layout.zh.md).

This is the annotated tree. `AGENTS.md` 3 keeps the short version and the rules
that follow from it; this file is the reference.

```text
releste/
  Cargo.toml            # workspace
  Cargo.lock
  AGENTS.md             # cross-crate rules (this file's parent)
  CONTRIBUTING-i18n.md  # localisation workflow (contains catalog examples)
  ROADMAP.md            # phased plan + Appendix A-E specs
  README.md
  flake.nix / flake.lock
  rust-toolchain.toml
  nix/                  # flake modules + lint scripts (pre-commit hooks, toolchain)
  docs/                 # design notes: audio-de-fmod, i18n, player-parity, status
  locales/<locale>/     # editor UI catalogs; non-ASCII lives here and in *.zh.md (AGENTS.md 5.4)

  crates/
    kernel/             # main loop, ServiceRegistry, EventBus, FrameId
    world/              # ECS, EntityRegistry, Schema, components
    map/                # map parsing/serialization/diff
    reload/             # FileWatcher, Patch, conflict resolution
    render/             # wgpu renderer, camera, batching
    audio/              # mixer + backend trait (kira default, FMOD optional plugin)
    input/              # input sampling (1kHz), virtual buttons
    script/             # mlua integration, CutsceneBridge
    plugin-host/        # plugin loader, Fiber/scope, capability registry
    net-client/         # client networking (avatar, coop protocol)
    net-server/         # server (binary crate)
    editor/             # egui map editor (binary crate)
    game/               # the `releste` game binary (window, sim, plugin boot)
    math/               # fixed-point Fx, Vec2, Rect

  tools/
    content-pipeline/   # original assets -> engine format (binary crate)

  plugins-src/          # sample plugin sources (standalone cdylib crates,
                        #   own workspace; see plugins-src/clock/README.md)

  # ---- runtime / distribution layout (ROADMAP Appendix C) ------------
  # What the shipped tree looks like. The game resolves all of these
  # relative to its own executable -- never a hard-coded absolute path.
  plugins/              # plugin manifests + .wasm / .so artifacts, hot-plugged
  maps/<namespace>/     # authored maps; namespace matches the resource namespace
  resources/<namespace>/ # material packs: atlas/, audio/, dialog/, skins/
                         #   (fonts/ once font conversion lands - see
                         #   docs/implementation-status.md)
  libs/                 # optional user-provided native libs (only the legacy
                        #   FMOD plugin needs them)

  # ---- build inputs (gitignored) ------------------------------------
  assets-src/           # original Celeste assets (user-provided)
  assets/               # converted output (gitignored; see README)
  references/           # local vanilla reference checkout (gitignored except
                        #   README.md, *.png screenshots and submodule links)
```

## Rules that follow from the tree

- **Namespaces are shared.** `maps/<namespace>/` and `resources/<namespace>/`
  use the same namespace string, so an atlas and the rooms consuming it resolve
  together. A missing namespace is a warning, never a crash.
- **Nothing under `plugins/`, `resources/` or `libs/` may be compiled into the
  binary.** They are read at runtime, which is what makes them hot-pluggable
  (ROADMAP Appendix D).
- **Cargo workspace.** All crates share one `Cargo.lock`; versions live in
  `[workspace.dependencies]`.
- **Rules nest.** The root `AGENTS.md` holds cross-crate invariants; module
  contracts live next to the code (`crates/*/AGENTS.md`,
  `tools/content-pipeline/AGENTS.md`) and load only when that area is read.
