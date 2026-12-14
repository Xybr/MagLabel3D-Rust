//! .3MF (multi-colour, one object per part) and binary .STL writers, byte-compatible in layout
//! with the Electron app's exports.

use crate::geometry::LabelModel;
use crate::mesh::Mesh;
use crate::params::Params;
use std::fmt::Write as _;
use std::io::Write as _;

/// Binary STL of one or more meshes (all triangles in one solid).
pub fn stl_bytes(meshes: &[&Mesh]) -> Vec<u8> {
    let total: usize = meshes.iter().map(|m| m.tris.len()).sum();
    let mut out = Vec::with_capacity(84 + total * 50);
    let mut header = [0u8; 80];
    let h = b"MagLabel3D Watertight Binary STL";
    header[..h.len()].copy_from_slice(h);
    out.extend_from_slice(&header);
    out.extend_from_slice(&(total as u32).to_le_bytes());
    for m in meshes {
        for i in 0..m.tris.len() {
            let n = m.face_normal(i);
            for v in n {
                out.extend_from_slice(&(v as f32).to_le_bytes());
            }
            for p in m.tri(i) {
                for v in p {
                    out.extend_from_slice(&(v as f32).to_le_bytes());
                }
            }
            out.extend_from_slice(&0u16.to_le_bytes());
        }
    }
    out
}

/// Vertices and triangles of one `<mesh>`: welded at 1e-4 mm on position, written to four
/// decimals, degenerate triangles left out (3MF forbids them).
fn mesh_xml(m: &Mesh) -> (String, String) {
    let w = m.welded(1e-4);
    let mut v = String::with_capacity(w.positions.len() * 64);
    for p in &w.positions {
        let _ = writeln!(v, "          <vertex x=\"{:.4}\" y=\"{:.4}\" z=\"{:.4}\"/>", p[0], p[1], p[2]);
    }
    let mut t = String::with_capacity(w.tris.len() * 56);
    for tri in &w.tris {
        let _ = writeln!(t, "          <triangle v1=\"{}\" v2=\"{}\" v3=\"{}\"/>", tri[0], tri[1], tri[2]);
    }
    (v, t)
}

const CONTENT_TYPES: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/>
</Types>"#;

const RELS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Target="/3D/3dmodel.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/>
</Relationships>"#;

fn object_xml(out: &mut String, id: u32, name: &str, pindex: u32, m: &Mesh) {
    let (v, t) = mesh_xml(m);
    let _ = write!(
        out,
        "\n    <object id=\"{id}\" name=\"{name}\" type=\"model\" pid=\"1\" pindex=\"{pindex}\">\n      <mesh>\n        <vertices>\n{v}        </vertices>\n        <triangles>\n{t}        </triangles>\n      </mesh>\n    </object>"
    );
}

/// The 3D model XML: base materials (one colour per part), Base_Plate (id 2), Label_Text (3),
/// Face_Layer (5) and an assembly (4) that groups them.
pub fn model_xml(model: &LabelModel, p: &Params) -> String {
    let base_hex = p.base_color.to_uppercase();
    let text_hex = p.text_color.to_uppercase();
    let face_hex = p.face_color.to_uppercase();
    let mut s = String::new();
    let _ = write!(
        s,
        r#"<?xml version="1.0" encoding="UTF-8"?>
<model unit="millimeter" xml:lang="en-US" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02">
  <metadata name="Title">MagLabel 3D Parametric Magnet Label</metadata>
  <metadata name="Application">MagLabel 3D Studio</metadata>
  <resources>
    <basematerials id="1">
      <base name="Base Plate" displaycolor="{base_hex}FF"/>
      <base name="Label Text" displaycolor="{text_hex}FF"/>
      <base name="Face Layer" displaycolor="{face_hex}FF"/>
    </basematerials>"#
    );
    object_xml(&mut s, 2, "Base_Plate", 0, &model.base);
    if let Some(t) = &model.text {
        object_xml(&mut s, 3, "Label_Text", 1, t);
    }
    if let Some(f) = &model.face {
        object_xml(&mut s, 5, "Face_Layer", 2, f);
    }
    s.push_str("\n    <object id=\"4\" name=\"MagLabel_Assembly\" type=\"model\">\n      <components>\n        <component objectid=\"2\"/>");
    if model.face.is_some() {
        s.push_str("\n        <component objectid=\"5\"/>");
    }
    if model.text.is_some() {
        s.push_str("\n        <component objectid=\"3\"/>");
    }
    s.push_str("\n      </components>\n    </object>\n  </resources>\n  <build>\n    <item objectid=\"4\"/>\n  </build>\n</model>");
    s
}

pub fn threemf_bytes(model: &LabelModel, p: &Params) -> Result<Vec<u8>, String> {
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        let e = |e: zip::result::ZipError| e.to_string();
        let io = |e: std::io::Error| e.to_string();
        zip.start_file("[Content_Types].xml", opts).map_err(e)?;
        zip.write_all(CONTENT_TYPES.as_bytes()).map_err(io)?;
        // folder entries too, as JSZip writes them
        zip.add_directory("_rels/", opts).map_err(e)?;
        zip.start_file("_rels/.rels", opts).map_err(e)?;
        zip.write_all(RELS.as_bytes()).map_err(io)?;
        zip.add_directory("3D/", opts).map_err(e)?;
        zip.start_file("3D/3dmodel.model", opts).map_err(e)?;
        zip.write_all(model_xml(model, p).as_bytes()).map_err(io)?;
        zip.finish().map_err(e)?;
    }
    Ok(buf.into_inner())
}

/// The combined STL: base, face, text, in that order.
pub fn combined_stl(model: &LabelModel) -> Vec<u8> {
    let mut parts: Vec<&Mesh> = vec![&model.base];
    if let Some(f) = &model.face {
        parts.push(f);
    }
    if let Some(t) = &model.text {
        parts.push(t);
    }
    stl_bytes(&parts)
}
