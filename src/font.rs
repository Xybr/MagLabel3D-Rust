//! Label fonts: the 16 bundled TTFs, custom font loading, glyph outlines flattened to
//! polygons, and kerning. Layout follows opentype.js 1.3.4 as the Electron app uses it, so
//! letters land in the same places: advance widths from `hmtx`, GPOS pair kerning from the
//! default script ('DFLT', else 'latn'), else the legacy `kern` table.

use std::sync::Arc;
use ttf_parser::{Face, GlyphId, OutlineBuilder, Tag};

pub struct BundledFont {
    pub name: &'static str,
    pub data: &'static [u8],
}

macro_rules! font {
    ($name:expr, $file:expr) => {
        BundledFont { name: $name, data: include_bytes!(concat!("../assets/fonts/", $file)) }
    };
}

pub static BUNDLED_FONTS: [BundledFont; 16] = [
    font!("Roboto Bold", "roboto-latin-700-normal.ttf"),
    font!("Inter Bold", "inter-latin-700-normal.ttf"),
    font!("Montserrat ExtraBold", "montserrat-latin-800-normal.ttf"),
    font!("Oswald Bold", "oswald-latin-700-normal.ttf"),
    font!("JetBrains Mono Bold", "jetbrains-mono-latin-700-normal.ttf"),
    font!("Space Grotesk Bold", "space-grotesk-latin-700-normal.ttf"),
    font!("Bebas Neue", "bebas-neue-latin-400-normal.ttf"),
    font!("Archivo Black", "archivo-black-latin-400-normal.ttf"),
    font!("Poppins Bold", "poppins-latin-700-normal.ttf"),
    font!("Fira Code Bold", "fira-code-latin-700-normal.ttf"),
    font!("Ubuntu Bold", "ubuntu-latin-700-normal.ttf"),
    font!("Rubik Bold", "rubik-latin-700-normal.ttf"),
    font!("Comfortaa Bold", "comfortaa-latin-700-normal.ttf"),
    font!("Righteous", "righteous-latin-400-normal.ttf"),
    font!("Lobster", "lobster-latin-400-normal.ttf"),
    font!("Pacifico", "pacifico-latin-400-normal.ttf"),
];

/// A parsed font. Cheap to clone (the bytes are shared).
#[derive(Clone)]
pub struct LabelFont {
    data: Arc<[u8]>,
    pub name: String,
    units_per_em: f64,
    kerning: Arc<Kerning>,
}

impl std::fmt::Debug for LabelFont {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "LabelFont({})", self.name)
    }
}

impl LabelFont {
    pub fn bundled(index: usize) -> Option<LabelFont> {
        let b = BUNDLED_FONTS.get(index)?;
        LabelFont::from_bytes(b.data.to_vec(), b.name).ok()
    }

    pub fn from_bytes(data: Vec<u8>, name: &str) -> Result<LabelFont, String> {
        let data: Arc<[u8]> = data.into();
        let face = Face::parse(&data, 0).map_err(|e| format!("not a usable font: {e}"))?;
        let units_per_em = face.units_per_em() as f64;
        if units_per_em <= 0.0 {
            return Err("font has no units-per-em".into());
        }
        let kerning = Arc::new(Kerning::load(&face));
        Ok(LabelFont { data: data.clone(), name: name.to_string(), units_per_em, kerning })
    }

    /// Parses a font file chosen by the user: TrueType, OpenType or WOFF.
    pub fn from_file_bytes(data: Vec<u8>, name: &str) -> Result<LabelFont, String> {
        let data = if data.starts_with(b"wOFF") { woff_to_sfnt(&data)? } else { data };
        LabelFont::from_bytes(data, name)
    }

    fn face(&self) -> Face<'_> {
        Face::parse(&self.data, 0).expect("font parsed once already")
    }

    /// Lays out (possibly multi-line) text and returns its flattened outline contours in mm,
    /// y up. Each line is centred on x = 0; line n has its baseline at y = -n·1.24·size.
    /// The contours are raw (overlapping, any winding): union them with the non-zero rule.
    pub fn text_contours(&self, text: &str, font_size: f64, tracking: f64) -> Vec<Vec<[f64; 2]>> {
        let face = self.face();
        let scale = font_size / self.units_per_em;
        let line_height = font_size * 1.24;
        let mut out = Vec::new();
        // JS `split(/\r?\n/)`
        for (line_idx, line) in text.split('\n').enumerate() {
            let line = line.strip_suffix('\r').unwrap_or(line);
            let chars: Vec<char> = line.chars().collect();
            if chars.is_empty() {
                continue;
            }
            let glyphs: Vec<GlyphId> =
                chars.iter().map(|&c| face.glyph_index(c).unwrap_or(GlyphId(0))).collect();
            let mut cursor = 0.0;
            let mut placements = Vec::with_capacity(glyphs.len());
            for i in 0..glyphs.len() {
                let g = glyphs[i];
                let kern = if i + 1 < glyphs.len() {
                    self.kerning.value(g, glyphs[i + 1]) as f64 * scale
                } else {
                    0.0
                };
                let adv_units = face.glyph_hor_advance(g).unwrap_or(0) as f64;
                let adv_units = if adv_units == 0.0 { self.units_per_em * 0.5 } else { adv_units };
                placements.push((g, cursor));
                cursor += adv_units * scale + kern + if i < glyphs.len() - 1 { tracking } else { 0.0 };
            }
            let start_x = -cursor / 2.0;
            let baseline_y = -(line_idx as f64) * line_height;
            for (g, x) in placements {
                let mut fl = Flattener::new(start_x + x, baseline_y, scale);
                face.outline_glyph(g, &mut fl);
                fl.flush();
                out.extend(fl.contours);
            }
        }
        out
    }
}

/// Turns a glyph outline into polygons, sampling curves like the Electron app:
/// `steps = clamp(ceil(control-polygon length in mm × 3.5), 6, 24)`.
struct Flattener {
    ox: f64,
    oy: f64,
    scale: f64,
    cur: [f64; 2],
    pts: Vec<[f64; 2]>,
    contours: Vec<Vec<[f64; 2]>>,
}

impl Flattener {
    fn new(ox: f64, oy: f64, scale: f64) -> Self {
        Self { ox, oy, scale, cur: [0.0, 0.0], pts: Vec::new(), contours: Vec::new() }
    }
    fn map(&self, x: f32, y: f32) -> [f64; 2] {
        [self.ox + x as f64 * self.scale, self.oy + y as f64 * self.scale]
    }
    fn flush(&mut self) {
        let pts = std::mem::take(&mut self.pts);
        if pts.len() < 3 {
            return;
        }
        let d2 = |a: [f64; 2], b: [f64; 2]| (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2);
        let mut cleaned = vec![pts[0]];
        for p in &pts[1..] {
            if d2(*p, *cleaned.last().unwrap()) > 4e-6 {
                cleaned.push(*p);
            }
        }
        if cleaned.len() >= 3 && d2(cleaned[0], *cleaned.last().unwrap()) <= 4e-6 {
            cleaned.pop();
        }
        if cleaned.len() >= 3 {
            self.contours.push(cleaned);
        }
    }
}

fn dist(a: [f64; 2], b: [f64; 2]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

fn curve_steps(len: f64) -> usize {
    ((len * 3.5).ceil() as usize).clamp(6, 24)
}

impl OutlineBuilder for Flattener {
    fn move_to(&mut self, x: f32, y: f32) {
        self.flush();
        self.cur = self.map(x, y);
        self.pts.push(self.cur);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.cur = self.map(x, y);
        self.pts.push(self.cur);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let p0 = self.cur;
        let p1 = self.map(x1, y1);
        let p2 = self.map(x, y);
        let steps = curve_steps(dist(p0, p1) + dist(p1, p2));
        for s in 1..=steps {
            let t = s as f64 / steps as f64;
            let mt = 1.0 - t;
            self.pts.push([
                mt * mt * p0[0] + 2.0 * mt * t * p1[0] + t * t * p2[0],
                mt * mt * p0[1] + 2.0 * mt * t * p1[1] + t * t * p2[1],
            ]);
        }
        self.cur = p2;
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let p0 = self.cur;
        let p1 = self.map(x1, y1);
        let p2 = self.map(x2, y2);
        let p3 = self.map(x, y);
        let steps = curve_steps(dist(p0, p1) + dist(p1, p2) + dist(p2, p3));
        for s in 1..=steps {
            let t = s as f64 / steps as f64;
            let mt = 1.0 - t;
            let a = mt * mt * mt;
            let b = 3.0 * mt * mt * t;
            let c = 3.0 * mt * t * t;
            let d = t * t * t;
            self.pts.push([
                a * p0[0] + b * p1[0] + c * p2[0] + d * p3[0],
                a * p0[1] + b * p1[1] + c * p2[1] + d * p3[1],
            ]);
        }
        self.cur = p3;
    }
    fn close(&mut self) {
        self.flush();
    }
}

/// Unpacks a WOFF 1.0 file into the TrueType/OpenType font it wraps.
fn woff_to_sfnt(w: &[u8]) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let bad = || "not a valid WOFF file".to_string();
    let r = Rd(w);
    let be32 = |at: usize| -> Option<u32> { w.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]])) };
    let flavor = be32(4).ok_or_else(bad)?;
    let n = r.u16(12).ok_or_else(bad)? as usize;
    let mut tables = Vec::with_capacity(n);
    for i in 0..n {
        let e = 44 + i * 20;
        let tag = w.get(e..e + 4).ok_or_else(bad)?.to_vec();
        let (off, comp, orig, sum) = (
            be32(e + 4).ok_or_else(bad)? as usize,
            be32(e + 8).ok_or_else(bad)? as usize,
            be32(e + 12).ok_or_else(bad)? as usize,
            be32(e + 16).ok_or_else(bad)?,
        );
        let raw = w.get(off..off + comp).ok_or_else(bad)?;
        let data = if comp < orig {
            let mut out = Vec::with_capacity(orig);
            flate2::read::ZlibDecoder::new(raw).read_to_end(&mut out).map_err(|_| bad())?;
            out
        } else {
            raw.to_vec()
        };
        tables.push((tag, sum, data));
    }
    let mut pow = 1u16;
    let mut sel = 0u16;
    while (pow as usize) * 2 <= n {
        pow *= 2;
        sel += 1;
    }
    let mut out = Vec::new();
    out.extend_from_slice(&flavor.to_be_bytes());
    out.extend_from_slice(&(n as u16).to_be_bytes());
    out.extend_from_slice(&(pow * 16).to_be_bytes());
    out.extend_from_slice(&sel.to_be_bytes());
    out.extend_from_slice(&((n as u16) * 16 - pow * 16).to_be_bytes());
    let mut offset = 12 + n * 16;
    let mut body = Vec::new();
    for (tag, sum, data) in &tables {
        out.extend_from_slice(tag);
        out.extend_from_slice(&sum.to_be_bytes());
        out.extend_from_slice(&(offset as u32).to_be_bytes());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        body.extend_from_slice(data);
        while body.len() % 4 != 0 {
            body.push(0);
        }
        offset = 12 + n * 16 + body.len();
    }
    out.extend_from_slice(&body);
    Ok(out)
}

// ---------------------------------------------------------------------------------------
// Kerning, as opentype.js 1.3.4 computes `font.getKerningValue(left, right)`
// ---------------------------------------------------------------------------------------

enum Kerning {
    /// GPOS present: type-2 lookups of the 'kern' feature of the default script's default
    /// language system (possibly none). Extension (type 9) lookups are ignored, as in opentype.js.
    Gpos { data: Vec<u8>, subtables: Vec<usize> },
    /// No GPOS: pairs from the first `kern` subtable.
    Kern(std::collections::HashMap<(u16, u16), i16>),
}

struct Rd<'a>(&'a [u8]);
impl Rd<'_> {
    fn u16(&self, at: usize) -> Option<u16> {
        let b = self.0.get(at..at + 2)?;
        Some(u16::from_be_bytes([b[0], b[1]]))
    }
    fn i16(&self, at: usize) -> Option<i16> {
        self.u16(at).map(|v| v as i16)
    }
    fn tag(&self, at: usize) -> Option<[u8; 4]> {
        let b = self.0.get(at..at + 4)?;
        Some([b[0], b[1], b[2], b[3]])
    }
}

impl Kerning {
    fn load(face: &Face) -> Kerning {
        if let Some(gpos) = face.raw_face().table(Tag::from_bytes(b"GPOS")) {
            let data = gpos.to_vec();
            let subtables = gpos_kern_subtables(&data).unwrap_or_default();
            return Kerning::Gpos { data, subtables };
        }
        let mut pairs = std::collections::HashMap::new();
        if let Some(kern) = face.tables().kern {
            if let Some(st) = kern.subtables.into_iter().next() {
                if st.horizontal && !st.variable {
                    if let ttf_parser::kern::Format::Format0(f0) = st.format {
                        for p in f0.pairs {
                            pairs.insert((p.left().0, p.right().0), p.value);
                        }
                    }
                }
            }
        }
        Kerning::Kern(pairs)
    }

    fn value(&self, left: GlyphId, right: GlyphId) -> i32 {
        // opentype.js passes `glyph.index || glyph`: glyph 0 turns into an object and never matches
        if left.0 == 0 || right.0 == 0 {
            return 0;
        }
        match self {
            Kerning::Kern(pairs) => pairs.get(&(left.0, right.0)).copied().unwrap_or(0) as i32,
            Kerning::Gpos { data, subtables } => {
                gpos_pair_value(data, subtables, left.0, right.0).unwrap_or(0)
            }
        }
    }
}

/// Byte offsets (into GPOS) of every subtable of the type-2 lookups that opentype.js uses.
fn gpos_kern_subtables(d: &[u8]) -> Option<Vec<usize>> {
    let r = Rd(d);
    let script_list = r.u16(4)? as usize;
    let feature_list = r.u16(6)? as usize;
    let lookup_list = r.u16(8)? as usize;

    // Default script: 'DFLT' if present, else 'latn'
    let n_scripts = r.u16(script_list)? as usize;
    let mut dflt = None;
    let mut latn = None;
    for i in 0..n_scripts {
        let rec = script_list + 2 + i * 6;
        let tag = r.tag(rec)?;
        let off = script_list + r.u16(rec + 4)? as usize;
        if &tag == b"DFLT" && dflt.is_none() {
            dflt = Some(off);
        }
        if &tag == b"latn" && latn.is_none() {
            latn = Some(off);
        }
    }
    let Some(script) = dflt.or(latn) else { return Some(Vec::new()) };
    let def_lang = r.u16(script)? as usize;
    if def_lang == 0 {
        return Some(Vec::new());
    }
    let lang = script + def_lang;
    let n_feat_idx = r.u16(lang + 4)? as usize;

    let mut lookup_indices: Vec<usize> = Vec::new();
    for i in 0..n_feat_idx {
        let fi = r.u16(lang + 6 + i * 2)? as usize;
        let rec = feature_list + 2 + fi * 6;
        if &r.tag(rec)? == b"kern" {
            let feat = feature_list + r.u16(rec + 4)? as usize;
            let n = r.u16(feat + 2)? as usize;
            for k in 0..n {
                lookup_indices.push(r.u16(feat + 4 + k * 2)? as usize);
            }
            break; // opentype.js takes the first 'kern' feature of the language system
        }
    }

    let mut subtables = Vec::new();
    for li in lookup_indices {
        let lookup = lookup_list + r.u16(lookup_list + 2 + li * 2)? as usize;
        if r.u16(lookup)? != 2 {
            continue;
        }
        let n = r.u16(lookup + 4)? as usize;
        for s in 0..n {
            subtables.push(lookup + r.u16(lookup + 6 + s * 2)? as usize);
        }
    }
    Some(subtables)
}

fn coverage_index(r: &Rd, cov: usize, glyph: u16) -> Option<Option<usize>> {
    let fmt = r.u16(cov)?;
    let n = r.u16(cov + 2)? as usize;
    match fmt {
        1 => {
            for i in 0..n {
                if r.u16(cov + 4 + i * 2)? == glyph {
                    return Some(Some(i));
                }
            }
            Some(None)
        }
        2 => {
            for i in 0..n {
                let rec = cov + 4 + i * 6;
                let (start, end, idx) = (r.u16(rec)?, r.u16(rec + 2)?, r.u16(rec + 4)?);
                if glyph >= start && glyph <= end {
                    return Some(Some(idx as usize + (glyph - start) as usize));
                }
            }
            Some(None)
        }
        _ => Some(None),
    }
}

fn glyph_class(r: &Rd, cd: usize, glyph: u16) -> Option<usize> {
    match r.u16(cd)? {
        1 => {
            let start = r.u16(cd + 2)?;
            let n = r.u16(cd + 4)?;
            if glyph >= start && glyph < start.saturating_add(n) {
                return Some(r.u16(cd + 6 + (glyph - start) as usize * 2)? as usize);
            }
            Some(0)
        }
        2 => {
            let n = r.u16(cd + 2)? as usize;
            for i in 0..n {
                let rec = cd + 4 + i * 6;
                if glyph >= r.u16(rec)? && glyph <= r.u16(rec + 2)? {
                    return Some(r.u16(rec + 4)? as usize);
                }
            }
            Some(0)
        }
        _ => Some(0),
    }
}

fn value_record_size(fmt: u16) -> usize {
    fmt.count_ones() as usize * 2
}

/// The xAdvance of value1 inside a value record, if the format has one.
fn x_advance(r: &Rd, at: usize, fmt: u16) -> Option<i32> {
    if fmt & 0x4 == 0 {
        return Some(0);
    }
    let before = (fmt & 0x3).count_ones() as usize * 2;
    Some(r.i16(at + before)? as i32)
}

fn gpos_pair_value(d: &[u8], subtables: &[usize], left: u16, right: u16) -> Option<i32> {
    let r = Rd(d);
    for &st in subtables {
        let pos_format = r.u16(st)?;
        let cov = st + r.u16(st + 2)? as usize;
        let Some(cov_idx) = coverage_index(&r, cov, left)? else { continue };
        let vf1 = r.u16(st + 4)?;
        let vf2 = r.u16(st + 6)?;
        let rec_size = 2 + value_record_size(vf1) + value_record_size(vf2);
        match pos_format {
            1 => {
                let n_sets = r.u16(st + 8)? as usize;
                if cov_idx >= n_sets {
                    continue;
                }
                let set = st + r.u16(st + 10 + cov_idx * 2)? as usize;
                let n = r.u16(set)? as usize;
                for k in 0..n {
                    let rec = set + 2 + k * rec_size;
                    if r.u16(rec)? == right {
                        return x_advance(&r, rec + 2, vf1);
                    }
                }
                // left found, right not: try the next subtable
            }
            2 => {
                let cd1 = st + r.u16(st + 8)? as usize;
                let cd2 = st + r.u16(st + 10)? as usize;
                let c1_count = r.u16(st + 12)? as usize;
                let c2_count = r.u16(st + 14)? as usize;
                let c1 = glyph_class(&r, cd1, left)?;
                let c2 = glyph_class(&r, cd2, right)?;
                if c1 >= c1_count || c2 >= c2_count {
                    return Some(0);
                }
                let cell_size = value_record_size(vf1) + value_record_size(vf2);
                let rec = st + 16 + (c1 * c2_count + c2) * cell_size;
                return x_advance(&r, rec, vf1);
            }
            _ => {}
        }
    }
    Some(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_bundled_fonts_parse_and_outline() {
        for (i, b) in BUNDLED_FONTS.iter().enumerate() {
            let f = LabelFont::bundled(i).unwrap_or_else(|| panic!("{} failed", b.name));
            let c = f.text_contours("M3 × 12mm", 12.0, 0.4);
            assert!(c.len() >= 5, "{}: {} contours", b.name, c.len());
        }
    }
}
