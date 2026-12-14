//! 2D outlines: rounded rectangles, circles, the non-zero union of glyph contours (Clipper2),
//! affine transforms (italic shear), and extrusion of a region into a closed prism mesh.

use crate::mesh::Mesh;
use clipper2_rust::{FillRule, Path64, Paths64, Point64, PolyTree64};

pub type Ring = Vec<[f64; 2]>;

/// A filled region: a counter-clockwise outer ring with clockwise holes.
#[derive(Clone, Debug, Default)]
pub struct Shape {
    pub outer: Ring,
    pub holes: Vec<Ring>,
}

/// Signed area (positive = counter-clockwise).
pub fn ring_area(r: &[[f64; 2]]) -> f64 {
    let n = r.len();
    let mut a = 0.0;
    for i in 0..n {
        let p = r[i];
        let q = r[(i + 1) % n];
        a += p[0] * q[1] - q[0] * p[1];
    }
    a * 0.5
}

impl Shape {
    pub fn simple(outer: Ring) -> Shape {
        Shape { outer, holes: Vec::new() }.oriented()
    }

    /// Outer counter-clockwise, holes clockwise.
    pub fn oriented(mut self) -> Shape {
        if ring_area(&self.outer) < 0.0 {
            self.outer.reverse();
        }
        for h in &mut self.holes {
            if ring_area(h) > 0.0 {
                h.reverse();
            }
        }
        self
    }

    pub fn map(&self, f: impl Fn([f64; 2]) -> [f64; 2]) -> Shape {
        Shape {
            outer: self.outer.iter().map(|&p| f(p)).collect(),
            holes: self.holes.iter().map(|h| h.iter().map(|&p| f(p)).collect()).collect(),
        }
        .oriented()
    }
}

pub fn map_shapes(shapes: &[Shape], f: impl Fn([f64; 2]) -> [f64; 2] + Copy) -> Vec<Shape> {
    shapes.iter().map(|s| s.map(f)).collect()
}

/// Bounding box `[min_x, min_y, max_x, max_y]` of all outer rings (holes lie inside them).
pub fn bounds(shapes: &[Shape]) -> Option<[f64; 4]> {
    let mut b = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    let mut any = false;
    for s in shapes {
        for p in &s.outer {
            any = true;
            b[0] = b[0].min(p[0]);
            b[1] = b[1].min(p[1]);
            b[2] = b[2].max(p[0]);
            b[3] = b[3].max(p[1]);
        }
    }
    any.then_some(b)
}

/// The Electron app's `createRoundedRectShape`: centred on the origin, true circular corners
/// sampled the way three.js samples `absarc` with `curveSegments: 24` (48 segments a corner).
pub fn rounded_rect(width: f64, height: f64, radius: f64) -> Ring {
    let r = radius.min(width / 2.0 - 0.01).min(height / 2.0 - 0.01);
    let x = -width / 2.0;
    let y = -height / 2.0;
    if r <= 0.01 {
        return vec![[x, y], [x + width, y], [x + width, y + height], [x, y + height]];
    }
    const SEG: usize = 48;
    let h = std::f64::consts::FRAC_PI_2;
    let mut pts: Ring = Vec::with_capacity(4 * (SEG + 1));
    let mut push = |p: [f64; 2], pts: &mut Ring| {
        if let Some(last) = pts.last() {
            if (last[0] - p[0]).abs() < 1e-12 && (last[1] - p[1]).abs() < 1e-12 {
                return;
            }
        }
        pts.push(p);
    };
    let corners = [
        (x + width - r, y + r, -h),
        (x + width - r, y + height - r, 0.0),
        (x + r, y + height - r, h),
        (x + r, y + r, 2.0 * h),
    ];
    push([x + r, y], &mut pts);
    for (cx, cy, a0) in corners {
        for s in 0..=SEG {
            let a = a0 + h * s as f64 / SEG as f64;
            push([cx + r * a.cos(), cy + r * a.sin()], &mut pts);
        }
    }
    // drop a closing duplicate of the first point
    if pts.len() > 1 {
        let (f, l) = (pts[0], *pts.last().unwrap());
        if (f[0] - l[0]).abs() < 1e-9 && (f[1] - l[1]).abs() < 1e-9 {
            pts.pop();
        }
    }
    pts
}

/// The XY outline of three.js `CylinderGeometry(r, r, h, segments)` rotated +90° about X:
/// vertex i sits at (r·sin θ, −r·cos θ), θ = 2πi/segments.
pub fn cylinder_ring(cx: f64, cy: f64, r: f64, segments: usize) -> Ring {
    (0..segments)
        .map(|i| {
            let t = i as f64 / segments as f64 * std::f64::consts::TAU;
            [cx + r * t.sin(), cy - r * t.cos()]
        })
        .collect()
}

pub fn rect_ring(cx: f64, cy: f64, w: f64, h: f64) -> Ring {
    vec![
        [cx - w / 2.0, cy - h / 2.0],
        [cx + w / 2.0, cy - h / 2.0],
        [cx + w / 2.0, cy + h / 2.0],
        [cx - w / 2.0, cy + h / 2.0],
    ]
}

// ---------------------------------------------------------------------------------------
// Clipper2 union (integer coordinates, 1e-5 mm resolution as in the Electron app)
// ---------------------------------------------------------------------------------------

const SCALE: f64 = 100_000.0;

fn to_path(r: &[[f64; 2]]) -> Path64 {
    r.iter().map(|p| Point64::new((p[0] * SCALE).round() as i64, (p[1] * SCALE).round() as i64)).collect()
}

fn from_path(p: &Path64) -> Ring {
    let mut ring: Ring = Vec::with_capacity(p.len());
    for pt in p {
        let v = [pt.x as f64 / SCALE, pt.y as f64 / SCALE];
        if let Some(l) = ring.last() {
            if ((v[0] - l[0]).powi(2) + (v[1] - l[1]).powi(2)).sqrt() <= 1e-4 {
                continue;
            }
        }
        ring.push(v);
    }
    if ring.len() >= 3 {
        let (f, l) = (ring[0], *ring.last().unwrap());
        if ((f[0] - l[0]).powi(2) + (f[1] - l[1]).powi(2)).sqrt() <= 1e-4 {
            ring.pop();
        }
    }
    ring
}

/// Non-zero union of arbitrary contours into clean shapes with an exact outer/hole hierarchy
/// (the Electron app's Clipper `SimplifyPolygons` + `CleanPolygons` + union PolyTree step).
pub fn union_nonzero(contours: &[Ring]) -> Vec<Shape> {
    let subj: Paths64 = contours.iter().filter(|c| c.len() >= 3).map(|c| to_path(c)).collect();
    if subj.is_empty() {
        return Vec::new();
    }
    let merged = clipper2_rust::union_subjects_64(&subj, FillRule::NonZero);
    // CleanPolygons(0.002 mm): drop vertices that barely deviate from their neighbours
    let cleaned = clipper2_rust::simplify_paths(&merged, 0.002 * SCALE, true);
    let mut tree = PolyTree64::new();
    clipper2_rust::boolean_op_tree_64(
        clipper2_rust::ClipType::Union,
        FillRule::NonZero,
        &cleaned,
        &Paths64::new(),
        &mut tree,
    );
    let mut shapes = Vec::new();
    for &child in tree.nodes[0].children() {
        process_outer(&tree, child, &mut shapes);
    }
    shapes
}

fn process_outer(tree: &PolyTree64, idx: usize, out: &mut Vec<Shape>) {
    let node = &tree.nodes[idx];
    let outer = from_path(node.polygon());
    if outer.len() < 3 || ring_area(&outer).abs() < 1e-5 {
        return;
    }
    let mut shape = Shape { outer, holes: Vec::new() };
    for &h in node.children() {
        let hn = &tree.nodes[h];
        let hole = from_path(hn.polygon());
        if hole.len() >= 3 && ring_area(&hole).abs() >= 1e-5 {
            shape.holes.push(hole);
        }
        for &island in hn.children() {
            process_outer(tree, island, out);
        }
    }
    out.push(shape.oriented());
}

/// Union of already-clean shapes (e.g. letters + rim, or several pocket cutters).
pub fn union_shapes(shapes: &[Shape]) -> Vec<Shape> {
    let mut rings: Vec<Ring> = Vec::new();
    for s in shapes {
        let s = s.clone().oriented();
        rings.push(s.outer);
        rings.extend(s.holes);
    }
    let subj: Paths64 = rings.iter().filter(|c| c.len() >= 3).map(|c| to_path(c)).collect();
    if subj.is_empty() {
        return Vec::new();
    }
    let mut tree = PolyTree64::new();
    clipper2_rust::boolean_op_tree_64(
        clipper2_rust::ClipType::Union,
        FillRule::NonZero,
        &subj,
        &Paths64::new(),
        &mut tree,
    );
    let mut out = Vec::new();
    for &child in tree.nodes[0].children() {
        process_outer(&tree, child, &mut out);
    }
    out
}

/// Grows (delta > 0) or shrinks (delta < 0) shapes by `delta` mm, mitred corners.
pub fn offset_shapes(shapes: &[Shape], delta: f64) -> Vec<Shape> {
    let mut paths = Paths64::new();
    for s in shapes {
        let s = s.clone().oriented();
        paths.push(to_path(&s.outer));
        for h in &s.holes {
            paths.push(to_path(h));
        }
    }
    let grown = clipper2_rust::inflate_paths_64(
        &paths,
        delta * SCALE,
        clipper2_rust::JoinType::Miter,
        clipper2_rust::EndType::Polygon,
        2.0,
        0.0,
    );
    let mut tree = PolyTree64::new();
    clipper2_rust::boolean_op_tree_64(
        clipper2_rust::ClipType::Union,
        FillRule::Positive,
        &grown,
        &Paths64::new(),
        &mut tree,
    );
    let mut out = Vec::new();
    for &child in tree.nodes[0].children() {
        process_outer(&tree, child, &mut out);
    }
    out
}

// ---------------------------------------------------------------------------------------
// Extrusion
// ---------------------------------------------------------------------------------------

/// Like [`extrude`], but guaranteed watertight even after the 5e-4 mm export weld. Outlines
/// whose rings touch at a single point (e.g. the counter of Bebas Neue's "4") give a cap
/// the triangulator cannot close, and a vertex the weld turns non-manifold; those outlines
/// are shrunk by a few microns, which opens the touching point, and extruded again.
pub fn extrude_watertight(shapes: &[Shape], z0: f64, z1: f64) -> Mesh {
    let ok = |m: &Mesh| m.check_watertight().watertight && m.cleaned().1.watertight;
    let mut out = Mesh::default();
    for shape in shapes {
        let one = std::slice::from_ref(shape);
        let mut m = extrude(one, z0, z1);
        if !ok(&m) {
            for delta in [-0.003, -0.01, -0.03] {
                let shrunk = offset_shapes(one, delta);
                let candidate = extrude(&shrunk, z0, z1);
                if ok(&candidate) {
                    m = candidate;
                    break;
                }
            }
        }
        out.append(&m);
    }
    out
}

/// Triangulates a shape (outer + holes). Returns triangles as indices into the flattened
/// point list `outer ++ holes...`, each counter-clockwise.
fn triangulate(shape: &Shape) -> Vec<[usize; 3]> {
    let mut data: Vec<f64> = Vec::new();
    let mut hole_idx: Vec<usize> = Vec::new();
    let mut pts: Vec<[f64; 2]> = Vec::new();
    for p in &shape.outer {
        data.extend_from_slice(p);
        pts.push(*p);
    }
    for h in &shape.holes {
        hole_idx.push(pts.len());
        for p in h {
            data.extend_from_slice(p);
            pts.push(*p);
        }
    }
    let idx = earcutr::earcut(&data, &hole_idx, 2).unwrap_or_default();
    let mut tris = Vec::with_capacity(idx.len() / 3);
    for t in idx.chunks_exact(3) {
        let (a, b, c) = (pts[t[0]], pts[t[1]], pts[t[2]]);
        let cross = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        if cross >= 0.0 {
            tris.push([t[0], t[1], t[2]]);
        } else {
            tris.push([t[0], t[2], t[1]]);
        }
    }
    tris
}

/// Extrudes shapes between z0 and z1 into one closed, consistently oriented mesh.
pub fn extrude(shapes: &[Shape], z0: f64, z1: f64) -> Mesh {
    let mut m = Mesh::default();
    for shape in shapes {
        let shape = shape.clone().oriented();
        let base = m.positions.len() as u32;
        let rings: Vec<&Ring> = std::iter::once(&shape.outer).chain(shape.holes.iter()).collect();
        let n: usize = rings.iter().map(|r| r.len()).sum();
        // bottom vertices [0, n), top vertices [n, 2n)
        for z in [z0, z1] {
            for r in &rings {
                for p in r.iter() {
                    m.positions.push([p[0], p[1], z]);
                }
            }
        }
        for t in triangulate(&shape) {
            let (a, b, c) = (t[0] as u32, t[1] as u32, t[2] as u32);
            m.tris.push([base + n as u32 + a, base + n as u32 + b, base + n as u32 + c]); // top, CCW
            m.tris.push([base + a, base + c, base + b]); // bottom, reversed
        }
        let mut start = 0usize;
        for r in &rings {
            let len = r.len();
            for i in 0..len {
                let a = (start + i) as u32;
                let b = (start + (i + 1) % len) as u32;
                let (a0, b0) = (base + a, base + b);
                let (a1, b1) = (a0 + n as u32, b0 + n as u32);
                m.tris.push([a0, b0, b1]);
                m.tris.push([a0, b1, a1]);
            }
            start += len;
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounded_rect_has_48_segments_per_corner() {
        let r = rounded_rect(54.0, 21.0, 3.0);
        assert_eq!(r.len(), 4 * 49);
        assert!(ring_area(&r) > 0.0);
    }

    #[test]
    fn union_of_overlapping_squares() {
        let a = rect_ring(0.0, 0.0, 2.0, 2.0);
        let b = rect_ring(1.0, 0.0, 2.0, 2.0);
        let u = union_nonzero(&[a, b]);
        assert_eq!(u.len(), 1);
        assert!((ring_area(&u[0].outer) - 6.0).abs() < 1e-6);
    }

    #[test]
    fn extruded_ring_with_hole_is_closed() {
        let s = Shape { outer: rect_ring(0.0, 0.0, 4.0, 4.0), holes: vec![rect_ring(0.0, 0.0, 2.0, 2.0)] }.oriented();
        let m = extrude(&[s], 0.0, 1.0);
        let report = m.check_watertight();
        assert!(report.watertight, "{report:?}");
        assert!((m.volume() - 12.0).abs() < 1e-9);
    }
}
