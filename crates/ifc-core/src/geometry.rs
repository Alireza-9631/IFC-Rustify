//! Triangulated geometry for IFC products.
//!
//! Supported: placements (local, on a grid, along a line: [`crate::along`]), extrusions of parametric and arbitrary profiles (with holes),
//! revolved solids, swept disks (pipes), blocks, cylinders, cones, pyramids and spheres, triangulated and polygonal face
//! sets, faceted B-reps, shell/face based surface models, bounding boxes and mapped items
//! (shared geometry, returned once and instanced). Boolean results (differences, including
//! half-space clipping, intersections and unions) are computed with [`crate::csg`], and
//! openings (IfcRelVoidsElement) are cut out of their host.
//!
//! Coordinates are returned as f32 relative to [`Geometry::origin`] so that models far from
//! the world origin keep their precision.

use crate::csg;
use crate::curved;
use crate::model::{flags, Model};
use crate::quantity::{self, Quantity};
use crate::step::Value;
use glam::{DAffine3, DMat3, DMat4, DVec2, DVec3, DVec4, Vec3};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use std::f64::consts::TAU;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// A triangle mesh in f32.
#[derive(Default, Clone, Debug)]
pub struct MeshF {
    pub positions: Vec<[f32; 3]>,
    pub indices: Vec<u32>,
}

impl MeshF {
    pub fn triangles(&self) -> usize {
        self.indices.len() / 3
    }
}

/// One drawn copy of a shared mesh.
#[derive(Clone, Debug)]
pub struct Instance {
    pub shared: u32,
    /// Product index (into [`Model::products`]).
    pub product: u32,
    /// Row-major 3×4 transform, translation relative to [`Geometry::origin`].
    pub rows: [[f32; 4]; 3],
}

#[derive(Clone, Default)]
pub struct Geometry {
    pub origin: [f64; 3],
    /// Metres per length unit of the coordinates.
    pub unit: f64,
    /// Meshes of `IfcRepresentationMap`s, in their own coordinates.
    pub shared: Vec<Arc<MeshF>>,
    /// Product-specific meshes, already in world coordinates (relative to origin).
    pub inline: Vec<(u32, Arc<MeshF>)>,
    pub instances: Vec<Instance>,
    /// Per product index: min and max corner, or NaN when it has no geometry.
    pub product_bounds: Vec<[f32; 6]>,
    pub bounds: [f32; 6],
    pub products_with_geometry: usize,
    pub triangles: usize,
    /// Per product index: its colour from the file (styled items, or its material's style)
    /// as sRGB 0xBBGGRR, or [`NO_COLOR`]. The top byte is the transparency (0: solid).
    pub product_colors: Vec<u32>,
    /// Per product index: size of the shape, without the weight.
    pub quantities: Vec<Quantity>,
    /// Geometry item types that are not supported yet, with counts.
    pub unsupported: Vec<(String, usize)>,
    pub seconds: f32,
}

impl Geometry {
    /// A way of points in the file, for the coordinates of these shapes.
    pub fn local(&self, t: &DAffine3) -> DAffine3 {
        let o = DVec3::from(self.origin);
        let by = t.matrix3 * o + t.translation - o;
        let by = match t.matrix3 == DMat3::IDENTITY {
            true => t.translation,
            false => by,
        };
        DAffine3::from_mat3_translation(t.matrix3, by)
    }

    /// The shapes of some elements: the product, its number in the result, and where it goes.
    pub fn some(&self, items: &[(u32, u32, DAffine3)]) -> Geometry {
        let mut at: FxHashMap<u32, Vec<usize>> = FxHashMap::default();
        for (k, x) in items.iter().enumerate() {
            at.entry(x.0).or_default().push(k);
        }
        let ways: Vec<DAffine3> = items.iter().map(|x| self.local(&x.2)).collect();
        let of = |p: &u32| at.get(p).into_iter().flatten().copied();
        let mut g = Geometry {
            origin: self.origin,
            unit: self.unit,
            shared: self.shared.clone(),
            bounds: self.bounds,
            ..Default::default()
        };
        for (p, mesh) in &self.inline {
            for k in of(p) {
                let mut mesh = MeshF::clone(mesh);
                for v in &mut mesh.positions {
                    let p = DVec3::from(v.map(f64::from));
                    *v = ways[k].transform_point3(p).as_vec3().to_array();
                }
                g.triangles += mesh.triangles();
                g.inline.push((items[k].1, Arc::new(mesh)));
            }
        }
        for i in &self.instances {
            for k in of(&i.product) {
                let mut i = i.clone();
                i.product = items[k].1;
                i.rows = turned(&i.rows, &ways[k]);
                g.triangles += self.shared[i.shared as usize].triangles();
                g.instances.push(i);
            }
        }
        g
    }

    /// With elements moved, and with copies, which come after the other elements.
    pub fn placed(&self, moved: &[(u32, DAffine3)], copies: &[(u32, DAffine3)]) -> Geometry {
        let mut g = self.clone();
        let gone: FxHashSet<u32> = moved.iter().map(|x| x.0).collect();
        g.inline.retain(|x| !gone.contains(&x.0));
        g.instances.retain(|x| !gone.contains(&x.product));
        let n = self.product_bounds.len();
        let all = moved.iter().map(|x| (x.0, x.0, x.1));
        let copied = (n as u32..).zip(copies).map(|(k, x)| (x.0, k, x.1));
        let more = self.some(&all.chain(copied).collect::<Vec<_>>());
        let boxes = more.boxes(n + copies.len());
        g.inline.extend(more.inline);
        g.instances.extend(more.instances);
        g.instances.sort_by_key(|i| i.shared);
        g.triangles = g.inline.iter().map(|x| x.1.triangles()).sum::<usize>()
            + (g.instances.iter())
                .map(|i| g.shared[i.shared as usize].triangles())
                .sum::<usize>();
        for x in moved {
            if let Some(b) = g.product_bounds.get_mut(x.0 as usize) {
                *b = boxes[x.0 as usize];
            }
        }
        g.product_bounds.extend(&boxes[n..]);
        let shown = |b: &[f32; 6]| !b[0].is_nan();
        g.products_with_geometry += boxes[n..].iter().filter(|b| shown(b)).count();
        let all = g.product_bounds.iter();
        if let Some(b) = all.filter(|b| !b[0].is_nan()).copied().reduce(|a, b| {
            std::array::from_fn(|k| {
                if k < 3 {
                    a[k].min(b[k])
                } else {
                    a[k].max(b[k])
                }
            })
        }) {
            g.bounds = b;
        }
        g
    }

    /// The box around each of the first `n` elements; not a number without a shape.
    pub fn boxes(&self, n: usize) -> Vec<[f32; 6]> {
        let mut out = vec![[f32::NAN; 6]; n];
        let mut add = |p: u32, v: [f32; 3]| {
            if let Some(b) = out.get_mut(p as usize) {
                for k in 0..3 {
                    // (min and max leave out what is not a number.)
                    b[k] = b[k].min(v[k]);
                    b[k + 3] = b[k + 3].max(v[k]);
                }
            }
        };
        for (p, mesh) in &self.inline {
            mesh.positions.iter().for_each(|v| add(*p, *v));
        }
        for i in &self.instances {
            for v in &self.shared[i.shared as usize].positions {
                let at = |r: &[f32; 4]| r[0] * v[0] + r[1] * v[1] + r[2] * v[2] + r[3];
                add(i.product, [0, 1, 2].map(|k| at(&i.rows[k])));
            }
        }
        out
    }
}

/// The rows of a placement after going another way.
fn turned(rows: &[[f32; 4]; 3], by: &DAffine3) -> [[f32; 4]; 3] {
    let column = |k: usize| DVec3::from(rows.map(|r| r[k] as f64));
    let x = [0, 1, 2].map(|k| by.matrix3 * column(k));
    let at = by.transform_point3(column(3));
    std::array::from_fn(|r| [x[0][r] as f32, x[1][r] as f32, x[2][r] as f32, at[r] as f32])
}

/// No colour in the file.
pub const NO_COLOR: u32 = u32::MAX;

/// Largest gap between a true circle and its polygon, in metres.
pub(crate) const CIRCLE_TOLERANCE_M: f64 = 0.0003;

/// Sides for a full circle of radius `r` (model units, `unit` metres each): small circles
/// get few sides, large pipes enough to look round.
fn circle_segments(r: f64, unit: f64) -> usize {
    let tol = CIRCLE_TOLERANCE_M / unit.max(1e-12);
    let r = r.abs();
    if !r.is_finite() || r <= tol {
        return 16;
    }
    let half_angle = (1.0 - tol / r).clamp(-1.0, 1.0).acos();
    ((std::f64::consts::PI / half_angle).ceil() as usize).clamp(16, 180)
}

/// Products that never get geometry.
fn skip_class(name: &str) -> bool {
    matches!(
        name,
        "IFCOPENINGELEMENT"
            | "IFCOPENINGSTANDARDCASE"
            | "IFCVOIDINGFEATURE"
            | "IFCANNOTATION"
            | "IFCGRID"
            | "IFCVIRTUALELEMENT"
            | "IFCPORT"
            | "IFCDISTRIBUTIONPORT"
            | "IFCSPATIALZONE"
            | "IFCALIGNMENT"
    )
}

/// Builds the geometry of every product. `progress` receives values from 0.0 to 1.0.
pub fn build(m: &Model, progress: &(dyn Fn(f32) + Sync)) -> Geometry {
    let t0 = std::time::Instant::now();
    let cx = Ctx::new(m);

    let products: Vec<u32> = (0..m.products.len() as u32)
        .filter(|&i| {
            let rec = m.products[i as usize].rec;
            m.flags(rec) & flags::PRODUCT != 0 && !skip_class(m.type_name(rec))
        })
        .collect();

    // Origin: the placement of the first product that has a representation.
    let origin = products
        .iter()
        .map(|&i| m.products[i as usize].rec)
        .find(|&r| {
            cx.attr(r, "Representation")
                .and_then(|v| v.as_ref_id())
                .is_some()
        })
        .and_then(|r| cx.attr(r, "ObjectPlacement").and_then(|v| cx.r(&v)))
        .map(|pl| cx.placement(pl, 0).w_axis.truncate())
        .unwrap_or(DVec3::ZERO);

    // Openings cut into each product (IfcRelVoidsElement).
    let mut openings: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
    for i in 0..m.len() as u32 {
        if m.type_name(i) == "IFCRELVOIDSELEMENT" {
            let host = cx.attr(i, "RelatingBuildingElement").and_then(|v| cx.r(&v));
            let hole = cx.attr(i, "RelatedOpeningElement").and_then(|v| cx.r(&v));
            if let (Some(h), Some(o)) = (host, hole) {
                openings.entry(h).or_default().push(o);
            }
        }
    }

    let colors = Colors::new(&cx);

    // Shared meshes for every representation map used by a mapped item.
    let map_recs: Vec<u32> = (0..m.len() as u32)
        .filter(|&i| m.type_name(i) == "IFCREPRESENTATIONMAP")
        .collect();
    let shared_results: Vec<(MeshF, Vec<u16>, Quantity)> = map_recs
        .par_iter()
        .map(|&rm| {
            let mut mesh = Mesh::default();
            let mut uns = Vec::new();
            if let Some(rep) = cx.attr(rm, "MappedRepresentation").and_then(|v| cx.r(&v)) {
                cx.representation(rep, &DMat4::IDENTITY, &mut mesh, &mut uns, 0);
            }
            let size = quantity::of_mesh(&mesh.positions, &mesh.indices);
            (mesh.to_f32(DVec3::ZERO), uns, size)
        })
        .collect();
    let shared_of: FxHashMap<u32, u32> = map_recs
        .iter()
        .enumerate()
        .map(|(i, &r)| (r, i as u32))
        .collect();
    let mut unsupported: FxHashMap<u16, usize> = FxHashMap::default();
    let mut shared = Vec::with_capacity(shared_results.len());
    let mut shared_sizes = Vec::with_capacity(shared_results.len());
    for (mesh, uns, size) in shared_results {
        shared_sizes.push(size);
        for t in uns {
            *unsupported.entry(t).or_default() += 1;
        }
        shared.push(mesh);
    }
    let shared_bounds: Vec<Option<(DVec3, DVec3)>> = shared.iter().map(bounds_of).collect();

    // Products, in parallel.
    let done = AtomicUsize::new(0);
    let total = products.len().max(1);
    struct Out {
        product: u32,
        color: u32,
        inline: Option<MeshF>,
        instances: Vec<Instance>,
        bounds: Option<(DVec3, DVec3)>,
        unsupported: Vec<u16>,
        quantity: Quantity,
    }
    let outs: Vec<Out> = products
        .par_iter()
        .map(|&pi| {
            let n = done.fetch_add(1, Ordering::Relaxed);
            if n % 20_000 == 0 {
                progress(n as f32 / total as f32);
            }
            let rec = m.products[pi as usize].rec;
            let mut uns = Vec::new();
            let mut mesh = Mesh::default();
            let mut maps: Vec<(u32, DMat4)> = Vec::new();
            let world = cx
                .attr(rec, "ObjectPlacement")
                .and_then(|v| cx.r(&v))
                .map(|pl| cx.place(pl, &mut uns, 0))
                .unwrap_or(DMat4::IDENTITY);
            let holes = openings.get(&rec);
            if let Some(pds) = cx.attr(rec, "Representation").and_then(|v| cx.r(&v)) {
                if let Some(rep) = cx.best_representation(pds) {
                    if holes.is_some() {
                        // Cut: shared geometry is expanded into this product's own mesh.
                        cx.representation(rep, &world, &mut mesh, &mut uns, 0);
                    } else {
                        cx.representation_top(rep, &world, &mut mesh, &mut maps, &mut uns);
                    }
                }
            }
            if let Some(holes) = holes {
                for &o in holes {
                    if mesh.indices.is_empty() {
                        break;
                    }
                    let mut tool = Mesh::default();
                    let o_world = cx
                        .attr(o, "ObjectPlacement")
                        .and_then(|v| cx.r(&v))
                        .map(|pl| cx.place(pl, &mut uns, 0))
                        .unwrap_or(DMat4::IDENTITY);
                    if let Some(rep) = cx
                        .attr(o, "Representation")
                        .and_then(|v| cx.r(&v))
                        .and_then(|pds| cx.best_representation(pds))
                    {
                        cx.representation(rep, &o_world, &mut tool, &mut uns, 0);
                    }
                    mesh = combine(std::mem::take(&mut mesh), tool, csg::Op::Difference);
                }
            }
            let mut bounds: Option<(DVec3, DVec3)> = None;
            let mut grow = |a: DVec3, b: DVec3| {
                bounds = Some(match bounds {
                    Some((lo, hi)) => (lo.min(a), hi.max(b)),
                    None => (a, b),
                });
            };
            let inline = if mesh.indices.is_empty() {
                None
            } else {
                let (lo, hi) = mesh.bounds();
                grow(lo - origin, hi - origin);
                Some(mesh.to_f32(origin))
            };
            let one = maps.len() == 1 && mesh.indices.is_empty();
            let mut quantity = quantity::UNKNOWN;
            let mut instances = Vec::new();
            for (map_rec, xf) in maps {
                let Some(&s) = shared_of.get(&map_rec) else {
                    continue;
                };
                let Some((lo, hi)) = shared_bounds[s as usize] else {
                    continue;
                };
                match (one, scale_of(&xf)) {
                    (true, Some(k)) => quantity = shared_sizes[s as usize].scaled(k),
                    _ => {
                        // Measured together with the rest.
                        let from = &shared[s as usize];
                        let at = |p: &[f32; 3]| xf.transform_point3(Vec3::from(*p).as_dvec3());
                        let mut copy = Mesh {
                            positions: from.positions.iter().map(at).collect(),
                            indices: from.indices.clone(),
                        };
                        copy.orient_outward();
                        mesh.append(&copy);
                    }
                }
                let rel = DMat4::from_translation(-origin) * xf;
                for c in corners(lo, hi) {
                    let p = rel.transform_point3(c);
                    grow(p, p);
                }
                instances.push(Instance {
                    shared: s,
                    product: pi,
                    rows: rows_of(&rel),
                });
            }
            if !mesh.indices.is_empty() {
                quantity = quantity::of_mesh(&mesh.positions, &mesh.indices);
            }
            let color = colors.of_product(&cx, rec);
            Out {
                quantity: quantity.scaled(cx.unit),
                product: pi,
                color,
                inline,
                instances,
                bounds,
                unsupported: uns,
            }
        })
        .collect();

    let mut g = Geometry {
        origin: origin.to_array(),
        unit: cx.unit,
        product_bounds: vec![[f32::NAN; 6]; m.products.len()],
        product_colors: vec![NO_COLOR; m.products.len()],
        quantities: vec![quantity::UNKNOWN; m.products.len()],
        ..Default::default()
    };
    let mut lo = DVec3::splat(f64::INFINITY);
    let mut hi = DVec3::splat(f64::NEG_INFINITY);
    for o in outs {
        g.product_colors[o.product as usize] = o.color;
        g.quantities[o.product as usize] = o.quantity;
        for t in o.unsupported {
            *unsupported.entry(t).or_default() += 1;
        }
        if let Some((a, b)) = o.bounds {
            g.products_with_geometry += 1;
            g.product_bounds[o.product as usize] = [
                a.x as f32, a.y as f32, a.z as f32, b.x as f32, b.y as f32, b.z as f32,
            ];
            lo = lo.min(a);
            hi = hi.max(b);
        }
        if let Some(mesh) = o.inline {
            g.triangles += mesh.triangles();
            g.inline.push((o.product, Arc::new(mesh)));
        }
        for inst in o.instances {
            g.triangles += shared[inst.shared as usize].triangles();
            g.instances.push(inst);
        }
    }
    g.instances.sort_by_key(|i| i.shared);
    g.shared = shared.into_iter().map(Arc::new).collect();
    if lo.x.is_finite() {
        g.bounds = [
            lo.x as f32,
            lo.y as f32,
            lo.z as f32,
            hi.x as f32,
            hi.y as f32,
            hi.z as f32,
        ];
    }
    let mut uns: Vec<(String, usize)> = unsupported
        .into_iter()
        .map(|(t, n)| (m.type_names[t as usize].clone(), n))
        .collect();
    uns.sort_by(|a, b| b.1.cmp(&a.1));
    g.unsupported = uns;
    g.seconds = t0.elapsed().as_secs_f32();
    progress(1.0);
    g
}

/// `a op b` on closed meshes. When the operation can't be done (too large), `a` is kept.
fn combine(mut a: Mesh, mut b: Mesh, op: csg::Op) -> Mesh {
    if b.indices.is_empty() {
        return match op {
            csg::Op::Intersection => Mesh::default(),
            _ => a,
        };
    }
    if a.indices.is_empty() {
        return match op {
            csg::Op::Union => b,
            _ => a,
        };
    }
    a.orient_outward();
    b.orient_outward();
    let ta = (a.positions, a.indices);
    match csg::boolean(&ta, &(b.positions, b.indices), op) {
        Some((positions, indices)) => Mesh { positions, indices },
        None => Mesh {
            positions: ta.0,
            indices: ta.1,
        },
    }
}

fn corners(lo: DVec3, hi: DVec3) -> [DVec3; 8] {
    [
        DVec3::new(lo.x, lo.y, lo.z),
        DVec3::new(hi.x, lo.y, lo.z),
        DVec3::new(lo.x, hi.y, lo.z),
        DVec3::new(hi.x, hi.y, lo.z),
        DVec3::new(lo.x, lo.y, hi.z),
        DVec3::new(hi.x, lo.y, hi.z),
        DVec3::new(lo.x, hi.y, hi.z),
        DVec3::new(hi.x, hi.y, hi.z),
    ]
}

/// How much larger a transform makes things, if that is the same in all directions.
fn scale_of(m: &DMat4) -> Option<f64> {
    let [x, y, z] = [m.x_axis, m.y_axis, m.z_axis].map(|a| a.truncate());
    let k = x.length();
    let near = |v: f64| v.abs() < 1e-6 * k;
    let same = near(y.length() - k) && near(z.length() - k);
    let square = near(x.dot(y) / k) && near(y.dot(z) / k) && near(z.dot(x) / k);
    (k > 0.0 && same && square).then_some(k)
}

fn rows_of(m: &DMat4) -> [[f32; 4]; 3] {
    let r = |i: usize| {
        let row = m.row(i);
        [row.x as f32, row.y as f32, row.z as f32, row.w as f32]
    };
    [r(0), r(1), r(2)]
}

fn bounds_of(m: &MeshF) -> Option<(DVec3, DVec3)> {
    if m.positions.is_empty() {
        return None;
    }
    let mut lo = DVec3::splat(f64::INFINITY);
    let mut hi = DVec3::splat(f64::NEG_INFINITY);
    for p in &m.positions {
        let v = DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64);
        lo = lo.min(v);
        hi = hi.max(v);
    }
    Some((lo, hi))
}

/// Working mesh in f64.
#[derive(Default)]
pub(crate) struct Mesh {
    pub(crate) positions: Vec<DVec3>,
    pub(crate) indices: Vec<u32>,
}

impl Mesh {
    fn base(&self) -> u32 {
        self.positions.len() as u32
    }

    fn bounds(&self) -> (DVec3, DVec3) {
        let mut lo = DVec3::splat(f64::INFINITY);
        let mut hi = DVec3::splat(f64::NEG_INFINITY);
        for p in &self.positions {
            lo = lo.min(*p);
            hi = hi.max(*p);
        }
        (lo, hi)
    }

    pub(crate) fn append(&mut self, o: &Mesh) {
        let base = self.base();
        self.positions.extend_from_slice(&o.positions);
        self.indices.extend(o.indices.iter().map(|i| i + base));
    }

    /// Flips every triangle when the signed volume is negative (inside out).
    pub(crate) fn orient_outward(&mut self) {
        let c = self.positions.first().copied().unwrap_or_default();
        let vol: f64 = self
            .indices
            .chunks_exact(3)
            .map(|t| {
                let a = self.positions[t[0] as usize] - c;
                let b = self.positions[t[1] as usize] - c;
                let d = self.positions[t[2] as usize] - c;
                a.dot(b.cross(d))
            })
            .sum();
        if vol < 0.0 {
            for t in self.indices.chunks_exact_mut(3) {
                t.swap(1, 2);
            }
        }
    }

    fn to_f32(&self, origin: DVec3) -> MeshF {
        MeshF {
            positions: self
                .positions
                .iter()
                .map(|p| (*p - origin).as_vec3().to_array())
                .collect(),
            indices: self.indices.clone(),
        }
    }

    /// Adds a polygon with holes (3D loops), triangulated in its own plane.
    pub(crate) fn add_face(&mut self, loops: &[Vec<DVec3>]) {
        let Some(outer) = loops.first() else { return };
        if outer.len() < 3 {
            return;
        }
        if loops.len() == 1 && outer.len() == 3 {
            let b = self.base();
            self.positions.extend_from_slice(outer);
            self.indices.extend_from_slice(&[b, b + 1, b + 2]);
            return;
        }
        // Newell normal of the outer loop.
        let mut n = DVec3::ZERO;
        for i in 0..outer.len() {
            let a = outer[i];
            let c = outer[(i + 1) % outer.len()];
            n += DVec3::new(
                (a.y - c.y) * (a.z + c.z),
                (a.z - c.z) * (a.x + c.x),
                (a.x - c.x) * (a.y + c.y),
            );
        }
        if n.length_squared() < 1e-24 {
            return;
        }
        let n = n.normalize();
        let u = n.any_orthonormal_vector();
        let v = n.cross(u);
        let mut flat = Vec::new();
        let mut holes = Vec::new();
        let mut pts = Vec::new();
        for (k, l) in loops.iter().enumerate() {
            if l.len() < 3 {
                continue;
            }
            if k > 0 {
                holes.push(pts.len());
            }
            for p in l {
                flat.push(p.dot(u));
                flat.push(p.dot(v));
                pts.push(*p);
            }
        }
        let Ok(tris) = earcutr::earcut(&flat, &holes, 2) else {
            return;
        };
        let b = self.base();
        self.positions.extend_from_slice(&pts);
        self.indices.extend(tris.iter().map(|&i| b + i as u32));
    }
}

/// A 2D polygon with holes.
#[derive(Clone, Debug, Default)]
pub(crate) struct Polygon {
    pub(crate) outer: Vec<DVec2>,
    pub(crate) holes: Vec<Vec<DVec2>>,
}

pub(crate) fn clean_ring(mut r: Vec<DVec2>) -> Vec<DVec2> {
    r.dedup_by(|a, b| a.distance_squared(*b) < 1e-18);
    while r.len() > 1 && r[0].distance_squared(*r.last().unwrap()) < 1e-18 {
        r.pop();
    }
    r
}

fn circle(r: f64, rx: f64, ry: f64, segs: usize) -> Vec<DVec2> {
    let _ = r;
    (0..segs)
        .map(|i| {
            let a = TAU * i as f64 / segs as f64;
            DVec2::new(rx * a.cos(), ry * a.sin())
        })
        .collect()
}

fn rect(w: f64, h: f64) -> Vec<DVec2> {
    let (x, y) = (w / 2.0, h / 2.0);
    vec![
        DVec2::new(-x, -y),
        DVec2::new(x, -y),
        DVec2::new(x, y),
        DVec2::new(-x, y),
    ]
}

/// Colours from presentation styles.
struct Colors {
    /// Representation item → colour (IfcStyledItem).
    item: FxHashMap<u32, u32>,
    /// Material → colour (IfcMaterialDefinitionRepresentation).
    material: FxHashMap<u32, u32>,
    /// Product → material (IfcRelAssociatesMaterial).
    product_material: FxHashMap<u32, u32>,
}

impl Colors {
    fn new(cx: &Ctx) -> Colors {
        let m = cx.m;
        let mut c = Colors {
            item: FxHashMap::default(),
            material: FxHashMap::default(),
            product_material: FxHashMap::default(),
        };
        // Styled items without an item belong to a material's styled representation.
        let mut loose: FxHashMap<u32, u32> = FxHashMap::default();
        let mut mat_defs = Vec::new();
        let mut assoc = Vec::new();
        for i in 0..m.len() as u32 {
            match m.type_name(i) {
                "IFCSTYLEDITEM" | "IFCOVERRIDINGSTYLEDITEM" => {
                    let Some(p) = cx.params(i) else { continue };
                    let Some(color) = cx
                        .refs(cx.a(i, &p, "Styles"))
                        .into_iter()
                        .find_map(|s| cx.style_color(s, 0))
                    else {
                        continue;
                    };
                    match cx.a(i, &p, "Item").and_then(|v| cx.r(v)) {
                        Some(item) => {
                            c.item.entry(item).or_insert(color);
                        }
                        None => {
                            loose.insert(i, color);
                        }
                    }
                }
                "IFCMATERIALDEFINITIONREPRESENTATION" => mat_defs.push(i),
                "IFCRELASSOCIATESMATERIAL" => assoc.push(i),
                _ => {}
            }
        }
        for md in mat_defs {
            let Some(p) = cx.params(md) else { continue };
            let Some(mat) = cx.a(md, &p, "RepresentedMaterial").and_then(|v| cx.r(v)) else {
                continue;
            };
            let color = cx
                .refs(cx.a(md, &p, "Representations"))
                .into_iter()
                .flat_map(|rep| cx.refs(cx.attr(rep, "Items").as_ref()))
                .find_map(|it| {
                    loose.get(&it).copied().or_else(|| {
                        cx.refs(cx.attr(it, "Styles").as_ref())
                            .into_iter()
                            .find_map(|s| cx.style_color(s, 0))
                    })
                });
            if let Some(color) = color {
                c.material.insert(mat, color);
            }
        }
        if !c.material.is_empty() {
            for r in assoc {
                let Some(p) = cx.params(r) else { continue };
                let Some(mat) = cx
                    .a(r, &p, "RelatingMaterial")
                    .and_then(|v| cx.r(v))
                    .and_then(|x| cx.first_material(x, 0))
                else {
                    continue;
                };
                for o in cx.refs(cx.a(r, &p, "RelatedObjects")) {
                    c.product_material.entry(o).or_insert(mat);
                }
            }
        }
        c
    }

    fn of_product(&self, cx: &Ctx, rec: u32) -> u32 {
        let from_items = cx
            .attr(rec, "Representation")
            .and_then(|v| cx.r(&v))
            .and_then(|pds| cx.best_representation(pds))
            .and_then(|rep| self.of_representation(cx, rep, 0));
        from_items
            .or_else(|| {
                self.product_material
                    .get(&rec)
                    .and_then(|mat| self.material.get(mat))
                    .copied()
            })
            .unwrap_or(NO_COLOR)
    }

    fn of_representation(&self, cx: &Ctx, rep: u32, depth: u32) -> Option<u32> {
        cx.refs(cx.attr(rep, "Items").as_ref())
            .into_iter()
            .find_map(|it| self.of_item(cx, it, depth))
    }

    fn of_item(&self, cx: &Ctx, item: u32, depth: u32) -> Option<u32> {
        if let Some(&c) = self.item.get(&item) {
            return Some(c);
        }
        if depth > 32 {
            return None;
        }
        match cx.tn(item) {
            "IFCMAPPEDITEM" => {
                let (map, _) = cx.mapped(item)?;
                let rep = cx
                    .attr(map, "MappedRepresentation")
                    .and_then(|v| cx.r(&v))?;
                self.of_representation(cx, rep, depth + 1)
            }
            "IFCBOOLEANRESULT" | "IFCBOOLEANCLIPPINGRESULT" => {
                let first = cx.attr(item, "FirstOperand").and_then(|v| cx.r(&v))?;
                self.of_item(cx, first, depth + 1)
            }
            "IFCCSGSOLID" => {
                let root = cx.attr(item, "TreeRootExpression").and_then(|v| cx.r(&v))?;
                self.of_item(cx, root, depth + 1)
            }
            "IFCGEOMETRICSET" => {
                let list = cx.refs(cx.attr(item, "Elements").as_ref());
                list.into_iter()
                    .find_map(|i| self.of_item(cx, i, depth + 1))
            }
            _ => None,
        }
    }
}

/// The shape of an element, and the representation of it that is shown. None if it has no items.
pub(crate) fn shape_of(m: &Model, product: u32) -> Option<[u32; 2]> {
    let cx = Ctx::new_plain(m);
    let shape = cx.attr(product, "Representation").and_then(|v| cx.r(&v))?;
    let rep = cx.best_representation(shape)?;
    (!items_of(m, rep).is_empty()).then_some([shape, rep])
}

/// What the colour of an element is attached to.
pub(crate) fn items_of(m: &Model, rep: u32) -> Vec<u32> {
    let items = m.attr(rep, "Items");
    let ids = items.map(|v| crate::step::ref_ids(&v)).unwrap_or_default();
    ids.into_iter().filter_map(|id| m.idx_of(id)).collect()
}

pub(crate) struct Ctx<'a> {
    pub(crate) m: &'a Model,
    pub(crate) angle_scale: f64,
    /// Metres per model length unit.
    pub(crate) unit: f64,
    /// Sides of every full circle; 0: as many as it needs to look round.
    pub(crate) sides: usize,
    /// Lines that things are placed along, and what is not known of them.
    pub(crate) lines: Mutex<FxHashMap<u32, (Arc<crate::along::Line>, Vec<u16>)>>,
}

impl<'a> Ctx<'a> {
    /// Without looking up the units: only for places.
    pub(crate) fn new_plain(m: &'a Model) -> Self {
        Ctx {
            m,
            angle_scale: 1.0,
            unit: 1.0,
            sides: 0,
            lines: Mutex::default(),
        }
    }

    /// The same, with this many sides for a full circle.
    pub(crate) fn finer(&self, sides: usize) -> Self {
        Ctx {
            sides,
            lines: Mutex::default(),
            ..*self
        }
    }

    pub(crate) fn new(m: &'a Model) -> Self {
        let mut cx = Self::new_plain(m);
        // Plane angle unit: the one in the project's unit assignment. Files often define
        // a DEGREE unit they don't use, so only fall back to any conversion based plane
        // angle unit when the project doesn't say.
        let angle_unit = |u: u32| -> Option<f64> {
            let p = cx.params(u)?;
            match cx.m.type_name(u) {
                "IFCSIUNIT" => (cx.a(u, &p, "UnitType")
                    == Some(&Value::Enum("PLANEANGLEUNIT".into())))
                .then_some(1.0),
                "IFCCONVERSIONBASEDUNIT" => {
                    if cx.a(u, &p, "UnitType") != Some(&Value::Enum("PLANEANGLEUNIT".into())) {
                        return None;
                    }
                    cx.a(u, &p, "ConversionFactor")
                        .and_then(|v| cx.r(v))
                        .and_then(|mw| cx.attr(mw, "ValueComponent"))
                        .and_then(|v| v.as_f64())
                        .filter(|f| *f > 0.0)
                }
                _ => None,
            }
        };
        let project = (0..m.len() as u32).find(|&i| m.flags(i) & flags::PROJECT != 0);
        let units: Vec<u32> = project
            .and_then(|pr| cx.attr(pr, "UnitsInContext"))
            .and_then(|v| cx.r(&v))
            .and_then(|ua| cx.attr(ua, "Units"))
            .and_then(|v| {
                Some(
                    v.as_list()?
                        .iter()
                        .filter_map(|u| u.as_ref_id().and_then(|id| m.idx_of(id)))
                        .collect(),
                )
            })
            .unwrap_or_default();
        let assigned = units.iter().find_map(|&u| angle_unit(u));
        match assigned {
            Some(f) => cx.angle_scale = f,
            None => {
                if let Some(f) = (0..m.len() as u32)
                    .filter(|&i| m.type_name(i) == "IFCCONVERSIONBASEDUNIT")
                    .find_map(angle_unit)
                {
                    cx.angle_scale = f;
                }
            }
        }
        let length_unit = |u: u32| -> Option<f64> {
            let p = cx.params(u)?;
            if cx.a(u, &p, "UnitType") != Some(&Value::Enum("LENGTHUNIT".into())) {
                return None;
            }
            match cx.m.type_name(u) {
                "IFCSIUNIT" => Some(match cx.a(u, &p, "Prefix") {
                    Some(Value::Enum(e)) => match e.as_str() {
                        "MILLI" => 1e-3,
                        "CENTI" => 1e-2,
                        "DECI" => 1e-1,
                        "KILO" => 1e3,
                        "MICRO" => 1e-6,
                        _ => 1.0,
                    },
                    _ => 1.0,
                }),
                // Feet and inches: the factor is in metres when the base unit is the metre.
                "IFCCONVERSIONBASEDUNIT" => cx
                    .a(u, &p, "ConversionFactor")
                    .and_then(|v| cx.r(v))
                    .and_then(|mw| cx.attr(mw, "ValueComponent"))
                    .and_then(|v| v.as_f64())
                    .filter(|f| *f > 0.0),
                _ => None,
            }
        };
        if let Some(f) = units.iter().find_map(|&u| length_unit(u)) {
            cx.unit = f;
        }
        cx
    }

    /// The surface colour of a presentation style (sRGB 0xBBGGRR).
    pub(crate) fn style_color(&self, s: u32, depth: u32) -> Option<u32> {
        if depth > 4 {
            return None;
        }
        match self.tn(s) {
            "IFCPRESENTATIONSTYLEASSIGNMENT" | "IFCSURFACESTYLE" => self
                .refs(self.attr(s, "Styles").as_ref())
                .into_iter()
                .find_map(|x| self.style_color(x, depth + 1)),
            "IFCSURFACESTYLERENDERING" | "IFCSURFACESTYLESHADING" => {
                let rgb = self.attr(s, "SurfaceColour").and_then(|v| self.r(&v))?;
                let p = self.params(rgb)?;
                let ch = |name: &str| -> u32 {
                    let v = self.f(rgb, &p, name).unwrap_or(0.7).clamp(0.0, 1.0);
                    (v * 255.0).round() as u32
                };
                let clear = self
                    .attr(s, "Transparency")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0)
                    .clamp(0.0, 1.0);
                let clear = (clear * 254.0).round() as u32;
                Some(ch("Red") | ch("Green") << 8 | ch("Blue") << 16 | clear << 24)
            }
            _ => None,
        }
    }

    /// The (first) IfcMaterial of a material select.
    fn first_material(&self, x: u32, depth: u32) -> Option<u32> {
        if depth > 4 {
            return None;
        }
        let next = |attr: &str| -> Option<u32> {
            let v = self.attr(x, attr)?;
            match v.as_list() {
                Some(_) => self.refs(Some(&v)).first().copied(),
                None => self.r(&v),
            }
        };
        let inner = match self.tn(x) {
            "IFCMATERIAL" => return Some(x),
            "IFCMATERIALLAYERSETUSAGE" => next("ForLayerSet"),
            "IFCMATERIALLAYERSET" => next("MaterialLayers"),
            "IFCMATERIALLAYER" | "IFCMATERIALPROFILE" | "IFCMATERIALCONSTITUENT" => {
                next("Material")
            }
            "IFCMATERIALLIST" => next("Materials"),
            "IFCMATERIALPROFILESETUSAGE" => next("ForProfileSet"),
            "IFCMATERIALPROFILESET" => next("MaterialProfiles"),
            "IFCMATERIALCONSTITUENTSET" => next("MaterialConstituents"),
            _ => None,
        }?;
        self.first_material(inner, depth + 1)
    }

    /// Sides for a full circle of radius `r` in model units.
    fn segs(&self, r: f64) -> usize {
        match self.sides {
            0 => circle_segments(r, self.unit),
            n => n,
        }
    }

    fn params(&self, idx: u32) -> Option<Vec<Value>> {
        self.m.params(idx).ok()
    }

    fn a<'p>(&self, idx: u32, p: &'p [Value], name: &str) -> Option<&'p Value> {
        self.m
            .attr_index(idx, name)
            .and_then(|i| p.get(i))
            .filter(|v| !matches!(v, Value::Null | Value::Derived))
    }

    pub(crate) fn attr(&self, idx: u32, name: &str) -> Option<Value> {
        let p = self.params(idx)?;
        self.a(idx, &p, name).cloned()
    }

    pub(crate) fn r(&self, v: &Value) -> Option<u32> {
        v.as_ref_id().and_then(|id| self.m.idx_of(id))
    }

    fn f(&self, idx: u32, p: &[Value], name: &str) -> Option<f64> {
        self.a(idx, p, name).and_then(|v| v.as_f64())
    }

    pub(crate) fn refs(&self, v: Option<&Value>) -> Vec<u32> {
        match v {
            Some(Value::List(l)) => l.iter().filter_map(|x| self.r(x)).collect(),
            Some(x) => self.r(x).into_iter().collect(),
            None => Vec::new(),
        }
    }

    pub(crate) fn tn(&self, idx: u32) -> &str {
        self.m.type_name(idx)
    }

    // ----- points, directions, placements ----------------------------------------------------

    pub(crate) fn point(&self, idx: u32) -> Option<DVec3> {
        let p = self.params(idx)?;
        let c = p.first()?.as_list()?;
        let g = |i: usize| c.get(i).and_then(|v| v.as_f64()).unwrap_or(0.0);
        Some(DVec3::new(g(0), g(1), g(2)))
    }

    pub(crate) fn dir(&self, idx: u32) -> Option<DVec3> {
        let d = self.point(idx)?;
        (d.length_squared() > 0.0).then(|| d.normalize())
    }

    pub(crate) fn opt_dir(&self, v: Option<&Value>) -> Option<DVec3> {
        v.and_then(|v| self.r(v)).and_then(|i| self.dir(i))
    }

    /// IfcAxis2Placement3D / 2D as a matrix.
    pub(crate) fn axis2(&self, idx: u32) -> DMat4 {
        let Some(p) = self.params(idx) else {
            return DMat4::IDENTITY;
        };
        let loc = self
            .a(idx, &p, "Location")
            .and_then(|v| self.r(v))
            .and_then(|i| self.point(i))
            .unwrap_or(DVec3::ZERO);
        if self.tn(idx) == "IFCAXIS2PLACEMENT2D" {
            let x = self
                .opt_dir(self.a(idx, &p, "RefDirection"))
                .unwrap_or(DVec3::X);
            let x = DVec3::new(x.x, x.y, 0.0).normalize_or(DVec3::X);
            let y = DVec3::Z.cross(x);
            return DMat4::from_cols(x.extend(0.0), y.extend(0.0), DVec4::Z, loc.extend(1.0));
        }
        let z = self.opt_dir(self.a(idx, &p, "Axis")).unwrap_or(DVec3::Z);
        let xr = self
            .opt_dir(self.a(idx, &p, "RefDirection"))
            .unwrap_or(DVec3::X);
        let mut x = xr - z * xr.dot(z);
        if x.length_squared() < 1e-12 {
            x = z.any_orthonormal_vector();
        }
        let x = x.normalize();
        let y = z.cross(x);
        DMat4::from_cols(x.extend(0.0), y.extend(0.0), z.extend(0.0), loc.extend(1.0))
    }

    /// World matrix of an IfcObjectPlacement.
    pub(crate) fn placement(&self, idx: u32, depth: u32) -> DMat4 {
        self.place(idx, &mut Vec::new(), depth)
    }

    /// The same; what is not known goes into `uns`.
    pub(crate) fn place(&self, idx: u32, uns: &mut Vec<u16>, depth: u32) -> DMat4 {
        if depth > 32 {
            return DMat4::IDENTITY;
        }
        let Some(p) = self.params(idx) else {
            return DMat4::IDENTITY;
        };
        let rel = match self.tn(idx) {
            "IFCLOCALPLACEMENT" => self
                .a(idx, &p, "RelativePlacement")
                .and_then(|v| self.r(v))
                .map(|i| self.axis2(i)),
            "IFCGRIDPLACEMENT" => {
                if let Some(at) = self.grid_place(idx, uns, depth) {
                    return at;
                }
                uns.push(self.m.recs[idx as usize].ty);
                None
            }
            "IFCLINEARPLACEMENT" => {
                let at = self.linear_place(idx, uns);
                if at.is_none() {
                    uns.push(self.m.recs[idx as usize].ty);
                }
                at
            }
            _ => {
                uns.push(self.m.recs[idx as usize].ty);
                None
            }
        };
        let rel = rel.unwrap_or(DMat4::IDENTITY);
        match self.a(idx, &p, "PlacementRelTo").and_then(|v| self.r(v)) {
            Some(parent) => self.place(parent, uns, depth + 1) * rel,
            None => rel,
        }
    }

    /// IfcCartesianTransformationOperator (2D or 3D, uniform or not).
    fn cto(&self, idx: u32) -> DMat4 {
        let Some(p) = self.params(idx) else {
            return DMat4::IDENTITY;
        };
        let origin = self
            .a(idx, &p, "LocalOrigin")
            .and_then(|v| self.r(v))
            .and_then(|i| self.point(i))
            .unwrap_or(DVec3::ZERO);
        let s = self.f(idx, &p, "Scale").unwrap_or(1.0);
        let s2 = self.f(idx, &p, "Scale2").unwrap_or(s);
        let s3 = self.f(idx, &p, "Scale3").unwrap_or(s);
        let z = self.opt_dir(self.a(idx, &p, "Axis3")).unwrap_or(DVec3::Z);
        let second = self.opt_dir(self.a(idx, &p, "Axis2"));
        let flat = self
            .tn(idx)
            .starts_with("IFCCARTESIANTRANSFORMATIONOPERATOR2D");
        let x0 = self.opt_dir(self.a(idx, &p, "Axis1"));
        let x0 = x0.or(second.filter(|_| flat).map(|y| y.cross(z)));
        let x0 = x0.unwrap_or(DVec3::X);
        let mut x = x0 - z * x0.dot(z);
        if x.length_squared() < 1e-12 {
            x = z.any_orthonormal_vector();
        }
        let x = x.normalize();
        // The second axis says whether it is mirrored.
        let y = z.cross(x);
        let y = if second.is_some_and(|d| d.dot(y) < 0.0) {
            -y
        } else {
            y
        };
        DMat4::from_cols(
            (x * s).extend(0.0),
            (y * s2).extend(0.0),
            (z * s3).extend(0.0),
            origin.extend(1.0),
        )
    }

    // ----- representations -------------------------------------------------------------------

    pub(crate) fn best_representation(&self, pds: u32) -> Option<u32> {
        let p = self.params(pds)?;
        let reps = self.refs(self.a(pds, &p, "Representations"));
        let ident = |r: u32| {
            self.attr(r, "RepresentationIdentifier")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
        };
        for want in ["Body", "Facetation", "Body-FallBack", "Body-Fallback"] {
            if let Some(&r) = reps.iter().find(|&&r| ident(r).eq_ignore_ascii_case(want)) {
                return Some(r);
            }
        }
        let skip = [
            "Axis",
            "FootPrint",
            "Annotation",
            "Profile",
            "Reference",
            "Box",
            "Clearance",
            "Lighting",
            "Survey",
        ];
        reps.iter()
            .copied()
            .find(|&r| !skip.iter().any(|s| ident(r).eq_ignore_ascii_case(s)))
            .or_else(|| {
                reps.iter()
                    .copied()
                    .find(|&r| ident(r).eq_ignore_ascii_case("Box"))
            })
    }

    /// A product's representation: mapped items become instances, the rest goes into `mesh`.
    fn representation_top(
        &self,
        rep: u32,
        world: &DMat4,
        mesh: &mut Mesh,
        maps: &mut Vec<(u32, DMat4)>,
        uns: &mut Vec<u16>,
    ) {
        let Some(p) = self.params(rep) else { return };
        for item in self.refs(self.a(rep, &p, "Items")) {
            if self.tn(item) == "IFCMAPPEDITEM" {
                if let Some((map, xf)) = self.mapped(item) {
                    maps.push((map, *world * xf));
                }
            } else {
                self.item(item, world, mesh, uns, 0);
            }
        }
    }

    /// All items of a representation into `mesh` (mapped items expanded).
    fn representation(
        &self,
        rep: u32,
        xf: &DMat4,
        mesh: &mut Mesh,
        uns: &mut Vec<u16>,
        depth: u32,
    ) {
        let Some(p) = self.params(rep) else { return };
        for item in self.refs(self.a(rep, &p, "Items")) {
            self.item(item, xf, mesh, uns, depth);
        }
    }

    /// (IfcRepresentationMap record, MappingTarget × MappingOrigin)
    pub(crate) fn mapped(&self, item: u32) -> Option<(u32, DMat4)> {
        let p = self.params(item)?;
        let map = self.a(item, &p, "MappingSource").and_then(|v| self.r(v))?;
        let target = self
            .a(item, &p, "MappingTarget")
            .and_then(|v| self.r(v))
            .map(|t| self.cto(t))
            .unwrap_or(DMat4::IDENTITY);
        let origin = self
            .attr(map, "MappingOrigin")
            .and_then(|v| self.r(&v))
            .map(|o| self.axis2(o))
            .unwrap_or(DMat4::IDENTITY);
        Some((map, target * origin))
    }

    pub(crate) fn item(
        &self,
        idx: u32,
        xf: &DMat4,
        mesh: &mut Mesh,
        uns: &mut Vec<u16>,
        depth: u32,
    ) {
        if depth > 16 {
            return;
        }
        let Some(p) = self.params(idx) else { return };
        let before = mesh.indices.len();
        match self.tn(idx) {
            "IFCMAPPEDITEM" => {
                if let Some((map, t)) = self.mapped(idx) {
                    if let Some(rep) = self
                        .attr(map, "MappedRepresentation")
                        .and_then(|v| self.r(&v))
                    {
                        self.representation(rep, &(*xf * t), mesh, uns, depth + 1);
                    }
                }
                return;
            }
            "IFCEXTRUDEDAREASOLID" | "IFCEXTRUDEDAREASOLIDTAPERED" => {
                let pos = self
                    .a(idx, &p, "Position")
                    .and_then(|v| self.r(v))
                    .map(|i| self.axis2(i))
                    .unwrap_or(DMat4::IDENTITY);
                let dir = self
                    .opt_dir(self.a(idx, &p, "ExtrudedDirection"))
                    .unwrap_or(DVec3::Z);
                let depth_v = self.f(idx, &p, "Depth").unwrap_or(0.0);
                if let Some(prof) = self.a(idx, &p, "SweptArea").and_then(|v| self.r(v)) {
                    let full = *xf * pos;
                    for (poly, end) in &self.with_ends(idx, self.profile(prof, uns, 0), uns) {
                        let mut one = Mesh::default();
                        loft(poly, end.as_ref(), dir * depth_v, &full, &mut one);
                        one.orient_outward();
                        mesh.append(&one);
                    }
                }
            }
            "IFCREVOLVEDAREASOLID" | "IFCREVOLVEDAREASOLIDTAPERED" => {
                let pos = self
                    .a(idx, &p, "Position")
                    .and_then(|v| self.r(v))
                    .map(|i| self.axis2(i))
                    .unwrap_or(DMat4::IDENTITY);
                let angle = self.f(idx, &p, "Angle").unwrap_or(TAU) * self.angle_scale;
                let (aloc, adir) = match self.a(idx, &p, "Axis").and_then(|v| self.r(v)) {
                    Some(ax) => {
                        let ap = self.params(ax).unwrap_or_default();
                        let l = self
                            .a(ax, &ap, "Location")
                            .and_then(|v| self.r(v))
                            .and_then(|i| self.point(i))
                            .unwrap_or(DVec3::ZERO);
                        let d = self.opt_dir(self.a(ax, &ap, "Axis")).unwrap_or(DVec3::Z);
                        (l, d)
                    }
                    None => (DVec3::ZERO, DVec3::Z),
                };
                if let Some(prof) = self.a(idx, &p, "SweptArea").and_then(|v| self.r(v)) {
                    let full = *xf * pos;
                    for (poly, end) in &self.with_ends(idx, self.profile(prof, uns, 0), uns) {
                        // Built in its own mesh so it can be turned outward on its own.
                        let mut one = Mesh::default();
                        let axis = (aloc, adir);
                        revolve(poly, end.as_ref(), axis, angle, self.unit, &full, &mut one);
                        one.orient_outward();
                        mesh.append(&one);
                    }
                }
            }
            "IFCSWEPTDISKSOLID" | "IFCSWEPTDISKSOLIDPOLYGONAL" => {
                let r = self.f(idx, &p, "Radius").unwrap_or(0.0);
                if let Some(c) = self.a(idx, &p, "Directrix").and_then(|v| self.r(v)) {
                    let pts = self.swept_line(idx, c, uns);
                    let hollow = self.f(idx, &p, "InnerRadius").unwrap_or(0.0);
                    let hollow = if hollow < r { hollow } else { 0.0 };
                    pipe(&pts, r, hollow, self.segs(r), xf, mesh);
                }
            }
            "IFCFIXEDREFERENCESWEPTAREASOLID"
            | "IFCDIRECTRIXDERIVEDREFERENCESWEPTAREASOLID"
            | "IFCSURFACECURVESWEPTAREASOLID" => self.swept(idx, xf, mesh, uns),
            "IFCSECTIONEDSOLIDHORIZONTAL" => self.sectioned(idx, xf, mesh, uns),
            "IFCSECTIONEDSPINE" => self.spine(idx, xf, mesh, uns),
            "IFCBLOCK" => {
                let pos = self
                    .a(idx, &p, "Position")
                    .and_then(|v| self.r(v))
                    .map(|i| self.axis2(i))
                    .unwrap_or(DMat4::IDENTITY);
                let (x, y, z) = (
                    self.f(idx, &p, "XLength").unwrap_or(0.0),
                    self.f(idx, &p, "YLength").unwrap_or(0.0),
                    self.f(idx, &p, "ZLength").unwrap_or(0.0),
                );
                let poly = Polygon {
                    outer: vec![
                        DVec2::ZERO,
                        DVec2::new(x, 0.0),
                        DVec2::new(x, y),
                        DVec2::new(0.0, y),
                    ],
                    holes: vec![],
                };
                extrude(&poly, DVec3::new(0.0, 0.0, z), &(*xf * pos), mesh);
            }
            "IFCRIGHTCIRCULARCYLINDER" => {
                let pos = self
                    .a(idx, &p, "Position")
                    .and_then(|v| self.r(v))
                    .map(|i| self.axis2(i))
                    .unwrap_or(DMat4::IDENTITY);
                let h = self.f(idx, &p, "Height").unwrap_or(0.0);
                let r = self.f(idx, &p, "Radius").unwrap_or(0.0);
                let poly = Polygon {
                    outer: circle(r, r, r, self.segs(r)),
                    holes: vec![],
                };
                extrude(&poly, DVec3::new(0.0, 0.0, h), &(*xf * pos), mesh);
            }
            "IFCRIGHTCIRCULARCONE" => {
                let pos = self.attr(idx, "Position").and_then(|v| self.r(&v));
                let pos = pos.map_or(DMat4::IDENTITY, |i| self.axis2(i));
                let r = self.f(idx, &p, "BottomRadius").unwrap_or(0.0);
                let top = DVec3::Z * self.f(idx, &p, "Height").unwrap_or(0.0);
                pointed(&circle(r, r, r, self.segs(r)), top, &(*xf * pos), mesh);
            }
            "IFCRECTANGULARPYRAMID" => {
                let pos = self.attr(idx, "Position").and_then(|v| self.r(&v));
                let pos = pos.map_or(DMat4::IDENTITY, |i| self.axis2(i));
                let f = |n: &str| self.f(idx, &p, n).unwrap_or(0.0);
                let half = DVec2::new(f("XLength"), f("YLength")) / 2.0;
                let base = rect(half.x * 2.0, half.y * 2.0);
                let base: Vec<DVec2> = base.into_iter().map(|q| q + half).collect();
                pointed(&base, half.extend(f("Height")), &(*xf * pos), mesh);
            }
            "IFCSPHERE" => {
                let pos = self.attr(idx, "Position").and_then(|v| self.r(&v));
                let pos = pos.map_or(DMat4::IDENTITY, |i| self.axis2(i));
                let r = self.f(idx, &p, "Radius").unwrap_or(0.0);
                ball(r, self.segs(r), &(*xf * pos), mesh);
            }
            "IFCBOUNDINGBOX" => {
                let corner = self
                    .a(idx, &p, "Corner")
                    .and_then(|v| self.r(v))
                    .and_then(|i| self.point(i))
                    .unwrap_or(DVec3::ZERO);
                let (x, y, z) = (
                    self.f(idx, &p, "XDim").unwrap_or(0.0),
                    self.f(idx, &p, "YDim").unwrap_or(0.0),
                    self.f(idx, &p, "ZDim").unwrap_or(0.0),
                );
                let poly = Polygon {
                    outer: vec![
                        DVec2::ZERO,
                        DVec2::new(x, 0.0),
                        DVec2::new(x, y),
                        DVec2::new(0.0, y),
                    ],
                    holes: vec![],
                };
                extrude(
                    &poly,
                    DVec3::new(0.0, 0.0, z),
                    &(*xf * DMat4::from_translation(corner)),
                    mesh,
                );
            }
            "IFCBOOLEANRESULT" | "IFCBOOLEANCLIPPINGRESULT" => {
                // Tekla nests one boolean per cut (FirstOperand is the previous result), so
                // walk the chain in a loop rather than recursing once per cut.
                let mut chain: Vec<(csg::Op, Option<u32>)> = Vec::new();
                let mut base = Some(idx);
                while let Some(cur) = base {
                    if !matches!(
                        self.tn(cur),
                        "IFCBOOLEANRESULT" | "IFCBOOLEANCLIPPINGRESULT"
                    ) || chain.len() >= 100_000
                    {
                        break;
                    }
                    let Some(cp) = self.params(cur) else { break };
                    let op = match self.a(cur, &cp, "Operator") {
                        Some(Value::Enum(e)) if e == "UNION" => csg::Op::Union,
                        Some(Value::Enum(e)) if e == "INTERSECTION" => csg::Op::Intersection,
                        _ => csg::Op::Difference,
                    };
                    chain.push((
                        op,
                        self.a(cur, &cp, "SecondOperand").and_then(|v| self.r(v)),
                    ));
                    base = self.a(cur, &cp, "FirstOperand").and_then(|v| self.r(v));
                }
                let mut a = Mesh::default();
                if let Some(first) = base {
                    self.item(first, xf, &mut a, uns, depth + 1);
                }
                for (op, second) in chain.into_iter().rev() {
                    let mut b = Mesh::default();
                    if let Some(second) = second {
                        match self.tn(second) {
                            "IFCHALFSPACESOLID"
                            | "IFCBOXEDHALFSPACE"
                            | "IFCPOLYGONALBOUNDEDHALFSPACE" => {
                                if !a.indices.is_empty() {
                                    let (lo, hi) = a.bounds();
                                    self.half_space(second, xf, lo, hi, &mut b, uns);
                                }
                            }
                            _ => self.item(second, xf, &mut b, uns, depth + 1),
                        }
                    }
                    a = combine(a, b, op);
                }
                mesh.append(&a);
                return;
            }
            "IFCCSGSOLID" => {
                if let Some(t) = self
                    .a(idx, &p, "TreeRootExpression")
                    .and_then(|v| self.r(v))
                {
                    self.item(t, xf, mesh, uns, depth + 1);
                }
                return;
            }
            "IFCTRIANGULATEDFACESET" | "IFCTRIANGULATEDIRREGULARNETWORK" => {
                let pts = self.point_list(self.a(idx, &p, "Coordinates"));
                let pn = self.index_list(self.a(idx, &p, "PnIndex"));
                let map = |i: i64| -> Option<u32> {
                    let i = if pn.is_empty() {
                        i
                    } else {
                        *pn.get((i - 1) as usize)?
                    };
                    (i >= 1 && (i as usize) <= pts.len()).then(|| i as u32 - 1)
                };
                if let Some(Value::List(tris)) = self.a(idx, &p, "CoordIndex") {
                    let b = mesh.base();
                    mesh.positions
                        .extend(pts.iter().map(|q| xf.transform_point3(*q)));
                    for t in tris {
                        if let Some(l) = t.as_list() {
                            let ids: Vec<u32> = l
                                .iter()
                                .filter_map(|v| v.as_f64())
                                .filter_map(|v| map(v as i64))
                                .collect();
                            if ids.len() == 3 {
                                mesh.indices.extend(ids.iter().map(|i| b + i));
                            }
                        }
                    }
                }
            }
            "IFCPOLYGONALFACESET" => {
                let pts = self.point_list(self.a(idx, &p, "Coordinates"));
                let pn = self.index_list(self.a(idx, &p, "PnIndex"));
                let get = |i: i64| -> Option<DVec3> {
                    let i = if pn.is_empty() {
                        i
                    } else {
                        *pn.get((i - 1) as usize)?
                    };
                    pts.get((i - 1) as usize).map(|q| xf.transform_point3(*q))
                };
                for face in self.refs(self.a(idx, &p, "Faces")) {
                    let Some(fp) = self.params(face) else {
                        continue;
                    };
                    let mut loops = Vec::new();
                    let outer: Vec<DVec3> = self
                        .index_list(self.a(face, &fp, "CoordIndex"))
                        .into_iter()
                        .filter_map(get)
                        .collect();
                    loops.push(outer);
                    if let Some(Value::List(inner)) = self.a(face, &fp, "InnerCoordIndices") {
                        for l in inner {
                            loops.push(
                                self.index_list(Some(l))
                                    .into_iter()
                                    .filter_map(get)
                                    .collect(),
                            );
                        }
                    }
                    mesh.add_face(&loops);
                }
            }
            "IFCFACETEDBREP" => {
                if let Some(s) = self.a(idx, &p, "Outer").and_then(|v| self.r(v)) {
                    self.shell(s, xf, mesh, uns);
                }
            }
            "IFCSHELLBASEDSURFACEMODEL" => {
                for s in self.refs(self.a(idx, &p, "SbsmBoundary")) {
                    self.shell(s, xf, mesh, uns);
                }
            }
            "IFCFACEBASEDSURFACEMODEL" => {
                for s in self.refs(self.a(idx, &p, "FbsmFaces")) {
                    self.shell(s, xf, mesh, uns);
                }
            }
            "IFCCLOSEDSHELL" | "IFCOPENSHELL" | "IFCCONNECTEDFACESET" => {
                self.shell(idx, xf, mesh, uns)
            }
            "IFCADVANCEDBREP" | "IFCADVANCEDBREPWITHVOIDS" | "IFCFACETEDBREPWITHVOIDS" => {
                let mut own = Mesh::default();
                if let Some(s) = self.a(idx, &p, "Outer").and_then(|v| self.r(v)) {
                    self.shell(s, xf, &mut own, uns);
                }
                own.orient_outward();
                for s in self.refs(self.a(idx, &p, "Voids")) {
                    // The surface of a hollow space faces inwards.
                    let mut hollow = Mesh::default();
                    self.shell(s, xf, &mut hollow, uns);
                    hollow.orient_outward();
                    hollow
                        .indices
                        .chunks_exact_mut(3)
                        .for_each(|t| t.swap(1, 2));
                    own.append(&hollow);
                }
                mesh.append(&own);
            }
            // Lines, texts and points are read apart (`annotation.rs`).
            "IFCGEOMETRICSET" => {
                for e in self.refs(self.a(idx, &p, "Elements")) {
                    self.loose(e, xf, mesh, uns);
                }
            }
            "IFCPOLYLINE"
            | "IFCINDEXEDPOLYCURVE"
            | "IFCCOMPOSITECURVE"
            | "IFCTRIMMEDCURVE"
            | "IFCCIRCLE"
            | "IFCLINE"
            | "IFCGEOMETRICCURVESET"
            | "IFCTEXTLITERAL"
            | "IFCTEXTLITERALWITHEXTENT"
            | "IFCCARTESIANPOINT"
            | "IFCANNOTATIONFILLAREA"
            | "IFCHALFSPACESOLID"
            | "IFCPOLYGONALBOUNDEDHALFSPACE" => return,
            _ => {
                if !self.loose(idx, xf, mesh, uns) {
                    uns.push(self.m.recs[idx as usize].ty);
                }
                return;
            }
        }
        let _ = before;
    }

    /// A half space as a closed mesh large enough to cover the box `lo..hi` (world).
    fn half_space(
        &self,
        idx: u32,
        xf: &DMat4,
        lo: DVec3,
        hi: DVec3,
        out: &mut Mesh,
        uns: &mut Vec<u16>,
    ) {
        let Some(p) = self.params(idx) else { return };
        let Some(surf) = self.a(idx, &p, "BaseSurface").and_then(|v| self.r(v)) else {
            return;
        };
        let round = self.attr(surf, "Radius").and_then(|v| v.as_f64());
        let round = match self.tn(surf) {
            "IFCPLANE" => None,
            "IFCCYLINDRICALSURFACE" | "IFCSPHERICALSURFACE" if round.is_some() => round,
            _ => {
                uns.push(self.m.recs[surf as usize].ty);
                return;
            }
        };
        let plane = self
            .attr(surf, "Position")
            .and_then(|v| self.r(&v))
            .map(|i| self.axis2(i))
            .unwrap_or(DMat4::IDENTITY);
        // TRUE: the plane normal points away from the material.
        let agree = self.a(idx, &p, "AgreementFlag") != Some(&Value::Enum("F".into()));
        // Size: big enough to reach every corner of the other operand from the plane.
        let world_plane = *xf * plane;
        let inv = world_plane.inverse();
        let mut r = 1.0f64;
        for c in corners(lo, hi) {
            r = r.max(inv.transform_point3(c).abs().max_element());
        }
        let l = r * 2.0 + 1.0;
        let (z0, z1) = match (round, agree) {
            (Some(_), _) => (-l, l),
            (None, true) => (-l, 0.0),
            (None, false) => (0.0, l),
        };
        let square = Polygon {
            outer: vec![
                DVec2::new(-l, -l),
                DVec2::new(l, -l),
                DVec2::new(l, l),
                DVec2::new(-l, l),
            ],
            holes: vec![],
        };
        let mut box_mesh = Mesh::default();
        extrude(
            &square,
            DVec3::new(0.0, 0.0, z1 - z0),
            &(world_plane * DMat4::from_translation(DVec3::new(0.0, 0.0, z0))),
            &mut box_mesh,
        );
        if let Some(r) = round {
            // What is inside of the surface, or all around it.
            let mut inside = Mesh::default();
            if self.tn(surf) == "IFCSPHERICALSURFACE" {
                ball(r, self.segs(r), &world_plane, &mut inside);
            } else {
                let bar = Polygon {
                    outer: circle(r, r, r, self.segs(r)),
                    holes: vec![],
                };
                let low = world_plane * DMat4::from_translation(DVec3::Z * -2.0 * l);
                extrude(&bar, DVec3::Z * 4.0 * l, &low, &mut inside);
            }
            box_mesh = match agree {
                true => inside,
                false => combine(box_mesh, inside, csg::Op::Difference),
            };
        }
        if self.tn(idx) != "IFCPOLYGONALBOUNDEDHALFSPACE" {
            out.append(&box_mesh);
            return;
        }
        // Polygonal boundary: a prism along the Position's z, cut to the half space.
        let pos = self
            .a(idx, &p, "Position")
            .and_then(|v| self.r(v))
            .map(|i| self.axis2(i))
            .unwrap_or(DMat4::IDENTITY);
        let Some(bc) = self.a(idx, &p, "PolygonalBoundary").and_then(|v| self.r(v)) else {
            return;
        };
        let ring: Vec<DVec2> = self
            .curve(bc, uns, 0)
            .iter()
            .map(|q| q.truncate())
            .collect();
        let ring = clean_ring(ring);
        if ring.len() < 3 {
            return;
        }
        let world_pos = *xf * pos;
        let inv = world_pos.inverse();
        let mut r = 1.0f64;
        for c in corners(lo, hi) {
            r = r.max(inv.transform_point3(c).z.abs());
        }
        let l = r * 2.0 + 1.0;
        let mut prism = Mesh::default();
        extrude(
            &Polygon {
                outer: ring,
                holes: vec![],
            },
            DVec3::new(0.0, 0.0, 2.0 * l),
            &(world_pos * DMat4::from_translation(DVec3::new(0.0, 0.0, -l))),
            &mut prism,
        );
        out.append(&combine(prism, box_mesh, csg::Op::Intersection));
    }

    fn shell(&self, idx: u32, xf: &DMat4, mesh: &mut Mesh, uns: &mut Vec<u16>) {
        let Some(p) = self.params(idx) else { return };
        // Edges as they are used by their first face, so that the others have the same points.
        let mut edges: FxHashMap<u32, Vec<DVec3>> = FxHashMap::default();
        for face in self.refs(self.a(idx, &p, "CfsFaces")) {
            let Some(fp) = self.params(face) else {
                continue;
            };
            let mut loops: Vec<Vec<DVec3>> = Vec::new();
            let mut round = false;
            for b in self.refs(self.a(face, &fp, "Bounds")) {
                let Some(bp) = self.params(b) else { continue };
                let Some(lp) = self.a(b, &bp, "Bound").and_then(|v| self.r(v)) else {
                    continue;
                };
                let mut pts: Vec<DVec3> = match self.tn(lp) {
                    "IFCPOLYLOOP" => self
                        .refs(self.attr(lp, "Polygon").as_ref())
                        .into_iter()
                        .filter_map(|i| self.point(i))
                        .collect(),
                    "IFCEDGELOOP" => {
                        round = true;
                        let mut pts = self.edge_loop(lp, &mut edges, uns);
                        if self.a(b, &bp, "Orientation") == Some(&Value::Enum("F".into())) {
                            pts.reverse();
                        }
                        pts
                    }
                    "IFCVERTEXLOOP" => {
                        round = true;
                        let v = self.attr(lp, "LoopVertex").and_then(|v| self.r(&v));
                        v.and_then(|v| self.vertex(v)).into_iter().collect()
                    }
                    _ => continue,
                };
                pts.iter_mut().for_each(|q| *q = xf.transform_point3(*q));
                if self.tn(b) == "IFCFACEOUTERBOUND" {
                    loops.insert(0, pts);
                } else {
                    loops.push(pts);
                }
            }
            let surface = self.a(face, &fp, "FaceSurface").and_then(|v| self.r(v));
            let surface = surface.filter(|&s| self.tn(s) != "IFCPLANE");
            if let Some(s) = surface.filter(|_| round || loops.is_empty()) {
                let same = self.a(face, &fp, "SameSense") != Some(&Value::Enum("F".into()));
                let tol = CIRCLE_TOLERANCE_M / self.unit.max(1e-12);
                let made = self
                    .surface(s, xf, &loops, uns)
                    .and_then(|s| curved::face(&s, &loops, same, tol));
                if let Some(made) = made {
                    let base = mesh.base();
                    mesh.positions.extend(made.points);
                    mesh.indices.extend(made.indices.iter().map(|i| i + base));
                    if !made.complete {
                        uns.push(self.m.recs[s as usize].ty);
                    }
                    continue;
                }
                uns.push(self.m.recs[s as usize].ty);
            }
            loops.retain(|l| l.len() > 2);
            mesh.add_face(&loops);
        }
    }

    // ----- curved faces ----------------------------------------------------------------------

    fn vertex(&self, v: u32) -> Option<DVec3> {
        let p = self.attr(v, "VertexGeometry").and_then(|v| self.r(&v))?;
        self.point(p)
    }

    /// The points around a loop of edges, without the first one again.
    fn edge_loop(
        &self,
        idx: u32,
        edges: &mut FxHashMap<u32, Vec<DVec3>>,
        uns: &mut Vec<u16>,
    ) -> Vec<DVec3> {
        let mut out: Vec<DVec3> = Vec::new();
        for o in self.refs(self.attr(idx, "EdgeList").as_ref()) {
            let (e, forwards) = match self.tn(o) {
                "IFCORIENTEDEDGE" => {
                    let e = self.attr(o, "EdgeElement").and_then(|v| self.r(&v));
                    let Some(e) = e else { continue };
                    let back = self.attr(o, "Orientation") == Some(Value::Enum("F".into()));
                    (e, !back)
                }
                _ => (o, true),
            };
            let pts = edges.entry(e).or_insert_with(|| self.edge(e, uns));
            let mut pts = pts.clone();
            if !forwards {
                pts.reverse();
            }
            pts.pop();
            out.extend(pts);
        }
        out.dedup();
        while out.len() > 1 && out.first() == out.last() {
            out.pop();
        }
        out
    }

    /// The points of an edge, from its start to its end.
    fn edge(&self, idx: u32, uns: &mut Vec<u16>) -> Vec<DVec3> {
        let Some(p) = self.params(idx) else {
            return Vec::new();
        };
        let end = |n: &str| {
            let v = self.a(idx, &p, n).and_then(|v| self.r(v))?;
            self.vertex(v)
        };
        let (Some(a), Some(b)) = (end("EdgeStart"), end("EdgeEnd")) else {
            return Vec::new();
        };
        let Some(c) = self.a(idx, &p, "EdgeGeometry").and_then(|v| self.r(v)) else {
            return vec![a, b];
        };
        let forwards = self.a(idx, &p, "SameSense") != Some(&Value::Enum("F".into()));
        curved::part(&self.chain(c, uns), a, b, forwards)
    }

    /// The points of a curve; one that is closed ends with its first point.
    pub(crate) fn chain(&self, c: u32, uns: &mut Vec<u16>) -> Vec<DVec3> {
        let mut pts = self.curve(c, uns, 0);
        let mut c = c;
        while let Some(x) = self.attr(c, "Curve3D").and_then(|v| self.r(&v)) {
            c = x;
        }
        if matches!(self.tn(c), "IFCCIRCLE" | "IFCELLIPSE") {
            pts.extend(pts.first().copied());
        }
        pts
    }

    pub(crate) fn numbers(v: Option<&Value>) -> Vec<f64> {
        let l = v.and_then(|v| v.as_list()).unwrap_or(&[]);
        l.iter().filter_map(|x| x.as_f64()).collect()
    }

    fn knots(&self, idx: u32, p: &[Value], knots: &str, times: &str) -> Vec<f64> {
        let times = Self::numbers(self.a(idx, p, times));
        let times: Vec<usize> = times.into_iter().map(|x| x.max(0.0) as usize).collect();
        curved::knots(&Self::numbers(self.a(idx, p, knots)), &times)
    }

    fn spline(&self, idx: u32, p: &[Value]) -> Option<Vec<DVec3>> {
        let degree = self.f(idx, p, "Degree")? as usize;
        let points = self.refs(self.a(idx, p, "ControlPointsList"));
        let points: Vec<DVec3> = points.into_iter().filter_map(|i| self.point(i)).collect();
        let knots = match self.a(idx, p, "Knots") {
            Some(_) => self.knots(idx, p, "Knots", "KnotMultiplicities"),
            None => curved::bezier_knots(points.len(), degree),
        };
        let weights = Self::numbers(self.a(idx, p, "WeightsData"));
        let weights = (!weights.is_empty()).then_some(&weights[..]);
        let tol = CIRCLE_TOLERANCE_M / self.unit.max(1e-12);
        curved::curve(degree, knots, &points, weights, tol)
    }

    /// The surface of a face with these borders (in the world).
    pub(crate) fn surface(
        &self,
        idx: u32,
        xf: &DMat4,
        borders: &[Vec<DVec3>],
        uns: &mut Vec<u16>,
    ) -> Option<curved::Surface> {
        use curved::Kind;
        let p = self.params(idx)?;
        let f = |n: &str| self.f(idx, &p, n).filter(|x| *x > 0.0);
        let position = self.a(idx, &p, "Position").and_then(|v| self.r(v));
        let place = *xf * position.map_or(DMat4::IDENTITY, |i| self.axis2(i));
        let kind = match self.tn(idx) {
            "IFCCYLINDRICALSURFACE" => Kind::Cylinder(f("Radius")?),
            "IFCSPHERICALSURFACE" => Kind::Sphere(f("Radius")?),
            "IFCTOROIDALSURFACE" => Kind::Torus(f("MajorRadius")?, f("MinorRadius")?),
            "IFCSURFACEOFLINEAREXTRUSION" | "IFCSURFACEOFREVOLUTION" => {
                let profile = self.a(idx, &p, "SweptCurve").and_then(|v| self.r(v))?;
                let curve = ["Curve", "OuterCurve"]
                    .iter()
                    .find_map(|n| self.attr(profile, n).and_then(|v| self.r(&v)));
                let dir = self.a(idx, &p, "ExtrudedDirection").and_then(|v| self.r(v));
                let dir = dir.and_then(|d| self.dir(d));
                let axis = self.a(idx, &p, "AxisPosition").and_then(|v| self.r(v));
                let axis = axis.map(|a| {
                    let at = self.attr(a, "Location").and_then(|v| self.r(&v));
                    let at = at.and_then(|i| self.point(i)).unwrap_or(DVec3::ZERO);
                    (
                        at,
                        self.opt_dir(self.attr(a, "Axis").as_ref())
                            .unwrap_or(DVec3::Z),
                    )
                });
                let points = match curve {
                    Some(c) if self.tn(c) == "IFCLINE" => {
                        let start = self.attr(c, "Pnt").and_then(|v| self.r(&v))?;
                        let way = self.attr(c, "Dir").and_then(|v| self.r(&v))?;
                        let back = place.inverse();
                        let reach = borders.iter().flatten().map(|q| back.transform_point3(*q));
                        let reach: Vec<DVec3> = reach.collect();
                        curved::line(self.point(start)?, self.vector(way)?, dir, axis, &reach)
                    }
                    Some(c) => self.chain(c, uns),
                    None => {
                        let ring = self.profile(profile, uns, 0).into_iter().next()?.outer;
                        let first = ring.first().copied();
                        ring.into_iter()
                            .chain(first)
                            .map(|q| q.extend(0.0))
                            .collect()
                    }
                };
                if points.len() < 2 {
                    return None;
                }
                match axis {
                    Some((o, n)) => Kind::Revolution(points, o, n),
                    None => Kind::Extrusion(points, dir?),
                }
            }
            "IFCBSPLINESURFACEWITHKNOTS" | "IFCRATIONALBSPLINESURFACEWITHKNOTS" => {
                let rows = self.a(idx, &p, "ControlPointsList")?.as_list()?;
                let points: Vec<Vec<DVec3>> = rows
                    .iter()
                    .map(|r| {
                        let r = self.refs(Some(r)).into_iter();
                        r.filter_map(|i| self.point(i)).collect()
                    })
                    .collect();
                let weights = self.a(idx, &p, "WeightsData").and_then(|v| v.as_list());
                let weights = weights.unwrap_or(&[]).iter();
                let weights: Vec<Vec<f64>> = weights.map(|r| Self::numbers(Some(r))).collect();
                let degree = |n| self.f(idx, &p, n).map(|x| x as usize);
                let knots = [
                    self.knots(idx, &p, "UKnots", "UMultiplicities"),
                    self.knots(idx, &p, "VKnots", "VMultiplicities"),
                ];
                let degrees = [degree("UDegree")?, degree("VDegree")?];
                let s = curved::Spline::new(degrees, knots, &points, &weights)?;
                Kind::Spline(Box::new(s))
            }
            _ => return None,
        };
        Some(curved::Surface { kind, place })
    }

    fn point_list(&self, v: Option<&Value>) -> Vec<DVec3> {
        let Some(idx) = v.and_then(|v| self.r(v)) else {
            return Vec::new();
        };
        let Some(p) = self.params(idx) else {
            return Vec::new();
        };
        let Some(Value::List(l)) = p.first() else {
            return Vec::new();
        };
        l.iter()
            .filter_map(|c| c.as_list())
            .map(|c| {
                let g = |i: usize| c.get(i).and_then(|v| v.as_f64()).unwrap_or(0.0);
                DVec3::new(g(0), g(1), g(2))
            })
            .collect()
    }

    fn index_list(&self, v: Option<&Value>) -> Vec<i64> {
        match v {
            Some(Value::List(l)) => l
                .iter()
                .filter_map(|x| x.as_f64())
                .map(|f| f as i64)
                .collect(),
            _ => Vec::new(),
        }
    }

    // ----- curves ----------------------------------------------------------------------------

    /// Points along a curve (2D curves have z = 0).
    pub(crate) fn curve(&self, idx: u32, uns: &mut Vec<u16>, depth: u32) -> Vec<DVec3> {
        if depth > 8 {
            return Vec::new();
        }
        let Some(p) = self.params(idx) else {
            return Vec::new();
        };
        match self.tn(idx) {
            "IFCPOLYLINE" => self
                .refs(self.a(idx, &p, "Points"))
                .into_iter()
                .filter_map(|i| self.point(i))
                .collect(),
            "IFCINDEXEDPOLYCURVE" => {
                let pts = self.point_list(self.a(idx, &p, "Points"));
                let get = |i: f64| pts.get(i as usize - 1).copied();
                match self.a(idx, &p, "Segments") {
                    Some(Value::List(segs)) => {
                        let mut out: Vec<DVec3> = Vec::new();
                        for s in segs {
                            let (kind, inner) = match s {
                                Value::Typed(k, v) => (k.as_str(), v.as_ref()),
                                v => ("IFCLINEINDEX", v),
                            };
                            let ids: Vec<DVec3> = inner
                                .as_list()
                                .unwrap_or(&[])
                                .iter()
                                .filter_map(|v| v.as_f64())
                                .filter_map(get)
                                .collect();
                            let seg = if kind == "IFCARCINDEX" && ids.len() == 3 {
                                arc3(ids[0], ids[1], ids[2], |r| self.segs(r))
                            } else {
                                ids
                            };
                            for q in seg {
                                if out.last().is_none_or(|l| l.distance_squared(q) > 1e-18) {
                                    out.push(q);
                                }
                            }
                        }
                        out
                    }
                    _ => pts,
                }
            }
            "IFCGRADIENTCURVE" => {
                let line = self.gradient(idx, uns, depth);
                line.into_iter().map(|p| p.1).collect()
            }
            "IFCCOMPOSITECURVE" | "IFCCOMPOSITECURVEONSURFACE" => {
                let mut out: Vec<DVec3> = Vec::new();
                for s in self.refs(self.a(idx, &p, "Segments")) {
                    if self.tn(s) == "IFCCURVESEGMENT" {
                        for q in self.curve_segment(s, uns) {
                            if out.last().is_none_or(|l| l.distance_squared(q) > 1e-18) {
                                out.push(q);
                            }
                        }
                        continue;
                    }
                    let Some(sp) = self.params(s) else { continue };
                    let Some(parent) = self.a(s, &sp, "ParentCurve").and_then(|v| self.r(v)) else {
                        continue;
                    };
                    let mut pts = self.curve(parent, uns, depth + 1);
                    if self.a(s, &sp, "SameSense") == Some(&Value::Enum("F".into())) {
                        pts.reverse();
                    }
                    for q in pts {
                        if out.last().is_none_or(|l| l.distance_squared(q) > 1e-18) {
                            out.push(q);
                        }
                    }
                }
                out
            }
            "IFCCIRCLE" | "IFCELLIPSE" => {
                let (rx, ry) = self.conic_radii(idx, &p);
                let pos = self
                    .a(idx, &p, "Position")
                    .and_then(|v| self.r(v))
                    .map(|i| self.axis2(i))
                    .unwrap_or(DMat4::IDENTITY);
                circle(rx, rx, ry, self.segs(rx.max(ry)))
                    .into_iter()
                    .map(|q| pos.transform_point3(q.extend(0.0)))
                    .collect()
            }
            "IFCTRIMMEDCURVE" => self.trimmed(idx, &p, uns, depth),
            "IFCSURFACECURVE" | "IFCSEAMCURVE" | "IFCINTERSECTIONCURVE" => {
                let c = self.a(idx, &p, "Curve3D").and_then(|v| self.r(v));
                c.map_or(Vec::new(), |c| self.curve(c, uns, depth + 1))
            }
            "IFCBSPLINECURVEWITHKNOTS"
            | "IFCRATIONALBSPLINECURVEWITHKNOTS"
            | "IFCBEZIERCURVE"
            | "IFCRATIONALBEZIERCURVE" => self.spline(idx, &p).unwrap_or_else(|| {
                uns.push(self.m.recs[idx as usize].ty);
                Vec::new()
            }),
            "IFCOFFSETCURVE2D" | "IFCOFFSETCURVE3D" => {
                let by = self.f(idx, &p, "Distance").unwrap_or(0.0);
                let up = self.opt_dir(self.a(idx, &p, "RefDirection"));
                let basis = self.a(idx, &p, "BasisCurve").and_then(|v| self.r(v));
                let line = basis.map_or(Vec::new(), |c| self.chain(c, uns));
                crate::along::offset(&line, by, up.unwrap_or(DVec3::Z))
            }
            // The rails without their tilt.
            "IFCSEGMENTEDREFERENCECURVE" => {
                uns.push(self.m.recs[idx as usize].ty);
                let base = self.a(idx, &p, "BaseCurve").and_then(|v| self.r(v));
                base.map_or(Vec::new(), |c| self.curve(c, uns, depth + 1))
            }
            "IFCLINE" => Vec::new(),
            _ => {
                uns.push(self.m.recs[idx as usize].ty);
                Vec::new()
            }
        }
    }

    fn conic_radii(&self, idx: u32, p: &[Value]) -> (f64, f64) {
        match self.f(idx, p, "Radius") {
            Some(r) => (r, r),
            None => (
                self.f(idx, p, "SemiAxis1").unwrap_or(0.0),
                self.f(idx, p, "SemiAxis2").unwrap_or(0.0),
            ),
        }
    }

    fn trimmed(&self, idx: u32, p: &[Value], uns: &mut Vec<u16>, depth: u32) -> Vec<DVec3> {
        let Some(basis) = self.a(idx, p, "BasisCurve").and_then(|v| self.r(v)) else {
            return Vec::new();
        };
        let sense = self.a(idx, p, "SenseAgreement") != Some(&Value::Enum("F".into()));
        let trims = |name: &str| -> (Option<DVec3>, Option<f64>) {
            let mut pt = None;
            let mut par = None;
            if let Some(Value::List(l)) = self.a(idx, p, name) {
                for v in l {
                    match v {
                        Value::Ref(_) => pt = self.r(v).and_then(|i| self.point(i)),
                        Value::Typed(_, x) => par = x.as_f64(),
                        _ => {}
                    }
                }
            }
            (pt, par)
        };
        let (p1, t1) = trims("Trim1");
        let (p2, t2) = trims("Trim2");
        let bt = self.tn(basis).to_string();
        let Some(bp) = self.params(basis) else {
            return Vec::new();
        };
        match bt.as_str() {
            "IFCCIRCLE" | "IFCELLIPSE" => {
                let (rx, ry) = self.conic_radii(basis, &bp);
                let pos = self
                    .a(basis, &bp, "Position")
                    .and_then(|v| self.r(v))
                    .map(|i| self.axis2(i))
                    .unwrap_or(DMat4::IDENTITY);
                let inv = pos.inverse();
                let ang = |pt: Option<DVec3>, par: Option<f64>| -> Option<f64> {
                    if let Some(q) = pt {
                        let l = inv.transform_point3(q);
                        return Some((l.y / ry.max(1e-12)).atan2(l.x / rx.max(1e-12)));
                    }
                    par.map(|t| t * self.angle_scale)
                };
                let (Some(mut a1), Some(mut a2)) = (ang(p1, t1), ang(p2, t2)) else {
                    return Vec::new();
                };
                if !sense {
                    std::mem::swap(&mut a1, &mut a2);
                }
                while a2 <= a1 {
                    a2 += TAU;
                }
                let n = (((a2 - a1) / TAU) * self.segs(rx.max(ry)) as f64)
                    .ceil()
                    .max(2.0) as usize;
                let mut pts: Vec<DVec3> = (0..=n)
                    .map(|i| {
                        let a = a1 + (a2 - a1) * i as f64 / n as f64;
                        pos.transform_point3(DVec3::new(rx * a.cos(), ry * a.sin(), 0.0))
                    })
                    .collect();
                if !sense {
                    pts.reverse();
                }
                pts
            }
            "IFCLINE" => match (p1, p2) {
                (Some(a), Some(b)) => {
                    if sense {
                        vec![a, b]
                    } else {
                        vec![b, a]
                    }
                }
                _ => {
                    let pnt = self
                        .a(basis, &bp, "Pnt")
                        .and_then(|v| self.r(v))
                        .and_then(|i| self.point(i))
                        .unwrap_or(DVec3::ZERO);
                    let dir = self
                        .a(basis, &bp, "Dir")
                        .and_then(|v| self.r(v))
                        .and_then(|v| self.vector(v))
                        .unwrap_or(DVec3::X);
                    let (a, b) = (pnt + dir * t1.unwrap_or(0.0), pnt + dir * t2.unwrap_or(1.0));
                    if sense {
                        vec![a, b]
                    } else {
                        vec![b, a]
                    }
                }
            },
            _ => {
                let c = self.curve(basis, uns, depth + 1);
                match (p1, p2) {
                    (Some(a), Some(b)) if c.len() > 1 => curved::part(&c, a, b, sense),
                    _ => c,
                }
            }
        }
    }

    fn vector(&self, idx: u32) -> Option<DVec3> {
        let p = self.params(idx)?;
        let d = self
            .a(idx, &p, "Orientation")
            .and_then(|v| self.r(v))
            .and_then(|i| self.dir(i))?;
        Some(d * self.f(idx, &p, "Magnitude").unwrap_or(1.0))
    }

    /// Shapes that are swept, with what they are at the other end if that is something else.
    fn with_ends(
        &self,
        idx: u32,
        from: Vec<Polygon>,
        uns: &mut Vec<u16>,
    ) -> Vec<(Polygon, Option<Polygon>)> {
        let end = self.attr(idx, "EndSweptArea").and_then(|v| self.r(&v));
        let Some(end) = end else {
            return from.into_iter().map(|p| (p, None)).collect();
        };
        let to = self.profile(end, uns, 0);
        let same = from.len() == to.len();
        let pairs: Option<Vec<_>> = from.iter().zip(&to).map(|(a, b)| matched(a, b)).collect();
        match pairs.filter(|_| same) {
            Some(p) => p.into_iter().map(|(a, b)| (a, Some(b))).collect(),
            None => {
                uns.push(self.m.recs[idx as usize].ty);
                from.into_iter().map(|p| (p, None)).collect()
            }
        }
    }

    /// The line of a swept disk: all of its directrix, or the part from StartParam to EndParam.
    pub(crate) fn swept_line(&self, idx: u32, directrix: u32, uns: &mut Vec<u16>) -> Vec<DVec3> {
        let number = |n: &str| self.attr(idx, n).and_then(|v| v.as_f64());
        let (start, end) = (number("StartParam"), number("EndParam"));
        // IFC2X3 asks for both: programs write 0 and 1 for all of it.
        let old = self.m.schema_id.to_uppercase().starts_with("IFC2X");
        let filler = old && start == Some(0.0) && end == Some(1.0);
        if (start, end) == (None, None) || filler {
            return self.chain(directrix, uns);
        }
        // Lengths along it, or its own parameter.
        let long = |n: &str| match self.attr(idx, n) {
            Some(Value::Typed(t, _)) => t == "IFCLENGTHMEASURE",
            _ => false,
        };
        let pieces = if long("StartParam") || long("EndParam") {
            let line = self.chain(directrix, uns);
            let step = |w: &[DVec3]| (w[0].distance(w[1]), w.to_vec());
            Some(line.windows(2).map(step).filter(|p| p.0 > 0.0).collect())
        } else {
            self.pieces(directrix, uns, 0)
        };
        let Some(pieces) = pieces else {
            if !old {
                uns.push(self.m.recs[idx as usize].ty);
            }
            return self.chain(directrix, uns);
        };
        let total: f64 = pieces.iter().map(|p| p.0).sum();
        let start = start.unwrap_or(0.0).max(0.0);
        let end = end.unwrap_or(total).min(total);
        let near = 1e-6 * total;
        if end <= start + near || (start <= near && end >= total - near) {
            return self.chain(directrix, uns);
        }
        let mut out: Vec<DVec3> = Vec::new();
        let mut from = 0.0;
        for (length, points) in pieces {
            let (a, b) = ((start - from) / length, (end - from) / length);
            from += length;
            if b <= 0.0 || a >= 1.0 || points.len() < 2 {
                continue;
            }
            // The points of a piece are evenly spread.
            let n = (points.len() - 1) as f64;
            let (a, b) = (a.max(0.0) * n, b.min(1.0) * n);
            let point = |x: f64| {
                let i = (x as usize).min(points.len() - 2);
                points[i].lerp(points[i + 1], x - i as f64)
            };
            out.push(point(a));
            let inner = (a.floor() as usize + 1)..(b.ceil() as usize);
            out.extend(inner.map(|i| points[i]));
            out.push(point(b));
        }
        out.dedup_by(|a, b| a.distance_squared(*b) < 1e-18);
        out
    }

    /// A curve in pieces: how much its parameter grows, and points evenly spread over that.
    /// None if that is not known.
    fn pieces(&self, idx: u32, uns: &mut Vec<u16>, depth: u32) -> Option<Vec<(f64, Vec<DVec3>)>> {
        if depth > 8 {
            return None;
        }
        let steps = |p: Vec<DVec3>| p.windows(2).map(|w| (1.0, w.to_vec())).collect();
        match self.tn(idx) {
            "IFCPOLYLINE" => {
                let points = self.refs(self.attr(idx, "Points").as_ref());
                let points = points.into_iter().filter_map(|i| self.point(i));
                Some(steps(points.collect()))
            }
            "IFCINDEXEDPOLYCURVE" if self.attr(idx, "Segments").is_none() => {
                Some(steps(self.curve(idx, uns, 0)))
            }
            "IFCCIRCLE" => Some(vec![(TAU / self.angle_scale, self.chain(idx, uns))]),
            "IFCTRIMMEDCURVE" => {
                let points = self.curve(idx, uns, 0);
                let basis = self.attr(idx, "BasisCurve").and_then(|v| self.r(&v))?;
                let long = |r: f64| {
                    let turn =
                        |w: &[DVec3]| (w[0].distance(w[1]) / (2.0 * r)).min(1.0).asin() * 2.0;
                    points.windows(2).map(turn).sum::<f64>() / self.angle_scale
                };
                let length = match self.tn(basis) {
                    "IFCLINE" => {
                        let way = self.attr(basis, "Dir").and_then(|v| self.r(&v))?;
                        points.first()?.distance(*points.last()?) / self.vector(way)?.length()
                    }
                    "IFCCIRCLE" => long(self.attr(basis, "Radius")?.as_f64()?),
                    _ => return None,
                };
                (length.is_finite() && length > 0.0).then(|| vec![(length, points)])
            }
            "IFCCOMPOSITECURVE" => {
                let mut out = Vec::new();
                for s in self.refs(self.attr(idx, "Segments").as_ref()) {
                    if self.tn(s) != "IFCCOMPOSITECURVESEGMENT" {
                        return None;
                    }
                    let parent = self.attr(s, "ParentCurve").and_then(|v| self.r(&v))?;
                    let mut pieces = self.pieces(parent, uns, depth + 1)?;
                    if self.attr(s, "SameSense") == Some(Value::Enum("F".into())) {
                        pieces.reverse();
                        pieces.iter_mut().for_each(|p| p.1.reverse());
                    }
                    out.extend(pieces);
                }
                Some(out)
            }
            _ => None,
        }
    }

    // ----- profiles --------------------------------------------------------------------------

    pub(crate) fn profile(&self, idx: u32, uns: &mut Vec<u16>, depth: u32) -> Vec<Polygon> {
        if depth > 8 {
            return Vec::new();
        }
        let Some(p) = self.params(idx) else {
            return Vec::new();
        };
        let f = |n: &str| self.f(idx, &p, n).unwrap_or(0.0);
        // How steep the inner side of a flange is. The thickness given is that in its middle; one
        // that would leave nothing at the end can't be right.
        let slope = |n: &str, length: f64, thickness: f64| {
            let k = (f(n) * self.angle_scale).tan();
            let fits = k.is_finite() && k.abs() * length / 2.0 <= thickness;
            if fits {
                k
            } else {
                0.0
            }
        };
        let tn = self.tn(idx).to_string();
        let mut polys = match tn.as_str() {
            "IFCROUNDEDRECTANGLEPROFILEDEF" => {
                let half = DVec2::new(f("XDim"), f("YDim")) / 2.0;
                let r = f("RoundingRadius").clamp(0.0, half.min_element().max(0.0));
                let n = self.segs(r).div_ceil(4);
                let corner = |k: usize| {
                    let a = k as f64 * TAU / 4.0;
                    let to = DVec2::from_angle(a + TAU / 8.0).signum() * (half - r);
                    let turn = move |i| a + TAU / 4.0 * i as f64 / n as f64;
                    (0..=n).map(move |i| to + DVec2::from_angle(turn(i)) * r)
                };
                vec![Polygon {
                    outer: (0..4).flat_map(corner).collect(),
                    holes: vec![],
                }]
            }
            "IFCRECTANGLEPROFILEDEF" => {
                vec![Polygon {
                    outer: rect(f("XDim"), f("YDim")),
                    holes: vec![],
                }]
            }
            "IFCRECTANGLEHOLLOWPROFILEDEF" => {
                let t = f("WallThickness");
                vec![Polygon {
                    outer: rect(f("XDim"), f("YDim")),
                    holes: vec![rect(f("XDim") - 2.0 * t, f("YDim") - 2.0 * t)],
                }]
            }
            "IFCCIRCLEPROFILEDEF" => {
                let r = f("Radius");
                vec![Polygon {
                    outer: circle(r, r, r, self.segs(r)),
                    holes: vec![],
                }]
            }
            "IFCCIRCLEHOLLOWPROFILEDEF" => {
                let (r, t) = (f("Radius"), f("WallThickness"));
                vec![Polygon {
                    outer: circle(r, r, r, self.segs(r)),
                    holes: vec![circle(r - t, r - t, r - t, self.segs(r))],
                }]
            }
            "IFCELLIPSEPROFILEDEF" => {
                vec![Polygon {
                    outer: circle(
                        0.0,
                        f("SemiAxis1"),
                        f("SemiAxis2"),
                        self.segs(f("SemiAxis1").max(f("SemiAxis2"))),
                    ),
                    holes: vec![],
                }]
            }
            "IFCISHAPEPROFILEDEF" | "IFCASYMMETRICISHAPEPROFILEDEF" => {
                let bw = self
                    .f(idx, &p, "OverallWidth")
                    .or_else(|| self.f(idx, &p, "BottomFlangeWidth"))
                    .unwrap_or(0.0);
                let tw_ = self.f(idx, &p, "TopFlangeWidth").unwrap_or(bw);
                let d = f("OverallDepth");
                let web = f("WebThickness");
                let bt = self
                    .f(idx, &p, "FlangeThickness")
                    .or_else(|| self.f(idx, &p, "BottomFlangeThickness"))
                    .unwrap_or(0.0);
                let tt = self.f(idx, &p, "TopFlangeThickness").unwrap_or(bt);
                let (h, bx, tx, w) = (d / 2.0, bw / 2.0, tw_ / 2.0, web / 2.0);
                let one = slope("FlangeSlope", 0.0, 0.0);
                let of = |n: &str, x: f64, t: f64| match one {
                    0.0 => slope(n, x - w, t) * (x - w) / 2.0,
                    _ => slope("FlangeSlope", x - w, t) * (x - w) / 2.0,
                };
                // How much thicker at the web, and thinner at the end.
                let (bs, ts) = (
                    of("BottomFlangeSlope", bx, bt),
                    of("TopFlangeSlope", tx, tt),
                );
                let o = [
                    (-bx, -h),
                    (bx, -h),
                    (bx, -h + bt - bs),
                    (w, -h + bt + bs),
                    (w, h - tt - ts),
                    (tx, h - tt + ts),
                    (tx, h),
                    (-tx, h),
                    (-tx, h - tt + ts),
                    (-w, h - tt - ts),
                    (-w, -h + bt + bs),
                    (-bx, -h + bt - bs),
                ];
                vec![Polygon {
                    outer: o.iter().map(|&(x, y)| DVec2::new(x, y)).collect(),
                    holes: vec![],
                }]
            }
            "IFCLSHAPEPROFILEDEF" => {
                let d = f("Depth");
                let w = self.f(idx, &p, "Width").unwrap_or(d);
                let t = f("Thickness");
                let (x0, y0) = (-w / 2.0, -d / 2.0);
                // Each leg has its thickness halfway; the inner faces meet in the corner.
                let k = slope("LegSlope", w.max(d) - t, t);
                let (mx, my) = ((w + t) / 2.0, (d + t) / 2.0);
                let corner = |a: f64, b: f64| (t + k * (b - t) - k * k * a) / (1.0 - k * k);
                let o = [
                    (x0, y0),
                    (x0 + w, y0),
                    (x0 + w, y0 + t - k * (w - mx)),
                    (x0 + corner(mx, my), y0 + corner(my, mx)),
                    (x0 + t - k * (d - my), y0 + d),
                    (x0, y0 + d),
                ];
                vec![Polygon {
                    outer: o.iter().map(|&(x, y)| DVec2::new(x, y)).collect(),
                    holes: vec![],
                }]
            }
            "IFCUSHAPEPROFILEDEF" => {
                let (d, w, tw, tf) = (
                    f("Depth"),
                    f("FlangeWidth"),
                    f("WebThickness"),
                    f("FlangeThickness"),
                );
                let (x0, h) = (-w / 2.0, d / 2.0);
                let s = slope("FlangeSlope", w - tw, tf) * (w - tw) / 2.0;
                let o = [
                    (x0, -h),
                    (x0 + w, -h),
                    (x0 + w, -h + tf - s),
                    (x0 + tw, -h + tf + s),
                    (x0 + tw, h - tf - s),
                    (x0 + w, h - tf + s),
                    (x0 + w, h),
                    (x0, h),
                ];
                vec![Polygon {
                    outer: o.iter().map(|&(x, y)| DVec2::new(x, y)).collect(),
                    holes: vec![],
                }]
            }
            "IFCTSHAPEPROFILEDEF" => {
                let (d, w, tw, tf) = (
                    f("Depth"),
                    f("FlangeWidth"),
                    f("WebThickness"),
                    f("FlangeThickness"),
                );
                let (h, x, t) = (d / 2.0, w / 2.0, tw / 2.0);
                let (kf, kw) = (
                    slope("FlangeSlope", x - t, tf),
                    slope("WebSlope", d - tf, t),
                );
                // Half the web at the end and at the flange, and the flange at both ends.
                let (mx, my) = ((x + t) / 2.0, -tf / 2.0);
                let end = t + kw * (-h - my);
                let cx = (t + kw * (h - tf - kf * mx - my)) / (1.0 - kw * kf);
                let (cy, tip) = (h - tf - kf * (mx - cx), h - tf + kf * (x - mx));
                let o = [
                    (-end, -h),
                    (end, -h),
                    (cx, cy),
                    (x, tip),
                    (x, h),
                    (-x, h),
                    (-x, tip),
                    (-cx, cy),
                ];
                vec![Polygon {
                    outer: o.iter().map(|&(x, y)| DVec2::new(x, y)).collect(),
                    holes: vec![],
                }]
            }
            "IFCTRAPEZIUMPROFILEDEF" => {
                let (b, t, x) = (f("BottomXDim"), f("TopXDim"), f("TopXOffset"));
                let h = f("YDim") / 2.0;
                // The middle of the box around it is its origin.
                let mid = (x.min(0.0) + b.max(x + t)) / 2.0;
                let o = [(0.0, -h), (b, -h), (x + t, h), (x, h)];
                vec![Polygon {
                    outer: o.iter().map(|&(x, y)| DVec2::new(x - mid, y)).collect(),
                    holes: vec![],
                }]
            }
            // (IFC2X3. Rail F has a base as wide as its head.)
            "IFCCRANERAILASHAPEPROFILEDEF" | "IFCCRANERAILFSHAPEPROFILEDEF" => {
                let (h, head, web) = (
                    f("OverallHeight") / 2.0,
                    f("HeadWidth") / 2.0,
                    f("WebThickness") / 2.0,
                );
                let base = self.f(idx, &p, "BaseWidth2").map_or(head, |b| b / 2.0);
                let mut right = vec![
                    (base, -h),
                    (base, -h + f("BaseDepth1")),
                    (web, -h + f("BaseDepth2")),
                    (web, h - f("HeadDepth2")),
                    (head, h - f("HeadDepth3")),
                    (head, h),
                ];
                if let Some(b) = self.f(idx, &p, "BaseWidth4") {
                    right.insert(2, (b / 2.0, -h + f("BaseDepth3")));
                }
                let left: Vec<_> = right.iter().rev().map(|&(x, y)| (-x, y)).collect();
                right.extend(left);
                vec![Polygon {
                    outer: right.iter().map(|&(x, y)| DVec2::new(x, y)).collect(),
                    holes: vec![],
                }]
            }
            // As thick to both sides, with straight ends.
            "IFCCENTERLINEPROFILEDEF" => {
                let line = self.a(idx, &p, "Curve").and_then(|v| self.r(v));
                let mut line = line.map_or(Vec::new(), |c| self.chain(c, uns));
                line.dedup_by(|a, b| a.distance_squared(*b) < 1e-18);
                let side = |by: f64| -> Vec<DVec2> {
                    let l = crate::along::offset(&line, by, DVec3::Z);
                    l.into_iter().map(|q| q.truncate()).collect()
                };
                let half = f("Thickness") / 2.0;
                let (mut left, mut right) = (side(half), side(-half));
                let closed =
                    line.len() > 3 && line[0].distance_squared(line[line.len() - 1]) < 1e-18;
                let holes = if closed {
                    let size = |r: &[DVec2]| {
                        let turn = r.windows(2).map(|w| w[0].perp_dot(w[1]));
                        turn.sum::<f64>().abs()
                    };
                    if size(&right) > size(&left) {
                        std::mem::swap(&mut left, &mut right);
                    }
                    vec![clean_ring(right)]
                } else {
                    left.extend(right.into_iter().rev());
                    vec![]
                };
                vec![Polygon { outer: left, holes }]
            }
            "IFCCSHAPEPROFILEDEF" => {
                let (d, w, t, g) = (f("Depth"), f("Width"), f("WallThickness"), f("Girth"));
                let (x, h) = (w / 2.0, d / 2.0);
                let o = [
                    (-x, -h),
                    (x, -h),
                    (x, -h + g),
                    (x - t, -h + g),
                    (x - t, -h + t),
                    (-x + t, -h + t),
                    (-x + t, h - t),
                    (x - t, h - t),
                    (x - t, h - g),
                    (x, h - g),
                    (x, h),
                    (-x, h),
                ];
                vec![Polygon {
                    outer: o.iter().map(|&(x, y)| DVec2::new(x, y)).collect(),
                    holes: vec![],
                }]
            }
            "IFCZSHAPEPROFILEDEF" => {
                let (d, w, tw, tf) = (
                    f("Depth"),
                    f("FlangeWidth"),
                    f("WebThickness"),
                    f("FlangeThickness"),
                );
                let (h, t) = (d / 2.0, tw / 2.0);
                let o = [
                    (-t - w + tw, -h),
                    (t, -h),
                    (t, h - tf),
                    (t + w - tw, h - tf),
                    (t + w - tw, h),
                    (-t, h),
                    (-t, -h + tf),
                    (-t - w + tw, -h + tf),
                ];
                vec![Polygon {
                    outer: o.iter().map(|&(x, y)| DVec2::new(x, y)).collect(),
                    holes: vec![],
                }]
            }
            "IFCARBITRARYCLOSEDPROFILEDEF" | "IFCARBITRARYPROFILEDEFWITHVOIDS" => {
                let outer = self
                    .a(idx, &p, "OuterCurve")
                    .and_then(|v| self.r(v))
                    .map(|c| self.curve(c, uns, 0))
                    .unwrap_or_default();
                let holes = self
                    .refs(self.a(idx, &p, "InnerCurves"))
                    .into_iter()
                    .map(|c| {
                        clean_ring(
                            self.curve(c, uns, 0)
                                .into_iter()
                                .map(|q| q.truncate())
                                .collect(),
                        )
                    })
                    .filter(|h| h.len() >= 3)
                    .collect();
                vec![Polygon {
                    outer: outer.into_iter().map(|q| q.truncate()).collect(),
                    holes,
                }]
            }
            "IFCDERIVEDPROFILEDEF" | "IFCMIRROREDPROFILEDEF" => {
                let mirrored = DMat4::from_scale(DVec3::new(-1.0, 1.0, 1.0));
                let op = self
                    .a(idx, &p, "Operator")
                    .and_then(|v| self.r(v))
                    .map(|o| self.cto(o))
                    .unwrap_or(match tn.as_str() {
                        "IFCMIRROREDPROFILEDEF" => mirrored,
                        _ => DMat4::IDENTITY,
                    });
                let parent = self
                    .a(idx, &p, "ParentProfile")
                    .and_then(|v| self.r(v))
                    .map(|pp| self.profile(pp, uns, depth + 1))
                    .unwrap_or_default();
                let tf = |v: &DVec2| op.transform_point3(v.extend(0.0)).truncate();
                return parent
                    .into_iter()
                    .map(|pl| Polygon {
                        outer: pl.outer.iter().map(tf).collect(),
                        holes: pl
                            .holes
                            .iter()
                            .map(|h| h.iter().map(tf).collect())
                            .collect(),
                    })
                    .collect();
            }
            "IFCCOMPOSITEPROFILEDEF" => {
                return self
                    .refs(self.a(idx, &p, "Profiles"))
                    .into_iter()
                    .flat_map(|pp| self.profile(pp, uns, depth + 1))
                    .collect();
            }
            _ => {
                uns.push(self.m.recs[idx as usize].ty);
                Vec::new()
            }
        };
        // Parametric profiles have an optional Position.
        if let Some(pos) = self.a(idx, &p, "Position").and_then(|v| self.r(v)) {
            let pm = self.axis2(pos);
            let tf = |v: &DVec2| pm.transform_point3(v.extend(0.0)).truncate();
            for pl in &mut polys {
                pl.outer = pl.outer.iter().map(tf).collect();
                for h in &mut pl.holes {
                    *h = h.iter().map(tf).collect();
                }
            }
        }
        for pl in &mut polys {
            pl.outer = clean_ring(std::mem::take(&mut pl.outer));
        }
        polys.retain(|pl| pl.outer.len() >= 3);
        polys
    }
}

/// Circular arc through three points.
fn arc3(a: DVec3, b: DVec3, c: DVec3, segs: impl Fn(f64) -> usize) -> Vec<DVec3> {
    let ab = b - a;
    let ac = c - a;
    let n = ab.cross(ac);
    let n2 = n.length_squared();
    if n2 < 1e-24 {
        return vec![a, b, c];
    }
    let center =
        a + (n.cross(ab) * ac.length_squared() + ac.cross(n) * ab.length_squared()) / (2.0 * n2);
    let r = (a - center).length();
    let u = (a - center).normalize();
    let nn = n.normalize();
    let v = nn.cross(u);
    let angle_of = |p: DVec3| {
        let d = p - center;
        let mut t = d.dot(v).atan2(d.dot(u));
        if t < 0.0 {
            t += TAU;
        }
        t
    };
    let total = angle_of(c);
    let segs = ((total / TAU) * segs(r) as f64).ceil().max(2.0) as usize;
    (0..=segs)
        .map(|i| {
            let t = total * i as f64 / segs as f64;
            center + (u * t.cos() + v * t.sin()) * r
        })
        .collect()
}

pub(crate) fn triangulate(poly: &Polygon) -> Vec<usize> {
    let mut flat = Vec::with_capacity(
        (poly.outer.len() + poly.holes.iter().map(|h| h.len()).sum::<usize>()) * 2,
    );
    let mut holes = Vec::new();
    for q in &poly.outer {
        flat.extend_from_slice(&[q.x, q.y]);
    }
    let mut n = poly.outer.len();
    for h in &poly.holes {
        holes.push(n);
        for q in h {
            flat.extend_from_slice(&[q.x, q.y]);
        }
        n += h.len();
    }
    earcutr::earcut(&flat, &holes, 2).unwrap_or_default()
}

pub(crate) fn rings(poly: &Polygon) -> Vec<&Vec<DVec2>> {
    std::iter::once(&poly.outer)
        .chain(poly.holes.iter())
        .collect()
}

/// Outer ring counter-clockwise, holes clockwise, so the faces of a solid agree.
fn wound(poly: &Polygon) -> Polygon {
    let area = |r: &[DVec2]| -> f64 {
        (0..r.len())
            .map(|i| r[i].perp_dot(r[(i + 1) % r.len()]))
            .sum::<f64>()
    };
    let mut p = poly.clone();
    if area(&p.outer) < 0.0 {
        p.outer.reverse();
    }
    for h in &mut p.holes {
        if area(h) > 0.0 {
            h.reverse();
        }
    }
    p
}

/// Two shapes with as many points in each ring, that belong to each other. None if they have not
/// as many holes.
pub(crate) fn matched(a: &Polygon, b: &Polygon) -> Option<(Polygon, Polygon)> {
    if a.holes.len() != b.holes.len() {
        return None;
    }
    let (mut a, mut b) = (wound(a), wound(b));
    let both = std::iter::once((&mut a.outer, &mut b.outer));
    for (p, q) in both.chain(a.holes.iter_mut().zip(&mut b.holes)) {
        if p.len() == q.len() {
            continue;
        }
        // Each gets points where the other one has them, by the way around.
        let (s, t) = (shares(p), shares(q));
        let mut all: Vec<f64> = s.iter().chain(&t).copied().collect();
        all.sort_by(f64::total_cmp);
        all.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
        let at = |ring: &[DVec2], shares: &[f64], x: f64| {
            let i = shares.partition_point(|&s| s <= x).max(1) - 1;
            let next = shares.get(i + 1).copied().unwrap_or(1.0);
            let part = (x - shares[i]) / (next - shares[i]).max(1e-12);
            ring[i].lerp(ring[(i + 1) % ring.len()], part)
        };
        (*p, *q) = (
            all.iter().map(|&x| at(p, &s, x)).collect(),
            all.iter().map(|&x| at(q, &t, x)).collect(),
        );
    }
    Some((a, b))
}

/// Which part of the way around a ring each of its points is at.
fn shares(ring: &[DVec2]) -> Vec<f64> {
    let next = |i: usize| ring[(i + 1) % ring.len()];
    let sides: Vec<f64> = (0..ring.len()).map(|i| ring[i].distance(next(i))).collect();
    let total = sides.iter().sum::<f64>().max(1e-300);
    let mut at = 0.0;
    let share = |s: &f64| {
        let now = at / total;
        at += s;
        now
    };
    sides.iter().map(share).collect()
}

/// A flat shape with a point above it.
fn pointed(base: &[DVec2], top: DVec3, xf: &DMat4, mesh: &mut Mesh) {
    let (b, n) = (mesh.base(), base.len() as u32);
    let ring = base.iter().map(|q| xf.transform_point3(q.extend(0.0)));
    mesh.positions.extend(ring);
    mesh.positions.push(xf.transform_point3(top));
    for i in 0..n {
        mesh.indices.extend([b + i, b + (i + 1) % n, b + n]);
    }
    for i in 1..n - 1 {
        mesh.indices.extend([b, b + i + 1, b + i]);
    }
}

fn ball(r: f64, sides: usize, xf: &DMat4, mesh: &mut Mesh) {
    // (Not too many: it may be used to cut.)
    let n = sides.clamp(16, 96) as u32;
    let rows = n / 2;
    let b = mesh.base();
    let mut add = |p: DVec3| mesh.positions.push(xf.transform_point3(p * r));
    add(DVec3::NEG_Z);
    add(DVec3::Z);
    for i in 1..rows {
        let up = (i as f64 / rows as f64 - 0.5) * TAU / 2.0;
        for k in 0..n {
            let around = DVec2::from_angle(TAU * k as f64 / n as f64);
            add((around * up.cos()).extend(up.sin()));
        }
    }
    let at = |i: u32, k: u32| b + 2 + (i - 1) * n + k % n;
    for k in 0..n {
        mesh.indices.extend([b, at(1, k + 1), at(1, k)]);
        mesh.indices
            .extend([b + 1, at(rows - 1, k), at(rows - 1, k + 1)]);
        for i in 1..rows - 1 {
            let (p, q) = (at(i, k), at(i, k + 1));
            mesh.indices.extend([p, q, q + n, p, q + n, p + n]);
        }
    }
}

fn extrude(poly: &Polygon, v: DVec3, xf: &DMat4, mesh: &mut Mesh) {
    loft(poly, None, v, xf, mesh)
}

/// From a flat shape to the same or another one (see [`matched`]) at `v`.
fn loft(poly: &Polygon, end: Option<&Polygon>, v: DVec3, xf: &DMat4, mesh: &mut Mesh) {
    let poly = &wound(poly);
    let tris = triangulate(poly);
    let points = |p| -> Vec<DVec2> { rings(p).into_iter().flatten().copied().collect() };
    let all = points(poly);
    let n = all.len() as u32;
    let b = mesh.base();
    for q in &all {
        mesh.positions.push(xf.transform_point3(q.extend(0.0)));
    }
    for q in end.map(points).as_ref().unwrap_or(&all) {
        mesh.positions.push(xf.transform_point3(q.extend(0.0) + v));
    }
    for t in tris.chunks_exact(3) {
        let (i, j, k) = (t[0] as u32, t[1] as u32, t[2] as u32);
        mesh.indices.extend_from_slice(&[b + i, b + k, b + j]);
    }
    for t in end
        .map(triangulate)
        .as_ref()
        .unwrap_or(&tris)
        .chunks_exact(3)
    {
        let (i, j, k) = (t[0] as u32, t[1] as u32, t[2] as u32);
        mesh.indices
            .extend_from_slice(&[b + n + i, b + n + j, b + n + k]);
    }
    let mut start = 0u32;
    for r in rings(poly) {
        let len = r.len() as u32;
        for i in 0..len {
            let a = start + i;
            let c = start + (i + 1) % len;
            mesh.indices
                .extend_from_slice(&[b + a, b + c, b + n + c, b + a, b + n + c, b + n + a]);
        }
        start += len;
    }
}

fn revolve(
    poly: &Polygon,
    end: Option<&Polygon>,
    (aloc, adir): (DVec3, DVec3),
    angle: f64,
    unit: f64,
    xf: &DMat4,
    mesh: &mut Mesh,
) {
    let poly = &wound(poly);
    let angle = angle.clamp(-TAU, TAU);
    // Sides from the point farthest from the axis.
    let axis_n = adir.normalize_or(DVec3::Z);
    let reach = rings(poly)
        .into_iter()
        .chain(end.map(rings).unwrap_or_default())
        .flatten()
        .map(|q| {
            let d = q.extend(0.0) - aloc;
            (d - axis_n * d.dot(axis_n)).length()
        })
        .fold(0.0f64, f64::max);
    let steps = ((angle.abs() / TAU) * circle_segments(reach, unit) as f64)
        .ceil()
        .max(2.0) as usize;
    let all: Vec<DVec2> = rings(poly).into_iter().flatten().copied().collect();
    let last: Option<Vec<DVec2>> = end.map(|e| rings(e).into_iter().flatten().copied().collect());
    let n = all.len() as u32;
    let b = mesh.base();
    let axis = adir.normalize_or(DVec3::Z);
    for s in 0..=steps {
        let rot = DMat4::from_translation(aloc)
            * DMat4::from_axis_angle(axis, angle * s as f64 / steps as f64)
            * DMat4::from_translation(-aloc);
        for (i, q) in all.iter().enumerate() {
            let q = match &last {
                Some(l) => q.lerp(l[i], s as f64 / steps as f64),
                None => *q,
            };
            mesh.positions
                .push(xf.transform_point3(rot.transform_point3(q.extend(0.0))));
        }
    }
    let mut start = 0u32;
    for r in rings(poly) {
        let len = r.len() as u32;
        for s in 0..steps as u32 {
            for i in 0..len {
                let a = start + i;
                let c = start + (i + 1) % len;
                let (o0, o1) = (b + s * n, b + (s + 1) * n);
                mesh.indices
                    .extend_from_slice(&[o0 + a, o0 + c, o1 + c, o0 + a, o1 + c, o1 + a]);
            }
        }
        start += len;
    }
    if angle.abs() < TAU - 1e-9 || end.is_some() {
        let tris = triangulate(poly);
        let last = b + steps as u32 * n;
        for t in tris.chunks_exact(3) {
            let (i, j, k) = (t[0] as u32, t[1] as u32, t[2] as u32);
            mesh.indices.extend_from_slice(&[b + i, b + k, b + j]);
        }
        for t in end
            .map(triangulate)
            .as_ref()
            .unwrap_or(&tris)
            .chunks_exact(3)
        {
            let (i, j, k) = (t[0] as u32, t[1] as u32, t[2] as u32);
            mesh.indices
                .extend_from_slice(&[last + i, last + j, last + k]);
        }
    }
}

/// A round bar along a line; hollow if the inner radius is not 0.
fn pipe(pts: &[DVec3], r: f64, inner: f64, segs: usize, xf: &DMat4, mesh: &mut Mesh) {
    let pts: Vec<DVec3> = pts.iter().map(|q| xf.transform_point3(*q)).collect();
    if pts.len() < 2 || r <= 0.0 {
        return;
    }
    let scale = xf.x_axis.truncate().length();
    let (r, inner) = (r * scale, inner.max(0.0) * scale);
    let mut inside: Vec<DVec3> = Vec::new();
    let seg = segs.max(3);
    let b = mesh.base();
    let mut normal: Option<DVec3> = None;
    for i in 0..pts.len() {
        let t = if i == 0 {
            pts[1] - pts[0]
        } else if i == pts.len() - 1 {
            pts[i] - pts[i - 1]
        } else {
            (pts[i + 1] - pts[i]).normalize_or_zero() + (pts[i] - pts[i - 1]).normalize_or_zero()
        }
        .normalize_or(DVec3::Z);
        // Parallel transport of the ring orientation.
        let mut nrm = normal.unwrap_or_else(|| t.any_orthonormal_vector());
        nrm = (nrm - t * nrm.dot(t)).normalize_or(t.any_orthonormal_vector());
        normal = Some(nrm);
        let bin = t.cross(nrm);
        // At a bend the ring is a mitre: stretched across the bend so both runs keep their
        // full radius.
        let (bend, stretch) = if i > 0 && i < pts.len() - 1 {
            let t1 = (pts[i] - pts[i - 1]).normalize_or_zero();
            let t2 = (pts[i + 1] - pts[i]).normalize_or_zero();
            let k = (t2 - t1).normalize_or_zero();
            let c = t.dot(t1).clamp(0.25, 1.0);
            (k, 1.0 / c)
        } else {
            (DVec3::ZERO, 1.0)
        };
        for k in 0..seg {
            let a = TAU * k as f64 / seg as f64;
            let w = nrm * a.cos() + bin * a.sin();
            let w = w + bend * (w.dot(bend) * (stretch - 1.0));
            mesh.positions.push(pts[i] + w * r);
            if inner > 0.0 {
                inside.push(pts[i] + w * inner);
            }
        }
    }
    let seg = seg as u32;
    for i in 0..pts.len() as u32 - 1 {
        for k in 0..seg {
            let a = b + i * seg + k;
            let c = b + i * seg + (k + 1) % seg;
            mesh.indices
                .extend_from_slice(&[a, c, c + seg, a, c + seg, a + seg]);
        }
    }
    // End caps.
    let last = b + (pts.len() as u32 - 1) * seg;
    if inner > 0.0 {
        let to = mesh.base() - b;
        mesh.positions.extend(inside);
        for i in 0..pts.len() as u32 - 1 {
            for k in 0..seg {
                let a = b + to + i * seg + k;
                let c = b + to + i * seg + (k + 1) % seg;
                mesh.indices.extend([a, c + seg, c, a, a + seg, c + seg]);
            }
        }
        for k in 0..seg {
            let next = (k + 1) % seg;
            let (a, c) = (b + k, b + next);
            mesh.indices.extend([a, c + to, c, a, a + to, c + to]);
            let (a, c) = (last + k, last + next);
            mesh.indices.extend([a, c, c + to, a, c + to, a + to]);
        }
        return;
    }
    for k in 1..seg - 1 {
        mesh.indices
            .extend_from_slice(&[b, b + k + 1, b + k, last, last + k, last + k + 1]);
    }
}
