//! 3D viewer: uploads IFC geometry to the GPU, renders it into a texture shown by egui, and
//! picks elements by rendering element ids.

use eframe::egui;
use eframe::egui_wgpu::{self, wgpu};
use glam::{Mat4, Vec3, Vec4};
use ifc_core::geometry::Geometry;
use std::sync::Arc;
use wgpu::util::DeviceExt;

const MSAA: u32 = 4;
const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const MAX_CHUNK_VERTICES: usize = 4 << 20;
const MAX_CHUNK_INSTANCES: usize = 1 << 20;

pub const HIDDEN: u32 = 1 << 24;
pub const SELECTED: u32 = 1 << 25;

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct Vertex {
    p: [f32; 3],
    id: u32,
}

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct InstanceRaw {
    rows: [[f32; 4]; 3],
    id: u32,
    _pad: [u32; 3],
}

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct Globals {
    view_proj: [[f32; 4]; 4],
    eye: [f32; 4],
    sel: [f32; 4],
}

const SHADER: &str = r#"
struct Globals { view_proj: mat4x4<f32>, eye: vec4<f32>, sel: vec4<f32> };
@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(1) var<storage, read> state: array<u32>;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) @interpolate(flat) id: u32,
};

fn finish(w: vec3<f32>, id: u32) -> VOut {
    var o: VOut;
    o.world = w;
    o.id = id;
    if ((state[id] & 0x1000000u) != 0u) {
        o.pos = vec4<f32>(2.0, 2.0, 2.0, 1.0);
    } else {
        o.pos = g.view_proj * vec4<f32>(w, 1.0);
    }
    return o;
}

@vertex fn vs_inline(@location(0) p: vec3<f32>, @location(1) id: u32) -> VOut {
    return finish(p, id);
}

@vertex fn vs_inst(@location(0) p: vec3<f32>, @location(1) r0: vec4<f32>, @location(2) r1: vec4<f32>,
                   @location(3) r2: vec4<f32>, @location(4) id: u32) -> VOut {
    let q = vec4<f32>(p, 1.0);
    return finish(vec3<f32>(dot(r0, q), dot(r1, q), dot(r2, q)), id);
}

@fragment fn fs_color(i: VOut) -> @location(0) vec4<f32> {
    let n = normalize(cross(dpdx(i.world), dpdy(i.world)));
    let v = normalize(g.eye.xyz - i.world);
    let s = state[i.id];
    var c = vec3<f32>(f32(s & 255u), f32((s >> 8u) & 255u), f32((s >> 16u) & 255u)) / 255.0;
    let nf = select(-n, n, dot(n, v) >= 0.0);
    let sun = normalize(vec3<f32>(0.35, 0.2, 0.9));
    let light = 0.38 + 0.42 * abs(dot(n, v)) + 0.22 * max(dot(nf, sun), 0.0);
    c = c * light;
    if ((s & 0x2000000u) != 0u) {
        c = mix(c, g.sel.rgb, 0.7);
    }
    return vec4<f32>(c, 1.0);
}

@fragment fn fs_id(i: VOut) -> @location(0) u32 {
    return i.id + 1u;
}
"#;

/// Geometry on the GPU. Built on a background thread.
pub struct GpuScene {
    inline: Vec<(wgpu::Buffer, wgpu::Buffer, u32)>,
    shared_vb: Option<wgpu::Buffer>,
    shared_ib: Option<wgpu::Buffer>,
    /// (first index, index count, base vertex) per shared mesh.
    shared: Vec<(u32, u32, i32)>,
    instance_bufs: Vec<wgpu::Buffer>,
    /// (instance buffer, shared mesh, first instance, count)
    instance_draws: Vec<(u32, u32, u32, u32)>,
    pub product_bounds: Vec<[f32; 6]>,
    pub bounds: [f32; 6],
    pub triangles: usize,
    pub products_with_geometry: usize,
    pub unsupported: Vec<(String, usize)>,
    pub seconds: f32,
}

impl GpuScene {
    pub fn upload(device: &wgpu::Device, g: Geometry) -> GpuScene {
        let mk = |label: &str, data: &[u8], usage: wgpu::BufferUsages| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: data,
                usage,
            })
        };
        // Product meshes, packed into chunks.
        let mut inline = Vec::new();
        let mut verts: Vec<Vertex> = Vec::new();
        let mut idx: Vec<u32> = Vec::new();
        let flush = |verts: &mut Vec<Vertex>,
                     idx: &mut Vec<u32>,
                     out: &mut Vec<(wgpu::Buffer, wgpu::Buffer, u32)>| {
            if !idx.is_empty() {
                out.push((
                    mk(
                        "inline vb",
                        bytemuck::cast_slice(verts),
                        wgpu::BufferUsages::VERTEX,
                    ),
                    mk(
                        "inline ib",
                        bytemuck::cast_slice(idx),
                        wgpu::BufferUsages::INDEX,
                    ),
                    idx.len() as u32,
                ));
            }
            verts.clear();
            idx.clear();
        };
        for (pi, mesh) in &g.inline {
            if verts.len() + mesh.positions.len() > MAX_CHUNK_VERTICES {
                flush(&mut verts, &mut idx, &mut inline);
            }
            let base = verts.len() as u32;
            verts.extend(mesh.positions.iter().map(|p| Vertex { p: *p, id: *pi }));
            idx.extend(mesh.indices.iter().map(|i| base + i));
        }
        flush(&mut verts, &mut idx, &mut inline);

        // Shared meshes in one buffer pair.
        let mut sv: Vec<[f32; 3]> = Vec::new();
        let mut si: Vec<u32> = Vec::new();
        let mut shared = Vec::with_capacity(g.shared.len());
        for m in &g.shared {
            shared.push((si.len() as u32, m.indices.len() as u32, sv.len() as i32));
            sv.extend_from_slice(&m.positions);
            si.extend_from_slice(&m.indices);
        }
        let (shared_vb, shared_ib) = if si.is_empty() {
            (None, None)
        } else {
            (
                Some(mk(
                    "shared vb",
                    bytemuck::cast_slice(&sv),
                    wgpu::BufferUsages::VERTEX,
                )),
                Some(mk(
                    "shared ib",
                    bytemuck::cast_slice(&si),
                    wgpu::BufferUsages::INDEX,
                )),
            )
        };

        // Instances (sorted by shared mesh), in chunks.
        let mut instance_bufs = Vec::new();
        let mut instance_draws = Vec::new();
        for chunk in g.instances.chunks(MAX_CHUNK_INSTANCES) {
            let raw: Vec<InstanceRaw> = chunk
                .iter()
                .map(|i| InstanceRaw {
                    rows: i.rows,
                    id: i.product,
                    _pad: [0; 3],
                })
                .collect();
            let b = instance_bufs.len() as u32;
            instance_bufs.push(mk(
                "instances",
                bytemuck::cast_slice(&raw),
                wgpu::BufferUsages::VERTEX,
            ));
            let mut start = 0usize;
            while start < chunk.len() {
                let s = chunk[start].shared;
                let mut end = start;
                while end < chunk.len() && chunk[end].shared == s {
                    end += 1;
                }
                if shared.get(s as usize).is_some_and(|m| m.1 > 0) {
                    instance_draws.push((b, s, start as u32, (end - start) as u32));
                }
                start = end;
            }
        }
        GpuScene {
            inline,
            shared_vb,
            shared_ib,
            shared,
            instance_bufs,
            instance_draws,
            product_bounds: g.product_bounds,
            bounds: g.bounds,
            triangles: g.triangles,
            products_with_geometry: g.products_with_geometry,
            unsupported: g.unsupported,
            seconds: g.seconds,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Camera {
    pub target: Vec3,
    pub dist: f32,
    pub yaw: f32,
    pub pitch: f32,
    pub fov: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Camera {
            target: Vec3::ZERO,
            dist: 10.0,
            yaw: -2.2,
            pitch: 0.55,
            fov: 45f32.to_radians(),
        }
    }
}

impl Camera {
    fn eye(&self) -> Vec3 {
        let (cp, sp) = (self.pitch.cos(), self.pitch.sin());
        self.target + self.dist * Vec3::new(cp * self.yaw.cos(), cp * self.yaw.sin(), sp)
    }

    fn view_proj(&self, aspect: f32) -> Mat4 {
        // Right-handed, infinite far plane, reversed depth (near = 1, far = 0).
        let f = 1.0 / (self.fov * 0.5).tan();
        let near = (self.dist * 0.002).max(1e-4);
        let proj = Mat4::from_cols(
            Vec4::new(f / aspect.max(1e-3), 0.0, 0.0, 0.0),
            Vec4::new(0.0, f, 0.0, 0.0),
            Vec4::new(0.0, 0.0, 0.0, -1.0),
            Vec4::new(0.0, 0.0, near, 0.0),
        );
        proj * look_at(self.eye(), self.target, Vec3::Z)
    }

    pub fn fit(&mut self, b: [f32; 6]) {
        if !b[0].is_finite() {
            return;
        }
        let lo = Vec3::new(b[0], b[1], b[2]);
        let hi = Vec3::new(b[3], b[4], b[5]);
        self.target = (lo + hi) * 0.5;
        let r = ((hi - lo).length() * 0.5).max(1e-3);
        self.dist = r / (self.fov * 0.5).sin() * 1.05;
    }

    fn basis(&self) -> (Vec3, Vec3) {
        let fwd = (self.target - self.eye()).normalize();
        let right = fwd.cross(Vec3::Z).normalize_or(Vec3::X);
        (right, right.cross(fwd))
    }
}

struct Targets {
    size: [u32; 2],
    msaa: wgpu::TextureView,
    resolve: wgpu::Texture,
    resolve_view: wgpu::TextureView,
    depth: wgpu::TextureView,
    tex_id: egui::TextureId,
}

/// What the user did in the 3D view this frame.
pub enum ViewEvent {
    Picked {
        product: Option<u32>,
        add: bool,
    },
    /// A box drawn in box-select mode. `rect` is in normalised device coordinates
    /// (x0, y0, x1, y1 with x0 < x1, y0 < y1). `window`: dragged left to right, select only what
    /// is fully inside; otherwise also what the box touches (`touched`: visible ids under it).
    Boxed {
        rect: [f32; 4],
        window: bool,
        touched: Vec<u32>,
        add: bool,
        remove: bool,
    },
}

pub struct Viewer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: Arc<egui::mutex::RwLock<egui_wgpu::Renderer>>,
    color_inline: wgpu::RenderPipeline,
    color_inst: wgpu::RenderPipeline,
    id_inline: wgpu::RenderPipeline,
    id_inst: wgpu::RenderPipeline,
    bgl: wgpu::BindGroupLayout,
    globals: wgpu::Buffer,
    state_buf: Option<wgpu::Buffer>,
    bind_group: Option<wgpu::BindGroup>,
    targets: Option<Targets>,
    pub scene: Option<GpuScene>,
    pub camera: Camera,
    dirty: bool,
    /// Left drag draws a selection box instead of orbiting.
    pub box_mode: bool,
    light_background: bool,
    drag_from: Option<egui::Pos2>,
    /// Ctrl / Alt held when the box drag started.
    drag_mods: (bool, bool),
}

impl Viewer {
    pub fn new(rs: &egui_wgpu::RenderState) -> Viewer {
        let device = rs.device.clone();
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ifc shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ifc bgl"),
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
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ifc layout"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let inline_layout = wgpu::VertexBufferLayout {
            array_stride: 16,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Uint32],
        };
        let shared_layout = wgpu::VertexBufferLayout {
            array_stride: 12,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3],
        };
        let inst_layout = wgpu::VertexBufferLayout {
            array_stride: 64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![1 => Float32x4, 2 => Float32x4, 3 => Float32x4, 4 => Uint32],
        };
        let make = |vs: &str,
                    buffers: &[Option<wgpu::VertexBufferLayout>],
                    fs: &str,
                    format: wgpu::TextureFormat,
                    samples: u32| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fs),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers,
                },
                primitive: wgpu::PrimitiveState {
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Greater),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState {
                    count: samples,
                    ..Default::default()
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let color_inline = make(
            "vs_inline",
            &[Some(inline_layout.clone())],
            "fs_color",
            COLOR_FORMAT,
            MSAA,
        );
        let color_inst = make(
            "vs_inst",
            &[Some(shared_layout.clone()), Some(inst_layout.clone())],
            "fs_color",
            COLOR_FORMAT,
            MSAA,
        );
        let id_inline = make(
            "vs_inline",
            &[Some(inline_layout)],
            "fs_id",
            wgpu::TextureFormat::R32Uint,
            1,
        );
        let id_inst = make(
            "vs_inst",
            &[Some(shared_layout), Some(inst_layout)],
            "fs_id",
            wgpu::TextureFormat::R32Uint,
            1,
        );
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Viewer {
            device,
            queue: rs.queue.clone(),
            renderer: rs.renderer.clone(),
            color_inline,
            color_inst,
            id_inline,
            id_inst,
            bgl,
            globals,
            state_buf: None,
            bind_group: None,
            targets: None,
            scene: None,
            camera: Camera::default(),
            dirty: true,
            box_mode: false,
            light_background: false,
            drag_from: None,
            drag_mods: (false, false),
        }
    }

    pub fn device(&self) -> wgpu::Device {
        self.device.clone()
    }

    pub fn set_scene(&mut self, scene: GpuScene) {
        self.camera.fit(scene.bounds);
        self.scene = Some(scene);
        self.dirty = true;
    }

    /// White background instead of dark grey.
    pub fn set_light_background(&mut self, on: bool) {
        self.light_background = on;
        self.dirty = true;
    }

    pub fn light_background(&self) -> bool {
        self.light_background
    }

    pub fn clear(&mut self) {
        self.scene = None;
        self.state_buf = None;
        self.bind_group = None;
        self.dirty = true;
    }

    /// Per-product colour and flags (see [`HIDDEN`], [`SELECTED`]).
    pub fn set_state(&mut self, state: &[u32]) {
        let bytes: &[u8] = bytemuck::cast_slice(state);
        let fits = self
            .state_buf
            .as_ref()
            .is_some_and(|b| b.size() == bytes.len().max(4) as u64);
        if !fits {
            let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("state"),
                size: bytes.len().max(4) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.bind_group = Some(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("ifc bg"),
                layout: &self.bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.globals.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: buf.as_entire_binding(),
                    },
                ],
            }));
            self.state_buf = Some(buf);
        }
        if !bytes.is_empty() {
            self.queue
                .write_buffer(self.state_buf.as_ref().unwrap(), 0, bytes);
        }
        self.dirty = true;
    }

    pub fn fit(&mut self, b: [f32; 6]) {
        self.camera.fit(b);
        self.dirty = true;
    }

    fn ensure_targets(&mut self, size: [u32; 2]) {
        if self.targets.as_ref().is_some_and(|t| t.size == size) {
            return;
        }
        let tex = |label: &str, format, samples, usage| {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: samples,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let msaa = tex(
            "msaa",
            COLOR_FORMAT,
            MSAA,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        )
        .create_view(&Default::default());
        let resolve = tex(
            "resolve",
            COLOR_FORMAT,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let resolve_view = resolve.create_view(&Default::default());
        let depth = tex(
            "depth",
            DEPTH_FORMAT,
            MSAA,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        )
        .create_view(&Default::default());
        let mut r = self.renderer.write();
        let tex_id = match &self.targets {
            Some(t) => {
                r.update_egui_texture_from_wgpu_texture(
                    &self.device,
                    &resolve_view,
                    wgpu::FilterMode::Linear,
                    t.tex_id,
                );
                t.tex_id
            }
            None => {
                r.register_native_texture(&self.device, &resolve_view, wgpu::FilterMode::Linear)
            }
        };
        drop(r);
        self.targets = Some(Targets {
            size,
            msaa,
            resolve,
            resolve_view,
            depth,
            tex_id,
        });
        self.dirty = true;
    }

    fn write_globals(&self, aspect: f32) {
        let g = Globals {
            view_proj: self.camera.view_proj(aspect).to_cols_array_2d(),
            eye: self.camera.eye().extend(1.0).to_array(),
            sel: [0.15, 0.55, 1.0, 1.0],
        };
        self.queue
            .write_buffer(&self.globals, 0, bytemuck::bytes_of(&g));
    }

    fn draw<'p>(
        &'p self,
        pass: &mut wgpu::RenderPass<'p>,
        inline: &'p wgpu::RenderPipeline,
        inst: &'p wgpu::RenderPipeline,
    ) {
        let (Some(scene), Some(bg)) = (&self.scene, &self.bind_group) else {
            return;
        };
        pass.set_bind_group(0, bg, &[]);
        pass.set_pipeline(inline);
        for (vb, ib, n) in &scene.inline {
            pass.set_vertex_buffer(0, vb.slice(..));
            pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..*n, 0, 0..1);
        }
        if let (Some(svb), Some(sib)) = (&scene.shared_vb, &scene.shared_ib) {
            pass.set_pipeline(inst);
            pass.set_vertex_buffer(0, svb.slice(..));
            pass.set_index_buffer(sib.slice(..), wgpu::IndexFormat::Uint32);
            let mut bound = u32::MAX;
            for &(b, s, first, count) in &scene.instance_draws {
                if b != bound {
                    pass.set_vertex_buffer(1, scene.instance_bufs[b as usize].slice(..));
                    bound = b;
                }
                let (fi, ic, bv) = scene.shared[s as usize];
                pass.draw_indexed(fi..fi + ic, bv, first..first + count);
            }
        }
    }

    fn render(&mut self) {
        let Some(t) = &self.targets else { return };
        self.write_globals(t.size[0] as f32 / t.size[1] as f32);
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ifc color"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &t.msaa,
                    depth_slice: None,
                    resolve_target: Some(&t.resolve_view),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(if self.light_background {
                            wgpu::Color::WHITE
                        } else {
                            wgpu::Color {
                                r: 0.17,
                                g: 0.18,
                                b: 0.20,
                                a: 1.0,
                            }
                        }),
                        store: wgpu::StoreOp::Discard,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &t.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            self.draw(&mut pass, &self.color_inline, &self.color_inst);
        }
        self.queue.submit([enc.finish()]);
        let _ = &t.resolve;
    }

    /// Renders element ids and returns the product under pixel (x, y).
    fn pick(&self, x: u32, y: u32) -> Option<u32> {
        self.pick_region(x, y, x + 1, y + 1)?.into_iter().next()
    }

    /// The current view-projection matrix (None before the first frame).
    pub fn view_proj(&self) -> Option<Mat4> {
        let t = self.targets.as_ref()?;
        Some(self.camera.view_proj(t.size[0] as f32 / t.size[1] as f32))
    }

    /// Renders element ids and returns the distinct products visible in pixels
    /// x0..x1, y0..y1.
    fn pick_region(&self, x0: u32, y0: u32, x1: u32, y1: u32) -> Option<Vec<u32>> {
        let t = self.targets.as_ref()?;
        let (w, h) = (t.size[0], t.size[1]);
        let (x0, y0) = (x0.min(w), y0.min(h));
        let (x1, y1) = (x1.min(w), y1.min(h));
        if x1 <= x0 || y1 <= y0 {
            return Some(Vec::new());
        }
        let (rw, rh) = (x1 - x0, y1 - y0);
        let row = (rw * 4).div_ceil(256) * 256;
        self.write_globals(w as f32 / h as f32);
        let mk = |format, usage| {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("pick"),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let ids = mk(
            wgpu::TextureFormat::R32Uint,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        );
        let depth = mk(DEPTH_FORMAT, wgpu::TextureUsages::RENDER_ATTACHMENT);
        let (ids_view, depth_view) = (
            ids.create_view(&Default::default()),
            depth.create_view(&Default::default()),
        );
        let out = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pick out"),
            size: (row * rh) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ifc pick"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &ids_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            self.draw(&mut pass, &self.id_inline, &self.id_inst);
        }
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &ids,
                mip_level: 0,
                origin: wgpu::Origin3d { x: x0, y: y0, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &out,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(rh),
                },
            },
            wgpu::Extent3d {
                width: rw,
                height: rh,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit([enc.finish()]);
        out.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        self.device.poll(wgpu::PollType::wait_indefinitely()).ok()?;
        let ids = {
            let data = out.slice(..).get_mapped_range().ok()?;
            let mut seen = std::collections::HashSet::new();
            for r in 0..rh as usize {
                let line = &data[r * row as usize..r * row as usize + rw as usize * 4];
                for px in line.chunks_exact(4) {
                    let v = u32::from_le_bytes([px[0], px[1], px[2], px[3]]);
                    if v != 0 {
                        seen.insert(v - 1);
                    }
                }
            }
            seen.into_iter().collect::<Vec<u32>>()
        };
        out.unmap();
        Some(ids)
    }

    /// Draws the 3D view into `ui` and handles camera input. Returns a pick event on click.
    pub fn ui(&mut self, ui: &mut egui::Ui) -> Option<ViewEvent> {
        let rect = ui.available_rect_before_wrap();
        let ppp = ui.ctx().pixels_per_point();
        let size = [
            ((rect.width() * ppp) as u32).max(1),
            ((rect.height() * ppp) as u32).max(1),
        ];
        self.ensure_targets(size);
        let resp = ui.allocate_rect(rect, egui::Sense::click_and_drag());

        // Camera input.
        let delta = resp.drag_delta();
        let mut event = None;
        let mut preview = None;
        let boxing = self.box_mode
            && (resp.dragged_by(egui::PointerButton::Primary)
                || resp.drag_stopped_by(egui::PointerButton::Primary))
            && !ui.input(|i| i.modifiers.shift);
        if boxing {
            if resp.drag_started_by(egui::PointerButton::Primary) || self.drag_from.is_none() {
                // Where the button went down, not where the drag was first noticed.
                self.drag_from = ui
                    .input(|i| i.pointer.press_origin())
                    .or_else(|| resp.interact_pointer_pos());
                self.drag_mods = ui.input(|i| (i.modifiers.command, i.modifiers.alt));
            }
            let now = ui.input(|i| i.pointer.interact_pos());
            if let (Some(a), Some(b)) = (self.drag_from, now) {
                let r = egui::Rect::from_two_pos(a, b);
                let window = b.x >= a.x;
                // Window (left to right): solid blue. Crossing (right to left): green.
                let (fill, stroke) = if window {
                    (
                        egui::Color32::from_rgba_unmultiplied(60, 140, 255, 40),
                        egui::Color32::from_rgb(60, 140, 255),
                    )
                } else {
                    (
                        egui::Color32::from_rgba_unmultiplied(60, 200, 100, 40),
                        egui::Color32::from_rgb(60, 200, 100),
                    )
                };
                if resp.drag_stopped_by(egui::PointerButton::Primary) {
                    self.drag_from = None;
                    let (now_add, now_remove) =
                        ui.input(|i| (i.modifiers.command, i.modifiers.alt));
                    let (mods_add, mods_remove) =
                        (now_add || self.drag_mods.0, now_remove || self.drag_mods.1);
                    let px = |p: egui::Pos2| {
                        (
                            ((p.x - rect.min.x) * ppp).max(0.0) as u32,
                            ((p.y - rect.min.y) * ppp).max(0.0) as u32,
                        )
                    };
                    let (x0, y0) = px(r.min);
                    let (x1, y1) = px(r.max);
                    let touched = if window {
                        Vec::new()
                    } else {
                        self.pick_region(x0, y0, x1 + 1, y1 + 1).unwrap_or_default()
                    };
                    let nx = |x: f32| (x - rect.min.x) / rect.width() * 2.0 - 1.0;
                    let ny = |y: f32| 1.0 - (y - rect.min.y) / rect.height() * 2.0;
                    event = Some(ViewEvent::Boxed {
                        rect: [nx(r.min.x), ny(r.max.y), nx(r.max.x), ny(r.min.y)],
                        window,
                        touched,
                        add: mods_add,
                        remove: mods_remove,
                    });
                } else {
                    preview = Some((r, fill, stroke));
                }
            }
        } else if resp.dragged_by(egui::PointerButton::Primary) && !ui.input(|i| i.modifiers.shift)
        {
            self.camera.yaw -= delta.x * 0.008;
            self.camera.pitch = (self.camera.pitch + delta.y * 0.008).clamp(-1.55, 1.55);
            self.dirty = true;
        } else if resp.dragged_by(egui::PointerButton::Secondary)
            || resp.dragged_by(egui::PointerButton::Middle)
            || (resp.dragged_by(egui::PointerButton::Primary) && ui.input(|i| i.modifiers.shift))
        {
            let (right, up) = self.camera.basis();
            let scale =
                2.0 * self.camera.dist * (self.camera.fov * 0.5).tan() / rect.height().max(1.0);
            self.camera.target += (-right * delta.x + up * delta.y) * scale;
            self.dirty = true;
        }
        if resp.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll != 0.0 {
                self.camera.dist *= (-scroll * 0.0015).exp();
                self.camera.dist = self.camera.dist.max(1e-3);
                self.dirty = true;
            }
        }
        if resp.clicked() {
            if let Some(pos) = resp.interact_pointer_pos() {
                let x = ((pos.x - rect.min.x) * ppp) as u32;
                let y = ((pos.y - rect.min.y) * ppp) as u32;
                let add = ui.input(|i| i.modifiers.command);
                event = Some(ViewEvent::Picked {
                    product: self.pick(x, y),
                    add,
                });
            }
        }

        if self.dirty && self.bind_group.is_some() {
            self.render();
            self.dirty = false;
        }
        if let Some(t) = &self.targets {
            if self.scene.is_some() {
                ui.painter().image(
                    t.tex_id,
                    rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
            }
        }
        if let Some((r, fill, stroke)) = preview {
            ui.painter().rect(
                r,
                0.0,
                fill,
                egui::Stroke::new(1.5, stroke),
                egui::StrokeKind::Inside,
            );
            ui.ctx().request_repaint();
        }
        event
    }
}

fn look_at(eye: Vec3, center: Vec3, up: Vec3) -> Mat4 {
    let f = (center - eye).normalize();
    let s = f.cross(up).normalize_or(Vec3::X);
    let u = s.cross(f);
    Mat4::from_cols(
        Vec4::new(s.x, u.x, -f.x, 0.0),
        Vec4::new(s.y, u.y, -f.y, 0.0),
        Vec4::new(s.z, u.z, -f.z, 0.0),
        Vec4::new(-s.dot(eye), -u.dot(eye), f.dot(eye), 1.0),
    )
}

/// Display colour for a class (sRGB, 0xBBGGRR).
pub fn class_color(class: &str) -> u32 {
    let c = class.to_ascii_uppercase();
    let rgb: (u8, u8, u8) = match c.as_str() {
        s if s.starts_with("IFCWALL") => (222, 218, 206),
        s if s.starts_with("IFCSLAB") => (178, 178, 184),
        s if s.starts_with("IFCROOF") => (170, 92, 78),
        s if s.starts_with("IFCWINDOW") => (140, 190, 230),
        s if s.starts_with("IFCDOOR") => (156, 114, 78),
        s if s.starts_with("IFCCOLUMN") => (190, 190, 205),
        s if s.starts_with("IFCBEAM") => (150, 165, 190),
        s if s.starts_with("IFCMEMBER") || s.starts_with("IFCPLATE") => (160, 175, 200),
        s if s.starts_with("IFCSTAIR") || s.starts_with("IFCRAMP") => (196, 190, 160),
        s if s.starts_with("IFCRAILING") => (120, 120, 130),
        s if s.starts_with("IFCFURNI") || s.starts_with("IFCFURNISHING") => (222, 150, 85),
        s if s.starts_with("IFCSPACE") => (110, 190, 140),
        s if s.starts_with("IFCCOVERING") => (205, 200, 175),
        s if s.starts_with("IFCSITE") || s.starts_with("IFCGEOGRAPHIC") => (130, 160, 110),
        s if s.starts_with("IFCFOOTING") || s.starts_with("IFCPILE") => (150, 150, 150),
        s if s.starts_with("IFCREINFORCING") => (160, 80, 70),
        s if s.starts_with("IFCFLOW")
            || s.starts_with("IFCPIPE")
            || s.starts_with("IFCDUCT")
            || s.starts_with("IFCCABLE")
            || s.starts_with("IFCDISTRIBUTION") =>
        {
            (80, 150, 215)
        }
        _ => {
            let mut h: u32 = 2166136261;
            for b in c.bytes() {
                h = (h ^ b as u32).wrapping_mul(16777619);
            }
            (
                110 + (h & 0x5f) as u8,
                110 + ((h >> 8) & 0x5f) as u8,
                110 + ((h >> 16) & 0x5f) as u8,
            )
        }
    };
    rgb.0 as u32 | (rgb.1 as u32) << 8 | (rgb.2 as u32) << 16
}
