//! Runtime glyph atlas for the engine-native `.font` format.
//!
//! Vanilla groups BMFont `.fnt` files by their `<info face>` attribute and
//! registers every size of a face in one `PixelFont`
//! (`references/Celeste.exe.cs.d/Celeste/Fonts.cs:14-25,59-86`;
//! `references/Celeste.exe.cs.d/Monocle/PixelFont.cs:22-83`). The active face and
//! base size come from the language header (`FONT=Renogare,64`,
//! `references/Celeste/Content/Dialog/english.txt:26`;
//! `references/Celeste.exe.cs.d/Celeste/Language.cs:170-177`;
//! `references/Celeste.exe.cs.d/Celeste/ActiveFont.cs:8-14`).
//!
//! At runtime this module loads only converted engine assets from
//! `resources/<namespace>/fonts/*.font` + page PNGs (AGENTS.md 4.6; schema written by
//! `tools/content-pipeline/src/font.rs`). All coordinates accepted by the public draw
//! methods are vanilla 1920x1080 HUD pixels, matching
//! `TextMenu` (`references/Celeste.exe.cs.d/Celeste/TextMenu.cs:741`) and
//! `HudRenderer` (`references/Celeste.exe.cs.d/Celeste/HudRenderer.cs:17`);
//! `HUD_SCALE = 1/6` maps them to the engine's 320x180 base screen space.

use std::collections::HashMap;
use std::path::Path;

use releste_math::Vec2;
use releste_render::{GpuRenderer, SpriteDraw};
use serde::Deserialize;

/// Scale from vanilla's 1920x1080 HUD pixels to the 320x180 base screen pixels
/// (`references/Celeste.exe.cs.d/Celeste/TextMenu.cs:741`,
/// `references/Celeste.exe.cs.d/Celeste/HudRenderer.cs:17`).
pub const HUD_SCALE: f32 = 1.0 / 6.0;

/// Vanilla `ActiveFont.BaseSize` for English: `FONT=Renogare,64`
/// (`references/Celeste/Content/Dialog/english.txt:26`,
/// `references/Celeste.exe.cs.d/Celeste/ActiveFont.cs:12`).
pub const FONT_SIZE: f32 = 64.0;
/// Vanilla `ActiveFont.LineHeight` = `LineHeight` of the 64-unit Renogare face
/// (`references/Celeste.exe.cs.d/Celeste/ActiveFont.cs:14`).
pub const LINE_HEIGHT: f32 = 64.0;
/// Vanilla `MainMenuClimb.BaseLabelScale`
/// (`references/Celeste.exe.cs.d/Celeste/MainMenuClimb.cs:11`).
pub const CLIMB_LABEL_SCALE: f32 = 1.5;
/// Vanilla `MainMenuClimb.MaxLabelWidth`
/// (`references/Celeste.exe.cs.d/Celeste/MainMenuClimb.cs:9`).
pub const CLIMB_MAX_LABEL_WIDTH: f32 = 256.0;
/// Vanilla `MainMenuSmallButton.MaxLabelWidth`
/// (`references/Celeste.exe.cs.d/Celeste/MainMenuSmallButton.cs:13`).
pub const SMALL_MAX_LABEL_WIDTH: f32 = 400.0;

/// Base GPU texture id reserved for font pages (linear-clamp sampler range
/// `>= 0x7100_0000`; `crates/render/src/gpu.rs:1645`).
pub const FONT_TEXTURE_BASE: u32 = 0x7101_0000;

/// One glyph's metrics from an engine `.font` file
/// (`references/Celeste.exe.cs.d/Monocle/PixelFontCharacter.cs:20-27`).
#[derive(Clone, Debug)]
pub struct Glyph {
    /// Texture page index in [`VanillaFont`]'s decoded page list.
    pub page: u32,
    /// Left edge of the glyph subtexture, in page pixels.
    pub x: f32,
    /// Top edge of the glyph subtexture, in page pixels.
    pub y: f32,
    /// Width of the glyph subtexture, in page pixels.
    pub w: f32,
    /// Height of the glyph subtexture, in page pixels.
    pub h: f32,
    /// Horizontal draw offset (`PixelFontCharacter.XOffset`).
    pub xoffset: f32,
    /// Vertical draw offset (`PixelFontCharacter.YOffset`).
    pub yoffset: f32,
    /// Horizontal pen advance (`PixelFontCharacter.XAdvance`).
    pub advance: f32,
    /// `PixelFontCharacter.Kerning`: `references/Celeste.exe.cs.d/Monocle/PixelFont.cs:66-79`.
    pub kerning: HashMap<u32, f32>,
}

/// One decoded size of a face: `references/Celeste.exe.cs.d/Monocle/PixelFontSize.cs:8-19`.
#[derive(Clone, Debug)]
pub struct PixelFontSize {
    /// `PixelFontSize.Size`, sorted ascending in `PixelFont.Sizes`.
    pub size: f32,
    /// `PixelFontSize.LineHeight` (`<common lineHeight>`).
    pub line_height: f32,
    characters: HashMap<u32, Glyph>,
}

/// A face plus all its sizes: `references/Celeste.exe.cs.d/Monocle/PixelFont.cs:9-16`.
#[derive(Clone, Debug)]
pub struct PixelFont {
    /// `PixelFont.Face` (`<info face>`).
    #[allow(dead_code)]
    pub face: String,
    sizes: Vec<PixelFontSize>,
}

/// Decoded RGBA page ready for `GpuRenderer::upload_rgba`.
#[derive(Clone, Debug)]
struct Page {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

/// Engine-native `.font` TOML schema (`tools/content-pipeline/src/font.rs:105-128`).
#[derive(Deserialize)]
struct FontFile {
    face: String,
    size: u32,
    line_height: i32,
    #[serde(default)]
    pages: Vec<String>,
    #[serde(default)]
    glyphs: Vec<FontGlyph>,
    #[serde(default)]
    kernings: Vec<FontKerning>,
}

#[derive(Deserialize)]
struct FontGlyph {
    id: u32,
    page: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    xoffset: i32,
    yoffset: i32,
    advance: i32,
}

#[derive(Deserialize)]
struct FontKerning {
    first: u32,
    second: u32,
    amount: i32,
}

/// All registered font faces and their decoded texture pages.
#[derive(Clone, Debug)]
pub struct VanillaFont {
    faces: HashMap<String, PixelFont>,
    active: String,
    pages: Vec<Page>,
}

impl PixelFontSize {
    /// `PixelFontSize.Get(int)`: `references/Celeste.exe.cs.d/Monocle/PixelFontSize.cs:70-78`.
    #[allow(dead_code)]
    pub fn get(&self, id: u32) -> Option<&Glyph> {
        self.characters.get(&id)
    }

    /// `PixelFontSize.Measure(char)`: `references/Celeste.exe.cs.d/Monocle/PixelFontSize.cs:80-88`.
    #[allow(dead_code)]
    pub fn measure_char(&self, ch: char) -> (f32, f32) {
        self.characters
            .get(&(ch as u32))
            .map_or((0.0, 0.0), |g| (g.advance, self.line_height))
    }

    /// `PixelFontSize.Measure(string)`: `references/Celeste.exe.cs.d/Monocle/PixelFontSize.cs:90-125`.
    pub fn measure(&self, text: &str) -> (f32, f32) {
        if text.is_empty() {
            return (0.0, 0.0);
        }
        let mut result = (0.0, self.line_height);
        let mut line = 0.0;
        let chars: Vec<char> = text.chars().collect();
        for (i, &ch) in chars.iter().enumerate() {
            if ch == '\n' {
                result.1 += self.line_height;
                if line > result.0 {
                    result.0 = line;
                }
                line = 0.0;
                continue;
            }
            if let Some(g) = self.characters.get(&(ch as u32)) {
                line += g.advance;
                if i + 1 < chars.len()
                    && let Some(&amount) = g.kerning.get(&(chars[i + 1] as u32))
                {
                    line += amount;
                }
            }
        }
        if line > result.0 {
            result.0 = line;
        }
        result
    }

    /// `PixelFontSize.WidthToNextLine`: `references/Celeste.exe.cs.d/Monocle/PixelFontSize.cs:127-148`.
    pub fn width_to_next_line(&self, text: &str, start: usize) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let chars: Vec<char> = text.chars().collect();
        let mut width = 0.0;
        let mut i = start;
        while i < chars.len() && chars[i] != '\n' {
            if let Some(g) = self.characters.get(&(chars[i] as u32)) {
                width += g.advance;
                if i + 1 < chars.len()
                    && let Some(&amount) = g.kerning.get(&(chars[i + 1] as u32))
                {
                    width += amount;
                }
            }
            i += 1;
        }
        width
    }

    /// `PixelFontSize.HeightOf`: `references/Celeste.exe.cs.d/Monocle/PixelFontSize.cs:150-168`.
    pub fn height_of(&self, text: &str) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        (1 + text.bytes().filter(|&b| b == b'\n').count()) as f32 * self.line_height
    }

    /// `PixelFontSize.Draw(char)`: `references/Celeste.exe.cs.d/Monocle/PixelFontSize.cs:170-183`.
    #[allow(clippy::too_many_arguments)]
    #[allow(dead_code)]
    fn draw_char(
        &self,
        out: &mut Vec<SpriteDraw>,
        pages: &[Page],
        ch: char,
        position: (f32, f32),
        justification: (f32, f32),
        scale: f32,
        color: [f32; 4],
        layer: i32,
    ) {
        if ch.is_whitespace() {
            return;
        }
        let Some(g) = self.characters.get(&(ch as u32)) else {
            return;
        };
        let x = (position.0 + (g.xoffset - g.advance * justification.0) * scale).floor();
        let y = (position.1 + (g.yoffset - self.line_height * justification.1) * scale).floor();
        push_glyph(out, pages, g, x, y, (scale, scale), color, layer);
    }

    /// `PixelFontSize.Draw(string)`: `references/Celeste.exe.cs.d/Monocle/PixelFontSize.cs:185-249`.
    /// Inputs are in vanilla font units; `scale` is in HUD pixels per font unit.
    #[allow(clippy::too_many_arguments)]
    fn draw(
        &self,
        out: &mut Vec<SpriteDraw>,
        pages: &[Page],
        text: &str,
        position: (f32, f32),
        justification: (f32, f32),
        scale: (f32, f32),
        color: [f32; 4],
        edge_depth: f32,
        edge_color: [f32; 4],
        stroke: f32,
        stroke_color: [f32; 4],
        layer: i32,
    ) {
        if text.is_empty() {
            return;
        }
        let chars: Vec<char> = text.chars().collect();
        let mut line_x = 0.0;
        let mut line_y = 0.0;
        let mut justify_x = if justification.0 != 0.0 {
            self.width_to_next_line(text, 0) * justification.0
        } else {
            0.0
        };
        let justify_y = self.height_of(text) * justification.1;
        for (i, &ch) in chars.iter().enumerate() {
            if ch == '\n' {
                line_x = 0.0;
                line_y += self.line_height;
                if justification.0 != 0.0 {
                    justify_x = self.width_to_next_line(text, i + 1) * justification.0;
                }
                continue;
            }
            let Some(g) = self.characters.get(&(ch as u32)) else {
                continue;
            };
            let base_x = position.0 + (line_x + g.xoffset - justify_x) * scale.0;
            let base_y = position.1 + (line_y + g.yoffset - justify_y) * scale.1;
            if stroke > 0.0 {
                // `Monocle/PixelFontSize.cs:212-236`: the edge-outline stroke wraps the
                // whole drop-shadow silhouette; the no-edge case is the 8-neighbour pass.
                if edge_depth > 0.0 {
                    for (ox, oy) in [
                        (0.0, -stroke),
                        (-stroke, -stroke),
                        (stroke, -stroke),
                        (-stroke, 0.0),
                        (stroke, 0.0),
                        (-stroke, edge_depth + stroke),
                        (0.0, edge_depth + stroke),
                        (stroke, edge_depth + stroke),
                    ] {
                        push_glyph(
                            out,
                            pages,
                            g,
                            base_x + ox,
                            base_y + oy,
                            scale,
                            stroke_color,
                            layer,
                        );
                    }
                    let mut dy = -stroke;
                    while dy < edge_depth + stroke {
                        push_glyph(
                            out,
                            pages,
                            g,
                            base_x - stroke,
                            base_y + dy,
                            scale,
                            stroke_color,
                            layer,
                        );
                        push_glyph(
                            out,
                            pages,
                            g,
                            base_x + stroke,
                            base_y + dy,
                            scale,
                            stroke_color,
                            layer,
                        );
                        dy += stroke;
                    }
                } else {
                    for (ox, oy) in [
                        (-1.0, -1.0),
                        (0.0, -1.0),
                        (1.0, -1.0),
                        (-1.0, 0.0),
                        (1.0, 0.0),
                        (-1.0, 1.0),
                        (0.0, 1.0),
                        (1.0, 1.0),
                    ] {
                        push_glyph(
                            out,
                            pages,
                            g,
                            base_x + ox * stroke,
                            base_y + oy * stroke,
                            scale,
                            stroke_color,
                            layer,
                        );
                    }
                }
            }
            if edge_depth > 0.0 {
                // Monocle PixelFontSize.cs:238-241: drop-shadow edge pass.
                push_glyph(
                    out,
                    pages,
                    g,
                    base_x,
                    base_y + edge_depth,
                    scale,
                    edge_color,
                    layer,
                );
            }
            push_glyph(out, pages, g, base_x, base_y, scale, color, layer);
            line_x += g.advance;
            if i + 1 < chars.len()
                && let Some(&amount) = g.kerning.get(&(chars[i + 1] as u32))
            {
                line_x += amount;
            }
        }
    }
}

impl PixelFont {
    /// `PixelFont.Get(float)`: `references/Celeste.exe.cs.d/Monocle/PixelFont.cs:85-96`.
    pub fn get(&self, size: f32) -> &PixelFontSize {
        let mut chosen = self.sizes.last().expect("face has no sizes");
        for candidate in &self.sizes {
            if candidate.size >= size {
                chosen = candidate;
                break;
            }
        }
        chosen
    }

    /// `PixelFont.Draw` size selection:
    /// `references/Celeste.exe.cs.d/Monocle/PixelFont.cs:111-123`.
    #[allow(clippy::too_many_arguments)]
    fn draw(
        &self,
        out: &mut Vec<SpriteDraw>,
        pages: &[Page],
        base_size: f32,
        text: &str,
        position: (f32, f32),
        justification: (f32, f32),
        scale: (f32, f32),
        color: [f32; 4],
        edge_depth: f32,
        edge_color: [f32; 4],
        stroke: f32,
        stroke_color: [f32; 4],
        layer: i32,
    ) {
        let pixel_font_size = self.get(base_size * scale.0.max(scale.1));
        let factor = base_size / pixel_font_size.size;
        pixel_font_size.draw(
            out,
            pages,
            text,
            position,
            justification,
            (scale.0 * factor, scale.1 * factor),
            color,
            edge_depth,
            edge_color,
            stroke,
            stroke_color,
            layer,
        );
    }
}

impl VanillaFont {
    /// Load all `.font` files and their page PNGs from `resources/<ns>/fonts`.
    pub fn load(font_dir: &Path) -> Option<Self> {
        let mut faces: HashMap<String, PixelFont> = HashMap::new();
        let mut pages: Vec<Page> = Vec::new();
        let mut entries: Vec<_> = std::fs::read_dir(font_dir).ok()?.flatten().collect();
        entries.sort_by_key(|e| e.path());
        for entry in entries {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("font") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                tracing::warn!(path = %path.display(), "unreadable .font file");
                continue;
            };
            let Ok(file) = toml::from_str::<FontFile>(&text) else {
                tracing::warn!(path = %path.display(), "invalid .font TOML");
                continue;
            };
            let mut characters = HashMap::new();
            for g in file.glyphs {
                characters.insert(
                    g.id,
                    Glyph {
                        page: g.page,
                        x: g.x as f32,
                        y: g.y as f32,
                        w: g.w as f32,
                        h: g.h as f32,
                        xoffset: g.xoffset as f32,
                        yoffset: g.yoffset as f32,
                        advance: g.advance as f32,
                        kerning: HashMap::new(),
                    },
                );
            }
            // Monocle PixelFont.cs:66-79: attach kernings to the first character's map.
            for k in file.kernings {
                if let Some(glyph) = characters.get_mut(&k.first) {
                    glyph.kerning.insert(k.second, k.amount as f32);
                }
            }
            let page_base = pages.len() as u32;
            for name in &file.pages {
                match image::open(font_dir.join(name)).map(|img| img.to_rgba8()) {
                    Ok(img) => {
                        let (width, height) = img.dimensions();
                        pages.push(Page {
                            width,
                            height,
                            rgba: img.into_raw(),
                        });
                    }
                    Err(e) => {
                        tracing::warn!(path = %name, error = %e, "font page PNG missing");
                        pages.push(Page {
                            width: 1,
                            height: 1,
                            rgba: vec![0; 4],
                        });
                    }
                }
            }
            for glyph in characters.values_mut() {
                glyph.page = glyph.page.saturating_add(page_base);
            }
            let size = PixelFontSize {
                size: file.size as f32,
                line_height: file.line_height as f32,
                characters,
            };
            let face = faces.entry(file.face.clone()).or_insert_with(|| PixelFont {
                face: file.face.clone(),
                sizes: Vec::new(),
            });
            // Monocle PixelFont.cs:30-37: deduplicate equal sizes.
            if !face.sizes.iter().any(|s| s.size == size.size) {
                face.sizes.push(size);
                // Monocle PixelFont.cs:81: sizes sorted ascending.
                face.sizes.sort_by(|a, b| a.size.total_cmp(&b.size));
            }
        }
        if faces.is_empty() {
            return None;
        }
        let active = if faces.contains_key("Renogare") {
            "Renogare".to_string()
        } else {
            faces.keys().next().cloned().unwrap_or_default()
        };
        Some(Self {
            faces,
            active,
            pages,
        })
    }

    /// Select the active face from `Dialog.Language.FontFace`
    /// (`references/Celeste.exe.cs.d/Celeste/ActiveFont.cs:8`,
    /// `references/Celeste.exe.cs.d/Celeste/Fonts.cs:89-93`).
    ///
    /// Falls back to Renogare (the English face) and then to the first loaded face.
    pub fn select_face(&mut self, face: &str) {
        if self.faces.contains_key(face) {
            self.active = face.to_string();
        } else if self.faces.contains_key("Renogare") {
            self.active = "Renogare".to_string();
        } else if let Some(first) = self.faces.keys().next() {
            self.active = first.clone();
        }
    }

    /// Upload every decoded font page once per GPU session.
    pub fn upload(&self, gpu: &mut GpuRenderer) {
        for (i, page) in self.pages.iter().enumerate() {
            let id = FONT_TEXTURE_BASE + i as u32;
            if !gpu.has_texture(id)
                && let Err(e) = gpu.upload_rgba(id, page.width, page.height, &page.rgba)
            {
                tracing::warn!(error = %e, page = i, "font page upload failed");
            }
        }
    }

    /// `ActiveFont.Font` for the current language face:
    /// `references/Celeste.exe.cs.d/Celeste/ActiveFont.cs:8`.
    pub fn active_face(&self) -> Option<&PixelFont> {
        self.faces.get(&self.active)
    }

    /// `ActiveFont.LineHeight`: `references/Celeste.exe.cs.d/Celeste/ActiveFont.cs:14`.
    pub fn line_height(&self) -> f32 {
        self.active_face()
            .map_or(LINE_HEIGHT, |f| f.get(FONT_SIZE).line_height)
    }

    /// `ActiveFont.Measure(string)` in vanilla HUD pixels:
    /// `references/Celeste.exe.cs.d/Celeste/ActiveFont.cs:21-24`,
    /// `references/Celeste.exe.cs.d/Monocle/PixelFontSize.cs:90-125`.
    pub fn measure(&self, text: &str) -> (f32, f32) {
        let fallback = PixelFontSize {
            size: FONT_SIZE,
            line_height: LINE_HEIGHT,
            characters: HashMap::new(),
        };
        let size = self.active_face().map_or(&fallback, |f| f.get(FONT_SIZE));
        let (w, h) = size.measure(text);
        (w * HUD_SCALE, h * HUD_SCALE)
    }

    /// `ActiveFont.Draw(string)`: `references/Celeste.exe.cs.d/Celeste/ActiveFont.cs:41-54`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        out: &mut Vec<SpriteDraw>,
        text: &str,
        position: (f32, f32),
        justification: (f32, f32),
        scale: (f32, f32),
        color: [f32; 4],
        edge_depth: f32,
        edge_color: [f32; 4],
        stroke: f32,
        stroke_color: [f32; 4],
        layer: i32,
    ) {
        let Some(face) = self.active_face() else {
            return;
        };
        // Convert 1920x1080 HUD coordinates to 320x180 base screen coordinates;
        // the font scale is in HUD pixels per vanilla font unit.
        face.draw(
            out,
            &self.pages,
            FONT_SIZE,
            text,
            (position.0 * HUD_SCALE, position.1 * HUD_SCALE),
            justification,
            (scale.0 * HUD_SCALE, scale.1 * HUD_SCALE),
            color,
            edge_depth * HUD_SCALE,
            edge_color,
            stroke * HUD_SCALE,
            stroke_color,
            layer,
        );
    }

    /// `ActiveFont.DrawOutline`: `references/Celeste.exe.cs.d/Celeste/ActiveFont.cs:56-59`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_outline(
        &self,
        out: &mut Vec<SpriteDraw>,
        text: &str,
        position: (f32, f32),
        justification: (f32, f32),
        scale: f32,
        color: [f32; 4],
        stroke: f32,
        stroke_color: [f32; 4],
        layer: i32,
    ) {
        self.draw(
            out,
            text,
            position,
            justification,
            (scale, scale),
            color,
            0.0,
            [0.0; 4],
            stroke,
            stroke_color,
            layer,
        );
    }

    /// `ActiveFont.DrawEdgeOutline`: `references/Celeste.exe.cs.d/Celeste/ActiveFont.cs:61-64`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_edge_outline(
        &self,
        out: &mut Vec<SpriteDraw>,
        text: &str,
        position: (f32, f32),
        justification: (f32, f32),
        scale: f32,
        color: [f32; 4],
        edge_depth: f32,
        edge_color: [f32; 4],
        stroke: f32,
        stroke_color: [f32; 4],
        layer: i32,
    ) {
        self.draw(
            out,
            text,
            position,
            justification,
            (scale, scale),
            color,
            edge_depth,
            edge_color,
            stroke,
            stroke_color,
            layer,
        );
    }

    /// Label scale for the climb button:
    /// `references/Celeste.exe.cs.d/Celeste/MainMenuClimb.cs:35-39`.
    #[allow(dead_code)]
    pub fn climb_label_scale(&self, text: &str) -> f32 {
        let width = self.measure(text).0 / HUD_SCALE * CLIMB_LABEL_SCALE;
        if width > CLIMB_MAX_LABEL_WIDTH {
            CLIMB_MAX_LABEL_WIDTH / width
        } else {
            1.0
        }
    }

    /// Label scale for a small button:
    /// `references/Celeste.exe.cs.d/Celeste/MainMenuSmallButton.cs:33-37`.
    #[allow(dead_code)]
    pub fn small_label_scale(&self, text: &str) -> f32 {
        let width = self.measure(text).0 / HUD_SCALE;
        if width > SMALL_MAX_LABEL_WIDTH {
            SMALL_MAX_LABEL_WIDTH / width
        } else {
            1.0
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn push_glyph(
    out: &mut Vec<SpriteDraw>,
    pages: &[Page],
    g: &Glyph,
    x: f32,
    y: f32,
    scale: (f32, f32),
    color: [f32; 4],
    layer: i32,
) {
    if g.w <= 0.0 || g.h <= 0.0 || scale.0 <= 0.0 || scale.1 <= 0.0 {
        return;
    }
    let Some(page) = pages.get(g.page as usize) else {
        return;
    };
    let tw = page.width.max(1) as f32;
    let th = page.height.max(1) as f32;
    let uv = ((g.x / tw, g.y / th), ((g.x + g.w) / tw, (g.y + g.h) / th));
    out.push(
        SpriteDraw::new(
            FONT_TEXTURE_BASE + g.page,
            Vec2::from_f32s(x, y),
            Vec2::from_f32s(g.w * scale.0, g.h * scale.1),
            uv,
        )
        .with_screen(true)
        .with_layer(layer)
        .with_color(color),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_glyph(advance: f32) -> Glyph {
        Glyph {
            page: 0,
            x: 0.0,
            y: 0.0,
            w: 8.0,
            h: 8.0,
            xoffset: 0.0,
            yoffset: 0.0,
            advance,
            kerning: HashMap::new(),
        }
    }

    fn test_font(advance: f32) -> VanillaFont {
        let mut characters = HashMap::new();
        for ch in "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-!? ".chars() {
            characters.insert(ch as u32, test_glyph(advance));
        }
        VanillaFont {
            faces: HashMap::from([(
                "Renogare".to_string(),
                PixelFont {
                    face: "Renogare".to_string(),
                    sizes: vec![PixelFontSize {
                        size: FONT_SIZE,
                        line_height: LINE_HEIGHT,
                        characters,
                    }],
                },
            )]),
            active: "Renogare".to_string(),
            pages: vec![Page {
                width: 1,
                height: 1,
                rgba: vec![255; 4],
            }],
        }
    }

    #[test]
    fn measure_applies_kerning_and_newlines() {
        let mut size = PixelFontSize {
            size: FONT_SIZE,
            line_height: LINE_HEIGHT,
            characters: HashMap::from([
                (b'A' as u32, test_glyph(20.0)),
                (b'B' as u32, test_glyph(30.0)),
            ]),
        };
        size.characters
            .get_mut(&(b'A' as u32))
            .unwrap()
            .kerning
            .insert(b'B' as u32, -5.0);
        assert_eq!(size.measure("AB"), (45.0, 64.0));
        assert_eq!(size.measure("A\nB"), (30.0, 128.0));
        assert_eq!(size.width_to_next_line("A\nAB", 2), 45.0);
        assert_eq!(size.height_of("A\nB\nA"), 192.0);
    }

    #[test]
    fn pixel_font_get_selects_smallest_size_at_or_above_request() {
        let font = PixelFont {
            face: "Renogare".to_string(),
            sizes: vec![
                PixelFontSize {
                    size: 64.0,
                    line_height: 64.0,
                    characters: HashMap::new(),
                },
                PixelFontSize {
                    size: 192.0,
                    line_height: 193.0,
                    characters: HashMap::new(),
                },
            ],
        };
        assert_eq!(font.get(64.0).size, 64.0);
        assert_eq!(font.get(100.0).size, 192.0);
        assert_eq!(font.get(200.0).size, 192.0);
    }

    #[test]
    fn climb_label_scale_matches_vanilla_256_unit_cap() {
        let mut font = test_font(64.0);
        assert!((font.climb_label_scale("ABC") - 256.0 / 288.0).abs() < 1e-5);
        assert!((font.climb_label_scale("ABCDE") - 256.0 / 480.0).abs() < 1e-5);
        font.faces.get_mut("Renogare").unwrap().sizes[0]
            .characters
            .insert('X' as u32, test_glyph(64.0));
    }

    #[test]
    fn small_label_scale_matches_vanilla_400_unit_cap() {
        let font = test_font(64.0);
        assert_eq!(font.small_label_scale("PICO-8"), 1.0);
        assert!((font.small_label_scale("ABCDEFG") - 400.0 / 448.0).abs() < 1e-5);
    }

    #[test]
    fn load_reads_engine_font_toml_and_pages() {
        let dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resources/Gameplay/fonts");
        let Some(font) = VanillaFont::load(&dir) else {
            return;
        };
        assert!(font.faces.contains_key("Renogare"));
        let face = font.faces.get("Renogare").unwrap();
        assert_eq!(face.sizes.len(), 2);
        assert_eq!(face.sizes[0].size, 64.0);
        assert_eq!(face.sizes[1].size, 192.0);
        assert_eq!(face.get(FONT_SIZE).line_height, 64.0);
        assert!(face.get(FONT_SIZE).get(b'A' as u32).is_some());
        assert!(!font.pages.is_empty());
        assert_eq!(font.measure("A"), (36.0 * HUD_SCALE, 64.0 * HUD_SCALE));
    }
}
