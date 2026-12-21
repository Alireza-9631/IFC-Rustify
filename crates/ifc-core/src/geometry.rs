//! Triangulated geometry for IFC products.
//!
//! Supported: local placements, extrusions of parametric and arbitrary profiles (with holes),
//! revolved solids, swept disks (pipes), blocks and cylinders, triangulated and polygonal face
//! sets, faceted B-reps, shell/face based surface models, bounding boxes and mapped items
//! (shared geometry, returned once and instanced). Boolean results show their first operand,
//! so openings are not cut yet.
//!
//! Coordinates are returned as f32 relative to [`Geometry::origin`] so that models far from
//! the world origin keep their precision.

use crate::model::{flags, Model};
use crate::step::Value;
use glam::{DMat4, DVec2, DVec3, DVec4};
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use std::f64::consts::TAU;
use std::sync::atomic::{AtomicUsize, Ordering};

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

#[derive(Default)]
pub struct Geometry {
    pub origin: [f64; 3],
    /// Meshes of `IfcRepresentationMap`s, in their own coordinates.
    pub shared: Vec<MeshF>,
    /// Product-specific meshes, already in world coordinates (relative to origin).
    pub inline: Vec<(u32, MeshF)>,
    pub instances: Vec<Instance>,
    /// Per product index: min and max corner, or NaN when it has no geometry.
    pub product_bounds: Vec<[f32; 6]>,
    pub bounds: [f32; 6],
    pub products_with_geometry: usize,
    pub triangles: usize,
    /// Geometry item types that are not supported yet, with counts.
    pub unsupported: Vec<(String, usize)>,
    pub seconds: f32,
}

const CIRCLE_SEGMENTS: usize = 24;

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

    // Shared meshes for every representation map used by a mapped item.
    let map_recs: Vec<u32> = (0..m.len() as u32)
        .filter(|&i| m.type_name(i) == "IFCREPRESENTATIONMAP")
        .collect();
    let shared_results: Vec<(MeshF, Vec<u16>)> = map_recs
        .par_iter()
        .map(|&rm| {
            let mut mesh = Mesh::default();
            let mut uns = Vec::new();
            if let Some(rep) = cx.attr(rm, "MappedRepresentation").and_then(|v| cx.r(&v)) {
                cx.representation(rep, &DMat4::IDENTITY, &mut mesh, &mut uns, 0);
            }
            (mesh.to_f32(DVec3::ZERO), uns)
        })
        .collect();
    let shared_of: FxHashMap<u32, u32> = map_recs
        .iter()
        .enumerate()
        .map(|(i, &r)| (r, i as u32))
        .collect();
    let mut unsupported: FxHashMap<u16, usize> = FxHashMap::default();
    let mut shared = Vec::with_capacity(shared_results.len());
    for (mesh, uns) in shared_results {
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
        inline: Option<MeshF>,
        instances: Vec<Instance>,
        bounds: Option<(DVec3, DVec3)>,
        unsupported: Vec<u16>,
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
                .map(|pl| cx.placement(pl, 0))
                .unwrap_or(DMat4::IDENTITY);
            if let Some(pds) = cx.attr(rec, "Representation").and_then(|v| cx.r(&v)) {
                if let Some(rep) = cx.best_representation(pds) {
                    cx.representation_top(rep, &world, &mut mesh, &mut maps, &mut uns);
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
            let mut instances = Vec::new();
            for (map_rec, xf) in maps {
                let Some(&s) = shared_of.get(&map_rec) else {
                    continue;
                };
                let Some((lo, hi)) = shared_bounds[s as usize] else {
                    continue;
                };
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
            Out {
                product: pi,
                inline,
                instances,
                bounds,
                unsupported: uns,
            }
        })
        .collect();

    let mut g = Geometry {
        origin: origin.to_array(),
        product_bounds: vec![[f32::NAN; 6]; m.products.len()],
        ..Default::default()
    };
    let mut lo = DVec3::splat(f64::INFINITY);
    let mut hi = DVec3::splat(f64::NEG_INFINITY);
    for o in outs {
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
            g.inline.push((o.product, mesh));
        }
        for inst in o.instances {
            g.triangles += shared[inst.shared as usize].triangles();
            g.instances.push(inst);
        }
    }
    g.instances.sort_by_key(|i| i.shared);
    g.shared = shared;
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
struct Mesh {
    positions: Vec<DVec3>,
    indices: Vec<u32>,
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
    fn add_face(&mut self, loops: &[Vec<DVec3>]) {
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
struct Polygon {
    outer: Vec<DVec2>,
    holes: Vec<Vec<DVec2>>,
}

fn clean_ring(mut r: Vec<DVec2>) -> Vec<DVec2> {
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

struct Ctx<'a> {
    m: &'a Model,
    angle_scale: f64,
}

impl<'a> Ctx<'a> {
    fn new(m: &'a Model) -> Self {
        let mut cx = Ctx {
            m,
            angle_scale: 1.0,
        };
        // Plane angle unit: a conversion based unit (degrees) changes the scale.
        for i in 0..m.len() as u32 {
            if m.type_name(i) == "IFCCONVERSIONBASEDUNIT" {
                let Some(p) = cx.params(i) else { continue };
                if cx.a(i, &p, "UnitType") == Some(&Value::Enum("PLANEANGLEUNIT".into())) {
                    let f = cx
                        .a(i, &p, "ConversionFactor")
                        .and_then(|v| cx.r(v))
                        .and_then(|mw| cx.attr(mw, "ValueComponent"))
                        .and_then(|v| v.as_f64());
                    if let Some(f) = f.filter(|f| *f > 0.0) {
                        cx.angle_scale = f;
                    }
                }
            }
        }
        cx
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

    fn attr(&self, idx: u32, name: &str) -> Option<Value> {
        let p = self.params(idx)?;
        self.a(idx, &p, name).cloned()
    }

    fn r(&self, v: &Value) -> Option<u32> {
        v.as_ref_id().and_then(|id| self.m.idx_of(id))
    }

    fn f(&self, idx: u32, p: &[Value], name: &str) -> Option<f64> {
        self.a(idx, p, name).and_then(|v| v.as_f64())
    }

    fn refs(&self, v: Option<&Value>) -> Vec<u32> {
        match v {
            Some(Value::List(l)) => l.iter().filter_map(|x| self.r(x)).collect(),
            Some(x) => self.r(x).into_iter().collect(),
            None => Vec::new(),
        }
    }

    fn tn(&self, idx: u32) -> &str {
        self.m.type_name(idx)
    }

    // ----- points, directions, placements ----------------------------------------------------

    fn point(&self, idx: u32) -> Option<DVec3> {
        let p = self.params(idx)?;
        let c = p.first()?.as_list()?;
        let g = |i: usize| c.get(i).and_then(|v| v.as_f64()).unwrap_or(0.0);
        Some(DVec3::new(g(0), g(1), g(2)))
    }

    fn dir(&self, idx: u32) -> Option<DVec3> {
        let d = self.point(idx)?;
        (d.length_squared() > 0.0).then(|| d.normalize())
    }

    fn opt_dir(&self, v: Option<&Value>) -> Option<DVec3> {
        v.and_then(|v| self.r(v)).and_then(|i| self.dir(i))
    }

    /// IfcAxis2Placement3D / 2D as a matrix.
    fn axis2(&self, idx: u32) -> DMat4 {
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
    fn placement(&self, idx: u32, depth: u32) -> DMat4 {
        if depth > 32 || self.tn(idx) != "IFCLOCALPLACEMENT" {
            return DMat4::IDENTITY;
        }
        let Some(p) = self.params(idx) else {
            return DMat4::IDENTITY;
        };
        let rel = self
            .a(idx, &p, "RelativePlacement")
            .and_then(|v| self.r(v))
            .map(|i| self.axis2(i))
            .unwrap_or(DMat4::IDENTITY);
        match self.a(idx, &p, "PlacementRelTo").and_then(|v| self.r(v)) {
            Some(parent) => self.placement(parent, depth + 1) * rel,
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
        let x0 = self.opt_dir(self.a(idx, &p, "Axis1")).unwrap_or(DVec3::X);
        let mut x = x0 - z * x0.dot(z);
        if x.length_squared() < 1e-12 {
            x = z.any_orthonormal_vector();
        }
        let x = x.normalize();
        let y = z.cross(x);
        DMat4::from_cols(
            (x * s).extend(0.0),
            (y * s2).extend(0.0),
            (z * s3).extend(0.0),
            origin.extend(1.0),
        )
    }

    // ----- representations -------------------------------------------------------------------

    fn best_representation(&self, pds: u32) -> Option<u32> {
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
    fn mapped(&self, item: u32) -> Option<(u32, DMat4)> {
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

    fn item(&self, idx: u32, xf: &DMat4, mesh: &mut Mesh, uns: &mut Vec<u16>, depth: u32) {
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
                    let polys = self.profile(prof, uns, 0);
                    let full = *xf * pos;
                    for poly in &polys {
                        extrude(poly, dir * depth_v, &full, mesh);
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
                    for poly in self.profile(prof, uns, 0) {
                        revolve(&poly, aloc, adir, angle, &full, mesh);
                    }
                }
            }
            "IFCSWEPTDISKSOLID" | "IFCSWEPTDISKSOLIDPOLYGONAL" => {
                let r = self.f(idx, &p, "Radius").unwrap_or(0.0);
                if let Some(c) = self.a(idx, &p, "Directrix").and_then(|v| self.r(v)) {
                    let pts = self.curve(c, uns, 0);
                    pipe(&pts, r, xf, mesh);
                }
            }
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
                    outer: circle(r, r, r, CIRCLE_SEGMENTS),
                    holes: vec![],
                };
                extrude(&poly, DVec3::new(0.0, 0.0, h), &(*xf * pos), mesh);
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
                // Not cut yet: show the first operand (and both for a union).
                let union = self.a(idx, &p, "Operator") == Some(&Value::Enum("UNION".into()));
                if let Some(a) = self.a(idx, &p, "FirstOperand").and_then(|v| self.r(v)) {
                    self.item(a, xf, mesh, uns, depth + 1);
                }
                if union {
                    if let Some(b) = self.a(idx, &p, "SecondOperand").and_then(|v| self.r(v)) {
                        self.item(b, xf, mesh, uns, depth + 1);
                    }
                }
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
            "IFCFACETEDBREP" | "IFCFACETEDBREPWITHVOIDS" => {
                if let Some(s) = self.a(idx, &p, "Outer").and_then(|v| self.r(v)) {
                    self.shell(s, xf, mesh);
                }
            }
            "IFCSHELLBASEDSURFACEMODEL" => {
                for s in self.refs(self.a(idx, &p, "SbsmBoundary")) {
                    self.shell(s, xf, mesh);
                }
            }
            "IFCFACEBASEDSURFACEMODEL" => {
                for s in self.refs(self.a(idx, &p, "FbsmFaces")) {
                    self.shell(s, xf, mesh);
                }
            }
            "IFCCLOSEDSHELL" | "IFCOPENSHELL" | "IFCCONNECTEDFACESET" => self.shell(idx, xf, mesh),
            // Curves, text and points are not drawn in 3D.
            "IFCPOLYLINE"
            | "IFCINDEXEDPOLYCURVE"
            | "IFCCOMPOSITECURVE"
            | "IFCTRIMMEDCURVE"
            | "IFCCIRCLE"
            | "IFCLINE"
            | "IFCGEOMETRICCURVESET"
            | "IFCGEOMETRICSET"
            | "IFCTEXTLITERAL"
            | "IFCTEXTLITERALWITHEXTENT"
            | "IFCCARTESIANPOINT"
            | "IFCANNOTATIONFILLAREA"
            | "IFCHALFSPACESOLID"
            | "IFCPOLYGONALBOUNDEDHALFSPACE" => return,
            _ => {
                uns.push(self.m.recs[idx as usize].ty);
                return;
            }
        }
        let _ = before;
    }

    fn shell(&self, idx: u32, xf: &DMat4, mesh: &mut Mesh) {
        let Some(p) = self.params(idx) else { return };
        for face in self.refs(self.a(idx, &p, "CfsFaces")) {
            let Some(fp) = self.params(face) else {
                continue;
            };
            let mut loops: Vec<Vec<DVec3>> = Vec::new();
            for b in self.refs(self.a(face, &fp, "Bounds")) {
                let Some(bp) = self.params(b) else { continue };
                let Some(lp) = self.a(b, &bp, "Bound").and_then(|v| self.r(v)) else {
                    continue;
                };
                if self.tn(lp) != "IFCPOLYLOOP" {
                    continue;
                }
                let pts: Vec<DVec3> = self
                    .refs(self.attr(lp, "Polygon").as_ref())
                    .into_iter()
                    .filter_map(|i| self.point(i))
                    .map(|q| xf.transform_point3(q))
                    .collect();
                if self.tn(b) == "IFCFACEOUTERBOUND" {
                    loops.insert(0, pts);
                } else {
                    loops.push(pts);
                }
            }
            mesh.add_face(&loops);
        }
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
    fn curve(&self, idx: u32, uns: &mut Vec<u16>, depth: u32) -> Vec<DVec3> {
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
                                arc3(ids[0], ids[1], ids[2])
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
            "IFCCOMPOSITECURVE"
            | "IFCCOMPOSITECURVEONSURFACE"
            | "IFCGRADIENTCURVE"
            | "IFCSEGMENTEDREFERENCECURVE" => {
                let mut out: Vec<DVec3> = Vec::new();
                for s in self.refs(self.a(idx, &p, "Segments")) {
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
                circle(rx, rx, ry, CIRCLE_SEGMENTS)
                    .into_iter()
                    .map(|q| pos.transform_point3(q.extend(0.0)))
                    .collect()
            }
            "IFCTRIMMEDCURVE" => self.trimmed(idx, &p, uns, depth),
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
                let n = (((a2 - a1) / TAU) * CIRCLE_SEGMENTS as f64).ceil().max(2.0) as usize;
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
            _ => self.curve(basis, uns, depth + 1),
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

    // ----- profiles --------------------------------------------------------------------------

    fn profile(&self, idx: u32, uns: &mut Vec<u16>, depth: u32) -> Vec<Polygon> {
        if depth > 8 {
            return Vec::new();
        }
        let Some(p) = self.params(idx) else {
            return Vec::new();
        };
        let f = |n: &str| self.f(idx, &p, n).unwrap_or(0.0);
        let tn = self.tn(idx).to_string();
        let mut polys = match tn.as_str() {
            "IFCRECTANGLEPROFILEDEF" | "IFCROUNDEDRECTANGLEPROFILEDEF" => {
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
                    outer: circle(r, r, r, CIRCLE_SEGMENTS),
                    holes: vec![],
                }]
            }
            "IFCCIRCLEHOLLOWPROFILEDEF" => {
                let (r, t) = (f("Radius"), f("WallThickness"));
                vec![Polygon {
                    outer: circle(r, r, r, CIRCLE_SEGMENTS),
                    holes: vec![circle(r - t, r - t, r - t, CIRCLE_SEGMENTS)],
                }]
            }
            "IFCELLIPSEPROFILEDEF" => {
                vec![Polygon {
                    outer: circle(0.0, f("SemiAxis1"), f("SemiAxis2"), CIRCLE_SEGMENTS),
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
                let o = [
                    (-bx, -h),
                    (bx, -h),
                    (bx, -h + bt),
                    (w, -h + bt),
                    (w, h - tt),
                    (tx, h - tt),
                    (tx, h),
                    (-tx, h),
                    (-tx, h - tt),
                    (-w, h - tt),
                    (-w, -h + bt),
                    (-bx, -h + bt),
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
                let o = [
                    (x0, y0),
                    (x0 + w, y0),
                    (x0 + w, y0 + t),
                    (x0 + t, y0 + t),
                    (x0 + t, y0 + d),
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
                let o = [
                    (x0, -h),
                    (x0 + w, -h),
                    (x0 + w, -h + tf),
                    (x0 + tw, -h + tf),
                    (x0 + tw, h - tf),
                    (x0 + w, h - tf),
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
                let o = [
                    (-t, -h),
                    (t, -h),
                    (t, h - tf),
                    (x, h - tf),
                    (x, h),
                    (-x, h),
                    (-x, h - tf),
                    (-t, h - tf),
                ];
                vec![Polygon {
                    outer: o.iter().map(|&(x, y)| DVec2::new(x, y)).collect(),
                    holes: vec![],
                }]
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
            "IFCDERIVEDPROFILEDEF" => {
                let op = self
                    .a(idx, &p, "Operator")
                    .and_then(|v| self.r(v))
                    .map(|o| self.cto(o))
                    .unwrap_or(DMat4::IDENTITY);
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
fn arc3(a: DVec3, b: DVec3, c: DVec3) -> Vec<DVec3> {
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
    let segs = ((total / TAU) * CIRCLE_SEGMENTS as f64).ceil().max(2.0) as usize;
    (0..=segs)
        .map(|i| {
            let t = total * i as f64 / segs as f64;
            center + (u * t.cos() + v * t.sin()) * r
        })
        .collect()
}

fn triangulate(poly: &Polygon) -> Vec<usize> {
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

fn rings(poly: &Polygon) -> Vec<&Vec<DVec2>> {
    std::iter::once(&poly.outer)
        .chain(poly.holes.iter())
        .collect()
}

fn extrude(poly: &Polygon, v: DVec3, xf: &DMat4, mesh: &mut Mesh) {
    let tris = triangulate(poly);
    let all: Vec<DVec2> = rings(poly).into_iter().flatten().copied().collect();
    let n = all.len() as u32;
    let b = mesh.base();
    for q in &all {
        mesh.positions.push(xf.transform_point3(q.extend(0.0)));
    }
    for q in &all {
        mesh.positions.push(xf.transform_point3(q.extend(0.0) + v));
    }
    for t in tris.chunks_exact(3) {
        let (i, j, k) = (t[0] as u32, t[1] as u32, t[2] as u32);
        mesh.indices.extend_from_slice(&[b + i, b + k, b + j]);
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

fn revolve(poly: &Polygon, aloc: DVec3, adir: DVec3, angle: f64, xf: &DMat4, mesh: &mut Mesh) {
    let angle = angle.clamp(-TAU, TAU);
    let steps = ((angle.abs() / TAU) * CIRCLE_SEGMENTS as f64)
        .ceil()
        .max(2.0) as usize;
    let all: Vec<DVec2> = rings(poly).into_iter().flatten().copied().collect();
    let n = all.len() as u32;
    let b = mesh.base();
    let axis = adir.normalize_or(DVec3::Z);
    for s in 0..=steps {
        let rot = DMat4::from_translation(aloc)
            * DMat4::from_axis_angle(axis, angle * s as f64 / steps as f64)
            * DMat4::from_translation(-aloc);
        for q in &all {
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
    if angle.abs() < TAU - 1e-9 {
        let tris = triangulate(poly);
        let last = b + steps as u32 * n;
        for t in tris.chunks_exact(3) {
            let (i, j, k) = (t[0] as u32, t[1] as u32, t[2] as u32);
            mesh.indices
                .extend_from_slice(&[b + i, b + k, b + j, last + i, last + j, last + k]);
        }
    }
}

fn pipe(pts: &[DVec3], r: f64, xf: &DMat4, mesh: &mut Mesh) {
    let pts: Vec<DVec3> = pts.iter().map(|q| xf.transform_point3(*q)).collect();
    if pts.len() < 2 || r <= 0.0 {
        return;
    }
    let r = r * xf.x_axis.truncate().length();
    const SEG: usize = 8;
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
        for k in 0..SEG {
            let a = TAU * k as f64 / SEG as f64;
            mesh.positions
                .push(pts[i] + (nrm * a.cos() + bin * a.sin()) * r);
        }
    }
    for i in 0..pts.len() as u32 - 1 {
        for k in 0..SEG as u32 {
            let a = b + i * SEG as u32 + k;
            let c = b + i * SEG as u32 + (k + 1) % SEG as u32;
            mesh.indices.extend_from_slice(&[
                a,
                c,
                c + SEG as u32,
                a,
                c + SEG as u32,
                a + SEG as u32,
            ]);
        }
    }
    // End caps.
    let last = b + (pts.len() as u32 - 1) * SEG as u32;
    for k in 1..SEG as u32 - 1 {
        mesh.indices
            .extend_from_slice(&[b, b + k + 1, b + k, last, last + k, last + k + 1]);
    }
}
