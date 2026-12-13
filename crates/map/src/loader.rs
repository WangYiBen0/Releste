//! `.map` file loading and saving.
//!
//! The shape of the read path (ROADMAP Appendix E.7):
//!
//! ```text
//! Header sniff (magic + version, 12 bytes, fixed length)
//!   |-- version >  MAP_VERSION -> FutureVersion (reject loudly, no partial read)
//!   |-- version == MAP_VERSION -> decode the current schema directly
//!   `-- version <  MAP_VERSION -> hand to crate::legacy::migrate for chained migration
//! ```
//!
//! The header is fixed length: `MAGIC` (8 bytes) + `version` (u32 little-endian, 4 bytes). Because
//! bincode encodes both `[u8; 8]` and `u32` at fixed length, **sniff first, then decode** is
//! safe -- which is exactly why we can give a clear error for "a file from a newer engine" instead of a
//! vague `Parse` error (E.9 #4).

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::format::{MapDocument, MAP_MAGIC, MAP_VERSION};

/// Header length: magic (8) + version (4).
const HEADER_LEN: usize = 12;

/// On-disk format with the version header (current version).
#[derive(Serialize, Deserialize)]
struct MapDisk {
    magic: [u8; 8],
    version: u32,
    document: MapDocument,
}

/// Sniff the version number from bytes (without a full decode).
///
/// `None` means even the header is incomplete.
fn peek_version(bytes: &[u8]) -> Option<u32> {
    let header = bytes.get(..HEADER_LEN)?;
    let version = header.get(8..12)?;
    Some(u32::from_le_bytes(version.try_into().ok()?))
}

/// Load a `.map` file.
pub fn load_map(path: &Path) -> Result<MapDocument, MapError> {
    let bytes = fs::read(path).map_err(MapError::Io)?;
    load_map_bytes(&bytes)
}

/// Load from bytes.
///
/// Old-version files are **migrated** to the current schema rather than rejected (AGENTS.md 7.3).
pub fn load_map_bytes(bytes: &[u8]) -> Result<MapDocument, MapError> {
    let Some(version) = peek_version(bytes) else {
        return Err(MapError::InvalidMagic);
    };

    match version {
        v if v > MAP_VERSION => Err(MapError::FutureVersion {
            found: v,
            supported: MAP_VERSION,
        }),
        MAP_VERSION => {
            let disk: MapDisk = bincode::deserialize(bytes).map_err(MapError::Parse)?;
            if disk.magic != *MAP_MAGIC {
                return Err(MapError::InvalidMagic);
            }
            Ok(disk.document)
        }
        _ => {
            // Validate magic first, then hand the confirmed-complete bytes to the migration layer.
            if bytes.first_chunk::<8>() != Some(MAP_MAGIC) {
                return Err(MapError::InvalidMagic);
            }
            crate::legacy::migrate(version, bytes)
        }
    }
}

/// Save a `.map` file.
///
/// **Atomic write**: first write `<name>.tmp` in the same directory, `fsync`, then `rename` over
/// the target (ROADMAP E.8). `rename` is atomic on POSIX and on same-volume NTFS,
/// so `FileWatcher` can only ever see a complete file -- otherwise a crash halfway through a write would feed
/// a truncated file to the parser (E.9 #6).
pub fn save_map(map: &MapDocument, path: &Path) -> Result<(), MapError> {
    let bytes = to_bytes(map)?;
    write_atomically(path, &bytes)
}

/// Serialize to bytes.
pub fn to_bytes(map: &MapDocument) -> Result<Vec<u8>, MapError> {
    let disk = MapDisk {
        magic: *MAP_MAGIC,
        version: MAP_VERSION,
        document: map.clone(),
    };
    bincode::serialize(&disk).map_err(MapError::Serialize)
}

/// Atomic write: temp file -> fsync -> rename.
fn write_atomically(path: &Path, bytes: &[u8]) -> Result<(), MapError> {
    let tmp = tmp_path(path);

    // Teardown goes through a single cleanup path: no matter which of write/sync/rename fails, the temp
    // file is not left behind (AGENTS.md 15.9: errors must not be swallowed, but garbage must not be left either).
    let result = (|| -> io::Result<()> {
        let mut file = File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)
    })();

    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.map_err(MapError::Io)
}

/// Temp file path: same directory, with a `.tmp` suffix.
///
/// It must be the same directory: a cross-filesystem `rename` degrades to copy + delete and is no longer atomic.
fn tmp_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".tmp");
    path.with_file_name(name)
}

/// Map error.
#[derive(Debug, thiserror::Error)]
pub enum MapError {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("invalid magic bytes")]
    InvalidMagic,
    /// The file comes from a **newer** engine.
    ///
    /// A separate variant: such a file is not "broken", and it should not be treated as a parse failure --
    /// we simply cannot read it, and we can very likely read half of it (ROADMAP E.7).
    #[error("map version {found} is newer than supported version {supported}")]
    FutureVersion { found: u32, supported: u32 },
    /// The file comes from an **older version we no longer support** (there is no such link in the migration chain).
    #[error("map version {found} is not supported")]
    UnsupportedVersion { found: u32 },
    #[error("version mismatch: found {found}, expected {expected}")]
    VersionMismatch { found: u32, expected: u32 },
    #[error("parse error: {0}")]
    Parse(#[source] bincode::Error),
    #[error("serialize error: {0}")]
    Serialize(#[source] bincode::Error),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::{MapStyle, SyncRule, Tileset};
    use crate::legacy::fixtures;

    fn sample() -> MapDocument {
        MapDocument {
            load_seed: 0,
            area: "Test".into(),
            rooms: vec![crate::format::Room {
                name: "lvl_0".into(),
                bounds: crate::format::RectDef {
                    x: 0.0,
                    y: 0.0,
                    w: 320.0,
                    h: 184.0,
                },
                tiles: Tileset::new("Gameplay", 40, 23),
                bg: Tileset::new("BackgroundTiles", 40, 23),
                entities: vec![],
                triggers: vec![crate::format::TriggerData {
                    kind: "cameraTargetTrigger".into(),
                    x: 40.0,
                    y: 24.0,
                    width: 32.0,
                    height: 24.0,
                    properties: [("lerpStrength".to_string(), "0.5".to_string())]
                        .into_iter()
                        .collect(),
                    nodes: vec![(160.0, 90.0)],
                }],
                script: None,
                bg_decals: vec![],
                fg_decals: vec![],
                bg_scenery: Tileset::default(),
                fg_scenery: Tileset::default(),
                camera_offset_x: 2.0,
                camera_offset_y: -1.0,
                disable_down_transition: true,
            }],
            sync_rules: vec![SyncRule {
                kind: "door".into(),
                mode: crate::format::SyncMode::Flag,
                flag: Some("open".into()),
            }],
            style: MapStyle::default(),
        }
    }

    #[test]
    fn roundtrip() {
        let map = sample();
        let bytes = to_bytes(&map).unwrap();
        let loaded = load_map_bytes(&bytes).unwrap();
        assert_eq!(loaded, map);
    }

    /// E.11: byte-level roundtrip, not just structural equality.
    #[test]
    fn roundtrip_is_byte_exact() {
        let map = sample();
        let bytes = to_bytes(&map).unwrap();
        let loaded = load_map_bytes(&bytes).unwrap();
        assert_eq!(to_bytes(&loaded).unwrap(), bytes);
    }

    #[test]
    fn rejects_bad_magic() {
        let mut bytes = to_bytes(&sample()).unwrap();
        bytes[0] = b'X';
        assert!(matches!(
            load_map_bytes(&bytes),
            Err(MapError::InvalidMagic)
        ));
    }

    #[test]
    fn rejects_truncated_header() {
        assert!(matches!(
            load_map_bytes(b"RELMAP"),
            Err(MapError::InvalidMagic)
        ));
        assert!(matches!(load_map_bytes(b""), Err(MapError::InvalidMagic)));
    }

    /// E.11: a newer file -> `FutureVersion`, not a parse error.
    #[test]
    fn future_version_is_named_not_a_parse_error() {
        let bytes = fixtures::to_bytes_with_version(&sample(), 99);
        match load_map_bytes(&bytes) {
            Err(MapError::FutureVersion { found, supported }) => {
                assert_eq!(found, 99);
                assert_eq!(supported, MAP_VERSION);
            }
            other => panic!("expected FutureVersion, got {other:?}"),
        }
    }

    /// E.11: the v1 fixture is still readable, and no v1 field is missing.
    #[test]
    fn v1_fixture_still_loads_and_migrates() {
        let map = sample();
        let bytes = fixtures::to_v1_bytes(&map);
        let loaded = load_map_bytes(&bytes).expect("v1 must migrate");
        fixtures::assert_v1_fields_survive(&map, &loaded).unwrap();
        // A v1 file predates `darkness_alpha`, so the style equals the default **with**
        // the vanilla lighting default migrated in (references/Celeste.exe.cs.d/Celeste/AreaData.cs:46).
        assert_eq!(
            loaded.style,
            MapStyle {
                darkness_alpha: crate::format::DEFAULT_DARKNESS_ALPHA,
                ..MapStyle::default()
            }
        );
    }

    /// E.11 (golden): after the v2 backdrop migrates to v3, existing fields are byte-identical and
    /// the added room filtering takes "unset", the transition visibility takes the vanilla default.
    #[test]
    fn v2_fixture_still_loads_and_migrates() {
        let mut map = sample();
        let mut bd = crate::format::Backdrop::new("parallax");
        bd.texture = "bgs/00/bg0".into();
        bd.x = -24.0;
        bd.y = -64.0;
        bd.scroll_x = 0.15;
        bd.scroll_y = 0.05;
        bd.loop_x = true;
        bd.loop_y = false;
        bd.color = [140, 140, 140, 140];
        map.style.backgrounds.push(bd);

        let bytes = fixtures::to_v2_bytes(&map);
        let loaded = load_map_bytes(&bytes).expect("v2 must migrate");
        assert_eq!(loaded.area, map.area);
        // Fields appended in v4 have no v2 expressiveness -> neutral.
        let mut expected = map.clone();
        for r in &mut expected.rooms {
            r.camera_offset_x = 0.0;
            r.camera_offset_y = 0.0;
            r.disable_down_transition = false;
            for t in &mut r.triggers {
                t.nodes.clear();
            }
        }
        assert_eq!(loaded.rooms, expected.rooms);
        assert_eq!(loaded.sync_rules, map.sync_rules);
        let got = &loaded.style.backgrounds[0];
        let want = &map.style.backgrounds[0];
        assert_eq!(got.kind, want.kind);
        assert_eq!(got.texture, want.texture);
        assert_eq!(got.atlas, want.atlas);
        assert_eq!((got.x, got.y), (want.x, want.y));
        assert_eq!((got.scroll_x, got.scroll_y), (want.scroll_x, want.scroll_y));
        assert_eq!((got.loop_x, got.loop_y), (want.loop_x, want.loop_y));
        assert_eq!(got.color, want.color);
        // Fields added in v3: a v2 file has no expressiveness -> filtering empty, visibility at the vanilla default
        // (InstantIn = true, InstantOut = false, references/Celeste.exe.cs.d/Celeste/Backdrop.cs:77-84).
        assert!(got.only_in.is_empty());
        assert!(got.exclude_from.is_empty());
        assert!(got.instant_in);
        assert!(!got.instant_out);
    }

    /// E.11 (golden): a v5 file has no `darkness_alpha`, so the migration supplies
    /// vanilla's default `AreaData.DarknessAlpha = 0.05f`
    /// (references/Celeste.exe.cs.d/Celeste/AreaData.cs:46) rather than zero.
    #[test]
    fn v5_fixture_still_loads_and_migrates() {
        let mut map = sample();
        map.style.darkness_alpha = 0.2;
        let bytes = fixtures::to_v5_bytes(&map);
        let loaded = load_map_bytes(&bytes).expect("v5 must migrate");
        assert_eq!(
            loaded.style.darkness_alpha, 0.05,
            "a v5 file predates the field, so it takes the vanilla default"
        );
        // Everything else survives.
        assert_eq!(loaded.area, map.area);
        assert_eq!(loaded.load_seed, map.load_seed);
        assert_eq!(loaded.rooms.len(), map.rooms.len());
    }

    /// A current (v6) file keeps its darkness value across a write/read roundtrip.
    #[test]
    fn darkness_alpha_survives_a_roundtrip() {
        let mut map = sample();
        map.style.darkness_alpha = 0.15;
        let dir = std::env::temp_dir().join(format!("releste-dark-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("dark.map");
        save_map(&map, &path).expect("write");
        let bytes = std::fs::read(&path).expect("read back");
        let _ = std::fs::remove_dir_all(&dir);
        let loaded = load_map_bytes(&bytes).expect("v7 must load");
        assert_eq!(loaded.style.darkness_alpha, 0.15);
    }

    /// E.11 (golden): a v6 file has no `max_dashes`, so the migration supplies
    /// vanilla's default `PlayerInventory.Dashes = 1` rather than 0.
    #[test]
    fn v6_fixture_still_loads_and_migrates() {
        let mut map = sample();
        map.style.max_dashes = 2;
        let bytes = fixtures::to_v6_bytes(&map);
        let loaded = load_map_bytes(&bytes).expect("v6 must migrate");
        assert_eq!(
            loaded.style.max_dashes, 1,
            "a v6 file predates the field, so it takes the vanilla default"
        );
        assert_eq!(loaded.area, map.area);
        assert_eq!(loaded.load_seed, map.load_seed);
        assert_eq!(loaded.rooms.len(), map.rooms.len());
    }

    /// A current (v7) file keeps its dash count across a write/read roundtrip.
    #[test]
    fn max_dashes_survives_a_roundtrip() {
        let mut map = sample();
        map.style.max_dashes = 2;
        let dir = std::env::temp_dir().join(format!("releste-dashes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("dashes.map");
        save_map(&map, &path).expect("write");
        let bytes = std::fs::read(&path).expect("read back");
        let _ = std::fs::remove_dir_all(&dir);
        let loaded = load_map_bytes(&bytes).expect("v7 must load");
        assert_eq!(loaded.style.max_dashes, 2);
    }

    /// E.11 (golden): a v4 file has no `load_seed`, so the migration supplies vanilla's
    /// unseeded value while every other field survives.
    #[test]
    fn v4_fixture_still_loads_and_migrates() {
        let mut map = sample();
        map.load_seed = 12345;
        // The fixture drops the field entirely; everything else is the current schema.
        let bytes = fixtures::to_v4_bytes(&map);
        let loaded = load_map_bytes(&bytes).expect("v4 must migrate");
        assert_eq!(loaded.area, map.area);
        assert_eq!(
            loaded.load_seed, 0,
            "a v4 file predates LoadSeed, so it takes the neutral seed"
        );
        assert_eq!(loaded.rooms.len(), map.rooms.len());
        assert_eq!(loaded.rooms[0].name, map.rooms[0].name);
        assert_eq!(loaded.rooms[0].tiles, map.rooms[0].tiles);
        // `darkness_alpha` arrived in v6, so a v4 file cannot carry it; every other style
        // field must be byte-identical.
        assert_eq!(loaded.style.background_color, map.style.background_color);
        assert_eq!(loaded.style.backgrounds, map.style.backgrounds);
        assert_eq!(loaded.style.foregrounds, map.style.foregrounds);
        assert_eq!(
            loaded.style.darkness_alpha,
            crate::format::DEFAULT_DARKNESS_ALPHA
        );
    }

    /// A current (v5) file keeps its seed across a write/read roundtrip.
    #[test]
    fn load_seed_survives_a_roundtrip() {
        let mut map = sample();
        map.load_seed = -987654;
        let dir = std::env::temp_dir().join(format!("releste-seed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("seed.map");
        save_map(&map, &path).expect("write");
        let bytes = std::fs::read(&path).expect("read back");
        let _ = std::fs::remove_dir_all(&dir);
        let loaded = load_map_bytes(&bytes).expect("v5 must load");
        assert_eq!(loaded.load_seed, -987654);
    }

    /// E.11 (golden): a v3 file has no camera offset, `disableDownTransition` or trigger nodes, so those take the
    /// neutral value while every pre-v3 field survives.
    #[test]
    fn v3_fixture_still_loads_and_migrates() {
        let mut map = sample();
        let mut bd = crate::format::Backdrop::new("parallax");
        bd.texture = "bgs/00/bg0".into();
        bd.fade_in = true;
        bd.fade_x = vec![crate::format::FadeSegment {
            pos_from: -40.0,
            pos_to: 0.0,
            from: 0.0,
            to: 1.0,
        }];
        map.style.backgrounds.push(bd);
        let bytes = fixtures::to_v3_bytes(&map);
        let loaded = load_map_bytes(&bytes).expect("v3 must migrate");
        assert_eq!(loaded.area, map.area);
        let room = &loaded.rooms[0];
        let want = &map.rooms[0];
        // Appended in v4 (`references/Celeste.exe.cs.d/Celeste/LevelData.cs:162-168,203`): neutral when absent.
        assert_eq!((room.camera_offset_x, room.camera_offset_y), (0.0, 0.0));
        assert!(!room.disable_down_transition);
        assert!(room.triggers[0].nodes.is_empty());
        // Everything v3 already had survives unchanged.
        assert_eq!(room.name, want.name);
        assert_eq!(room.bounds, want.bounds);
        assert_eq!(room.tiles, want.tiles);
        assert_eq!(room.triggers[0].kind, want.triggers[0].kind);
        assert_eq!(
            (room.triggers[0].x, room.triggers[0].y),
            (want.triggers[0].x, want.triggers[0].y)
        );
        assert_eq!(room.triggers[0].properties, want.triggers[0].properties);
        // Backdrop fading was appended in v4 too: a v3 file takes "no fading"
        // (`references/Celeste.exe.cs.d/Celeste/Parallax.cs:32-39`, `references/Celeste.exe.cs.d/Celeste/Backdrop.cs:36-44`).
        let got_bd = &loaded.style.backgrounds[0];
        assert!(!got_bd.fade_in);
        assert!(got_bd.fade_x.is_empty());
        assert!(got_bd.fade_y.is_empty());
        // Everything v3 already had survives.
        assert_eq!(got_bd.texture, map.style.backgrounds[0].texture);
        assert_eq!(got_bd.kind, map.style.backgrounds[0].kind);
    }

    /// v0 has no migration chain, so it must be named explicitly rather than treated as a parse failure.
    #[test]
    fn v0_is_unsupported_not_a_parse_error() {
        let bytes = fixtures::to_bytes_with_version(&sample(), 0);
        assert!(matches!(
            load_map_bytes(&bytes),
            Err(MapError::UnsupportedVersion { found: 0 })
        ));
    }

    /// E.8: the same serde serialization must be byte-stable (the point of `BTreeMap`).
    #[test]
    fn serialisation_is_deterministic() {
        let map = sample();
        assert_eq!(to_bytes(&map).unwrap(), to_bytes(&map).unwrap());
    }

    #[test]
    fn save_is_atomic_and_leaves_no_temp_file() {
        let dir = std::env::temp_dir().join("releste-map-atomic");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.map");

        save_map(&sample(), &path).unwrap();
        assert!(path.is_file());
        assert!(
            !tmp_path(&path).exists(),
            "temp file must be renamed away, not left behind"
        );

        // Overwriting an existing file likewise leaves no residue.
        let mut other = sample();
        other.area = "Test2".into();
        save_map(&other, &path).unwrap();
        assert_eq!(load_map(&path).unwrap().area, "Test2");
        assert!(!tmp_path(&path).exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
