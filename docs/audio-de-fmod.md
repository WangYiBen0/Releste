# Audio de-FMOD: findings, decision, migration

Status: normative reference for ROADMAP Phase 7 (de-FMOD migration).
Supersedes: the Audio row of AGENTS.md 2, the FMOD half of AGENTS.md 4.7,
the audio line of AGENTS.md 7.7, the "FMOD audio" baseline row of ROADMAP.

---

## 1. Why (the poison, stated precisely)

FMOD is not just a licensing wart; it structurally breaks three of the four
project goals (AGENTS.md 1):

1. "Reuse original assets, convert once offline" is violated in spirit
   while the banks are copied verbatim. AGENTS.md 7.7 requires decoding them at
   build time; until `copy_banks` is replaced, the 7 .bank files still land in
   the asset tree as-is (650 MB, tracked in `docs/implementation-status.md`).
   The "engine-native format at runtime" is, for audio, a proprietary container
   that only a proprietary runtime can interpret. Every other pipeline output is
   ours.
2. Cross-platform is capped. FMOD ships no wasm32-unknown-unknown target,
   so the wasm goal (ROADMAP 3.2, rust-toolchain.toml target list) can
   never have audio while FMOD is the backend. crates/game/Cargo.toml
   already excludes the fmod feature on wasm: wasm builds are silently mute.
3. The toolchain story is fiction. nix/rust.nix builds stub .so files
   exporting fake FMOD_* symbols to make the runtime probe test pass without
   requiring a proprietary library or a real audio device.
   Users must hand-place libfmodstudio.so.10 and step on the bitness /
   executable-stack traps documented in README ("Three traps when using an
   older FMOD").
4. License. FMOD's EULA is non-open-source; the engine cannot ship it, so
   every user repeats the download dance, and a free build distribution of
   Releste keeps a mandatory manual step for sound.
## 2. Where Celeste actually uses FMOD (audit evidence)

All citations are references/Celeste.exe.cs.d/... (vanilla split).

### 2.1 The code surface is 679 lines

Celeste/Audio.cs is the only file that talks to FMOD. The whole game uses:

| Capability | Call sites | Vanilla citation |
|---|---|---|
| one-shot / looping events, params | 564 Audio.Play calls in 175 files; 780 names in SFX.cs, 784 unique event:/ paths | Audio.cs:242-251, SFX.cs |
| music / ambience / alt-music slotting | 66 / 29 / 8 (SetMusic, SetAmbience, SetAltMusic) | Audio.cs:595-676 |
| event params (progress, fade, end, layer0..9, ...) | ~31 distinct names | AudioState.cs:8, AudioTrackState.cs:59-64 (dll split) |
| 9 buses + 3 VCAs + pause/mute/stopAll | see Buses.cs | VCAs Audio.cs:70-92; buses Audio.cs:489-538; Buses.cs:5-21 (dll split) |
| snapshots (11 distinct) | pause, underwater, dialogue, music_mains_mute, ch10 x3, assist-speed | Level.cs:1770-1785, Audio.cs:132-160,541-592 |
| 2D x-panning from camera | Audio.Position -> set3DAttributes | Audio.cs:368-388 |
| one system.update per frame | | Audio.cs:196-200 |

What the code never touches: createSound / playSound (low-level API),
custom DSP, programmer sounds, getTimelineBeat, callbacks. Even the Pico-8
emulator plays baked events (Pico8/Emulator.cs:457). No beat/cue sync: the
cassette 1/6 s metronome is C# code (CassetteBlockManager.cs:107-151);
FMOD only receives an integer sixteenth_note parameter. triggerCue appears
exactly twice (credits stinger, CS00_Ending.cs:104,168).

### 2.2 The real complexity is content baked into the banks

Verified by parsing the six banks (RIFF/FEV v8/hv103 = FMOD Studio 1.10.x;
FSB5 inside):

- 4,969 sample streams, 100% Vorbis, zero loop chunks, no encryption, no
  bank-key usage (no setAdvancedSetting anywhere in the decompile). Loops
  live at the event layer (isOneshot in SoundSource.cs), not the sample
  layer.
- Exactly two stripped-Vorbis setup headers carry all 4,969 streams:
  CRC32 0xC55EFA16 (mono, 3,983 streams) and 0xA4F666FC (stereo, 986).
  Both CRCs are present in the fsbex crate's embedded reconstruction table
  (161 headers, MIT/Apache) -> extraction to plain .ogg is solvable today
  with pure open source.
- music.bank contains 167 CURV (automation curve tables), 43 PARM
  (parameter definitions), 10 SNAP; sfx.bank 157/41/21; the FXLISTs
  reference FMOD's built-in plugin GUIDs (reverb etc.) whose coefficient
  models are closed source.

Translation: the adaptive-music brain (layer stems keyed by progress /
escape / moon / eye_distance, the layer0..9 stem mixer, snapshot ducks) was
authored in FMOD Studio and is stored in the banks. Celeste C# is a thin
remote control. Removing the FMOD runtime means either keeping a
proprietary runtime to interpret that content - today's design - or
decoding the content once into our own declarative format at build time -
Phase 7 - and losing only the exact DSP timbre of a handful of built-in
effects, which we re-approximate by ear.
## 3. Decision

- Default runtime backend: kira (0.11.x, MIT/Apache-2.0; the workspace is on
  edition 2024, which 0.11 requires). cpal transport; works on Windows /
  Linux / macOS and wasm32.
- Asset story: content-pipeline decodes banks to
  resources/<ns>/audio/{samples/*.ogg, events.toml}. events.toml is
  engine-native, versioned like everything else; banks never reach runtime.
- FMOD becomes an optional runtime plugin (plugins-src/audio-fmod/, native
  .so/.dll, libloading, zero type coupling): for users who want bit-exact
  vanilla mix or who load mod .bank files (67 of 213 mods in
  references/Celeste-with-Everest ship 434 bank files - the mod ecosystem
  is not ready to give this up, so we keep the door open instead of
  pretending it does not exist).
- The mixer layer already in crates/audio (priority preemption, voice
  accounting, bus/VCA parity tests) is backend-agnostic and stays.

Capability mapping (kira API, taken from the 0.10 crate sources; the workspace
pins 0.11, so the names below are indicative and must be re-checked when the
backend is written):

| Vanilla concept | kira mechanism |
|---|---|
| bus tree (9) | Track / add_sub_track |
| VCA user volumes | volume_control / Track::set_volume with Tween |
| snapshot (named preset + transition) | recorded property sets + tweens |
| underwater lowpass | filter (biquad LP) on a sub-track |
| dialogue/pause ducking | compressor or scripted volume tween on the music track (no native sidechain in 0.10; Celeste ducks are scripted, not signal-driven, so semantics match) |
| event params (progress ...) | engine-side state machine reading events.toml automation tables -> layer volumes/pans |
| 2D pan from camera | panning_control; x-only with MirrorMode flip, mirroring Audio.cs:368-388 |
| isOneshot / playback state | static sounds with loop flag vs one-shots; PlaybackState |
| 1024-instance cap, voice stealing | mixer limits + existing Mixer preemption (already parity-tested) |
| cassette beat grid | clock (or keep the C#-side 1/6 s tick, which is what vanilla does) |
| triggerCue | schedule-on-clock; credits stinger is the only use |

## 4. Migration plan

### T0 - stop the bleeding (small PRs)

1. Move the FMOD feature out of the game crate default build: crates/game
   force-enables features = ["fmod"] on non-wasm today. Make it a runtime
   choice: kira backend first; FMOD only via the optional plugin.
2. AGENTS.md 2 / 4.7 / 7.7 and the ROADMAP rows updated to the kira default
   (done together with this document).
3. The obsolete build.rs FMOD probe is removed; the core workspace no longer
   probes for proprietary libraries. Nix stub checks move with the future plugin.

### T1 - open-source audio path (Phase 7 main body)

1. bank-extract in content-pipeline: FSB5 decode via fsbex (build-time
   only, AGENTS.md 4.6) -> samples/<name>.ogg + a stream manifest (sample
   rate, channels, stream length, name table). Golden test: stream counts
   15/647/3464/150/34/659 and the two setup-header CRCs.
2. events.toml v1: per event path: tracks [(sample, gain_db, loop,
   one_shot)], bus routing, params with ranges and automation tables
   (layer states), snapshots, pan width. Initially derived for the ~40
   events that matter (all event:/music/*, the 11 snapshots, ambience,
   cassette, ch10) by walking the FEV INST/PARM/CURV/SNAP tables with a
   converter helper; the remaining ~740 sfx/ui events are single-stream
   and map mechanically from the strings bank + SFX.cs.
3. KiraBackend implementing the existing AudioBackend trait; Mixer
   unchanged. Bus/VCA mapping follows the parity tests already in
   crates/audio (VCA vs pause-bus separation, no master multiply).
4. Vanilla-parity audio checks - manual checklist (listening is the test;
   AGENTS.md 8.2 exception style): pause duck, underwater muffle, dialogue
   duck, alt-music mains-mute, cassette block sync, chase-music layers,
   assist speed 50%-160%, checkpoint/death/dash loudness balance,
   mirror-mode pan flip.
5. FMOD legacy code (fmod_backend.rs, fmod_studio.rs, nix stubs) relocates
   to plugins-src/audio-fmod/ as the one sanctioned native plugin.

### T2 - optional depth (only if T1 calibration proves it necessary)

1. A fuller FEV reader crate so the converter emits events.toml for every
   event instead of the curated ~40 (sends / master effect chains aside).
   Reference points: Ravioli (closed-source Windows tool), the
   reverseengineering.wiki FEV page, community notes - none is complete;
   budget weeks, not days.
2. Convolution reverb impulse responses sampled from FMOD built-ins by
   rendering test signals with the optional plugin, if hall / resort
   ambience audibly degrades without them.

## 5. Known fidelity gaps (accepted, documented)

- Exact timbre of FMOD built-in reverb/compressor on bus tails (approximate
  with kira equivalents; A/B by ear).
- Per-event 3D rolloff curves authored in Studio; standardise one falloff
  per category unless an event is audible in the checklist.
- FMOD virtualisation / voice-stealing micro-timing under load; the Mixer
  preemption already models the audible behaviour.
- Mod .bank support at runtime: only through the optional FMOD plugin.
  Everest mods shipping custom events log "event not found" on
  open-source-only builds, the way vanilla logs missing events.

## 6. Numbers (measured 2026-11-22 on references/Celeste/Content/FMOD/Desktop)

| Bank | events (FEV EVNT chunks) | streams (FSB5) | size |
|---|---|---|---|
| Master Bank | 69 | 15 | 0.4 MB |
| music | 94 | 647 | 393 MB |
| sfx | 587 | 3,464 | 164 MB |
| ui | 105 | 150 | 5.4 MB |
| dlc_music | 24 | 34 | 67 MB |
| dlc_sfx | 152 | 659 | 35 MB |

Code side: 784 unique event:/ paths referenced by vanilla, SFX.cs 780
constants, 564 Audio.Play call sites in 175 files, 11 distinct snapshot
paths, 9 buses, 3 VCAs, 31 distinct parameter names, 1 system.update per
frame, 1024 max instances (Audio.cs:179).

## 7. Measured against vanilla libraries (2026-12-13)

`crates/audio/src/fmod_studio.rs` was exercised against
`references/Celeste/lib64/`:

| Library | Architecture | Generation | Usable |
|---|---|---|---|
| `lib64/libfmodstudio.so.10` | x86-64 | Studio | yes |
| `lib64/libfmod.so.10` | x86-64 | Ex / low-level | yes |
| `lib/libfmod.so.10` (32-bit) | i386 | 3.x | no (see the bitness trap above) |

Complete sequence with `libfmodstudio.so.10`:

```
Studio_System_Create(headerversion=0x00011014) -> 0
Studio_System_Initialize                        -> 0
LoadBankFile(Master Bank.bank)                  -> 0
LoadBankFile(Master Bank.strings.bank)          -> 0
LoadBankFile(sfx.bank)                          -> 0   (527 entries)
GetEvent(event:/char/badeline/boss_prefight_getup) -> 0
EventDescription_CreateInstance                 -> 0
EventInstance_Start                             -> 0
System_Update                                   -> 0
```

Banks produced by the content pipeline load and play in real FMOD Studio.
21 of those 527 entries are `snapshot:/...`, which are FMOD mixing snapshots
rather than events.
