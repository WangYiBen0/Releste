# References

Local reference material used while rewriting the engine. Never copy code,
text, or assets from here into the repository, build outputs, or commit
messages; behavior ports may cite paths and line numbers in code comments
(see `.agents/skills/releste-vanilla-audit`), but a citation is not a copy.

- `*.png`: genuine screenshots of the vanilla game
- `./celeste-linux.zip`: vanilla Celeste from itch.io
- `./Celeste/`: unpacked celeste-linux.zip
- `./Celeste-with-Everest/`: Celeste after installing Everest Mod Manager
  - **Note: this is not upstream Everest**; it is the closed-source fork
    **Everest-Ultra** maintained by std-microblock
    (`1.6722.0-ultra-69d6e-stable`, branch `ultra`, updater
    `https://cos-cdn-hk.microblock.cc/celemod/everest-ultra/`).
    Its main change from upstream is **parallel startup acceleration**:
    parallel DAG loading, parallel cold relink, loader timing/metadata/checksum
    caches, ILHook startup transactions, and PGO reordering.
    Evidence and the minimal patch list are in `./EverestUltra/README.md`.
  - `./Celeste-with-Everest/Mods/CelesteRanked.zip`: CelesteRanked 0.2.1.
    Managed assemblies are unobfuscated and ship portable PDBs, so they can be
    decompiled; protocol and UI structure are described in the same document.
- `./Everest/`: [Everest Mod Manager source](https://github.com/EverestAPI/Everest)
- `./Celeste.exe.cs.d/`: decompiled vanilla output (created by ilspycmd 11.2)
- `./Celeste.dll.cs.d/`: decompiled output after installing Everest
- `./Celeste.Mod.mm.dll.cs.d/`: decompiled `./Celeste-with-Everest/Celeste.Mod.mm.dll`
  (**this is the old Everest-Ultra decompilation**; the full Ultra tree is in
  `./EverestUltra/Celeste.Mod.mm.cs.d/`)
- `./EverestUltra/`: decompiled Everest-Ultra output
  - `Celeste.Mod.mm.cs.d/`: Ultra Everest core, 696 `.cs` files
- `CelesteRanked.cs.d/`: decompiled CelesteRanked mod (closed source), 509 `.cs` files
- `CelesteRanked.zip.d/`: unpacked original mod contents
- `./Celeste.Content.dll.cs.d/`: decompiled Celeste.Content.dll output, actually empty
- `./ExtendedVariantMode/`: [Extended Variant Mode mod source](https://github.com/maddie480/ExtendedVariantMode)
- `./MiaoNet/`: [MiaoNet online mod source](https://github.com/CelesteCNCoders/MiaoNet)
- `./CelesteTAS-EverestInterop/`: [CelesteTAS source](https://github.com/EverestAPI/CelesteTAS-EverestInterop)
- `./celeste_rs/`: [some possibly useful things from Maddy](https://github.com/maddymakesgames/celeste_rs)
- `./desk-madeline/`: [Madeline desktop pet for Windows](https://github.com/solstice23/desk-madeline)
- `./SkinModHelper/`: [Skin Mod Helper](https://github.com/AAA1459/SkinModHelper): skin/outfit system (skin library management, per-skin hair/body texture paths and hair colors, `characters/player/` prefix + color sets). Skin atlases use independent namespaces named `Gameplay/<skin>/`.
- `./Foxeline/`: [Foxeline](https://github.com/PurredCoffee/Foxeline): skin mod adding a tail to Madeline. Assets are under `Graphics/Atlases/Gameplay/Foxeline/` (multiple variants in `bangs/` + `tail/`), useful as a SkinModHelper-style skin asset sample.
- `./Hyperline/`: [Hyperline](https://github.com/lordseanington/Hyperline): hair color customization system. `Source/HairTypes/` defines Default/Gradient/Pattern/Rainbow/Solid hair color types (`GetColor(Color, float phase)`), injected through `Player.OverrideHairColor`, depending on `Source/Imports/SkinModHelperPlus.cs` from SkinModHelper.
