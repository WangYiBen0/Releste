//! Engine-native `.data` texture decoder (pixel RLE).
//!
//! The `.data` files under `resources/Gameplay/atlas/Mountain/` use the engine's
//! own per-command pixel RLE format (see `tools/content-pipeline/src/data.rs`).
//! Runtime decoding of this engine-native format is allowed by AGENTS.md 4.6;
//! only the original `.xnb`/`.bin` formats are build-time-exclusive.
//!
//! Source: `references/Celeste.exe.cs.d/Monocle/VirtualTexture.cs:77-155`.

/// A decoded RGBA8 texture (row-major, top-down, premultiplied alpha).
#[derive(Debug, Clone)]
pub struct Texture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Texture {
    /// Sample a texel with wrap (u/v in `[0, 1]`). Returns premultiplied RGBA8.
    pub fn sample(&self, u: f32, v: f32) -> [u8; 4] {
        if self.width == 0 || self.height == 0 {
            return [0, 0, 0, 255];
        }
        let x = ((u.rem_euclid(1.0)) * self.width as f32) as u32 % self.width;
        let y = ((v.rem_euclid(1.0)) * self.height as f32) as u32 % self.height;
        let i = (y as usize * self.width as usize + x as usize) * 4;
        [
            self.rgba[i],
            self.rgba[i + 1],
            self.rgba[i + 2],
            self.rgba[i + 3],
        ]
    }
}

/// Decode a pixel-RLE `.data` byte stream into a [`Texture`].
pub fn decode(bytes: &[u8]) -> Result<Texture, String> {
    if bytes.len() < 9 {
        return Err("data texture shorter than 9-byte header".into());
    }
    let width = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let height = i32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let mode = bytes[8];
    if width <= 0 || height <= 0 {
        return Err(format!("bad data texture dimensions {width}x{height}"));
    }
    let (width, height) = (width as u32, height as u32);
    let pixels = (width as usize).saturating_mul(height as usize);
    let mut out = vec![0u8; pixels * 4];
    let mut pos = 9usize;
    let mut dst = 0usize;
    while dst < pixels * 4 {
        let count = *bytes.get(pos).ok_or("truncated data command stream")? as usize;
        pos += 1;
        let pixel: [u8; 4] = if mode == 1 {
            let a = *bytes.get(pos).ok_or("truncated data alpha")?;
            pos += 1;
            if a == 0 {
                [0, 0, 0, 0]
            } else {
                let bgr = bytes.get(pos..pos + 3).ok_or("truncated data RGB")?;
                pos += 3;
                [bgr[2], bgr[1], bgr[0], a]
            }
        } else {
            let bgr = bytes.get(pos..pos + 3).ok_or("truncated data RGB")?;
            pos += 3;
            [bgr[2], bgr[1], bgr[0], 255]
        };
        let run = count * 4;
        if dst + run > out.len() {
            return Err("data run overflows image".into());
        }
        for i in 0..count {
            out[dst + i * 4..dst + i * 4 + 4].copy_from_slice(&pixel);
        }
        dst += run;
    }
    Ok(Texture {
        width,
        height,
        rgba: out,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_alpha_mode() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&2i32.to_le_bytes());
        bytes.extend_from_slice(&1i32.to_le_bytes());
        bytes.push(1);
        bytes.extend_from_slice(&[2, 255, 10, 20, 30]);
        let tex = decode(&bytes).unwrap();
        assert_eq!((tex.width, tex.height), (2, 1));
        assert_eq!(tex.sample(0.0, 0.0), [30, 20, 10, 255]);
        assert_eq!(tex.sample(0.75, 0.0), [30, 20, 10, 255]);
    }
}
