//! PICO-8 128x128 CPU framebuffer and the vanilla draw primitives.
//!
//! The authority is `references/Celeste.exe.cs.d/Celeste/Pico8/Emulator.cs:612-698`.
//! Vanilla draws into a `RenderTarget2D` with palette-coloured textures; here we keep
//! one byte per pixel (a palette index) and rasterise into it directly. That is the
//! exact equivalent: every vanilla draw is either a solid `Draw.Rect` or a palette
//! sprite/font glyph, so an index framebuffer loses nothing and makes the palette-swap
//! post-pass (`Emulator.cs:322-335`) a trivial index remap when converting to RGBA.
//!
//! Palette bytes are `u8` indices. `255` is reserved for transparent atlas texels so
//! the sprite cells can be stored as plain `[Option<u8>; 64]`.

use anyhow::{Context as _, Result};
use releste_render::SpriteAtlas;

use crate::pico8::data::{
    FONT_MAP, FRAMEBUFFER, GLYPH_ADVANCE, GLYPH_H, GLYPH_W, PALETTE, PIXEL_COUNT, SPRITE_CELL,
    TILE_MASK,
};

/// The 16 vanilla PICO-8 colours as RGB bytes (`Emulator.cs:69-87`).
pub fn palette_rgb() -> [[u8; 3]; 16] {
    let mut out = [[0u8; 3]; 16];
    for (i, hex) in PALETTE.iter().enumerate() {
        out[i] = [
            u8::from_str_radix(&hex[0..2], 16).unwrap_or(0),
            u8::from_str_radix(&hex[2..4], 16).unwrap_or(0),
            u8::from_str_radix(&hex[4..6], 16).unwrap_or(0),
        ];
    }
    out
}

/// Sprite/font/logo art resolved from the gameplay atlas pages.
///
/// `Emulator.cs:104-135` cuts the `pico8/atlas` sheet into 8x8 cells, the `pico8/font`
/// sheet into 4x6 cells and keeps `pico8/logo` whole. The relete atlas keeps all three
/// names in the `Gameplay0` page, so we decode that page once and precompute the cells.
pub struct PicoAtlas {
    /// 16 columns x 11 rows of 8x8 palette cells (`128x88 / 8`).
    sprites: Vec<[Option<u8>; 64]>,
    /// 30 columns x 2 rows of 4x6 white glyph masks (`120x12 / 4x6`).
    font: Vec<[bool; GLYPH_W * GLYPH_H]>,
    /// The 35x9 boot logo, palette-indexed.
    logo: Vec<Option<u8>>,
}

impl PicoAtlas {
    /// Decode the three pico8 sheets from the atlas page that owns them.
    pub fn load(atlas: &SpriteAtlas) -> Result<Self> {
        let (_, sheet) = atlas
            .sprite("pico8\\atlas")
            .context("pico8/atlas is missing from the gameplay atlas")?;
        let (_, font) = atlas
            .sprite("pico8\\font")
            .context("pico8/font is missing from the gameplay atlas")?;
        let (_, logo) = atlas
            .sprite("pico8\\logo")
            .context("pico8/logo is missing from the gameplay atlas")?;
        let (group, _) = atlas.sprite("pico8\\atlas").expect("checked above");
        let path = atlas.group_payload_path(group);
        let page = image::open(&path)
            .with_context(|| format!("failed to decode {}", path.display()))?
            .to_rgba8();
        let pal = palette_rgb();
        let index_of = |r: u8, g: u8, b: u8| -> Option<u8> {
            pal.iter()
                .position(|p| p[0] == r && p[1] == g && p[2] == b)
                .map(|i| i as u8)
        };

        let mut sprites = Vec::new();
        let cols = (sheet.w / SPRITE_CELL as i16) as usize;
        let rows = (sheet.h / SPRITE_CELL as i16) as usize;
        for row in 0..rows {
            for col in 0..cols {
                let mut cell = [None; 64];
                for y in 0..SPRITE_CELL {
                    for x in 0..SPRITE_CELL {
                        let px =
                            (sheet.x as i64 + col as i64 * SPRITE_CELL as i64 + x as i64) as u32;
                        let py =
                            (sheet.y as i64 + row as i64 * SPRITE_CELL as i64 + y as i64) as u32;
                        let t = page.get_pixel(px, py).0;
                        if t[3] > 0 {
                            cell[y * SPRITE_CELL + x] = index_of(t[0], t[1], t[2]);
                        }
                    }
                }
                sprites.push(cell);
            }
        }

        let mut glyphs = Vec::new();
        let fcols = (font.frame_w / GLYPH_W as i16) as usize;
        let frows = (font.frame_h / (GLYPH_H as i16 + 1)) as usize;
        for row in 0..frows {
            for col in 0..fcols {
                let mut cell = [false; GLYPH_W * GLYPH_H];
                for y in 0..GLYPH_H {
                    for x in 0..GLYPH_W {
                        let px = (font.x as i64 + col as i64 * GLYPH_W as i64 + x as i64) as u32;
                        let py =
                            (font.y as i64 + row as i64 * (GLYPH_H as i64 + 1) + y as i64) as u32;
                        cell[y * GLYPH_W + x] = page.get_pixel(px, py).0[3] > 0;
                    }
                }
                glyphs.push(cell);
            }
        }

        let mut logo_cells = Vec::new();
        for y in 0..logo.h as u32 {
            for x in 0..logo.w as u32 {
                let t = page.get_pixel(logo.x as u32 + x, logo.y as u32 + y).0;
                logo_cells.push(if t[3] > 0 {
                    index_of(t[0], t[1], t[2])
                } else {
                    None
                });
            }
        }

        Ok(Self {
            sprites,
            font: glyphs,
            logo: logo_cells,
        })
    }

    /// `fget(tile, flag)` (`Emulator.cs:575-582`).
    pub fn fget(tile: usize, flag: usize) -> bool {
        tile < TILE_MASK.len() && (TILE_MASK[tile] & (1 << flag)) != 0
    }
}

/// The 128x128 index framebuffer plus the active palette swap.
pub struct Framebuffer {
    pub pixels: [u8; PIXEL_COUNT],
    /// `pal(a, b)` writes `swap[a] = b`; identity by default.
    pub swap: [u8; 16],
}

impl Default for Framebuffer {
    fn default() -> Self {
        Self {
            pixels: [0; PIXEL_COUNT],
            swap: core::array::from_fn(|i| i as u8),
        }
    }
}

impl Framebuffer {
    /// `pal()` clears every swap (`Emulator.cs:594-597`).
    pub fn pal(&mut self) {
        self.swap = core::array::from_fn(|i| i as u8);
    }

    /// `pal(a, b)` (`Emulator.cs:599-610`): key `colors[a]` now maps to `b`.
    pub fn set_pal(&mut self, a: i32, b: i32) {
        let a = a.rem_euclid(16) as usize;
        self.swap[a] = b.rem_euclid(16) as u8;
    }

    /// `ResetScreen` (`Emulator.cs:163-175`): fill every pixel with black.
    pub fn clear_screen(&mut self) {
        self.pixels.fill(0);
    }

    pub fn clear_color(&mut self, c: i32) {
        let c = c.rem_euclid(16) as u8;
        self.pixels.fill(c);
        // vanilla clears the render target, which is not affected by paletteSwap;
        // the swap post-pass still applies to the clear colour, so keep identity here.
    }

    /// One clipped pixel write.
    pub fn set_pixel(&mut self, x: i32, y: i32, c: u8) {
        if x < 0 || x >= FRAMEBUFFER as i32 || y < 0 || y >= FRAMEBUFFER as i32 {
            return;
        }
        self.pixels[(y as usize) * FRAMEBUFFER + x as usize] = c;
    }

    /// `rectfill(x, y, x2, y2, c)` (`Emulator.cs:612-619`).
    ///
    /// Vanilla computes `min` corners and inclusive size, then `Draw.Rect` truncates
    /// the float arguments to `int`. Rust `as i32` has the same truncation.
    pub fn rectfill(&mut self, x: f32, y: f32, x2: f32, y2: f32, c: i32) {
        let x0 = x.min(x2);
        let y0 = y.min(y2);
        let w = x.max(x2) - x0 + 1.0;
        let h = y.max(y2) - y0 + 1.0;
        let (ix, iy) = (x0 as i32, y0 as i32);
        let (iw, ih) = (w as i32, h as i32);
        let color = c.rem_euclid(16) as u8;
        for yy in iy..iy.saturating_add(ih) {
            for xx in ix..ix.saturating_add(iw) {
                self.set_pixel(xx, yy, color);
            }
        }
    }

    /// `circfill(x, y, r, c)` (`Emulator.cs:621-640`): the exact vanilla rect lists.
    pub fn circfill(&mut self, x: f32, y: f32, r: f32, c: i32) {
        if r <= 1.0 {
            self.rectfill(x - 1.0, y, x + 1.0, y, c);
            self.rectfill(x, y - 1.0, x, y + 1.0, c);
        } else if r <= 2.0 {
            self.rectfill(x - 2.0, y - 1.0, x + 2.0, y + 1.0, c);
            self.rectfill(x - 1.0, y - 2.0, x + 1.0, y + 2.0, c);
        } else if r <= 3.0 {
            self.rectfill(x - 3.0, y - 1.0, x + 3.0, y + 1.0, c);
            self.rectfill(x - 1.0, y - 3.0, x + 1.0, y + 3.0, c);
            self.rectfill(x - 2.0, y - 2.0, x + 2.0, y + 2.0, c);
        }
    }

    fn blit_cell(&mut self, cell: &[Option<u8>; 64], x: i32, y: i32, flip_x: bool, flip_y: bool) {
        for row in 0..SPRITE_CELL {
            for col in 0..SPRITE_CELL {
                let sx = if flip_x { SPRITE_CELL - 1 - col } else { col };
                let sy = if flip_y { SPRITE_CELL - 1 - row } else { row };
                if let Some(c) = cell[sy * SPRITE_CELL + sx] {
                    self.set_pixel(x + col as i32, y + row as i32, c);
                }
            }
        }
    }

    /// `spr(sprite, x, y, columns, rows, flipX, flipY)` (`Emulator.cs:680-698`).
    /// The parameter list mirrors the PICO-8 API signature.
    #[allow(clippy::too_many_arguments)]
    pub fn spr(
        &mut self,
        art: &PicoAtlas,
        sprite: f32,
        x: f32,
        y: f32,
        columns: usize,
        rows: usize,
        flip_x: bool,
        flip_y: bool,
    ) {
        let base = sprite as i32;
        for i in 0..columns as i32 {
            for j in 0..rows as i32 {
                let idx = base + i + j * 16;
                if idx < 0 || idx as usize >= art.sprites.len() {
                    continue;
                }
                let px = (x + i as f32 * SPRITE_CELL as f32).floor() as i32;
                let py = (y + j as f32 * SPRITE_CELL as f32).floor() as i32;
                self.blit_cell(&art.sprites[idx as usize], px, py, flip_x, flip_y);
            }
        }
    }

    /// `map(mx, my, tx, ty, mw, mh, mask)` (`Emulator.cs:665-678`). The parameter
    /// list mirrors the PICO-8 API signature.
    #[allow(clippy::too_many_arguments)]
    pub fn map(
        &mut self,
        art: &PicoAtlas,
        tilemap: &[u8],
        mx: i32,
        my: i32,
        tx: i32,
        ty: i32,
        mw: i32,
        mh: i32,
        mask: usize,
    ) {
        for i in 0..mw {
            for j in 0..mh {
                let ix = i + mx;
                let iy = j + my;
                if !(0..128).contains(&ix) || !(0..64).contains(&iy) {
                    continue;
                }
                let b = tilemap[(iy as usize) * 128 + ix as usize] as usize;
                if b < art.sprites.len() && (mask == 0 || PicoAtlas::fget(b, mask)) {
                    let px = tx + i * SPRITE_CELL as i32;
                    let py = ty + j * SPRITE_CELL as i32;
                    self.blit_cell(&art.sprites[b], px, py, false, false);
                }
            }
        }
    }

    /// `print(str, x, y, c)` (`Emulator.cs:642-663`): per-character flat 4px advance.
    pub fn print(&mut self, art: &PicoAtlas, text: &str, x: f32, y: f32, c: i32) {
        let color = c.rem_euclid(16) as u8;
        let mut cursor = x;
        for ch in text.chars() {
            let Some(cell) = FONT_MAP.chars().position(|g| g == ch) else {
                cursor += GLYPH_ADVANCE as f32;
                continue;
            };
            if let Some(mask) = art.font.get(cell) {
                let px = cursor.floor() as i32;
                let py = y.floor() as i32;
                for row in 0..GLYPH_H {
                    for col in 0..GLYPH_W {
                        if mask[row * GLYPH_W + col] {
                            self.set_pixel(px + col as i32, py + row as i32, color);
                        }
                    }
                }
            }
            cursor += GLYPH_ADVANCE as f32;
        }
    }

    /// Draw the 35x9 boot logo at `(x, y)`.
    pub fn blit_logo(&mut self, art: &PicoAtlas, x: i32, y: i32) {
        let w = art.logo.len() / 9;
        for (i, c) in art.logo.iter().enumerate() {
            if let Some(c) = c {
                self.set_pixel(x + (i % w) as i32, y + (i / w) as i32, *c);
            }
        }
    }

    /// Apply the palette-swap post-pass and produce opaque RGBA8 pixels.
    pub fn to_rgba(&self) -> Vec<u8> {
        let pal = palette_rgb();
        let mut out = Vec::with_capacity(PIXEL_COUNT * 4);
        for &index in &self.pixels {
            let c = pal[self.swap[index as usize] as usize];
            out.extend_from_slice(&[c[0], c[1], c[2], 255]);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_matches_vanilla() {
        let pal = palette_rgb();
        assert_eq!(pal[0], [0, 0, 0]);
        assert_eq!(pal[7], [255, 241, 232]);
        assert_eq!(pal[15], [255, 204, 170]);
    }

    #[test]
    fn rectfill_is_inclusive_and_clipped() {
        let mut fb = Framebuffer::default();
        fb.rectfill(0.0, 0.0, 1.0, 1.0, 3);
        assert_eq!(fb.pixels[0], 3);
        assert_eq!(fb.pixels[1], 3);
        assert_eq!(fb.pixels[128], 3);
        assert_eq!(fb.pixels[129], 3);
        assert_eq!(fb.pixels[2], 0);
        // A rect starting at x=-1 writes x=0 and x=1; x=-1 is clipped.
        fb.rectfill(-1.0, 0.0, 1.0, 0.0, 5);
        assert_eq!(fb.pixels[0], 5);
        assert_eq!(fb.pixels[1], 5);
        // An entirely off-screen rect writes nothing.
        fb.rectfill(-4.0, -4.0, -2.0, -2.0, 9);
        assert_eq!(fb.pixels[0], 5);
    }

    #[test]
    fn circfill_uses_vanilla_rect_lists() {
        let mut fb = Framebuffer::default();
        fb.circfill(10.0, 10.0, 1.0, 7);
        assert_eq!(fb.pixels[10 * 128 + 9], 7);
        assert_eq!(fb.pixels[9 * 128 + 10], 7);
        assert_eq!(fb.pixels[10 * 128 + 10], 7);
    }

    #[test]
    fn palette_swap_is_applied_on_conversion() {
        let mut fb = Framebuffer::default();
        fb.set_pixel(0, 0, 1);
        fb.set_pal(1, 8);
        let rgba = fb.to_rgba();
        assert_eq!(&rgba[0..4], &[255, 0, 77, 255]);
    }
}
