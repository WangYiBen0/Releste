//! OBJ -> engine-native mesh conversion (build-time only, AGENTS.md 4.6).
//!
//! Vanilla's 3D mountain (`references/Celeste/Content/Overworld/*.obj`) is a
//! Blender export: `v x y z`, `vt u v`, `vn x y z`, `f v/vt/vn ...` triangles.
//! The runtime crate must never parse `.obj`, so this module turns each mesh into
//! a compact, engine-native interleaved vertex stream (8 f32 per vertex:
//! x, y, z, u, v, nx, ny, nz) written to `.mesh` files that `releste-game` reads.
//!
//! Source: `MTN.LoadData` (`references/Celeste.exe.cs.d/Celeste/MTN.cs:78-90`).

use std::io::Write as _;
use std::path::Path;

use crate::error::PipelineError;

/// An interleaved triangle mesh: 8 f32 per vertex (x, y, z, u, v, nx, ny, nz).
#[derive(Debug, Clone, PartialEq)]
pub struct Mesh {
    pub vertices: Vec<f32>,
}

impl Mesh {
    /// Number of triangles (3 vertices each).
    pub fn triangle_count(&self) -> usize {
        self.vertices.len() / 24
    }

    /// Serialize to the engine-native `.mesh` format: an ASCII header line
    /// `RELESTE MESH <triangles>`, then little-endian f32 vertices.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = format!("RELESTE MESH {}\n", self.triangle_count()).into_bytes();
        for &v in &self.vertices {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out
    }
}

fn err(msg: impl Into<String>) -> PipelineError {
    PipelineError::parse("obj", "mountain.obj", msg)
}

/// Parse a Blender-exported OBJ triangle mesh.
///
/// Only `v`, `vt`, `vn` and `f` records are used. Faces may be triangles or
/// convex quads (fan-triangulated). Negative indices are OBJ-relative.
pub fn from_obj(src: &str) -> Result<Mesh, PipelineError> {
    let mut pos: Vec<[f32; 3]> = Vec::new();
    let mut uv: Vec<[f32; 2]> = Vec::new();
    let mut nrm: Vec<[f32; 3]> = Vec::new();
    let mut vertices = Vec::new();

    for (lineno, raw) in src.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut it = line.split_whitespace();
        let tag = it.next().unwrap_or("");
        match tag {
            "v" => {
                let x = parse_f32(it.next(), lineno)?;
                let y = parse_f32(it.next(), lineno)?;
                let z = parse_f32(it.next(), lineno)?;
                pos.push([x, y, z]);
            }
            "vt" => {
                let u = parse_f32(it.next(), lineno)?;
                let v = parse_f32(it.next(), lineno)?;
                uv.push([u, v]);
            }
            "vn" => {
                let x = parse_f32(it.next(), lineno)?;
                let y = parse_f32(it.next(), lineno)?;
                let z = parse_f32(it.next(), lineno)?;
                nrm.push([x, y, z]);
            }
            "f" => {
                let mut corners: Vec<([f32; 3], [f32; 2], [f32; 3])> = Vec::new();
                for tok in it {
                    let mut fields = tok.split('/');
                    let pi = resolve(fields.next(), pos.len(), lineno)?;
                    let ti = resolve(fields.next(), uv.len(), lineno)?;
                    let ni = resolve(fields.next(), nrm.len(), lineno)?;
                    corners.push((pos[pi], uv[ti], nrm[ni]));
                }
                for tri in corners.windows(3) {
                    for &(p, t, n) in tri {
                        vertices
                            .extend_from_slice(&[p[0], p[1], p[2], t[0], t[1], n[0], n[1], n[2]]);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(Mesh { vertices })
}

fn parse_f32(tok: Option<&str>, lineno: usize) -> Result<f32, PipelineError> {
    let s = tok.ok_or_else(|| err(format!("obj line {}: missing value", lineno + 1)))?;
    s.parse::<f32>()
        .map_err(|_| err(format!("obj line {}: bad number {:?}", lineno + 1, s)))
}

fn resolve(tok: Option<&str>, len: usize, lineno: usize) -> Result<usize, PipelineError> {
    let raw = tok.ok_or_else(|| err(format!("obj line {}: missing index", lineno + 1)))?;
    if raw.is_empty() {
        return Err(err(format!("obj line {}: empty index", lineno + 1)));
    }
    let mut n: isize = raw
        .parse()
        .map_err(|_| err(format!("obj line {}: bad index {:?}", lineno + 1, raw)))?;
    if n < 0 {
        n += len as isize;
    } else {
        n -= 1;
    }
    if n < 0 || n >= len as isize {
        return Err(err(format!("obj line {}: index out of range", lineno + 1)));
    }
    Ok(n as usize)
}

/// Convert an OBJ file on disk into an engine-native `.mesh` file.
pub fn convert_file(src: &Path, dst: &Path) -> Result<(), PipelineError> {
    let text = std::fs::read_to_string(src).map_err(|e| PipelineError::io(src.display(), e))?;
    let mesh = from_obj(&text)?;
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).map_err(|e| PipelineError::io(parent.display(), e))?;
    }
    let mut file = std::fs::File::create(dst).map_err(|e| PipelineError::io(dst.display(), e))?;
    file.write_all(&mesh.to_bytes())
        .map_err(|e| PipelineError::io(dst.display(), e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_triangle_and_quad() {
        let obj = [
            "v 0 0 0",
            "v 1 0 0",
            "v 0 1 0",
            "v -1 0 0",
            "vt 0 0",
            "vt 1 0",
            "vt 0 1",
            "vn 0 0 1",
            "f 1/1/1 2/2/1 3/3/1",
            "f 1/1/1 4/2/1 3/3/1 2/2/1",
        ]
        .join("\n");
        let mesh = from_obj(&obj).unwrap();
        assert_eq!(mesh.triangle_count(), 3);
        assert_eq!(mesh.vertices.len(), 72);
    }
}
