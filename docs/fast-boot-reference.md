# Fast boot: what Everest-Ultra does, and what Releste can borrow

Status: reference note. Nothing here is implemented in Releste; it records how
one closed-source Everest fork cut startup time, so the technique is on the
record when boot time becomes a problem.

Basis: behavioural comparison of `references/Celeste-with-Everest` against
upstream Everest `stable-1.6722.0`. See `references/EverestUltra/README.md`
for the version evidence and the decompilation commands.

## 0. Why Everest boot is slow at all

Everest has to, before the game window is useful:

1. enumerate `Mods/`, parse every `everest.yaml`,
2. relink every mod DLL against the installed game (MonoMod),
3. construct each module and crawl its content.

Step 2 dominates on large mod sets. Upstream takes one global mutex
(`RelinkerLock`) around the *entire* relink, so 183 assemblies go through
single file. A reference install reports:

```
[relinker] Preloaded 183 startup assemblies in 30258.33 ms using up to 12 workers.
```

~30 seconds of wall time is the whole cold start.

## 1. The four techniques

### 1.1 Move the lock inside, not outside

The single highest-leverage change. `Relinker.GetRelinkedAssembly` is
self-contained per mod: its inputs are the game/FNA assemblies and the shared
relink maps (immutable once built), and its output is a per-mod cache path no
other worker touches. So the global lock is only needed for the shared-map
initialisation, not for the relink.

```
upstream  references/Everest-6722/.../Everest.Relinker.cs:110-111
          lock (RelinkerLock) { ...whole relink... }

ultra     if (ParallelRelinkingEnabled) return Core(...);
          lock (RelinkerLock) { return Core(...); }
```

`PrepareForParallelRelinking()` forces the lazily-built shared maps on the main
thread first, so no worker races on initialisation.

The matching change in `EverestModuleAssemblyContext.LoadAssemblyFromModPath`:
release the per-context `LOCK` across the relink. This is safe because
`_ActiveLocalLoadContexts` is already `[ThreadStatic]`, so a worker starts with
an empty context stack.

**Kill switch:** `EVEREST_PARALLEL_RELINK=0`, or a
`.everest-disable-parallel-relink` file next to the executable.

**Releste reading:** the same shape applies to anything the engine loads in
bulk with a lock held for the whole operation (plugin compilation, atlas
packing, map conversion). Take the lock for the shared *state*, not the shared
*work*.

### 1.2 Preload before you need it

Relinking is a pure function of (archive, cache state). Nothing about it needs
the main thread. Ultra relinks every discovered DLL up front on a worker pool,
then lets normal module construction proceed - which *does* need the main
thread.

```
ultra  Loader.LoadMods:
         discover -> PendingStartupMods
         PreloadStartupAssemblies()   // worker pool, DAG-ordered
         LoadPendingStartupMods()     // main thread, unchanged order
```

Preload failures are swallowed deliberately: the real load runs the same code a
moment later and reports the error with proper context.

**Releste reading:** a preload pass must never change observable ordering. Load
order is what mods and save data depend on; only the cheap work moves ahead.

### 1.3 Dependency DAG instead of a fixed order

Upstream loads mods in one filesystem-sorted pass with an ad-hoc delay loop for
unmet dependencies. Ultra builds an explicit graph from `Dependencies` and
`OptionalDependencies`, topologically schedules it, and runs up to N nodes at
once.

Details worth copying:

- `ParallelStartupDegree` defaults to `Clamp(CPU * 2/3, 8, 16)` - it does not
  scale to the whole machine, because the main thread still has work.
- Nodes that declare `RequiresExclusiveExecution` run alone, preserving
  upstream's serialisation guarantee for compatibility-sensitive mods.
- `ContentCommitIndex` orders content registration so parallelism cannot
  reorder it.

**Releste reading:** the equivalent is a service/plugin boot graph. Requires
explicit edges, which is also what makes eager vs on-demand loading tractable
(ROADMAP DoD 4).

### 1.4 Cache the boring parts

Four caches with no upstream counterpart:

| Cache | What it stores | Why it pays |
|---|---|---|
| `LoaderTimingCache` | per-mod wall time, exponentially weighted | feeds the scheduler's critical-path ordering |
| `LoaderMetadataCache` | parsed `everest.yaml` | YAML parse is not free at scale |
| `LoaderChecksumCache` | relink cache checksums | skips re-hashing unchanged archives |
| `TextureDimensionCache` | texture sizes | avoids decode-on-probe |

All are keyed by (mod, version) and invalidated by version change, and all are
disable-able via `EVEREST_LOADER_PGO=0` / marker files.

**Releste reading:** caches that change *what is trusted on disk* are the ones
most likely to confuse support when they go stale. If the engine adds any,
key them on content hash (which the map format already makes possible,
ROADMAP Appendix E) and always allow bypass.

## 2. What Ultra adds beyond the four

- **Startup ILHook transaction** (`Everest.cs:3350-3368`, transaction at
  `LoadPendingStartupMods`): batch startup hooks into one commit at a stable
  point, with optional per-target invocation gates.
- **Profile-guided reordering** (`ProfileGuidedReorderingEnabled`,
  `AssignProfileGuidedSchedulingPriorities`): order ready nodes by measured
  critical path.
- **Reserved worker** for the critical path so it cannot be starved by leaves.

These are refinements on 1.3; they only pay once the DAG exists.

## 3. What Releste should take, in order

1. **Nothing yet.** Boot time is not currently a measured constraint; there is
   no `Mods/` equivalent with hundreds of entries.
2. When it is: **take the lock for state, not work** (1.1). It is a small,
   local change with a clear correctness argument.
3. Then **profile before scheduling** (1.3). A DAG is a large correctness
   surface; do not build one on a guess about where time goes.
4. **Caches last** (1.4), keyed on content hash, always bypassable.

## 4. Anti-patterns to avoid

- Making the main thread wait on a pool that is itself waiting on the main
  thread. Ultra sidesteps this by keeping module construction on the main
  thread and only moving relinking off it - do the same.
- Swallowing errors permanently. Ultra swallows only the *preload* pass and
  leaves the real load to report.
- Parallelising without an explicit graph. Filesystem order is not a dependency
  order; building a DAG out of it silently produces a different order.
- Caching anything that a user cannot invalidate. Every cache above has both an
  environment variable and a marker file.
