//! 3D viewer: uploads IFC geometry to the GPU, renders it into a texture shown by egui, and
//! picks elements by rendering element ids.

use crate::smooth::smooth;
use eframe::egui;
use eframe::egui_wgpu::{self, wgpu};
use glam::{Mat4, Vec3, Vec4};
use ifc_core::geometry::Geometry;
use ifc_core::section;
use rayon::prelude::*;
use std::sync::{mpsc, Arc};
use wgpu::util::DeviceExt;

const MSAA: u32 = 4;
const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const MAX_CHUNK_VERTICES: usize = 4 << 20;
const MAX_CHUNK_INSTANCES: usize = 1 << 20;

pub const HIDDEN: u32 = 1 << 24;
pub const SELECTED: u32 = 1 << 25;
/// Bits 26-31: transparency in 1/64ths, where 1 stands for "faded".
pub const FADED: u32 = 1 << 26;

/// State bits for a transparency of 0 to 255.
pub fn transparency(t: u32) -> u32 {
    if t == 0 {
        0
    } else {
        // Never so clear that the element cannot be seen.
        (t / 4).clamp(2, 56) << 26
    }
}

/// Section planes that can be on at the same time.
pub const MAX_PLANES: usize = 4;
const MAX_CUT_VERTICES: usize = 2 << 20;

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct Vertex {
    p: [f32; 3],
    id: u32,
    dir: u32,
}

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct SharedVertex {
    p: [f32; 3],
    dir: u32,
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
    /// Section planes: what is above `xyz · p = w` is cut away.
    planes: [[f32; 4]; MAX_PLANES],
}

/// A point of a cut surface or its outline.
#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct CutVertex {
    p: [f32; 3],
    id: u32,
    /// Bits 0-7: drawing order (small surfaces over large ones); bits 8-: plane.
    tag: u32,
}

const SHADER: &str = r#"
struct Globals { view_proj: mat4x4<f32>, eye: vec4<f32>, sel: vec4<f32>, planes: array<vec4<f32>, 4> };
@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(1) var<storage, read> state: array<u32>;

struct VOut {
    @invariant @builtin(position) pos: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) @interpolate(flat) id: u32,
    // Direction of a round surface; zero on flat ones.
    @location(2) normal: vec3<f32>,
};

// See `pack` in smooth.rs.
fn direction(d: u32) -> vec3<f32> {
    if (d == 0x80008000u) { return vec3<f32>(0.0); }
    let q = unpack2x16snorm(d);
    let z = 1.0 - abs(q.x) - abs(q.y);
    let t = max(-z, 0.0);
    return normalize(vec3<f32>(q.x - select(-t, t, q.x >= 0.0), q.y - select(-t, t, q.y >= 0.0), z));
}

// Directions turn along with a copy, also a mirrored or stretched one.
fn turned(n: vec3<f32>, r0: vec4<f32>, r1: vec4<f32>, r2: vec4<f32>) -> vec3<f32> {
    if (dot(n, n) < 0.5) { return n; }
    return normalize(vec3<f32>(dot(cross(r1.xyz, r2.xyz), n), dot(cross(r2.xyz, r0.xyz), n),
                               dot(cross(r0.xyz, r1.xyz), n)));
}

// The elements a pipeline draws.
const ALL = 0u;
const OPAQUE = 1u;
const CLEAR = 2u;
// For finding elements: faded ones only count where nothing else is.
const IDS = 3u;

fn finish(w: vec3<f32>, id: u32, part: u32) -> VOut {
    var o: VOut;
    o.world = w;
    o.id = id;
    let s = state[id];
    let clear = s >> 26u;
    if ((s & 0x1000000u) != 0u || (part == OPAQUE && clear != 0u) || (part == CLEAR && clear == 0u)) {
        o.pos = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        return o;
    }
    o.pos = g.view_proj * vec4<f32>(w, 1.0);
    if (part == IDS && clear == 1u) {
        o.pos.z = o.pos.z * 1e-4;
    }
    return o;
}

fn placed(p: vec3<f32>, r0: vec4<f32>, r1: vec4<f32>, r2: vec4<f32>) -> vec3<f32> {
    let q = vec4<f32>(p, 1.0);
    return vec3<f32>(dot(r0, q), dot(r1, q), dot(r2, q));
}

@vertex fn vs_inline(@location(0) p: vec3<f32>, @location(1) id: u32, @location(5) d: u32) -> VOut {
    var o = finish(p, id, OPAQUE);
    o.normal = direction(d);
    return o;
}

@vertex fn vs_inst(@location(0) p: vec3<f32>, @location(1) r0: vec4<f32>, @location(2) r1: vec4<f32>,
                   @location(3) r2: vec4<f32>, @location(4) id: u32, @location(5) d: u32) -> VOut {
    var o = finish(placed(p, r0, r1, r2), id, OPAQUE);
    o.normal = turned(direction(d), r0, r1, r2);
    return o;
}

@vertex fn vs_inline_clear(@location(0) p: vec3<f32>, @location(1) id: u32, @location(5) d: u32) -> VOut {
    var o = finish(p, id, CLEAR);
    o.normal = direction(d);
    return o;
}

@vertex fn vs_inst_clear(@location(0) p: vec3<f32>, @location(1) r0: vec4<f32>, @location(2) r1: vec4<f32>,
                   @location(3) r2: vec4<f32>, @location(4) id: u32, @location(5) d: u32) -> VOut {
    var o = finish(placed(p, r0, r1, r2), id, CLEAR);
    o.normal = turned(direction(d), r0, r1, r2);
    return o;
}

@vertex fn vs_inline_id(@location(0) p: vec3<f32>, @location(1) id: u32, @location(5) d: u32) -> VOut {
    var o = finish(p, id, IDS);
    o.normal = direction(d);
    return o;
}

@vertex fn vs_inst_id(@location(0) p: vec3<f32>, @location(1) r0: vec4<f32>, @location(2) r1: vec4<f32>,
                   @location(3) r2: vec4<f32>, @location(4) id: u32, @location(5) d: u32) -> VOut {
    var o = finish(placed(p, r0, r1, r2), id, IDS);
    o.normal = turned(direction(d), r0, r1, r2);
    return o;
}

// How much of an element's colour covers what is behind it. 1: faded; else 1/64ths of transparency.
fn cover(s: u32) -> f32 {
    let clear = s >> 26u;
    if (clear == 1u) { return 0.16; }
    return 1.0 - f32(clear) / 64.0;
}

@fragment fn fs_depth(i: VOut) -> @location(0) vec4<f32> {
    return vec4<f32>(0.0);
}

@fragment fn fs_depth_cut(i: VOut) -> @location(0) vec4<f32> {
    if (cut_away(i.world, 9u)) { discard; }
    return vec4<f32>(0.0);
}

@fragment fn fs_cap_depth(i: COut) -> @location(0) vec4<f32> {
    if (cut_away(i.world, i.plane)) { discard; }
    return vec4<f32>(0.0);
}

fn shade(i: VOut) -> vec4<f32> {
    var n = normalize(cross(dpdx(i.world), dpdy(i.world)));
    if (dot(i.normal, i.normal) > 0.1) {
        // Never facing away from the side of the triangle that is seen.
        let r = normalize(i.normal);
        n = select(-r, r, dot(r, n) >= 0.0);
    }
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
    return vec4<f32>(c, cover(s));
}

@fragment fn fs_color(i: VOut) -> @location(0) vec4<f32> {
    return shade(i);
}

@fragment fn fs_id(i: VOut) -> @location(0) u32 {
    return i.id + 1u;
}

// Is the point cut away by a section plane other than `own`?
fn cut_away(w: vec3<f32>, own: u32) -> bool {
    for (var k = 0u; k < 4u; k++) {
        if (k != own && dot(g.planes[k].xyz, w) > g.planes[k].w) {
            return true;
        }
    }
    return false;
}

@fragment fn fs_color_cut(i: VOut) -> @location(0) vec4<f32> {
    let c = shade(i);
    if (cut_away(i.world, 9u)) { discard; }
    return c;
}

@fragment fn fs_id_cut(i: VOut) -> @location(0) u32 {
    if (cut_away(i.world, 9u)) { discard; }
    return i.id + 1u;
}

// Cut surfaces and their outlines.
struct COut {
    @invariant @builtin(position) pos: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) @interpolate(flat) id: u32,
    @location(2) @interpolate(flat) plane: u32,
};

fn on_plane(p: vec3<f32>, id: u32, tag: u32, lift: f32, part: u32) -> COut {
    let v = finish(p, id, part);
    var o: COut;
    o.pos = v.pos;
    // Surfaces in the same plane overlap where bodies do: the smaller one is drawn in front.
    o.pos.z = o.pos.z * (1.0 + f32(tag & 255u) * 3e-6 + lift);
    o.world = p;
    o.id = id;
    o.plane = tag >> 8u;
    return o;
}

@vertex fn vs_cap(@location(0) p: vec3<f32>, @location(1) id: u32, @location(2) tag: u32) -> COut {
    return on_plane(p, id, tag, 0.0, OPAQUE);
}

@vertex fn vs_cap_clear(@location(0) p: vec3<f32>, @location(1) id: u32, @location(2) tag: u32) -> COut {
    return on_plane(p, id, tag, 0.0, CLEAR);
}

@vertex fn vs_cap_id(@location(0) p: vec3<f32>, @location(1) id: u32, @location(2) tag: u32) -> COut {
    return on_plane(p, id, tag, 0.0, IDS);
}

@vertex fn vs_line(@location(0) p: vec3<f32>, @location(1) id: u32, @location(2) tag: u32) -> COut {
    var o = on_plane(p, id, tag, 2e-4, ALL);
    if ((state[id] >> 26u) == 1u) {
        o.pos = vec4<f32>(2.0, 2.0, 2.0, 1.0);
    }
    return o;
}

@fragment fn fs_cap(i: COut) -> @location(0) vec4<f32> {
    if (cut_away(i.world, i.plane)) { discard; }
    let s = state[i.id];
    var c = vec3<f32>(f32(s & 255u), f32((s >> 8u) & 255u), f32((s >> 16u) & 255u)) / 255.0;
    if ((s & 0x2000000u) != 0u) {
        c = mix(c, g.sel.rgb, 0.7);
    }
    return vec4<f32>(c, cover(s));
}

@fragment fn fs_cap_id(i: COut) -> @location(0) u32 {
    if (cut_away(i.world, i.plane)) { discard; }
    return i.id + 1u;
}

@fragment fn fs_line(i: COut) -> @location(0) vec4<f32> {
    if (cut_away(i.world, i.plane)) { discard; }
    return vec4<f32>(0.05, 0.05, 0.06, 1.0);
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
    /// Kept in memory for cutting and for finding points.
    pub geometry: Arc<Geometry>,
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
        // Points within a tenth of a millimetre are the same.
        let grid = (1e-4 / g.unit.max(1e-9)) as f32;
        for some in g.inline.chunks(8192) {
            let round: Vec<_> = some.par_iter().map(|(_, m)| smooth(m, grid)).collect();
            for ((pi, _), (v, i)) in some.iter().zip(round) {
                if verts.len() + v.len() > MAX_CHUNK_VERTICES {
                    flush(&mut verts, &mut idx, &mut inline);
                }
                let base = verts.len() as u32;
                verts.extend(v.into_iter().map(|(p, dir)| Vertex { p, id: *pi, dir }));
                idx.extend(i.into_iter().map(|i| base + i));
            }
        }
        flush(&mut verts, &mut idx, &mut inline);

        // Shared meshes in one buffer pair.
        let mut sv: Vec<SharedVertex> = Vec::new();
        let mut si: Vec<u32> = Vec::new();
        let mut shared = Vec::with_capacity(g.shared.len());
        let round: Vec<_> = g.shared.par_iter().map(|m| smooth(m, grid)).collect();
        for (v, i) in round {
            shared.push((si.len() as u32, i.len() as u32, sv.len() as i32));
            sv.extend(v.into_iter().map(|(p, dir)| SharedVertex { p, dir }));
            si.extend(i);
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
            product_bounds: g.product_bounds.clone(),
            bounds: g.bounds,
            triangles: g.triangles,
            products_with_geometry: g.products_with_geometry,
            unsupported: g.unsupported.clone(),
            seconds: g.seconds,
            geometry: Arc::new(g),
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

    /// Moves the point the camera looks at to the depth of `p`. The picture stays the same, but
    /// zooming and panning now go at the pace that suits `p`.
    fn focus_on(&mut self, p: Vec3) {
        let eye = self.eye();
        let fwd = (self.target - eye).normalize();
        let depth = (p - eye).dot(fwd);
        if depth > 1e-3 {
            self.target = eye + fwd * depth;
            self.dist = depth;
        }
    }

    /// Turns the view around `p`, which stays where it is on the screen.
    fn orbit(&mut self, p: Vec3, yaw: f32, pitch: f32) {
        let axes = |c: &Camera| {
            let (right, up) = c.basis();
            [right, up, (c.target - c.eye()).normalize()]
        };
        let seen = axes(self).map(|a| a.dot(p - self.eye()));
        self.yaw += yaw;
        self.pitch = (self.pitch + pitch).clamp(-1.55, 1.55);
        let [right, up, fwd] = axes(self);
        let eye = p - right * seen[0] - up * seen[1] - fwd * seen[2];
        self.target = eye + fwd * self.dist;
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
        /// Where, in normalised device coordinates.
        at: [f32; 2],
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

/// A point on the surface of an element, in the coordinates of the geometry.
#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub point: [f64; 3],
    /// The direction the surface faces, towards the viewer.
    pub normal: [f64; 3],
}

/// A measured distance.
#[derive(Clone, Copy, Debug)]
pub struct Measure {
    pub a: Hit,
    pub b: Hit,
}

impl Measure {
    pub fn delta(&self) -> [f64; 3] {
        [0, 1, 2].map(|k| self.b.point[k] - self.a.point[k])
    }

    pub fn distance(&self) -> f64 {
        dot(self.delta(), self.delta()).sqrt()
    }

    /// The gap between the two surfaces, if they are parallel and not the same one.
    pub fn gap(&self) -> Option<f64> {
        let gap = dot(self.delta(), self.a.normal).abs();
        (dot(self.a.normal, self.b.normal).abs() > 0.99999 && gap > self.distance() * 1e-4)
            .then_some(gap)
    }
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// A length in millimetres (and metres when it is long).
pub fn length_text(metres: f64) -> String {
    let tenths = (metres.abs() * 10_000.0).round() as u64;
    let whole = (tenths / 10).to_string();
    let mut mm = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            mm.push(',');
        }
        mm.push(c);
    }
    if tenths % 10 != 0 {
        mm.push_str(&format!(".{}", tenths % 10));
    }
    let sign = if metres < 0.0 && tenths > 0 { "-" } else { "" };
    if tenths >= 100_000 {
        format!("{sign}{mm} mm ({sign}{:.2} m)", metres.abs())
    } else {
        format!("{sign}{mm} mm")
    }
}

/// A section plane: what is above `normal · p = pos` is cut away.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Plane {
    pub normal: [f64; 3],
    pub pos: f64,
}

/// Pipelines for element meshes, copies of shared meshes, and cut surfaces.
struct Pipes {
    inline: wgpu::RenderPipeline,
    inst: wgpu::RenderPipeline,
    cap: wgpu::RenderPipeline,
}

/// How a pipeline treats what is drawn already.
#[derive(Clone, Copy, PartialEq)]
enum Pass {
    Solid,
    /// Only depth.
    Depth,
    /// Blend over it, at the depth written before.
    Blend,
}

/// The cut surfaces of one plane on the GPU: (triangles, corners, lines, line ends).
struct CutBuffers {
    plane: Plane,
    parts: Vec<(wgpu::Buffer, u32, wgpu::Buffer, u32)>,
}

#[derive(Default)]
struct Slot {
    plane: Option<Plane>,
    /// The plane being computed.
    pending: Option<Plane>,
    cut: Option<CutBuffers>,
}

pub struct Viewer {
    /// Measured distances, drawn over the model while `measuring`.
    pub measures: Vec<Measure>,
    /// First point of the next one.
    pub measure_from: Option<Hit>,
    pub measuring: bool,
    slots: [Slot; MAX_PLANES],
    /// Counts scenes, to drop cuts of an earlier one.
    scene_no: u64,
    cut_tx: mpsc::Sender<(u64, usize, CutBuffers)>,
    cut_rx: mpsc::Receiver<(u64, usize, CutBuffers)>,
    /// Without and with section planes.
    solid: [Pipes; 2],
    /// Transparent elements: first the depth of the nearest one, then its colour.
    clear_depth: [Pipes; 2],
    clear_color: [Pipes; 2],
    ids: [Pipes; 2],
    /// Some element is transparent.
    any_clear: bool,
    /// The point the view turns around while dragging.
    pivot: Option<Vec3>,
    cap_line: wgpu::RenderPipeline,
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: Arc<egui::mutex::RwLock<egui_wgpu::Renderer>>,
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
            array_stride: 20,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Uint32, 5 => Uint32],
        };
        let shared_layout = wgpu::VertexBufferLayout {
            array_stride: 16,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 5 => Uint32],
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
                    samples: u32,
                    topology: wgpu::PrimitiveTopology,
                    mode: Pass| {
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
                    topology,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(mode != Pass::Blend),
                    depth_compare: Some(if mode == Pass::Blend {
                        wgpu::CompareFunction::Equal
                    } else {
                        wgpu::CompareFunction::Greater
                    }),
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
                        blend: (mode == Pass::Blend).then_some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: if mode == Pass::Depth {
                            wgpu::ColorWrites::empty()
                        } else {
                            wgpu::ColorWrites::ALL
                        },
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let id_format = wgpu::TextureFormat::R32Uint;
        let tri = wgpu::PrimitiveTopology::TriangleList;
        let inline = [Some(inline_layout)];
        let inst = [Some(shared_layout), Some(inst_layout)];
        let cut = [Some(wgpu::VertexBufferLayout {
            array_stride: 20,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Uint32, 2 => Uint32],
        })];
        let color = |vs, buffers, fs, mode| make(vs, buffers, fs, COLOR_FORMAT, MSAA, tri, mode);
        let ids = |vs, buffers, fs| make(vs, buffers, fs, id_format, 1, tri, Pass::Solid);
        // Separate ones for sections: discarding fragments slows the GPU down.
        let pair = |vs: [&'static str; 3], fs: [&'static str; 3], mode| {
            [fs[0], fs[1]].map(|f| Pipes {
                inline: color(vs[0], &inline, f, mode),
                inst: color(vs[1], &inst, f, mode),
                cap: color(vs[2], &cut, fs[2], mode),
            })
        };
        let clear = ["vs_inline_clear", "vs_inst_clear", "vs_cap_clear"];
        let shades = ["fs_color", "fs_color_cut", "fs_cap"];
        let depths = ["fs_depth", "fs_depth_cut", "fs_cap_depth"];
        let solid = pair(["vs_inline", "vs_inst", "vs_cap"], shades, Pass::Solid);
        let clear_depth = pair(clear, depths, Pass::Depth);
        let clear_color = pair(clear, shades, Pass::Blend);
        let ids = ["fs_id", "fs_id_cut"].map(|f| Pipes {
            inline: ids("vs_inline_id", &inline, f),
            inst: ids("vs_inst_id", &inst, f),
            cap: ids("vs_cap_id", &cut, "fs_cap_id"),
        });
        let cap_line = make(
            "vs_line",
            &cut,
            "fs_line",
            COLOR_FORMAT,
            MSAA,
            wgpu::PrimitiveTopology::LineList,
            Pass::Solid,
        );
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let (cut_tx, cut_rx) = mpsc::channel();
        Viewer {
            measures: Vec::new(),
            measure_from: None,
            measuring: false,
            slots: Default::default(),
            scene_no: 0,
            cut_tx,
            cut_rx,
            solid,
            clear_depth,
            clear_color,
            ids,
            any_clear: false,
            pivot: None,
            cap_line,
            device,
            queue: rs.queue.clone(),
            renderer: rs.renderer.clone(),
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
        self.scene_no += 1;
        self.slots = Default::default();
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

    /// Sets the section planes (None: off).
    pub fn set_planes(&mut self, planes: [Option<Plane>; MAX_PLANES]) {
        for (s, p) in self.slots.iter_mut().zip(planes) {
            if s.plane != p {
                s.plane = p;
                self.dirty = true;
            }
        }
    }

    fn sectioned(&self) -> bool {
        self.slots.iter().any(|s| s.plane.is_some())
    }

    /// Tells whether a box is entirely cut away.
    pub fn cut_away(&self) -> impl Fn(&[f32; 6]) -> bool + Sync {
        let planes: Vec<Plane> = self.slots.iter().filter_map(|s| s.plane).collect();
        move |b| {
            planes
                .iter()
                .any(|p| section::side(b, p.normal, p.pos) == Some(true))
        }
    }

    /// Takes finished cut surfaces, and starts computing those that are missing. Each plane has
    /// one computation at a time; while a plane moves, the newest position is next.
    fn update_cuts(&mut self, ctx: &egui::Context) {
        while let Ok((no, k, cut)) = self.cut_rx.try_recv() {
            if no == self.scene_no {
                self.slots[k].pending = None;
                self.slots[k].cut = Some(cut);
                self.dirty = true;
            }
        }
        let Some(scene) = &self.scene else { return };
        for (k, s) in self.slots.iter_mut().enumerate() {
            let Some(plane) = s.plane else {
                s.cut = None;
                continue;
            };
            if s.pending.is_some() || s.cut.as_ref().is_some_and(|c| c.plane == plane) {
                continue;
            }
            s.pending = Some(plane);
            let (g, device) = (scene.geometry.clone(), self.device.clone());
            let (tx, ctx, no) = (self.cut_tx.clone(), ctx.clone(), self.scene_no);
            std::thread::spawn(move || {
                let cuts = section::cut(&g, plane.normal, plane.pos);
                tx.send((no, k, CutBuffers::new(&device, plane, k, &cuts)))
                    .ok();
                ctx.request_repaint();
            });
        }
    }

    /// Looks straight at a section plane.
    pub fn look_along(&mut self, normal: [f64; 3]) {
        let n = normal.map(|x| x as f32);
        self.camera.pitch = n[2].clamp(-1.0, 1.0).asin().clamp(-1.55, 1.55);
        self.camera.yaw = if n[2].abs() > 0.99 {
            // From above or below, with +Y up.
            -std::f32::consts::FRAC_PI_2
        } else {
            n[1].atan2(n[0])
        };
        self.dirty = true;
    }

    /// The point of a product's visible surface (cut surfaces included) at a position on the
    /// screen in normalised device coordinates.
    pub fn surface_at(&self, product: u32, at: [f32; 2]) -> Option<Hit> {
        let (point, normal) = self.surface(product, at)?;
        Some(Hit { point, normal })
    }

    /// The point to measure from for a click: the nearest corner or edge of the elements visible
    /// within `reach` pixels, else the surface under the click.
    pub fn measure_point(&self, at: [f32; 2], reach: f32) -> Option<Hit> {
        let [w, h] = self.targets.as_ref()?.size.map(|x| x as f32);
        let (cx, cy) = ((at[0] + 1.0) * 0.5 * w, (1.0 - at[1]) * 0.5 * h);
        let lo = |c: f32| (c - reach).max(0.0) as u32;
        let (x0, y0) = (lo(cx), lo(cy));
        let (x1, y1) = (
            ((cx + reach + 1.0).min(w)) as u32,
            ((cy + reach + 1.0).min(h)) as u32,
        );
        let pixels = self.pick_pixels(x0, y0, x1, y1)?;
        // Each visible element, with its pixel nearest to the click.
        let mut near: std::collections::HashMap<u32, (f32, [f32; 2])> = Default::default();
        for (i, &id) in pixels.iter().enumerate().filter(|(_, &id)| id != 0) {
            let (x, y) = (i as u32 % (x1 - x0) + x0, i as u32 / (x1 - x0) + y0);
            let p = [x as f32 + 0.5, y as f32 + 0.5];
            let d = (p[0] - cx).hypot(p[1] - cy);
            if d <= reach && near.get(&id).is_none_or(|n| d < n.0) {
                near.insert(id, (d, p));
            }
        }
        let mut near: Vec<_> = near.into_iter().collect();
        near.sort_by(|a, b| a.1 .0.total_cmp(&b.1 .0).then(a.0.cmp(&b.0)));
        let vp = self.view_proj()?;
        let project = |p: [f64; 3]| {
            let q = vp * Vec3::from(p.map(|x| x as f32)).extend(1.0);
            (q.w > 1e-4).then(|| {
                let x = (q.x / q.w + 1.0) * 0.5 * w;
                let y = (1.0 - q.y / q.w) * 0.5 * h;
                ([x as f64, y as f64], q.w as f64)
            })
        };
        let ndc = |p: [f32; 2]| [p[0] / w * 2.0 - 1.0, 1.0 - p[1] / h * 2.0];
        let mut found = Vec::new();
        for &(id, (_, p)) in near.iter().take(16) {
            let edges = self.edges(id - 1);
            let cursor = [cx as f64, cy as f64];
            for s in section::snaps(&edges, cursor, reach as f64, project) {
                // Corners win from the edges that meet there.
                let bonus = if s.corner { reach as f64 * 0.5 } else { 0.0 };
                found.push((s.distance - bonus, id, p, s.point));
            }
        }
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (_, id, pixel, point) in found.into_iter().take(40) {
            let Some(([x, y], depth)) = project(point) else {
                continue;
            };
            // Hidden behind another element?
            let (px, py) = (x as i64 - x0 as i64, y as i64 - y0 as i64);
            let (cols, rows) = ((x1 - x0) as i64, (y1 - y0) as i64);
            let visible = (py - 2..=py + 2).any(|j| {
                (px - 2..=px + 2).any(|i| {
                    (0..cols).contains(&i)
                        && (0..rows).contains(&j)
                        && pixels[(j * cols + i) as usize] == id
                })
            });
            if !visible {
                continue;
            }
            // Behind the element itself? Two pixels of room for rounding.
            let room = depth * 4.0 * (self.camera.fov as f64 * 0.5).tan() / h as f64;
            let front = self.surface(id - 1, ndc([x as f32, y as f32]));
            let front = front.and_then(|f| project(f.0));
            if front.is_some_and(|(_, d)| d < depth - room) {
                continue;
            }
            let Some((_, normal)) = self.surface(id - 1, ndc(pixel)) else {
                continue;
            };
            return Some(Hit { point, normal });
        }
        // No corner or edge: the surface nearest to the click.
        near.iter()
            .find_map(|&(id, (_, p))| self.surface_at(id - 1, ndc(p)))
    }

    /// Is a point on the visible side of all section planes?
    fn shown(&self, p: [f64; 3]) -> bool {
        let slack = self.scene.as_ref().map_or(0.0, |s| slack(s.bounds));
        let mut planes = self.slots.iter().filter_map(|s| s.plane);
        planes.all(|c| dot(c.normal, p) <= c.pos + slack * 2.0)
    }

    /// Edges of a product that are not cut away, with the outlines of its cut surfaces.
    fn edges(&self, product: u32) -> Vec<[[f64; 3]; 2]> {
        let Some(scene) = &self.scene else {
            return Vec::new();
        };
        let mut out = section::edges(&scene.geometry, product);
        for c in self.slots.iter().filter_map(|s| s.plane) {
            // Shorten edges that go through the plane.
            out.retain_mut(|e| {
                let d = e.map(|p| dot(c.normal, p) - c.pos);
                let at = [0, 1, 2].map(|k| e[0][k] + (e[1][k] - e[0][k]) * d[0] / (d[0] - d[1]));
                let room = slack(scene.bounds);
                match d.map(|d| d <= room) {
                    [false, false] => return false,
                    [true, false] => e[1] = at,
                    [false, true] => e[0] = at,
                    _ => {}
                }
                true
            });
        }
        for c in self.slots.iter().filter_map(|s| s.plane) {
            if let Some(cut) = section::cut_one(&scene.geometry, product, c.normal, c.pos) {
                let new = section::cut_edges(&cut);
                out.extend(
                    new.into_iter()
                        .filter(|e| self.shown(e[0]) && self.shown(e[1])),
                );
            }
        }
        out
    }

    /// See [`Self::surface_at`]: the point, and the direction it faces.
    fn surface(&self, product: u32, at: [f32; 2]) -> Option<([f64; 3], [f64; 3])> {
        let (scene, t) = (self.scene.as_ref()?, self.targets.as_ref()?);
        let g = &scene.geometry;
        let eye = self.camera.eye();
        let (right, up) = self.camera.basis();
        let h = (self.camera.fov * 0.5).tan();
        let w = h * t.size[0] as f32 / t.size[1] as f32;
        let fwd = (self.camera.target - eye).normalize();
        let dir = (fwd + right * (at[0] * w) + up * (at[1] * h)).normalize();
        let (from, dir) = (eye.as_dvec3().to_array(), dir.as_dvec3().to_array());
        let depth = |p: [f64; 3]| dot(dir, p) - dot(dir, from);
        let room = slack(scene.bounds) * 2.0;
        let mut hit = section::raycast(g, product, from, dir, |p| self.shown(p));
        for c in self.slots.iter().filter_map(|s| s.plane) {
            let p = section::cut_one(g, product, c.normal, c.pos)
                .and_then(|cut| section::hit_cut(&cut, c.normal, from, dir))
                .filter(|p| self.shown(*p));
            if let Some(p) = p {
                if hit.is_none_or(|(q, _)| depth(p) <= depth(q) + room) {
                    hit = Some((p, c.normal));
                }
            }
        }
        hit
    }

    fn draw_measures(&self, ui: &egui::Ui, rect: egui::Rect) {
        let (Some(vp), Some(unit)) = (
            self.view_proj(),
            self.scene.as_ref().map(|s| s.geometry.unit),
        ) else {
            return;
        };
        let painter = ui.painter().with_clip_rect(rect);
        let clip = |p: [f64; 3]| vp * Vec3::from(p.map(|x| x as f32)).extend(1.0);
        let screen = |q: Vec4| {
            egui::pos2(
                rect.min.x + (q.x / q.w + 1.0) * 0.5 * rect.width(),
                rect.min.y + (1.0 - q.y / q.w) * 0.5 * rect.height(),
            )
        };
        let near = (self.camera.dist * 0.002).max(1e-4);
        let line = egui::Color32::from_rgb(255, 70, 160);
        let dot = |p: egui::Pos2| {
            painter.circle(p, 4.0, line, egui::Stroke::new(1.5, egui::Color32::WHITE));
        };
        for m in &self.measures {
            let (mut a, mut b) = (clip(m.a.point), clip(m.b.point));
            let seen = [a.w > near, b.w > near];
            if seen == [false, false] {
                continue;
            }
            // Shorten a line that runs behind the eye.
            let cut = a + (b - a) * ((near - a.w) / (b.w - a.w));
            if !seen[0] {
                a = cut;
            } else if !seen[1] {
                b = cut;
            }
            let (p, q) = (screen(a), screen(b));
            painter.line_segment([p, q], egui::Stroke::new(4.0, egui::Color32::WHITE));
            painter.line_segment([p, q], egui::Stroke::new(2.0, line));
            for (x, s) in [(p, seen[0]), (q, seen[1])] {
                if s {
                    dot(x);
                }
            }
            let text = painter.layout_no_wrap(
                length_text(m.distance() * unit),
                egui::FontId::proportional(14.0),
                egui::Color32::BLACK,
            );
            let at = egui::Align2::CENTER_CENTER.anchor_size(p + (q - p) * 0.5, text.size());
            painter.rect_filled(at.expand(3.0), 3.0, egui::Color32::from_white_alpha(230));
            painter.galley(at.min, text, egui::Color32::BLACK);
        }
        if let Some(h) = &self.measure_from {
            let a = clip(h.point);
            if a.w > near {
                dot(screen(a));
            }
        }
    }

    pub fn clear(&mut self) {
        self.scene = None;
        self.scene_no += 1;
        self.measures.clear();
        self.measure_from = None;
        self.slots = Default::default();
        self.state_buf = None;
        self.bind_group = None;
        self.dirty = true;
    }

    /// Per-product colour and flags (see [`HIDDEN`], [`SELECTED`], [`FADED`]).
    pub fn set_state(&mut self, state: &[u32]) {
        self.any_clear = state.iter().any(|s| s >> 26 != 0 && s & HIDDEN == 0);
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
        // A plane that cuts nothing: 0 > 1 is never true.
        let mut planes = [[0.0, 0.0, 0.0, 1.0]; MAX_PLANES];
        let slack = self.scene.as_ref().map_or(0.0, |s| slack(s.bounds));
        for (g, s) in planes.iter_mut().zip(&self.slots) {
            if let Some(p) = s.plane {
                let n = p.normal.map(|x| x as f32);
                // Faces exactly in the plane stay.
                *g = [n[0], n[1], n[2], (p.pos + slack) as f32];
            }
        }
        let g = Globals {
            view_proj: self.camera.view_proj(aspect).to_cols_array_2d(),
            eye: self.camera.eye().extend(1.0).to_array(),
            sel: [0.15, 0.55, 1.0, 1.0],
            planes,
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

    /// Draws the cut surfaces, or their outlines. Those of an earlier plane position are left out.
    fn draw_cuts<'p>(
        &'p self,
        pass: &mut wgpu::RenderPass<'p>,
        pipeline: &'p wgpu::RenderPipeline,
        lines: bool,
    ) {
        let Some(bg) = &self.bind_group else { return };
        pass.set_bind_group(0, bg, &[]);
        pass.set_pipeline(pipeline);
        for s in &self.slots {
            let Some(c) = s.cut.as_ref().filter(|c| Some(c.plane) == s.plane) else {
                continue;
            };
            for (tb, tn, lb, ln) in &c.parts {
                let (b, n) = if lines { (lb, *ln) } else { (tb, *tn) };
                if n > 0 {
                    pass.set_vertex_buffer(0, b.slice(..));
                    pass.draw(0..n, 0..1);
                }
            }
        }
    }

    /// Draws the elements, and their cut surfaces if there are section planes.
    fn draw_all<'p>(&'p self, pass: &mut wgpu::RenderPass<'p>, pipes: &'p [Pipes; 2]) {
        let p = &pipes[self.sectioned() as usize];
        self.draw(pass, &p.inline, &p.inst);
        if self.sectioned() {
            self.draw_cuts(pass, &p.cap, false);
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
            self.draw_all(&mut pass, &self.solid);
            if self.sectioned() {
                self.draw_cuts(&mut pass, &self.cap_line, true);
            }
            if self.any_clear {
                self.draw_all(&mut pass, &self.clear_depth);
                self.draw_all(&mut pass, &self.clear_color);
            }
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
        let mut seen = std::collections::HashSet::new();
        for v in self.pick_pixels(x0, y0, x1, y1)? {
            if v != 0 {
                seen.insert(v - 1);
            }
        }
        Some(seen.into_iter().collect())
    }

    /// The same per pixel, row by row: 0 for the background, else product + 1.
    fn pick_pixels(&self, x0: u32, y0: u32, x1: u32, y1: u32) -> Option<Vec<u32>> {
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
            self.draw_all(&mut pass, &self.ids);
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
            let mut out = Vec::with_capacity((rw * rh) as usize);
            for r in 0..rh as usize {
                let line = &data[r * row as usize..r * row as usize + rw as usize * 4];
                for px in line.chunks_exact(4) {
                    out.push(u32::from_le_bytes([px[0], px[1], px[2], px[3]]));
                }
            }
            out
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
            if resp.drag_started_by(egui::PointerButton::Primary) {
                let from = ui.input(|i| i.pointer.press_origin());
                self.pivot = from.and_then(|p| {
                    let (x, y) = ((p.x - rect.min.x) * ppp, (p.y - rect.min.y) * ppp);
                    let at = [
                        (p.x - rect.min.x) / rect.width() * 2.0 - 1.0,
                        1.0 - (p.y - rect.min.y) / rect.height() * 2.0,
                    ];
                    let hit = self.surface_at(self.pick(x as u32, y as u32)?, at)?;
                    Some(Vec3::from(hit.point.map(|x| x as f32)))
                });
                if let Some(p) = self.pivot {
                    self.camera.focus_on(p);
                }
            }
            let p = self.pivot.unwrap_or(self.camera.target);
            self.camera.orbit(p, -delta.x * 0.008, delta.y * 0.008);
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
                    at: [
                        (pos.x - rect.min.x) / rect.width() * 2.0 - 1.0,
                        1.0 - (pos.y - rect.min.y) / rect.height() * 2.0,
                    ],
                });
            }
        }

        self.update_cuts(ui.ctx());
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
        if !resp.dragged_by(egui::PointerButton::Primary) {
            self.pivot = None;
        }
        if let (Some(p), Some(vp)) = (self.pivot, self.view_proj()) {
            let q = vp * p.extend(1.0);
            let at = egui::pos2(
                rect.min.x + (q.x / q.w + 1.0) * 0.5 * rect.width(),
                rect.min.y + (1.0 - q.y / q.w) * 0.5 * rect.height(),
            );
            let ring = |r, w, c| {
                ui.painter().circle_stroke(at, r, egui::Stroke::new(w, c));
            };
            ring(6.0, 3.5, egui::Color32::WHITE);
            ring(6.0, 1.5, egui::Color32::BLACK);
        }
        if self.measuring {
            self.draw_measures(ui, rect);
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

/// Rounding room for coordinates of this size.
fn slack(b: [f32; 6]) -> f64 {
    b.iter().fold(0f32, |a, x| a.max(x.abs())) as f64 * 1e-6
}

impl CutBuffers {
    fn new(device: &wgpu::Device, plane: Plane, slot: usize, cuts: &[section::Cut]) -> Self {
        let mut parts = Vec::new();
        let (mut tris, mut lines): (Vec<CutVertex>, Vec<CutVertex>) = Default::default();
        let mut flush = |tris: &mut Vec<CutVertex>, lines: &mut Vec<CutVertex>| {
            if tris.is_empty() && lines.is_empty() {
                return;
            }
            let mk = |v: &[CutVertex]| {
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("cut"),
                    contents: bytemuck::cast_slice(v),
                    usage: wgpu::BufferUsages::VERTEX,
                })
            };
            parts.push((mk(tris), tris.len() as u32, mk(lines), lines.len() as u32));
            tris.clear();
            lines.clear();
        };
        let largest = cuts.iter().fold(0.0, |a, c| c.area.max(a));
        for c in cuts {
            if tris.len().max(lines.len()) > MAX_CUT_VERTICES {
                flush(&mut tris, &mut lines);
            }
            let order = (largest / c.area.max(1e-30)).log2().clamp(0.0, 60.0) as u32;
            let v = |i: u32| CutVertex {
                p: c.points[i as usize],
                id: c.product,
                tag: order | (slot as u32) << 8,
            };
            tris.extend(c.triangles.iter().map(|&i| v(i)));
            lines.extend(c.lines.iter().flatten().map(|&i| v(i)));
        }
        flush(&mut tris, &mut lines);
        CutBuffers { plane, parts }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turning_keeps_the_clicked_point_in_place() {
        let mut c = Camera {
            target: Vec3::new(10.0, 20.0, 5.0),
            dist: 50.0,
            ..Default::default()
        };
        let p = Vec3::new(14.0, 13.0, 9.0);
        let at = |c: &Camera| {
            let q = c.view_proj(1.5) * p.extend(1.0);
            [q.x / q.w, q.y / q.w]
        };
        let before = at(&c);
        let near = |a: [f32; 2]| (a[0] - before[0]).abs() + (a[1] - before[1]).abs() < 1e-4;
        c.focus_on(p);
        assert!(near(at(&c)));
        for _ in 0..200 {
            c.orbit(p, 0.03, 0.01);
        }
        assert!(near(at(&c)), "{before:?} {:?}", at(&c));
        assert!(c.pitch == 1.55 && c.yaw > 3.0);
    }

    #[test]
    fn lengths_and_gaps() {
        assert_eq!(length_text(0.0125), "12.5 mm");
        assert_eq!(length_text(-1.2), "-1,200 mm");
        assert_eq!(length_text(12.3456), "12,345.6 mm (12.35 m)");
        assert_eq!(length_text(-0.000001), "0 mm");
        let hit = |point, z| Hit {
            point,
            normal: [0.0, 0.0, z],
        };
        let m = Measure {
            a: hit([0.0; 3], 1.0),
            b: hit([3.0, 0.0, 4.0], -1.0),
        };
        assert_eq!((m.distance(), m.gap()), (5.0, Some(4.0)));
    }

    #[test]
    fn shader_is_valid() {
        use wgpu::naga;
        let m = naga::front::wgsl::parse_str(SHADER).unwrap_or_else(|e| panic!("{e:?}"));
        naga::valid::Validator::new(Default::default(), Default::default())
            .validate(&m)
            .unwrap();
        assert_eq!(std::mem::size_of::<Globals>(), 96 + 16 * MAX_PLANES);
    }
}
