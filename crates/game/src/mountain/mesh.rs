//! Engine-native mesh loader for the 3D mountain.
//!
//! Reads `.mesh` files produced at build time by `releste-content-pipeline`
//! (`tools/content-pipeline/src/mesh.rs`). The runtime never parses `.obj`.

use std::path::Path;

/// An interleaved triangle mesh: 8 f32 per vertex (x, y, z, u, v, nx, ny, nz).
#[derive(Debug, Clone, Default)]
pub struct Mesh {
    pub vertices: Vec<f32>,
}

impl Mesh {
    /// Number of triangles (3 vertices each).
    pub fn triangle_count(&self) -> usize {
        self.vertices.len() / 24
    }
}

/// Load an engine-native `.mesh` file.
pub fn load_mesh(path: &Path) -> std::io::Result<Mesh> {
    let bytes = std::fs::read(path)?;
    let mut lines = bytes.splitn(2, |&b| b == b'\n');
    let header = lines.next().unwrap_or_default();
    if !header.starts_with(b"RELESTE MESH ") {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("bad mesh header in {}", path.display()),
        ));
    }
    let body = lines.next().unwrap_or_default();
    if body.len() % 4 != 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("mesh body length {} not a multiple of 4", body.len()),
        ));
    }
    let mut vertices = Vec::with_capacity(body.len() / 4);
    for chunk in body.as_chunks::<4>().0 {
        vertices.push(f32::from_le_bytes(*chunk));
    }
    Ok(Mesh { vertices })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_header_and_vertices() {
        let mut bytes = b"RELESTE MESH 1\n".to_vec();
        // One triangle = 3 vertices x 8 floats.
        for v in (1..=24).map(|n| n as f32) {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        let path = std::env::temp_dir().join("releste-mesh-test.mesh");
        std::fs::write(&path, &bytes).unwrap();
        let mesh = load_mesh(&path).unwrap();
        assert_eq!(mesh.vertices.len(), 24);
        assert_eq!(mesh.triangle_count(), 1);
        std::fs::remove_file(&path).unwrap();
    }
}
