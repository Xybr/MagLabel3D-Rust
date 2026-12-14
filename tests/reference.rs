//! Compares the Rust port with output recorded from the Electron app
//! (tests/reference/electron.json, made by tools/electron-reference/reference.cjs).
//!
//! For every configuration: the read-outs must match exactly, each part's bounding box within
//! 0.02 mm, its volume within 0.5 % and its surface area within 1 % (the two apps triangulate
//! differently), and the .3MF must have the same objects, colours and components, with every
//! mesh watertight. Set MAGLABEL_REF_OUT=<dir> to also write the Rust exports there.

use maglabel3d::export;
use maglabel3d::font::LabelFont;
use maglabel3d::geometry::build_label;
use maglabel3d::mesh::Mesh;
use maglabel3d::params::Params;
use maglabel3d::readouts::readouts;
use serde_json::Value;
use std::io::Read;

fn load(path: &str) -> Value {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    serde_json::from_str(&text).unwrap()
}

fn parse_stl(b: &[u8]) -> Mesh {
    let n = u32::from_le_bytes(b[80..84].try_into().unwrap()) as usize;
    let mut m = Mesh::default();
    for i in 0..n {
        let o = 84 + i * 50 + 12;
        let f = |k: usize| f32::from_le_bytes(b[o + k * 4..o + k * 4 + 4].try_into().unwrap()) as f64;
        let base = m.positions.len() as u32;
        for v in 0..3 {
            m.positions.push([f(v * 3), f(v * 3 + 1), f(v * 3 + 2)]);
        }
        m.tris.push([base, base + 1, base + 2]);
    }
    m
}

struct ObjectInfo {
    id: u32,
    name: String,
    pindex: Option<u32>,
    mesh: Mesh,
}

fn attr<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let key = format!("{name}=\"");
    let i = s.find(&key)? + key.len();
    let j = s[i..].find('"')? + i;
    Some(&s[i..j])
}

/// A small reader for the 3MF this app writes.
fn read_3mf(bytes: &[u8]) -> (Vec<String>, Vec<(String, String)>, Vec<ObjectInfo>, Vec<u32>) {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let names: Vec<String> = (0..zip.len()).map(|i| zip.by_index(i).unwrap().name().unwrap().to_string()).collect();
    let mut xml = String::new();
    zip.by_name("3D/3dmodel.model").unwrap().read_to_string(&mut xml).unwrap();
    let colors = xml
        .split("<base ")
        .skip(1)
        .map(|s| (attr(s, "name").unwrap().to_string(), attr(s, "displaycolor").unwrap().to_string()))
        .collect();
    let mut objects = Vec::new();
    for chunk in xml.split("<object ").skip(1) {
        let head = &chunk[..chunk.find('>').unwrap()];
        let body = &chunk[..chunk.find("</object>").unwrap()];
        let mut mesh = Mesh::default();
        for v in body.split("<vertex ").skip(1) {
            let g = |k| attr(v, k).unwrap().parse::<f64>().unwrap();
            mesh.positions.push([g("x"), g("y"), g("z")]);
        }
        for t in body.split("<triangle ").skip(1) {
            let g = |k| attr(t, k).unwrap().parse::<u32>().unwrap();
            mesh.tris.push([g("v1"), g("v2"), g("v3")]);
        }
        objects.push(ObjectInfo {
            id: attr(head, "id").unwrap().parse().unwrap(),
            name: attr(head, "name").unwrap().to_string(),
            pindex: attr(head, "pindex").map(|p| p.parse().unwrap()),
            mesh,
        });
    }
    let components = xml.split("<component ").skip(1).map(|c| attr(c, "objectid").unwrap().parse().unwrap()).collect();
    (names, colors, objects, components)
}

fn close(a: f64, b: f64, rel: f64, abs: f64) -> bool {
    (a - b).abs() <= abs.max(rel * b.abs())
}

#[test]
fn matches_electron_reference() {
    let configs = load("tests/reference/configs.json");
    let reference = load("tests/reference/electron.json");
    let out_dir = std::env::var("MAGLABEL_REF_OUT").ok();
    let mut failures: Vec<String> = Vec::new();
    let mut compared = 0;
    let (mut worst_bb, mut worst_vol, mut worst_area) = (0.0f64, 0.0f64, 0.0f64);

    for cfg in configs.as_array().unwrap() {
        let name = cfg["name"].as_str().unwrap();
        let r = &reference[name];
        if r.is_null() {
            failures.push(format!("{name}: no reference entry"));
            continue;
        }
        if r["readouts"]["status"] != "Watertight Manifold" {
            // The Electron app could not build this one, so it has no reference to compare
            eprintln!("skip {name}: Electron reported {}", r["readouts"]["status"]);
            continue;
        }
        let mut fail = |msg: String| failures.push(format!("{name}: {msg}"));
        let p = Params::from_overrides(&cfg["params"]).unwrap();
        let font = LabelFont::bundled(p.font_index).unwrap();
        let model = match build_label(&p, &font) {
            Ok(m) => m,
            Err(e) => {
                fail(format!("build failed: {e}"));
                continue;
            }
        };
        compared += 1;

        // Read-outs
        let ro = readouts(&p, &model);
        let er = &r["readouts"];
        if ro.status != er["status"] {
            fail(format!("status {:?} vs {}", ro.status, er["status"]));
        }
        if ro.dims != er["dims"] {
            fail(format!("dims {:?} vs {}", ro.dims, er["dims"]));
        }
        let eg: Vec<String> = er["guide"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
        if ro.guide != eg {
            fail(format!("guide {:?} vs {:?}", ro.guide, eg));
        }
        if ro.legend != er["legend"] {
            fail(format!("legend {:?} vs {}", ro.legend, er["legend"]));
        }
        if ro.base_thickness != er["baseThickness"] {
            fail(format!("base thickness {:?} vs {}", ro.base_thickness, er["baseThickness"]));
        }
        if ro.mag_count != er["magCount"] {
            fail(format!("magnet count {:?} vs {}", ro.mag_count, er["magCount"]));
        }
        if ro.clamped != er["clamped"].as_bool().unwrap() {
            fail(format!("clamped {} vs {}", ro.clamped, er["clamped"]));
        }

        // Parts, measured from the STL bytes each app writes
        let mut parts: Vec<(&str, Vec<u8>)> = vec![("base", export::stl_bytes(&[&model.base])), ("combined", export::combined_stl(&model))];
        if let Some(t) = &model.text {
            parts.push(("text", export::stl_bytes(&[t])));
        }
        if let Some(f) = &model.face {
            parts.push(("face", export::stl_bytes(&[f])));
        }
        let eparts = r["parts"].as_object().unwrap();
        for k in eparts.keys() {
            if !parts.iter().any(|(n, _)| n == k) {
                fail(format!("part {k} missing"));
            }
        }
        for (kind, bytes) in &parts {
            let Some(e) = eparts.get(*kind) else {
                fail(format!("extra part {kind}"));
                continue;
            };
            let m = parse_stl(bytes);
            let bb = m.bbox().unwrap();
            for axis in 0..3 {
                let emin = e["min"][axis].as_f64().unwrap();
                let emax = e["max"][axis].as_f64().unwrap();
                worst_bb = worst_bb.max((bb[0][axis] - emin).abs()).max((bb[1][axis] - emax).abs());
                if (bb[0][axis] - emin).abs() > 0.02 || (bb[1][axis] - emax).abs() > 0.02 {
                    fail(format!("{kind} bbox axis {axis}: {:.4}..{:.4} vs {emin:.4}..{emax:.4}", bb[0][axis], bb[1][axis]));
                }
            }
            let (v, ev) = (m.volume(), e["volume"].as_f64().unwrap());
            worst_vol = worst_vol.max((v / ev - 1.0).abs());
            if !close(v, ev, 0.005, 0.5) {
                fail(format!("{kind} volume {v:.3} vs {ev:.3} ({:+.3}%)", (v / ev - 1.0) * 100.0));
            }
            let (a, ea) = (m.surface_area(), e["area"].as_f64().unwrap());
            worst_area = worst_area.max((a / ea - 1.0).abs());
            if !close(a, ea, 0.01, 0.5) {
                fail(format!("{kind} area {a:.3} vs {ea:.3} ({:+.3}%)", (a / ea - 1.0) * 100.0));
            }
        }

        // 3MF: same structure, every object watertight
        let bytes = export::threemf_bytes(&model, &p).unwrap();
        let (names, colors, objects, components) = read_3mf(&bytes);
        let e3 = &r["threemf"];
        let enames: Vec<&str> = e3["files"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        if names != enames {
            fail(format!("3mf files {names:?} vs {enames:?}"));
        }
        let ecolors: Vec<(String, String)> = e3["colors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| (c[0].as_str().unwrap().to_string(), c[1].as_str().unwrap().to_string()))
            .collect();
        if colors != ecolors {
            fail(format!("3mf colours {colors:?} vs {ecolors:?}"));
        }
        let ecomp: Vec<u32> = e3["components"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u32).collect();
        if components != ecomp {
            fail(format!("3mf components {components:?} vs {ecomp:?}"));
        }
        let eobjs = e3["objects"].as_array().unwrap();
        if objects.len() != eobjs.len() {
            fail(format!("3mf has {} objects vs {}", objects.len(), eobjs.len()));
        }
        for (o, eo) in objects.iter().zip(eobjs) {
            let epi = eo["pindex"].as_u64().map(|v| v as u32);
            if o.id as u64 != eo["id"].as_u64().unwrap() || o.name != eo["name"].as_str().unwrap() || o.pindex != epi {
                fail(format!("3mf object {} {} {:?} vs {}", o.id, o.name, o.pindex, eo));
            }
            if !o.mesh.tris.is_empty() {
                let w = o.mesh.check_watertight();
                if !w.watertight {
                    fail(format!("3mf object {} has {} open edges", o.name, w.boundary_edges));
                }
                if o.mesh.volume() <= 0.0 {
                    fail(format!("3mf object {} is inside out", o.name));
                }
            }
        }

        if let Some(dir) = &out_dir {
            let stem = format!("{dir}/{name}");
            std::fs::write(format!("{stem}.3mf"), &bytes).unwrap();
            std::fs::write(format!("{stem}.stl"), export::combined_stl(&model)).unwrap();
        }
    }

    for f in &failures {
        eprintln!("FAIL {f}");
    }
    eprintln!("compared {compared} configurations, {} problems", failures.len());
    eprintln!(
        "worst differences: bbox {:.4} mm, volume {:.3}%, area {:.3}%",
        worst_bb,
        worst_vol * 100.0,
        worst_area * 100.0
    );
    assert!(failures.is_empty(), "{} differences from the Electron reference", failures.len());
    assert!(compared >= 30);
}
