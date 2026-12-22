//! Length, surface area, volume and weight of elements, calculated from their 3D shapes.
//!
//! Holes and cuts are taken off. The weight is the volume times the density of the material:
//! that of the file, else the usual one for a material recognised by its name.

use crate::model::{flags, Model};
use crate::step::{ref_ids, Value};
use glam::DVec3;
use rayon::prelude::*;
use rustc_hash::FxHashMap;

/// Of one element, in m, m², m³ and kg. NaN: not known.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quantity {
    /// The longest side, along the element's own directions.
    pub length: f64,
    /// The whole surface.
    pub area: f64,
    pub volume: f64,
    pub weight: f64,
}

pub const UNKNOWN: Quantity = Quantity {
    length: f64::NAN,
    area: f64::NAN,
    volume: f64::NAN,
    weight: f64::NAN,
};

impl Quantity {
    /// The same shape, `s` times as large.
    pub(crate) fn scaled(self, s: f64) -> Quantity {
        Quantity {
            length: self.length * s,
            area: self.area * s * s,
            volume: self.volume * s * s * s,
            weight: f64::NAN,
        }
    }
}

/// One connected part of a mesh.
#[derive(Clone, Copy)]
struct Part {
    volume: f64,
    area: f64,
    /// Sum of the triangles' area vectors: zero for a closed surface.
    normal: DVec3,
    lo: DVec3,
    hi: DVec3,
}

impl Part {
    const EMPTY: Part = Part {
        volume: 0.0,
        area: 0.0,
        normal: DVec3::ZERO,
        lo: DVec3::INFINITY,
        hi: DVec3::NEG_INFINITY,
    };

    fn add(&mut self, o: &Part) {
        self.volume += o.volume;
        self.area += o.area;
        self.normal += o.normal;
        self.lo = self.lo.min(o.lo);
        self.hi = self.hi.max(o.hi);
    }

    fn closed(&self) -> bool {
        self.normal.length() <= 1e-3 * self.area
    }

    fn contains(&self, o: &Part) -> bool {
        self.lo.cmple(o.lo).all() && self.hi.cmpge(o.hi).all()
    }
}

/// Length, area and volume of a mesh, in its own units.
pub(crate) fn of_mesh(positions: &[DVec3], indices: &[u32]) -> Quantity {
    let Some(&first) = indices.first() else {
        return UNKNOWN;
    };
    let at = positions[first as usize];
    // Corners at the same place are one; connected triangles make a part. (Cutting gives corners
    // that differ in the last digits.)
    let (mut lo, mut hi) = (at, at);
    for &i in indices {
        lo = lo.min(positions[i as usize]);
        hi = hi.max(positions[i as usize]);
    }
    let near = (hi - lo).max_element().max(1e-12) * 1e-6;
    let cell = near * 64.0;
    let mut same: FxHashMap<[i32; 3], Vec<u32>> = FxHashMap::default();
    let mut up: Vec<u32> = (0..positions.len() as u32).collect();
    for (i, p) in positions.iter().enumerate() {
        let of = |q: DVec3| ((q - lo) / cell).floor().to_array().map(|x| x as i32);
        let (a, b) = (of(*p - near), of(*p + near));
        let mut found = None;
        'cells: for x in a[0]..=b[0] {
            for y in a[1]..=b[1] {
                for z in a[2]..=b[2] {
                    let l = same.get(&[x, y, z]).into_iter().flatten();
                    found = l
                        .copied()
                        .find(|&k| positions[k as usize].abs_diff_eq(*p, near));
                    if found.is_some() {
                        break 'cells;
                    }
                }
            }
        }
        match found {
            Some(k) => up[i] = k,
            None => same.entry(of(*p)).or_default().push(i as u32),
        }
    }
    fn root(up: &mut [u32], mut i: u32) -> u32 {
        while up[i as usize] != i {
            let next = up[up[i as usize] as usize];
            up[i as usize] = next;
            i = next;
        }
        i
    }
    for t in indices.chunks_exact(3) {
        let a = root(&mut up, t[0]);
        for &k in &t[1..] {
            let b = root(&mut up, k);
            up[b as usize] = a;
        }
    }
    let mut parts: Vec<Part> = Vec::new();
    let mut part_of: FxHashMap<u32, usize> = FxHashMap::default();
    let mut faces: FxHashMap<[i16; 3], (DVec3, f64)> = FxHashMap::default();
    let mut area = 0.0;
    for t in indices.chunks_exact(3) {
        let [a, b, c] = [t[0], t[1], t[2]].map(|i| positions[i as usize] - at);
        let n = (b - a).cross(c - a) / 2.0;
        let size = n.length();
        let r = root(&mut up, t[0]);
        let k = *part_of.entry(r).or_insert_with(|| {
            parts.push(Part::EMPTY);
            parts.len() - 1
        });
        parts[k].add(&Part {
            volume: a.dot(b.cross(c)) / 6.0,
            area: size,
            normal: n,
            lo: a.min(b).min(c),
            hi: a.max(b).max(c),
        });
        area += size;
        if size > 0.0 {
            let mut d = n / size;
            let turn = [d.x, d.y, d.z]
                .into_iter()
                .find(|v| v.abs() > 1e-3)
                .is_some_and(|v| v < 0.0);
            if turn {
                d = -d;
            }
            let key = (d * 200.0).round().to_array().map(|x| x as i16);
            let f = faces.entry(key).or_insert((DVec3::ZERO, 0.0));
            f.0 += d * size;
            f.1 += size;
        }
    }
    Quantity {
        length: longest(positions, indices, faces),
        area,
        volume: volume(&parts, area),
        weight: f64::NAN,
    }
}

/// NaN if the parts don't enclose a volume.
fn volume(parts: &[Part], area: f64) -> f64 {
    let (mut solid, open): (Vec<Part>, Vec<Part>) = parts.iter().partition(|p| p.closed());
    // Surfaces that only close together.
    let mut rest = Part::EMPTY;
    open.iter().for_each(|p| rest.add(p));
    if rest.area > 0.0 {
        if rest.closed() {
            solid.push(rest);
        } else if rest.area > 0.01 * area {
            return f64::NAN;
        }
    }
    let ways = |p: &Part| p.volume < 0.0;
    let cavities = solid.len() < 500 && solid.iter().any(ways) && !solid.iter().all(ways);
    let sum: f64 = solid
        .iter()
        .map(|p| {
            // A part that is inside out within another one is a cavity.
            let around = |o: &Part| {
                o.volume * p.volume < 0.0 && o.volume.abs() > p.volume.abs() && o.contains(p)
            };
            if cavities && solid.iter().any(around) {
                -p.volume.abs()
            } else {
                p.volume.abs()
            }
        })
        .sum();
    if sum > 0.0 {
        sum
    } else {
        f64::NAN
    }
}

/// The longest side of the box around the shape, along the directions of its faces.
fn longest(positions: &[DVec3], indices: &[u32], faces: FxHashMap<[i16; 3], (DVec3, f64)>) -> f64 {
    let mut faces: Vec<(DVec3, f64)> = faces
        .into_values()
        .map(|(d, a)| (d.normalize_or(DVec3::Z), a))
        .collect();
    let by_area = |a: &(DVec3, f64), b: &(DVec3, f64)| {
        b.1.total_cmp(&a.1)
            .then_with(|| a.0.x.total_cmp(&b.0.x))
            .then_with(|| a.0.y.total_cmp(&b.0.y))
    };
    faces.sort_by(by_area);
    let across = |a: DVec3, b: DVec3| a.dot(b).abs() < 0.01;
    // The direction that most of the surface runs along.
    let top = &faces[..faces.len().min(8)];
    let mut best = (DVec3::Z, -1.0);
    let mut test = |d: DVec3| {
        let along: f64 = faces.iter().filter(|f| across(f.0, d)).map(|f| f.1).sum();
        if along > best.1 * (1.0 + 1e-6) {
            best = (d, along);
        }
    };
    for (i, a) in top.iter().enumerate() {
        test(a.0);
        for b in &top[i + 1..] {
            if let Some(d) = a.0.cross(b.0).try_normalize() {
                test(d);
            }
        }
    }
    let u = best.0;
    let v = faces.iter().map(|f| f.0).find(|&d| across(d, u));
    let v = v.map_or(u.any_orthonormal_vector(), |v| {
        (v - u * v.dot(u)).normalize_or(u.any_orthonormal_vector())
    });
    let axes = [u, v, u.cross(v)];
    let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    for &i in indices {
        for (k, a) in axes.iter().enumerate() {
            let x = positions[i as usize].dot(*a);
            lo[k] = lo[k].min(x);
            hi[k] = hi[k].max(x);
        }
    }
    (0..3).map(|k| hi[k] - lo[k]).fold(0.0, f64::max)
}

// ----- materials -----------------------------------------------------------------------------

/// An IfcMaterial, and how much of the element it is (a layer's thickness, for example; NaN: not
/// known).
type Share = (u32, f64);

fn records(v: Option<&Value>, m: &Model) -> Vec<u32> {
    let ids = v.map(ref_ids).unwrap_or_default();
    ids.into_iter().filter_map(|id| m.idx_of(id)).collect()
}

fn shares(m: &Model, x: u32, share: f64, depth: u32, out: &mut Vec<Share>) {
    if depth > 5 {
        return;
    }
    let (attr, share) = match m.type_name(x) {
        "IFCMATERIAL" => {
            out.push((x, share));
            return;
        }
        "IFCMATERIALLAYERSETUSAGE" => ("ForLayerSet", share),
        "IFCMATERIALLAYERSET" => ("MaterialLayers", share),
        "IFCMATERIALPROFILESETUSAGE" | "IFCMATERIALPROFILESETUSAGETAPERING" => {
            ("ForProfileSet", share)
        }
        "IFCMATERIALPROFILESET" => ("MaterialProfiles", share),
        "IFCMATERIALCONSTITUENTSET" => ("MaterialConstituents", share),
        "IFCMATERIALLIST" => ("Materials", share),
        "IFCMATERIALPROFILE" => ("Material", f64::NAN),
        t => {
            let size = match t {
                "IFCMATERIALCONSTITUENT" => m.attr(x, "Fraction"),
                _ => m.attr(x, "LayerThickness"),
            };
            let size = size.and_then(|v| v.as_f64()).unwrap_or(f64::NAN);
            ("Material", size)
        }
    };
    for r in records(m.attr(x, attr).as_ref(), m) {
        shares(m, r, share, depth + 1, out);
    }
}

/// The materials of every product: its own, else its type's.
fn materials(m: &Model) -> Vec<Vec<Share>> {
    let n = m.len() as u32;
    let rels: Vec<(u32, Vec<Share>)> = (0..n)
        .into_par_iter()
        .filter(|&r| m.type_name(r) == "IFCRELASSOCIATESMATERIAL")
        .map(|r| {
            let mut out = Vec::new();
            for x in records(m.attr(r, "RelatingMaterial").as_ref(), m) {
                shares(m, x, f64::NAN, 0, &mut out);
            }
            (r, out)
        })
        .collect();
    let mut of: Vec<Vec<Share>> = vec![Vec::new(); m.products.len()];
    for (r, l) in &rels {
        for e in records(m.attr(*r, "RelatedObjects").as_ref(), m) {
            if let Some(&p) = m.product_of.get(&e) {
                if of[p as usize].is_empty() {
                    of[p as usize] = l.clone();
                }
            }
        }
    }
    for r in 0..n {
        if m.type_name(r) != "IFCRELDEFINESBYTYPE" {
            continue;
        }
        let t = records(m.attr(r, "RelatingType").as_ref(), m);
        let t = t.first().and_then(|t| m.product_of.get(t));
        let Some(l) = t.map(|&t| of[t as usize].clone()) else {
            continue;
        };
        if l.is_empty() {
            continue;
        }
        for e in records(m.attr(r, "RelatedObjects").as_ref(), m) {
            if let Some(&p) = m.product_of.get(&e) {
                if of[p as usize].is_empty() {
                    of[p as usize] = l.clone();
                }
            }
        }
    }
    of
}

fn name(m: &Model, material: u32) -> String {
    let n = m.attr(material, "Name");
    n.and_then(|v| v.as_str()).unwrap_or_default()
}

/// The names of the materials of every product.
pub(crate) fn material_names(m: &Model) -> Vec<Option<String>> {
    let of = materials(m).into_iter().map(|l| {
        let mut names: Vec<String> = Vec::new();
        for (x, _) in l {
            let n = name(m, x);
            if !n.trim().is_empty() && !names.contains(&n) {
                names.push(n);
            }
        }
        (!names.is_empty()).then(|| names.join(" + "))
    });
    of.collect()
}

/// Density in kg/m³ of a material with this name, if it is a well-known one.
pub fn usual_density(name: &str) -> Option<f64> {
    let n = name.to_lowercase();
    let has = |l: &[&str]| l.iter().any(|w| n.contains(w));
    // The words and numbers of the name, e.g. "s235jr" or "c25/30".
    let words = || n.split(|c: char| !c.is_alphanumeric() && c != '/' && c != '.');
    let digits = |s: &str| -> usize { s.chars().take_while(|c| c.is_ascii_digit()).count() };
    // A letter code followed by a strength.
    let grade = |w: &str, codes: &[&str], size: usize| {
        codes.iter().any(|c| {
            w.strip_prefix(c)
                .is_some_and(|rest| digits(rest) == size && !rest.contains('/'))
        })
    };
    let concrete = |w: &str| {
        let w = w.strip_prefix("lc").or_else(|| w.strip_prefix('c'));
        let parts = w.and_then(|w| w.split_once('/'));
        parts.is_some_and(|(a, b)| digits(a) == 2 && a.len() == 2 && digits(b) >= 2)
    };
    if has(&["concrete", "beton", "béton", "hormig", "calcestruzzo"]) || words().any(concrete) {
        Some(2500.0)
    } else if has(&["steel", "acier", "stahl", "acero", "acciaio", "inox"])
        || words().any(|w| grade(w, &["s", "b", "be", "fe", "bst", "ha", "gr"], 3))
        || words().any(|w| {
            // Bolt grades, alone or after letters: "8.8", "sb8.8".
            let w = w.trim_start_matches(|c: char| c.is_alphabetic());
            matches!(w, "4.6" | "5.6" | "5.8" | "6.8" | "8.8" | "10.9" | "12.9")
        })
    {
        Some(7850.0)
    } else if has(&["alumin"]) {
        Some(2700.0)
    } else if has(&[
        "timber", "wood", "bois", "holz", "madera", "legno", "glulam",
    ]) {
        Some(500.0)
    } else if has(&["glass", "verre", "glas", "vidrio", "vetro"]) {
        Some(2500.0)
    } else {
        None
    }
}

/// Densities that the file gives, per IfcMaterial.
fn file_densities(m: &Model) -> FxHashMap<u32, f64> {
    let ok = |d: &f64| (10.0..=25_000.0).contains(d);
    let mut out = FxHashMap::default();
    for r in 0..m.len() as u32 {
        let d = match m.type_name(r) {
            "IFCGENERALMATERIALPROPERTIES" => m.attr(r, "MassDensity").and_then(|v| v.as_f64()),
            "IFCMATERIALPROPERTIES" => records(m.attr(r, "Properties").as_ref(), m)
                .into_iter()
                .find(|&p| {
                    let n = m.attr(p, "Name").and_then(|v| v.as_str());
                    n.is_some_and(|n| n.eq_ignore_ascii_case("MassDensity"))
                })
                .and_then(|p| m.attr(p, "NominalValue")?.as_f64()),
            _ => continue,
        };
        let material = records(m.attr(r, "Material").as_ref(), m);
        if let (Some(d), Some(&x)) = (d.filter(ok), material.first()) {
            out.entry(x).or_insert(d);
        }
    }
    out
}

/// Fills in the weights, per product.
pub fn add_weights(m: &Model, q: &mut [Quantity]) {
    let given = file_densities(m);
    let mut known: FxHashMap<u32, Option<f64>> = FxHashMap::default();
    for (l, q) in materials(m).into_iter().zip(q) {
        if l.is_empty() || q.volume.is_nan() {
            continue;
        }
        let mut density = |x: u32| {
            *known.entry(x).or_insert_with(|| {
                let d = given.get(&x).copied();
                d.or_else(|| usual_density(&name(m, x)))
            })
        };
        let of: Option<Vec<(f64, f64)>> = l.iter().map(|&(x, s)| Some((density(x)?, s))).collect();
        let Some(of) = of else { continue };
        let all: f64 = of.iter().map(|x| x.1).sum();
        let d = if of.iter().all(|x| x.0 == of[0].0) {
            of[0].0
        } else if all > 0.0 {
            // (Not if a share is not known: then the sum is NaN.)
            of.iter().map(|x| x.0 * x.1).sum::<f64>() / all
        } else {
            continue;
        };
        q.weight = q.volume * d;
    }
}

/// Quantities of all products: builds the geometry for it.
pub fn calculate(m: &Model) -> Vec<Quantity> {
    let mut g = crate::geometry::build(m, &|_| {});
    let mut q = std::mem::take(&mut g.quantities);
    add_weights(m, &mut q);
    q
}

/// Is a product an element (and not a type object)?
pub fn is_element(m: &Model, product: u32) -> bool {
    m.flags(m.products[product as usize].rec) & flags::TYPE_OBJECT == 0
}
