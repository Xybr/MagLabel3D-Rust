//! Text read-outs: the slicer pause guide, the magnet legend and the size badge.

use crate::geometry::Stats;
use crate::params::{ColorChangeMode, MagRetention, MagnetMount, MagnetShape, Params, TextMode};

/// Layer n (1-based) has its top at n × 0.2 mm; slicers pause *before* the given layer.
fn layer_of(z: f64) -> i64 {
    (z / 0.2).round() as i64 + 1
}

fn at(n: i64) -> String {
    format!("Layer {n} (Z = {} mm)", fixed(n as f64 * 0.2, 2))
}

/// JS `Number.prototype.toFixed`: like Rust's `{:.d}`, except that an exact tie rounds up
/// (JS picks the larger candidate) where Rust rounds to even.
pub fn fixed(x: f64, d: usize) -> String {
    let m = 10f64.powi(d as i32);
    let y = x * m;
    if (y - y.floor()) == 0.5 {
        return format!("{:.*}", d, (y.floor() + 1.0) / m);
    }
    format!("{:.*}", d, x)
}

pub fn pause_guide(p: &Params, s: &Stats) -> Vec<String> {
    let mut lines = Vec::new();
    if p.enable_magnets && p.magnet_mount == MagnetMount::Inserted {
        let how = if p.mag_retention == MagRetention::Glued { "glue" } else { "press" };
        lines.push(format!("• No pause needed: {how} magnets into the rear pockets after printing"));
    } else if p.enable_magnets {
        let roof = layer_of(s.cavity_z_max);
        lines.push(format!("• Insert Magnets: Add Pause before {}", at(roof)));
    } else {
        lines.push("• No pause needed".into());
    }
    match p.color_change_mode {
        ColorChangeMode::Auto => {
            let parts = if p.enable_face_layer { "Base, Face & Text" } else { "Base & Text" };
            lines.push(format!("• Colours: assign {parts} filaments; AMS changes them automatically"));
        }
        ColorChangeMode::Manual => {
            if p.text_mode == TextMode::Flush {
                lines.push("• Flush inlay can't be done with manual swaps (text and plate share layers): use Raised text".into());
            } else {
                if p.enable_face_layer {
                    if let Some(z) = s.face_split_z {
                        lines.push(format!("• Face Colour: Change filament before {}", at(layer_of(z))));
                    }
                }
                let text_layer = layer_of(s.effective_base_thickness);
                lines.push(if p.enable_face_layer {
                    format!("• Text Colour: Change back to Base filament before {}", at(text_layer))
                } else {
                    format!("• Text Colour: Change filament before {}", at(text_layer))
                });
                if p.enable_face_layer {
                    lines.push("• Note: the Edge Border prints in the face colour too (whole layers change)".into());
                }
            }
        }
    }
    lines
}

pub fn magnet_legend(p: &Params, s: &Stats) -> String {
    if !p.enable_magnets {
        return "Magnets Disabled".into();
    }
    let mut t = match p.magnet_shape {
        MagnetShape::Cylinder => format!("{}× Ø{}×{}mm Discs", s.mag_count, fixed(p.mag_diam, 1), fixed(p.mag_thick_cyl, 1)),
        MagnetShape::Rectangle => {
            format!(
                "{}× {}×{}×{}mm Bars",
                s.mag_count,
                fixed(p.mag_len, 1),
                fixed(p.mag_wid, 1),
                fixed(p.mag_thick_rect, 1)
            )
        }
    };
    t.push_str(match (p.magnet_mount, p.mag_retention) {
        (MagnetMount::Inserted, MagRetention::Glued) => " · Rear (Glued)",
        (MagnetMount::Inserted, MagRetention::Press) => " · Rear (Press)",
        (MagnetMount::Embedded, _) => " · Embedded",
    });
    t
}

pub fn dims_badge(s: &Stats) -> String {
    format!(
        "{} × {} × {} mm",
        fixed(s.plate_width, 1),
        fixed(s.plate_height, 1),
        fixed(s.total_thickness, 1)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_guide() {
        let p = Params::default();
        let s = Stats { cavity_z_max: 2.8, effective_base_thickness: 3.4, ..Default::default() };
        let g = pause_guide(&p, &s);
        assert_eq!(g[0], "• Insert Magnets: Add Pause before Layer 15 (Z = 3.00 mm)");
        assert!(g[1].contains("AMS"));
        assert_eq!(fixed(54.25, 1), "54.3");
        assert_eq!(fixed(1.005, 2), "1.00");
    }
}
