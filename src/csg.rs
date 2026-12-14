//! 3D booleans through boolmesh (a pure-Rust port of Manifold's algorithm).

use crate::mesh::Mesh;
use boolmesh::prelude::*;

fn to_manifold(m: &Mesh) -> Result<Manifold, String> {
    let pos: Vec<f64> = m.positions.iter().flat_map(|p| p.iter().copied()).collect();
    let idx: Vec<usize> = m.tris.iter().flat_map(|t| t.iter().map(|&v| v as usize)).collect();
    Manifold::new(&pos, &idx).map_err(|e| format!("input solid is not manifold: {e}"))
}

fn from_manifold(m: &Manifold) -> Mesh {
    let positions = m.ps.iter().map(|p| [p.x, p.y, p.z]).collect();
    let tris = m
        .hs
        .chunks_exact(3)
        .map(|h| [h[0].tail as u32, h[1].tail as u32, h[2].tail as u32])
        .collect();
    Mesh { positions, tris }
}

/// `a − b`. An empty result gives an empty mesh.
pub fn subtract(a: &Mesh, b: &Mesh) -> Result<Mesh, String> {
    if a.is_empty() {
        return Ok(Mesh::default());
    }
    if b.is_empty() {
        return Ok(a.clone());
    }
    let ma = to_manifold(a)?;
    let mb = to_manifold(b)?;
    match compute_boolean(&ma, &mb, OpType::Subtract) {
        Ok(r) => Ok(from_manifold(&r)),
        Err(e) => {
            // boolmesh reports a result with no faces as an error
            if e.to_lowercase().contains("empty") { Ok(Mesh::default()) } else { Err(e) }
        }
    }
}
