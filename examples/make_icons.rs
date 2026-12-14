//! Regenerates assets/icon-256.png, assets/icon.ico and assets/icon.icns from assets/icon.png
//! (1024 px). Run: cargo run --example make_icons
use image::imageops::FilterType;
use std::io::Cursor;

fn png(img: &image::DynamicImage, size: u32) -> Vec<u8> {
    let mut out = Vec::new();
    img.resize_exact(size, size, FilterType::Lanczos3).write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
    out
}

fn main() {
    let src = image::open("assets/icon.png").expect("assets/icon.png");
    std::fs::write("assets/icon-256.png", png(&src, 256)).unwrap();

    // ICO with PNG-compressed entries
    let sizes = [16u32, 24, 32, 48, 64, 128, 256];
    let images: Vec<Vec<u8>> = sizes.iter().map(|&s| png(&src, s)).collect();
    let mut ico = Vec::new();
    ico.extend_from_slice(&[0, 0, 1, 0]);
    ico.extend_from_slice(&(sizes.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * sizes.len();
    for (s, data) in sizes.iter().zip(&images) {
        let b = if *s >= 256 { 0 } else { *s as u8 };
        ico.extend_from_slice(&[b, b, 0, 0]);
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&32u16.to_le_bytes());
        ico.extend_from_slice(&(data.len() as u32).to_le_bytes());
        ico.extend_from_slice(&(offset as u32).to_le_bytes());
        offset += data.len();
    }
    for data in &images {
        ico.extend_from_slice(data);
    }
    std::fs::write("assets/icon.ico", ico).unwrap();

    // ICNS with PNG entries
    let entries = [(b"icp4", 16u32), (b"icp5", 32), (b"icp6", 64), (b"ic07", 128), (b"ic08", 256), (b"ic09", 512), (b"ic10", 1024)];
    let mut body = Vec::new();
    for (tag, s) in entries {
        let data = png(&src, s);
        body.extend_from_slice(tag);
        body.extend_from_slice(&((data.len() + 8) as u32).to_be_bytes());
        body.extend_from_slice(&data);
    }
    let mut icns = Vec::new();
    icns.extend_from_slice(b"icns");
    icns.extend_from_slice(&((body.len() + 8) as u32).to_be_bytes());
    icns.extend_from_slice(&body);
    std::fs::write("assets/icon.icns", icns).unwrap();
    println!("icons written");
}
