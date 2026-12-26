//! BMFont XML `.fnt` conversion.
//!
//! Vanilla Celeste ships its dialog fonts as AngelCode BMFont XML text files under
//! `Dialog/Fonts/*.fnt` (for example `chinese.fnt`, `renogare64.fnt`, `renogare192.fnt`).
//! This module parses that machine-generated XML with a small in-crate scanner, validates the
//! required fields, and produces the engine-native TOML schema.
//!
//! The source format is only parsed here (AGENTS.md 4.6). Runtime crates load `.font` TOML and
//! PNG pages, never `.fnt`.
//!
//! # Engine format
//!
//! ```toml
//! face = "Noto Sans CJK SC Medium"
//! size = 64
//! line_height = 64
//! base = 51
//! scale_w = 2048
//! scale_h = 1500
//! pages = ["chinese_0.png"]
//!
//! [[glyphs]]
//! id = 32
//! page = 0
//! x = 0
//! y = 0
//! w = 0
//! h = 0
//! xoffset = 0
//! yoffset = 0
//! advance = 11
//!
//! [[kernings]]
//! first = 65
//! second = 66
//! amount = -1
//! ```
//!
//! `pages` lists page file names relative to the fonts directory, in page id order. Glyphs are
//! sorted by id and kernings by `(first, second)` so the output is deterministic. Empty kernings
//! are omitted. Page PNGs are written next to the `.font` file by the pipeline.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::PipelineError;

/// BMFont parse/serialize format name used in [`PipelineError::Parse`].
const FONT_FORMAT: &str = "fnt";

/// One BMFont texture page declared by `<page id=".." file=".."/>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageRef {
    /// Page id (`0`-based; glyphs reference it through their `page` field).
    pub id: u32,
    /// Page image file name relative to the fonts directory (e.g. `chinese_0.png`).
    pub file: String,
}

/// One BMFont glyph declared by `<char .../>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Glyph {
    /// Unicode code point (decimal, so non-ASCII ids are code points larger than 127).
    pub id: u32,
    /// Page id this glyph is drawn from.
    pub page: u32,
    /// Source x coordinate in the page image.
    pub x: u32,
    /// Source y coordinate in the page image.
    pub y: u32,
    /// Glyph rectangle width.
    pub w: u32,
    /// Glyph rectangle height.
    pub h: u32,
    /// Horizontal draw offset.
    pub xoffset: i32,
    /// Vertical draw offset.
    pub yoffset: i32,
    /// Horizontal advance.
    pub advance: i32,
}

/// Parsed BMFont XML document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BmFont {
    /// `<info face="..">`.
    pub face: String,
    /// `<info size="..">`.
    pub size: u32,
    /// `<common lineHeight="..">` in vanilla font units.
    pub line_height: i32,
    /// `<common base="..">` in vanilla font units.
    pub base: i32,
    /// `<common scaleW="..">`.
    pub scale_w: u32,
    /// `<common scaleH="..">`.
    pub scale_h: u32,
    /// Declared texture pages, in document order.
    pub pages: Vec<PageRef>,
    /// Declared glyphs, in document order.
    pub glyphs: Vec<Glyph>,
    /// Kerning pairs as `(first, second, amount)`, in document order.
    pub kernings: Vec<(u32, u32, i32)>,
}

/// Engine-native `.font` TOML schema.
///
/// Field names and order are the runtime contract; keep them exactly as the doc example above.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FontFile {
    /// Font face name.
    pub face: String,
    /// Font size in vanilla units.
    pub size: u32,
    /// Line height in vanilla units.
    pub line_height: i32,
    /// Baseline offset in vanilla units.
    pub base: i32,
    /// Page image width for embedded pages.
    pub scale_w: u32,
    /// Page image height for embedded pages.
    pub scale_h: u32,
    /// Page PNG file names relative to the fonts directory, in page id order.
    pub pages: Vec<String>,
    /// Glyphs sorted by id ascending.
    #[serde(default)]
    pub glyphs: Vec<Glyph>,
    /// Kerning pairs sorted by `(first, second)`; omitted from TOML when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kernings: Vec<FontKerning>,
}

/// One engine-native kerning entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FontKerning {
    /// First code point.
    pub first: u32,
    /// Second code point.
    pub second: u32,
    /// Kerning adjustment.
    pub amount: i32,
}

impl From<&BmFont> for FontFile {
    fn from(font: &BmFont) -> Self {
        let mut pages = font.pages.iter().collect::<Vec<_>>();
        pages.sort_by_key(|page| page.id);

        let mut glyphs = font.glyphs.clone();
        glyphs.sort_by_key(|glyph| glyph.id);

        let mut kernings = font
            .kernings
            .iter()
            .map(|&(first, second, amount)| FontKerning {
                first,
                second,
                amount,
            })
            .collect::<Vec<_>>();
        kernings.sort_by_key(|k| (k.first, k.second));

        Self {
            face: font.face.clone(),
            size: font.size,
            line_height: font.line_height,
            base: font.base,
            scale_w: font.scale_w,
            scale_h: font.scale_h,
            pages: pages.into_iter().map(|page| page.file.clone()).collect(),
            glyphs,
            kernings,
        }
    }
}

impl BmFont {
    /// Read and parse one `.fnt` file.
    pub fn from_file(path: &Path) -> Result<Self, PipelineError> {
        let text =
            std::fs::read_to_string(path).map_err(|e| PipelineError::io(path.display(), e))?;
        Self::parse(&text, &path.display().to_string())
    }

    /// Parse BMFont XML text. `origin` is only used in parse error messages.
    ///
    /// A leading UTF-8 BOM is removed before scanning. Missing or malformed required attributes
    /// return [`PipelineError::Parse`].
    pub fn parse(text: &str, origin: &str) -> Result<Self, PipelineError> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut scanner = Scanner::new(text, origin);

        let mut face: Option<String> = None;
        let mut size: Option<u32> = None;
        let mut line_height: Option<i32> = None;
        let mut base: Option<i32> = None;
        let mut scale_w: Option<u32> = None;
        let mut scale_h: Option<u32> = None;
        let mut pages: Vec<PageRef> = Vec::new();
        let mut glyphs: Vec<Glyph> = Vec::new();
        let mut kernings: Vec<(u32, u32, i32)> = Vec::new();

        while let Some(tag) = scanner.next_tag()? {
            match tag.name {
                "info" => {
                    face = Some(required_str(origin, &tag, "face")?.to_string());
                    size = Some(required_u32(origin, &tag, "size")?);
                }
                "common" => {
                    line_height = Some(required_i32(origin, &tag, "lineHeight")?);
                    base = Some(required_i32(origin, &tag, "base")?);
                    scale_w = Some(required_u32(origin, &tag, "scaleW")?);
                    scale_h = Some(required_u32(origin, &tag, "scaleH")?);
                }
                "page" => {
                    let id = required_u32(origin, &tag, "id")?;
                    let file = required_str(origin, &tag, "file")?.to_string();
                    validate_page_file(origin, &file)?;
                    pages.push(PageRef { id, file });
                }
                "char" => {
                    glyphs.push(Glyph {
                        id: required_u32(origin, &tag, "id")?,
                        page: required_u32(origin, &tag, "page")?,
                        x: required_u32(origin, &tag, "x")?,
                        y: required_u32(origin, &tag, "y")?,
                        w: required_u32(origin, &tag, "width")?,
                        h: required_u32(origin, &tag, "height")?,
                        xoffset: required_i32(origin, &tag, "xoffset")?,
                        yoffset: required_i32(origin, &tag, "yoffset")?,
                        advance: required_i32(origin, &tag, "xadvance")?,
                    });
                }
                "kerning" => {
                    kernings.push((
                        required_u32(origin, &tag, "first")?,
                        required_u32(origin, &tag, "second")?,
                        required_i32(origin, &tag, "amount")?,
                    ));
                }
                _ => {}
            }
        }

        let face = face.ok_or_else(|| missing_element(origin, "info"))?;
        let size = size.ok_or_else(|| missing_element(origin, "info"))?;
        let line_height = line_height.ok_or_else(|| missing_element(origin, "common"))?;
        let base = base.ok_or_else(|| missing_element(origin, "common"))?;
        let scale_w = scale_w.ok_or_else(|| missing_element(origin, "common"))?;
        let scale_h = scale_h.ok_or_else(|| missing_element(origin, "common"))?;

        if pages.is_empty() {
            return Err(PipelineError::parse(
                FONT_FORMAT,
                origin,
                "missing <page id=.. file=..> element",
            ));
        }
        for glyph in &glyphs {
            if !pages.iter().any(|page| page.id == glyph.page) {
                return Err(PipelineError::parse(
                    FONT_FORMAT,
                    origin,
                    format!(
                        "<char> id={} references unknown page id {}",
                        glyph.id, glyph.page
                    ),
                ));
            }
        }

        Ok(Self {
            face,
            size,
            line_height,
            base,
            scale_w,
            scale_h,
            pages,
            glyphs,
            kernings,
        })
    }

    /// Serialize to the engine-native TOML schema.
    pub fn to_toml(&self) -> Result<String, PipelineError> {
        let file = FontFile::from(self);
        toml::to_string_pretty(&file)
            .map_err(|e| PipelineError::Serialize(format!("font toml: {e}")))
    }
}

/// Crop a sprite rectangle out of a decoded RGBA source into a transparent page-sized image.
///
/// The sprite rectangle `(x, y, w, h)` is copied to `(0, 0)`; the remaining canvas is
/// transparent (all zero). Bytes are copied verbatim, so premultiplied alpha is preserved.
/// Out-of-range source rectangles are clipped instead of panicking; a missing or undersized
/// source buffer leaves the corresponding destination pixels transparent.
pub fn crop_page(
    page_w: u32,
    page_h: u32,
    src_w: u32,
    src_h: u32,
    rgba: &[u8],
    rect: (u32, u32, u32, u32),
) -> Vec<u8> {
    let page_w = page_w as usize;
    let page_h = page_h as usize;
    let mut out = vec![0u8; page_w * page_h * 4];
    if page_w == 0 || page_h == 0 || src_w == 0 || src_h == 0 {
        return out;
    }

    let (rect_x, rect_y, rect_w, rect_h) = rect;
    let src_w = src_w as usize;
    let src_h = src_h as usize;
    let src_stride = src_w * 4;
    let dst_stride = page_w * 4;
    let copy_w = (rect_w as usize)
        .min(page_w)
        .min(src_w.saturating_sub(rect_x as usize));
    let copy_h = (rect_h as usize)
        .min(page_h)
        .min(src_h.saturating_sub(rect_y as usize));

    for row in 0..copy_h {
        let src_row = (rect_y as usize + row) * src_stride;
        let dst_row = row * dst_stride;
        for col in 0..copy_w {
            let src = src_row + (rect_x as usize + col) * 4;
            let Some(src) = rgba.get(src..src + 4) else {
                break;
            };
            let dst = dst_row + col * 4;
            out[dst..dst + 4].copy_from_slice(src);
        }
    }
    out
}

/// Validate a `<page file="..">` name: it must stay a direct file name in the fonts directory.
fn validate_page_file(origin: &str, file: &str) -> Result<(), PipelineError> {
    if file.is_empty() || file.contains('/') || file.contains('\\') || file == "." || file == ".." {
        return Err(PipelineError::parse(
            FONT_FORMAT,
            origin,
            format!("<page> file must be a plain file name, got `{file}`"),
        ));
    }
    Ok(())
}

fn missing_element(origin: &str, element: &str) -> PipelineError {
    PipelineError::parse(
        FONT_FORMAT,
        origin,
        format!("missing <{element}> attributes"),
    )
}

/// One opening XML tag: name plus quoted attributes.
struct Tag<'a> {
    name: &'a str,
    attrs: Vec<(&'a str, &'a str)>,
}

impl<'a> Tag<'a> {
    fn attr(&self, name: &str) -> Option<&'a str> {
        self.attrs
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| *value)
    }
}

/// Minimal flat-XML tag scanner for BMFont files.
struct Scanner<'a> {
    text: &'a str,
    pos: usize,
    origin: &'a str,
}

impl<'a> Scanner<'a> {
    fn new(text: &'a str, origin: &'a str) -> Self {
        Self {
            text,
            pos: 0,
            origin,
        }
    }

    fn next_tag(&mut self) -> Result<Option<Tag<'a>>, PipelineError> {
        loop {
            let rest = &self.text[self.pos..];
            let Some(rel) = rest.find('<') else {
                self.pos = self.text.len();
                return Ok(None);
            };
            let start = self.pos + rel;
            let tail = &self.text[start..];
            if tail.starts_with("<!--") {
                let Some(end) = tail.find("-->") else {
                    return Err(PipelineError::parse(
                        FONT_FORMAT,
                        self.origin,
                        format!("unterminated comment at byte {start}"),
                    ));
                };
                self.pos = start + end + 3;
                continue;
            }
            if tail.starts_with("<?") {
                let Some(end) = tail.find("?>") else {
                    return Err(PipelineError::parse(
                        FONT_FORMAT,
                        self.origin,
                        format!("unterminated processing instruction at byte {start}"),
                    ));
                };
                self.pos = start + end + 2;
                continue;
            }
            let Some(end) = find_tag_end(tail) else {
                return Err(PipelineError::parse(
                    FONT_FORMAT,
                    self.origin,
                    format!("unterminated tag at byte {start}"),
                ));
            };
            let inner = &tail[1..end];
            self.pos = start + end + 1;

            let trimmed = inner.trim();
            if trimmed.is_empty()
                || trimmed.starts_with('/')
                || trimmed.starts_with('!')
                || trimmed.starts_with('?')
            {
                continue;
            }
            let self_closing = trimmed.ends_with('/');
            let body = if self_closing {
                trimmed[..trimmed.len() - 1].trim_end()
            } else {
                trimmed
            };
            let name_end = body.find(|c: char| c.is_whitespace()).unwrap_or(body.len());
            let name = &body[..name_end];
            if name.is_empty() {
                continue;
            }
            let attrs = parse_attrs(&body[name_end..], name, self.origin)?;
            return Ok(Some(Tag { name, attrs }));
        }
    }
}

/// Find the closing `>` of a tag, ignoring `>` inside quoted attribute values.
fn find_tag_end(tail: &str) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (index, &byte) in tail.as_bytes().iter().enumerate() {
        match quote {
            Some(active) if byte == active => quote = None,
            Some(_) => {}
            None if byte == b'"' || byte == b'\'' => quote = Some(byte),
            None if byte == b'>' => return Some(index),
            None => {}
        }
    }
    None
}

/// Parse every `name="value"` pair in an attribute list; every value must be quoted.
fn parse_attrs<'a>(
    mut rest: &'a str,
    tag: &str,
    origin: &str,
) -> Result<Vec<(&'a str, &'a str)>, PipelineError> {
    let mut attrs = Vec::new();
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        let Some(eq) = rest.find('=') else {
            return Err(PipelineError::parse(
                FONT_FORMAT,
                origin,
                format!("<{tag}> has an attribute without a value: `{rest}`"),
            ));
        };
        let name = rest[..eq].trim();
        if name.is_empty()
            || name
                .chars()
                .any(|c| c.is_whitespace() || c == '"' || c == '\'' || c == '<' || c == '>')
        {
            return Err(PipelineError::parse(
                FONT_FORMAT,
                origin,
                format!("<{tag}> has a malformed attribute name: `{name}`"),
            ));
        }
        let after = rest[eq + 1..].trim_start();
        let Some(quote) = after.as_bytes().first().copied() else {
            return Err(PipelineError::parse(
                FONT_FORMAT,
                origin,
                format!("<{tag}> attribute `{name}` has no value"),
            ));
        };
        if quote != b'"' && quote != b'\'' {
            return Err(PipelineError::parse(
                FONT_FORMAT,
                origin,
                format!("<{tag}> attribute `{name}` is not quoted"),
            ));
        }
        let Some(end) = after[1..].find(quote as char) else {
            return Err(PipelineError::parse(
                FONT_FORMAT,
                origin,
                format!("<{tag}> attribute `{name}` has an unterminated value"),
            ));
        };
        attrs.push((name, &after[1..1 + end]));
        rest = &after[1 + end + 1..];
    }
    Ok(attrs)
}

fn required_str<'a>(origin: &str, tag: &Tag<'a>, name: &str) -> Result<&'a str, PipelineError> {
    tag.attr(name).ok_or_else(|| {
        PipelineError::parse(
            FONT_FORMAT,
            origin,
            format!("<{}> is missing attribute `{name}`", tag.name),
        )
    })
}

fn required_u32(origin: &str, tag: &Tag<'_>, name: &str) -> Result<u32, PipelineError> {
    let raw = required_str(origin, tag, name)?;
    raw.trim().parse::<u32>().map_err(|_| {
        PipelineError::parse(
            FONT_FORMAT,
            origin,
            format!(
                "<{}> attribute `{name}` is not an unsigned integer: `{raw}`",
                tag.name
            ),
        )
    })
}

fn required_i32(origin: &str, tag: &Tag<'_>, name: &str) -> Result<i32, PipelineError> {
    let raw = required_str(origin, tag, name)?;
    raw.trim().parse::<i32>().map_err(|_| {
        PipelineError::parse(
            FONT_FORMAT,
            origin,
            format!(
                "<{}> attribute `{name}` is not a signed integer: `{raw}`",
                tag.name
            ),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::PipelineError;
    use crate::pipeline::{Pipeline, PipelineConfig};

    const SAMPLE: &str = r#"<?xml version="1.0"?>
<font>
  <info face="Noto Sans CJK SC Medium" size="64" bold="0" italic="0" unicode="1" />
  <common lineHeight="64" base="51" scaleW="2048" scaleH="1500" pages="1" />
  <pages>
    <page id="0" file="chinese_0.png" />
  </pages>
  <chars count="2">
    <char id="32" x="0" y="0" width="0" height="0" xoffset="0" yoffset="0" xadvance="9" page="0" chnl="15" />
    <char id="25968" x="10" y="20" width="30" height="40" xoffset="-1" yoffset="2" xadvance="41" page="0" chnl="15" />
  </chars>
  <kernings count="2">
    <kerning first="65" second="66" amount="-1" />
    <kerning first="65" second="65" amount="-2" />
  </kernings>
</font>"#;

    const TINY_FNT: &str = r#"<font>
  <info face="Renogare" size="64" />
  <common lineHeight="64" base="48" scaleW="4" scaleH="2" pages="1" />
  <pages>
    <page id="0" file="renogare64_0.png" />
  </pages>
  <chars count="1">
    <char id="32" x="0" y="0" width="1" height="1" xoffset="0" yoffset="0" xadvance="1" page="0" chnl="15" />
  </chars>
</font>"#;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("releste-fonts-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Build a tiny `.meta` with one texture group `Gui0` and one sprite.
    fn build_gui_meta(sprite: &str, x: i16, y: i16, w: i16, h: i16) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&5i32.to_le_bytes());
        let images = "src";
        out.push(images.len() as u8);
        out.extend_from_slice(images.as_bytes());
        out.extend_from_slice(&0i32.to_le_bytes());
        out.extend_from_slice(&1i16.to_le_bytes());
        let tex = "Gui0";
        out.push(tex.len() as u8);
        out.extend_from_slice(tex.as_bytes());
        out.extend_from_slice(&1i16.to_le_bytes());
        out.push(sprite.len() as u8);
        out.extend_from_slice(sprite.as_bytes());
        for value in [x, y, w, h, 0, 0, w, h] {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out
    }

    /// Build an opaque `.data` stream of `width x height` pixels.
    fn build_gui_data(width: i32, height: i32, r: u8, g: u8, b: u8) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&width.to_le_bytes());
        out.extend_from_slice(&height.to_le_bytes());
        out.push(0);
        out.push((width * height) as u8);
        out.extend_from_slice(&[b, g, r]);
        out
    }

    #[test]
    fn parses_bmfont_xml_with_non_ascii_id_and_kernings() {
        let with_bom = format!("\u{feff}{SAMPLE}");
        let font = BmFont::parse(&with_bom, "inline.fnt").expect("parses");
        assert_eq!(font.face, "Noto Sans CJK SC Medium");
        assert_eq!(font.size, 64);
        assert_eq!(font.line_height, 64);
        assert_eq!(font.base, 51);
        assert_eq!(font.scale_w, 2048);
        assert_eq!(font.scale_h, 1500);
        assert_eq!(
            font.pages,
            vec![PageRef {
                id: 0,
                file: "chinese_0.png".into(),
            }]
        );
        assert_eq!(font.glyphs.len(), 2);
        assert_eq!(font.glyphs[0].id, 32);
        assert_eq!(font.glyphs[0].advance, 9);
        assert_eq!(font.glyphs[1].id, 25968);
        assert_eq!(font.glyphs[1].page, 0);
        assert_eq!(font.glyphs[1].x, 10);
        assert_eq!(font.glyphs[1].y, 20);
        assert_eq!(font.glyphs[1].w, 30);
        assert_eq!(font.glyphs[1].h, 40);
        assert_eq!(font.glyphs[1].xoffset, -1);
        assert_eq!(font.glyphs[1].yoffset, 2);
        assert_eq!(font.glyphs[1].advance, 41);
        assert_eq!(font.kernings, vec![(65, 66, -1), (65, 65, -2)]);
    }

    #[test]
    fn malformed_or_missing_fields_are_parse_errors() {
        let missing_attr = SAMPLE.replace(" face=\"Noto Sans CJK SC Medium\"", "");
        let err = BmFont::parse(&missing_attr, "bad.fnt").unwrap_err();
        assert!(
            matches!(err, PipelineError::Parse { format: "fnt", .. }),
            "unexpected error: {err:?}"
        );

        let bad_number = SAMPLE.replace("size=\"64\"", "size=\"64x\"");
        assert!(matches!(
            BmFont::parse(&bad_number, "bad.fnt"),
            Err(PipelineError::Parse { .. })
        ));

        let unquoted = SAMPLE.replace("size=\"64\"", "size=64");
        assert!(matches!(
            BmFont::parse(&unquoted, "bad.fnt"),
            Err(PipelineError::Parse { .. })
        ));

        assert!(matches!(
            BmFont::parse("<font><info face=\"x\"", "bad.fnt"),
            Err(PipelineError::Parse { .. })
        ));
    }

    #[test]
    fn toml_output_round_trips_and_sorting_is_deterministic() {
        let mut font = BmFont::parse(SAMPLE, "inline.fnt").unwrap();
        font.glyphs.reverse();
        font.kernings.reverse();
        let text = font.to_toml().unwrap();

        assert!(
            text.contains("face = \"Noto Sans CJK SC Medium\""),
            "{text}"
        );
        assert!(text.contains("line_height = 64"), "{text}");
        assert!(text.contains("scale_w = 2048"), "{text}");
        assert!(text.contains("pages = [\"chinese_0.png\"]"), "{text}");
        assert!(text.contains("[[glyphs]]"), "{text}");
        assert!(text.contains("xoffset = -1"), "{text}");
        assert!(text.contains("[[kernings]]"), "{text}");

        let round_trip: FontFile = toml::from_str(&text).unwrap();
        assert_eq!(round_trip.face, "Noto Sans CJK SC Medium");
        assert_eq!(round_trip.size, 64);
        assert_eq!(round_trip.line_height, 64);
        assert_eq!(round_trip.base, 51);
        assert_eq!(round_trip.scale_w, 2048);
        assert_eq!(round_trip.scale_h, 1500);
        assert_eq!(round_trip.pages, vec!["chinese_0.png"]);
        let glyph_ids: Vec<u32> = round_trip.glyphs.iter().map(|glyph| glyph.id).collect();
        assert_eq!(glyph_ids, vec![32, 25968]);
        assert_eq!(round_trip.glyphs[1].w, 30);
        assert_eq!(round_trip.glyphs[1].h, 40);
        assert_eq!(round_trip.glyphs[1].advance, 41);
        assert_eq!(
            round_trip
                .kernings
                .iter()
                .map(|k| (k.first, k.second, k.amount))
                .collect::<Vec<_>>(),
            vec![(65, 65, -2), (65, 66, -1)]
        );

        // Glyph order in the serialized text is sorted by id.
        let first = text.find("id = 32").unwrap();
        let second = text.find("id = 25968").unwrap();
        assert!(first < second, "{text}");
    }

    #[test]
    fn empty_kernings_are_omitted_from_toml() {
        let mut font = BmFont::parse(SAMPLE, "inline.fnt").unwrap();
        font.kernings.clear();
        let text = font.to_toml().unwrap();
        assert!(!text.contains("[[kernings]]"), "{text}");
        let round_trip: FontFile = toml::from_str(&text).unwrap();
        assert!(round_trip.kernings.is_empty());
    }

    #[test]
    fn crop_page_copies_rect_and_pads_with_transparent() {
        // Source 3x2 with a distinct pixel per cell: (x, y) -> (x, y, 7, 255).
        let mut rgba = Vec::new();
        for y in 0..2u8 {
            for x in 0..3u8 {
                rgba.extend_from_slice(&[x, y, 7, 255]);
            }
        }
        let out = crop_page(4, 3, 3, 2, &rgba, (1, 0, 2, 2));
        assert_eq!(out.len(), 4 * 3 * 4);
        let pixel = |x: usize, y: usize| -> [u8; 4] {
            let at = (y * 4 + x) * 4;
            [out[at], out[at + 1], out[at + 2], out[at + 3]]
        };
        assert_eq!(pixel(0, 0), [1, 0, 7, 255]);
        assert_eq!(pixel(1, 0), [2, 0, 7, 255]);
        assert_eq!(pixel(0, 1), [1, 1, 7, 255]);
        assert_eq!(pixel(1, 1), [2, 1, 7, 255]);
        // Transparent padding on the right and bottom.
        assert_eq!(pixel(2, 0), [0, 0, 0, 0]);
        assert_eq!(pixel(0, 2), [0, 0, 0, 0]);

        // A rectangle spilling past the source is clipped, not panicked.
        let clipped = crop_page(4, 3, 3, 2, &rgba, (2, 1, 3, 3));
        assert_eq!(clipped.len(), 4 * 3 * 4);
        assert_eq!(&clipped[0..4], &[2, 1, 7, 255]);
        assert_eq!(&clipped[4..8], &[0, 0, 0, 0]);
    }

    #[test]
    fn end_to_end_fonts_conversion() {
        let dir = temp_dir("e2e");
        let source = dir.join("source");
        let output = dir.join("output");
        let fonts_src = source.join("Dialog/Fonts");
        std::fs::create_dir_all(&fonts_src).unwrap();
        std::fs::write(fonts_src.join("chinese.fnt"), SAMPLE).unwrap();
        std::fs::write(fonts_src.join("renogare64.fnt"), TINY_FNT).unwrap();

        // A tiny real PNG page for the direct-copy path.
        let page = image::RgbaImage::from_pixel(2, 2, image::Rgba([1, 2, 3, 255]));
        page.save(fonts_src.join("chinese_0.png")).unwrap();
        let page_bytes = std::fs::read(fonts_src.join("chinese_0.png")).unwrap();

        // The embedded Gui page: 4x4 source, sprite rect (1, 1, 3, 1), output page 4x2.
        let atlases = source.join("Graphics/Atlases");
        std::fs::create_dir_all(&atlases).unwrap();
        std::fs::write(
            atlases.join("Gui.meta"),
            build_gui_meta("renogare64_0", 1, 1, 3, 1),
        )
        .unwrap();
        std::fs::write(atlases.join("Gui0.data"), build_gui_data(4, 4, 10, 20, 30)).unwrap();

        let mut pipeline = Pipeline::new(PipelineConfig {
            source,
            output: output.clone(),
            only: vec!["fonts".into()],
            namespace: "Gameplay".into(),
            flat: false,
        });
        let report = pipeline.run().unwrap();
        assert_eq!(report.fonts, 2);
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);

        let out_dir = output.join("resources/Gameplay/fonts");
        assert!(out_dir.join("chinese.font").is_file());
        assert!(out_dir.join("chinese_0.png").is_file());
        assert!(out_dir.join("renogare64.font").is_file());
        assert!(out_dir.join("renogare64_0.png").is_file());

        // Direct page copy is byte-identical.
        assert_eq!(
            std::fs::read(out_dir.join("chinese_0.png")).unwrap(),
            page_bytes
        );

        // Embedded page is cropped to (0, 0) with transparent padding.
        let cropped = image::open(out_dir.join("renogare64_0.png"))
            .unwrap()
            .to_rgba8();
        assert_eq!(cropped.dimensions(), (4, 2));
        assert_eq!(cropped.get_pixel(0, 0).0, [10, 20, 30, 255]);
        assert_eq!(cropped.get_pixel(2, 0).0, [10, 20, 30, 255]);
        assert_eq!(cropped.get_pixel(3, 0).0, [0, 0, 0, 0]);
        assert_eq!(cropped.get_pixel(0, 1).0, [0, 0, 0, 0]);

        let text = std::fs::read_to_string(out_dir.join("chinese.font")).unwrap();
        let parsed: FontFile = toml::from_str(&text).unwrap();
        assert_eq!(parsed.pages, vec!["chinese_0.png"]);
        assert_eq!(parsed.glyphs.len(), 2);
        assert_eq!(parsed.glyphs[1].id, 25968);
        assert!(text.contains("[[kernings]]"), "{text}");

        let tiny = std::fs::read_to_string(out_dir.join("renogare64.font")).unwrap();
        let tiny_parsed: FontFile = toml::from_str(&tiny).unwrap();
        assert_eq!(tiny_parsed.face, "Renogare");
        assert_eq!(tiny_parsed.scale_w, 4);
        assert_eq!(tiny_parsed.scale_h, 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_page_warns_and_skips_the_font() {
        let dir = temp_dir("missing");
        let source = dir.join("source");
        let output = dir.join("output");
        let fonts_src = source.join("Dialog/Fonts");
        std::fs::create_dir_all(&fonts_src).unwrap();
        std::fs::write(fonts_src.join("chinese.fnt"), SAMPLE).unwrap();

        let mut pipeline = Pipeline::new(PipelineConfig {
            source,
            output: output.clone(),
            only: vec!["fonts".into()],
            namespace: "Gameplay".into(),
            flat: false,
        });
        let report = pipeline.run().unwrap();
        assert_eq!(report.fonts, 0);
        assert!(report.warnings.iter().any(|w| w.contains("skipping font")));
        assert!(
            !output
                .join("resources/Gameplay/fonts/chinese.font")
                .exists()
        );
        assert!(
            !output
                .join("resources/Gameplay/fonts/chinese_0.png")
                .exists()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
