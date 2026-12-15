//! The desktop window: parameter sidebar on the left, 3D preview on the right, as in the
//! Electron app.

use maglabel3d::camera::{Camera, Preset, Projection};
use maglabel3d::export;
use maglabel3d::font::{LabelFont, BUNDLED_FONTS};
use maglabel3d::geometry::LabelModel;
use maglabel3d::guide::{self, fixed};
use maglabel3d::mesh::Mesh;
use maglabel3d::params::*;
use maglabel3d::readouts::thousands;
use maglabel3d::render::{Renderer, SceneMeshes, SceneStyle};
use maglabel3d::worker::{self, Job, Worker};
use eframe::egui::{self, Color32, CornerRadius, Margin, RichText, Stroke, Vec2};
use std::sync::Arc;
use std::time::{Duration, Instant};

// Palette (the Electron app's Tailwind theme)
const BG: Color32 = Color32::from_rgb(0x0b, 0x0e, 0x14);
const PANEL: Color32 = Color32::from_rgb(0x11, 0x16, 0x20);
const CARD: Color32 = Color32::from_rgb(0x16, 0x1d, 0x29);
const CARD_HEAD: Color32 = Color32::from_rgb(0x19, 0x21, 0x30);
const INPUT: Color32 = Color32::from_rgb(0x0d, 0x12, 0x1a);
const BORDER: Color32 = Color32::from_rgb(0x23, 0x2e, 0x42);
const HOVER: Color32 = Color32::from_rgb(0x1d, 0x26, 0x36);
const TEXT: Color32 = Color32::from_rgb(0xe2, 0xe8, 0xf0);
const MUTED: Color32 = Color32::from_rgb(0x94, 0xa3, 0xb8);
const DIM: Color32 = Color32::from_rgb(0x64, 0x74, 0x8b);
const EMERALD: Color32 = Color32::from_rgb(0x10, 0xb9, 0x81);
const EMERALD_LIGHT: Color32 = Color32::from_rgb(0x34, 0xd3, 0x99);
const BLUE: Color32 = Color32::from_rgb(0x3b, 0x82, 0xf6);
const BLUE_LIGHT: Color32 = Color32::from_rgb(0x60, 0xa5, 0xfa);
const AMBER: Color32 = Color32::from_rgb(0xf5, 0x9e, 0x0b);
const AMBER_LIGHT: Color32 = Color32::from_rgb(0xfb, 0xbf, 0x24);
const PURPLE: Color32 = Color32::from_rgb(0xa8, 0x55, 0xf7);
const PURPLE_LIGHT: Color32 = Color32::from_rgb(0xc0, 0x84, 0xfc);
const ROSE: Color32 = Color32::from_rgb(0xf4, 0x3f, 0x5e);
const VIEWPORT_BG: Color32 = Color32::from_rgb(0x09, 0x0c, 0x11);

#[derive(Clone, Copy, PartialEq)]
enum FontStatus {
    Ready,
    Error,
}

enum BuildStatus {
    Building,
    Ready,
    Error(String),
}

/// Why the wgpu renderer couldn't start, if it couldn't (set by main before the OpenGL
/// fallback; shown in the viewport's "3D preview unavailable" box).
pub static GPU_ERROR: std::sync::OnceLock<String> = std::sync::OnceLock::new();

pub struct MagLabelApp {
    p: Params,
    custom_font: Option<LabelFont>,
    custom_font_gen: u64,
    font_status: (FontStatus, String),
    model: Option<Arc<LabelModel>>,
    model_params: Params,
    ghosts: Mesh,
    status: BuildStatus,
    worker: Worker,
    generation: u64,
    requested_key: Option<(Params, usize, u64)>,
    dirty_since: Option<Instant>,
    xray: bool,
    wireframe: bool,
    slice_pct: f64,
    camera: Camera,
    framed: bool,
    renderer: Option<Renderer>,
    upload_pending: bool,
    text_color_before_link: Option<String>,
    toast: Option<(String, Instant)>,
    last_frame: Instant,
    viewport_aspect: f32,
    /// MAGLABEL_SCREENSHOT=<file.bmp>: save the window once the label is shown, then quit.
    screenshot: Option<(std::path::PathBuf, u32)>,
    show_licenses: bool,
    /// MAGLABEL_BENCH=orbit|idle[:frames]: time preview frames (orbiting, or unchanged), print, quit
    bench: Option<(bool, u32, u32, Instant)>,
    preview_px: [u32; 2],
}

/// Writes an egui screenshot as a 24-bit BMP.
fn write_bmp(path: &std::path::Path, img: &egui::ColorImage) -> std::io::Result<()> {
    let (w, h) = (img.resolution()[0], img.resolution()[1]);
    let row = (w * 3).div_ceil(4) * 4;
    let mut out = Vec::with_capacity(54 + row * h);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&((54 + row * h) as u32).to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(h as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&[0; 24]);
    for y in (0..h).rev() {
        for x in 0..w {
            let c = img.pixels()[y * w + x];
            out.extend_from_slice(&[c.b(), c.g(), c.r()]);
        }
        out.resize(out.len() + (row - w * 3), 0);
    }
    std::fs::write(path, out)
}

/// The parameters that change the geometry (colours and the pause-guide mode do not).
fn geometry_key(p: &Params) -> Params {
    let d = Params::default();
    Params {
        base_color: d.base_color.clone(),
        text_color: d.text_color.clone(),
        face_color: d.face_color.clone(),
        color_change_mode: d.color_change_mode,
        ..p.clone()
    }
}

impl MagLabelApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        style(&cc.egui_ctx);
        let ctx = cc.egui_ctx.clone();
        if let Some(rs) = cc.wgpu_render_state.as_ref() {
            // Printed for bug reports: which GPU, driver and graphics API the preview uses
            let i = rs.adapter.get_info();
            eprintln!("MagLabel 3D preview: {} ({:?}, {:?}, driver {} {})", i.name, i.backend, i.device_type, i.driver, i.driver_info);
        }
        let renderer = cc.wgpu_render_state.as_ref().map(Renderer::new);
        MagLabelApp {
            p: Params::default(),
            custom_font: None,
            custom_font_gen: 0,
            font_status: (FontStatus::Ready, "Ready".into()),
            model: None,
            model_params: Params::default(),
            ghosts: Mesh::default(),
            status: BuildStatus::Building,
            worker: Worker::spawn(move || ctx.request_repaint()),
            generation: 0,
            requested_key: None,
            dirty_since: Some(Instant::now() - Duration::from_secs(1)),
            xray: false,
            wireframe: false,
            slice_pct: 100.0,
            camera: Camera::default(),
            framed: false,
            renderer,
            upload_pending: false,
            text_color_before_link: None,
            toast: None,
            last_frame: Instant::now(),
            viewport_aspect: 1.6,
            screenshot: std::env::var_os("MAGLABEL_SCREENSHOT").map(|p| (p.into(), 0)),
            show_licenses: std::env::var("MAGLABEL_VIEW").is_ok_and(|v| v.contains("licenses")),
            bench: std::env::var("MAGLABEL_BENCH").ok().map(|m| {
                let (mode, n) = m.split_once(':').unwrap_or((m.as_str(), "200"));
                (mode == "orbit", n.parse().unwrap_or(200), 0, Instant::now())
            }),
            preview_px: [0, 0],
        }
    }

    fn active_font(&self) -> LabelFont {
        self.custom_font
            .clone()
            .or_else(|| LabelFont::bundled(self.p.font_index))
            .or_else(|| LabelFont::bundled(0))
            .expect("bundled fonts parse")
    }

    fn font_key(&self) -> (usize, u64) {
        if self.custom_font.is_some() { (usize::MAX, self.custom_font_gen) } else { (self.p.font_index, 0) }
    }

    fn toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    /// Queues a rebuild when the geometry parameters changed (40 ms debounce, like the app).
    fn schedule_rebuild(&mut self) {
        let (fi, fg) = self.font_key();
        let key = (geometry_key(&self.p), fi, fg);
        if self.requested_key.as_ref() != Some(&key) {
            if self.dirty_since.is_none() {
                self.dirty_since = Some(Instant::now());
            }
            if self.dirty_since.is_some_and(|t| t.elapsed() >= Duration::from_millis(40)) {
                self.generation += 1;
                self.worker.request(Job { generation: self.generation, params: self.p.clone(), font: self.active_font() });
                self.requested_key = Some(key);
                self.dirty_since = None;
                self.status = BuildStatus::Building;
            }
        } else {
            self.dirty_since = None;
        }
    }

    fn receive_builds(&mut self) {
        while let Ok(b) = self.worker.rx.try_recv() {
            if b.generation != self.generation {
                continue;
            }
            match b.result {
                Ok(m) => {
                    self.model = Some(m);
                    self.model_params = b.params;
                    self.ghosts = b.ghosts;
                    self.status = BuildStatus::Ready;
                    self.upload_pending = true;
                }
                Err(e) => self.status = BuildStatus::Error(e),
            }
        }
    }

    /// The model for export: the current settings, built now if a rebuild is still pending.
    fn export_model(&mut self) -> Option<Arc<LabelModel>> {
        let up_to_date = self.model.is_some()
            && geometry_key(&self.model_params) == geometry_key(&self.p)
            && self.requested_key.as_ref().is_some_and(|k| (k.1, k.2) == self.font_key());
        if up_to_date {
            return self.model.clone();
        }
        let built = worker::build(Job { generation: self.generation, params: self.p.clone(), font: self.active_font() });
        match built.result {
            Ok(m) => Some(m),
            Err(e) => {
                self.toast(format!("Export failed: {e}"));
                None
            }
        }
    }

    fn save(&mut self, default_name: String, filter: (&str, &str), bytes: impl FnOnce(&Self, &LabelModel) -> Result<Vec<u8>, String>, done: &str) {
        let Some(model) = self.export_model() else { return };
        let data = match bytes(self, &model) {
            Ok(d) => d,
            Err(e) => {
                self.toast(format!("Export failed: {e}"));
                return;
            }
        };
        let mut dialog = rfd::FileDialog::new().set_file_name(&default_name).add_filter(filter.0, &[filter.1]);
        if let Some(dir) = dirs::download_dir() {
            dialog = dialog.set_directory(dir);
        }
        if let Some(path) = dialog.save_file() {
            match std::fs::write(&path, data) {
                Ok(()) => self.toast(done),
                Err(e) => self.toast(format!("Could not save {}: {e}", path.display())),
            }
        }
    }

    fn file_stem(&self) -> String {
        sanitize_filename(&self.p.text)
    }

    fn load_custom_font(&mut self) {
        let Some(path) = rfd::FileDialog::new().add_filter("Fonts", &["ttf", "otf", "woff"]).pick_file() else { return };
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "font".into());
        let parsed = std::fs::read(&path).map_err(|e| e.to_string()).and_then(|b| LabelFont::from_file_bytes(b, &name));
        match parsed {
            Ok(f) => {
                self.custom_font = Some(f);
                self.custom_font_gen += 1;
                self.font_status = (FontStatus::Ready, name.chars().take(14).collect());
                self.toast(format!("Loaded custom font: {name}"));
            }
            Err(_) => {
                self.font_status = (FontStatus::Error, "Invalid font".into());
                self.toast("Could not parse font file. Use valid .TTF or .OTF.");
            }
        }
    }

    fn reset(&mut self) {
        self.p = Params::default();
        self.custom_font = None;
        self.font_status = (FontStatus::Ready, "Ready".into());
        self.xray = false;
        self.wireframe = false;
        self.slice_pct = 100.0;
        self.text_color_before_link = None;
        self.toast("Parameters reset to defaults");
    }

    fn set_base_color(&mut self, hex: String) {
        self.p.base_color = hex.clone();
        if self.p.enable_face_layer {
            self.p.text_color = hex; // text follows the base while the accent face is on
        }
    }

    fn total_thickness(&self) -> f64 {
        self.model.as_ref().map_or(4.4, |m| m.stats.total_thickness)
    }

    fn slice_z(&self) -> Option<f64> {
        (self.slice_pct < 100.0).then(|| self.slice_pct / 100.0 * (self.total_thickness() + 0.5))
    }
}

// ---------------------------------------------------------------------------------------
// Widgets
// ---------------------------------------------------------------------------------------

fn style(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = PANEL;
    v.window_fill = PANEL;
    v.extreme_bg_color = INPUT;
    v.faint_bg_color = CARD;
    v.override_text_color = Some(TEXT);
    v.selection.bg_fill = EMERALD.gamma_multiply(0.6);
    v.selection.stroke = Stroke::new(1.0, EMERALD);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    v.widgets.inactive.bg_fill = INPUT;
    v.widgets.inactive.weak_bg_fill = INPUT;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    v.widgets.hovered.bg_fill = HOVER;
    v.widgets.hovered.weak_bg_fill = HOVER;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x3b, 0x4e, 0x6e));
    v.widgets.active.bg_fill = HOVER;
    v.widgets.active.weak_bg_fill = HOVER;
    v.slider_trailing_fill = true;
    ctx.set_visuals(v);
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = Vec2::new(8.0, 6.0);
        s.spacing.slider_width = 340.0;
        s.spacing.interact_size.y = 22.0;
    });
}

fn card(ui: &mut egui::Ui, num: &str, title: &str, accent: Color32, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let id = ui.make_persistent_id(title);
            let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, true);
            let header = egui::Frame::new().fill(CARD_HEAD).inner_margin(Margin::symmetric(12, 8)).corner_radius(CornerRadius::same(10));
            let resp = header
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        egui::Frame::new()
                            .fill(accent.gamma_multiply(0.18))
                            .corner_radius(CornerRadius::same(5))
                            .inner_margin(Margin::symmetric(6, 1))
                            .show(ui, |ui| ui.label(RichText::new(num).monospace().strong().color(accent).size(11.0)));
                        ui.label(RichText::new(title.to_uppercase()).strong().size(11.5).color(TEXT));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new(if state.is_open() { "▾" } else { "▸" }).color(MUTED));
                        });
                    });
                })
                .response
                .interact(egui::Sense::click());
            if resp.clicked() {
                state.toggle(ui);
            }
            state.show_body_unindented(ui, |ui| {
                egui::Frame::new().inner_margin(Margin::same(12)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    add(ui);
                });
            });
        });
    ui.add_space(8.0);
}

fn value_label(ui: &mut egui::Ui, label: &str, value: &str, accent: Color32) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).color(Color32::from_rgb(0xcb, 0xd5, 0xe1)).size(12.0));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(value).monospace().color(accent).size(12.0));
        });
    });
}

/// A labelled slider: name left, value right, bar below. Returns true when changed.
#[allow(clippy::too_many_arguments)]
fn slider(ui: &mut egui::Ui, label: &str, value_text: &str, accent: Color32, v: &mut f64, lo: f64, hi: f64, step: f64) -> bool {
    ui.vertical(|ui| {
        value_label(ui, label, value_text, accent);
        ui.scope(|ui| {
            ui.visuals_mut().selection.bg_fill = accent;
            ui.spacing_mut().slider_width = ui.available_width() - 4.0;
            ui.add(egui::Slider::new(v, lo..=hi).step_by(step).show_value(false).trailing_fill(true)).changed()
        })
        .inner
    })
    .inner
}

/// Two sliders side by side.
fn two_cols(ui: &mut egui::Ui, left: impl FnOnce(&mut egui::Ui), right: impl FnOnce(&mut egui::Ui)) {
    ui.columns(2, |c| {
        left(&mut c[0]);
        right(&mut c[1]);
    });
}

fn toggle(ui: &mut egui::Ui, on: &mut bool, accent: Color32) -> egui::Response {
    let size = Vec2::new(36.0, 20.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, egui::Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool_responsive(resp.id, *on);
    let enabled = ui.is_enabled();
    let bg = if *on { accent } else { INPUT };
    let bg = if enabled { bg } else { bg.gamma_multiply(0.4) };
    ui.painter().rect(rect, CornerRadius::same(10), bg, Stroke::new(1.0, BORDER), egui::StrokeKind::Inside);
    let x = egui::lerp((rect.left() + 10.0)..=(rect.right() - 10.0), t);
    let knob = if *on { Color32::WHITE } else { MUTED };
    ui.painter().circle_filled(egui::pos2(x, rect.center().y), 7.0, knob);
    resp
}

/// A small eye icon (lens outline and pupil), about 12 × 8 points, centred on `c`.
fn paint_eye(painter: &egui::Painter, c: egui::Pos2, colour: Color32) {
    let (hw, hh) = (6.0, 3.6);
    let mut pts = Vec::with_capacity(34);
    for k in 0..=16 {
        let t = k as f32 / 16.0;
        pts.push(egui::pos2(c.x - hw + 2.0 * hw * t, c.y - hh * (std::f32::consts::PI * t).sin()));
    }
    for k in 1..16 {
        let t = 1.0 - k as f32 / 16.0;
        pts.push(egui::pos2(c.x - hw + 2.0 * hw * t, c.y + hh * (std::f32::consts::PI * t).sin()));
    }
    painter.add(egui::Shape::closed_line(pts, Stroke::new(1.2, colour)));
    painter.circle_filled(c, 1.9, colour);
}

/// A switch row: title + subtitle on the left, toggle on the right.
fn switch_row(ui: &mut egui::Ui, title: &str, subtitle: &str, on: &mut bool, accent: Color32) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        // Keep the text clear of the toggle: cap its column and let long subtitles wrap.
        let gap = 12.0;
        let text_w = (ui.available_width() - 36.0 - gap).max(60.0);
        ui.vertical(|ui| {
            ui.set_max_width(text_w);
            ui.add(egui::Label::new(RichText::new(title).strong().size(12.5)).wrap());
            if !subtitle.is_empty() {
                ui.add(egui::Label::new(RichText::new(subtitle).size(10.5).color(MUTED)).wrap());
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            changed = toggle(ui, on, accent).changed();
        });
    });
    changed
}

/// A two-option segmented control. Returns the option clicked, if any.
fn segmented<T: Copy + PartialEq>(ui: &mut egui::Ui, current: T, options: &[(T, &str)], accent: Color32, light: Color32) -> Option<T> {
    let mut clicked = None;
    egui::Frame::new()
        .fill(INPUT)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(3))
        .show(ui, |ui| {
            ui.columns(options.len(), |cols| {
                for (i, (val, label)) in options.iter().enumerate() {
                    let active = *val == current;
                    let text = RichText::new(*label).size(11.5).color(if active { light } else { MUTED });
                    let b = egui::Button::new(text)
                        .fill(if active { accent.gamma_multiply(0.2) } else { Color32::TRANSPARENT })
                        .stroke(if active { Stroke::new(1.0, accent.gamma_multiply(0.6)) } else { Stroke::NONE })
                        .corner_radius(CornerRadius::same(6))
                        .min_size(Vec2::new(cols[i].available_width(), 24.0));
                    if cols[i].add(b).clicked() && !active {
                        clicked = Some(*val);
                    }
                }
            });
        });
    clicked
}

fn hint(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(11.0).color(MUTED));
}

/// Colour picker with the filament swatches. Returns the new colour if changed.
fn color_box(ui: &mut egui::Ui, title: &str, hex: &str, enabled: bool) -> Option<String> {
    let mut out = None;
    ui.add_enabled_ui(enabled, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new(title).strong().size(12.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mut rgb = parse_hex(hex);
                if egui::color_picker::color_edit_button_srgb(ui, &mut rgb).changed() {
                    out = Some(to_hex(rgb));
                }
            });
        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
            for sw in FILAMENT_SWATCHES {
                let c = parse_hex(sw);
                let (rect, resp) = ui.allocate_exact_size(Vec2::splat(16.0), egui::Sense::click());
                let r = if resp.hovered() { 8.8 } else { 8.0 };
                ui.painter().circle(rect.center(), r, Color32::from_rgb(c[0], c[1], c[2]), Stroke::new(1.0, Color32::from_white_alpha(64)));
                if hex.eq_ignore_ascii_case(sw) {
                    ui.painter().circle_stroke(rect.center(), r + 2.0, Stroke::new(1.5, TEXT));
                }
                if resp.on_hover_text(format!("{title} {sw}")).clicked() {
                    out = Some(sw.to_string());
                }
            }
        });
    });
    out
}

fn inset(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(INPUT)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(9))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
}

fn pill(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) -> egui::Response {
    egui::Frame::new()
        .fill(PANEL.gamma_multiply(0.92))
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(10, 5))
        .show(ui, |ui| {
            ui.horizontal(|ui| add(ui));
        })
        .response
}

// ---------------------------------------------------------------------------------------
// Sidebar
// ---------------------------------------------------------------------------------------

impl MagLabelApp {
    fn sidebar(&mut self, ui: &mut egui::Ui) {
        // Brand header
        egui::Frame::new().fill(Color32::from_rgb(0x0e, 0x13, 0x1c)).inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("MagLabel").strong().size(15.0).color(Color32::WHITE));
                        ui.label(RichText::new("3D").strong().size(15.0).color(EMERALD_LIGHT));
                        egui::Frame::new()
                            .fill(EMERALD.gamma_multiply(0.12))
                            .stroke(Stroke::new(1.0, EMERALD.gamma_multiply(0.4)))
                            .corner_radius(CornerRadius::same(4))
                            .inner_margin(Margin::symmetric(5, 1))
                            .show(ui, |ui| ui.label(RichText::new(format!("v{}", env!("CARGO_PKG_VERSION"))).monospace().size(10.0).color(EMERALD_LIGHT)));
                        if ui.add(egui::Label::new(RichText::new("Licences").size(10.5).color(MUTED).underline()).sense(egui::Sense::click()))
                            .on_hover_text("MagLabel 3D's MIT License, the fonts' licences and the third-party libraries'")
                            .clicked()
                        {
                            self.show_licenses = true;
                        }
                    });
                    ui.label(RichText::new("Parametric Embedded-Magnet Label Studio").size(11.0).color(MUTED));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(egui::Button::new(RichText::new("⟲").size(16.0)).frame(false)).on_hover_text("Reset to Defaults").clicked() {
                        self.reset();
                    }
                });
            });
        });

        if self.show_licenses {
            let mut open = true;
            egui::Window::new("Licences")
                .open(&mut open)
                .default_size([560.0, 520.0])
                .collapsible(false)
                .show(ui.ctx(), |ui| {
                    // ~8,000 lines: lay out only the rows in view
                    let lines = maglabel3d::licenses::lines();
                    let font = egui::FontId::monospace(11.0);
                    let row_h = ui.fonts_mut(|f| f.row_height(&font));
                    ui.spacing_mut().item_spacing.y = 0.0; // before show_rows: it counts rows with this spacing
                    egui::ScrollArea::both().auto_shrink([false, false]).show_rows(ui, row_h, lines.len(), |ui, rows| {
                        for line in &lines[rows] {
                            ui.add(egui::Label::new(RichText::new(line.as_str()).font(font.clone())).extend());
                        }
                    });
                });
            self.show_licenses = open;
        }

        // Footer: pause guide and exports (laid out first so it stays pinned at the bottom)
        egui::Panel::bottom("footer")
            .frame(egui::Frame::new().fill(Color32::from_rgb(0x0e, 0x13, 0x1c)).inner_margin(Margin::same(14)))
            .resizable(false)
            .show_separator_line(true)
            .show(ui, |ui| self.footer(ui));

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(PANEL).inner_margin(Margin::same(14)))
            .show(ui, |ui| {
                // Screenshot mode can show the end of the sidebar (MAGLABEL_VIEW=sidebar-end)
                let to_end = self.screenshot.is_some() && std::env::var("MAGLABEL_VIEW").is_ok_and(|v| v.contains("sidebar-end"));
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    self.section_text(ui);
                    self.section_plate(ui);
                    self.section_magnets(ui);
                    self.section_filaments(ui);
                    if to_end {
                        ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
                    }
                });
            });
    }

    fn section_text(&mut self, ui: &mut egui::Ui) {
        card(ui, "1", "Typography & Text", EMERALD, |ui| {
            value_label(ui, "Label Text", "Multi-line supported", MUTED);
            ui.add(
                egui::TextEdit::multiline(&mut self.p.text)
                    .desired_rows(1)
                    .desired_width(f32::INFINITY)
                    .hint_text("M3 × 12mm")
                    .font(egui::TextStyle::Body),
            );
            ui.add_space(4.0);

            ui.horizontal(|ui| {
                ui.label(RichText::new("Font").size(12.0).color(Color32::from_rgb(0xcb, 0xd5, 0xe1)));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (col, text) = match self.font_status.0 {
                        FontStatus::Ready => (EMERALD_LIGHT, self.font_status.1.clone()),
                        FontStatus::Error => (ROSE, self.font_status.1.clone()),
                    };
                    ui.label(RichText::new(format!("● {text}")).monospace().size(10.5).color(col));
                });
            });
            ui.horizontal(|ui| {
                let current = match &self.custom_font {
                    Some(f) => format!("Custom: {}", f.name),
                    None => BUNDLED_FONTS[self.p.font_index.min(15)].name.to_string(),
                };
                let mut chosen = None;
                egui::ComboBox::from_id_salt("font")
                    .selected_text(current)
                    .width(ui.available_width() - 66.0)
                    .height(420.0)
                    .show_ui(ui, |ui| {
                        for (i, f) in BUNDLED_FONTS.iter().enumerate() {
                            if ui.selectable_label(self.custom_font.is_none() && self.p.font_index == i, f.name).clicked() {
                                chosen = Some(i);
                            }
                        }
                        if let Some(f) = &self.custom_font {
                            let _ = ui.selectable_label(true, format!("Custom: {}", f.name));
                        }
                    });
                if let Some(i) = chosen {
                    self.p.font_index = i;
                    self.custom_font = None;
                    self.font_status = (FontStatus::Ready, "Ready".into());
                }
                if ui.button(RichText::new("⬆ .TTF").size(11.0)).on_hover_text("Upload Custom .TTF or .OTF Font").clicked() {
                    self.load_custom_font();
                }
            });
            ui.add_space(4.0);

            ui.label(RichText::new("Text Geometry Mode").size(12.0).strong());
            if let Some(m) = segmented(ui, self.p.text_mode, &[(TextMode::Raised, "Raised (Layer Swap)"), (TextMode::Flush, "Flush Inlay (3MF)")], EMERALD, EMERALD_LIGHT) {
                self.p.text_mode = m;
            }
            hint(ui, match self.p.text_mode {
                TextMode::Raised => "Text extrudes above the base plate—ideal for single-extruder filament swaps or raised multi-color 3MF.",
                TextMode::Flush => "Text sits flush inside recessed base pockets—prints completely flat with AMS/MMU multi-material.",
            });
            ui.add_space(4.0);

            two_cols(
                ui,
                |ui| {
                    let t = format!("{} mm", fixed(self.p.font_size, 1));
                    slider(ui, "Font Size", &t, EMERALD_LIGHT, &mut self.p.font_size, 5.0, 36.0, 0.5);
                },
                |ui| {
                    let t = format!("{} mm", fixed(self.p.letter_spacing, 1));
                    slider(ui, "Tracking", &t, EMERALD_LIGHT, &mut self.p.letter_spacing, -1.0, 5.0, 0.1);
                },
            );
            let slant_text = if self.p.italic_slant > 0.0 { format!("{}°", self.p.italic_slant) } else { "Off".into() };
            slider(ui, "Italic Slant", &slant_text, EMERALD_LIGHT, &mut self.p.italic_slant, 0.0, 25.0, 1.0);
            ui.add_enabled_ui(self.p.italic_slant > 0.0, |ui| {
                ui.checkbox(&mut self.p.slant_plate, RichText::new("Slant base plate & rim too (parallelogram label)").size(11.0).color(MUTED));
            });
            let th_label = if self.p.text_mode == TextMode::Raised { "Raised Text Height" } else { "Flush Inlay Depth" };
            let t = format!("{} mm", fixed(self.p.text_height, 1));
            slider(ui, th_label, &t, EMERALD_LIGHT, &mut self.p.text_height, 0.4, 4.0, 0.2);
        });
    }

    fn section_plate(&mut self, ui: &mut egui::Ui) {
        let eff = self.model.as_ref().map_or(self.p.base_thickness, |m| m.stats.effective_base_thickness);
        card(ui, "2", "Base Plate", BLUE, |ui| {
            two_cols(
                ui,
                |ui| {
                    let t = format!("{} mm", fixed(self.p.pad_x, 1));
                    slider(ui, "Padding X", &t, BLUE_LIGHT, &mut self.p.pad_x, 1.5, 25.0, 0.5);
                },
                |ui| {
                    let t = format!("{} mm", fixed(self.p.pad_y, 1));
                    slider(ui, "Padding Y", &t, BLUE_LIGHT, &mut self.p.pad_y, 1.5, 20.0, 0.5);
                },
            );
            two_cols(
                ui,
                |ui| {
                    let t = format!("{} mm", fixed(self.p.corner_radius, 1));
                    slider(ui, "Corner Radius", &t, BLUE_LIGHT, &mut self.p.corner_radius, 0.0, 15.0, 0.5);
                },
                |ui| {
                    let t = format!("{} mm", fixed(eff, 1));
                    slider(ui, "Base Thickness", &t, BLUE_LIGHT, &mut self.p.base_thickness, 1.6, 8.0, 0.2);
                },
            );
            ui.separator();
            switch_row(ui, "Raised Perimeter Rim", "Adds matching outer border frame", &mut self.p.enable_rim, BLUE);
        });
    }

    fn section_magnets(&mut self, ui: &mut egui::Ui) {
        let stats = self.model.as_ref().map(|m| m.stats.clone()).unwrap_or_default();
        card(ui, "3", "Embedded Magnets", AMBER, |ui| {
            let inserted = self.p.magnet_mount == MagnetMount::Inserted;
            let subtitle = if inserted { "Open rear pockets, magnets added after printing" } else { "Fully enclosed cavities bridged mid-print" };
            switch_row(ui, "Magnet Pockets", subtitle, &mut self.p.enable_magnets, AMBER);

            ui.add_enabled_ui(self.p.enable_magnets, |ui| {
                ui.add_space(4.0);
                ui.label(RichText::new("Magnet Mounting").size(12.0).strong());
                if let Some(m) = segmented(ui, self.p.magnet_mount, &[(MagnetMount::Embedded, "Embedded (Pause)"), (MagnetMount::Inserted, "Inserted from Back")], AMBER, AMBER_LIGHT) {
                    self.p.magnet_mount = m;
                    self.p.mag_tol = self.p.tolerance_preset();
                }
                hint(ui, if self.p.magnet_mount == MagnetMount::Inserted {
                    "Pockets open on the back of the label: print without pausing, then press-fit or glue the magnets in from behind."
                } else {
                    "Magnets are sealed inside the plate: the print pauses so you can drop them in before the roof is bridged."
                });

                if self.p.magnet_mount == MagnetMount::Inserted {
                    ui.add_space(4.0);
                    ui.label(RichText::new("Magnet Retention").size(12.0).strong());
                    if let Some(r) = segmented(ui, self.p.mag_retention, &[(MagRetention::Press, "Press Fit"), (MagRetention::Glued, "Glued")], AMBER, AMBER_LIGHT) {
                        self.p.mag_retention = r;
                        self.p.mag_tol = self.p.tolerance_preset();
                    }
                    hint(ui, &match self.p.mag_retention {
                        MagRetention::Press => format!("Tight pockets (+{} mm): push magnets in, e.g. with a vise or flat tool. Raise Fit Tolerance slightly if your printer runs tight.", fixed(TOL_PRESS, 2)),
                        MagRetention::Glued => format!("Loose pockets (+{} mm) leave room for CA glue or epoxy; magnets slide in freely.", fixed(TOL_GLUED, 2)),
                    });
                }

                ui.add_space(4.0);
                ui.label(RichText::new("Magnet Profile").size(12.0).strong());
                if let Some(s) = segmented(ui, self.p.magnet_shape, &[(MagnetShape::Cylinder, "● Cylinder Disc"), (MagnetShape::Rectangle, "▬ Rectangle Bar")], AMBER, AMBER_LIGHT) {
                    self.p.magnet_shape = s;
                }
                ui.add_space(2.0);
                match self.p.magnet_shape {
                    MagnetShape::Cylinder => two_cols(
                        ui,
                        |ui| {
                            let t = format!("{} mm", fixed(self.p.mag_diam, 1));
                            slider(ui, "Diameter", &t, AMBER_LIGHT, &mut self.p.mag_diam, 3.0, 20.0, 0.5);
                        },
                        |ui| {
                            let t = format!("{} mm", fixed(self.p.mag_thick_cyl, 1));
                            slider(ui, "Thickness", &t, AMBER_LIGHT, &mut self.p.mag_thick_cyl, 1.0, 5.0, 0.2);
                        },
                    ),
                    MagnetShape::Rectangle => {
                        two_cols(
                            ui,
                            |ui| {
                                let t = format!("{} mm", fixed(self.p.mag_len, 1));
                                slider(ui, "Length (X)", &t, AMBER_LIGHT, &mut self.p.mag_len, 4.0, 30.0, 0.5);
                            },
                            |ui| {
                                let t = format!("{} mm", fixed(self.p.mag_wid, 1));
                                slider(ui, "Width (Y)", &t, AMBER_LIGHT, &mut self.p.mag_wid, 3.0, 18.0, 0.5);
                            },
                        );
                        let t = format!("{} mm", fixed(self.p.mag_thick_rect, 1));
                        slider(ui, "Thickness (Z)", &t, AMBER_LIGHT, &mut self.p.mag_thick_rect, 1.0, 5.0, 0.2);
                    }
                }
                two_cols(
                    ui,
                    |ui| {
                        let t = format!("+{} mm", fixed(self.p.mag_tol, 2));
                        slider(ui, "Fit Tolerance", &t, AMBER_LIGHT, &mut self.p.mag_tol, 0.05, 0.8, 0.05);
                    },
                    |ui| {
                        ui.add_enabled_ui(!inserted, |ui| {
                            let t = format!("{} mm", fixed(self.p.mag_floor, 1));
                            slider(ui, "Bottom Floor", &t, AMBER_LIGHT, &mut self.p.mag_floor, 0.2, 2.0, 0.2);
                        })
                        .response
                        .on_hover_text("Only used for embedded magnets");
                    },
                );
                ui.add_space(4.0);
                inset(ui, |ui| {
                    switch_row(ui, "Auto-Scale Count by Width", "", &mut self.p.auto_mag_count, AMBER);
                    let display = if self.p.auto_mag_count { format!("Auto ({})", stats.mag_count) } else { format!("{}× Manual", stats.mag_count) };
                    ui.add_enabled_ui(!self.p.auto_mag_count, |ui| {
                        let mut count = if self.p.auto_mag_count { stats.mag_count as f64 } else { self.p.manual_mag_count as f64 };
                        if slider(ui, "Magnet Count", &display, AMBER_LIGHT, &mut count, 1.0, 6.0, 1.0) && !self.p.auto_mag_count {
                            self.p.manual_mag_count = count as u32;
                        }
                    });
                });
            });

            if stats.was_clamped {
                ui.add_space(4.0);
                egui::Frame::new()
                    .fill(ROSE.gamma_multiply(0.1))
                    .stroke(Stroke::new(1.0, ROSE.gamma_multiply(0.3)))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new("Base thickness auto-clamped to keep a solid roof above the magnets / floor below the inlay.")
                                .size(11.0)
                                .color(Color32::from_rgb(0xfd, 0xa4, 0xaf)),
                        );
                    });
            }
        });
    }

    fn section_filaments(&mut self, ui: &mut egui::Ui) {
        card(ui, "4", "Filaments & Inspection", PURPLE, |ui| {
            let mut new_base = None;
            let mut new_text = None;
            let face_on = self.p.enable_face_layer;
            let (base_hex, text_hex) = (self.p.base_color.clone(), self.p.text_color.clone());
            two_cols(
                ui,
                |ui| inset(ui, |ui| new_base = color_box(ui, "Base Filament", &base_hex, true)),
                |ui| {
                    inset(ui, |ui| {
                        new_text = color_box(ui, "Text Filament", &text_hex, !face_on);
                        if face_on {
                            ui.label(RichText::new("Matches Base while Accent Face is on").size(10.0).color(PURPLE_LIGHT));
                        }
                    })
                },
            );
            if let Some(h) = new_base {
                self.set_base_color(h);
            }
            if let Some(h) = new_text {
                self.p.text_color = h;
            }
            ui.add_space(4.0);

            inset(ui, |ui| {
                let mut on = self.p.enable_face_layer;
                if switch_row(ui, "Accent Face Layer", "Top surface under the text in its own colour; sides stay plate-coloured", &mut on, PURPLE) {
                    self.p.enable_face_layer = on;
                    if on {
                        self.text_color_before_link = Some(self.p.text_color.clone());
                        self.p.text_color = self.p.base_color.clone();
                    } else if let Some(c) = self.text_color_before_link.take() {
                        self.p.text_color = c;
                    }
                }
                if self.p.enable_face_layer {
                    let t = format!("{} mm", fixed(self.p.face_thickness, 1));
                    slider(ui, "Face Thickness", &t, PURPLE_LIGHT, &mut self.p.face_thickness, 0.2, 2.0, 0.2);
                    let t = format!("{} mm", fixed(self.p.face_border, 1));
                    slider(ui, "Edge Border", &t, PURPLE_LIGHT, &mut self.p.face_border, 0.8, 4.0, 0.2);
                    let face_hex = self.p.face_color.clone();
                    if let Some(h) = color_box(ui, "Face Filament", &face_hex, true) {
                        self.p.face_color = h;
                    }
                }
            });
            ui.add_space(4.0);

            ui.columns(2, |c| {
                // The eye is painted, not a 👁 character: egui's bundled fonts lack that glyph,
                // and only Windows fills it in from a system font (Linux showed a box).
                for (i, (label, on)) in [("\u{2003} X-Ray Magnets", &mut self.xray), ("▦ Wireframe", &mut self.wireframe)].into_iter().enumerate() {
                    let colour = if *on { PURPLE_LIGHT } else { TEXT };
                    let b = egui::Button::new(RichText::new(label).size(12.0).color(colour))
                        .fill(if *on { PURPLE.gamma_multiply(0.15) } else { INPUT })
                        .stroke(Stroke::new(1.0, if *on { PURPLE } else { BORDER }))
                        .corner_radius(CornerRadius::same(8))
                        .min_size(Vec2::new(c[i].available_width(), 30.0));
                    let resp = c[i].add(b);
                    if i == 0 {
                        let centre = egui::pos2(resp.rect.left() + c[i].spacing().button_padding.x + 6.0, resp.rect.center().y);
                        paint_eye(c[i].painter(), centre, colour);
                    }
                    if resp.clicked() {
                        *on = !*on;
                    }
                }
            });
            let slice_text = if self.slice_pct >= 100.0 {
                "100% (Full)".to_string()
            } else {
                format!("{}% (Z={}mm)", self.slice_pct, fixed(self.slice_z().unwrap_or(0.0), 1))
            };
            slider(ui, "Z-Slice Cross-Section", &slice_text, PURPLE_LIGHT, &mut self.slice_pct, 10.0, 100.0, 1.0);
        });
    }

    fn footer(&mut self, ui: &mut egui::Ui) {
        let stats = self.model.as_ref().map(|m| m.stats.clone()).unwrap_or_default();
        egui::Frame::new()
            .fill(CARD)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(9))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                value_label(ui, "Slicer Pauses (0.2 mm layers)", &guide::dims_badge(&stats), EMERALD_LIGHT);
                if let Some(m) = segmented(ui, self.p.color_change_mode, &[(ColorChangeMode::Auto, "AMS / Multi-material"), (ColorChangeMode::Manual, "Manual Swaps")], EMERALD, EMERALD_LIGHT) {
                    self.p.color_change_mode = m;
                }
                for line in guide::pause_guide(&self.p, &stats) {
                    ui.label(RichText::new(line).monospace().size(10.5).color(MUTED));
                }
            });
        ui.add_space(8.0);
        ui.columns(2, |c| {
            let b = egui::Button::new(RichText::new("⬇ Multi-Color .3MF").strong().size(12.5).color(Color32::WHITE))
                .fill(Color32::from_rgb(0x05, 0x96, 0x69))
                .corner_radius(CornerRadius::same(12))
                .min_size(Vec2::new(c[0].available_width(), 36.0));
            if c[0].add(b).clicked() {
                let name = format!("{}_multicolor.3mf", self.file_stem());
                self.save(name, ("3MF", "3mf"), |s, m| export::threemf_bytes(m, &s.p), "Exported .3MF — assign a filament to each part in your slicer");
            }
            let b = egui::Button::new(RichText::new("⬇ Single .STL").strong().size(12.5))
                .fill(CARD)
                .stroke(Stroke::new(1.0, BORDER))
                .corner_radius(CornerRadius::same(12))
                .min_size(Vec2::new(c[1].available_width(), 36.0));
            if c[1].add(b).clicked() {
                let name = format!("{}_combined.stl", self.file_stem());
                self.save(name, ("STL", "stl"), |_, m| Ok(export::combined_stl(m)), "Exported Combined Binary .STL");
            }
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new("Split parts:").size(11.0).color(MUTED));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let link = |ui: &mut egui::Ui, t: &str| ui.add(egui::Button::new(RichText::new(t).size(11.0).underline().color(MUTED)).frame(false)).clicked();
                if link(ui, "letters.stl") {
                    let has_text = self.export_model().is_some_and(|m| m.text.is_some());
                    if has_text {
                        let name = format!("{}_letters.stl", self.file_stem());
                        self.save(name, ("STL", "stl"), |_, m| Ok(export::stl_bytes(&[m.text.as_ref().unwrap()])), "Exported Letters .STL");
                    } else {
                        self.toast("No text to export — label text is empty");
                    }
                }
                if self.p.enable_face_layer && link(ui, "face_layer.stl") {
                    let name = format!("{}_face_layer.stl", self.file_stem());
                    self.save(
                        name,
                        ("STL", "stl"),
                        |_, m| m.face.as_ref().map(|f| export::stl_bytes(&[f])).ok_or_else(|| "no face layer".to_string()),
                        "Exported Face Layer .STL",
                    );
                }
                if link(ui, "base_plate.stl") {
                    let name = format!("{}_base_plate.stl", self.file_stem());
                    self.save(name, ("STL", "stl"), |_, m| Ok(export::stl_bytes(&[&m.base])), "Exported Base Plate .STL");
                }
            });
        });
    }

    // -----------------------------------------------------------------------------------
    // Viewport
    // -----------------------------------------------------------------------------------

    fn viewport(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let rect = ui.max_rect();
        ui.painter().rect_filled(rect, CornerRadius::ZERO, VIEWPORT_BG);
        let resp = ui.interact(rect, ui.make_persistent_id("viewport"), egui::Sense::click_and_drag());
        let (w, h) = (rect.width().max(1.0), rect.height().max(1.0));
        self.viewport_aspect = w / h;

        // Camera input
        let d = resp.drag_delta();
        if resp.dragged_by(egui::PointerButton::Primary) {
            self.camera.orbit(d.x, d.y, h);
        } else if resp.dragged_by(egui::PointerButton::Secondary) {
            self.camera.pan_by(d.x, d.y, w, h);
        } else if resp.dragged_by(egui::PointerButton::Middle) {
            self.camera.zoom_by(-d.y * 4.0);
        }
        if resp.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll != 0.0 {
                self.camera.zoom_by(scroll);
            }
        }
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32();
        self.last_frame = now;
        if self.camera.update(dt) {
            ui.ctx().request_repaint();
        }

        // 3D render
        let ppp = ui.ctx().pixels_per_point();
        let px = [(w * ppp).round() as u32, (h * ppp).round() as u32];
        self.preview_px = px;
        let mut shown = false;
        let slice_z = self.slice_z().map(|z| z as f32);
        if let (Some(r), Some(rs)) = (self.renderer.as_mut(), frame.wgpu_render_state()) {
            if self.upload_pending {
                if let Some(m) = &self.model {
                    r.set_meshes(&rs.device, &SceneMeshes { base: &m.base, text: m.text.as_ref(), face: m.face.as_ref(), ghosts: &self.ghosts });
                }
                self.upload_pending = false;
            }
            let style = SceneStyle {
                base_color: parse_hex(&self.p.base_color),
                text_color: parse_hex(&self.p.text_color),
                face_color: parse_hex(&self.p.face_color),
                xray: self.xray,
                wireframe: self.wireframe,
                slice_z,
                show_ghosts: self.p.enable_magnets && (self.xray || self.slice_pct < 100.0 || self.p.magnet_mount == MagnetMount::Inserted),
            };
            if let Some(tex) = r.render(rs, px, &self.camera, &style) {
                ui.painter().image(tex, rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                shown = true;
            }
        }
        if !shown {
            let reason = GPU_ERROR.get();
            let note = egui::Rect::from_center_size(rect.center(), Vec2::new(440.0, if reason.is_some() { 165.0 } else { 110.0 }));
            ui.scope_builder(egui::UiBuilder::new().max_rect(note), |ui| {
                egui::Frame::new()
                    .fill(AMBER.gamma_multiply(0.1))
                    .stroke(Stroke::new(1.0, AMBER.gamma_multiply(0.4)))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::same(16))
                    .show(ui, |ui| {
                        ui.vertical_centered(|ui| {
                            ui.label(RichText::new("3D preview unavailable").strong().color(Color32::from_rgb(0xfe, 0xf3, 0xc7)));
                            ui.label(
                                RichText::new("This computer's graphics driver can't run the 3D preview. Everything else still works: you can set up the label and export .3MF / .STL files.")
                                    .size(12.0)
                                    .color(Color32::from_rgb(0xfe, 0xf3, 0xc7)),
                            );
                            if let Some(reason) = reason {
                                ui.add_space(8.0);
                                // selectable, so it can be copied into a bug report
                                ui.add(
                                    egui::Label::new(RichText::new(reason).monospace().size(11.0).color(AMBER))
                                        .selectable(true)
                                        .wrap(),
                                );
                            }
                        });
                    });
            });
        }

        // Top HUD: camera presets + projection, build status
        let top = egui::Rect::from_min_max(rect.min + Vec2::new(14.0, 14.0), egui::pos2(rect.max.x - 14.0, rect.min.y + 50.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(top), |ui| {
            ui.horizontal(|ui| {
                pill(ui, |ui| {
                    let stats = self.model.as_ref().map(|m| m.stats.clone()).unwrap_or_default();
                    for (label, preset) in [("3D", Preset::ThreeD), ("Top", Preset::Top), ("Front", Preset::Front), ("Bottom", Preset::Bottom)] {
                        if ui.add(egui::Button::new(RichText::new(label).size(11.5)).frame(false)).clicked() {
                            self.camera.preset(preset, stats.plate_width as f32, stats.plate_height as f32, stats.total_thickness as f32, self.viewport_aspect);
                        }
                    }
                    ui.separator();
                    for (label, proj, tip) in [("Persp", Projection::Persp, "Perspective projection"), ("Iso", Projection::Iso, "Isometric (orthographic) projection")] {
                        let active = self.camera.projection == proj;
                        let b = egui::Button::new(RichText::new(label).size(11.5).color(if active { EMERALD_LIGHT } else { MUTED }))
                            .fill(if active { EMERALD.gamma_multiply(0.2) } else { Color32::TRANSPARENT })
                            .corner_radius(CornerRadius::same(6));
                        if ui.add(b).on_hover_text(tip).clicked() {
                            self.camera.set_projection(proj);
                        }
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    pill(ui, |ui| {
                        let (dot, text) = match &self.status {
                            BuildStatus::Building => (AMBER_LIGHT, "Building CSG...".to_string()),
                            BuildStatus::Error(_) => (ROSE, "Geometry Error".to_string()),
                            BuildStatus::Ready => match &self.model {
                                Some(m) if m.watertight() => (EMERALD_LIGHT, "Watertight Manifold".to_string()),
                                Some(m) => (AMBER_LIGHT, format!("Open edges: {} edges", m.open_edges())),
                                None => (MUTED, String::new()),
                            },
                        };
                        let tris = self.model.as_ref().map_or(0, |m| m.tri_count());
                        ui.label(RichText::new(format!("{} tris", thousands(tris))).monospace().size(11.0).color(MUTED));
                        ui.label(RichText::new("|").monospace().size(11.0).color(DIM));
                        let r = ui.label(RichText::new(text).monospace().size(11.0).color(Color32::from_rgb(0xcb, 0xd5, 0xe1)));
                        if let BuildStatus::Error(e) = &self.status {
                            r.on_hover_text(e);
                        }
                        ui.label(RichText::new("●").size(10.0).color(dot));
                    });
                });
            });
        });

        // Bottom HUD: mouse hints + magnet legend
        let bottom = egui::Rect::from_min_max(egui::pos2(rect.min.x + 14.0, rect.max.y - 44.0), rect.max - Vec2::new(14.0, 14.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(bottom), |ui| {
            ui.horizontal(|ui| {
                pill(ui, |ui| {
                    for (k, v) in [("LMB:", "Orbit"), ("RMB:", "Pan"), ("Scroll:", "Zoom")] {
                        ui.label(RichText::new(k).strong().size(11.0));
                        ui.label(RichText::new(v).size(11.0).color(MUTED));
                    }
                    ui.label(RichText::new("• 1 Grid Square = 10 mm").size(11.0).color(DIM));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Max), |ui| {
                    let stats = self.model.as_ref().map(|m| m.stats.clone()).unwrap_or_default();
                    let legend = guide::magnet_legend(&self.p, &stats);
                    let on = self.p.enable_magnets;
                    pill(ui, |ui| {
                        ui.label(RichText::new("●").size(11.0).color(if on { AMBER_LIGHT } else { AMBER_LIGHT.gamma_multiply(0.4) }));
                        ui.label(RichText::new(legend).monospace().size(11.0).color(if on { Color32::from_rgb(0xcb, 0xd5, 0xe1) } else { DIM }));
                    });
                });
            });
        });

        // Toast
        if let Some((msg, t)) = &self.toast {
            let age = t.elapsed().as_secs_f32();
            if age < 3.4 {
                let alpha = (1.0 - ((age - 3.2) / 0.2).clamp(0.0, 1.0)).min((age / 0.2).min(1.0));
                let pos = egui::pos2(rect.max.x - 20.0, rect.max.y - 64.0);
                egui::Area::new(ui.make_persistent_id("toast"))
                    .order(egui::Order::Foreground)
                    .fixed_pos(pos)
                    .pivot(egui::Align2::RIGHT_BOTTOM)
                    .show(ui.ctx(), |ui| {
                        ui.set_opacity(alpha);
                        egui::Frame::new()
                            .fill(PANEL)
                            .stroke(Stroke::new(1.0, EMERALD.gamma_multiply(0.5)))
                            .corner_radius(CornerRadius::same(12))
                            .inner_margin(Margin::symmetric(14, 9))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("●").size(9.0).color(EMERALD_LIGHT));
                                    ui.label(RichText::new(msg).size(12.0).color(Color32::WHITE));
                                });
                            });
                    });
                ui.ctx().request_repaint_after(Duration::from_millis(30));
            } else {
                self.toast = None;
            }
        }
    }
}

impl eframe::App for MagLabelApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.receive_builds();
        if !self.framed {
            if let Some(m) = &self.model {
                let s = &m.stats;
                self.camera.preset(Preset::ThreeD, s.plate_width as f32, s.plate_height as f32, s.total_thickness as f32, self.viewport_aspect);
                self.framed = true;
            }
        }

        egui::Panel::left("sidebar")
            .exact_size(410.0)
            .resizable(false)
            .frame(egui::Frame::new().fill(PANEL).stroke(Stroke::new(1.0, BORDER)))
            .show(ui, |ui| self.sidebar(ui));
        egui::CentralPanel::default().frame(egui::Frame::new().fill(VIEWPORT_BG)).show(ui, |ui| self.viewport(ui, frame));

        // Optional MAGLABEL_PARAMS=<json> to set up the label for a screenshot
        if self.screenshot.as_ref().is_some_and(|s| s.1 == 0) {
            if let Some(json) = std::env::var("MAGLABEL_PARAMS").ok().and_then(|t| serde_json::from_str(&t).ok()) {
                if let Ok(p) = Params::from_overrides(&json) {
                    self.p = p;
                }
            }
            if let Ok(v) = std::env::var("MAGLABEL_VIEW") {
                for flag in v.split(',') {
                    match flag {
                        "xray" => self.xray = true,
                        "wire" => self.wireframe = true,
                        "slice" => self.slice_pct = 60.0,
                        "iso" => self.camera.set_projection(Projection::Iso),
                        _ => {}
                    }
                }
            }
        }
        if let Some((orbit, n, frames, start)) = &mut self.bench {
            if self.model.is_some() && matches!(self.status, BuildStatus::Ready) && self.dirty_since.is_none() {
                if *frames == 10 {
                    *start = Instant::now();
                }
                *frames += 1;
                if *orbit {
                    self.camera.orbit(3.0, 0.0, 900.0);
                }
                if *frames == 10 + *n {
                    let ms = start.elapsed().as_secs_f64() * 1000.0 / *n as f64;
                    eprintln!("bench {}: {ms:.1} ms/frame ({:.0} fps), viewport {:?} px", if *orbit { "orbit" } else { "idle" }, 1000.0 / ms, self.preview_px);
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            ui.ctx().request_repaint();
        }
        if let Some((path, frames)) = &mut self.screenshot {
            if self.model.is_some() && matches!(self.status, BuildStatus::Ready) && self.dirty_since.is_none() {
                *frames += 1;
                if *frames == 2 && std::env::var("MAGLABEL_VIEW").is_ok_and(|v| v.contains("close")) {
                    // after the first fit: zoomed in, low and turned, like orbiting close to the label
                    self.camera.zoom_by(900.0);
                    self.camera.orbit(-120.0, -40.0, 900.0);
                }
                if *frames == 30 {
                    let (path, ctx) = (path.clone(), ui.ctx().clone());
                    let cb = egui::ScreenshotCallback::new(move |img| {
                        if let Err(e) = write_bmp(&path, &img) {
                            eprintln!("screenshot: {e}");
                        }
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        ctx.request_repaint();
                    });
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Screenshot(cb));
                }
            } else {
                *frames = (*frames).max(1);
            }
            ui.ctx().request_repaint();
        }

        self.schedule_rebuild();
        if self.dirty_since.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(40));
        }
        let _ = BG;
    }
}
