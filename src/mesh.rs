//! Indexed triangle meshes: welding, cleanup, watertightness check and measurements.

use std::collections::HashMap;

#[derive(Clone, Debug, Default)]
pub struct Mesh {
    pub positions: Vec<[f64; 3]>,
    pub tris: Vec<[u32; 3]>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WatertightReport {
    pub watertight: bool,
    /// Edges whose directed half-edge is not matched by exactly one opposite half-edge.
    pub boundary_edges: usize,
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

impl Mesh {
    pub fn is_empty(&self) -> bool {
        self.tris.is_empty()
    }

    pub fn append(&mut self, other: &Mesh) {
        let base = self.positions.len() as u32;
        self.positions.extend_from_slice(&other.positions);
        self.tris.extend(other.tris.iter().map(|t| [t[0] + base, t[1] + base, t[2] + base]));
    }

    pub fn translate(&mut self, d: [f64; 3]) {
        for p in &mut self.positions {
            p[0] += d[0];
            p[1] += d[1];
            p[2] += d[2];
        }
    }

    pub fn tri(&self, i: usize) -> [[f64; 3]; 3] {
        let t = self.tris[i];
        [self.positions[t[0] as usize], self.positions[t[1] as usize], self.positions[t[2] as usize]]
    }

    /// Signed volume (positive for an outward-facing closed mesh).
    pub fn volume(&self) -> f64 {
        let mut v = 0.0;
        for i in 0..self.tris.len() {
            let [a, b, c] = self.tri(i);
            v += a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
                + a[2] * (b[0] * c[1] - b[1] * c[0]);
        }
        v / 6.0
    }

    pub fn surface_area(&self) -> f64 {
        let mut s = 0.0;
        for i in 0..self.tris.len() {
            let [a, b, c] = self.tri(i);
            let n = cross(sub(b, a), sub(c, a));
            s += (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt() * 0.5;
        }
        s
    }

    /// `[min, max]` over the vertices used by triangles.
    pub fn bbox(&self) -> Option<[[f64; 3]; 2]> {
        let mut b = [[f64::INFINITY; 3], [f64::NEG_INFINITY; 3]];
        let mut any = false;
        for t in &self.tris {
            for &v in t {
                let p = self.positions[v as usize];
                any = true;
                for k in 0..3 {
                    b[0][k] = b[0][k].min(p[k]);
                    b[1][k] = b[1][k].max(p[k]);
                }
            }
        }
        any.then_some(b)
    }

    /// Merges vertices whose coordinates hash equal at `tolerance`, exactly as three.js
    /// `mergeVertices` does (truncate(v·10^log10(1/tol) + tol/2·10^…)); the first vertex wins.
    /// Triangles that collapse (repeated index) are dropped.
    pub fn welded(&self, tolerance: f64) -> Mesh {
        let tol = tolerance.max(f64::EPSILON);
        let mult = 10f64.powf((1.0 / tol).log10());
        let add = tol * 0.5 * mult;
        let key = |p: [f64; 3]| -> [i64; 3] {
            // three.js stores positions as float32; hash the same values it would see
            let h = |v: f64| ((v as f32) as f64 * mult + add) as i64;
            [h(p[0]), h(p[1]), h(p[2])]
        };
        let mut map: HashMap<[i64; 3], u32> = HashMap::new();
        let mut out = Mesh::default();
        let mut remap = vec![0u32; self.positions.len()];
        let mut used = vec![false; self.positions.len()];
        for t in &self.tris {
            for &v in t {
                used[v as usize] = true;
            }
        }
        for (i, &p) in self.positions.iter().enumerate() {
            if !used[i] {
                continue;
            }
            let k = key(p);
            let idx = *map.entry(k).or_insert_with(|| {
                out.positions.push(p);
                (out.positions.len() - 1) as u32
            });
            remap[i] = idx;
        }
        for t in &self.tris {
            let n = [remap[t[0] as usize], remap[t[1] as usize], remap[t[2] as usize]];
            if n[0] != n[1] && n[1] != n[2] && n[0] != n[2] {
                out.tris.push(n);
            }
        }
        out
    }

    /// The Electron app's `cleanAndVerifyManifoldGeometry`: drop zero-area triangles, weld
    /// at 5e-4 mm, drop collapsed triangles, then check every edge is shared by exactly one
    /// opposite pair of triangles.
    pub fn cleaned(&self) -> (Mesh, WatertightReport) {
        let mut filtered = Mesh { positions: self.positions.clone(), tris: Vec::with_capacity(self.tris.len()) };
        for (i, t) in self.tris.iter().enumerate() {
            let [a, b, c] = self.tri(i);
            let n = cross(sub(b, a), sub(c, a));
            if n[0] * n[0] + n[1] * n[1] + n[2] * n[2] > 1e-16 {
                filtered.tris.push(*t);
            }
        }
        let welded = filtered.welded(5e-4);
        let report = welded.check_watertight();
        (welded, report)
    }

    pub fn check_watertight(&self) -> WatertightReport {
        if self.tris.is_empty() {
            return WatertightReport { watertight: false, boundary_edges: 0 };
        }
        let mut directed: HashMap<(u32, u32), u32> = HashMap::with_capacity(self.tris.len() * 3);
        for t in &self.tris {
            for e in 0..3 {
                let (a, b) = (t[e], t[(e + 1) % 3]);
                if a != b {
                    *directed.entry((a, b)).or_insert(0) += 1;
                }
            }
        }
        let mut boundary = 0;
        for t in &self.tris {
            for e in 0..3 {
                let (a, b) = (t[e], t[(e + 1) % 3]);
                if a == b {
                    continue;
                }
                let f = directed.get(&(a, b)).copied().unwrap_or(0);
                let r = directed.get(&(b, a)).copied().unwrap_or(0);
                if f != 1 || r != 1 {
                    boundary += 1;
                }
            }
        }
        WatertightReport { watertight: boundary == 0, boundary_edges: boundary }
    }

    /// Per-triangle unit normal (zero for degenerate triangles).
    pub fn face_normal(&self, i: usize) -> [f64; 3] {
        let [a, b, c] = self.tri(i);
        // three.js STLExporter / Electron: (c - b) × (a - b)
        let n = cross(sub(c, b), sub(a, b));
        let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        if l > 0.0 { [n[0] / l, n[1] / l, n[2] / l] } else { [0.0, 0.0, 0.0] }
    }
}
