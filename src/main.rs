// No console window for the desktop app on Windows (release builds)
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::future::Future;

mod app;

use maglabel3d::{export, font::LabelFont, geometry::build_label, params::Params, readouts::readouts};

fn usage() -> ! {
    eprintln!(
        "MagLabel 3D {}\n\nUsage:\n  maglabel3d                         open the app\n  maglabel3d --export <params.json> <out-stem>\n                                     build a label headless and write <out-stem>.3mf,\n                                     <out-stem>.stl and <out-stem>.json (read-outs)\n  maglabel3d --licenses              print the app's and the bundled fonts' licences",
        env!("CARGO_PKG_VERSION")
    );
    std::process::exit(2)
}

/// `--export params.json stem`: for scripted use and CI smoke tests.
fn headless_export(params_path: &str, stem: &str) -> Result<(), String> {
    let text = std::fs::read_to_string(params_path).map_err(|e| format!("{params_path}: {e}"))?;
    let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("{params_path}: {e}"))?;
    let p = Params::from_overrides(&json)?;
    let font = LabelFont::bundled(p.font_index).ok_or("unknown font index")?;
    let model = build_label(&p, &font)?;
    std::fs::write(format!("{stem}.3mf"), export::threemf_bytes(&model, &p)?).map_err(|e| e.to_string())?;
    std::fs::write(format!("{stem}.stl"), export::combined_stl(&model)).map_err(|e| e.to_string())?;
    let r = readouts(&p, &model);
    let summary = serde_json::json!({
        "status": r.status, "tris": r.tris, "dims": r.dims, "guide": r.guide, "legend": r.legend,
        "baseThickness": r.base_thickness, "magCount": r.mag_count, "clamped": r.clamped,
        "watertight": model.watertight(),
    });
    std::fs::write(format!("{stem}.json"), serde_json::to_string_pretty(&summary).unwrap()).map_err(|e| e.to_string())?;
    if !model.watertight() {
        return Err(format!("model has {} open edges", model.open_edges()));
    }
    Ok(())
}

/// `dx12_only`: the Windows retry, which lands on a DirectX 12 GPU or on WARP, Windows'
/// software renderer, when the GPU picked first fails (e.g. in a Parallels VM).
fn options(renderer: eframe::Renderer, dx12_only: bool) -> eframe::NativeOptions {
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title("MagLabel 3D")
        .with_inner_size([1440.0, 900.0])
        .with_min_inner_size([900.0, 600.0])
        .with_app_id("maglabel3d");
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon-256.png")) {
        viewport = viewport.with_icon(icon);
    }
    eframe::NativeOptions { viewport, renderer, centered: true, wgpu_options: wgpu_options(dx12_only), ..Default::default() }
}

/// Whether one of the OpenGL adapters is Parallels' (see main).
fn parallels_gl_present() -> bool {
    let mut desc = eframe::egui_wgpu::WgpuSetupCreateNew::without_display_handle().instance_descriptor;
    desc.backends = eframe::wgpu::Backends::GL;
    let instance = eframe::wgpu::Instance::new(desc);
    // Native enumeration finishes on the first poll.
    let mut fut = std::pin::pin!(instance.enumerate_adapters(eframe::wgpu::Backends::GL));
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    match fut.as_mut().poll(&mut cx) {
        std::task::Poll::Ready(adapters) => adapters.iter().any(|a| a.get_info().name.to_lowercase().contains("parallels")),
        std::task::Poll::Pending => false,
    }
}

/// egui-wgpu's setup, except that the device asks only for limits the adapter has. egui-wgpu
/// asks for wgpu's defaults, which some GPUs fall just short of (the Raspberry Pi 5's V3D
/// allows 15 inter-stage shader variables, not 16) although the app needs far less.
fn wgpu_options(dx12_only: bool) -> eframe::egui_wgpu::WgpuConfiguration {
    use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup, WgpuSetupCreateNew};
    let mut setup = WgpuSetupCreateNew::without_display_handle();
    if dx12_only {
        setup.instance_descriptor.backends = eframe::wgpu::Backends::DX12;
    } else if cfg!(windows) {
        // Skip Vulkan on Windows: DX12 is the better-supported backend there, and probing Vulkan
        // without a Vulkan driver (e.g. Windows on ARM) logs loader errors before wgpu moves on.
        // WGPU_BACKEND still overrides.
        use eframe::wgpu::Backends;
        setup.instance_descriptor.backends = Backends::from_env().unwrap_or(Backends::DX12 | Backends::GL);
    }
    let default_descriptor = setup.device_descriptor.clone();
    // MAGLABEL_ADAPTER=<part of a name> picks the graphics adapter, e.g. "Basic Render" for
    // Windows' software renderer (WARP) or "llvmpipe" on Linux.
    if let (Ok(want), false) = (std::env::var("MAGLABEL_ADAPTER"), dx12_only) {
        let want = want.to_lowercase();
        setup.native_adapter_selector = Some(std::sync::Arc::new(move |adapters, _surface| {
            adapters
                .iter()
                .find(|a| a.get_info().name.to_lowercase().contains(&want))
                .cloned()
                .ok_or_else(|| {
                    let names: Vec<_> = adapters.iter().map(|a| format!("{:?}: {}", a.get_info().backend, a.get_info().name)).collect();
                    format!("MAGLABEL_ADAPTER matches none of: {}", names.join(", "))
                })
        }));
    }
    setup.device_descriptor = std::sync::Arc::new(move |adapter| {
        let mut desc = default_descriptor(adapter);
        desc.required_limits = desc.required_limits.or_worse_values_from(&adapter.limits());
        desc
    });
    WgpuConfiguration { wgpu_setup: WgpuSetup::CreateNew(setup), ..Default::default() }
}

/// Prints log records (wgpu's driver warnings among them) to stderr. Warnings and errors by
/// default; MAGLABEL_LOG=info|debug|trace for more. With WGPU_DEBUG=1 and WGPU_VALIDATION=1
/// this includes the graphics driver's own debug messages.
struct StderrLog;
impl log::Log for StderrLog {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::max_level()
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            eprintln!("[{} {}] {}", r.level(), r.target(), r.args());
        }
    }
    fn flush(&self) {}
}

fn main() {
    let level = std::env::var("MAGLABEL_LOG").ok().and_then(|v| v.parse().ok()).unwrap_or(log::LevelFilter::Warn);
    if log::set_logger(&StderrLog).is_ok() {
        log::set_max_level(level);
    }
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("--export") => {
            let (Some(p), Some(stem)) = (args.get(2), args.get(3)) else { usage() };
            if let Err(e) = headless_export(p, stem) {
                eprintln!("export failed: {e}");
                std::process::exit(1);
            }
            return;
        }
        Some("--help" | "-h") => usage(),
        Some("--licenses") => {
            print!("{}", maglabel3d::licenses::all());
            return;
        }
        Some("--version" | "-V") => {
            println!("maglabel3d {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        _ => {}
    }

    // wgpu first (DX12 / GL on Windows; Vulkan / Metal / GL elsewhere). If no GPU adapter can be created, fall back to
    // OpenGL for the UI: the app still works, and the viewport explains the preview is off.
    let run = |renderer, dx12_only| {
        eframe::run_native("MagLabel 3D", options(renderer, dx12_only), Box::new(|cc| Ok(Box::new(app::MagLabelApp::new(cc)))))
    };
    // Parallels' OpenGL driver (Windows on Apple silicon) runs the UI but draws the preview
    // black; Direct3D 12 there is WARP, which works. MAGLABEL_ADAPTER still overrides.
    let dx12_first = cfg!(windows) && std::env::var_os("MAGLABEL_ADAPTER").is_none() && parallels_gl_present();
    if dx12_first {
        eprintln!("Parallels OpenGL driver found; using Direct3D 12 (WARP) for the preview");
    }
    let mut result = run(eframe::Renderer::Wgpu, dx12_first);
    if let (Err(e), true) = (&result, cfg!(windows) && !dx12_first) {
        eprintln!("wgpu renderer unavailable ({e}); retrying with DirectX 12 only");
        result = run(eframe::Renderer::Wgpu, true);
    }
    if let Err(e) = result {
        eprintln!("wgpu renderer unavailable ({e}); falling back to OpenGL without the 3D preview");
        // Shown in the viewport too: on Windows the app has no console to print to.
        let _ = app::GPU_ERROR.set(e.to_string());
        if let Err(e) = run(eframe::Renderer::Glow, false) {
            eprintln!("could not open a window: {e}");
            std::process::exit(1);
        }
    }
}
