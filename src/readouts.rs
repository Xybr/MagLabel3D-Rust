//! The read-outs the Electron app shows next to the model, as plain strings.

use crate::geometry::LabelModel;
use crate::guide::{self, fixed};
use crate::params::Params;

#[derive(Clone, Debug, PartialEq)]
pub struct Readouts {
    pub status: String,
    pub tris: String,
    pub dims: String,
    pub guide: Vec<String>,
    pub legend: String,
    pub base_thickness: String,
    pub mag_count: String,
    pub clamped: bool,
}

/// `1234567` -> `"1,234,567"` (en-US `toLocaleString`).
pub fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub fn readouts(p: &Params, m: &LabelModel) -> Readouts {
    let s = &m.stats;
    Readouts {
        status: if m.watertight() {
            "Watertight Manifold".into()
        } else {
            format!("Open edges: {} edges", m.open_edges())
        },
        tris: format!("{} tris", thousands(m.tri_count())),
        dims: guide::dims_badge(s),
        guide: guide::pause_guide(p, s),
        legend: guide::magnet_legend(p, s),
        base_thickness: format!("{} mm", fixed(s.effective_base_thickness, 1)),
        mag_count: if p.auto_mag_count { format!("Auto ({})", s.mag_count) } else { format!("{}× Manual", s.mag_count) },
        clamped: s.was_clamped,
    }
}
