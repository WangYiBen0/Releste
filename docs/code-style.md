# Code style - examples and rationale

Chinese translation: [`code-style.zh.md`](code-style.zh.md).

`AGENTS.md` 5 is the rule list. This file holds the reasoning and the patterns
that are easy to get wrong.

## Rust

- **Errors.** Libraries (`crates/*`, `tools/*`) use `thiserror` and return
  `Result`. Only binaries (`crates/game`, `crates/editor`, `net-server`,
  `content-pipeline`) may use `anyhow`, and every `?`/`context` must say what the
  application was doing.
- **Panics.** A library panic is a bug. The one intentional exception is
  `Kernel::with` rejecting a duplicate service id: that is a wiring mistake in
  `main`, and failing at startup is better than running with two services of the
  same name (`crates/kernel/AGENTS.md`).
- **Channels.** `flume` is the default (async-aware, MPMC); `crossbeam` when a
  hot path needs the extra throughput. Shared `Mutex<State>` between threads is
  a design smell - move the state behind one owner and send messages.
- **Allocations.** Hot paths (per-frame simulation, batching, mixing) pre-allocate
  and reuse. `SmallVec` for short-lived lists, object pools for entities, and no
  `format!` in a loop that runs at 60 Hz.
- **SIMD** is only justified by a profile showing the stage over budget
  (`AGENTS.md` 8.1), with the scalar path kept as a fallback and a test comparing
  the two.

## Naming and shape

- Modules describe what they contain (`mixer`, `batch`, `watcher`), not their
  layer (`utils`, `misc`, `manager`).
- A public API gets a doc comment that states the contract, not the
  implementation: units (`Fx`, frames, pixels), panics, and what the caller must
  guarantee for `unsafe`.
- `unsafe` blocks carry a `// SAFETY:` comment. Since edition 2024,
  `unsafe_op_in_unsafe_fn` is on, so an `unsafe fn` still needs an inner
  `unsafe {}` around each operation.

## Commits

The `commit-msg` hook (`nix/scripts/releste-check-commit-msg.sh`) enforces the
shape:

```text
<type>(<scope>)!: <imperative summary>

body: why, not what; reference issues and files
```

- Types: `build chore ci docs feat fix perf refactor revert style test`.
- The scope is the crate or module (`player`, `map`, `reload`, `render`,
  `workspace`, `repo`); several scopes are comma-separated: `fix(game,render):`.
- `!` before the colon marks a breaking change.
- The subject is <= 72 characters, has no trailing period, and reads as an
  instruction (`drop`, not `dropped`).
- Merge commits, git-generated `Revert "..."` and `fixup!` / `squash!` /
  `amend!` subjects are exempt.

## Text and encoding

- Every tracked file is ASCII (`0x00`-`0x7F`). Localisation catalogs under
  `locales/`, `CONTRIBUTING-i18n.md` and the Chinese translations (`*.zh.md`)
  are the only exceptions; the `ascii` hook exempts paths matching `*l10n*`,
  `*i18n*`, `*locale*`, `*.po`, `*.ftl`, `*.zh.md`. English remains
  authoritative when a translation drifts.
- Use `->` for arrows, `x` for multiplication, `<=` / `>=` for comparisons,
  `...` for ellipses, `-` for em dashes, and `AGENTS.md 5.4` instead of a
  section sign.
- Draw trees and diagrams with ASCII (`|--`, `` `-- ``, `|`), columns aligned.
- `nix build .#checks.<system>.pre-commit` runs the ascii, whitespace, eof,
  line-ending, nixfmt and rustfmt hooks over the whole tree; run the same hooks
  locally before pushing.
