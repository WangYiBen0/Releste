//! `AnimatedTiles.xml` -> engine-native animated overlay definitions.
//!
//! Vanilla loads each sprite's path, delay, offset and origin into `AnimatedTilesBank`
//! (`references/Celeste.exe.cs.d/Celeste/GFX.cs:141-147` and
//! `references/Celeste.exe.cs.d/Celeste/AnimatedTilesBank.cs:9-40`). Conversion retains
//! the atlas path prefix for runtime foreground-tile overlay selection.

use std::path::Path;

use releste_map::{AnimatedTileDef, AnimatedTilesDoc};

use crate::xml::{attribute, XmlError};

/// Parse XML text into animated tile overlay definitions.
pub fn from_xml(xml: &str) -> Result<AnimatedTilesDoc, XmlError> {
    let mut animations = Vec::new();
    let mut rest = xml;
    let mut consumed = 0usize;
    while let Some(relative_start) = rest.find("<sprite") {
        let start = consumed + relative_start;
        let tail = &rest[relative_start..];
        let open_end = tail.find('>').ok_or(XmlError::Unterminated(start))?;
        let attributes = &tail["<sprite".len()..open_end];
        let required = |name: &str| {
            attribute(attributes, name)
                .map(str::to_string)
                .ok_or(XmlError::MalformedAttribute(start))
        };
        let number = |name: &str| {
            attribute(attributes, name).map_or(Ok(0.0), |value| {
                value
                    .parse::<f32>()
                    .map_err(|_| XmlError::MalformedAttribute(start))
            })
        };
        animations.push(AnimatedTileDef {
            name: required("name")?,
            path: required("path")?,
            delay: number("delay")?,
            offset_x: number("posX")?,
            offset_y: number("posY")?,
            origin_x: number("origX")?,
            origin_y: number("origY")?,
        });
        let next = open_end + 1;
        consumed += next;
        rest = &tail[next..];
    }
    Ok(AnimatedTilesDoc { animations })
}

/// Read and convert an animated tile XML file.
pub fn from_file(path: &Path) -> anyhow::Result<AnimatedTilesDoc> {
    let xml = std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("cannot read {}: {e}", path.display()))?;
    let xml = xml.strip_prefix('\u{feff}').unwrap_or(&xml);
    from_xml(xml).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_names_paths_timing_offsets_and_origins() {
        let doc = from_xml(
            r#"<Data>
  <sprite name="grass_top_a" path="animatedTiles/grass/top_a" delay="0.2" posX="0" posY="-8" origX="4" origY="4"/>
  <sprite name="dead_top_a" path="animatedTiles/dead/top_a" delay="0.25" posX="1" posY="-7" origX="3" origY="5"/>
</Data>"#,
        )
        .expect("parses");
        assert_eq!(doc.animations.len(), 2);
        let grass = doc.def("grass_top_a").expect("grass animation");
        assert_eq!(grass.path, "animatedTiles/grass/top_a");
        assert_eq!(grass.delay, 0.2);
        assert_eq!((grass.offset_x, grass.offset_y), (0.0, -8.0));
        assert_eq!((grass.origin_x, grass.origin_y), (4.0, 4.0));
        assert_eq!(
            doc.def("dead_top_a").expect("dead animation").path,
            "animatedTiles/dead/top_a"
        );
    }

    #[test]
    fn real_file_retains_both_grass_overlays() {
        let path = Path::new("references/Celeste/Content/Graphics/AnimatedTiles.xml");
        if !path.is_file() {
            eprintln!("skipping: {path:?} is not present");
            return;
        }
        let doc = from_file(path).expect("parses the real file");
        for name in ["grass_top_a", "dead_top_a"] {
            let animation = doc.def(name).expect("real animation");
            assert_eq!(animation.delay, 0.2);
            assert_eq!((animation.offset_x, animation.offset_y), (0.0, -8.0));
            assert_eq!((animation.origin_x, animation.origin_y), (4.0, 4.0));
        }
    }
}
