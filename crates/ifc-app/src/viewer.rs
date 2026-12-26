//! 3D viewer: uploads IFC geometry to the GPU, renders it into a texture shown by egui, and
//! picks elements by rendering element ids.

use crate::axes;
use crate::clouds::{self, Scan};
use crate::cube;
use crate::cull::{self, Draw, Eye, Groups, Pace, EMPTY, INLINE};
use crate::drawn;
use crate::post::{self, Post, COLOR_FORMAT, DEPTH_FORMAT, MSAA};
use crate::smooth::smooth;
use eframe::egui;
use eframe::egui_wgpu::{self, wgpu};
use glam::{DAffine3, DMat3, DMat4, DVec3, Mat4, Vec3, Vec4};
use ifc_core::cloud::Cloud;
use ifc_core::geometry::{Geometry, MeshF};
use ifc_core::measure::{self, Body, Distance, Feature, Shape, Touch, Way};
use ifc_core::section;
use rayon::prelude::*;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::f32::consts::FRAC_PI_2;
use std::sync::{mpsc, Arc};
use wgpu::util::DeviceExt;

const MAX_CHUNK_VERTICES: usize = 4 << 20;
const MAX_CHUNK_INSTANCES: usize = 1 << 20;
/// Copies of a shared mesh with fewer triangles altogether become meshes of their own: drawing
/// them separately takes longer.
const FEW_TRIANGLES: usize = 2048;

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

/// How near to a corner or line the cursor must be to measure to it, in points on the screen.
pub const REACH: f32 = 12.0;

/// Section planes that can be on at the same time.
/// (The shaders here, in `clouds.rs` and in `axes.rs` have this number too.)
pub const MAX_PLANES: usize = 12;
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
    /// Direction of the light. w: 1 for the better shading.
    sun: [f32; 4],
    /// w: see `nearer` in the shader.
    up: [f32; 4],
    /// Number of the file's first element among those of all files.
    base: [u32; 4],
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
struct Globals { view_proj: mat4x4<f32>, eye: vec4<f32>, sel: vec4<f32>,
                 sun: vec4<f32>, up: vec4<f32>, base: vec4<u32>, planes: array<vec4<f32>, 12> };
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

// Moves a point a little towards the viewer: by a part of its distance or, in a parallel view, of
// the size of the picture.
fn nearer(z: f32, part: f32) -> f32 {
    return z + part * select(g.up.w, z, g.up.w == 0.0);
}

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
    // Where elements have a surface in common, always the same one is seen; a selected one first.
    let first = select(f32(id * 7u % 16u) * 4e-6, 1e-4, (s & 0x2000000u) != 0u);
    o.pos.z = nearer(o.pos.z, first);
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
    if (cut_away(i.world, 99u)) { discard; }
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
    // Parallel view (w = 0): `eye` is a direction.
    let v = normalize(g.eye.xyz - i.world * g.eye.w);
    let s = state[i.id];
    var c = vec3<f32>(f32(s & 255u), f32((s >> 8u) & 255u), f32((s >> 16u) & 255u)) / 255.0;
    let nf = select(-n, n, dot(n, v) >= 0.0);
    let sun = max(dot(nf, g.sun.xyz), 0.0);
    if (g.sun.w > 0.5) {
        let sky = 0.42 + 0.16 * dot(nf, g.up.xyz);
        let gloss = pow(max(dot(nf, normalize(g.sun.xyz + v)), 0.0), 40.0);
        c = c * (sky + 0.24 * abs(dot(n, v)) + 0.46 * sun) + 0.10 * gloss;
    } else {
        c = c * (0.38 + 0.42 * abs(dot(n, v)) + 0.22 * sun);
    }
    if ((s & 0x2000000u) != 0u) {
        c = mix(c, g.sel.rgb, 0.7);
    }
    return vec4<f32>(c, cover(s));
}

@fragment fn fs_color(i: VOut) -> @location(0) vec4<f32> {
    return shade(i);
}

@fragment fn fs_id(i: VOut) -> @location(0) u32 {
    return i.id + 1u + g.base.x;
}

// Is the point cut away by a section plane other than `own`?
fn cut_away(w: vec3<f32>, own: u32) -> bool {
    for (var k = 0u; k < 12u; k++) {
        if (k != own && dot(g.planes[k].xyz, w) > g.planes[k].w) {
            return true;
        }
    }
    return false;
}

@fragment fn fs_color_cut(i: VOut) -> @location(0) vec4<f32> {
    let c = shade(i);
    if (cut_away(i.world, 99u)) { discard; }
    return c;
}

@fragment fn fs_id_cut(i: VOut) -> @location(0) u32 {
    if (cut_away(i.world, 99u)) { discard; }
    return i.id + 1u + g.base.x;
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
    o.pos.z = nearer(o.pos.z, f32(tag & 255u) * 3e-6 + lift);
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
    return i.id + 1u + g.base.x;
}

@fragment fn fs_line(i: COut) -> @location(0) vec4<f32> {
    if (cut_away(i.world, i.plane)) { discard; }
    return vec4<f32>(0.05, 0.05, 0.06, 1.0);
}
"#;

/// Shapes on the GPU.
pub struct Buffers {
    inline: Vec<(wgpu::Buffer, wgpu::Buffer)>,
    shared_vb: Option<wgpu::Buffer>,
    shared_ib: Option<wgpu::Buffer>,
    /// (first index, index count, base vertex) per shared mesh.
    shared: Vec<(u32, u32, i32)>,
    instance_bufs: Vec<wgpu::Buffer>,
    groups: Groups,
}

/// The shapes of a file. Built on a background thread.
pub struct GpuScene {
    /// As in the file.
    buffers: Arc<Buffers>,
    /// Copies, and moved elements. These have numbers after those of all elements: number `k`
    /// after them is the element `extra[k]`.
    more: Option<Buffers>,
    extra: Vec<u32>,
    /// Elements that are drawn only there.
    moved: HashSet<u32>,
    in_file: Arc<Geometry>,
    /// With what is moved and copied. Kept in memory for cutting and for finding points.
    pub geometry: Arc<Geometry>,
    index: measure::Index,
    pub product_bounds: Vec<[f32; 6]>,
    pub bounds: [f32; 6],
    pub triangles: usize,
    pub products_with_geometry: usize,
    pub unsupported: Vec<(String, usize)>,
    pub seconds: f32,
}

impl GpuScene {
    pub fn upload(device: &wgpu::Device, g: Geometry) -> GpuScene {
        let buffers = Arc::new(Buffers::upload(device, &g));
        let g = Arc::new(g);
        GpuScene::new(buffers, None, Vec::new(), HashSet::new(), g.clone(), g)
    }

    /// The same file with elements at other places, and with copies after them (see
    /// [`ifc_core::place`]).
    pub fn placed(
        device: &wgpu::Device,
        (buffers, in_file): (Arc<Buffers>, Arc<Geometry>),
        moved: &[(u32, DAffine3)],
        copies: &[(u32, DAffine3)],
    ) -> GpuScene {
        let n = in_file.product_bounds.len() as u32;
        let first = n + copies.len() as u32;
        let new = (n..).zip(copies.iter().chain(moved));
        let all: Vec<_> = new.map(|(k, x)| (x.0, k, x.1)).collect();
        debug_assert_eq!(all.len() as u32 + n, first + moved.len() as u32);
        let some = in_file.some(&all);
        let more = (!all.is_empty()).then(|| Buffers::upload(device, &some));
        let g = match all.is_empty() {
            true => in_file.clone(),
            false => Arc::new(in_file.placed(moved, copies)),
        };
        let extra: Vec<u32> = moved.iter().map(|x| x.0).collect();
        let moved = extra.iter().copied().collect();
        GpuScene::new(buffers, more, extra, moved, in_file, g)
    }

    /// What [`Self::placed`] starts from.
    pub fn source(&self) -> (Arc<Buffers>, Arc<Geometry>) {
        (self.buffers.clone(), self.in_file.clone())
    }

    fn new(
        buffers: Arc<Buffers>,
        more: Option<Buffers>,
        extra: Vec<u32>,
        moved: HashSet<u32>,
        in_file: Arc<Geometry>,
        g: Arc<Geometry>,
    ) -> GpuScene {
        GpuScene {
            buffers,
            more,
            extra,
            moved,
            in_file,
            product_bounds: g.product_bounds.clone(),
            bounds: g.bounds,
            triangles: g.triangles,
            products_with_geometry: g.products_with_geometry,
            unsupported: g.unsupported.clone(),
            seconds: g.seconds,
            index: measure::Index::new(&g),
            geometry: g,
        }
    }

    /// How many numbers the elements take.
    fn numbers(&self) -> usize {
        self.product_bounds.len() + self.extra.len()
    }

    /// The element with this number.
    fn product(&self, id: u32) -> u32 {
        let k = (id as usize).checked_sub(self.product_bounds.len());
        k.and_then(|k| self.extra.get(k).copied()).unwrap_or(id)
    }

    /// The state of every number.
    fn states(&self, state: &[u32]) -> Vec<u32> {
        let of = |p: &u32| state.get(*p as usize).copied().unwrap_or(HIDDEN);
        let mut all = state.to_vec();
        all.resize(self.product_bounds.len(), HIDDEN);
        for p in &self.moved {
            if let Some(s) = all.get_mut(*p as usize) {
                *s |= HIDDEN;
            }
        }
        all.extend(self.extra.iter().map(of));
        all
    }

    /// Cut surfaces of moved elements get the number under which these are drawn.
    fn renumber(&self) -> impl Fn(&mut [section::Cut]) + Send + 'static {
        let first = self.product_bounds.len() as u32;
        let new: HashMap<u32, u32> = self.extra.iter().copied().zip(first..).collect();
        move |cuts| {
            for c in cuts {
                c.product = new.get(&c.product).copied().unwrap_or(c.product);
            }
        }
    }
}

impl Buffers {
    fn upload(device: &wgpu::Device, g: &Geometry) -> Buffers {
        let mk = |label: &str, data: &[u8], usage: wgpu::BufferUsages| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: data,
                usage,
            })
        };
        // Copies of shared meshes: those to draw as copies, and those to draw as own meshes.
        type Own<'a> = (u32, &'a MeshF, Option<[[f32; 4]; 3]>);
        let mut own: Vec<Own> = g.inline.iter().map(|(p, m)| (*p, &**m, None)).collect();
        let mut copies = Vec::new();
        for some in g.instances.chunk_by(|a, b| a.shared == b.shared) {
            let Some(m) = g.shared.get(some[0].shared as usize).map(|m| &**m) else {
                continue;
            };
            if m.indices.is_empty() {
                continue;
            }
            if some.len() == 1 || m.triangles() * some.len() <= FEW_TRIANGLES {
                own.extend(some.iter().map(|i| (i.product, m, Some(i.rows))));
            } else {
                copies.push(some);
            }
        }

        // Own meshes, packed into chunks.
        let mut groups = Groups::default();
        let mut inline = Vec::new();
        let mut verts: Vec<Vertex> = Vec::new();
        let mut idx: Vec<u32> = Vec::new();
        let flush = |verts: &mut Vec<Vertex>,
                     idx: &mut Vec<u32>,
                     out: &mut Vec<(wgpu::Buffer, wgpu::Buffer)>| {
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
                ));
            }
            verts.clear();
            idx.clear();
        };
        let boxes: Vec<[f32; 6]> = own
            .par_iter()
            .map(|(_, m, rows)| {
                let at = |p: &[f32; 3]| rows.as_ref().map_or(*p, |r| placed(r, *p));
                cull::bounds_of(m.positions.iter().map(at))
            })
            .collect();
        let order = cull::order(&boxes, g.bounds);
        // Points within a tenth of a millimetre are the same.
        let grid = (1e-4 / g.unit.max(1e-9)) as f32;
        for some in order.chunks(8192) {
            let round: Vec<_> = some
                .par_iter()
                .map(|&i| match own[i as usize] {
                    (_, m, None) => smooth(m, grid),
                    (_, m, Some(rows)) => {
                        let positions = m.positions.iter().map(|p| placed(&rows, *p)).collect();
                        let indices = m.indices.clone();
                        smooth(&MeshF { positions, indices }, grid)
                    }
                })
                .collect();
            for (&n, (v, i)) in some.iter().zip(round) {
                if i.is_empty() {
                    continue;
                }
                if verts.len() + v.len() > MAX_CHUNK_VERTICES {
                    flush(&mut verts, &mut idx, &mut inline);
                }
                let id = own[n as usize].0;
                let draw = Draw {
                    buffer: inline.len() as u32,
                    mesh: INLINE,
                    first: idx.len() as u32,
                    count: i.len() as u32,
                };
                groups.add(id, boxes[n as usize], i.len() / 3, draw);
                let base = verts.len() as u32;
                verts.extend(v.into_iter().map(|(p, dir)| Vertex { p, id, dir }));
                idx.extend(i.into_iter().map(|i| base + i));
            }
        }
        flush(&mut verts, &mut idx, &mut inline);

        // Shared meshes in one buffer pair.
        let mut sv: Vec<SharedVertex> = Vec::new();
        let mut si: Vec<u32> = Vec::new();
        let mut shared = vec![(0, 0, 0); g.shared.len()];
        let round: Vec<_> = copies
            .par_iter()
            .map(|c| smooth(&g.shared[c[0].shared as usize], grid))
            .collect();
        for (c, (v, i)) in copies.iter().zip(round) {
            shared[c[0].shared as usize] = (si.len() as u32, i.len() as u32, sv.len() as i32);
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

        // The copies, in chunks.
        let mut instance_bufs = Vec::new();
        let mut raw: Vec<InstanceRaw> = Vec::new();
        for some in &copies {
            let mesh = &g.shared[some[0].shared as usize];
            let whole = cull::bounds_of(mesh.positions.iter().copied());
            let boxes: Vec<[f32; 6]> = some
                .par_iter()
                .map(|i| {
                    let corner = |c: usize| {
                        std::array::from_fn(|k| whole[if c >> k & 1 == 0 { k } else { k + 3 }])
                    };
                    cull::bounds_of((0..8).map(|c| placed(&i.rows, corner(c))))
                })
                .collect();
            for n in cull::order(&boxes, g.bounds) {
                if raw.len() == MAX_CHUNK_INSTANCES {
                    let data = bytemuck::cast_slice(&raw);
                    instance_bufs.push(mk("instances", data, wgpu::BufferUsages::VERTEX));
                    raw.clear();
                }
                let i = &some[n as usize];
                let draw = Draw {
                    buffer: instance_bufs.len() as u32,
                    mesh: i.shared,
                    first: raw.len() as u32,
                    count: 1,
                };
                groups.add(i.product, boxes[n as usize], mesh.triangles(), draw);
                raw.push(InstanceRaw {
                    rows: i.rows,
                    id: i.product,
                    _pad: [0; 3],
                });
            }
        }
        if !raw.is_empty() {
            let data = bytemuck::cast_slice(&raw);
            instance_bufs.push(mk("instances", data, wgpu::BufferUsages::VERTEX));
        }
        Buffers {
            inline,
            shared_vb,
            shared_ib,
            shared,
            instance_bufs,
            groups,
        }
    }
}

fn placed(rows: &[[f32; 4]; 3], p: [f32; 3]) -> [f32; 3] {
    rows.map(|r| r[0] * p[0] + r[1] * p[1] + r[2] * p[2] + r[3])
}

#[derive(Clone, Copy, PartialEq)]
pub struct Camera {
    pub target: Vec3,
    pub dist: f32,
    pub yaw: f32,
    pub pitch: f32,
    pub fov: f32,
    /// Parallel projection instead of perspective.
    pub parallel: bool,
    /// Middle and radius of everything there is to see.
    pub extent: (Vec3, f32),
}

impl Default for Camera {
    fn default() -> Self {
        Camera {
            target: Vec3::ZERO,
            dist: 10.0,
            yaw: -2.2,
            pitch: 0.55,
            fov: 45f32.to_radians(),
            parallel: false,
            extent: (Vec3::ZERO, 10.0),
        }
    }
}

impl Camera {
    fn eye(&self) -> Vec3 {
        self.target - self.dist * self.forward()
    }

    /// Which way is up in the picture.
    pub fn up(&self) -> [f64; 3] {
        self.basis().1.as_dvec3().normalize().to_array()
    }

    /// The direction from the model to the eye.
    pub fn towards_eye(&self) -> [f64; 3] {
        (-self.forward()).as_dvec3().normalize().to_array()
    }

    fn forward(&self) -> Vec3 {
        let (cp, sp) = (self.pitch.cos(), self.pitch.sin());
        -Vec3::new(cp * self.yaw.cos(), cp * self.yaw.sin(), sp)
    }

    /// Right and up. They also hold when looking straight down.
    fn basis(&self) -> (Vec3, Vec3) {
        let right = Vec3::new(-self.yaw.sin(), self.yaw.cos(), 0.0);
        (right, right.cross(self.forward()))
    }

    /// Nearest and furthest depth of a parallel view: it also shows what is behind the eye.
    fn range(&self) -> (f32, f32) {
        let reach = 1.5 * (self.extent.0.distance(self.target) + self.extent.1).max(1e-3);
        (self.dist - reach, self.dist + reach)
    }

    /// Points must be further away than this (perspective only).
    fn near(&self) -> f32 {
        if self.parallel {
            0.0
        } else {
            (self.dist * 0.002).max(1e-4)
        }
    }

    /// Distance from the eye along the direction of view.
    fn depth(&self, p: Vec3) -> f32 {
        (p - self.eye()).dot(self.forward())
    }

    /// Size at depth 1 (perspective) or anywhere (parallel) of what the view's height shows.
    fn height_at(&self, depth: f32) -> f32 {
        2.0 * (self.fov * 0.5).tan() * if self.parallel { self.dist } else { depth }
    }

    fn view_proj(&self, aspect: f32) -> Mat4 {
        // Right-handed and reversed depth: near = 1, far = 0.
        let proj = if self.parallel {
            let (near, far) = self.range();
            let f = 2.0 / self.height_at(0.0);
            Mat4::from_cols(
                Vec4::new(f / aspect.max(1e-3), 0.0, 0.0, 0.0),
                Vec4::new(0.0, f, 0.0, 0.0),
                Vec4::new(0.0, 0.0, 1.0 / (far - near), 0.0),
                Vec4::new(0.0, 0.0, far / (far - near), 1.0),
            )
        } else {
            // Without a far plane.
            let f = 1.0 / (self.fov * 0.5).tan();
            Mat4::from_cols(
                Vec4::new(f / aspect.max(1e-3), 0.0, 0.0, 0.0),
                Vec4::new(0.0, f, 0.0, 0.0),
                Vec4::new(0.0, 0.0, 0.0, -1.0),
                Vec4::new(0.0, 0.0, self.near(), 0.0),
            )
        };
        let ((s, u), f, eye) = (self.basis(), self.forward(), self.eye());
        proj * Mat4::from_cols(
            Vec4::new(s.x, u.x, -f.x, 0.0),
            Vec4::new(s.y, u.y, -f.y, 0.0),
            Vec4::new(s.z, u.z, -f.z, 0.0),
            Vec4::new(-s.dot(eye), -u.dot(eye), f.dot(eye), 1.0),
        )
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
        let (eye, fwd, depth) = (self.eye(), self.forward(), self.depth(p));
        if self.parallel {
            self.target += fwd * (depth - self.dist);
        } else if depth > 1e-3 {
            self.target = eye + fwd * depth;
            self.dist = depth;
        }
    }

    /// Turns the view around `p`, which stays where it is on the screen.
    fn orbit(&mut self, p: Vec3, yaw: f32, pitch: f32) {
        let axes = |c: &Camera| {
            let (right, up) = c.basis();
            [right, up, c.forward()]
        };
        let seen = axes(self).map(|a| a.dot(p - self.eye()));
        self.yaw += yaw;
        self.pitch = (self.pitch + pitch).clamp(-FRAC_PI_2, FRAC_PI_2);
        let [right, up, fwd] = axes(self);
        let eye = p - right * seen[0] - up * seen[1] - fwd * seen[2];
        self.target = eye + fwd * self.dist;
    }
}

pub use ifc_core::position::{Position, Space};

/// An element: the key of its file, and its number in it.
pub type Elem = (u64, u32);

/// One file in the view.
pub struct Layer {
    key: u64,
    pub scene: GpuScene,
    pub visible: bool,
    position: Position,
    /// From the file's coordinates to those of the view, and back.
    place: DMat4,
    back: DMat4,
    /// Elements in the files before this one.
    base: u32,
    globals: wgpu::Buffer,
    state_buf: Option<wgpu::Buffer>,
    /// Changes when that is another one.
    state_version: u64,
    bind_group: Option<wgpu::BindGroup>,
    /// Some element is transparent.
    any_clear: bool,
    /// What each group of elements has to show: those of the file, and moved ones and copies.
    kinds: [Vec<u8>; 2],
    /// Counts the changes of places.
    version: u32,
    /// Which elements are not shown.
    hidden: Vec<bool>,
    slots: [Slot; MAX_PLANES],
    /// Grid lines and road axes.
    axes: Option<axes::Lines>,
    /// Lines, areas and texts of annotations.
    drawn: Option<drawn::Drawing>,
}

impl Layer {
    /// Bounds in the coordinates of the view.
    fn placed(&self, b: [f32; 6]) -> [f32; 6] {
        if self.place == DMat4::IDENTITY || !b.iter().all(|x| x.is_finite()) {
            return b;
        }
        let mut out = EMPTY;
        for c in 0..8 {
            let at = |k: usize| b[if c >> k & 1 == 0 { k } else { k + 3 }] as f64;
            let p = self.place.transform_point3(DVec3::new(at(0), at(1), at(2)));
            for (k, x) in p.as_vec3().to_array().into_iter().enumerate() {
                out[k] = out[k].min(x);
                out[k + 3] = out[k + 3].max(x);
            }
        }
        out
    }

    /// A plane of the view in the coordinates of the file.
    fn plane(&self, p: Plane) -> Plane {
        if self.place == DMat4::IDENTITY {
            return p;
        }
        let m = DMat3::from_mat4(self.place);
        let n = DVec3::from(p.normal);
        let turned = m.transpose() * n;
        let scale = turned.length();
        Plane {
            normal: (turned / scale).to_array(),
            pos: (p.pos - n.dot(self.place.w_axis.truncate())) / scale,
        }
    }

    /// The section planes for the graphics card.
    fn cuts(&self) -> [[f32; 4]; MAX_PLANES] {
        // A plane that cuts nothing: 0 > 1 is never true.
        let mut planes = [[0.0, 0.0, 0.0, 1.0]; MAX_PLANES];
        let slack = match slack(self.scene.bounds) {
            s if s.is_finite() => s,
            _ => 0.0,
        };
        for (g, s) in planes.iter_mut().zip(&self.slots) {
            if let Some(p) = s.plane {
                let n = p.normal.map(|x| x as f32);
                // Faces exactly in the plane stay.
                *g = [n[0], n[1], n[2], (p.pos + slack) as f32];
            }
        }
        planes
    }

    pub fn place(&self) -> DMat4 {
        self.place
    }

    /// A point of the view in the coordinates that the file is written in.
    pub fn in_file(&self, p: DVec3) -> DVec3 {
        let p = self.place.inverse().transform_point3(p);
        p + DVec3::from(self.scene.geometry.origin)
    }

    fn planes(&self) -> impl Iterator<Item = Plane> + '_ {
        self.slots.iter().filter_map(|s| s.plane)
    }
}

/// The box around two boxes; ones that are not finite don't count.
pub fn join(a: [f32; 6], b: [f32; 6]) -> [f32; 6] {
    if !b.iter().all(|x| x.is_finite()) {
        return a;
    }
    if !a.iter().all(|x| x.is_finite()) {
        return b;
    }
    [0, 1, 2, 3, 4, 5].map(|k| {
        if k < 3 {
            a[k].min(b[k])
        } else {
            a[k].max(b[k])
        }
    })
}

/// What the user did in the 3D view this frame.
pub enum ViewEvent {
    Picked {
        product: Option<Elem>,
        add: bool,
        /// Where, in normalised device coordinates.
        at: [f32; 2],
    },
    /// A right-click, for a menu.
    Menu { product: Option<Elem> },
    /// A box drawn in box-select mode. `rect` is in normalised device coordinates
    /// (x0, y0, x1, y1 with x0 < x1, y0 < y1). `window`: dragged left to right, select only what
    /// is fully inside; otherwise also what the box touches (`touched`: visible ids under it).
    Boxed {
        rect: [f32; 4],
        window: bool,
        touched: Vec<Elem>,
        add: bool,
        remove: bool,
    },
}

/// A point on the surface of an element, in the coordinates of the view.
#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub point: [f64; 3],
    /// The direction the surface faces, towards the viewer.
    pub normal: [f64; 3],
}

/// What the cursor looks for while measuring.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Find {
    /// The nearest corner, else a line, else the surface.
    Any,
    /// Corners, middles of lines, and any other place on an element.
    Point,
    Line,
    Surface,
    /// Centres of circles and axes of tubes and holes.
    Centre,
    /// Three points: the angle at the second.
    Angle,
    /// One point: its coordinates.
    Place,
}

/// Which part of a distance counts.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Along {
    #[default]
    Straight,
    /// Without the difference in height.
    Horizontal,
    /// Only the difference in height.
    Vertical,
}

/// Something under the cursor to measure from or to, in the coordinates of the view.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub feature: Feature,
    pub name: &'static str,
    /// What it is the centre of.
    of: Option<Feature>,
    /// Its name and how large it is.
    text: String,
}

impl Target {
    fn new(name: &'static str, feature: Feature, of: Option<Feature>, unit: f64) -> Target {
        let shown = of.as_ref().unwrap_or(&feature);
        let mut size = Vec::new();
        if let Some(r) = shown.round() {
            size.push(if r.whole {
                format!("Ø {}", length_text(r.radius * 2.0 * unit))
            } else {
                format!("R {}", length_text(r.radius * unit))
            });
        }
        if of.is_none() {
            size.extend(feature.length().map(|l| length_text(l * unit)));
            size.extend(feature.area().map(|a| area_text(a * unit * unit)));
        }
        let text = format!("{name}  {}", size.join("  ·  "));
        Target {
            name,
            text: text.trim_end().into(),
            feature,
            of,
        }
    }
}

/// Something measured.
#[derive(Clone, Debug)]
pub struct Measure {
    pub a: Target,
    pub b: Target,
    pub distance: Distance,
    /// Where the angle between `a` and `b` is.
    corner: Option<[f64; 3]>,
    pub along: Along,
    /// Not a distance: the coordinates of a point in the file, in metres.
    pub place: Option<[f64; 3]>,
}

impl Measure {
    pub fn new(a: Target, b: Target) -> Measure {
        Measure {
            distance: measure::distance(&a.feature, &b.feature),
            corner: None,
            along: Along::Straight,
            place: None,
            a,
            b,
        }
    }

    /// Only the horizontal or vertical part.
    pub fn along(mut self, along: Along) -> Measure {
        let d = &mut self.distance;
        let sizes = matches!(
            d.way,
            Way::Area(_) | Way::Angle | Way::Diameter | Way::Radius
        );
        if along == Along::Straight || sizes {
            return self;
        }
        let [a, b] = d.ends;
        let to = match along {
            Along::Vertical => [a[0], a[1], b[2]],
            _ => [b[0], b[1], a[2]],
        };
        d.beside = [d.beside[0], Some(b)];
        d.ends = [a, to];
        d.angle = None;
        d.way = Way::Direct;
        self.along = along;
        self
    }

    /// The coordinates of a point.
    fn place(at: Target, space: Space) -> Measure {
        let p = at.feature.at;
        let world = [0, 1, 2].map(|k| (p[k] + space.origin[k]) * space.unit);
        Measure {
            place: Some(world),
            ..Measure::new(at.clone(), at)
        }
    }

    fn angle(a: Target, corner: &Target, b: Target) -> Measure {
        let at = corner.feature.at;
        Measure {
            distance: measure::angle(a.feature.at, at, b.feature.at),
            corner: Some(at),
            along: Along::Straight,
            place: None,
            a,
            b,
        }
    }

    /// What was measured, in words.
    pub fn what(&self) -> String {
        let name = self.a.name.to_lowercase();
        if self.place.is_some() {
            return format!("Coordinates of the {name}");
        }
        match self.along {
            Along::Straight => {}
            Along::Horizontal => return "Horizontal distance".into(),
            Along::Vertical => return "Difference in height".into(),
        }
        match self.distance.way {
            Way::Length => format!("Length of the {name}"),
            Way::Diameter => format!("Diameter of the {name}"),
            Way::Radius => format!("Radius of the {name}"),
            Way::Area(_) => format!("Area of the {name}"),
            Way::Angle => "Angle".into(),
            _ => format!("{} to {}", self.a.name, self.b.name.to_lowercase()),
        }
    }

    /// The result, without the angle that comes with a distance.
    pub fn result(&self, unit: f64) -> String {
        if let Some([x, y, z]) = self.place {
            return format!("X {x:.3}  Y {y:.3}  Z {z:.3} m");
        }
        let length = length_text(self.distance.length() * unit);
        match self.distance.way {
            Way::Area(a) => area_text(a * unit * unit),
            Way::Diameter => format!("Ø {length}"),
            Way::Radius => format!("R {length}"),
            Way::Angle => angle_text(self.distance.angle.unwrap_or_default()),
            _ => length,
        }
    }

    /// The first place, in the coordinates of the view.
    pub fn start(&self) -> [f64; 3] {
        self.distance.ends[0]
    }

    /// From the first place to the second, in metres, if it is about two places.
    pub fn way(&self, space: Space) -> Option<[f64; 3]> {
        let two = matches!(
            self.distance.way,
            Way::Direct | Way::Perpendicular | Way::Shortest
        );
        let [a, b] = self.distance.ends;
        (two && self.place.is_none()).then(|| [0, 1, 2].map(|k| (b[k] - a[k]) * space.unit))
    }

    /// As a dimension on a drawing with these axes. None when it does not lie in the drawing: its
    /// line would be shorter than the number says.
    pub fn on_drawing(&self, space: Space, right: DVec3, up: DVec3) -> Option<ifc_core::dims::Dim> {
        use ifc_core::dims::Dim;
        let out = |p: [f64; 3]| (DVec3::from(p) + DVec3::from(space.origin)) * space.unit;
        let on = |p: [f64; 3]| glam::DVec2::new(out(p).dot(right), out(p).dot(up));
        let mm = |metres: f64| {
            let t = format!("{:.1}", metres * 1000.0);
            t.trim_end_matches('0').trim_end_matches('.').to_string()
        };
        let ends = self.distance.ends.map(on);
        if self.place.is_some() || matches!(self.distance.way, Way::Area(_)) {
            let at = ends[0];
            let text = self.result(space.unit);
            return Some(Dim::Note { at, text });
        }
        if self.distance.way == Way::Angle {
            let (corner, angle) = (on(self.corner?), self.distance.angle?);
            let [a, b] = ends.map(|e| e - corner);
            let flat = (a.angle_to(b).abs().to_degrees() - angle).abs() < 0.05;
            let text = angle_text(angle);
            return flat.then_some(Dim::Angle { corner, ends, text });
        }
        let real = self.distance.length() * space.unit;
        if (ends[0].distance(ends[1]) - real).abs() > (real * 1e-3).min(5e-4) {
            return None;
        }
        Some(match self.distance.way {
            Way::Diameter | Way::Radius => {
                let radius = self.distance.way == Way::Radius;
                let sign = if radius { "R" } else { "Ø" };
                let text = format!("{sign} {}", mm(real));
                Dim::Round { ends, radius, text }
            }
            _ => Dim::Distance {
                ends,
                text: mm(real),
            },
        })
    }

    /// A distance has a direction; an area or angle has none.
    pub fn is_distance(&self) -> bool {
        self.place.is_none() && !matches!(self.distance.way, Way::Area(_) | Way::Angle)
    }

    fn label(&self, unit: f64) -> String {
        match self.distance.angle.filter(|_| self.is_distance()) {
            Some(a) => format!("{}  ·  {}", self.result(unit), angle_text(a)),
            None => self.result(unit),
        }
    }
}

/// A measurement as it is written in a session, in metres and in the coordinates of the file.
#[derive(serde::Serialize, serde::Deserialize, Default, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct SavedMeasure {
    names: [String; 2],
    ends: [[f64; 3]; 2],
    beside: [Option<[f64; 3]>; 2],
    corner: Option<[f64; 3]>,
    way: String,
    area: f64,
    angle: Option<f64>,
    along: u8,
    place: bool,
}

const WAYS: [(&str, Way); 7] = [
    ("direct", Way::Direct),
    ("length", Way::Length),
    ("perpendicular", Way::Perpendicular),
    ("shortest", Way::Shortest),
    ("diameter", Way::Diameter),
    ("radius", Way::Radius),
    ("angle", Way::Angle),
];

/// A point of a point cloud.
pub const SCAN_POINT: &str = "Point of the scan";

const NAMES: [&str; 12] = [
    SCAN_POINT,
    "Corner",
    "Middle",
    "Point on line",
    "Point on surface",
    "Line",
    "Round edge",
    "Surface",
    "Round surface",
    "Centre",
    "Axis",
    "Point",
];

impl Measure {
    pub fn save(&self, space: Space) -> SavedMeasure {
        let out = |p: [f64; 3]| [0, 1, 2].map(|k| (p[k] + space.origin[k]) * space.unit);
        let d = &self.distance;
        let way = WAYS.iter().find(|w| w.1 == d.way);
        SavedMeasure {
            names: [self.a.name.into(), self.b.name.into()],
            ends: d.ends.map(out),
            beside: d.beside.map(|p| p.map(out)),
            corner: self.corner.map(out),
            way: way.map_or("area", |w| w.0).into(),
            area: match d.way {
                Way::Area(a) => a * space.unit * space.unit,
                _ => 0.0,
            },
            angle: d.angle,
            along: self.along as u8,
            place: self.place.is_some(),
        }
    }

    /// What was measured between is not known any more, only where.
    pub fn restore(s: &SavedMeasure, space: Space) -> Measure {
        let back = |p: [f64; 3]| [0, 1, 2].map(|k| p[k] / space.unit - space.origin[k]);
        let target = |k: usize| Target {
            name: NAMES
                .into_iter()
                .find(|n| *n == s.names[k])
                .unwrap_or("Point"),
            feature: Feature::point(back(s.ends[k])),
            of: None,
            text: s.names[k].clone(),
        };
        let mut m = Measure::new(target(0), target(1));
        m.distance.ends = s.ends.map(back);
        m.distance.beside = s.beside.map(|p| p.map(back));
        m.distance.angle = s.angle;
        let way = WAYS.iter().find(|w| w.0 == s.way);
        let area = Way::Area(s.area / (space.unit * space.unit));
        m.distance.way = way.map_or(area, |w| w.1);
        m.corner = s.corner.map(back);
        m.along = match s.along {
            1 => Along::Horizontal,
            2 => Along::Vertical,
            _ => Along::Straight,
        };
        m.place = s.place.then_some(s.ends[0]);
        m
    }
}

/// What the picture under the cursor was when the cursor was last looked at.
type Seen = ([f32; 2], Camera, Find);

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub fn angle_text(degrees: f64) -> String {
    let a = format!("{degrees:.2}");
    format!("{}°", a.trim_end_matches('0').trim_end_matches('.'))
}

/// Whole numbers with a comma between thousands.
fn thousands(n: u64) -> String {
    let n = n.to_string();
    let mut out = String::new();
    for (i, c) in n.chars().enumerate() {
        if i > 0 && (n.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// An area in square metres, or square millimetres when it is small.
pub fn area_text(square_metres: f64) -> String {
    if square_metres < 0.01 {
        return format!("{} mm²", thousands((square_metres * 1e6).round() as u64));
    }
    let n = (square_metres * 1000.0).round() as u64;
    format!("{}.{:03} m²", thousands(n / 1000), n % 1000)
}

/// A length in millimetres (and metres when it is long).
pub fn length_text(metres: f64) -> String {
    let tenths = (metres.abs() * 10_000.0).round() as u64;
    let mut mm = thousands(tenths / 10);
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

/// Moving through the model like a person.
#[derive(Default)]
pub struct Walk {
    pub on: bool,
    /// Eyes stay at their height above the floor.
    pub on_floor: bool,
    /// On the way to this place.
    to: Option<DVec3>,
}

/// Metres.
const EYES: f64 = 1.65;
/// Steps of stairs are lower than this; tables are higher.
const STEP: f64 = 0.45;
const PER_SECOND: f64 = 3.0;

/// Something drawn by hand on the view. Places are from -1 to 1, right and up.
#[derive(Clone, Debug, PartialEq)]
pub enum Ink {
    Line(Vec<[f32; 2]>),
    Text([f32; 2], String),
}

const INK: egui::Color32 = egui::Color32::from_rgb(235, 40, 40);

/// What to draw on a picture besides the model.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct With {
    /// The names of grid lines and road axes. (The lines are there if they are switched on.)
    pub axes: bool,
    pub measures: bool,
    pub labels: bool,
    pub ink: bool,
}

/// Draws lines and texts on pictures.
struct Over {
    ctx: egui::Context,
    renderer: egui_wgpu::Renderer,
}

impl Over {
    fn new(device: &wgpu::Device) -> Over {
        Over {
            ctx: egui::Context::default(),
            renderer: egui_wgpu::Renderer::new(device, COLOR_FORMAT, Default::default()),
        }
    }
}

pub struct Viewer {
    /// Measured distances, drawn over the model while `measuring`.
    pub measures: Vec<Measure>,
    /// Where the next one starts.
    pub measure_from: Option<Target>,
    /// The second of three points.
    pub measure_via: Option<Target>,
    pub measuring: bool,
    /// A face is asked for: the one under the cursor lights up.
    pub choosing: bool,
    pub find: Find,
    pub along: Along,
    /// Texts on elements.
    pub labels: Vec<super::labels::Label>,
    pub label_size: f32,
    /// Counts the pictures drawn.
    drawings: u64,
    /// Counts the changes of colours and visibility.
    states: u64,
    /// What a click would take, and the distance to it.
    hover: Option<Target>,
    preview: Option<Measure>,
    hovered: Option<Seen>,
    /// Pixels per point of the user interface.
    points: f32,
    /// Elements the cursor was over.
    bodies: RefCell<HashMap<Elem, Arc<Body>>>,
    planes: [Option<Plane>; MAX_PLANES],
    cut_tx: mpsc::Sender<(u64, usize, u32, CutBuffers)>,
    cut_rx: mpsc::Receiver<(u64, usize, u32, CutBuffers)>,
    /// Without and with section planes.
    solid: [Pipes; 2],
    /// Transparent elements: first the depth of the nearest one, then its colour.
    clear_depth: [Pipes; 2],
    clear_color: [Pipes; 2],
    ids: [Pipes; 2],
    /// The point the view turns around while dragging.
    pivot: Option<Vec3>,
    cap_line: wgpu::RenderPipeline,
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: Arc<egui::mutex::RwLock<egui_wgpu::Renderer>>,
    bgl: wgpu::BindGroupLayout,
    post: Post,
    target: Option<(post::Frame, egui::TextureId)>,
    pub layers: Vec<Layer>,
    space: Option<Space>,
    camera: Camera,
    /// Where the camera is turning to (yaw, pitch).
    turning: Option<[f32; 2]>,
    /// Better light, soft shadows and edge lines.
    quality: bool,
    dirty: bool,
    /// Elements smaller than this many pixels are not drawn.
    full_detail: f32,
    pace: Pace,
    /// The picture lacks small elements, because the view was moving; and when it last moved.
    coarse: bool,
    moved: f64,
    /// Triangles in the last picture.
    drawn: std::cell::Cell<usize>,
    /// The eyes have not reached their height above the floor.
    falling: bool,
    /// Left drag draws a selection box instead of orbiting.
    pub box_mode: bool,
    pub walk: Walk,
    scans: Vec<Scan>,
    scan_pipe: clouds::Pipe,
    axes_pipe: axes::Pipe,
    show_axes: bool,
    drawn_pipe: drawn::Pipe,
    show_drawn: bool,
    /// How much of the point clouds is drawn while the view moves.
    share: f32,
    /// The mouse draws, and does not turn the view.
    pub frozen: bool,
    pub ink: Vec<Ink>,
    /// Lines of a note, in the model.
    pub lines: Vec<[Vec3; 2]>,
    /// The place of the view in the last frame, for a menu.
    pub area: Option<egui::Response>,
    light_background: bool,
    /// Those on the view cube.
    names: cube::Names,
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
                        // Alpha keeps how solid the front surface is.
                        blend: (mode == Pass::Blend).then_some(wgpu::BlendState {
                            color: wgpu::BlendState::ALPHA_BLENDING.color,
                            alpha: wgpu::BlendComponent::REPLACE,
                        }),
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
        let (cut_tx, cut_rx) = mpsc::channel();
        let scan_pipe = clouds::Pipe::new(&device, COLOR_FORMAT, DEPTH_FORMAT, MSAA);
        let axes_pipe = axes::Pipe::new(&device, COLOR_FORMAT, DEPTH_FORMAT, MSAA);
        let drawn_pipe = drawn::Pipe::new(&device, COLOR_FORMAT, DEPTH_FORMAT, MSAA);
        Viewer {
            measures: Vec::new(),
            measure_from: None,
            measure_via: None,
            points: 1.0,
            measuring: false,
            choosing: false,
            find: Find::Any,
            along: Along::Straight,
            labels: Vec::new(),
            label_size: 12.0,
            drawings: 0,
            states: 0,
            hover: None,
            preview: None,
            hovered: None,
            bodies: Default::default(),
            planes: Default::default(),
            cut_tx,
            cut_rx,
            solid,
            clear_depth,
            clear_color,
            ids,
            pivot: None,
            cap_line,
            post: Post::new(&device),
            device,
            queue: rs.queue.clone(),
            renderer: rs.renderer.clone(),
            bgl,
            target: None,
            layers: Vec::new(),
            space: None,
            camera: Camera::default(),
            turning: None,
            quality: true,
            dirty: true,
            full_detail: cull::FULL_DETAIL,
            pace: Pace::default(),
            coarse: false,
            moved: f64::NEG_INFINITY,
            drawn: Default::default(),
            falling: false,
            box_mode: false,
            area: None,
            walk: Default::default(),
            scans: Vec::new(),
            scan_pipe,
            axes_pipe,
            show_axes: false,
            drawn_pipe,
            show_drawn: false,
            share: 1.0,
            frozen: false,
            ink: Vec::new(),
            lines: Vec::new(),
            light_background: false,
            names: cube::Names::default(),
            drag_from: None,
            drag_mods: (false, false),
        }
    }

    pub fn device(&self) -> wgpu::Device {
        self.device.clone()
    }

    /// Shows a file. The first one decides the coordinates of the view.
    pub fn add_layer(&mut self, key: u64, scene: GpuScene, position: Position) {
        let first = self.layers.is_empty();
        let globals = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        if self.space.is_none() && scene.bounds[0].is_finite() {
            self.space = Some(Space {
                unit: scene.geometry.unit,
                origin: scene.geometry.origin,
            });
        }
        self.layers.push(Layer {
            key,
            scene,
            visible: true,
            position,
            place: DMat4::IDENTITY,
            back: DMat4::IDENTITY,
            base: 0,
            globals,
            state_buf: None,
            state_version: 0,
            bind_group: None,
            any_clear: false,
            kinds: Default::default(),
            version: 0,
            hidden: Vec::new(),
            slots: Default::default(),
            axes: None,
            drawn: None,
        });
        self.place_layers();
        if first {
            self.fit(self.bounds());
        }
    }

    pub fn remove_layer(&mut self, key: u64) {
        self.layers.retain(|l| l.key != key);
        self.measures.clear();
        self.cancel_measure();
        self.place_layers();
    }

    pub fn layer(&self, key: u64) -> Option<&Layer> {
        self.layers.iter().find(|l| l.key == key)
    }

    pub fn space(&self) -> Space {
        self.space.unwrap_or(Space {
            unit: 1.0,
            origin: [0.0; 3],
        })
    }

    pub fn set_position(&mut self, key: u64, position: Position) {
        if let Some(l) = self.layers.iter_mut().find(|l| l.key == key) {
            l.position = position;
        }
        self.place_layers();
    }

    /// Shows a file with elements at other places.
    pub fn replace_scene(&mut self, key: u64, scene: GpuScene) {
        if let Some(l) = self.layers.iter_mut().find(|l| l.key == key) {
            l.scene = scene;
            l.version += 1;
            l.slots = Default::default();
        }
        self.place_layers();
    }

    pub fn show_layer(&mut self, key: u64, visible: bool) {
        if let Some(l) = self.layers.iter_mut().find(|l| l.key == key) {
            l.visible = visible;
        }
        self.place_layers();
    }

    fn place_layers(&mut self) {
        let (space, mut base) = (self.space(), 0);
        for l in &mut self.layers {
            let g = &l.scene.geometry;
            l.place = l.position.matrix(space, g.unit, g.origin);
            l.back = l.place.inverse();
            l.base = base;
            base += l.scene.numbers() as u32;
        }
        for s in &mut self.scans {
            s.settle(space);
        }
        self.place_planes();
        self.dirty = true;
    }

    fn place_planes(&mut self) {
        self.bodies.get_mut().clear();
        for l in &mut self.layers {
            let planes = self.planes.map(|p| p.map(|p| l.plane(p)));
            for (s, p) in l.slots.iter_mut().zip(planes) {
                s.plane = p;
            }
        }
    }

    /// Bounds of the files that are shown.
    pub fn bounds(&self) -> [f32; 6] {
        let scans = self.scans.iter().filter(|s| s.visible);
        let all = scans.fold(self.model_bounds(), |b, s| join(b, s.bounds()));
        if all[0].is_finite() {
            return all;
        }
        // A file with nothing but lines and texts.
        let lines = self.shown_axes().map(|(l, a)| l.placed(a.bounds()));
        let drawn = self.shown_drawn();
        let drawn = drawn.map(|(l, d)| l.placed(d.shapes.bounds()));
        lines.chain(drawn).fold(all, join)
    }

    /// The lines that are drawn, with their files.
    fn shown_axes(&self) -> impl Iterator<Item = (&Layer, &axes::Lines)> {
        let shown = self.layers.iter().filter(|l| l.visible && self.show_axes);
        shown.filter_map(|l| Some((l, l.axes.as_ref()?)))
    }

    /// Does any file have grid lines or road axes?
    pub fn has_axes(&self) -> bool {
        self.layers.iter().any(|l| l.axes.is_some())
    }

    pub fn axes_shown(&self) -> bool {
        self.show_axes
    }

    pub fn set_axes_shown(&mut self, on: bool) {
        self.dirty |= self.show_axes != on;
        self.show_axes = on;
    }

    /// The grid lines and road axes of a file.
    pub fn set_axes(&mut self, key: u64, list: Vec<axes::Line>) {
        let Some(l) = self.layers.iter_mut().find(|l| l.key == key) else {
            return;
        };
        let old = l.axes.as_ref().map_or(&[][..], |a| &a.list);
        if old == list {
            return;
        }
        let first = l.axes.is_none();
        let some = !list.is_empty();
        l.axes = some.then(|| axes::Lines::new(&self.device, &self.axes_pipe, list));
        self.dirty = true;
        if some && first && self.only_lines(key) {
            self.show_axes = true;
            self.fit(self.bounds());
        }
    }

    /// Is there nothing else to see than the lines and texts of this file? Then it says where the
    /// others go.
    fn only_lines(&mut self, key: u64) -> bool {
        if let (None, Some(l)) = (self.space, self.layer(key)) {
            let g = &l.scene.geometry;
            self.space = Some(Space {
                unit: g.unit,
                origin: g.origin,
            });
            self.place_layers();
            return true;
        }
        // (The lines of the same file may have come before its texts.)
        self.scans.is_empty() && self.layers.len() == 1 && !self.model_bounds()[0].is_finite()
    }

    /// The annotations that are drawn, with their files.
    fn shown_drawn(&self) -> impl Iterator<Item = (&Layer, &drawn::Drawing)> {
        let shown = self.layers.iter().filter(|l| l.visible && self.show_drawn);
        shown.filter_map(|l| Some((l, l.drawn.as_ref()?)))
    }

    /// Does any file have annotations?
    pub fn has_drawn(&self) -> bool {
        self.layers.iter().any(|l| l.drawn.is_some())
    }

    pub fn drawn_shown(&self) -> bool {
        self.show_drawn
    }

    pub fn set_drawn_shown(&mut self, on: bool) {
        self.dirty |= self.show_drawn != on;
        self.show_drawn = on;
    }

    /// The annotations of a file.
    pub fn set_drawn(&mut self, key: u64, shapes: drawn::Shapes) {
        let Some(l) = self.layers.iter_mut().find(|l| l.key == key) else {
            return;
        };
        let first = l.drawn.is_none();
        let some = !shapes.is_empty();
        l.drawn = some.then(|| drawn::Drawing::new(&self.device, shapes));
        self.dirty = true;
        if some && first && self.only_lines(key) {
            self.show_drawn = true;
            self.fit(self.bounds());
        }
    }

    /// Gets lines, texts and their names ready for a picture of this size.
    fn prepare_lines(&self, view: Mat4, size: [u32; 2], scale: f32, wide: f32) {
        let c = &self.camera;
        // A thousandth of the distance.
        let (near, shift) = match c.parallel {
            true => (0.0, 1e-3 * c.dist / (c.range().1 - c.range().0)),
            false => (c.near(), 1e-3),
        };
        let eye = |l: &Layer, scale: f32| axes::Eye {
            view: view * l.place.as_mat4(),
            size,
            scale,
            near,
            shift,
        };
        for (l, a) in self.shown_axes() {
            a.prepare(&self.queue, &eye(l, scale), l.cuts());
        }
        for (l, d) in self.shown_drawn() {
            d.prepare(&self.queue, &eye(l, scale * wide), l.cuts(), l.base);
        }
    }

    /// Writes the names of grid lines and road axes.
    fn draw_axis_names(&self, painter: &egui::Painter, rect: egui::Rect) {
        let view = self.camera.view_proj(rect.width() / rect.height());
        let near = match self.camera.parallel {
            true => 0.0,
            false => self.camera.near(),
        };
        let files = self.shown_axes().map(|(l, a)| {
            let planes = l.slots.iter().map(|s| s.plane).collect();
            (a, view * l.place.as_mat4(), planes)
        });
        axes::draw_names(painter, rect, near, files);
    }

    /// Without the point clouds.
    fn model_bounds(&self) -> [f32; 6] {
        let shown = self.layers.iter().filter(|l| l.visible);
        shown.fold(EMPTY, |b, l| join(b, l.placed(l.scene.bounds)))
    }

    pub fn scans(&self) -> &[Scan] {
        &self.scans
    }

    pub fn add_scan(&mut self, key: u64, cloud: Cloud, look: clouds::Look) {
        let mut s = Scan::new(&self.device, &self.scan_pipe, key, cloud, look);
        s.settle(self.space());
        // (A careful start; it goes up as fast as the graphics card is.)
        self.share = self.share.min(4e6 / s.cloud.points.len().max(1) as f32);
        self.scans.push(s);
        self.dirty = true;
    }

    pub fn remove_scan(&mut self, key: u64) {
        self.scans.retain(|s| s.key != key);
        self.dirty = true;
    }

    pub fn show_scan(&mut self, key: u64, visible: bool) {
        for s in self.scans.iter_mut().filter(|s| s.key == key) {
            s.visible = visible;
        }
        self.dirty = true;
    }

    pub fn set_look(&mut self, key: u64, look: clouds::Look) {
        let space = self.space();
        for s in self.scans.iter_mut().filter(|s| s.key == key) {
            s.look = look.clone();
            s.settle(space);
        }
        self.dirty = true;
    }

    /// How far to move a cloud (metres) to put the middle of its base on that of the model.
    pub fn scan_way(&self, key: u64) -> Option<[f64; 3]> {
        let a = self.scans.iter().find(|s| s.key == key)?.bounds();
        let b = self.model_bounds();
        let base = |b: [f32; 6]| [(b[0] + b[3]) * 0.5, (b[1] + b[4]) * 0.5, b[2]];
        let (from, to) = (base(a), base(b));
        let way = [0, 1, 2].map(|k| (to[k] as f64 - from[k] as f64) * self.space().unit);
        way.iter().all(|x| x.is_finite()).then_some(way)
    }

    /// Is a cloud so far from the model that they do not belong together like this?
    pub fn scan_far(&self, key: u64) -> bool {
        let Some(s) = self.scans.iter().find(|s| s.key == key) else {
            return false;
        };
        let (a, b) = (s.bounds(), self.model_bounds());
        let size = |b: [f32; 6]| {
            let d = [0, 1, 2].map(|k| (b[k + 3] - b[k]) as f64);
            dot(d, d).sqrt()
        };
        // The room between the two boxes.
        let gap = [0, 1, 2].map(|k| (a[k] - b[k + 3]).max(b[k] - a[k + 3]).max(0.0) as f64);
        b[0].is_finite() && dot(gap, gap).sqrt() > size(a) + size(b)
    }

    /// Bounds of an element, if it has a shape.
    pub fn bounds_of(&self, key: u64, product: u32) -> Option<[f32; 6]> {
        let l = self.layer(key)?;
        let b = *l.scene.product_bounds.get(product as usize)?;
        if b[0].is_nan() {
            let drawn = l.drawn.as_ref().filter(|_| self.show_drawn)?;
            return Some(l.placed(drawn.shapes.bounds_of(product)?));
        }
        Some(l.placed(b))
    }

    /// How far to move a file (metres) to put the middle of its base on that of the others.
    pub fn way_to_others(&self, key: u64) -> Option<[f64; 3]> {
        let this = self.layer(key)?;
        let others = self.layers.iter().filter(|l| l.visible && l.key != key);
        let b = others.fold(EMPTY, |b, l| join(b, l.placed(l.scene.bounds)));
        let a = this.placed(this.scene.bounds);
        if !a[0].is_finite() || !b[0].is_finite() {
            return None;
        }
        let base = |b: [f32; 6]| {
            let mid = |k: usize| (b[k] as f64 + b[k + 3] as f64) * 0.5;
            [mid(0), mid(1), b[2] as f64]
        };
        let (a, b, unit) = (base(a), base(b), self.space().unit);
        Some([0, 1, 2].map(|k| (b[k] - a[k]) * unit))
    }

    /// Is a file so far from the others that they cannot be seen together?
    pub fn far_away(&self, key: u64) -> bool {
        let Some(way) = self.way_to_others(key) else {
            return false;
        };
        let size = |b: [f32; 6]| {
            let d = [0, 1, 2].map(|k| (b[k + 3] - b[k]) as f64);
            dot(d, d).sqrt()
        };
        let shapes = self.layers.iter().filter(|l| l.scene.bounds[0].is_finite());
        let sum: f64 = shapes.map(|l| size(l.placed(l.scene.bounds))).sum();
        dot(way, way).sqrt() > 5.0 * sum * self.space().unit
    }

    /// Size in pixels of a picture of this width (None: as on the screen).
    pub fn picture_size(&self, width: Option<u32>) -> [u32; 2] {
        let size = self.size().unwrap_or([1500, 1000]);
        match width {
            Some(w) => [
                w,
                (w as f32 * size[1] as f32 / size[0] as f32)
                    .round()
                    .max(1.0) as u32,
            ],
            None => size,
        }
    }

    pub fn quality(&self) -> bool {
        self.quality
    }

    pub fn set_quality(&mut self, on: bool) {
        self.quality = on;
        self.dirty = true;
    }

    pub fn camera(&self) -> Camera {
        self.camera
    }

    pub fn set_camera(&mut self, c: Camera) {
        self.walk.on = false;
        self.camera = c;
        self.turning = None;
        self.dirty = true;
    }

    pub fn parallel(&self) -> bool {
        self.camera.parallel
    }

    pub fn set_parallel(&mut self, on: bool) {
        self.camera.parallel = on;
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
        if self.planes != planes {
            self.planes = planes;
            self.place_planes();
            self.dirty = true;
        }
    }

    fn sectioned(&self) -> bool {
        self.planes.iter().any(|p| p.is_some())
    }

    /// Tells whether a box around something of a file is entirely cut away.
    pub fn cut_away(&self, key: u64) -> impl Fn(&[f32; 6]) -> bool + Sync {
        let planes: Vec<Plane> = self.layer(key).map_or(Vec::new(), |l| l.planes().collect());
        move |b| {
            planes
                .iter()
                .any(|p| section::side(b, p.normal, p.pos) == Some(true))
        }
    }

    /// Takes finished cut surfaces, and starts computing those that are missing. Each plane has
    /// one computation at a time; while a plane moves, the newest position is next.
    fn update_cuts(&mut self, ctx: &egui::Context) {
        while let Ok((key, k, version, cut)) = self.cut_rx.try_recv() {
            let same = |l: &&mut Layer| l.key == key && l.version == version;
            if let Some(l) = self.layers.iter_mut().find(same) {
                l.slots[k].pending = None;
                l.slots[k].cut = Some(cut);
                self.dirty = true;
            }
        }
        for l in self.layers.iter_mut().filter(|l| l.visible) {
            for (k, s) in l.slots.iter_mut().enumerate() {
                let Some(plane) = s.plane else {
                    s.cut = None;
                    continue;
                };
                if s.pending.is_some() || s.cut.as_ref().is_some_and(|c| c.plane == plane) {
                    continue;
                }
                s.pending = Some(plane);
                let (g, device) = (l.scene.geometry.clone(), self.device.clone());
                let (tx, ctx, key) = (self.cut_tx.clone(), ctx.clone(), l.key);
                let (version, renumber) = (l.version, l.scene.renumber());
                std::thread::spawn(move || {
                    let mut cuts = section::cut(&g, plane.normal, plane.pos);
                    renumber(&mut cuts);
                    let cuts = CutBuffers::new(&device, plane, k, &cuts);
                    tx.send((key, k, version, cuts)).ok();
                    ctx.request_repaint();
                });
            }
        }
    }

    /// Turns the view to look at the model from this side.
    pub fn look_from(&mut self, normal: [f64; 3]) {
        let n = Vec3::from(normal.map(|x| x as f32)).normalize_or(Vec3::Z);
        self.turning = Some(if n.z.abs() > 0.9999 {
            // From above or below, with +Y up.
            [-FRAC_PI_2, FRAC_PI_2 * n.z.signum()]
        } else {
            [n.y.atan2(n.x), n.z.asin()]
        });
    }

    /// Moves the camera a bit further to where it is turning.
    fn turn(&mut self, ctx: &egui::Context) {
        use std::f32::consts::{PI, TAU};
        let Some([yaw, pitch]) = self.turning else {
            return;
        };
        let part = 1.0 - (-ctx.input(|i| i.stable_dt).min(0.1) * 14.0).exp();
        let c = &mut self.camera;
        let left = (yaw - c.yaw + PI).rem_euclid(TAU) - PI;
        if left.abs().max((pitch - c.pitch).abs()) < 2e-3 {
            (c.yaw, c.pitch) = (yaw, pitch);
            self.turning = None;
        } else {
            c.yaw += left * part;
            c.pitch += (pitch - c.pitch) * part;
            ctx.request_repaint();
        }
        self.dirty = true;
    }

    /// The point of a product's visible surface (cut surfaces included) at a position on the
    /// screen in normalised device coordinates.
    pub fn surface_at(&self, element: Elem, at: [f32; 2]) -> Option<Hit> {
        let layer = self.layers.iter().position(|l| l.key == element.0)?;
        self.surface(layer, element.1, at)
    }

    /// The same with the normal towards the eye, and a distance that is safe from rounding.
    pub fn face_at(&self, element: Elem, at: [f32; 2]) -> Option<(Hit, f64)> {
        let mut h = self.surface_at(element, at)?;
        let (_, dir) = self.ray(at)?;
        if DVec3::from(h.normal).dot(dir) > 0.0 {
            h.normal = h.normal.map(|x| -x);
        }
        Some((h, slack(self.bounds()) * 2.0))
    }

    /// Where a point is on the screen; None behind the eye.
    pub fn on_screen(&self, view: egui::Rect, p: [f64; 3]) -> Option<egui::Pos2> {
        let vp = self.camera.view_proj(view.width() / view.height());
        let q = vp.as_dmat4() * DVec3::from(p).extend(1.0);
        let at = |x: f64, y: f64| {
            view.min + egui::vec2(x as f32 + 1.0, 1.0 - y as f32) * 0.5 * view.size()
        };
        (q.w > self.camera.near() as f64).then(|| at(q.x / q.w, q.y / q.w))
    }

    /// How a point moves on the screen when it goes 1 along a direction, and how far that would be
    /// seen from the side.
    pub fn way_on_screen(
        &self,
        view: egui::Rect,
        p: [f64; 3],
        along: [f64; 3],
    ) -> (egui::Vec2, f32) {
        let depth = self.camera.depth(DVec3::from(p).as_vec3());
        let full = view.height() / self.camera.height_at(depth).max(1e-9);
        // About 10 points on the screen.
        let step = 10.0 / full as f64;
        let q = (DVec3::from(p) + DVec3::from(along) * step).to_array();
        let ends = (self.on_screen(view, p), self.on_screen(view, q));
        match ends {
            (Some(a), Some(b)) => ((b - a) / step as f32, full),
            _ => (egui::Vec2::ZERO, full),
        }
    }

    /// The element with this number among those of all files.
    fn element(&self, id: u32) -> Option<(usize, u32)> {
        let k = self
            .layers
            .partition_point(|l| l.base <= id)
            .checked_sub(1)?;
        let l = &self.layers[k];
        Some((k, l.scene.product(id - l.base)))
    }

    fn size(&self) -> Option<[u32; 2]> {
        self.target.as_ref().map(|t| t.0.size)
    }

    /// What there is to measure to within `reach` pixels of a place in the picture.
    pub fn target_at(&self, at: [f32; 2], reach: f32, find: Find) -> Option<Target> {
        let t = self.target_on_model(at, reach, find);
        if matches!(find, Find::Line | Find::Surface | Find::Centre) || self.scans.is_empty() {
            return t;
        }
        let point = self.scan_point(at, reach * 0.7);
        let Some((p, depth)) = point else { return t };
        if t.is_some() {
            // The model counts where it is in front, or as good as.
            let [w, h] = self.size()?;
            let x = ((at[0] + 1.0) * 0.5 * w as f32) as u32;
            let y = ((1.0 - at[1]) * 0.5 * h as f32) as u32;
            let hit = self.pick(x, y).and_then(|e| self.surface_at(e, at));
            let room = 0.01 / self.space().unit as f32;
            let front = |h: Hit| self.camera.depth(DVec3::from(h.point).as_vec3()) < depth + room;
            if hit.is_some_and(front) {
                return t;
            }
        }
        let f = Feature::point(p.to_array());
        Some(Target::new(SCAN_POINT, f, None, self.space().unit))
    }

    /// The point of a cloud at a place in the picture, and how deep it is.
    fn scan_point(&self, at: [f32; 2], reach: f32) -> Option<(DVec3, f32)> {
        let view = self.view_proj()?;
        let size = self.size()?.map(|x| x as f32);
        let shown = self.scans.iter().filter(|s| s.visible);
        let near = shown.filter_map(|s| s.nearest(view, size, at, reach, &self.planes));
        let near = near.max_by(|a, b| a.1.total_cmp(&b.1))?;
        Some((near.0, self.camera.depth(near.0.as_vec3())))
    }

    /// The same, of an element.
    fn target_on_model(&self, at: [f32; 2], reach: f32, find: Find) -> Option<Target> {
        let find = match find {
            Find::Angle | Find::Place => Find::Point,
            f => f,
        };
        let [w, h] = self.size()?.map(|x| x as f32);
        let (cx, cy) = ((at[0] + 1.0) * 0.5 * w, (1.0 - at[1]) * 0.5 * h);
        let lo = |c: f32| (c - reach).max(0.0) as u32;
        let (x0, y0) = (lo(cx), lo(cy));
        let (x1, y1) = (
            ((cx + reach + 1.0).min(w)) as u32,
            ((cy + reach + 1.0).min(h)) as u32,
        );
        let pixels = self.pick_pixels(x0, y0, x1, y1)?;
        // Each visible element, with its pixel nearest to the cursor.
        let mut near: HashMap<u32, (f32, [f32; 2])> = Default::default();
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
        let ndc = |p: [f32; 2]| [p[0] / w * 2.0 - 1.0, 1.0 - p[1] / h * 2.0];
        // All in the coordinates of the element's file.
        let project = |layer: usize| {
            let vp = self.view_proj().unwrap_or_default().as_dmat4() * self.layers[layer].place;
            move |p: [f64; 3]| {
                let q = vp * DVec3::from(p).extend(1.0);
                (q.w > 1e-4).then(|| {
                    let x = (q.x / q.w + 1.0) * 0.5 * w as f64;
                    let y = (1.0 - q.y / q.w) * 0.5 * h as f64;
                    ([x, y], q.w)
                })
            }
        };
        let unit = self.space().unit;
        let target = |name, layer: usize, f: Feature| {
            Target::new(name, f.placed(&self.layers[layer].place), None, unit)
        };
        let centre = |name, layer: usize, f: Feature| {
            let f = f.placed(&self.layers[layer].place);
            Some(Target::new(name, f.centre()?, Some(f), unit))
        };
        let mut found = Vec::new();
        for &(id, _) in near.iter().take(16).filter(|_| find != Find::Surface) {
            let Some((layer, product)) = self.element(id - 1) else {
                continue;
            };
            let body = self.body(layer, product);
            let reach = reach as f64;
            for s in body.snaps([cx as f64, cy as f64], reach, project(layer)) {
                // Corners win from the edges that meet there; surfaces need room between lines.
                let order = match (s.corner, find) {
                    (true, Find::Line | Find::Centre) => continue,
                    (true, _) => s.distance - reach * 0.5,
                    (false, Find::Line | Find::Centre) => s.distance,
                    (false, _) if s.distance > reach * 0.6 => continue,
                    (false, _) => s.distance,
                };
                found.push((order, id, layer, product, s));
            }
        }
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (_, id, layer, product, s) in found.into_iter().take(40) {
            let place = self.layers[layer].place;
            let project = project(layer);
            let Some(([x, y], _)) = project(s.point) else {
                continue;
            };
            let depth = |p: [f64; 3]| {
                let p = place.transform_point3(p.into());
                self.camera.depth(p.as_vec3())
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
            let room = self.camera.height_at(depth(s.point)) * 2.0 / h;
            let front = self.touch(layer, product, ndc([x as f32, y as f32]));
            if front.is_some_and(|f| depth(f.point) < depth(s.point) - room) {
                continue;
            }
            if s.corner {
                if self.body(layer, product).within_curve(&s) {
                    continue;
                }
                return Some(target("Corner", layer, Feature::point(s.point)));
            }
            let line = self.body(layer, product).line(s.edge, s.point);
            if find == Find::Centre {
                match centre("Centre", layer, line) {
                    Some(t) => return Some(t),
                    None => continue,
                }
            }
            if find != Find::Point {
                let name = if matches!(line.shape, Shape::Line(_)) {
                    "Line"
                } else {
                    "Round edge"
                };
                return Some(target(name, layer, line));
            }
            if let Shape::Line([a, b]) = line.shape {
                let middle = ((DVec3::from(a) + DVec3::from(b)) * 0.5).to_array();
                let off = |([x, y], _): ([f64; 2], f64)| {
                    (x - cx as f64).hypot(y - cy as f64) <= reach as f64 * 0.6
                };
                if project(middle).is_some_and(off) {
                    return Some(target("Middle", layer, Feature::point(middle)));
                }
            }
            return Some(target("Point on line", layer, Feature::point(s.point)));
        }
        if find == Find::Line {
            return None;
        }
        // No corner or line: the surface nearest to the cursor.
        near.iter().find_map(|&(id, (_, p))| {
            let (layer, product) = self.element(id - 1)?;
            let touch = self.touch(layer, product, ndc(p))?;
            if find == Find::Point {
                let f = Feature::point(touch.point);
                return Some(target("Point on surface", layer, f));
            }
            let f = self.body(layer, product).surface(&touch);
            if find == Find::Centre {
                return centre("Axis", layer, f);
            }
            let name = if matches!(f.shape, Shape::Round(_)) {
                "Round surface"
            } else {
                "Surface"
            };
            Some(target(name, layer, f))
        })
    }

    /// Looks what is under the cursor, if the cursor or the picture changed.
    fn update_hover(&mut self, at: Option<[f32; 2]>, reach: f32) {
        let find = match self.choosing {
            true => Find::Surface,
            false => self.find,
        };
        let seen = at.map(|at| (at, self.camera, find));
        if seen == self.hovered && (seen.is_some() || self.hover.is_none()) {
            return;
        }
        let hover = at.and_then(|at| self.target_at(at, reach, find));
        self.hovered = seen;
        if hover != self.hover {
            self.hover = hover;
            self.update_preview();
        }
    }

    fn update_preview(&mut self) {
        let from = self.measure_from.clone();
        self.preview = match (from, &self.measure_via, self.hover.clone()) {
            (Some(a), Some(via), Some(b)) => Some(Measure::angle(a, via, b)),
            (Some(a), None, Some(b)) if self.find != Find::Angle => {
                Some(Measure::new(a, b).along(self.along))
            }
            _ => None,
        };
    }

    /// A click while measuring.
    pub fn measure_click(&mut self, at: [f32; 2], reach: f32) {
        self.update_hover(Some(at), reach);
        let Some(b) = self.hover.clone() else { return };
        if self.find == Find::Place {
            self.measures.push(Measure::place(b, self.space()));
            return;
        }
        let done = self.preview.take();
        if self.measure_from.is_none() {
            self.measure_from = Some(b);
        } else if done.is_none() {
            self.measure_via = Some(b);
        } else {
            self.measures.extend(done);
            (self.measure_from, self.measure_via) = (None, None);
        }
        self.update_preview();
    }

    /// Forgets the started measurement. False if there is none.
    pub fn cancel_measure(&mut self) -> bool {
        self.preview = None;
        self.measure_via = None;
        self.measure_from.take().is_some()
    }

    /// What the cursor looks for. Three points and two things do not mix.
    pub fn set_find(&mut self, find: Find) {
        let other = |f: Find| (f == Find::Angle, f == Find::Place);
        if other(find) != other(self.find) {
            self.cancel_measure();
        }
        self.find = find;
    }

    fn body(&self, layer: usize, product: u32) -> Arc<Body> {
        let l = &self.layers[layer];
        let mut all = self.bodies.borrow_mut();
        if all.len() > 200 {
            all.clear();
        }
        let new = || {
            let planes = l.planes().map(|p| (p.normal, p.pos)).collect();
            let room = slack(l.scene.bounds);
            let s = &l.scene;
            Arc::new(Body::new(&s.geometry, &s.index, product, planes, room))
        };
        all.entry((l.key, product)).or_insert_with(new).clone()
    }

    /// See [`Self::surface_at`].
    fn surface(&self, layer: usize, product: u32, at: [f32; 2]) -> Option<Hit> {
        let place = &self.layers[layer].place;
        let t = self.touch(layer, product, at)?;
        let normal = place.transform_vector3(t.normal.into()).normalize();
        Some(Hit {
            point: place.transform_point3(t.point.into()).to_array(),
            normal: normal.to_array(),
        })
    }

    /// The same in the coordinates of the file.
    fn touch(&self, layer: usize, product: u32, at: [f32; 2]) -> Option<Touch> {
        let l = &self.layers[layer];
        let (from, dir) = self.ray(at)?;
        // In the coordinates of the file.
        let from = l.back.transform_point3(from).to_array();
        let dir = l.back.transform_vector3(dir);
        let dir = dir.normalize().to_array();
        self.body(layer, product).hit(from, dir)
    }

    /// The cube in the corner that shows how the view is turned. Clicking a side, an edge or a
    /// corner looks at the model from there; dragging it turns the view.
    fn view_cube(&mut self, ui: &mut egui::Ui, view: egui::Rect) -> Vec<egui::Shape> {
        const SIZE: f32 = cube::SIZE;
        if self.layers.is_empty() || view.width() < 3.0 * SIZE || view.height() < 2.0 * SIZE {
            return Vec::new();
        }
        let rect = cube::place(view);
        let resp = ui.interact(
            rect,
            ui.scope_id().with("view cube"),
            egui::Sense::click_and_drag(),
        );
        if resp.dragged_by(egui::PointerButton::Primary) {
            let d = resp.drag_delta();
            self.turning = None;
            let target = self.camera.target;
            self.camera.orbit(target, -d.x * 0.012, d.y * 0.012);
            self.dirty = true;
        }
        let ((right, up), fwd) = (self.camera.basis(), self.camera.forward());
        let turned = (right, up, fwd);
        let mouse = resp.hover_pos().filter(|_| !resp.dragged());
        let chosen = mouse.and_then(|m| cube::under(rect, turned, m));
        let light = self.light_background;
        let shapes = cube::draw(ui.ctx(), &mut self.names, rect, turned, chosen, light);
        if let (Some(from), true) = (chosen, resp.clicked()) {
            self.look_from(from.as_dvec3().to_array());
            ui.ctx().request_repaint();
        }
        if chosen.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        resp.on_hover_text_at_pointer("Click a side, an edge or a corner to look from there");
        shapes
    }

    /// Draws the measurements over a view that fills `rect`. `live`: also what the cursor is on
    /// and what is not finished yet.
    fn draw_measures(&self, painter: &egui::Painter, rect: egui::Rect, live: bool) {
        let vp = self.camera.view_proj(rect.width() / rect.height());
        let unit = self.space().unit;
        let clip = |p: [f64; 3]| (vp.as_dmat4() * DVec3::from(p).extend(1.0)).as_vec4();
        let near = self.camera.near();
        let screen = |q: Vec4| {
            egui::pos2(
                rect.min.x + (q.x / q.w + 1.0) * 0.5 * rect.width(),
                rect.min.y + (1.0 - q.y / q.w) * 0.5 * rect.height(),
            )
        };
        let spot = |p: [f64; 3]| Some(clip(p)).filter(|q| q.w > near).map(screen);
        // Without the part behind the eye.
        let ends = |e: [[f64; 3]; 2]| {
            let [a, b] = e.map(clip);
            let cut = a + (b - a) * ((near - a.w) / (b.w - a.w));
            match [a.w > near, b.w > near] {
                [false, false] => None,
                [true, false] => Some([screen(a), screen(cut)]),
                [false, true] => Some([screen(cut), screen(b)]),
                _ => Some([screen(a), screen(b)]),
            }
        };
        let white = egui::Color32::WHITE;
        let show = |f: &Feature, color: egui::Color32| {
            let line = |e: &[[f64; 3]; 2]| {
                if let Some(e) = ends(*e) {
                    painter.line_segment(e, egui::Stroke::new(6.0, white.gamma_multiply(0.7)));
                    painter.line_segment(e, egui::Stroke::new(3.5, color));
                }
            };
            let fill = |triangles: &[[[f64; 3]; 3]], one_sided: bool| {
                let mut mesh = egui::Mesh::default();
                let color = color.gamma_multiply(0.55);
                for t in triangles {
                    let q = t.map(clip);
                    let mut left = Vec::with_capacity(4);
                    for i in 0..3 {
                        let (a, b) = (q[i], q[(i + 1) % 3]);
                        if a.w > near {
                            left.push(screen(a));
                        }
                        if (a.w > near) != (b.w > near) {
                            left.push(screen(a + (b - a) * ((near - a.w) / (b.w - a.w))));
                        }
                    }
                    if left.len() < 3 {
                        continue;
                    }
                    let (u, v) = (left[1] - left[0], left[2] - left[0]);
                    // The far side of a tube, seen from the back.
                    if one_sided && u.x * v.y - u.y * v.x >= 0.0 {
                        continue;
                    }
                    let first = mesh.vertices.len() as u32;
                    left.iter().for_each(|p| mesh.colored_vertex(*p, color));
                    for k in 2..left.len() as u32 {
                        mesh.add_triangle(first, first + k - 1, first + k);
                    }
                }
                painter.add(mesh);
            };
            match &f.shape {
                Shape::Point(p) => {
                    if let Some(p) = spot(*p) {
                        let r = egui::Rect::from_center_size(p, egui::Vec2::splat(11.0));
                        let kind = egui::StrokeKind::Middle;
                        painter.rect_stroke(r, 0.0, egui::Stroke::new(4.5, white), kind);
                        painter.rect_stroke(r, 0.0, egui::Stroke::new(2.5, color), kind);
                    }
                }
                Shape::Line(e) => line(e),
                Shape::Curve(e) => e.iter().for_each(line),
                Shape::Flat { triangles, .. } => fill(triangles, false),
                Shape::Round(triangles) => fill(triangles, true),
            }
        };
        let label = |at: egui::Pos2, anchor: egui::Align2, text: String| {
            let font = egui::FontId::proportional(14.0);
            let text = painter.layout_no_wrap(text, font, egui::Color32::BLACK);
            let at = anchor.anchor_size(at, text.size());
            painter.rect_filled(at.expand(3.0), 3.0, egui::Color32::from_white_alpha(230));
            painter.galley(at.min, text, egui::Color32::BLACK);
        };
        let pink = egui::Color32::from_rgb(255, 70, 160);
        let blue = egui::Color32::from_rgb(0, 190, 255);
        if self.choosing && live {
            if let Some(t) = &self.hover {
                show(&t.feature, blue);
            }
            return;
        }
        let stretch = |a: [f64; 3], b: [f64; 3], color: egui::Color32| {
            if let Some(e) = ends([a, b]) {
                painter.line_segment(e, egui::Stroke::new(4.0, white));
                painter.line_segment(e, egui::Stroke::new(2.0, color));
            }
        };
        let dots = |points: &[[f64; 3]], color: egui::Color32| {
            for p in points.iter().filter_map(|p| spot(*p)) {
                painter.circle(p, 4.0, color, egui::Stroke::new(1.5, white));
            }
        };
        let measured = |m: &Measure, color: egui::Color32, named: bool| {
            let d = &m.distance;
            // Where the text goes.
            let mut middle = ends(d.ends).map(|[p, q]| p + (q - p) * 0.5);
            if m.place.is_some() {
                dots(&d.ends[..1], color);
                if let Some(at) = spot(d.ends[0]).filter(|_| named) {
                    let at = at + egui::vec2(10.0, -10.0);
                    label(at, egui::Align2::LEFT_BOTTOM, m.result(unit));
                }
                return;
            }
            if let Some(c) = m.corner {
                let at = DVec3::from(c);
                let [a, b] = d.ends.map(|e| DVec3::from(e) - at);
                let r = a.length().min(b.length()) * 0.3;
                let (x, turn) = (a.normalize_or_zero(), d.angle.unwrap_or(0.0).to_radians());
                let y = (b - x * b.dot(x)).try_normalize();
                let y = y.unwrap_or(x.any_orthonormal_vector());
                let arc = |k: usize| {
                    let t = turn * k as f64 / 24.0;
                    (at + (x * t.cos() + y * t.sin()) * r).to_array()
                };
                d.ends.iter().for_each(|e| stretch(c, *e, color));
                (0..24).for_each(|k| stretch(arc(k), arc(k + 1), color));
                dots(&[c, d.ends[0], d.ends[1]], color);
                middle = spot(arc(12));
            } else if let Way::Area(_) = d.way {
                // Without it nobody knows what the area is of.
                if named {
                    show(&m.a.feature, color.gamma_multiply(0.35));
                    middle = spot(d.ends[0]);
                }
            } else {
                for (end, beside) in d.ends.iter().zip(&d.beside) {
                    // The line or surface would go on to here.
                    if let Some(e) = beside.and_then(|b| ends([*end, b])) {
                        let stroke = egui::Stroke::new(1.5, color);
                        painter.extend(egui::Shape::dashed_line(&e, stroke, 6.0, 4.0));
                    }
                }
                stretch(d.ends[0], d.ends[1], color);
                dots(&d.ends, color);
            }
            if let Some(at) = middle.filter(|_| named) {
                label(at, egui::Align2::CENTER_CENTER, m.label(unit));
            }
        };
        // What the last one was measured between, until the next one starts.
        if let (Some(m), None, true) = (self.measures.last(), &self.measure_from, live) {
            if m.corner.is_none() && m.place.is_none() && !matches!(m.distance.way, Way::Area(_)) {
                show(&m.a.feature, pink.gamma_multiply(0.35));
                show(&m.b.feature, pink.gamma_multiply(0.35));
            }
        }
        for m in &self.measures {
            measured(m, pink, true);
        }
        if !live {
            return;
        }
        for t in [&self.measure_from, &self.measure_via]
            .into_iter()
            .flatten()
        {
            show(&t.feature, pink);
        }
        if let Some(t) = &self.hover {
            if let Some(of) = &t.of {
                show(of, blue.gamma_multiply(0.45));
            }
            show(&t.feature, blue);
            if let Some(m) = &self.preview {
                measured(m, blue, false);
            } else if let Some(a) = &self.measure_from {
                stretch(a.feature.at, t.feature.at, blue);
            }
            if let Some(([x, y], ..)) = self.hovered {
                let at = rect.min + (egui::vec2(x + 1.0, 1.0 - y) * 0.5) * rect.size();
                // Not under the cursor, and inside the view.
                let (side, dx) = if at.x > rect.max.x - 260.0 {
                    (egui::Align2::RIGHT_TOP, -14.0)
                } else {
                    (egui::Align2::LEFT_TOP, 16.0)
                };
                // The result goes here too: on a short distance the labels would overlap.
                let text = match &self.preview {
                    Some(m) => {
                        let what = match m.distance.way {
                            Way::Length => "Length",
                            Way::Diameter => "Diameter",
                            Way::Radius => "Radius",
                            Way::Area(_) => "Area",
                            Way::Angle => "Angle",
                            _ => "Distance",
                        };
                        format!("{}\n{what}  {}", t.text, m.label(unit))
                    }
                    None if self.find == Find::Place => {
                        let place = Measure::place(t.clone(), self.space());
                        format!("{}\n{}", t.text, place.result(unit))
                    }
                    None => t.text.clone(),
                };
                label(at + egui::vec2(dx, 18.0), side, text);
            }
        }
    }

    /// Draws the labels; those that would cover others are left out.
    fn draw_labels(&self, painter: &egui::Painter, rect: egui::Rect) {
        let vp = self.camera.view_proj(rect.width() / rect.height());
        let near = self.camera.near();
        let (mut taken, mut grid) = (Vec::new(), HashMap::new());
        let font = egui::FontId::proportional(self.label_size);
        let black = egui::Color32::BLACK;
        for l in &self.labels {
            let q = vp * l.at.extend(1.0);
            if q.w <= near {
                continue;
            }
            let at = egui::pos2(
                rect.min.x + (q.x / q.w + 1.0) * 0.5 * rect.width(),
                rect.min.y + (1.0 - q.y / q.w) * 0.5 * rect.height(),
            );
            if !rect.expand(100.0).contains(at) {
                continue;
            }
            let job = egui::text::LayoutJob {
                halign: egui::Align::Center,
                ..egui::text::LayoutJob::simple(l.text.clone(), font.clone(), black, 260.0)
            };
            let text = painter.layout_job(job);
            let r = egui::Rect::from_center_size(at, text.size() + egui::vec2(6.0, 2.0));
            if !super::labels::place(&mut taken, &mut grid, r) {
                continue;
            }
            let fill = match l.selected {
                true => egui::Color32::from_rgba_unmultiplied(170, 215, 255, 240),
                false => egui::Color32::from_white_alpha(225),
            };
            let line = egui::Stroke::new(0.7, egui::Color32::from_gray(90));
            painter.rect(r, 3.0, fill, line, egui::StrokeKind::Inside);
            painter.galley(egui::pos2(at.x, r.min.y + 1.0), text, black);
        }
    }

    pub fn states(&self) -> u64 {
        self.states
    }

    pub fn drawings(&self) -> u64 {
        self.drawings
    }

    /// Has the view not moved for a moment? Else looks again later.
    pub fn resting(&self, ctx: &egui::Context) -> bool {
        let left = 0.15 - (ctx.input(|i| i.time) - self.moved);
        if left > 0.0 || self.coarse || self.turning.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(left.max(0.02)));
            return false;
        }
        true
    }

    /// The elements that can be seen: a place in the middle of what is visible of each, and how
    /// many pixels that is.
    pub fn visible_places(&self) -> Vec<(Elem, Vec3, usize)> {
        let Some([w, h]) = self.size() else {
            return Vec::new();
        };
        let Some(pixels) = self.pick_pixels(0, 0, w, h) else {
            return Vec::new();
        };
        // Every other pixel is enough.
        let step = if w * h > 600_000 { 2 } else { 1 };
        let places = || {
            let rows = (0..h).step_by(step);
            rows.flat_map(move |y| (0..w).step_by(step).map(move |x| (x, y)))
        };
        let id = |(x, y): (u32, u32)| pixels[(y * w + x) as usize];
        #[derive(Default, Clone, Copy)]
        struct Seen {
            n: u32,
            sum: [u64; 2],
            best: f32,
            at: [u32; 2],
        }
        let mut seen: HashMap<u32, Seen> = HashMap::new();
        for p in places() {
            let k = id(p);
            if k != 0 {
                let s = seen.entry(k).or_default();
                s.n += 1;
                s.sum[0] += p.0 as u64;
                s.sum[1] += p.1 as u64;
                s.best = f32::MAX;
            }
        }
        seen.retain(|_, s| s.n >= 12);
        // The visible pixel nearest to the middle: the middle itself can be in a hole.
        for p in places() {
            if let Some(s) = seen.get_mut(&id(p)) {
                let mid = s.sum.map(|x| x as f32 / s.n as f32);
                let d = (p.0 as f32 - mid[0]).hypot(p.1 as f32 - mid[1]);
                if d < s.best {
                    (s.best, s.at) = (d, [p.0, p.1]);
                }
            }
        }
        let forward = self.camera.forward().as_dvec3();
        let out = seen.into_iter().filter_map(|(id, s)| {
            let (layer, product) = self.element(id - 1)?;
            let l = &self.layers[layer];
            let b = l.placed(*l.scene.product_bounds.get(product as usize)?);
            let mid = Vec3::from_slice(&b[..3]).midpoint(Vec3::from_slice(&b[3..]));
            let at = [
                (s.at[0] as f32 + 0.5) / w as f32 * 2.0 - 1.0,
                1.0 - (s.at[1] as f32 + 0.5) / h as f32 * 2.0,
            ];
            let (from, dir) = self.ray(at)?;
            // Never behind the eye: that can be the middle of something large.
            let ahead = from + dir * (self.camera.near() as f64 * 2.0);
            let mid = mid.as_dvec3();
            let mid = if (mid - ahead).dot(forward) > 0.0 {
                mid
            } else {
                ahead
            };
            let at = super::labels::on_ray(from, dir, forward, mid);
            let pixels = s.n as usize * step * step;
            Some(((l.key, product), at.as_vec3(), pixels))
        });
        out.collect()
    }

    /// What was drawn by hand, and the lines of a note.
    fn draw_ink(&self, painter: &egui::Painter, rect: egui::Rect) {
        let at = |p: [f32; 2]| {
            egui::pos2(
                rect.min.x + (p[0] + 1.0) * 0.5 * rect.width(),
                rect.min.y + (1.0 - p[1]) * 0.5 * rect.height(),
            )
        };
        // White around it, to be seen on every colour.
        let line = |points: Vec<egui::Pos2>| {
            for (w, c) in [(5.5, egui::Color32::WHITE), (3.0, INK)] {
                let stroke = egui::Stroke::new(w, c);
                painter.add(egui::Shape::line(points.clone(), stroke));
            }
        };
        for i in &self.ink {
            match i {
                Ink::Line(l) => line(l.iter().map(|p| at(*p)).collect()),
                Ink::Text(p, text) => {
                    let font = egui::FontId::proportional(20.0);
                    let g = painter.layout_no_wrap(text.clone(), font, INK);
                    let r = egui::Align2::LEFT_CENTER.anchor_size(at(*p), g.size());
                    painter.rect_filled(r.expand(4.0), 3.0, egui::Color32::WHITE);
                    painter.galley(r.min, g, INK);
                }
            }
        }
        let Some(vp) = self.view_proj() else { return };
        let near = self.camera.near();
        for [a, b] in &self.lines {
            let (da, db) = (self.camera.depth(*a) - near, self.camera.depth(*b) - near);
            if !self.camera.parallel && da.max(db) <= 0.0 {
                continue;
            }
            let cut = |a: Vec3, b: Vec3, da: f32, db: f32| match da > 0.0 || self.camera.parallel {
                true => a,
                false => a.lerp(b, (da / (da - db)).min(1.0) + 1e-3),
            };
            let ends = [cut(*a, *b, da, db), cut(*b, *a, db, da)].map(|p| {
                let q = vp * p.extend(1.0);
                at([q.x / q.w, q.y / q.w])
            });
            line(ends.to_vec());
        }
    }

    /// Starts or stops walking, from where the view is now.
    pub fn set_walking(&mut self, on: bool) {
        if on == self.walk.on || self.layers.is_empty() {
            return;
        }
        self.walk = Walk {
            on,
            on_floor: true,
            to: None,
        };
        // Near the eye to walk, further away to turn around something.
        let far = if on { 1.0 } else { 8.0 } / self.space().unit;
        let (eye, ahead) = (self.camera.eye(), self.camera.forward());
        self.camera.parallel = false;
        self.camera.dist = far as f32;
        self.camera.target = eye + ahead * self.camera.dist;
        self.turning = None;
        self.dirty = true;
    }

    /// Goes to stand on a place.
    pub fn walk_to(&mut self, floor: [f64; 3]) {
        let up = DVec3::Z * (EYES / self.space().unit);
        self.walk.to = Some(DVec3::from(floor) + up);
    }

    /// Where one can stand when this was clicked: the place itself, or the step that it is the
    /// front of.
    pub fn floor_at(&self, h: &Hit) -> Option<[f64; 3]> {
        if h.normal[2] > 0.7 {
            return Some(h.point);
        }
        let metre = 1.0 / self.space().unit;
        let n = DVec3::from(h.normal).with_z(0.0).normalize_or_zero();
        let inside = DVec3::from(h.point) - n * 0.1 * metre;
        let reach = 0.25 * metre;
        let z = self.floor_below(inside + DVec3::Z * reach, reach)?;
        Some(inside.with_z(z).to_array())
    }

    /// The level direction of view.
    fn ahead(&self) -> DVec3 {
        let yaw = self.camera.yaw as f64;
        -DVec3::new(yaw.cos(), yaw.sin(), 0.0)
    }

    /// The highest surface below a point, not more than `reach` down.
    fn floor_below(&self, p: DVec3, reach: f64) -> Option<f64> {
        let mut best: Option<f64> = None;
        for (k, l) in self.layers.iter().enumerate().filter(|l| l.1.visible) {
            let from = l.back.transform_point3(p);
            let dir = l.back.transform_vector3(DVec3::NEG_Z).normalize();
            let to = l.back.transform_point3(p - DVec3::Z * reach);
            let (lo, hi) = (from.min(to).as_vec3(), from.max(to).as_vec3());
            for (i, b) in l.scene.product_bounds.iter().enumerate() {
                let over = b[0] <= hi.x && b[3] >= lo.x && b[1] <= hi.y && b[4] >= lo.y;
                let over = over && b[2] <= hi.z && b[5] >= lo.z;
                if !over || l.hidden.get(i).copied().unwrap_or(true) {
                    continue;
                }
                let hit = self.body(k, i as u32).hit(from.to_array(), dir.to_array());
                if let Some(h) = hit {
                    let z = l.place.transform_point3(h.point.into()).z;
                    if z >= p.z - reach && best.is_none_or(|b| z > b) {
                        best = Some(z);
                    }
                }
            }
        }
        best
    }

    /// One moment of walking.
    fn step(&mut self, area: &egui::Response) {
        if !self.walk.on || self.frozen {
            return;
        }
        // The keys belong to the view, unless someone is typing.
        let ctx = area.ctx.clone();
        if ctx.memory(|m| m.focused()).is_none() || area.clicked() || area.drag_started() {
            area.request_focus();
        }
        let filter = egui::EventFilter {
            horizontal_arrows: true,
            vertical_arrows: true,
            escape: true,
            ..Default::default()
        };
        ctx.memory_mut(|m| m.set_focus_lock_filter(area.id, filter));
        if !area.has_focus() {
            return;
        }
        use egui::Key;
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            area.surrender_focus();
            self.set_walking(false);
            return;
        }
        let (dt, fast) = ctx.input(|i| (i.stable_dt.min(0.1) as f64, i.modifiers.shift));
        let down = |keys: &[Key]| ctx.input(|i| keys.iter().any(|k| i.key_down(*k)) as i32 as f64);
        // (On a French keyboard Z and Q are where W and A are on others.)
        let ahead = down(&[Key::ArrowUp, Key::W, Key::Z]) - down(&[Key::ArrowDown, Key::S]);
        let aside = down(&[Key::D]) - down(&[Key::A, Key::Q]);
        let turn = down(&[Key::ArrowLeft]) - down(&[Key::ArrowRight]);
        let rise = down(&[Key::PageUp]) - down(&[Key::PageDown]);
        let metre = 1.0 / self.space().unit;
        let start = self.camera.eye().as_dvec3();
        let mut eye = start;
        if turn != 0.0 {
            let p = self.camera.eye();
            self.camera.orbit(p, (turn * dt * 1.4) as f32, 0.0);
            self.dirty = true;
        }
        let front = self.ahead();
        let way = front * ahead + front.cross(DVec3::Z) * aside;
        let pace = PER_SECOND * metre * dt * if fast { 4.0 } else { 1.0 };
        let soft = 1.0 - (-dt * 9.0).exp();
        if way != DVec3::ZERO {
            self.walk.to = None;
            eye += way.normalize() * pace;
        }
        if rise != 0.0 {
            self.walk.to = None;
            self.walk.on_floor = false;
            eye.z += rise * pace;
        }
        if let Some(to) = self.walk.to {
            eye = eye.lerp(to, soft);
            // Eyes to the front.
            self.camera.pitch *= (1.0 - soft) as f32;
            self.dirty = true;
            if eye.distance(to) < 0.01 * metre {
                (eye, self.walk.to) = (to, None);
                self.walk.on_floor = true;
            }
        } else if self.walk.on_floor {
            let feet = eye.z - EYES * metre;
            let from = eye.with_z(feet + STEP * metre);
            // Not after every little turn of the head.
            let moved = eye != start || self.falling;
            let floor = moved
                .then(|| self.floor_below(from, (STEP + 4.0) * metre))
                .flatten();
            let left = floor.map_or(0.0, |z| z - feet);
            self.falling = left.abs() > 0.002 * metre;
            if self.falling {
                eye.z += left * soft;
            }
        }
        if eye != start {
            let c = &mut self.camera;
            c.target = eye.as_vec3() + c.forward() * c.dist;
            self.dirty = true;
        }
        if self.dirty || way != DVec3::ZERO || self.walk.to.is_some() || self.falling {
            ctx.request_repaint();
        }
    }

    /// Just in front of what is seen, for drawings that should be next to it.
    pub fn drawing_depth(&self) -> f64 {
        let all = self.visible_places();
        let depths = all.iter().map(|x| self.camera.depth(x.1));
        let nearest = depths.filter(|d| *d > 0.0).fold(f32::INFINITY, f32::min);
        match nearest.is_finite() {
            true => nearest as f64 * 0.98,
            false => self.camera.dist as f64,
        }
    }

    /// The point at a place in the picture, this far from the eye along the view.
    pub fn at_depth(&self, at: [f32; 2], depth: f64) -> Option<DVec3> {
        let (from, dir) = self.ray(at)?;
        let start = self.camera.depth(from.as_vec3()) as f64;
        Some(from + dir * (depth - start))
    }

    /// The ray through a place in the picture: where it starts, and its direction.
    fn ray(&self, at: [f32; 2]) -> Option<(DVec3, DVec3)> {
        let size = self.size()?;
        let (right, up) = self.camera.basis();
        let fwd = self.camera.forward();
        let h = self.camera.height_at(1.0) * 0.5;
        let w = h * size[0] as f32 / size[1] as f32;
        let aside = right * (at[0] * w) + up * (at[1] * h);
        let (from, dir) = if self.camera.parallel {
            let start = self.camera.eye() + aside + fwd * self.camera.range().0;
            (start, fwd)
        } else {
            (self.camera.eye(), fwd + aside)
        };
        Some((from.as_dvec3(), dir.as_dvec3()))
    }

    pub fn clear(&mut self) {
        self.layers.clear();
        self.scans.clear();
        self.lines.clear();
        self.ink.clear();
        self.frozen = false;
        self.walk.on = false;
        self.labels.clear();
        self.space = None;
        self.planes = Default::default();
        self.turning = None;
        self.measures.clear();
        self.cancel_measure();
        self.dirty = true;
    }

    /// Per-product colour and flags (see [`HIDDEN`], [`SELECTED`], [`FADED`]).
    pub fn set_state(&mut self, key: u64, state: &[u32]) {
        self.states += 1;
        let Some(l) = self.layers.iter_mut().find(|l| l.key == key) else {
            return;
        };
        l.hidden = state.iter().map(|s| s & HIDDEN != 0).collect();
        l.any_clear = state.iter().any(|s| s >> 26 != 0 && s & HIDDEN == 0);
        let all = l.scene.states(state);
        let kinds = |b: &Buffers| b.groups.kinds(&all, HIDDEN, FADED);
        l.kinds = [
            kinds(&l.scene.buffers),
            l.scene.more.as_ref().map(kinds).unwrap_or_default(),
        ];
        let bytes: &[u8] = bytemuck::cast_slice(&all);
        let fits = l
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
            l.bind_group = Some(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("ifc bg"),
                layout: &self.bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: l.globals.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: buf.as_entire_binding(),
                    },
                ],
            }));
            if let Some(d) = &mut l.drawn {
                d.set_states(&self.device, &self.drawn_pipe, &buf, self.states);
            }
            l.state_buf = Some(buf);
            l.state_version = self.states;
        }
        if let (Some(d), Some(b)) = (&mut l.drawn, &l.state_buf) {
            d.set_states(&self.device, &self.drawn_pipe, b, l.state_version);
        }
        if !bytes.is_empty() {
            self.queue
                .write_buffer(l.state_buf.as_ref().unwrap(), 0, bytes);
        }
        self.dirty = true;
    }

    pub fn fit(&mut self, b: [f32; 6]) {
        self.walk.on = false;
        self.camera.fit(b);
        self.dirty = true;
    }

    fn ensure_target(&mut self, size: [u32; 2]) {
        if self.size() == Some(size) {
            return;
        }
        let frame = self.post.frame(&self.device, size);
        let mut r = self.renderer.write();
        let linear = wgpu::FilterMode::Linear;
        let id = match &self.target {
            Some((_, id)) => {
                r.update_egui_texture_from_wgpu_texture(
                    &self.device,
                    &frame.result_view,
                    linear,
                    *id,
                );
                *id
            }
            None => r.register_native_texture(&self.device, &frame.result_view, linear),
        };
        drop(r);
        self.target = Some((frame, id));
        self.dirty = true;
    }

    /// Prepares drawing the part of a picture of size `full` that starts at `origin`.
    /// From the view's coordinates to a part of a picture: `size` pixels from `origin` on.
    fn part_of_view(&self, full: [u32; 2], origin: [u32; 2], size: [u32; 2]) -> Mat4 {
        let aspect = full[0] as f32 / full[1] as f32;
        let part = |k: usize| {
            let (f, o, s) = (full[k] as f32, origin[k] as f32, size[k] as f32);
            (f / s, (f - 2.0 * o) / s - 1.0)
        };
        let ((sx, tx), (sy, ty)) = (part(0), part(1));
        let tile = Mat4::from_cols(
            Vec4::new(sx, 0.0, 0.0, 0.0),
            Vec4::new(0.0, sy, 0.0, 0.0),
            Vec4::new(0.0, 0.0, 1.0, 0.0),
            Vec4::new(tx, -ty, 0.0, 1.0),
        );
        tile * self.camera.view_proj(aspect)
    }

    /// Prepares drawing with the matrix `view` into a picture that is `height` pixels high as a
    /// whole. Returns what to draw of each file, for elements of at least `detail` pixels.
    fn write_globals(&self, view: Mat4, height: u32, detail: f32) -> Vec<Eye> {
        let mut eyes = Vec::new();
        // For `nearer` in the shader.
        let shift = if self.camera.parallel {
            let (near, far) = self.camera.range();
            self.camera.dist / (far - near)
        } else {
            0.0
        };
        for l in &self.layers {
            let planes = l.cuts();
            // Light and eye in the coordinates of the file.
            let turned = |v: Vec3| l.back.transform_vector3(v.as_dvec3()).normalize().as_vec3();
            let eye = if self.camera.parallel {
                turned(-self.camera.forward()).extend(0.0)
            } else {
                let eye = self.camera.eye().as_dvec3();
                l.back.transform_point3(eye).as_vec3().extend(1.0)
            };
            let quality = if self.quality { 1.0 } else { 0.0 };
            let g = Globals {
                view_proj: (view * l.place.as_mat4()).to_cols_array_2d(),
                eye: eye.to_array(),
                sel: [0.15, 0.55, 1.0, 1.0],
                sun: turned(Vec3::new(0.35, 0.2, 0.9)).extend(quality).to_array(),
                up: turned(Vec3::Z).extend(shift).to_array(),
                base: [l.base, 0, 0, 0],
                planes,
            };
            self.queue
                .write_buffer(&l.globals, 0, bytemuck::bytes_of(&g));
            let c = &self.camera;
            let across = c.height_at(1.0) / l.place.x_axis.truncate().length() as f32;
            eyes.push(Eye::new(
                view * l.place.as_mat4(),
                l.slots
                    .iter()
                    .zip(planes)
                    .filter_map(|(s, p)| s.plane.map(|_| p.into())),
                height as f32 / across,
                detail,
            ));
        }
        eyes
    }

    fn draw(
        &self,
        layer: &Layer,
        pass: &mut wgpu::RenderPass<'_>,
        pipes: &Pipes,
        eye: &Eye,
        kinds: u8,
    ) {
        let Some(bg) = &layer.bind_group else {
            return;
        };
        pass.set_bind_group(0, bg, &[]);
        let scene = &layer.scene;
        let both = std::iter::once(&*scene.buffers).chain(&scene.more);
        for (b, of) in both.zip(&layer.kinds) {
            self.draw_buffers(b, of, pass, pipes, eye, kinds);
        }
    }

    fn draw_buffers(
        &self,
        scene: &Buffers,
        of: &[u8],
        pass: &mut wgpu::RenderPass<'_>,
        pipes: &Pipes,
        eye: &Eye,
        kinds: u8,
    ) {
        let (mut buffer, mut copies) = (u32::MAX, None);
        let mut triangles = 0;
        for d in scene.groups.seen(eye, of, kinds) {
            let inst = d.mesh != INLINE;
            if copies != Some(inst) {
                pass.set_pipeline(if inst { &pipes.inst } else { &pipes.inline });
                if let (true, Some(vb), Some(ib)) = (inst, &scene.shared_vb, &scene.shared_ib) {
                    pass.set_vertex_buffer(0, vb.slice(..));
                    pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                }
                (buffer, copies) = (u32::MAX, Some(inst));
            }
            if inst {
                if d.buffer != buffer {
                    pass.set_vertex_buffer(1, scene.instance_bufs[d.buffer as usize].slice(..));
                }
                let (first, n, base) = scene.shared[d.mesh as usize];
                pass.draw_indexed(first..first + n, base, d.first..d.first + d.count);
                triangles += n as usize / 3 * d.count as usize;
            } else {
                if d.buffer != buffer {
                    let (vb, ib) = &scene.inline[d.buffer as usize];
                    pass.set_vertex_buffer(0, vb.slice(..));
                    pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                }
                pass.draw_indexed(d.first..d.first + d.count, 0, 0..1);
                triangles += d.count as usize / 3;
            }
            buffer = d.buffer;
        }
        self.drawn.set(self.drawn.get() + triangles);
    }

    /// Draws the cut surfaces, or their outlines. Those of an earlier plane position are left out.
    fn draw_cuts<'p>(
        &'p self,
        layer: &'p Layer,
        pass: &mut wgpu::RenderPass<'p>,
        pipeline: &'p wgpu::RenderPipeline,
        lines: bool,
    ) {
        let Some(bg) = &layer.bind_group else { return };
        pass.set_bind_group(0, bg, &[]);
        pass.set_pipeline(pipeline);
        for s in &layer.slots {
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
    fn draw_all<'p>(
        &'p self,
        pass: &mut wgpu::RenderPass<'p>,
        pipes: &'p [Pipes; 2],
        eyes: &[Eye],
        kinds: u8,
    ) {
        let p = &pipes[self.sectioned() as usize];
        for (l, eye) in self.layers.iter().zip(eyes) {
            if !l.visible || (kinds == cull::CLEAR && !l.any_clear) {
                continue;
            }
            self.draw(l, pass, p, eye, kinds);
            if self.sectioned() {
                self.draw_cuts(l, pass, &p.cap, false);
            }
        }
    }

    /// Draws the view. While it moves, small elements may be left out to keep it smooth.
    fn render(&mut self, moving: bool) {
        let center = self.bounds();
        if center[0].is_finite() {
            let (a, b) = (
                Vec3::from_slice(&center[..3]),
                Vec3::from_slice(&center[3..]),
            );
            self.camera.extent = ((a + b) * 0.5, (b - a).length() * 0.5);
        }
        if let Some((f, _)) = &self.target {
            let detail = if moving {
                self.pace.detail()
            } else {
                self.full_detail
            };
            let start = std::time::Instant::now();
            let share = match moving {
                true => self.share,
                false => 1.0,
            };
            let scale = self.points;
            self.render_to(
                f,
                f.size,
                [0, 0],
                self.light_background,
                detail,
                (share, scale),
            );
            self.coarse = detail > self.full_detail || share < 1.0;
            if moving {
                // Wait for the graphics card, to know how long it takes.
                self.device.poll(wgpu::PollType::wait_indefinitely()).ok();
                let seconds = start.elapsed().as_secs_f32();
                self.pace.took(seconds, self.drawn.get());
                if self.scans.iter().any(|s| s.visible) {
                    let k = match seconds {
                        s if s > 0.040 => (0.030 / s).max(0.05),
                        s if s < 0.016 => 1.25,
                        _ => 1.0,
                    };
                    self.share = (self.share * k).clamp(0.02, 1.0);
                }
            }
        }
    }

    /// Draws the part of a picture of size `full` that starts at `origin`.
    fn render_to(
        &self,
        t: &post::Frame,
        full: [u32; 2],
        origin: [u32; 2],
        white: bool,
        detail: f32,
        // Of the point clouds: how much to draw, and pixels for one on the screen.
        (share, scale): (f32, f32),
    ) {
        self.drawn.set(0);
        let view = self.part_of_view(full, origin, t.size);
        let eyes = self.write_globals(view, full[1], detail);
        let scans = || self.scans.iter().filter(|s| s.visible);
        for s in scans() {
            s.prepare(&self.queue, view, t.size, scale, &self.planes);
        }
        self.prepare_lines(view, t.size, scale, 1.0);
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ifc color"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &t.msaa,
                    depth_slice: None,
                    resolve_target: Some(&t.resolve),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(if white {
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
                        store: if self.quality {
                            wgpu::StoreOp::Store
                        } else {
                            wgpu::StoreOp::Discard
                        },
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            self.draw_all(&mut pass, &self.solid, &eyes, cull::SOLID);
            if self.sectioned() {
                for l in self.layers.iter().filter(|l| l.visible) {
                    self.draw_cuts(l, &mut pass, &self.cap_line, true);
                }
            }
            for s in scans() {
                s.draw(&mut pass, &self.scan_pipe, share);
            }
            self.draw_all(&mut pass, &self.clear_depth, &eyes, cull::CLEAR);
            self.draw_all(&mut pass, &self.clear_color, &eyes, cull::CLEAR);
            for (_, d) in self.shown_drawn() {
                d.draw(&mut pass, &self.drawn_pipe, false);
            }
            for (_, a) in self.shown_axes() {
                a.draw(&mut pass, &self.axes_pipe);
            }
        }
        let c = &self.camera;
        let half = c.height_at(1.0) * 0.5 / if c.parallel { c.dist } else { 1.0 };
        let (near, far) = if c.parallel {
            c.range()
        } else {
            (c.near(), 0.0)
        };
        let params = post::Params {
            full: full.map(|x| x as f32),
            origin: origin.map(|x| x as f32),
            half: [half * full[0] as f32 / full[1] as f32, half],
            near,
            far,
            dist: c.dist,
            parallel: c.parallel as u32,
            effects: self.quality as u32,
            step: (full[1] as f32 / 1200.0).round().max(1.0) as i32,
        };
        self.post.run(&self.queue, &mut enc, t, params);
        self.queue.submit([enc.finish()]);
    }

    /// The view as a picture of any size: red, green and blue of each pixel, row by row. Drawn in
    /// tiles, so large ones need little memory on the graphics card.
    pub fn picture(&self, size: [u32; 2], white: bool, with: With) -> Result<Vec<u8>, String> {
        let mut over = (with != With::default()).then(|| Over::new(&self.device));
        const TILE: u32 = 2048;
        let margin = if self.quality {
            post::margin(size[1])
        } else {
            0
        };
        let inner = TILE - 2 * margin.min(TILE / 4);
        let [w, h] = size;
        let mut out = vec![0; w as usize * h as usize * 3];
        let mut frame: Option<post::Frame> = None;
        for y in (0..h).step_by(inner as usize) {
            for x in (0..w).step_by(inner as usize) {
                let start = [x.saturating_sub(margin), y.saturating_sub(margin)];
                let want = [(w - start[0]).min(TILE), (h - start[1]).min(TILE)];
                let f = match frame.take().filter(|f| f.size == want) {
                    Some(f) => f,
                    None => self.post.frame(&self.device, want),
                };
                // Points as large as on the screen, seen from as far away.
                let on_screen = self.size().map_or(size[1], |s| s[1]);
                let scale = self.points * size[1] as f32 / on_screen.max(1) as f32;
                self.render_to(&f, size, start, white, self.full_detail, (1.0, scale));
                if let Some(o) = &mut over {
                    self.draw_over(o, &f, size, start, with);
                }
                let from = [x - start[0], y - start[1]];
                let part = [inner.min(w - x), inner.min(h - y)];
                let pixels = self
                    .read(&f.result, from, part)
                    .ok_or("the graphics card did not return the picture")?;
                for (r, line) in pixels.chunks_exact(part[0] as usize * 4).enumerate() {
                    let at = ((y as usize + r) * w as usize + x as usize) * 3;
                    let to = &mut out[at..at + part[0] as usize * 3];
                    for (a, b) in to.chunks_exact_mut(3).zip(line.chunks_exact(4)) {
                        a.copy_from_slice(&b[..3]);
                    }
                }
                frame = Some(f);
            }
        }
        Ok(out)
    }

    /// Draws the measurements on the part of a picture of size `full` that starts at `start`.
    fn draw_over(
        &self,
        over: &mut Over,
        f: &post::Frame,
        full: [u32; 2],
        start: [u32; 2],
        with: With,
    ) {
        // Lines and texts as large as on the screen, compared to the model.
        let width = self.size().map_or(full[0], |s| s[0]);
        let points = self.points * full[0] as f32 / width as f32;
        let size = |s: [u32; 2]| egui::vec2(s[0] as f32, s[1] as f32) / points;
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, size(f.size));
        let view = egui::Rect::from_min_size(egui::Pos2::ZERO - size(start), size(full));
        let mut input = egui::RawInput {
            screen_rect: Some(rect),
            ..Default::default()
        };
        let window = input.viewports.entry(input.viewport_id).or_default();
        window.native_pixels_per_point = Some(points);
        let out = over.ctx.run_ui(input, |ui| {
            let layer = egui::LayerId::background();
            let painter = egui::Painter::new(ui.ctx().clone(), layer, rect);
            if with.axes {
                self.draw_axis_names(&painter, view);
            }
            if with.labels {
                self.draw_labels(&painter, view);
            }
            if with.measures {
                self.draw_measures(&painter, view, false);
            }
            if with.ink {
                self.draw_ink(&painter, view);
            }
        });
        let r = &mut over.renderer;
        for (id, images) in &out.textures_delta.set {
            for image in images {
                r.update_texture(&self.device, &self.queue, *id, image);
            }
        }
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: f.size,
            pixels_per_point: points,
        };
        let shapes = over.ctx.tessellate(out.shapes, points);
        let mut enc = self.device.create_command_encoder(&Default::default());
        let mut work = r.update_buffers(&self.device, &self.queue, &mut enc, &shapes, &screen);
        {
            let pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("measurements"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &f.result_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            r.render(&mut pass.forget_lifetime(), &shapes, &screen);
        }
        work.push(enc.finish());
        self.queue.submit(work);
    }

    /// Reads part of a texture with 4 bytes per pixel.
    fn read(&self, texture: &wgpu::Texture, from: [u32; 2], size: [u32; 2]) -> Option<Vec<u8>> {
        let row = (size[0] * 4).div_ceil(256) * 256;
        let out = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("read"),
            size: row as u64 * size[1] as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: from[0],
                    y: from[1],
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &out,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(size[1]),
                },
            },
            wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit([enc.finish()]);
        out.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        self.device.poll(wgpu::PollType::wait_indefinitely()).ok()?;
        let data = out.slice(..).get_mapped_range().ok()?;
        let lines = data.chunks_exact(row as usize);
        Some(
            lines
                .flat_map(|l| &l[..size[0] as usize * 4])
                .copied()
                .collect(),
        )
    }

    /// Renders element ids and returns the product under pixel (x, y).
    fn pick(&self, x: u32, y: u32) -> Option<Elem> {
        let id = self
            .pick_pixels(x, y, x + 1, y + 1)?
            .first()?
            .checked_sub(1)?;
        let (layer, product) = self.element(id)?;
        Some((self.layers[layer].key, product))
    }

    /// The same for a click: also annotations count.
    fn pick_drawn(&self, x: u32, y: u32) -> Option<Elem> {
        self.pick_region(x, y, x + 1, y + 1)?.into_iter().next()
    }

    /// The current view-projection matrix (None before the first frame).
    pub fn view_proj(&self) -> Option<Mat4> {
        let size = self.size()?;
        Some(self.camera.view_proj(size[0] as f32 / size[1] as f32))
    }

    /// The same for points in the coordinates of a file.
    pub fn view_proj_of(&self, key: u64) -> Option<Mat4> {
        Some(self.view_proj()? * self.layer(key)?.place.as_mat4())
    }

    /// Renders element ids and returns the distinct products visible in pixels
    /// x0..x1, y0..y1. Annotations count too.
    fn pick_region(&self, x0: u32, y0: u32, x1: u32, y1: u32) -> Option<Vec<Elem>> {
        let mut seen = std::collections::HashSet::new();
        for v in self.pick_all(x0, y0, x1, y1, true)? {
            if v != 0 {
                seen.insert(v - 1);
            }
        }
        let elem = |id: u32| {
            let (layer, product) = self.element(id)?;
            Some((self.layers[layer].key, product))
        };
        Some(seen.into_iter().filter_map(elem).collect())
    }

    /// The same per pixel, row by row: 0 for the background, else product + 1.
    fn pick_pixels(&self, x0: u32, y0: u32, x1: u32, y1: u32) -> Option<Vec<u32>> {
        self.pick_all(x0, y0, x1, y1, false)
    }

    /// `drawn`: annotations too.
    fn pick_all(&self, x0: u32, y0: u32, x1: u32, y1: u32, drawn: bool) -> Option<Vec<u32>> {
        let [w, h] = self.size()?;
        let (x0, y0) = (x0.min(w), y0.min(h));
        let (x1, y1) = (x1.min(w), y1.min(h));
        if x1 <= x0 || y1 <= y0 {
            return Some(Vec::new());
        }
        let (rw, rh) = (x1 - x0, y1 - y0);
        // Only this part is drawn.
        let view = self.part_of_view([w, h], [x0, y0], [rw, rh]);
        let eyes = self.write_globals(view, h, self.full_detail);
        let mk = |format, usage| {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("pick"),
                size: wgpu::Extent3d {
                    width: rw,
                    height: rh,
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
            self.draw_all(&mut pass, &self.ids, &eyes, cull::SOLID | cull::CLEAR);
            if drawn {
                // Thin lines are easier to hit when they are wide.
                self.prepare_lines(view, [rw, rh], self.points, 4.0);
                for (_, d) in self.shown_drawn() {
                    d.draw(&mut pass, &self.drawn_pipe, true);
                }
            }
        }
        self.queue.submit([enc.finish()]);
        let bytes = self.read(&ids, [0, 0], [rw, rh])?;
        let id = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        Some(bytes.chunks_exact(4).map(id).collect())
    }

    /// Draws the 3D view into `ui` and handles camera input. Returns a pick event on click.
    pub fn ui(&mut self, ui: &mut egui::Ui) -> Option<ViewEvent> {
        let rect = ui.available_rect_before_wrap();
        let ppp = ui.ctx().pixels_per_point();
        let size = [
            ((rect.width() * ppp) as u32).max(1),
            ((rect.height() * ppp) as u32).max(1),
        ];
        self.ensure_target(size);
        let before = self.camera;
        let resp = ui.allocate_rect(rect, egui::Sense::click_and_drag());
        self.area = Some(resp.clone());
        // Without a response to the mouse nothing below moves.
        let resp = match self.frozen {
            true => ui.interact(
                egui::Rect::NOTHING,
                ui.scope_id().with("still"),
                egui::Sense::hover(),
            ),
            false => resp,
        };

        self.step(&resp);

        // Camera input.
        let delta = resp.drag_delta();
        let mut event = None;
        let mut preview = None;
        let boxing = self.box_mode
            && !self.walk.on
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
        } else if self.walk.on {
            // Looking around: what is seen goes along with the mouse.
            if delta != egui::Vec2::ZERO {
                let (eye, s) = (self.camera.eye(), self.camera.fov / rect.height().max(1.0));
                self.camera
                    .orbit(eye, delta.x * s * 1.5, -delta.y * s * 1.5);
                self.dirty = true;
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
                self.turning = None;
                if let Some(p) = self.pivot {
                    self.camera.focus_on(p);
                }
            }
            let p = self.pivot.unwrap_or(self.camera.target);
            if delta != egui::Vec2::ZERO {
                self.camera.orbit(p, -delta.x * 0.008, delta.y * 0.008);
                self.dirty = true;
            }
        } else if resp.dragged_by(egui::PointerButton::Secondary)
            || resp.dragged_by(egui::PointerButton::Middle)
            || (resp.dragged_by(egui::PointerButton::Primary) && ui.input(|i| i.modifiers.shift))
        {
            let (right, up) = self.camera.basis();
            let scale = self.camera.height_at(self.camera.dist) / rect.height().max(1.0);
            if delta != egui::Vec2::ZERO {
                self.camera.target += (-right * delta.x + up * delta.y) * scale;
                self.dirty = true;
            }
        }
        if resp.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll != 0.0 && self.walk.on {
                let ahead = self.ahead() * (scroll as f64 * 0.01 / self.space().unit);
                self.camera.target += ahead.as_vec3();
                self.walk.to = None;
                self.dirty = true;
            } else if scroll != 0.0 {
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
                    product: self.pick_drawn(x, y),
                    add,
                    at: [
                        (pos.x - rect.min.x) / rect.width() * 2.0 - 1.0,
                        1.0 - (pos.y - rect.min.y) / rect.height() * 2.0,
                    ],
                });
            }
        }

        if resp.secondary_clicked() {
            if let Some(pos) = resp.interact_pointer_pos() {
                let x = ((pos.x - rect.min.x) * ppp) as u32;
                let y = ((pos.y - rect.min.y) * ppp) as u32;
                let product = self.pick_drawn(x, y);
                event = Some(ViewEvent::Menu { product });
            }
        }
        let cube = self.view_cube(ui, rect);
        self.turn(ui.ctx());
        self.update_cuts(ui.ctx());
        let drawn = self.dirty;
        if self.dirty && self.layers.iter().any(|l| l.bind_group.is_some()) {
            let now = ui.input(|i| i.time);
            let moving = self.camera != before;
            if moving {
                self.moved = now;
            }
            self.render(moving);
            self.drawings += 1;
            self.dirty = false;
        }
        if self.coarse {
            // Everything again, as soon as the view rests.
            let rest = 0.15 - (ui.input(|i| i.time) - self.moved);
            if rest <= 0.0 {
                self.dirty = true;
                ui.ctx().request_repaint();
            } else {
                let wait = std::time::Duration::from_secs_f64(rest);
                ui.ctx().request_repaint_after(wait);
            }
        }
        if let Some((_, id)) = &self.target {
            if !self.layers.is_empty() {
                ui.painter().image(
                    *id,
                    rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
            }
        }
        ui.painter().extend(cube);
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
        self.points = ppp;
        if self.shown_axes().next().is_some() {
            self.draw_axis_names(&ui.painter().with_clip_rect(rect), rect);
        }
        if !self.labels.is_empty() {
            self.draw_labels(&ui.painter().with_clip_rect(rect), rect);
        }
        if !self.lines.is_empty() || !self.ink.is_empty() {
            self.draw_ink(&ui.painter().with_clip_rect(rect), rect);
        }
        if self.measuring || self.choosing {
            // Corners and lines within 12 points of the cursor attract it.
            let turned = self.camera != before;
            let at = resp.hover_pos().filter(|_| !turned && !self.coarse);
            let at = at.map(|p| {
                [
                    (p.x - rect.min.x) / rect.width() * 2.0 - 1.0,
                    1.0 - (p.y - rect.min.y) / rect.height() * 2.0,
                ]
            });
            if drawn {
                self.hovered = None;
            }
            self.update_hover(at, REACH * ppp);
            self.draw_measures(&ui.painter().with_clip_rect(rect), rect, true);
        } else {
            self.update_hover(None, 0.0);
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

/// Is a point inside a convex shape?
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
        turned(&mut c);
        // The same in a parallel view.
        let mut c = Camera {
            target: Vec3::new(10.0, 20.0, 5.0),
            dist: 50.0,
            parallel: true,
            ..Default::default()
        };
        turned(&mut c);
    }

    fn turned(c: &mut Camera) {
        let p = Vec3::new(14.0, 13.0, 9.0);
        let at = |c: &Camera| {
            let q = c.view_proj(1.5) * p.extend(1.0);
            assert!(q.z > 0.0 && q.z < q.w);
            [q.x / q.w, q.y / q.w]
        };
        let before = at(c);
        let near = |a: [f32; 2]| (a[0] - before[0]).abs() + (a[1] - before[1]).abs() < 1e-4;
        c.focus_on(p);
        assert!(near(at(c)));
        for _ in 0..200 {
            c.orbit(p, 0.03, 0.01);
        }
        assert!(near(at(c)), "{before:?} {:?}", at(c));
        assert!(c.pitch == FRAC_PI_2 && c.yaw > 3.0);
    }

    #[test]
    fn placing_a_file() {
        // The view is in millimetres, the other file in metres.
        let space = Space {
            unit: 0.001,
            origin: [5000.0, 0.0, 0.0],
        };
        let same = Position::default().matrix(space, 0.001, [5000.0, 0.0, 0.0]);
        assert_eq!(same, DMat4::IDENTITY);
        let p = Position {
            at: [10.0, 0.0, 1.0],
            turn: [0.0, 0.0, 90.0],
        };
        let m = p.matrix(space, 1.0, [100.0, 0.0, 0.0]);
        // 101 m along X in the file: 101 m along Y after turning, then moved.
        let q = m.transform_point3(DVec3::new(1.0, 0.0, 0.0));
        assert_eq!(q.to_array(), [5000.0, 101_000.0, 1000.0]);
        // X first, then Z: Y goes to Z, which stays.
        let p = Position {
            at: [0.0; 3],
            turn: [90.0, 0.0, 90.0],
        };
        let m = p.matrix(
            Space {
                unit: 1.0,
                origin: [0.0; 3],
            },
            1.0,
            [0.0; 3],
        );
        assert_eq!(m.transform_point3(DVec3::Y).to_array(), [0.0, 0.0, 1.0]);
        assert_eq!(m.transform_point3(DVec3::X).to_array(), [0.0, 1.0, 0.0]);
    }

    #[test]
    fn measurements_are_kept() {
        let space = Space {
            unit: 0.001,
            origin: [1000.0, 0.0, 500.0],
        };
        let t = |p| Target::new("Corner", Feature::point(p), None, 1.0);
        let m = Measure::new(t([0.0, 0.0, 0.0]), t([30.0, 40.0, 7.0]));
        let same = |m: &Measure| {
            let r = Measure::restore(&m.save(space), space);
            assert_eq!(r.what(), m.what());
            assert_eq!(r.result(0.001), m.result(0.001));
        };
        same(&m);
        let h = m.clone().along(Along::Horizontal);
        assert_eq!(h.result(0.001), "50 mm");
        same(&h);
        let v = m.along(Along::Vertical);
        assert_eq!(v.result(0.001), "7 mm");
        same(&v);
        let p = Measure::place(t([2.0, 0.0, 0.0]), space);
        assert_eq!(p.result(0.001), "X 1.002  Y 0.000  Z 0.500 m");
        same(&p);
    }

    #[test]
    fn measurements_on_a_drawing() {
        use ifc_core::dims::Dim;
        let space = Space {
            origin: [1000.0, 0.0, 0.0],
            unit: 0.001,
        };
        let t = |p: [f64; 3]| Target {
            name: "Corner",
            feature: Feature::point(p),
            of: None,
            text: String::new(),
        };
        let m = Measure::new(t([0.0, 0.0, 0.0]), t([3000.0, 4000.0, 0.5]));
        // From above.
        let Some(Dim::Distance { ends, text }) = m.on_drawing(space, DVec3::X, DVec3::Y) else {
            panic!()
        };
        assert_eq!(text, "5000");
        assert!(ends[0].distance(glam::DVec2::new(1.0, 0.0)) < 1e-9);
        assert!(ends[1].distance(glam::DVec2::new(4.0, 4.0)) < 1e-9);
        assert_eq!(m.way(space), Some([3.0, 4.0, 0.0005]));
        // From the front it would be 3 m long.
        assert_eq!(m.on_drawing(space, DVec3::X, DVec3::Z), None);
        // Only the horizontal part of a slope.
        let slope = || Measure::new(t([0.0, 0.0, 0.0]), t([3000.0, 0.0, 2000.0]));
        assert_eq!(slope().on_drawing(space, DVec3::X, DVec3::Y), None);
        let flat = slope().along(Along::Horizontal);
        let d = flat.on_drawing(space, DVec3::X, DVec3::Y);
        assert!(matches!(d, Some(Dim::Distance { text, .. }) if text == "3000"));
    }

    #[test]
    fn lengths_and_gaps() {
        assert_eq!(length_text(0.0125), "12.5 mm");
        assert_eq!(length_text(-1.2), "-1,200 mm");
        assert_eq!(length_text(12.3456), "12,345.6 mm (12.35 m)");
        assert_eq!(length_text(-0.000001), "0 mm");
        assert_eq!(angle_text(90.0), "90°");
        assert_eq!(angle_text(12.504), "12.5°");
    }

    #[test]
    fn shader_is_valid() {
        use wgpu::naga;
        let m = naga::front::wgsl::parse_str(SHADER).unwrap_or_else(|e| panic!("{e:?}"));
        naga::valid::Validator::new(Default::default(), Default::default())
            .validate(&m)
            .unwrap();
        assert_eq!(std::mem::size_of::<Globals>(), 144 + 16 * MAX_PLANES);
    }

    /// A view without a window, or None on a computer that cannot draw.
    fn view(size: [u32; 2]) -> Option<Viewer> {
        let mut d = wgpu::InstanceDescriptor::new_without_display_handle();
        d.backends = wgpu::Backends::PRIMARY;
        let instance = wgpu::Instance::new(d);
        let wait = wgpu::PollType::wait_indefinitely();
        let adapter = ready(instance.request_adapter(&Default::default()))?.ok()?;
        let limits = adapter.limits();
        let (device, queue) = ready(adapter.request_device(&wgpu::DeviceDescriptor {
            required_limits: limits,
            ..Default::default()
        }))?
        .ok()?;
        device.poll(wait).ok()?;
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let renderer = egui_wgpu::Renderer::new(&device, format, Default::default());
        let mut v = Viewer::new(&egui_wgpu::RenderState {
            adapter,
            available_adapters: Vec::new(),
            instance,
            device,
            queue,
            target_format: format,
            renderer: Arc::new(egui::mutex::RwLock::new(renderer)),
        });
        v.ensure_target(size);
        Some(v)
    }

    /// The result of something that does not really have to wait.
    fn ready<T>(f: impl std::future::Future<Output = T>) -> Option<T> {
        let mut f = std::pin::pin!(f);
        let mut c = std::task::Context::from_waker(std::task::Waker::noop());
        for _ in 0..1000 {
            if let std::task::Poll::Ready(x) = f.as_mut().poll(&mut c) {
                return Some(x);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        None
    }

    fn block(from: [f32; 3], to: [f32; 3], parts: usize) -> MeshF {
        let mut m = MeshF::default();
        for p in 0..parts {
            let z = |t: f32| from[2] + (to[2] - from[2]) * (p as f32 + t) / parts as f32;
            let first = m.positions.len() as u32;
            for c in 0..8 {
                let x = if c & 1 == 0 { from[0] } else { to[0] };
                let y = if c & 2 == 0 { from[1] } else { to[1] };
                m.positions
                    .push([x, y, z(if c & 4 == 0 { 0.0 } else { 0.9 })]);
            }
            for f in [
                [0, 1, 3, 2],
                [4, 6, 7, 5],
                [0, 4, 5, 1],
                [2, 3, 7, 6],
                [0, 2, 6, 4],
                [1, 5, 7, 3],
            ] {
                m.indices
                    .extend([f[0], f[1], f[2], f[0], f[2], f[3]].map(|i: u32| first + i));
            }
        }
        m
    }

    /// `n` × `n` × 10 rooms, each with slabs, columns and small things; some of them are copies.
    fn rooms(n: usize) -> Geometry {
        use ifc_core::geometry::Instance;
        let mut g = Geometry {
            unit: 1.0,
            shared: vec![
                block([0.0; 3], [0.05, 0.05, 0.1], 4).into(),
                block([0.0; 3], [0.6, 0.6, 0.7], 6).into(),
                // Only used once.
                block([0.0; 3], [2.0, 2.0, 9.0], 3).into(),
            ],
            ..Default::default()
        };
        let mut add = |b: [f32; 6]| {
            g.product_bounds.push(b);
            g.bounds = if g.product_bounds.len() == 1 {
                b
            } else {
                join(g.bounds, b)
            };
            g.product_bounds.len() as u32 - 1
        };
        let mut copies = [vec![], vec![], vec![]];
        for i in 0..n * n * 10 {
            let at = [
                (i % n) as f32 * 5.0,
                (i / n % n) as f32 * 5.0,
                (i / n / n) as f32 * 3.0,
            ];
            let mut own = |a: [f32; 3], b: [f32; 3], parts| {
                let (a, b): ([f32; 3], [f32; 3]) = (
                    std::array::from_fn(|k| at[k] + a[k]),
                    std::array::from_fn(|k| at[k] + b[k]),
                );
                let id = add([a[0], a[1], a[2], b[0], b[1], b[2]]);
                g.inline.push((id, block(a, b, parts).into()));
            };
            own([0.0, 0.0, -0.2], [4.9, 4.9, 0.0], 1);
            own([0.0; 3], [0.3, 0.3, 2.8], 4);
            for k in 0..6 {
                let x = 1.0 + 0.5 * k as f32;
                own([x, 0.1, 2.5], [x + 0.04, 0.14, 2.7], 8);
            }
            for (kind, x) in [(0, 1.0), (0, 2.0), (0, 3.0), (1, 2.5)] {
                let t = [at[0] + x, at[1] + 2.0, at[2]];
                let id = add([t[0], t[1], t[2], t[0] + 0.6, t[1] + 0.6, t[2] + 0.7]);
                copies[kind].push(copy(kind, id, t));
            }
        }
        let id = add([-4.0, -4.0, 0.0, -2.0, -2.0, 9.0]);
        copies[2].push(copy(2, id, [-4.0, -4.0, 0.0]));
        fn copy(kind: usize, product: u32, t: [f32; 3]) -> Instance {
            let row = |k: usize| {
                std::array::from_fn(|j| if j == 3 { t[k] } else { (j == k) as u8 as f32 })
            };
            Instance {
                shared: kind as u32,
                product,
                rows: [row(0), row(1), row(2)],
            }
        }
        g.instances = copies.concat();
        g.products_with_geometry = g.product_bounds.len();
        g
    }

    /// A flat square of points, 4 × 4 m, standing at `y` = 0 around the zero point of the scan.
    fn wall_scan(n: usize) -> Cloud {
        let points = (0..n * n).map(|i| {
            // (In no order, as they are after reading.)
            let i = i * 7919 % (n * n);
            let at = |k: usize| (k as f32 + 0.5) / n as f32 * 4.0 - 2.0;
            ifc_core::cloud::Point {
                at: [at(i % n), 0.0, at(i / n)],
                rgb: [255, 0, 0],
                light: 90,
            }
        });
        Cloud {
            origin: [500.0, 0.0, 0.0],
            points: points.collect(),
            total: (n * n) as u64,
            has_color: true,
            has_light: true,
            bounds: [-2.0, 0.0, -2.0, 2.0, 0.0, 2.0],
        }
    }

    #[test]
    fn axes_are_drawn_and_cut() {
        let size = [300, 200];
        let Some(mut v) = view(size) else {
            println!("skipped: nothing to draw with");
            return;
        };
        let scene = GpuScene::upload(&v.device, rooms(2));
        let state = vec![0x808080; scene.product_bounds.len()];
        v.add_layer(1, scene, Position::default());
        v.set_state(1, &state);
        let b = v.bounds();
        let middle = [0, 1, 2].map(|k| (b[k] + b[k + 3]) * 0.5);
        let line = |z: f32| axes::Line {
            road: true,
            name: "R".into(),
            points: vec![
                Vec3::new(b[0] - 500.0, middle[1], z),
                Vec3::new(b[3] + 500.0, middle[1], z),
            ],
        };
        let pink = |v: &mut Viewer| {
            v.render(false);
            let f = &v.target.as_ref().unwrap().0;
            let all = v.read(&f.result, [0, 0], size).unwrap();
            let pink = all.chunks_exact(4);
            pink.filter(|c| c[0] > 180 && c[1] < 90 && c[2] > 110)
                .count()
        };
        // (In the parallel view, the ends of the line are outside of the depth of the picture.)
        for parallel in [false, true] {
            v.set_parallel(parallel);
            v.camera.target = Vec3::from(middle);
            (v.camera.yaw, v.camera.pitch) = (0.6, 1.4);
            // Above the model, in the middle of the picture.
            v.set_axes(1, vec![line(b[5] + 0.5)]);
            assert!(v.has_axes());
            v.set_axes_shown(false);
            assert_eq!(pink(&mut v), 0);
            v.set_axes_shown(true);
            // It goes on past both sides of the picture, also behind the eye.
            let all = pink(&mut v);
            assert!(all > 400, "{all}");
            // A saved picture has the line, and the names if asked for.
            let mut with = With::default();
            let plain = v.picture([600, 400], true, with).unwrap();
            with.axes = true;
            let named = v.picture([600, 400], true, with).unwrap();
            let pinks = plain.chunks_exact(3);
            let pinks = pinks.filter(|c| c[0] > 180 && c[1] < 90 && c[2] > 110);
            assert!(pinks.count() > 400);
            let other = plain.chunks_exact(3).zip(named.chunks_exact(3));
            let other = other.filter(|(a, b)| a != b).count();
            assert!((50..5000).contains(&other), "{other}");
            // Half of it cut away.
            let mut planes = [None; MAX_PLANES];
            planes[0] = Some(Plane {
                normal: [1.0, 0.0, 0.0],
                pos: middle[0] as f64,
            });
            v.set_planes(planes);
            let half = pink(&mut v);
            assert!(half > all / 5 && half < all * 4 / 5, "{half} of {all}");
            v.set_planes([None; MAX_PLANES]);
            // Behind the model it is faint, and none is left when the file has none.
            v.set_axes(1, vec![line(b[2] - 0.5)]);
            let below = pink(&mut v);
            assert!(below < all * 9 / 10, "{below} of {all}");
            v.show_layer(1, false);
            assert!(v.shown_axes().next().is_none());
            v.show_layer(1, true);
            v.set_axes(1, Vec::new());
            assert!(!v.has_axes() && pink(&mut v) == 0);
        }
    }

    #[test]
    fn an_area_on_a_floor_has_one_colour() {
        let size = [700, 420];
        let Some(mut v) = view(size) else {
            println!("skipped: nothing to draw with");
            return;
        };
        let data = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../ifc-core/tests/data/annotations.ifc"
        );
        let m = ifc_core::Model::open(data.as_ref(), &|_, _| {}).unwrap();
        let all = ifc_core::annotation::read(&m);
        let scene = GpuScene::upload(&v.device, ifc_core::geometry::build(&m, &|_| {}));
        let origin = DVec3::from(scene.geometry.origin);
        let mut state = vec![0x808080; scene.product_bounds.len()];
        // Only the zone.
        for d in all.list.iter().filter(|d| d.areas.is_empty()) {
            state[d.product as usize] |= HIDDEN;
        }
        v.add_layer(1, scene, Position::default());
        let places: Vec<_> = all.list.iter().map(|d| d.product).collect();
        let places: Vec<_> = places
            .into_iter()
            .map(|p| (p, p, glam::DAffine3::IDENTITY))
            .collect();
        v.set_drawn(1, drawn::Shapes::new(&all, &places, origin, |_| None));
        v.set_state(1, &state);
        v.set_quality(false);
        for parallel in [false, true] {
            v.set_parallel(parallel);
            (v.camera.yaw, v.camera.pitch) = (-1.0, 0.35);
            let mut see = |on: bool| {
                v.set_drawn_shown(on);
                v.render(false);
                let f = &v.target.as_ref().unwrap().0;
                v.read(&f.result, [0, 0], size).unwrap()
            };
            let (plain, green) = (see(false), see(true));
            // The same share of the floor can be seen through all of it.
            let both = plain.chunks_exact(4).zip(green.chunks_exact(4));
            let shares: Vec<f32> = both
                .filter(|(a, b)| a != b)
                .map(|(a, b)| b[0] as f32 / a[0] as f32)
                .collect();
            let good = shares.iter().filter(|s| (**s - 0.49).abs() < 0.04).count();
            assert!(shares.len() > 1000, "{}", shares.len());
            // (All but the rim.)
            let n = shares.len();
            assert!(good * 10 > n * 8, "{parallel}: {good} of {n}");
        }
    }

    #[test]
    fn annotations_are_drawn_cut_and_found() {
        use ifc_core::annotation::{Annotations, Drawn, Text};
        let size = [300, 200];
        let Some(mut v) = view(size) else {
            println!("skipped: nothing to draw with");
            return;
        };
        let scene = GpuScene::upload(&v.device, rooms(2));
        let origin = DVec3::from(scene.geometry.origin);
        let mut state = vec![0x808080; scene.product_bounds.len()];
        v.add_layer(1, scene, Position::default());
        let b = v.bounds().map(|x| x as f64);
        let middle = DVec3::new((b[0] + b[3]) / 2.0, (b[1] + b[4]) / 2.0, 0.0);
        let wide = (b[3] - b[0]) / 2.0;
        // A text in the middle and a line to the right of it, above the model or below it.
        let shapes = |z: f64, new: Option<u32>| {
            let at = |x: f64| origin + middle + DVec3::new(x, 0.0, z);
            let size = DMat4::from_scale(DVec3::splat(wide * 0.4));
            let d = Drawn {
                product: 3,
                lines: vec![(Some(0x0000ff), vec![at(wide * 0.6), at(wide * 0.9)])],
                areas: Vec::new(),
                texts: vec![Text {
                    text: "OXO".into(),
                    color: Some(0x0000ff),
                    place: DMat4::from_translation(at(0.0)) * size,
                    across: 0.5,
                    up: Some(0.5),
                }],
            };
            let all = Annotations {
                list: vec![d],
                missing: 0,
            };
            drawn::Shapes::new(&all, &[(3, 3, glam::DAffine3::IDENTITY)], origin, |_| new)
        };
        let count = |v: &mut Viewer, is: fn(&[u8]) -> bool| {
            v.render(false);
            let f = &v.target.as_ref().unwrap().0;
            let all = v.read(&f.result, [0, 0], size).unwrap();
            all.chunks_exact(4).filter(|c| is(c)).count()
        };
        let red = |c: &[u8]| c[0] > 180 && c[1] < 60 && c[2] < 60;
        v.camera.dist /= 3.0;
        let orange = |c: &[u8]| c[0] > 200 && (90..200).contains(&c[1]) && c[2] < 60;
        for parallel in [false, true] {
            v.set_state(1, &state);
            v.set_parallel(parallel);
            v.camera.target = (middle + DVec3::Z * (b[5] + 0.3)).as_vec3();
            (v.camera.yaw, v.camera.pitch) = (-FRAC_PI_2, 1.5);
            v.set_drawn(1, shapes(b[5] + 0.3, None));
            v.set_state(1, &state);
            assert!(v.has_drawn());
            v.set_drawn_shown(false);
            assert_eq!(count(&mut v, red), 0);
            assert!(v.pick_drawn(150, 100) != Some((1, 3)));
            v.set_drawn_shown(true);
            let all = count(&mut v, red);
            assert!(all > 150, "{all}");
            // With a colour that is not saved yet.
            v.set_drawn(1, shapes(b[5] + 0.3, Some(0x00a000)));
            v.set_state(1, &state);
            assert_eq!(count(&mut v, red), 0);
            v.set_drawn(1, shapes(b[5] + 0.3, None));
            v.set_state(1, &state);
            assert_eq!(count(&mut v, red), all);
            // A click between the letters finds the text, but not for measuring.
            assert_eq!(v.pick_drawn(150, 100), Some((1, 3)));
            assert!(v.pick(150, 100) != Some((1, 3)));
            assert!(v.bounds_of(1, 0).is_some());
            // Selected and hidden, like an element.
            state[3] |= SELECTED;
            v.set_state(1, &state);
            assert_eq!(count(&mut v, red), 0);
            assert!(count(&mut v, orange) > 150);
            state[3] = 0x808080 | HIDDEN;
            v.set_state(1, &state);
            assert_eq!(count(&mut v, red) + count(&mut v, orange), 0);
            assert!(v.pick_drawn(150, 100) != Some((1, 3)));
            state[3] = 0x808080;
            v.set_state(1, &state);
            // Half of it cut away.
            let mut planes = [None; MAX_PLANES];
            planes[0] = Some(Plane {
                normal: [1.0, 0.0, 0.0],
                pos: middle.x,
            });
            v.set_planes(planes);
            let half = count(&mut v, red);
            assert!(half > all / 5 && half < all * 4 / 5, "{half} of {all}");
            v.set_planes([None; MAX_PLANES]);
            // Behind the model it can't be seen.
            v.set_drawn(1, shapes(b[2] - 0.3, None));
            v.set_state(1, &state);
            let below = count(&mut v, red);
            assert!(below < all / 2, "{below} of {all}");
        }
    }

    #[test]
    fn a_file_with_nothing_but_lines_is_shown() {
        let Some(mut v) = view([300, 200]) else {
            println!("skipped: nothing to draw with");
            return;
        };
        let empty = Geometry {
            unit: 0.001,
            origin: [1e9, 2e9, 0.0],
            bounds: EMPTY,
            ..Default::default()
        };
        v.add_layer(1, GpuScene::upload(&v.device, empty), Position::default());
        let points = vec![Vec3::ZERO, Vec3::new(9000.0, 0.0, 0.0)];
        let line = axes::Line {
            road: false,
            name: "A".into(),
            points,
        };
        v.set_axes(1, vec![line]);
        assert!(v.axes_shown());
        assert_eq!(v.space().origin, [1e9, 2e9, 0.0]);
        assert_eq!(v.bounds(), [0.0, 0.0, 0.0, 9000.0, 0.0, 0.0]);
        assert_eq!(v.camera.target, Vec3::new(4500.0, 0.0, 0.0));
    }

    #[test]
    fn a_scan_is_drawn_cut_and_found() {
        let size = [300, 200];
        let Some(mut v) = view(size) else {
            println!("skipped: nothing to draw with");
            return;
        };
        let scene = GpuScene::upload(&v.device, rooms(2));
        v.add_layer(1, scene, Position::default());
        v.add_scan(7, wall_scan(400), clouds::Look::default());
        assert!(v.scan_far(7));
        let mut look = clouds::Look::default();
        look.at = v.scan_way(7).unwrap();
        v.set_look(7, look.clone());
        assert!(!v.scan_far(7));
        let (b, m) = (v.scans()[0].bounds(), v.model_bounds());
        assert!((b[0] + b[3] - m[0] - m[3]).abs() < 1e-3 && (b[2] - m[2]).abs() < 1e-3);

        // In front of everything.
        look.at[1] -= 30.0;
        v.set_look(7, look);
        let b = v.scans()[0].bounds();
        let middle = [0, 1, 2].map(|k| (b[k] + b[k + 3]) * 0.5);
        v.camera.target = Vec3::from(middle);
        (v.camera.yaw, v.camera.pitch, v.camera.dist) = (FRAC_PI_2, 0.0, 6.0);
        if v.camera.eye().y > middle[1] {
            v.camera.yaw = -FRAC_PI_2;
        }
        let red = |v: &mut Viewer| {
            v.render(false);
            let f = &v.target.as_ref().unwrap().0;
            let all = v.read(&f.result, [0, 0], size).unwrap();
            let up = all.len() / 2;
            [&all[..up], &all[up..]].map(|p| {
                let red = p.chunks_exact(4).filter(|c| c[0] > 150 && c[1] < 90);
                red.count()
            })
        };
        let [above, below] = red(&mut v);
        assert!(above > 5_000 && below > 5_000, "{above} {below}");
        let t = v.target_at([0.1, 0.1], REACH, Find::Any).unwrap();
        assert_eq!(t.name, SCAN_POINT);
        let p = t.feature.at;
        assert!((p[1] - middle[1] as f64).abs() < 1e-3);
        assert!((p[0] - middle[0] as f64).abs() < 1.0 && p[2] > middle[2] as f64);

        // Without its upper half.
        let mut planes = [None; MAX_PLANES];
        planes[0] = Some(Plane {
            normal: [0.0, 0.0, 1.0],
            pos: middle[2] as f64,
        });
        v.set_planes(planes);
        let [cut, below] = red(&mut v);
        assert!(cut < above / 20 && below > 5_000, "{cut} {below}");
        let t = v.target_at([0.1, 0.3], REACH, Find::Any);
        assert!(t.is_none_or(|t| t.name != SCAN_POINT));

        v.set_planes([None; MAX_PLANES]);
        v.show_scan(7, false);
        assert_eq!(red(&mut v), [0, 0]);
        v.remove_scan(7);
        assert!(v.scans().is_empty());
    }

    fn along_x(x: f64) -> DAffine3 {
        DAffine3::from_translation(DVec3::X * x)
    }

    /// In a file that has another position: a turn around a point of the view.
    #[test]
    fn turned_elements_stay_around_the_point() {
        let Some(mut v) = view([300, 200]) else {
            println!("skipped: nothing to draw with");
            return;
        };
        let mut g = rooms(2);
        g.origin = [1000.0, 2000.0, 30.0];
        let tall = g.product_bounds.len() as u32 - 1;
        v.add_layer(
            1,
            GpuScene::upload(&v.device, rooms(1)),
            Position::default(),
        );
        let scene = GpuScene::upload(&v.device, g);
        let source = scene.source();
        let position = Position {
            at: [50.0, -20.0, 5.0],
            turn: [0.0, 0.0, 30.0],
        };
        v.add_layer(2, scene, position);
        let was = v.bounds_of(2, tall).unwrap();
        let middle = |b: [f32; 6]| [0, 1, 2].map(|k| (b[k] + b[k + 3]) as f64 * 0.5);
        // (The boxes of these rooms are not exact in height.)
        let near = |a: [f64; 3], b: [f64; 3]| (0..2).all(|k| (a[k] - b[k]).abs() < 1e-2);
        // Two metres next to its middle.
        let m = middle(was);
        let at = [m[0] + 2.0, m[1], m[2]];
        let l = v.layer(2).unwrap();
        let axis = l.place().inverse().transform_vector3(DVec3::Z);
        let turn = |degrees| {
            let at = l.in_file(at.into()).to_array();
            ifc_core::place::turning(at, axis.to_array(), degrees)
        };
        for (degrees, to) in [
            (180.0, [m[0] + 4.0, m[1], m[2]]),
            (90.0, [m[0] + 2.0, m[1] - 2.0, m[2]]),
        ] {
            let new = GpuScene::placed(&v.device, source.clone(), &[(tall, turn(degrees))], &[]);
            let b = l.placed(new.product_bounds[tall as usize]);
            assert!(near(middle(b), to), "{degrees}: {b:?} {to:?}");
        }
    }

    /// Moved elements are drawn at their new place only, copies there too.
    #[test]
    fn moved_elements_are_drawn_and_found() {
        let size = [300, 200];
        let Some(mut v) = view(size) else {
            println!("skipped: nothing to draw with");
            return;
        };
        let g = rooms(2);
        let n = g.product_bounds.len();
        // The tall thing at the edge; it is the last one.
        let tall = n as u32 - 1;
        let scene = GpuScene::upload(&v.device, g);
        let source = scene.source();
        v.add_layer(1, scene, Position::default());
        // A second file: its elements have the numbers after these.
        let scene = GpuScene::upload(&v.device, rooms(1));
        v.add_layer(2, scene, Position::default());
        v.show_layer(2, false);
        let state = vec![0x4040ff; n];
        v.set_state(1, &state);
        let all = v.layer(1).unwrap().scene.bounds;
        let was = v.bounds_of(1, tall).unwrap();
        let far = 100.0;
        let at = |v: &mut Viewer, x: f32| {
            // Looks at where the tall one is, or would be.
            v.camera.target = Vec3::new((was[0] + was[3]) * 0.5 + x, was[1], 7.5);
            (v.camera.yaw, v.camera.pitch, v.camera.dist) = (-FRAC_PI_2, 0.0, 12.0);
            v.dirty = true;
            v.render(false);
            v.pick(size[0] / 2, size[1] / 2)
        };
        assert_eq!(at(&mut v, 0.0), Some((1, tall)));
        assert_eq!(at(&mut v, far), None);
        let change = |v: &mut Viewer, moved: &[f32], copies: &[f32]| {
            let list =
                |l: &[f32]| -> Vec<_> { l.iter().map(|&x| (tall, along_x(x as f64))).collect() };
            let new = GpuScene::placed(&v.device, source.clone(), &list(moved), &list(copies));
            v.replace_scene(1, new);
            let mut state = state.clone();
            state.resize(n + copies.len(), 0x4040ff);
            v.set_state(1, &state);
        };
        change(&mut v, &[far], &[]);
        assert_eq!(at(&mut v, 0.0), None);
        assert_eq!(at(&mut v, far), Some((1, tall)));
        assert_eq!(v.bounds_of(1, tall).unwrap()[0], was[0] + far);
        change(&mut v, &[], &[far, 2.0 * far]);
        // Each is an element of its own.
        for (x, p) in [(0.0, tall), (far, tall + 1), (2.0 * far, tall + 2)] {
            assert_eq!(at(&mut v, x), Some((1, p)));
            assert_eq!(v.bounds_of(1, p).unwrap()[3], was[3] + x);
        }
        assert_eq!(
            v.layer(1).unwrap().scene.bounds[3],
            all[3].max(was[3] + 2.0 * far)
        );
        // Moved ones, next to copies.
        change(&mut v, &[-far], &[far]);
        for (x, p) in [(0.0, None), (-far, Some(tall)), (far, Some(tall + 1))] {
            assert_eq!(at(&mut v, x), p.map(|p| (1, p)));
        }
        // Hidden: only the copy.
        let mut hidden = state.clone();
        hidden.push(0x4040ff | HIDDEN);
        v.set_state(1, &hidden);
        assert_eq!(at(&mut v, far), None);
        assert_eq!(at(&mut v, -far), Some((1, tall)));
        change(&mut v, &[], &[]);
        assert_eq!(at(&mut v, 0.0), Some((1, tall)));
        assert_eq!(at(&mut v, far), None);
        assert_eq!(v.layer(1).unwrap().scene.bounds, all);
    }

    /// `cargo test --release -p ifc-app -- --ignored --nocapture how_fast_is_a_scan`
    #[test]
    #[ignore]
    fn how_fast_is_a_scan() {
        let mut v = view([1400, 800]).unwrap();
        let scene = GpuScene::upload(&v.device, rooms(1));
        v.add_layer(1, scene, Position::default());
        let cloud = wall_scan(4472);
        let start = std::time::Instant::now();
        v.add_scan(7, cloud, clouds::Look::default());
        println!("20 million points, sent in {:.1?}", start.elapsed());
        let mut look = clouds::Look::default();
        look.at = v.scan_way(7).unwrap();
        v.set_look(7, look);
        v.fit(v.bounds());
        let start = std::time::Instant::now();
        v.render(false);
        v.device.poll(wgpu::PollType::wait_indefinitely()).ok();
        println!("whole picture in {:.1?}", start.elapsed());
        for _ in 0..12 {
            let start = std::time::Instant::now();
            v.render(true);
            print!("{:.0?} ({:.0} %)  ", start.elapsed(), v.share * 100.0);
        }
        let start = std::time::Instant::now();
        for k in 0..5 {
            v.target_at([k as f32 * 0.02, 0.05], REACH, Find::Any);
        }
        println!("\n{:.1?} per cursor move", start.elapsed() / 5);
    }

    /// Leaving out what cannot be seen must not change the picture, nor what a click finds.
    #[test]
    fn same_picture_when_leaving_out() {
        let size = [500, 300];
        let Some(mut v) = view(size) else {
            println!("skipped: nothing to draw with");
            return;
        };
        let g = rooms(6);
        let n = g.product_bounds.len() as u32;
        let scene = GpuScene::upload(&v.device, g);
        v.add_layer(1, scene, Position::default());
        // The same file again, turned.
        let mut second = Position::default();
        (second.at, second.turn) = ([45.0, 3.0, 1.0], [10.0, 20.0, 30.0]);
        let scene = GpuScene::upload(&v.device, rooms(3));
        v.add_layer(2, scene, second);
        let state: Vec<u32> = (0..n)
            .map(|i| {
                let color = i.wrapping_mul(0x9e3779b1) >> 8 | 0x404040;
                color | [0, 0, 0, 0, 0, HIDDEN, FADED, transparency(128)][(i / 7 % 8) as usize]
            })
            .collect();
        v.set_state(1, &state);
        v.set_state(2, &state);
        let plane = Plane {
            normal: [0.6, 0.0, 0.8],
            pos: 20.0,
        };
        for (parallel, dist, yaw, cut) in [
            (false, 60.0, 0.3, None),
            (false, 6.0, 2.0, None),
            (true, 9.0, 4.0, None),
            (false, 25.0, 5.0, Some(plane)),
            (true, 40.0, 1.0, Some(plane)),
        ] {
            v.camera.parallel = parallel;
            (v.camera.dist, v.camera.yaw) = (dist, yaw);
            let mut planes = [None; MAX_PLANES];
            planes[2] = cut;
            v.set_planes(planes);
            let mut results = Vec::new();
            for detail in [-1.0, 0.0] {
                v.full_detail = detail;
                v.render(false);
                let all = v.pick_pixels(0, 0, size[0], size[1]).unwrap();
                results.push((
                    v.picture(size, false, With::default()).unwrap(),
                    all,
                    v.drawn.get(),
                ));
            }
            let (all, some) = (&results[0], &results[1]);
            let other = all.0.iter().zip(&some.0).filter(|(a, b)| a != b).count();
            assert_eq!(other, 0, "other colours at distance {dist}");
            assert!(all.1 == some.1, "other elements at distance {dist}");
            assert!(all.1.iter().any(|&i| i != 0));
            assert!(some.2 < all.2, "nothing was left out");
            // A click draws only its surroundings.
            for (x, y) in [(250, 150), (10, 280), (400, 40)] {
                let one = v.pick_pixels(x, y, x + 1, y + 1).unwrap();
                assert_eq!(
                    one[0],
                    some.1[(y * size[0] + x) as usize],
                    "click at {x}, {y}"
                );
            }
        }
    }

    /// cargo test --release -p ifc-app -- --ignored --nocapture how_fast
    #[test]
    #[ignore]
    fn how_fast() {
        let mut v = view([1400, 800]).unwrap();
        let n = std::env::var("ROOMS").map_or(60, |n| n.parse().unwrap());
        let g = rooms(n);
        let count = g.product_bounds.len();
        let start = std::time::Instant::now();
        let scene = GpuScene::upload(&v.device, g);
        println!(
            "{count} elements, {} groups, sent in {:.1?}",
            scene.buffers.groups.list.len(),
            start.elapsed()
        );
        v.add_layer(1, scene, Position::default());
        let start = std::time::Instant::now();
        v.set_state(1, &vec![0x8090a0; count]);
        println!("colours set in {:.1?}", start.elapsed());
        let far = v.camera.dist;
        for (name, dist) in [("everything", far), ("a part", far * 0.2), ("a room", 8.0)] {
            v.camera.dist = dist;
            for (how, detail) in [
                ("before", -1.0),
                ("now", cull::FULL_DETAIL),
                ("moving", 4.0),
            ] {
                v.full_detail = detail;
                let mut best = (f32::MAX, f32::MAX);
                for _ in 0..3 {
                    let start = std::time::Instant::now();
                    v.render(false);
                    v.device.poll(wgpu::PollType::wait_indefinitely()).ok();
                    best.0 = best.0.min(start.elapsed().as_secs_f32());
                    let start = std::time::Instant::now();
                    v.pick(700, 400);
                    best.1 = best.1.min(start.elapsed().as_secs_f32());
                }
                v.render(false);
                let start = std::time::Instant::now();
                for k in 0..20 {
                    let at = [k as f32 * 0.02 - 0.2, 0.05];
                    v.target_at(at, REACH, Find::Any);
                }
                println!(
                    "{:>30.1} ms per cursor move",
                    start.elapsed().as_secs_f32() * 50.0
                );
                println!(
                    "{name:>10}, {how:>6}: {:7.1} ms, click {:7.1} ms, {:>9} triangles",
                    best.0 * 1e3,
                    best.1 * 1e3,
                    v.drawn.get()
                );
            }
        }
    }

    /// On a slow computer small things may go missing while the view turns, but not after.
    #[test]
    #[ignore]
    fn all_details_when_the_view_rests() {
        let mut v = view([900, 500]).unwrap();
        let g = rooms(40);
        let count = g.product_bounds.len();
        let scene = GpuScene::upload(&v.device, g);
        v.add_layer(1, scene, Position::default());
        v.set_state(1, &vec![0x8090a0; count]);
        let ctx = egui::Context::default();
        crate::look::set_up(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 500.0));
        let mut frame = |time: f64, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(time),
                events,
                ..Default::default()
            };
            let _ = ctx.run_ui(input, |ui| {
                v.ui(ui);
            });
            (v.coarse, v.drawn.get(), v.pace.detail())
        };
        let press = |pressed, x| egui::Event::PointerButton {
            pos: egui::pos2(x, 250.0),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let to = |x| egui::Event::PointerMoved(egui::pos2(x, 250.0));
        let before = frame(0.0, vec![to(400.0)]);
        frame(0.1, vec![press(true, 400.0)]);
        let mut last = before;
        for k in 1..8 {
            last = frame(0.1 + k as f64 * 0.05, vec![to(400.0 + 15.0 * k as f32)]);
            println!("{last:?}");
        }
        assert!(
            last.0 && last.1 < before.1,
            "slow, but nothing was left out"
        );
        let still = frame(0.5, vec![]);
        assert!(still.0, "too early");
        frame(0.7, vec![]);
        let rest = frame(0.75, vec![]);
        println!("{before:?} {rest:?}");
        assert!(!rest.0 && rest.1 > last.1);
        frame(0.8, vec![press(false, 505.0)]);
    }

    /// Clicks on a side and an edge of the view cube, and drags it.
    #[test]
    fn the_view_cube_turns_the_view() {
        let Some(mut v) = view([900, 500]) else {
            return;
        };
        let g = rooms(1);
        let count = g.product_bounds.len();
        let scene = GpuScene::upload(&v.device, g);
        v.add_layer(1, scene, Position::default());
        v.set_state(1, &vec![0x8090a0; count]);
        let ctx = egui::Context::default();
        crate::look::set_up(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 500.0));
        let mut time = 0.0;
        let mut frame = |v: &mut Viewer, events: Vec<egui::Event>| {
            time += 0.05;
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(time),
                events,
                ..Default::default()
            };
            let _ = ctx.run_ui(input, |ui| {
                v.ui(ui);
            });
        };
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        frame(&mut v, vec![]);
        // Where the view goes, and where on the cube that is.
        for (from, on) in [
            (-Vec3::Y, -Vec3::Y),
            (Vec3::Z, Vec3::new(0.0, -0.2, 1.0)),
            (Vec3::new(1.0, -1.0, 0.0), Vec3::new(0.85, -1.0, 0.0)),
        ] {
            (v.camera.yaw, v.camera.pitch) = (-1.0, 0.6);
            let ((right, up), fwd) = (v.camera.basis(), v.camera.forward());
            let area = v.area.as_ref().unwrap().rect;
            let at = cube::flat(cube::place(area), (right, up, fwd), on);
            frame(&mut v, vec![egui::Event::PointerMoved(at)]);
            frame(&mut v, vec![button(at, true)]);
            frame(&mut v, vec![button(at, false)]);
            for _ in 0..100 {
                frame(&mut v, vec![]);
            }
            let to = -v.camera.forward();
            assert!(to.dot(from.normalize()) > 0.999, "{to} is not {from}");
        }
        let (at, before) = (cube::place(screen).center(), v.camera);
        frame(&mut v, vec![egui::Event::PointerMoved(at)]);
        frame(&mut v, vec![button(at, true)]);
        for k in 1..5 {
            let to = at + egui::vec2(12.0 * k as f32, 0.0);
            frame(&mut v, vec![egui::Event::PointerMoved(to)]);
        }
        frame(&mut v, vec![button(at, false)]);
        assert!((v.camera.yaw - before.yaw).abs() > 0.1);
    }
}
