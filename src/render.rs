//! The 3D preview: renders the label offscreen with wgpu (4× MSAA, shadow map) into a texture
//! that the egui viewport shows. Scene, lights and materials follow the Electron app.

use crate::camera::{look_at_rh, orthographic_rh, Camera, Projection};
use crate::mesh::Mesh;
use bytemuck::{Pod, Zeroable};
use eframe::egui;
use eframe::egui_wgpu::{self, wgpu};
use glam::Vec3;

// A plain (not sRGB) target: the shader writes sRGB-encoded colour itself, as three.js does,
// so blending happens in sRGB space like the Electron app's, egui can show the texture as it
// is, and no sRGB texture views are needed (OpenGL / WebGL-class drivers lack them).
const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const SHADOW_SIZE: u32 = 2048;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vertex {
    pos: [f32; 3],
    normal: [f32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Globals {
    view_proj: [[f32; 4]; 4],
    light_vp: [[f32; 4]; 4],
    cam_pos: [f32; 4],
    params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, PartialEq)]
struct ObjectUniform {
    color: [f32; 4],
    mat: [f32; 4],
    emissive: [f32; 4],
}

/// sRGB byte colour -> linear float.
pub fn linear(rgb: [u8; 3]) -> [f32; 3] {
    let f = |c: u8| {
        let c = c as f32 / 255.0;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    [f(rgb[0]), f(rgb[1]), f(rgb[2])]
}

struct GpuObject {
    vbuf: wgpu::Buffer,
    count: u32,
    ubuf: wgpu::Buffer,
    bind: wgpu::BindGroup,
    uniform: ObjectUniform,
}

/// What the scene shows besides the meshes.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneStyle {
    pub base_color: [u8; 3],
    pub text_color: [u8; 3],
    pub face_color: [u8; 3],
    pub xray: bool,
    pub wireframe: bool,
    /// Fragments above this Z are clipped (None = no slice).
    pub slice_z: Option<f32>,
    pub show_ghosts: bool,
}

pub struct SceneMeshes<'a> {
    pub base: &'a Mesh,
    pub text: Option<&'a Mesh>,
    pub face: Option<&'a Mesh>,
    pub ghosts: &'a Mesh,
}

struct Targets {
    size: [u32; 2],
    color: wgpu::Texture,
    color_view: wgpu::TextureView,
    msaa_view: Option<wgpu::TextureView>,
    depth_view: wgpu::TextureView,
}

pub struct Renderer {
    samples: u32,
    globals_buf: wgpu::Buffer,
    globals_bind: wgpu::BindGroup,
    light_bind: wgpu::BindGroup,
    object_layout: wgpu::BindGroupLayout,
    shadow_view: wgpu::TextureView,
    /// [cull back, cull none] × [opaque, transparent]
    mesh_pipelines: [[wgpu::RenderPipeline; 2]; 2],
    line_pipeline: wgpu::RenderPipeline,
    shadow_pipeline: wgpu::RenderPipeline,
    bed: GpuObject,
    base: Option<GpuObject>,
    text: Option<GpuObject>,
    face: Option<GpuObject>,
    ghosts: Option<GpuObject>,
    base_wire: Option<GpuObject>,
    text_wire: Option<GpuObject>,
    face_wire: Option<GpuObject>,
    targets: Option<Targets>,
    pub texture_id: Option<egui::TextureId>,
    frames: u32,
}

/// MAGLABEL_DEBUG: comma-separated switches for diagnosing a driver that draws the preview
/// wrong. `red`: clear to red and draw nothing; `noshadow`: skip the shadow pass; `nobed`:
/// skip the print bed; `noscene`: skip the label; `selftest`: print sampled preview pixels;
/// `depthalways`: no depth test; `nocull`: no face culling; `flat`: paint everything green
/// (trivial fragment shader); `fixedpos`: place vertices without the camera uniforms.
fn debug_flags() -> &'static str {
    static FLAGS: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    FLAGS.get_or_init(|| std::env::var("MAGLABEL_DEBUG").unwrap_or_default())
}
/// The preview shader, with parts removed for the MAGLABEL_DEBUG switches `nosample` (no
/// shadow-map lookups), `implicitsample` (shadow lookups without an explicit level, before any
/// discard), `nofwidth`, `nodiscard` and `nofront` (no front_facing).
fn shader_source() -> String {
    let mut s = include_str!("shader.wgsl").replace("\r\n", "\n");
    let mut swap = |from: &str, to: &str| {
        assert!(s.contains(from), "shader debug switch: {from:?} not found");
        s = s.replace(from, to);
    };
    let lookup = "textureSampleCompareLevel(shadow_tex, shadow_samp, uv + vec2<f32>(f32(x), f32(y)) * texel * 1.5, depth)";
    if debug("nosample") {
        swap(lookup, "0.0 * depth + 1.0");
    }
    if debug("implicitsample") {
        swap(lookup, "textureSampleCompare(shadow_tex, shadow_samp, uv + vec2<f32>(f32(x), f32(y)) * texel * 1.5, depth)");
        swap("    let vis = shadow_visibility(in.light_clip);\n", "");
        swap("    let fw_bed = fwidth(in.world.xy);\n", "    let fw_bed = fwidth(in.world.xy);\n    let vis = shadow_visibility(in.light_clip);\n");
    }
    if debug("nofwidth") {
        swap("let fw_bed = fwidth(in.world.xy);", "let fw_bed = vec2<f32>(0.05);");
    }
    if debug("nodiscard") {
        swap("discard;", "return vec4<f32>(0.0);");
    }
    if debug("nofront") {
        swap("    if (!front) {\n        n = -n;\n    }\n", "");
    }
    s
}

fn debug(flag: &str) -> bool {
    debug_flags().split(',').any(|f| f.trim() == flag)
}

fn flat_vertices(m: &Mesh) -> Vec<Vertex> {
    let mut v = Vec::with_capacity(m.tris.len() * 3);
    for i in 0..m.tris.len() {
        let n = m.face_normal(i);
        let n = [n[0] as f32, n[1] as f32, n[2] as f32];
        for p in m.tri(i) {
            v.push(Vertex { pos: [p[0] as f32, p[1] as f32, p[2] as f32], normal: n });
        }
    }
    v
}

fn wire_vertices(m: &Mesh) -> Vec<Vertex> {
    let mut v = Vec::with_capacity(m.tris.len() * 6);
    for i in 0..m.tris.len() {
        let n = m.face_normal(i);
        let n = [n[0] as f32, n[1] as f32, n[2] as f32];
        let t = m.tri(i);
        for (a, b) in [(0, 1), (1, 2), (2, 0)] {
            for p in [t[a], t[b]] {
                v.push(Vertex { pos: [p[0] as f32, p[1] as f32, p[2] as f32], normal: n });
            }
        }
    }
    v
}

impl Renderer {
    pub fn new(rs: &egui_wgpu::RenderState) -> Renderer {
        let device = &rs.device;
        // 4x MSAA on GPUs. A CPU renderer (llvmpipe in WSL or on a blocklisted Linux GPU) gets
        // none, to keep orbiting smooth there. MAGLABEL_MSAA=1|4 overrides, for testing.
        let cpu = rs.adapter.get_info().device_type == wgpu::DeviceType::Cpu;
        let wanted = std::env::var("MAGLABEL_MSAA").ok().and_then(|v| v.parse::<u32>().ok()).unwrap_or(if cpu { 1 } else { 4 });
        let samples = if wanted >= 4 && rs.adapter.get_texture_format_features(COLOR_FORMAT).flags.sample_count_supported(4)
            && rs.adapter.get_texture_format_features(DEPTH_FORMAT).flags.sample_count_supported(4)
        {
            4
        } else {
            1
        };
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("maglabel shader"),
            source: wgpu::ShaderSource::Wgsl(shader_source().into()),
        });

        let globals_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("globals"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
            ],
        });
        let object_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("object"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let globals_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let shadow_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("shadow map"),
            size: wgpu::Extent3d { width: SHADOW_SIZE, height: SHADOW_SIZE, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let shadow_view = shadow_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("shadow sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let globals_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("globals"),
            layout: &globals_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: globals_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&shadow_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&shadow_sampler) },
            ],
        });

        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("main layout"),
            bind_group_layouts: &[Some(&globals_layout), Some(&object_layout)],
            immediate_size: 0,
        });
        let vertex_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3],
        };

        let make = |topology: wgpu::PrimitiveTopology, cull: Option<wgpu::Face>, transparent: bool, label: &str| {
            let cull = if debug("nocull") { None } else { cull };
            let depth_compare = if debug("depthalways") { wgpu::CompareFunction::Always } else { wgpu::CompareFunction::LessEqual };
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(if debug("fixedpos") { "vs_fixed" } else { "vs_main" }),
                    compilation_options: Default::default(),
                    buffers: &[Some(vertex_layout.clone())],
                },
                primitive: wgpu::PrimitiveState {
                    topology,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: cull,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(!transparent),
                    depth_compare: Some(depth_compare),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState { count: samples, ..Default::default() },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(if debug("flat") { "fs_flat" } else { "fs_main" }),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: COLOR_FORMAT,
                        blend: Some(if transparent {
                            wgpu::BlendState::ALPHA_BLENDING
                        } else {
                            wgpu::BlendState::REPLACE
                        }),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let tri = wgpu::PrimitiveTopology::TriangleList;
        let mesh_pipelines = [
            [make(tri, Some(wgpu::Face::Back), false, "opaque"), make(tri, Some(wgpu::Face::Back), true, "transparent")],
            [make(tri, None, false, "opaque 2-sided"), make(tri, None, true, "transparent 2-sided")],
        ];
        let line_pipeline = make(wgpu::PrimitiveTopology::LineList, None, false, "lines");

        // The shadow pass renders into the shadow map, so its bind group must not include it
        let light_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("light globals"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let light_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("light globals"),
            layout: &light_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: globals_buf.as_entire_binding() }],
        });
        let shadow_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("shadow layout"),
            bind_group_layouts: &[Some(&light_layout)],
            immediate_size: 0,
        });
        let shadow_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shadow"),
            layout: Some(&shadow_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_shadow"),
                compilation_options: Default::default(),
                buffers: &[Some(vertex_layout.clone())],
            },
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: wgpu::DepthBiasState { constant: 2, slope_scale: 2.0, clamp: 0.0 },
            }),
            multisample: Default::default(),
            fragment: None,
            multiview_mask: None,
            cache: None,
        });

        // Static scene: the 240 mm print bed, which draws the 10 mm grid and catches the shadow
        let n = [0.0, 0.0, 1.0];
        let bed_verts = [
            [-120.0, -120.0], [120.0, -120.0], [120.0, 120.0],
            [-120.0, -120.0], [120.0, 120.0], [-120.0, 120.0],
        ]
        .map(|p| Vertex { pos: [p[0], p[1], -0.01], normal: n });

        Renderer {
            samples,
            bed: Self::object(
                device,
                &object_layout,
                &bed_verts,
                ObjectUniform { color: [0.0, 0.0, 0.0, 0.35], mat: [1.0, 0.0, 1.0, 0.0], emissive: [0.0; 4] },
            ),
            globals_buf,
            globals_bind,
            light_bind,
            object_layout,
            shadow_view,
            mesh_pipelines,
            line_pipeline,
            shadow_pipeline,
            base: None,
            text: None,
            face: None,
            ghosts: None,
            base_wire: None,
            text_wire: None,
            face_wire: None,
            targets: None,
            texture_id: None,
            frames: 0,
        }
    }

    fn object(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, verts: &[Vertex], u: ObjectUniform) -> GpuObject {
        use wgpu::util::DeviceExt;
        let contents: &[u8] = if verts.is_empty() { &[0u8; 24] } else { bytemuck::cast_slice(verts) };
        let vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("vertices"),
            contents,
            usage: wgpu::BufferUsages::VERTEX,
        });
        let ubuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("object"),
            contents: bytemuck::bytes_of(&u),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("object"),
            layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() }],
        });
        GpuObject { vbuf, count: verts.len() as u32, ubuf, bind, uniform: u }
    }

    /// Replaces the label meshes (after a rebuild).
    pub fn set_meshes(&mut self, device: &wgpu::Device, m: &SceneMeshes) {
        let lit = ObjectUniform { color: [1.0; 4], mat: [0.4, 0.06, 0.0, 1.0], emissive: [0.0, 0.0, 0.0, 1.0] };
        let up = |mesh: &Mesh, u: ObjectUniform| Self::object(device, &self.object_layout, &flat_vertices(mesh), u);
        let wire = |mesh: &Mesh, u: ObjectUniform| Self::object(device, &self.object_layout, &wire_vertices(mesh), u);
        self.base = Some(up(m.base, lit));
        self.base_wire = Some(wire(m.base, lit));
        self.text = m.text.map(|t| up(t, lit));
        self.text_wire = m.text.map(|t| wire(t, lit));
        self.face = m.face.map(|f| up(f, lit));
        self.face_wire = m.face.map(|f| wire(f, lit));
        let amber = linear([0xf5, 0x9e, 0x0b]);
        let emis = linear([0xb4, 0x53, 0x09]);
        self.ghosts = (!m.ghosts.is_empty()).then(|| {
            up(
                m.ghosts,
                ObjectUniform {
                    color: [amber[0], amber[1], amber[2], 0.78],
                    mat: [0.25, 0.85, 0.0, 0.0],
                    emissive: [emis[0] * 0.35, emis[1] * 0.35, emis[2] * 0.35, 0.0],
                },
            )
        });
    }

    /// Reads back a corner and the centre of the preview image and prints them (MAGLABEL_DEBUG
    /// =selftest), to tell "the driver doesn't draw into it" from "egui doesn't show it".
    fn self_test(&self, rs: &egui_wgpu::RenderState, size: [u32; 2]) {
        let (device, queue) = (&rs.device, &rs.queue);
        let Some(t) = &self.targets else { return };
        let points = [(2, 2), (size[0] / 2, size[1] / 2), (size[0] / 2, size[1] - 3)];
        let buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("self-test"),
            size: 256 * points.len() as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("self-test") });
        for (i, &(x, y)) in points.iter().enumerate() {
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo { texture: &t.color, mip_level: 0, origin: wgpu::Origin3d { x, y, z: 0 }, aspect: wgpu::TextureAspect::All },
                wgpu::TexelCopyBufferInfo {
                    buffer: &buf,
                    layout: wgpu::TexelCopyBufferLayout { offset: 256 * i as u64, bytes_per_row: Some(256), rows_per_image: Some(1) },
                },
                wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            );
        }
        queue.submit(Some(enc.finish()));
        let (tx, rx) = std::sync::mpsc::channel();
        buf.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        match rx.recv() {
            Ok(Ok(())) => {
                let Ok(data) = buf.slice(..).get_mapped_range() else {
                    eprintln!("preview self-test: could not read the mapped buffer");
                    return;
                };
                let px: Vec<String> = points
                    .iter()
                    .enumerate()
                    .map(|(i, (x, y))| {
                        let p = &data[256 * i..256 * i + 4];
                        format!("({x},{y})=rgba({},{},{},{})", p[0], p[1], p[2], p[3])
                    })
                    .collect();
                eprintln!("preview self-test [{}], {}x{}, msaa {}: {}", debug_flags(), size[0], size[1], self.samples, px.join(" "));
            }
            other => eprintln!("preview self-test: readback failed: {other:?}"),
        }
    }

    fn ensure_targets(&mut self, rs: &egui_wgpu::RenderState, size: [u32; 2]) {
        if self.targets.as_ref().is_some_and(|t| t.size == size) {
            return;
        }
        let device = &rs.device;
        let ext = wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 };
        let color = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("preview colour"),
            size: ext,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: COLOR_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let color_view = color.create_view(&Default::default());
        let msaa_view = (self.samples > 1).then(|| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("preview msaa"),
                    size: ext,
                    mip_level_count: 1,
                    sample_count: self.samples,
                    dimension: wgpu::TextureDimension::D2,
                    format: COLOR_FORMAT,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        });
        let depth_view = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("preview depth"),
                size: ext,
                mip_level_count: 1,
                sample_count: self.samples,
                dimension: wgpu::TextureDimension::D2,
                format: DEPTH_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let mut renderer = rs.renderer.write();
        match self.texture_id {
            Some(id) => renderer.update_egui_texture_from_wgpu_texture(device, &color_view, wgpu::FilterMode::Linear, id),
            None => self.texture_id = Some(renderer.register_native_texture(device, &color_view, wgpu::FilterMode::Linear)),
        }
        self.targets = Some(Targets { size, color, color_view, msaa_view, depth_view });
    }

    /// Renders the scene at `size` pixels and returns the egui texture showing it.
    pub fn render(&mut self, rs: &egui_wgpu::RenderState, size: [u32; 2], cam: &Camera, style: &SceneStyle) -> Option<egui::TextureId> {
        let size = [size[0].clamp(1, 8192), size[1].clamp(1, 8192)];
        self.ensure_targets(rs, size);
        let (device, queue) = (&rs.device, &rs.queue);
        let aspect = size[0] as f32 / size[1] as f32;

        // Key light shadow camera: orthographic ±75 mm, near 10, far 250
        let light_pos = Vec3::new(45.0, -55.0, 85.0);
        let light_view = look_at_rh(light_pos, Vec3::ZERO, Vec3::Y);
        let light_proj = orthographic_rh(-75.0, 75.0, -75.0, 75.0, 10.0, 250.0);
        let light_vp = light_proj * light_view;
        let globals = Globals {
            view_proj: cam.view_proj(aspect).to_cols_array_2d(),
            light_vp: light_vp.to_cols_array_2d(),
            cam_pos: {
                let p = if cam.projection == Projection::Persp { cam.position } else { cam.position - cam.target };
                [p.x, p.y, p.z, 1.0]
            },
            params: [style.slice_z.unwrap_or(1.0e9), if cam.projection == Projection::Persp { 1.0 } else { 0.0 }, 1.08, 0.0],
        };
        queue.write_buffer(&self.globals_buf, 0, bytemuck::bytes_of(&globals));

        // Materials
        let lin = |c: [u8; 3], a: f32| {
            let l = linear(c);
            [l[0], l[1], l[2], a]
        };
        let plate_alpha = if style.xray { 0.32 } else { 1.0 };
        let clip = if style.slice_z.is_some() { 1.0 } else { 0.0 };
        let set = |o: &mut Option<GpuObject>, u: ObjectUniform| {
            if let Some(o) = o {
                if o.uniform != u {
                    queue.write_buffer(&o.ubuf, 0, bytemuck::bytes_of(&u));
                    o.uniform = u;
                }
            }
        };
        let base_u = ObjectUniform { color: lin(style.base_color, plate_alpha), mat: [0.42, 0.06, 0.0, clip], emissive: [0.0, 0.0, 0.0, 1.0] };
        let text_u = ObjectUniform { color: lin(style.text_color, 1.0), mat: [0.35, 0.08, 0.0, clip], emissive: [0.0, 0.0, 0.0, 1.0] };
        let face_u = ObjectUniform { color: lin(style.face_color, plate_alpha), mat: [0.4, 0.06, 0.0, clip], emissive: [0.0, 0.0, 0.0, 1.0] };
        set(&mut self.base, base_u);
        set(&mut self.base_wire, base_u);
        set(&mut self.text, text_u);
        set(&mut self.text_wire, text_u);
        set(&mut self.face, face_u);
        set(&mut self.face_wire, face_u);

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("preview") });

        // Shadow pass (label parts cast shadows)
        if !debug("noshadow") {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("shadow"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.shadow_view,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.shadow_pipeline);
            pass.set_bind_group(0, &self.light_bind, &[]);
            if !style.wireframe {
                for o in [&self.base, &self.text, &self.face].into_iter().flatten() {
                    pass.set_vertex_buffer(0, o.vbuf.slice(..));
                    pass.draw(0..o.count, 0..1);
                }
            }
        }

        let targets = self.targets.as_ref().unwrap();
        let red = debug("red");
        let bg = if red { [1.0, 0.0, 0.0] } else { [0x09 as f32 / 255.0, 0x0c as f32 / 255.0, 0x11 as f32 / 255.0] };
        {
            let (view, resolve) = match &targets.msaa_view {
                Some(m) => (m, Some(&targets.color_view)),
                None => (&targets.color_view, None),
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("preview"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: resolve,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color { r: bg[0] as f64, g: bg[1] as f64, b: bg[2] as f64, a: 1.0 }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &targets.depth_view,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &self.globals_bind, &[]);
            let draw = |pass: &mut wgpu::RenderPass, o: &GpuObject| {
                if o.count == 0 {
                    return;
                }
                pass.set_bind_group(1, &o.bind, &[]);
                pass.set_vertex_buffer(0, o.vbuf.slice(..));
                pass.draw(0..o.count, 0..1);
            };

            let cull = if style.slice_z.is_some() { 1 } else { 0 };
            let (no_scene, no_bed) = (red || debug("noscene"), red || debug("nobed"));
            if no_scene {
            } else if style.wireframe {
                // lit lines in each part's colour
                pass.set_pipeline(&self.line_pipeline);
                for o in [&self.base_wire, &self.face_wire, &self.text_wire].into_iter().flatten() {
                    draw(&mut pass, o);
                }
            } else {
                pass.set_pipeline(&self.mesh_pipelines[cull][0]);
                if let Some(t) = &self.text {
                    draw(&mut pass, t);
                }
                if !style.xray {
                    for o in [&self.base, &self.face].into_iter().flatten() {
                        draw(&mut pass, o);
                    }
                }
            }
            // Transparent: bed shadow, ghost magnets, X-ray plate
            if !no_bed {
                pass.set_pipeline(&self.mesh_pipelines[1][1]);
                draw(&mut pass, &self.bed);
            }
            if style.show_ghosts && !no_scene {
                if let Some(g) = &self.ghosts {
                    pass.set_pipeline(&self.mesh_pipelines[0][1]);
                    draw(&mut pass, g);
                }
            }
            if style.xray && !style.wireframe && !no_scene {
                pass.set_pipeline(&self.mesh_pipelines[cull][1]);
                for o in [&self.base, &self.face].into_iter().flatten() {
                    draw(&mut pass, o);
                }
            }
        }
        queue.submit(Some(encoder.finish()));
        if self.text.is_some() {
            self.frames += 1; // frames with the label uploaded
        }
        if self.frames == 3 && debug("selftest") {
            self.self_test(rs, size);
        }
        let _ = &targets.color;
        self.texture_id
    }
}
