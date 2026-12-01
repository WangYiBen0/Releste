//! `ForegroundTiles.xml` -> engine-native [`TilesetsDoc`].
//!
//! XML is the original format and is only parsed at build time (AGENTS.md 4.6); the output is
//! `atlas/tilesets.toml`, read at runtime by `releste_map::TilesetsDoc`.
//!
//! A tileset with `copy="z"` inherits the copied tileset's masks / center / padding
//! (the vanilla `Autotiler` calls `ReadInto` once on the tileset's own set,
//! then once on the copied tileset's set).

use std::collections::BTreeMap;
use std::path::Path;

use releste_map::{MaskEntry, TilesetDef, TilesetsDoc};

use crate::xml::{parse_tilesets, XmlError};

/// Parse XML text -> all tileset definitions (including `copy` inheritance).
pub fn from_xml(xml: &str) -> Result<TilesetsDoc, XmlError> {
    let elements = parse_tilesets(xml)?;

    // Expand in order of appearance first; `copy` needs to look up tilesets defined earlier.
    let mut tilesets: BTreeMap<String, TilesetDef> = BTreeMap::new();
    for element in elements {
        let id = element.id;
        let mut masks: Vec<MaskEntry> = element
            .sets
            .iter()
            .filter(|set| set.mask != "center" && set.mask != "padding")
            .map(|set| MaskEntry {
                mask: parse_mask(&set.mask),
                tiles: parse_tiles(&set.tiles),
                sprites: set.sprites.clone(),
            })
            .collect();
        let mut center = special_tiles(&element.sets, "center");
        let mut padding = special_tiles(&element.sets, "padding");

        // Vanilla reads the child first and then the copied XML into the same lists,
        // so copied variants append even when the child defines its own.
        // references/Celeste.exe.cs.d/Celeste/Autotiler.cs:88-96 `ReadInto(terrainType, tileset, item);`
        // references/Celeste.exe.cs.d/Celeste/Autotiler.cs:125-132 `tiles = data.Center;`
        // references/Celeste.exe.cs.d/Celeste/Autotiler.cs:156-164 `tiles.Textures.Add(item);`
        if let Some(copy_id) = element.copy.as_deref() {
            if let Some(parent) = tilesets.get(copy_id) {
                masks.extend(parent.masks.iter().cloned());
                center.extend(parent.center.iter().copied());
                padding.extend(parent.padding.iter().copied());
            }
        }

        // Ascending wildcard count (most specific matches first), matching vanilla `Masked.Sort`.
        masks.sort_by_key(|m| m.wildcards());

        let ignores = element
            .ignores
            .as_deref()
            .unwrap_or("")
            .split(',')
            .filter_map(|s| s.trim().chars().next())
            .collect();

        tilesets.insert(
            id,
            TilesetDef {
                // XML `path="snow"` is a name relative to `tilesets/`; store it as the
                // full sprite path inside the atlas so the runtime can look it up directly.
                path: element
                    .path
                    .map(|p| format!("tilesets/{p}"))
                    .unwrap_or_else(|| "template".to_string()),
                masks,
                center,
                padding,
                ignores,
            },
        );
    }

    Ok(TilesetsDoc { tilesets })
}

/// Read and convert from an XML file.
pub fn from_file(path: &Path) -> anyhow::Result<TilesetsDoc> {
    let xml = std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("cannot read {}: {e}", path.display()))?;
    // Strip the BOM (Celeste XML files carry EF BB BF).
    let xml = xml.strip_prefix('\u{feff}').unwrap_or(&xml);
    from_xml(xml).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))
}

/// The tiles of a special set such as `center` / `padding`.
fn special_tiles(sets: &[crate::xml::SetElement], name: &str) -> Vec<(u32, u32)> {
    sets.iter()
        .find(|set| set.mask == name)
        .map(|set| parse_tiles(&set.tiles))
        .unwrap_or_default()
}

/// `"x0x-111-x1x"` -> `[2,0,2,1,1,1,2,1,2]`.
///
/// Layout `[TL, T, TR, L, C, R, BL, B, BR]`: `0`=empty `1`=solid `x`=wildcard.
fn parse_mask(mask: &str) -> [u8; 9] {
    let mut out = [0u8; 9];
    let chars: Vec<char> = mask.chars().filter(|c| *c != '-').collect();
    for (i, ch) in chars.iter().enumerate().take(9) {
        out[i] = match ch {
            '0' => 0,
            '1' => 1,
            'x' | 'X' => 2,
            _ => continue,
        };
    }
    out
}

/// `"0,0;1,0;2,0"` -> `[(0,0), (1,0), (2,0)]`.
fn parse_tiles(tiles: &str) -> Vec<(u32, u32)> {
    tiles
        .split(';')
        .filter_map(|pair| {
            let mut parts = pair.trim().splitn(2, ',');
            let col = parts.next()?.trim().parse::<u32>().ok()?;
            let row = parts.next()?.trim().parse::<u32>().ok()?;
            Some((col, row))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_inherits_masks_center_and_padding() {
        let xml = r#"<Data>
  <Tileset id="z" path="template">
    <set mask="x0x-111-x1x" tiles="0,0;1,0" sprites="grass_top_a, dead_top_a"/>
    <set mask="center" tiles="4,0"/>
    <set mask="padding" tiles="5,0"/>
  </Tileset>
  <Tileset id="3" copy="z" path="snow"/>
</Data>"#;
        let doc = from_xml(xml).expect("parses");
        let snow = doc.def('3').expect("snow defined");
        assert_eq!(snow.path, "tilesets/snow");
        assert_eq!(snow.masks.len(), 1, "inherits the template mask");
        assert_eq!(
            snow.masks[0].sprites,
            vec!["grass_top_a".to_string(), "dead_top_a".to_string()]
        );
        assert_eq!(snow.center, vec![(4, 0)]);
        assert_eq!(snow.padding, vec![(5, 0)]);
    }

    #[test]
    fn copy_appends_parent_center_and_padding_after_child_variants() {
        let xml = r#"<Data>
  <Tileset id="z" path="template">
    <set mask="center" tiles="4,0;5,0"/>
    <set mask="padding" tiles="6,0;7,0"/>
  </Tileset>
  <Tileset id="g" copy="z" path="grass">
    <set mask="center" tiles="1,2"/>
    <set mask="padding" tiles="3,4"/>
  </Tileset>
</Data>"#;
        let doc = from_xml(xml).expect("parses");
        let grass = doc.def('g').expect("grass defined");
        assert_eq!(grass.center, vec![(1, 2), (4, 0), (5, 0)]);
        assert_eq!(grass.padding, vec![(3, 4), (6, 0), (7, 0)]);
    }

    #[test]
    fn masks_are_sorted_by_wildcard_count() {
        // More wildcards sort later: x1x-111-x1x (3 wildcards) comes after 111-111-110 (0).
        let xml = r#"<Data>
  <Tileset id="z" path="template">
    <set mask="x1x-111-x1x" tiles="0,0"/>
    <set mask="111-111-110" tiles="4,0"/>
  </Tileset>
</Data>"#;
        let doc = from_xml(xml).expect("parses");
        let def = doc.def('z').expect("defined");
        assert_eq!(def.masks[0].mask, [1, 1, 1, 1, 1, 1, 1, 1, 0]);
        assert_eq!(def.masks[1].mask, [2, 1, 2, 1, 1, 1, 2, 1, 2]);
    }

    #[test]
    fn ignores_are_parsed() {
        let xml = r#"<Data><Tileset id="1" copy="z" path="dirt" ignores="g,*"/></Data>"#;
        let doc = from_xml(xml).expect("parses");
        let dirt = doc.def('1').expect("defined");
        assert_eq!(dirt.ignores, vec!['g', '*']);
    }

    #[test]
    fn real_file_parses_if_present() {
        // golden: pin the real file (in gitignored references/, skipped when missing).
        let path = std::path::Path::new("references/Celeste/Content/Graphics/ForegroundTiles.xml");
        if !path.is_file() {
            eprintln!("skipping: {path:?} is not present");
            return;
        }
        let doc = from_file(path).expect("parses the real file");
        let snow = doc.def('3').expect("tileset 3 (snow) defined");
        assert_eq!(snow.path, "tilesets/snow");
        assert!(!snow.masks.is_empty(), "snow inherits the template masks");
        let dirt = doc.def('1').expect("tileset 1 (dirt) defined");
        assert_eq!(dirt.ignores, vec!['g']);
        let grass = doc.def('h').expect("tileset h (grass) defined");
        assert!(
            grass
                .masks
                .iter()
                .any(|mask| mask.sprites == vec!["grass_top_a".to_string()]),
            "the real OverlapSprites survive conversion"
        );

        // Vanilla ReadInto appends the copied parent after the child's own
        // entries (references/Celeste.exe.cs.d/Celeste/Autotiler.cs:88-96).
        // The real parent z has center/padding (5,0) through (5,14)
        // (references/Celeste/Content/Graphics/ForegroundTiles.xml:105-106).
        let inherited: Vec<_> = (0..15).map(|y| (5, y)).collect();
        for id in ['g', 'G'] {
            let def = doc.def(id).expect("reflection tileset defined");
            let mut expected_center = vec![(5, 12), (5, 13), (5, 14)];
            expected_center.extend(inherited.iter().copied());
            assert_eq!(def.center, expected_center, "tileset {id} center order");
            assert_eq!(def.padding, inherited, "tileset {id} padding order");
        }
        for id in ['i', 'j'] {
            let def = doc.def(id).expect("summit tileset defined");
            let mut expected_center: Vec<_> = (6..15).map(|y| (5, y)).collect();
            expected_center.extend(inherited.iter().copied());
            let mut expected_padding: Vec<_> = (0..6).map(|y| (5, y)).collect();
            expected_padding.extend(inherited.iter().copied());
            assert_eq!(def.center, expected_center, "tileset {id} center order");
            assert_eq!(def.padding, expected_padding, "tileset {id} padding order");
        }

        let lostlevels = doc.def('m').expect("lostlevels tileset defined");
        let mut expected_center = vec![(5, 6); 13];
        expected_center.extend([
            (5, 7),
            (5, 8),
            (5, 9),
            (5, 10),
            (5, 11),
            (5, 13),
            (5, 14),
            (5, 7),
            (5, 8),
            (5, 9),
            (5, 10),
            (5, 11),
            (5, 13),
            (5, 14),
            (5, 12),
        ]);
        expected_center.extend(inherited.iter().copied());
        let mut expected_padding: Vec<_> = (0..6).map(|y| (5, y)).collect();
        expected_padding.extend(inherited);
        assert_eq!(lostlevels.center, expected_center);
        assert_eq!(lostlevels.padding, expected_padding);
    }
}
