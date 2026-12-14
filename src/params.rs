//! The label's parametric settings. Field names, defaults and slider ranges follow the
//! Electron app (`DEFAULT_STATE` in `app/index.html`) so both build the same label.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TextMode {
    /// Letters extrude above the plate.
    Raised,
    /// Letters sit flush in pockets cut into the plate (multi-material).
    Flush,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MagnetShape {
    Cylinder,
    Rectangle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MagnetMount {
    /// Sealed inside the plate; the print pauses so the magnets can be dropped in.
    Embedded,
    /// Open pockets on the back; magnets are pressed or glued in after printing.
    Inserted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MagRetention {
    Press,
    Glued,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ColorChangeMode {
    /// AMS / tool changer: colours come from the per-part filaments in the 3MF.
    Auto,
    /// Single filament: pause and swap at each colour boundary.
    Manual,
}

/// Default fit tolerance per mounting style (embedded, press fit, glued).
pub const TOL_EMBEDDED: f64 = 0.25;
pub const TOL_PRESS: f64 = 0.10;
pub const TOL_GLUED: f64 = 0.30;

/// The swatches offered under each filament colour picker.
pub const FILAMENT_SWATCHES: [&str; 8] = [
    "#1e242b", "#f8fafc", "#10b981", "#3b82f6", "#f59e0b", "#ef4444", "#8b5cf6", "#ec4899",
];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Params {
    pub text: String,
    pub font_index: usize,
    pub text_mode: TextMode,
    pub font_size: f64,
    pub letter_spacing: f64,
    /// Degrees of rightward lean (0 = upright).
    pub italic_slant: f64,
    /// Also shear the base plate and rim into a parallelogram.
    pub slant_plate: bool,
    pub text_height: f64,
    pub pad_x: f64,
    pub pad_y: f64,
    pub corner_radius: f64,
    pub base_thickness: f64,
    pub enable_rim: bool,
    pub enable_magnets: bool,
    pub magnet_shape: MagnetShape,
    pub magnet_mount: MagnetMount,
    pub mag_retention: MagRetention,
    pub mag_diam: f64,
    pub mag_thick_cyl: f64,
    pub mag_len: f64,
    pub mag_wid: f64,
    pub mag_thick_rect: f64,
    pub mag_tol: f64,
    pub mag_floor: f64,
    pub auto_mag_count: bool,
    pub manual_mag_count: u32,
    pub base_color: String,
    pub text_color: String,
    pub enable_face_layer: bool,
    pub face_thickness: f64,
    pub face_border: f64,
    pub face_color: String,
    pub color_change_mode: ColorChangeMode,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            text: "M3 × 12mm".into(),
            font_index: 0,
            text_mode: TextMode::Raised,
            font_size: 12.0,
            letter_spacing: 0.4,
            italic_slant: 0.0,
            slant_plate: true,
            text_height: 1.2,
            pad_x: 6.0,
            pad_y: 4.5,
            corner_radius: 3.0,
            base_thickness: 3.2,
            enable_rim: false,
            enable_magnets: true,
            magnet_shape: MagnetShape::Cylinder,
            magnet_mount: MagnetMount::Embedded,
            mag_retention: MagRetention::Press,
            mag_diam: 8.0,
            mag_thick_cyl: 2.0,
            mag_len: 12.0,
            mag_wid: 6.0,
            mag_thick_rect: 2.0,
            mag_tol: TOL_EMBEDDED,
            mag_floor: 0.6,
            auto_mag_count: true,
            manual_mag_count: 2,
            base_color: "#1e242b".into(),
            text_color: "#10b981".into(),
            enable_face_layer: false,
            face_thickness: 0.6,
            face_border: 1.2,
            face_color: "#f8fafc".into(),
            color_change_mode: ColorChangeMode::Auto,
        }
    }
}

impl Params {
    /// The tolerance preset for the current mounting / retention choice.
    pub fn tolerance_preset(&self) -> f64 {
        match (self.magnet_mount, self.mag_retention) {
            (MagnetMount::Embedded, _) => TOL_EMBEDDED,
            (MagnetMount::Inserted, MagRetention::Press) => TOL_PRESS,
            (MagnetMount::Inserted, MagRetention::Glued) => TOL_GLUED,
        }
    }

    /// Nominal magnet thickness for the selected shape.
    pub fn mag_thickness(&self) -> f64 {
        match self.magnet_shape {
            MagnetShape::Cylinder => self.mag_thick_cyl,
            MagnetShape::Rectangle => self.mag_thick_rect,
        }
    }
}

/// Parses `#rrggbb` into RGB bytes (black on bad input).
pub fn parse_hex(hex: &str) -> [u8; 3] {
    let h = hex.trim().trim_start_matches('#');
    if h.len() != 6 {
        return [0, 0, 0];
    }
    let b = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).unwrap_or(0);
    [b(0), b(2), b(4)]
}

pub fn to_hex(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

/// Mirrors the Electron `sanitizeFilename`: keep `[A-Za-z0-9_-]`, collapse the rest to `_`,
/// trim underscores at the ends, at most 32 characters.
pub fn sanitize_filename(s: &str) -> String {
    let mut out = String::new();
    let mut last_us = false;
    for ch in s.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
            last_us = false;
        } else if !last_us {
            out.push('_');
            last_us = true;
        }
    }
    let trimmed: String = out.trim_matches('_').chars().take(32).collect();
    if trimmed.is_empty() { "maglabel".into() } else { trimmed }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filename() {
        assert_eq!(sanitize_filename("M3 × 12mm"), "M3_12mm");
        assert_eq!(sanitize_filename("   "), "maglabel");
        assert_eq!(sanitize_filename("__a__"), "a");
    }

    #[test]
    fn hex() {
        assert_eq!(parse_hex("#10b981"), [0x10, 0xb9, 0x81]);
        assert_eq!(to_hex([0x10, 0xb9, 0x81]), "#10b981");
    }
}

impl Params {
    /// Defaults overridden by a JSON object of camelCase fields, with the side effects the
    /// app's controls have: choosing a mounting or retention loads its tolerance preset (unless
    /// `magTol` is given too), and turning on the accent face links the text colour to the base.
    pub fn from_overrides(v: &serde_json::Value) -> Result<Params, String> {
        let mut merged = serde_json::to_value(Params::default()).map_err(|e| e.to_string())?;
        if let (Some(dst), Some(src)) = (merged.as_object_mut(), v.as_object()) {
            for (k, val) in src {
                dst.insert(k.clone(), val.clone());
            }
        }
        let mut p: Params = serde_json::from_value(merged).map_err(|e| e.to_string())?;
        let has = |k: &str| v.get(k).is_some();
        if (has("magnetMount") || has("magRetention")) && !has("magTol") {
            p.mag_tol = p.tolerance_preset();
        }
        if p.enable_face_layer && !has("textColor") {
            p.text_color = p.base_color.clone();
        }
        Ok(p)
    }
}
