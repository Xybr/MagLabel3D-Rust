//! Builds the label solids from the parameters: a port of `rebuildLabelGeometry()` in the
//! Electron app. Every solid is a vertical prism of a 2D outline, so outlines are prepared in
//! 2D (Clipper2), extruded, and the plate's pockets and recesses are cut with 3D booleans.

use crate::csg;
use crate::font::LabelFont;
use crate::mesh::{Mesh, WatertightReport};
use crate::params::{MagnetMount, MagnetShape, Params, TextMode};
use crate::poly2d::{self, Shape};

pub const LAYER_H: f64 = 0.2;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stats {
    pub plate_width: f64,
    pub plate_height: f64,
    pub total_thickness: f64,
    pub effective_base_thickness: f64,
    pub mag_count: usize,
    pub mag_positions: Vec<f64>,
    pub cavity_z_min: f64,
    pub cavity_z_max: f64,
    pub face_split_z: Option<f64>,
    pub was_clamped: bool,
}

#[derive(Clone, Debug, Default)]
pub struct LabelModel {
    /// The plate body (with pockets and recesses cut).
    pub base: Mesh,
    /// Letters (+ rim). `None` when there is nothing to print in the text colour.
    pub text: Option<Mesh>,
    /// The accent face panel, when enabled.
    pub face: Option<Mesh>,
    pub stats: Stats,
    pub base_check: WatertightReport,
    pub text_check: Option<WatertightReport>,
    pub face_check: Option<WatertightReport>,
}

impl LabelModel {
    pub fn watertight(&self) -> bool {
        self.base_check.watertight
            && self.text_check.as_ref().is_none_or(|r| r.watertight)
            && self.face_check.as_ref().is_none_or(|r| r.watertight)
    }
    pub fn open_edges(&self) -> usize {
        self.base_check.boundary_edges
            + self.text_check.as_ref().map_or(0, |r| r.boundary_edges)
            + self.face_check.as_ref().map_or(0, |r| r.boundary_edges)
    }
    pub fn tri_count(&self) -> usize {
        self.base.tris.len()
            + self.text.as_ref().map_or(0, |m| m.tris.len())
            + self.face.as_ref().map_or(0, |m| m.tris.len())
    }
}

/// JS `Number(x.toFixed(d))`.
pub fn round_to(x: f64, d: i32) -> f64 {
    let m = 10f64.powi(d);
    (x * m).round() / m
}

fn shear(k: f64, pivot_y: f64) -> impl Fn([f64; 2]) -> [f64; 2] + Copy {
    move |p: [f64; 2]| [p[0] + k * (p[1] - pivot_y), p[1]]
}

pub fn build_label(p: &Params, font: &LabelFont) -> Result<LabelModel, String> {
    // 1. Text outlines
    let text = if p.text.trim().is_empty() { " " } else { p.text.as_str() };
    let contours = font.text_contours(text, p.font_size, p.letter_spacing);
    let text_shapes = poly2d::union_nonzero(&contours);

    let mut text_width = 24.0;
    let mut text_height_2d = p.font_size;
    let mut text_center_x = 0.0;
    let mut text_center_y = 0.0;

    // Italic slant: x' = x + k·(y − pivot). Text shears about its own vertical centre; the
    // plate and rim about y = 0, where the centred text ends up. Pockets are never sheared.
    let k = p.italic_slant.to_radians().tan();
    let has_slant = k.abs() > 1e-6;
    let slant_plate = has_slant && p.slant_plate;

    if let Some(bb) = poly2d::bounds(&text_shapes) {
        text_center_y = (bb[1] + bb[3]) / 2.0;
        let upright_center_x = (bb[0] + bb[2]) / 2.0;
        let upright_width = bb[2] - bb[0];
        text_height_2d = (bb[3] - bb[1]).max(4.0);
        let sb = if has_slant {
            poly2d::bounds(&poly2d::map_shapes(&text_shapes, shear(k, text_center_y))).unwrap_or(bb)
        } else {
            bb
        };
        if slant_plate {
            text_width = upright_width.max(4.0);
            text_center_x = upright_center_x;
        } else {
            text_width = (sb[2] - sb[0]).max(4.0);
            text_center_x = (sb[0] + sb[2]) / 2.0;
        }
    }

    // 2. Plate size (room for the magnet pockets)
    let cyl = p.magnet_shape == MagnetShape::Cylinder;
    let cavity_height = p.mag_thickness() + p.mag_tol;
    let fx = if cyl { p.mag_diam + p.mag_tol } else { p.mag_len + p.mag_tol };
    let fy = if cyl { p.mag_diam + p.mag_tol } else { p.mag_wid + p.mag_tol };

    let min_plate_w = if p.enable_magnets { fx + 4.0 + if slant_plate { k * fy } else { 0.0 } } else { 12.0 };
    let min_plate_h = if p.enable_magnets { fy + 3.2 } else { 10.0 };
    let plate_w = round_to((text_width + p.pad_x * 2.0).max(min_plate_w), 2);
    let plate_h = round_to((text_height_2d + p.pad_y * 2.0).max(min_plate_h), 2);

    // 3. Thickness: roof above the pockets, floor under a flush inlay, layer grid
    let flush = p.text_mode == TextMode::Flush;
    let min_top_bridge = 0.6 + if flush { p.text_height } else { 0.0 };
    let inserted = p.magnet_mount == MagnetMount::Inserted;
    let cavity_top_z = if inserted {
        round_to(cavity_height, 2)
    } else {
        round_to(((p.mag_floor + cavity_height) / LAYER_H - 1e-6).ceil() * LAYER_H, 2)
    };
    let face_t = if p.enable_face_layer { p.face_thickness } else { 0.0 };
    let face_roof_need = if face_t > 0.0 { face_t + 0.2 } else { 0.0 };
    let raw_min_base = if p.enable_magnets {
        cavity_top_z + min_top_bridge.max(face_roof_need)
    } else {
        1.6f64.max(min_top_bridge).max(if face_t > 0.0 { face_t + 0.4 } else { 0.0 })
    };
    let min_required = round_to((raw_min_base / LAYER_H - 1e-6).ceil() * LAYER_H, 2);
    let mut eff = p.base_thickness;
    let mut was_clamped = false;
    if eff < min_required {
        eff = min_required;
        was_clamped = true;
    }

    // 4. Magnet count and X positions
    let slant_end_allowance = if slant_plate { k * fy / 2.0 } else { 0.0 };
    let end_margin = 3.5f64.max(p.corner_radius * 0.75) + slant_end_allowance;
    let usable_span = (plate_w - end_margin * 2.0 - fx).max(0.0);
    let min_spacing = fx + 4.0;
    let max_fitting = ((usable_span / min_spacing).floor() as i64 + 1).max(1) as usize;
    let mut mag_count = 1usize;
    if p.enable_magnets {
        mag_count = if p.auto_mag_count {
            (((plate_w - end_margin * 2.0) / (fx + 8.0)).floor().max(1.0) as usize).min(6)
        } else {
            (p.manual_mag_count.max(1) as usize).min(max_fitting)
        };
    }
    let mut mag_positions = Vec::new();
    if p.enable_magnets {
        if mag_count == 1 {
            mag_positions.push(0.0);
        } else {
            let span = (plate_w - end_margin * 2.0 - fx).max(0.0);
            let step = span / (mag_count - 1) as f64;
            let start = -span / 2.0;
            for i in 0..mag_count {
                mag_positions.push(round_to(start + i as f64 * step, 3));
            }
        }
    }

    // 5. Plate body, with the face-panel recess
    let plate_shear = shear(k, 0.0);
    let maybe_shear_plate = |s: Shape| if slant_plate { s.map(plate_shear) } else { s };
    let face_split_z = round_to(eff - face_t, 3);
    let plate_shape = maybe_shear_plate(Shape::simple(poly2d::rounded_rect(plate_w, plate_h, p.corner_radius)));
    let mut base = poly2d::extrude(&[plate_shape.clone()], 0.0, eff);

    let mut face_shape: Option<Shape> = None;
    if face_t > 0.0 {
        let border = p.face_border;
        let border_x = if slant_plate { border / k.atan().cos() } else { border };
        let fs = maybe_shear_plate(Shape::simple(poly2d::rounded_rect(
            (plate_w - border_x * 2.0).max(2.0),
            (plate_h - border * 2.0).max(2.0),
            (p.corner_radius - border).max(0.0),
        )));
        // The cutter pokes above the top so no faces are coplanar
        let recess = poly2d::extrude(&[fs.clone()], face_split_z, face_split_z + face_t + 0.5);
        base = csg::subtract(&base, &recess)?;
        face_shape = Some(fs);
    }

    // 6. Magnet pockets: sealed inside, or open at the back
    let cavity_z_min = if inserted { 0.0 } else { p.mag_floor };
    let cavity_z_max = cavity_top_z;
    let cutter_z_min = if inserted { -0.5 } else { cavity_z_min };
    if p.enable_magnets && !mag_positions.is_empty() {
        let pockets: Vec<Shape> = mag_positions
            .iter()
            .map(|&mx| {
                Shape::simple(if cyl {
                    poly2d::cylinder_ring(mx, 0.0, fx / 2.0, 40)
                } else {
                    poly2d::rect_ring(mx, 0.0, fx, fy)
                })
            })
            .collect();
        let cutter = poly2d::extrude(&poly2d::union_shapes(&pockets), cutter_z_min, cavity_z_max);
        base = csg::subtract(&base, &cutter)?;
    }

    // 7. Letters and rim (one solid), plus the flush-mode pocket cutters
    let depth = p.text_height;
    let text_z_start = if flush { eff - depth } else { eff };
    let placed_text: Vec<Shape> = {
        let sh = shear(k, text_center_y);
        poly2d::map_shapes(&text_shapes, move |q| {
            let s = if has_slant { sh(q) } else { q };
            [s[0] - text_center_x, s[1] - text_center_y]
        })
    };
    let mut text_parts: Vec<Shape> = placed_text.clone();
    let mut cutter_parts: Vec<Shape> = if flush { placed_text } else { Vec::new() };
    if p.enable_rim {
        let rim_t = 1.2;
        let inner = poly2d::rounded_rect(
            (plate_w - rim_t * 2.0).max(4.0),
            (plate_h - rim_t * 2.0).max(4.0),
            (p.corner_radius - rim_t).max(0.0),
        );
        let rim = Shape { outer: poly2d::rounded_rect(plate_w, plate_h, p.corner_radius), holes: vec![inner.clone()] }.oriented();
        text_parts.push(maybe_shear_plate(rim));
        if flush {
            let rim_cutter = Shape {
                outer: poly2d::rounded_rect(plate_w + 4.0, plate_h + 4.0, p.corner_radius + 2.0),
                holes: vec![inner],
            }
            .oriented();
            cutter_parts.push(maybe_shear_plate(rim_cutter));
        }
    }
    let has_text = !text_parts.is_empty();
    let text_mesh = if has_text {
        Some(poly2d::extrude_watertight(&poly2d::union_shapes(&text_parts), text_z_start, text_z_start + depth))
    } else {
        None
    };

    // 7b. Accent face panel
    let mut face = face_shape.as_ref().map(|fs| poly2d::extrude(&[fs.clone()], face_split_z, face_split_z + face_t));

    // 8. Flush inlay: cut matching pockets so the parts never overlap
    if flush && !cutter_parts.is_empty() {
        let cutter_2d = poly2d::union_shapes(&cutter_parts);
        let top = text_z_start + depth + 0.5;
        const EPS: f64 = 0.01;
        // Lift the body cutter's floor off the recess floor when they would be coplanar
        let body_floor = if face_t > 0.0 && (text_z_start - face_split_z).abs() < EPS {
            face_split_z + 0.02
        } else {
            text_z_start
        };
        base = csg::subtract(&base, &poly2d::extrude_watertight(&cutter_2d, body_floor, top))?;
        if let Some(f) = face.take() {
            // A pocket through the whole slab: drop the cutter's floor below it
            let face_floor = if text_z_start <= face_split_z + EPS { face_split_z - 0.5 } else { text_z_start };
            face = Some(csg::subtract(&f, &poly2d::extrude_watertight(&cutter_2d, face_floor, top))?);
        }
    }

    // 9. Clean up and verify every part
    let (base, base_check) = base.cleaned();
    let (text_mesh, text_check) = match text_mesh {
        Some(m) => {
            let (m, r) = m.cleaned();
            (Some(m), Some(r))
        }
        None => (None, None),
    };
    let (face, face_check) = match face {
        Some(m) => {
            let (m, r) = m.cleaned();
            (Some(m), Some(r))
        }
        None => (None, None),
    };

    let total_thickness = if flush { eff } else { round_to(eff + p.text_height, 2) };
    Ok(LabelModel {
        base,
        text: text_mesh,
        face,
        stats: Stats {
            plate_width: plate_w,
            plate_height: plate_h,
            total_thickness,
            effective_base_thickness: eff,
            mag_count,
            mag_positions,
            cavity_z_min: round_to(cavity_z_min, 2),
            cavity_z_max: round_to(cavity_z_max, 2),
            face_split_z: (face_t > 0.0).then_some(face_split_z),
            was_clamped,
        },
        base_check,
        text_check,
        face_check,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn font() -> LabelFont {
        LabelFont::bundled(0).unwrap()
    }

    #[test]
    fn default_label_is_watertight() {
        let m = build_label(&Params::default(), &font()).unwrap();
        assert!(m.watertight(), "open edges: {}", m.open_edges());
        assert_eq!(m.stats.mag_count, 4);
        assert!(m.text.is_some());
        assert!(m.base.volume() > 0.0);
    }
}

#[cfg(test)]
mod sweep {
    use super::*;
    use crate::params::*;

    /// Every bundled font through the trickiest combinations must give watertight parts.
    #[test]
    fn every_font_and_mode_is_watertight() {
        let variants: Vec<Params> = vec![
            Params { text: "AVATAR Wy To 42".into(), ..Default::default() },
            Params { text: "Q&@ % gjpqy\nÆØÅ éè".into(), text_mode: TextMode::Flush, enable_rim: true, ..Default::default() },
            Params {
                text: "Slanted 0Oo8".into(),
                italic_slant: 20.0,
                enable_face_layer: true,
                text_mode: TextMode::Flush,
                magnet_mount: MagnetMount::Inserted,
                magnet_shape: MagnetShape::Rectangle,
                ..Default::default()
            },
        ];
        let mut bad = Vec::new();
        for (fi, b) in crate::font::BUNDLED_FONTS.iter().enumerate() {
            let font = LabelFont::bundled(fi).unwrap();
            for (vi, v) in variants.iter().enumerate() {
                match build_label(v, &font) {
                    Ok(m) if m.watertight() => {}
                    Ok(m) => bad.push(format!("{} v{vi}: {} open edges", b.name, m.open_edges())),
                    Err(e) => bad.push(format!("{} v{vi}: {e}", b.name)),
                }
            }
        }
        assert!(bad.is_empty(), "{bad:#?}");
    }
}
