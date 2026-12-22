//! What changed between two versions of a model.

use crate::edit::Edit;
use crate::geometry::Geometry;
use crate::measure::Index;
use crate::model::{flags, Model};
use crate::query::{self, Field, NO_VALUE};
use crate::table::number_text;
use glam::DVec3;
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use std::borrow::Cow;
use std::collections::BTreeMap;

/// One version.
pub struct Version<'a> {
    pub model: &'a Model,
    pub geometry: &'a Geometry,
    pub edits: &'a [Edit],
    /// Products that are deleted.
    pub gone: &'a (dyn Fn(u32) -> bool + Sync),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Added,
    Removed,
    Changed,
}

/// A value that is different.
#[derive(Debug, Clone, PartialEq)]
pub struct Value {
    pub name: String,
    pub old: String,
    pub new: String,
}

#[derive(Debug, Clone)]
pub struct Difference {
    pub kind: Kind,
    /// Products in the old and in the new version.
    pub old: Option<u32>,
    pub new: Option<u32>,
    /// How far it moved, in metres.
    pub moved: Option<f64>,
    pub turned: bool,
    /// Another shape or size.
    pub shape: bool,
    pub values: Vec<Value>,
}

impl Difference {
    /// In words, e.g. "Moved 120 mm, shape, Name".
    pub fn text(&self) -> String {
        match self.kind {
            Kind::Added => return "Added".into(),
            Kind::Removed => return "Removed".into(),
            Kind::Changed => {}
        }
        let mut out = Vec::new();
        if let Some(d) = self.moved {
            out.push(format!("moved {} mm", number_text(d * 1000.0, 0)));
        }
        if self.turned {
            out.push("turned".into());
        }
        if self.shape {
            out.push("shape".into());
        }
        let data: Vec<&Value> = self
            .values
            .iter()
            .filter(|v| !v.name.starts_with("3D "))
            .collect();
        match &data[..] {
            [] => {}
            [one] => out.push(one.name.clone()),
            more => out.push(format!("{} values", more.len())),
        }
        let text = out.join(", ");
        let mut c = text.chars();
        c.next()
            .map_or(text.clone(), |f| f.to_uppercase().chain(c).collect())
    }
}

#[derive(Debug, Default)]
pub struct Comparison {
    /// Added, removed, then changed ones.
    pub differences: Vec<Difference>,
    pub same: usize,
    /// Elements recognised by their shape and place, because their GlobalId is new.
    pub renamed: usize,
}

impl Comparison {
    pub fn count(&self, kind: Kind) -> usize {
        self.differences.iter().filter(|d| d.kind == kind).count()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// Compare names, materials and properties too.
    pub values: bool,
    /// Smaller movements don't count, in metres.
    pub moved: f64,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            values: true,
            moved: 0.001,
        }
    }
}

/// Size and place of a shape in metres; the same however its surface is divided into triangles.
#[derive(Clone, Copy)]
struct Print {
    lo: DVec3,
    hi: DVec3,
    area: f64,
    volume: f64,
    /// Middle of the surface.
    centre: DVec3,
    /// How far the surface is from there on average (root of the mean square).
    spread: f64,
    /// Length of all sides of the triangles.
    sides: f64,
    /// Possible error of a coordinate.
    error: f64,
}

fn print(g: &Geometry, index: &Index, product: u32) -> Option<Print> {
    let mut lo = DVec3::INFINITY;
    let mut hi = DVec3::NEG_INFINITY;
    let (mut area, mut volume, mut sides, mut square) = (0.0, 0.0, 0.0, 0.0);
    let mut sum = DVec3::ZERO;
    // From a corner of the shape, so that the numbers stay small.
    let mut from = None;
    index.triangles(g, product, &mut |t| {
        let o = *from.get_or_insert(t[0]);
        let [a, b, c] = t.map(|p| p - o);
        for p in t {
            lo = lo.min(p);
            hi = hi.max(p);
        }
        let s = (b - a).cross(c - a).length() * 0.5;
        area += s;
        volume += a.dot(b.cross(c)) / 6.0;
        sides += (b - a).length() + (c - b).length() + (a - c).length();
        sum += (a + b + c) * (s / 3.0);
        square += (a.length_squared()
            + b.length_squared()
            + c.length_squared()
            + (a + b + c).length_squared())
            * (s / 12.0);
    });
    let o = from?;
    if area <= 0.0 {
        return None;
    }
    let mid = sum / area;
    let far = lo.abs().max(hi.abs()).max_element();
    let (u, origin) = (g.unit, DVec3::from(g.origin));
    Some(Print {
        lo: (lo + origin) * u,
        hi: (hi + origin) * u,
        area: area * u * u,
        volume: (volume * u * u * u).abs(),
        centre: (o + mid + origin) * u,
        spread: (square / area - mid.length_squared()).max(0.0).sqrt() * u,
        sides: sides * u,
        error: (far * 1.5e-7 + origin.abs().max_element() * 1e-15) * u + 1e-6,
    })
}

impl Print {
    fn error(&self, o: &Print) -> f64 {
        self.error.max(o.error)
    }

    /// The same shape, wherever it is.
    fn same_shape(&self, o: &Print) -> bool {
        let e = self.error(o);
        (self.area - o.area).abs() <= e * self.sides.max(o.sides)
            && (self.volume - o.volume).abs() <= e * self.area.max(o.area) * 2.0
            && (self.spread - o.spread).abs() <= e
    }

    /// (Distance moved, turned, another shape.)
    fn compare(&self, o: &Print) -> (f64, bool, bool) {
        let (lo, hi, c) = (o.lo - self.lo, o.hi - self.hi, o.centre - self.centre);
        let far = lo.length().max(hi.length()).max(c.length());
        if !self.same_shape(o) {
            return (c.length(), false, true);
        }
        let e = self.error(o) * 4.0;
        let turned = (lo - hi).abs().max_element() > e;
        // The box went one way and the middle of the surface another: something in it moved.
        let inside = !turned && (c - lo).abs().max_element() > e;
        (far, turned, inside)
    }
}

/// Is it one of the things to compare?
fn wanted(v: &Version, p: u32) -> bool {
    let rec = v.model.products[p as usize].rec;
    let class = v.model.type_name(rec);
    v.model.flags(rec) & (flags::TYPE_OBJECT | flags::PROJECT) == 0
        && (v.model.flags(rec) & flags::SPATIAL == 0 || class.starts_with("IFCSPACE"))
        && !class.starts_with("IFCOPENING")
        && !(v.gone)(p)
}

fn same_text(a: &str, b: &str) -> bool {
    a == b
        || match (a.trim().parse::<f64>(), b.trim().parse::<f64>()) {
            (Ok(x), Ok(y)) => (x - y).abs() <= 1e-6 * x.abs().max(y.abs()),
            _ => false,
        }
}

/// The properties of the elements after the edits, looked up without reading the (long) lists of
/// elements again for each one.
struct Properties<'a> {
    m: &'a Model,
    /// Element: its property sets, its own ones before those of its type.
    sets: FxHashMap<u32, Vec<(u32, bool)>>,
    type_of: FxHashMap<u32, u32>,
    /// What is in each set, with whole titles.
    values: FxHashMap<u32, Vec<(String, String)>>,
    edits: &'a [Edit],
    /// Element or type: the edits of properties that reach it.
    edits_of: FxHashMap<u32, Vec<u32>>,
}

impl<'a> Properties<'a> {
    fn new(m: &'a Model, edits: &'a [Edit]) -> Self {
        let pairs = |class: &str, a: &str| m.relation_pairs(class, a, "RelatedObjects");
        let mut sets: FxHashMap<u32, Vec<(u32, bool)>> = FxHashMap::default();
        for (d, e) in pairs("IFCRELDEFINESBYPROPERTIES", "RelatingPropertyDefinition") {
            sets.entry(e).or_default().push((d, false));
        }
        let mut type_of = FxHashMap::default();
        let mut of_type: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        for (t, e) in pairs("IFCRELDEFINESBYTYPE", "RelatingType") {
            type_of.insert(e, t);
            let own = of_type.entry(t).or_insert_with(|| {
                let l = m.attr(t, "HasPropertySets");
                let ids = l.iter().flat_map(crate::step::ref_ids);
                ids.filter_map(|id| m.idx_of(id)).collect()
            });
            let own = own.iter().map(|&d| (d, true));
            sets.entry(e).or_default().extend(own);
        }
        let mut all: Vec<u32> = sets.values().flatten().map(|s| s.0).collect();
        all.par_sort_unstable();
        all.dedup();
        let values = all
            .par_iter()
            .filter_map(|&d| {
                let s = m.property_set(d, false)?;
                let props = s.props.into_iter().filter(|p| !p.value.is_empty());
                let titled = props.map(|p| (format!("{}.{}", s.name, p.name), p.value));
                Some((d, titled.collect()))
            })
            .collect();
        let mut edits_of: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        for (k, e) in edits.iter().enumerate() {
            if let Edit::SetProp { targets, .. } | Edit::AddProp { targets, .. } = e {
                for &t in targets {
                    edits_of.entry(t).or_default().push(k as u32);
                }
            }
        }
        Properties {
            m,
            sets,
            type_of,
            values,
            edits,
            edits_of,
        }
    }

    /// Titles and values of all properties of an element.
    fn of(&self, rec: u32) -> BTreeMap<Cow<'_, str>, Cow<'_, str>> {
        let ty = self.type_of.get(&rec).copied();
        let sets = self.sets.get(&rec).map_or(&[][..], |s| s);
        let mut reach: Vec<(u32, u32)> = std::iter::once(rec)
            .chain(ty)
            .filter_map(|t| Some((t, self.edits_of.get(&t)?)))
            .flat_map(|(t, l)| l.iter().map(move |&k| (k, t)))
            .collect();
        let mut out = BTreeMap::new();
        if reach.is_empty() {
            for (k, v) in sets.iter().filter_map(|s| self.values.get(&s.0)).flatten() {
                out.entry(Cow::from(k)).or_insert(Cow::from(v));
            }
            return out;
        }
        reach.sort_unstable();
        // Each edit only for this element.
        let few: Vec<Edit> = reach
            .into_iter()
            .map(|(k, t)| {
                let one = vec![t];
                match &self.edits[k as usize] {
                    Edit::SetProp {
                        pset,
                        name,
                        value,
                        like,
                        ..
                    } => Edit::SetProp {
                        targets: one,
                        pset: pset.clone(),
                        name: name.clone(),
                        value: value.clone(),
                        like: like.clone(),
                    },
                    Edit::AddProp {
                        pset, name, prop, ..
                    } => Edit::AddProp {
                        targets: one,
                        pset: pset.clone(),
                        name: name.clone(),
                        prop: prop.clone(),
                    },
                    e => e.clone(),
                }
            })
            .collect();
        let sets = sets.iter().filter_map(|s| self.m.property_set(s.0, s.1));
        let mut sets = crate::props::sets_after(self.m, rec, ty, sets.collect(), &few);
        sets.sort_by_key(|s| s.from_type);
        for s in sets {
            for p in s.props.into_iter().filter(|p| !p.value.is_empty()) {
                out.entry(format!("{}.{}", s.name, p.name).into())
                    .or_insert(p.value.into());
            }
        }
        out
    }
}

/// Attributes that are compared.
const FIELDS: &[&str] = &[
    "Class",
    "Name",
    "Tag",
    "Description",
    "ObjectType",
    "Material",
    "Container",
];

/// Compares two versions. Elements are recognised by their GlobalId, else by shape and place.
pub fn compare<'a>(
    old: &Version<'a>,
    new: &Version<'a>,
    options: Options,
    progress: &(dyn Fn(f32) + Sync),
) -> Comparison {
    let list = |v: &Version| -> Vec<u32> {
        let all = 0..v.model.products.len() as u32;
        all.filter(|&p| wanted(v, p)).collect()
    };
    let (a, b) = (list(old), list(new));
    let prints = |v: &Version, l: &[u32]| -> Vec<Option<Print>> {
        let index = Index::new(v.geometry);
        let found: Vec<_> = l
            .par_iter()
            .map(|&p| print(v.geometry, &index, p))
            .collect();
        let mut out = vec![None; v.model.products.len()];
        for (&p, x) in l.iter().zip(found) {
            out[p as usize] = x;
        }
        out
    };
    let pa = prints(old, &a);
    progress(0.15);
    let pb = prints(new, &b);
    progress(0.3);

    // Pairs of the same element.
    let mut taken = vec![false; old.model.products.len()];
    let mut pairs = Vec::new();
    let mut rest = Vec::new();
    for &n in &b {
        let guid = &new.model.products[n as usize].guid;
        let same = old.model.product_by_guid(guid);
        match same.filter(|&o| !guid.is_empty() && wanted(old, o) && !taken[o as usize]) {
            Some(o) => {
                taken[o as usize] = true;
                pairs.push((o, n));
            }
            None => rest.push(n),
        }
    }
    const CELL: f64 = 0.02;
    let cell = |p: &Print| (p.centre / CELL).floor().as_i64vec3().to_array();
    let mut by_place: FxHashMap<[i64; 3], Vec<u32>> = FxHashMap::default();
    for &o in a.iter().filter(|&&o| !taken[o as usize]) {
        if let Some(p) = &pa[o as usize] {
            by_place.entry(cell(p)).or_default().push(o);
        }
    }
    let class = |v: &Version, p: u32| {
        let c = v.model.products[p as usize].class;
        v.model.class_name(c).to_string()
    };
    let known = pairs.len();
    let mut added = Vec::new();
    for n in rest {
        let found = pb[n as usize].as_ref().and_then(|p| {
            let [x, y, z] = cell(p);
            let near = (0..27).map(|k| [x + k % 3 - 1, y + k / 3 % 3 - 1, z + k / 9 - 1]);
            near.filter_map(|c| by_place.get(&c))
                .flatten()
                .copied()
                .find(|&o| {
                    let q = pa[o as usize].as_ref().unwrap();
                    let (far, turned, shape) = q.compare(p);
                    let limit = options.moved.min(CELL).max(p.error(q) * 4.0);
                    let here = !turned && !shape && far <= limit;
                    here && !taken[o as usize] && class(old, o) == class(new, n)
                })
        });
        match found {
            Some(o) => {
                taken[o as usize] = true;
                pairs.push((o, n));
            }
            None => added.push(n),
        }
    }
    let renamed = pairs.len() - known;

    let mut fields = Vec::new();
    if options.values {
        for f in FIELDS {
            let values = |v: &Version| query::values(v.model, &Field::parse(f), v.edits);
            fields.push((*f, values(old), values(new)));
        }
    }
    progress(0.5);
    let properties = |v: &Version<'a>| options.values.then(|| Properties::new(v.model, v.edits));
    let (ea, eb) = (properties(old), properties(new));
    let done = std::sync::atomic::AtomicUsize::new(0);
    let step = (pairs.len() / 40).max(1);
    let changed: Vec<Difference> = pairs
        .par_iter()
        .filter_map(|&(o, n)| {
            let k = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if k.is_multiple_of(step) {
                progress(0.5 + 0.5 * k as f32 / pairs.len() as f32);
            }
            let mut d = Difference {
                kind: Kind::Changed,
                old: Some(o),
                new: Some(n),
                moved: None,
                turned: false,
                shape: false,
                values: Vec::new(),
            };
            let mut value = |name: &str, x: &str, y: &str| {
                if !same_text(x, y) {
                    d.values.push(Value {
                        name: name.to_string(),
                        old: x.to_string(),
                        new: y.to_string(),
                    });
                }
            };
            match (&pa[o as usize], &pb[n as usize]) {
                (Some(p), Some(q)) => {
                    let (far, turned, shape) = p.compare(q);
                    d.moved = (far > options.moved && !shape).then_some(far);
                    d.turned = turned;
                    d.shape = shape;
                    if shape {
                        let num = |v: f64| number_text(v, 3);
                        value("3D volume (m³)", &num(p.volume), &num(q.volume));
                        value("3D area (m²)", &num(p.area), &num(q.area));
                    }
                }
                (None, None) => {}
                _ => d.shape = true,
            }
            for (name, x, y) in &fields {
                let text = |v: &query::Values, p: u32| match v.of[p as usize] {
                    NO_VALUE => String::new(),
                    k => v.texts[k as usize].clone(),
                };
                value(name, &text(x, o), &text(y, n));
            }
            if let (Some(ea), Some(eb)) = (&ea, &eb) {
                let x = ea.of(old.model.products[o as usize].rec);
                let y = eb.of(new.model.products[n as usize].rec);
                let empty = Cow::from("");
                for (k, v) in &x {
                    value(k, v, y.get(k).unwrap_or(&empty));
                }
                for (k, v) in y.iter().filter(|(k, _)| !x.contains_key(*k)) {
                    value(k, "", v);
                }
            }
            let any = d.moved.is_some() || d.turned || d.shape || !d.values.is_empty();
            any.then_some(d)
        })
        .collect();
    let one = |kind, old, new| Difference {
        kind,
        old,
        new,
        moved: None,
        turned: false,
        shape: false,
        values: Vec::new(),
    };
    let same = pairs.len() - changed.len();
    let removed = a.iter().filter(|&&o| !taken[o as usize]);
    let mut differences: Vec<Difference> = added
        .iter()
        .map(|&n| one(Kind::Added, None, Some(n)))
        .chain(removed.map(|&o| one(Kind::Removed, Some(o), None)))
        .collect();
    differences.extend(changed);
    progress(1.0);
    Comparison {
        differences,
        same,
        renamed,
    }
}

/// Saves the differences as a list (.xlsx or .csv): a row for each value that changed.
pub fn save(
    c: &Comparison,
    old: &Model,
    new: &Model,
    path: &std::path::Path,
) -> Result<(), String> {
    use crate::sheet::Item;
    let mut rows = Vec::new();
    for d in &c.differences {
        let (m, p) = match (d.new, d.old) {
            (Some(p), _) => (new, p),
            (None, Some(p)) => (old, p),
            _ => continue,
        };
        let p = &m.products[p as usize];
        let kind = match d.kind {
            Kind::Added => "Added",
            Kind::Removed => "Removed",
            Kind::Changed => "Changed",
        };
        let mut row = |what: &str, x: &str, y: &str| {
            let texts = [kind, m.class_name(p.class), &p.name, &p.tag, what, x, y];
            let mut r: Vec<Item> = texts.map(Item::from).into();
            r.push(p.guid.to_string().into());
            rows.push(r);
        };
        if let Some(x) = d.moved {
            row("Moved (mm)", "", &number_text(x * 1000.0, 0));
        }
        if d.turned {
            row("Turned", "", "");
        }
        if d.shape {
            row("Shape", "", "");
        }
        if d.kind != Kind::Changed {
            row("", "", "");
        }
        for v in &d.values {
            row(&v.name, &v.old, &v.new);
        }
    }
    let titles = [
        "Change", "Class", "Name", "Tag", "What", "Old", "New", "GlobalId",
    ];
    crate::sheet::save_list(path, &titles, &rows)
}
