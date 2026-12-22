//! Merging several files into one.
//!
//! The first file is copied as it is. The records of the others follow with new ids. They come
//! under the project of the first file, and:
//! - are moved and turned to where they are placed,
//! - get their lengths, areas, angles and so on converted to the units of the first file,
//! - use its representation contexts where they are the same,
//! - get a new GlobalId where a file before has the same one,
//! - can share its sites, buildings and storeys.

use crate::edit::{write_file, write_with, Added, SavePlan};
use crate::geometry::Ctx;
use crate::model::{flags, Model, NONE};
use crate::position::Position;
use crate::props::{real_text, Guids};
use crate::step::{write_list, Value};
use glam::{DMat4, DVec3};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use std::io::Write;
use std::path::Path;

/// A file to merge.
pub struct Part<'a> {
    pub model: &'a Model,
    /// Its changes.
    pub plan: &'a SavePlan,
    pub position: Position,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Options {
    /// Sites, buildings and storeys with the GlobalId or name of one in the first file become
    /// that one.
    pub join: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options { join: true }
    }
}

#[derive(Debug, Default)]
pub struct Report {
    /// Elements that got a new GlobalId.
    pub renewed: usize,
    /// Sites, buildings and storeys that became one of the first file.
    pub joined: usize,
    pub warnings: Vec<String>,
}

/// A file, ready to be written after the first one.
struct Ready<'a> {
    m: &'a Model,
    plan: SavePlan,
    /// Added to its ids.
    offset: u64,
    /// Records replaced by one of the first file: their ids, and those there.
    replaced: FxHashMap<u64, u64>,
    guids: FxHashMap<u32, Vec<u8>>,
    /// By kind of measure, e.g. `LENGTH`. Only what is not 1.
    factors: FxHashMap<String, f64>,
}

fn name(m: &Model) -> String {
    let n = m.path.file_name().unwrap_or_default();
    n.to_string_lossy().into_owned()
}

/// The parameters of a record, with its changes.
fn params(m: &Model, plan: &SavePlan, rec: u32) -> Option<Vec<Value>> {
    match plan.patched.get(&rec) {
        Some(p) => Some(p.clone()),
        None => m.params(rec).ok(),
    }
}

fn attr(m: &Model, plan: &SavePlan, rec: u32, attr: &str) -> Option<Value> {
    let i = m.attr_index(rec, attr)?;
    params(m, plan, rec)?.into_iter().nth(i)
}

fn set(m: &Model, plan: &mut SavePlan, rec: u32, attr: &str, v: Value) -> Option<()> {
    let i = m.attr_index(rec, attr)?;
    let mut p = params(m, plan, rec)?;
    *p.get_mut(i)? = v;
    plan.patched.insert(rec, p);
    Some(())
}

fn target(m: &Model, v: Option<Value>) -> Option<u32> {
    m.idx_of(v?.as_ref_id()?)
}

fn targets(m: &Model, v: Option<Value>) -> Vec<u32> {
    let v = v.unwrap_or(Value::Null);
    let l = v.as_list().unwrap_or_default().iter();
    l.filter_map(|x| m.idx_of(x.as_ref_id()?)).collect()
}

fn max_id(m: &Model, plan: &SavePlan) -> u64 {
    let ids = m.ids.iter().copied().chain(plan.added.iter().map(|a| a.id));
    ids.max().unwrap_or(0)
}

fn project(m: &Model) -> Option<u32> {
    (0..m.len() as u32).find(|&i| m.flags(i) & flags::PROJECT != 0)
}

fn of_type<'a>(m: &'a Model, plan: &'a SavePlan, ty: &'a str) -> impl Iterator<Item = u32> + 'a {
    let t = m.type_names.iter().position(|n| n == ty);
    (0..m.len() as u32)
        .filter(move |&i| Some(m.recs[i as usize].ty as usize) == t && !plan.deleted[i as usize])
}

// ----- place -----------------------------------------------------------------------------------

/// Moves and turns everything in a file, by what is not placed relative to something else.
fn place(cx: &Ctx, m: &Model, plan: &mut SavePlan, position: &Position) {
    let turn = position.rotation();
    let at = DVec3::from(position.at) / cx.unit;
    let whole = DMat4::from_mat3_translation(turn, at);
    let mut next = max_id(m, plan) + 1;
    let mut new = Vec::new();
    let mut add = |class: &str, params: Vec<Value>| {
        new.push(Added {
            id: next,
            class: class.into(),
            params,
        });
        next += 1;
        Value::Ref(next - 1)
    };
    let mut axes = |p: DMat4| {
        // Without the dust of the calculation, such as 6e-17 for 0.
        let list = |v: DVec3, digits: f64| {
            let n = v.to_array().map(|x| (x * digits).round() / digits + 0.0);
            vec![Value::List(
                n.map(|x| Value::Real(real_text(x))).into_iter().collect(),
            )]
        };
        let at = p.w_axis.truncate();
        let at = add("IFCCARTESIANPOINT", list(at, 1e9));
        let z = add("IFCDIRECTION", list(p.z_axis.truncate(), 1e15));
        let x = add("IFCDIRECTION", list(p.x_axis.truncate(), 1e15));
        add("IFCAXIS2PLACEMENT3D", vec![at, z, x])
    };
    // Placements can share their axes.
    let mut done: FxHashMap<u32, Value> = FxHashMap::default();
    let mut patches = Vec::new();
    for i in of_type(m, plan, "IFCLOCALPLACEMENT") {
        let get = |a: &str| m.attr(i, a);
        if get("PlacementRelTo").is_some_and(|v| v != Value::Null) {
            continue;
        }
        let new = match target(m, get("RelativePlacement")) {
            Some(r) => done
                .entry(r)
                .or_insert_with(|| axes(whole * cx.axis2(r)))
                .clone(),
            None => axes(whole),
        };
        patches.push((i, "RelativePlacement", new));
    }
    // Things without a place, and those along an alignment.
    let mut lost = Vec::new();
    for i in of_type(m, plan, "IFCLINEARPLACEMENT") {
        if m.attr(i, "PlacementRelTo") == Some(Value::Null) {
            lost.push((i, "PlacementRelTo"));
        }
    }
    for p in &m.products {
        if !plan.deleted[p.rec as usize]
            && m.attr(p.rec, "ObjectPlacement") == Some(Value::Null)
            && m.attr(p.rec, "Representation") != Some(Value::Null)
        {
            lost.push((p.rec, "ObjectPlacement"));
        }
    }
    if !lost.is_empty() {
        let axes = axes(whole);
        let l = add("IFCLOCALPLACEMENT", vec![Value::Null, axes]);
        patches.extend(lost.into_iter().map(|(i, a)| (i, a, l.clone())));
    }
    plan.added.extend(new);
    for (i, a, v) in patches {
        set(m, plan, i, a, v);
    }
}

// ----- units -----------------------------------------------------------------------------------

struct Unit {
    rec: u32,
    /// In SI units. None if it is not known.
    factor: Option<f64>,
    /// For money.
    text: String,
}

/// The value of one of this unit in SI units.
fn si(m: &Model, u: u32, depth: usize) -> Option<f64> {
    if depth > 4 {
        return None;
    }
    let get = |a: &str| m.attr(u, a);
    match m.type_name(u) {
        "IFCSIUNIT" => {
            let text = |a: &str| match get(a) {
                Some(Value::Enum(e)) => e,
                _ => String::new(),
            };
            let prefix: i32 = match text("Prefix").as_str() {
                "EXA" => 18,
                "PETA" => 15,
                "TERA" => 12,
                "GIGA" => 9,
                "MEGA" => 6,
                "KILO" => 3,
                "HECTO" => 2,
                "DECA" => 1,
                "" => 0,
                "DECI" => -1,
                "CENTI" => -2,
                "MILLI" => -3,
                "MICRO" => -6,
                "NANO" => -9,
                "PICO" => -12,
                "FEMTO" => -15,
                "ATTO" => -18,
                _ => return None,
            };
            let ten = match text("Name").as_str() {
                "SQUARE_METRE" => prefix * 2,
                "CUBIC_METRE" => prefix * 3,
                "GRAM" => prefix - 3,
                // Does not start at 0.
                "DEGREE_CELSIUS" => return None,
                _ => prefix,
            };
            Some(power(10.0, ten))
        }
        "IFCCONVERSIONBASEDUNIT" => {
            let w = target(m, get("ConversionFactor"))?;
            let of = target(m, m.attr(w, "UnitComponent"))?;
            let f = m.attr(w, "ValueComponent")?.as_f64()? * si(m, of, depth + 1)?;
            (f > 0.0 && f.is_finite()).then_some(f)
        }
        "IFCDERIVEDUNIT" => {
            let mut f = 1.0;
            for e in targets(m, get("Elements")) {
                let of = si(m, target(m, m.attr(e, "Unit"))?, depth + 1)?;
                let n = m.attr(e, "Exponent")?.as_f64()?;
                f *= power(of, n as i32);
            }
            Some(f)
        }
        _ => None,
    }
}

/// Exact where the result can be.
fn power(x: f64, n: i32) -> f64 {
    if n < 0 {
        1.0 / x.powi(-n)
    } else {
        x.powi(n)
    }
}

/// The units a file uses where it does not name one, by kind, e.g. `LENGTH`.
fn units(m: &Model) -> FxHashMap<String, Unit> {
    let mut all = FxHashMap::default();
    let list = project(m).and_then(|p| target(m, m.attr(p, "UnitsInContext")));
    for rec in list
        .map(|l| targets(m, m.attr(l, "Units")))
        .unwrap_or_default()
    {
        let (kind, text) = match m.attr(rec, "UnitType") {
            Some(Value::Enum(e)) if e != "USERDEFINED" => {
                (e.trim_end_matches("UNIT").to_string(), String::new())
            }
            _ if m.type_name(rec) == "IFCMONETARYUNIT" => {
                let c = m.attr(rec, "Currency").map(|c| c.display());
                ("MONETARY".to_string(), c.unwrap_or_default())
            }
            _ => continue,
        };
        let factor = si(m, rec, 0);
        all.entry(kind).or_insert(Unit { rec, factor, text });
    }
    all
}

/// `LENGTH` for `IfcPositiveLengthMeasure` or `LIST [1:3] OF IfcLengthMeasure`.
fn kind_of(ty: &str) -> Option<String> {
    let last = ty.rsplit(' ').next()?.to_ascii_uppercase();
    let k = last.strip_prefix("IFC")?.strip_suffix("MEASURE")?;
    let k = k.strip_prefix("POSITIVE").unwrap_or(k);
    Some(k.strip_prefix("NONNEGATIVE").unwrap_or(k).to_string())
}

fn times(x: f64, f: f64) -> f64 {
    let back = (1.0 / f).round();
    let y = if back >= 1.0 && (back * f - 1.0).abs() < 1e-12 {
        x / back
    } else {
        x * f
    };
    // 0.1 + 0.2 should not become visible.
    format!("{y:.14e}").parse().unwrap_or(y)
}

/// Converts the numbers in `v`: plain ones by `own`, those with a type by that.
fn convert(v: &mut Value, own: Option<f64>, factors: &FxHashMap<String, f64>) {
    match v {
        Value::Int(_) | Value::Real(_) => {
            if let (Some(f), Some(x)) = (own, v.as_f64()) {
                *v = Value::Real(real_text(times(x, f)));
            }
        }
        Value::List(l) => l.iter_mut().for_each(|x| convert(x, own, factors)),
        Value::Typed(ty, x) => {
            let f = kind_of(ty).and_then(|k| factors.get(&k).copied());
            convert(x, f, factors);
        }
        _ => {}
    }
}

/// How to convert the records of one type.
#[derive(Default, Clone)]
struct Convert {
    /// Parameters with a measure of their own: place and factor.
    own: Vec<(usize, f64)>,
    /// Parameters with the unit of others: the unit's place and theirs.
    units: Vec<(usize, Vec<usize>)>,
    never: bool,
    /// Angles of these are given as parameter values.
    trimmed: bool,
}

fn converts(m: &Model, class: &str, factors: &FxHashMap<String, f64>) -> Convert {
    let mut c = Convert::default();
    let Some(def) = m.schema.entity(class).map(|e| m.schema.def(e)) else {
        return c;
    };
    c.never = factors.is_empty() || class == "IFCMEASUREWITHUNIT";
    c.trimmed = class == "IFCTRIMMEDCURVE" && factors.contains_key("PLANEANGLE");
    let at = |n: &str| def.attrs.iter().position(|a| a.name == n);
    for (i, a) in def.attrs.iter().enumerate() {
        let kind = match a.name.as_str() {
            "Precision" if class.starts_with("IFCGEOMETRICREPRESENTATION") => Some("LENGTH".into()),
            _ => kind_of(&a.ty),
        };
        if let Some(f) = kind.and_then(|k| factors.get(&k)) {
            c.own.push((i, *f));
        }
        match a.name.as_str() {
            "Unit" => c.units.push((i, (0..def.attrs.len()).collect())),
            "DefiningUnit" => c
                .units
                .push((i, at("DefiningValues").into_iter().collect())),
            "DefinedUnit" => c.units.push((i, at("DefinedValues").into_iter().collect())),
            _ => {}
        }
    }
    c
}

impl Ready<'_> {
    fn new_id(&self, id: u64) -> u64 {
        self.replaced.get(&id).copied().unwrap_or(id + self.offset)
    }

    fn renumber(&self, v: &mut Value) {
        match v {
            Value::Ref(r) => *r = self.new_id(*r),
            Value::List(l) => l.iter_mut().for_each(|x| self.renumber(x)),
            Value::Typed(_, x) => self.renumber(x),
            _ => {}
        }
    }

    fn convert(&self, c: &Convert, p: &mut [Value]) {
        if c.never {
            return;
        }
        let mut keep = vec![false; p.len()];
        for (unit, of) in &c.units {
            if p.get(*unit).is_some_and(|u| *u != Value::Null) {
                for &i in of {
                    if let Some(k) = keep.get_mut(i) {
                        *k = true;
                    }
                }
            }
        }
        for (i, v) in p.iter_mut().enumerate().filter(|(i, _)| !keep[*i]) {
            let own = c.own.iter().find(|o| o.0 == i).map(|o| o.1);
            convert(v, own, &self.factors);
        }
        let round = |v: &Value| {
            let t = v.as_ref_id().and_then(|id| self.m.idx_of(id));
            t.is_some_and(|t| matches!(self.m.type_name(t), "IFCCIRCLE" | "IFCELLIPSE"))
        };
        if c.trimmed && p.first().is_some_and(round) {
            let f = self.factors["PLANEANGLE"];
            for v in p.iter_mut().skip(1) {
                let Value::List(l) = v else { continue };
                for x in l {
                    if let Value::Typed(ty, x) = x {
                        if ty.eq_ignore_ascii_case("IFCPARAMETERVALUE") {
                            convert(x, Some(f), &self.factors);
                        }
                    }
                }
            }
        }
    }

    /// Writes its records as they are in the merged file.
    fn write(
        &self,
        out: &mut dyn Write,
        newline: &[u8],
        progress: &mut dyn FnMut(f32),
    ) -> std::io::Result<()> {
        let m = self.m;
        let types: Vec<Convert> = m
            .type_names
            .iter()
            .map(|t| converts(m, t, &self.factors))
            .collect();
        let values = memchr::memmem::Finder::new("MEASURE(");
        let start = |buf: &mut Vec<u8>, id: u64, class: &str| {
            buf.extend_from_slice(newline);
            buf.push(b'#');
            buf.extend_from_slice((id + self.offset).to_string().as_bytes());
            buf.push(b'=');
            buf.extend_from_slice(class.as_bytes());
        };
        let record = |i: u32, buf: &mut Vec<u8>| {
            if self.plan.deleted[i as usize] {
                return;
            }
            start(buf, m.id(i), m.type_name(i));
            let c = &types[m.recs[i as usize].ty as usize];
            let bytes = m.params_bytes(i);
            let guid = self.guids.get(&i);
            let numbers =
                !c.never && (!c.own.is_empty() || c.trimmed || values.find(bytes).is_some());
            let known = self.plan.patched.get(&i).cloned();
            let known = known.or_else(|| numbers.then(|| m.params(i).ok()).flatten());
            if let Some(mut p) = known {
                self.convert(c, &mut p);
                p.iter_mut().for_each(|v| self.renumber(v));
                if let Some(g) = guid {
                    p[0] = Value::Str(g.clone());
                }
                write_list(&p, buf);
            } else {
                let from = buf.len();
                renumbered(bytes, |id| self.new_id(id), buf);
                if let Some(g) = guid {
                    let at = from + guid_at(bytes).unwrap_or(0);
                    buf[at..at + g.len()].copy_from_slice(g);
                }
            }
            buf.push(b';');
        };
        const PIECE: usize = 20_000;
        let n = m.len();
        for from in (0..n).step_by(PIECE * 64) {
            let to = (from + PIECE * 64).min(n);
            let pieces: Vec<Vec<u8>> = (from..to)
                .into_par_iter()
                .step_by(PIECE)
                .map(|a| {
                    let mut buf = Vec::new();
                    (a..(a + PIECE).min(to)).for_each(|i| record(i as u32, &mut buf));
                    buf
                })
                .collect();
            for p in pieces {
                out.write_all(&p)?;
            }
            progress(to as f32 / n as f32);
        }
        for a in &self.plan.added {
            let mut buf = Vec::new();
            let mut p = a.params.clone();
            start(&mut buf, a.id, &a.class);
            self.convert(&converts(m, &a.class, &self.factors), &mut p);
            p.iter_mut().for_each(|v| self.renumber(v));
            write_list(&p, &mut buf);
            buf.push(b';');
            out.write_all(&buf)?;
        }
        Ok(())
    }
}

/// Copies parameters with other ids in their references.
fn renumbered(s: &[u8], new: impl Fn(u64) -> u64, out: &mut Vec<u8>) {
    let mut i = 0;
    while let Some(r) = memchr::memchr2(b'\'', b'#', &s[i..]) {
        let p = i + r;
        out.extend_from_slice(&s[i..p]);
        if s[p] == b'\'' {
            // A doubled quote inside a string starts the next one.
            let end = memchr::memchr(b'\'', &s[p + 1..]).map_or(s.len(), |e| p + e + 2);
            out.extend_from_slice(&s[p..end]);
            i = end;
            continue;
        }
        let digits = s[p + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
        i = p + 1 + digits;
        out.push(b'#');
        let id = std::str::from_utf8(&s[p + 1..i]).ok();
        if let Some(id) = id.and_then(|t| t.parse().ok()) {
            out.extend_from_slice(new(id).to_string().as_bytes());
        }
    }
    out.extend_from_slice(&s[i..]);
}

// ----- GlobalIds -------------------------------------------------------------------------------

type Guid = [u8; 22];

/// Where the GlobalId starts, if it is the first parameter.
fn guid_at(params: &[u8]) -> Option<usize> {
    let space = |b: &&u8| b.is_ascii_whitespace();
    let at = 1 + params.get(1..)?.iter().take_while(space).count();
    (params.get(at) == Some(&b'\'') && params.get(at + 23) == Some(&b'\'')).then_some(at + 1)
}

fn guids<'a>(m: &'a Model, plan: &'a SavePlan) -> impl Iterator<Item = (u32, Guid)> + 'a {
    (0..m.len() as u32).filter_map(move |i| {
        if plan.deleted[i as usize] || m.flags(i) & flags::ROOT == 0 {
            return None;
        }
        let p = m.params_bytes(i);
        let g = match plan.patched.get(&i).and_then(|p| p.first()) {
            Some(Value::Str(s)) => s.as_slice().try_into().ok(),
            Some(_) => None,
            None => guid_at(p).and_then(|at| p[at..at + 22].try_into().ok()),
        };
        Some((i, g?))
    })
}

fn added_guids(plan: &SavePlan) -> impl Iterator<Item = Guid> + '_ {
    plan.added.iter().filter_map(|a| match a.params.first() {
        Some(Value::Str(s)) => s.as_slice().try_into().ok(),
        _ => None,
    })
}

// ----- contexts and structure ------------------------------------------------------------------

const CONTEXT: &str = "IFCGEOMETRICREPRESENTATIONCONTEXT";
const SUBCONTEXT: &str = "IFCGEOMETRICREPRESENTATIONSUBCONTEXT";
const MAP: &str = "IFCMAPCONVERSION";

/// The contexts of `b` that are the same as one of `a`: record there, record here.
fn same_contexts(a: (&Ctx, &Model, &SavePlan), b: (&Ctx, &Model, &SavePlan)) -> Vec<(u32, u32)> {
    let text = |m: &Model, i: u32, n: &str| {
        let t = m.attr(i, n).unwrap_or(Value::Null).display();
        t.to_ascii_uppercase()
    };
    let kind = |cx: &Ctx, m: &Model, i: u32| {
        let axes = target(m, m.attr(i, "WorldCoordinateSystem")).map(|w| cx.axis2(w));
        let mut axes = axes.unwrap_or(DMat4::IDENTITY);
        axes.w_axis = (axes.w_axis.truncate() * cx.unit).extend(1.0);
        let what = ["ContextType", "CoordinateSpaceDimension"].map(|n| text(m, i, n));
        (what, axes)
    };
    let mut same: Vec<(u32, u32)> = Vec::new();
    for i in of_type(b.1, b.2, CONTEXT) {
        let (what, axes) = kind(b.0, b.1, i);
        let there = of_type(a.1, a.2, CONTEXT).find(|&j| {
            let (w, x) = kind(a.0, a.1, j);
            w == what && x.abs_diff_eq(axes, 1e-6)
        });
        same.extend(there.map(|j| (i, j)));
    }
    let whole = same.clone();
    let view = ["ContextIdentifier", "ContextType", "TargetView"];
    let sub = |m: &Model, i: u32| {
        let parent = target(m, m.attr(i, "ParentContext"));
        let own = [
            text(m, i, "UserDefinedTargetView"),
            text(m, i, "TargetScale"),
        ];
        (parent, view.map(|n| text(m, i, n)), own)
    };
    for i in of_type(b.1, b.2, SUBCONTEXT) {
        let (parent, what, own) = sub(b.1, i);
        let parent = whole.iter().find(|w| Some(w.0) == parent).map(|w| w.1);
        let there = of_type(a.1, a.2, SUBCONTEXT)
            .find(|&j| parent.is_some() && sub(a.1, j) == (parent, what.clone(), own.clone()));
        same.extend(there.map(|j| (i, j)));
    }
    same
}

/// Height of a storey above that of its building, in metres.
fn elevation(cx: &Ctx, m: &Model, plan: &SavePlan, rec: u32) -> Option<f64> {
    Some(attr(m, plan, rec, "Elevation")?.as_f64()? * cx.unit)
}

type File<'a, 'b> = (&'a Ctx<'b>, &'a Model, &'a SavePlan, f64);

/// Sites, buildings and storeys of `b` that are one of `a`: record there, record here. Also
/// storeys that stay, in a building that does not.
fn same_places(a: File, b: File) -> (Vec<(u32, u32)>, Vec<u32>) {
    let (mut same, mut alone) = (Vec::new(), Vec::new());
    let roots = |m: &Model| {
        (0..m.spatial.len() as u32)
            .filter(|&n| m.spatial[n as usize].parent == NONE)
            .collect::<Vec<_>>()
    };
    let is_project = |m: &Model, n: u32| m.flags(m.spatial[n as usize].rec) & flags::PROJECT != 0;
    let first = |m: &Model| roots(m).into_iter().find(|&n| is_project(m, n));
    let (Some(pa), Some(pb)) = (first(a.1), first(b.1)) else {
        return (same, alone);
    };
    let mut todo = vec![(pb, pa)];
    while let Some((nb, na)) = todo.pop() {
        let mut free = a.1.spatial[na as usize].children.clone();
        free.retain(|&n| !a.2.deleted[a.1.spatial[n as usize].rec as usize]);
        for &child in &b.1.spatial[nb as usize].children {
            let rec = b.1.spatial[child as usize].rec;
            let class = b.1.type_name(rec);
            if b.2.deleted[rec as usize]
                || !matches!(class, "IFCSITE" | "IFCBUILDING" | "IFCBUILDINGSTOREY")
            {
                continue;
            }
            let text = |f: &File, r: u32, n: &str| {
                let t = attr(f.1, f.2, r, n).and_then(|v| v.as_str());
                t.unwrap_or_default().trim().to_lowercase()
            };
            let level = |f: &File, r: u32| Some(elevation(f.0, f.1, f.2, r)? + f.3);
            let fits = |by: &str, n: u32| {
                let r = a.1.spatial[n as usize].rec;
                let (x, y) = (text(&a, r, by), text(&b, rec, by));
                let near = match (level(&a, r), level(&b, rec)) {
                    (Some(x), Some(y)) => (x - y).abs() < 0.01,
                    _ => true,
                };
                a.1.type_name(r) == class && !x.is_empty() && x == y && near
            };
            // Its own shape, such as the ground, would be lost.
            let shape = attr(b.1, b.2, rec, "Representation").is_some_and(|v| v != Value::Null);
            let found = ["GlobalId", "Name"]
                .iter()
                .find_map(|by| free.iter().position(|&n| fits(by, n)));
            match found.filter(|_| !shape) {
                Some(k) => {
                    let n = free.remove(k);
                    same.push((rec, a.1.spatial[n as usize].rec));
                    todo.push((child, n));
                }
                None if class == "IFCBUILDINGSTOREY" => alone.push(rec),
                None => {}
            }
        }
    }
    (same, alone)
}

/// Leaves out a record that one of the first file stands for. Relations keep it as the whole
/// (`Relating…`), but no longer as a part, which the other one is already.
fn leave_out(m: &Model, plan: &mut SavePlan, rec: u32) {
    plan.deleted[rec as usize] = true;
    for &r in m.referrers(rec) {
        if plan.deleted[r as usize] || m.flags(r) & flags::RELATIONSHIP == 0 {
            continue;
        }
        if let Some(Value::List(mut l)) = attr(m, plan, r, "RelatedObjects") {
            let before = l.len();
            l.retain(|v| *v != Value::Ref(m.id(rec)));
            if l.is_empty() {
                plan.deleted[r as usize] = true;
            } else if l.len() < before {
                set(m, plan, r, "RelatedObjects", Value::List(l));
            }
        }
    }
}

// ----- merging ---------------------------------------------------------------------------------

/// Merges files into one, in the units of the first, and writes it.
pub fn write(
    parts: &[Part],
    options: Options,
    out: &mut dyn Write,
    progress: &mut dyn FnMut(f32),
) -> Result<Report, String> {
    let (first, ready, report) = prepare(parts, options)?;
    write_ready(parts[0].model, &first, &ready, out, progress)
        .map_err(|e| format!("write failed: {e}"))?;
    Ok(report)
}

/// Merges files into a new one. Refuses to overwrite one of them.
pub fn save(
    parts: &[Part],
    options: Options,
    path: &Path,
    progress: &mut dyn FnMut(f32),
) -> Result<Report, String> {
    if let Ok(new) = std::fs::canonicalize(path) {
        for p in parts {
            if std::fs::canonicalize(&p.model.path).is_ok_and(|x| x == new) {
                return Err("Cannot overwrite a file that is open. Choose a new file name.".into());
            }
        }
    }
    let (first, ready, report) = prepare(parts, options)?;
    write_file(path, &mut |w| {
        write_ready(parts[0].model, &first, &ready, w, progress)
    })?;
    Ok(report)
}

fn write_ready(
    m: &Model,
    first: &SavePlan,
    ready: &[Ready],
    out: &mut dyn Write,
    progress: &mut dyn FnMut(f32),
) -> std::io::Result<()> {
    let all = m.len() + ready.iter().map(|r| r.m.len()).sum::<usize>();
    let share = |n: usize| n as f32 / all.max(1) as f32;
    let progress = std::cell::RefCell::new(progress);
    let mut done = m.len();
    write_with(
        m,
        first,
        out,
        &mut |out, newline| {
            for r in ready {
                let (from, part) = (share(done), share(r.m.len()));
                r.write(out, newline, &mut |f| {
                    (progress.borrow_mut())(from + f * part)
                })?;
                done += r.m.len();
            }
            Ok(())
        },
        &mut |f| (progress.borrow_mut())(f * share(m.len())),
    )
}

fn prepare<'a>(
    parts: &[Part<'a>],
    options: Options,
) -> Result<(SavePlan, Vec<Ready<'a>>, Report), String> {
    let mut report = Report::default();
    let [first, others @ ..] = parts else {
        return Err("There are no files to merge.".into());
    };
    let a = first.model;
    for p in others {
        if p.model.schema.name != a.schema.name {
            return Err(format!(
                "{} is {}, but {} is {}. Only files of the same IFC version can be merged.",
                name(a),
                a.schema_id,
                name(p.model),
                p.model.schema_id
            ));
        }
    }
    let home = project(a).ok_or_else(|| format!("{} has no IfcProject.", name(a)))?;
    let mut plan = first.plan.clone();
    let cx = Ctx::new(a);
    if !first.position.is_zero() {
        place(&cx, a, &mut plan, &first.position);
    }
    let mut known = units(a);
    let mut more_units = Vec::new();
    let mut more_contexts = Vec::new();
    let mut offset = max_id(a, &plan);
    let mut used: FxHashSet<Guid> = guids(a, &plan).map(|g| g.1).collect();
    used.extend(added_guids(&plan));
    let mut known_programs: Vec<_> = programs(a, &plan)
        .into_iter()
        .map(|(i, x, y)| (a.id(i), x, y))
        .collect();
    let mut new_guids = Guids::new();
    let mut ready = Vec::new();
    for part in others {
        let m = part.model;
        let cy = Ctx::new(m);
        let mut p = part.plan.clone();
        if !part.position.is_zero() {
            place(&cy, m, &mut p, &part.position);
        }
        let mut replaced = Vec::new();

        // Units.
        let mut factors = FxHashMap::default();
        let (mut unknown, mut unclear) = (Vec::new(), Vec::new());
        let mut set_factor = |kind: &str, f: f64| {
            if (f - 1.0).abs() > 1e-9 {
                factors.insert(kind.to_string(), f);
            }
        };
        set_factor("LENGTH", cy.unit / cx.unit);
        set_factor("PLANEANGLE", cy.angle_scale / cx.angle_scale);
        let own = units(m);
        for (kind, u) in &own {
            if kind == "LENGTH" || kind == "PLANEANGLE" {
                continue;
            }
            match known.get(kind) {
                Some(k) => match (u.factor, k.factor) {
                    (Some(x), Some(y)) => set_factor(kind, x / y),
                    _ if kind == "MONETARY" && u.text == k.text => {}
                    _ if kind != "MONETARY"
                        && u.text == k.text
                        && same_unit(m, u.rec, a, k.rec) => {}
                    _ => unclear.push(kind.to_lowercase()),
                },
                None => {
                    unknown.push(kind.clone());
                    more_units.push(Value::Ref(m.id(u.rec) + offset));
                }
            }
        }
        for k in unknown {
            let u = &own[&k];
            known.insert(
                k,
                Unit {
                    rec: NONE,
                    factor: u.factor,
                    text: u.text.clone(),
                },
            );
        }
        unclear.extend(
            known
                .keys()
                .filter(|k| !own.contains_key(*k) && *k != "LENGTH" && *k != "PLANEANGLE")
                .map(|k| k.to_lowercase()),
        );
        unclear.retain(|k| measures(m, k));
        if !unclear.is_empty() {
            unclear.sort();
            report.warnings.push(format!(
                "Not converted, because {} has another or no unit for them: {}.",
                name(m),
                unclear.join(", ")
            ));
        }

        // Project, contexts and structure.
        let same = same_contexts((&cx, a, &plan), (&cy, m, &p));
        let here = project(m);
        if let Some(here) = here {
            for c in targets(m, attr(m, &p, here, "RepresentationContexts")) {
                if !same.iter().any(|s| s.0 == c) {
                    more_contexts.push(Value::Ref(m.id(c) + offset));
                }
            }
            if let Some(u) = target(m, attr(m, &p, here, "UnitsInContext")) {
                p.deleted[u as usize] = true;
            }
            leave_out(m, &mut p, here);
            replaced.push((here, home));
        }
        let maps: Vec<u32> = of_type(m, &p, MAP).collect();
        let first_map = of_type(a, &plan, MAP).next();
        for i in maps {
            let there = first_map.filter(|_| {
                let c = target(m, m.attr(i, "SourceCRS"));
                same.iter().any(|s| Some(s.0) == c)
            });
            let numbers = |m: &Model, i: u32| m.params(i).map(|p| p[2..].to_vec()).ok();
            let fits = part.position == first.position && !factors.contains_key("LENGTH");
            if !fits || there.is_some_and(|t| numbers(a, t) != numbers(m, i)) {
                report.warnings.push(format!(
                    "The map coordinates of {} are left out: they do not fit those of {}.",
                    name(m),
                    name(a)
                ));
            }
            if !fits || there.is_some() {
                p.deleted[i as usize] = true;
            }
        }
        for &(i, j) in &same {
            p.deleted[i as usize] = true;
            replaced.push((i, j));
        }
        if options.join {
            let (za, zb) = (first.position.at[2], part.position.at[2]);
            let (same, alone) = same_places((&cx, a, &plan, za), (&cy, m, &p, zb));
            report.joined += same.len();
            for &(i, _) in &same {
                leave_out(m, &mut p, i);
            }
            replaced.extend(same);
            for i in alone {
                if let Some(e) = elevation(&cy, m, &p, i).filter(|_| za != zb) {
                    let e = times((e + zb - za) / cy.unit, 1.0);
                    set(m, &mut p, i, "Elevation", Value::Real(real_text(e)));
                }
            }
        }
        if factors.contains_key("PLANEANGLE")
            && of_type(m, &p, "IFCSWEPTDISKSOLID").any(|i| {
                let set = |n: &str| m.attr(i, n).is_some_and(|v| v != Value::Null);
                m.schema.name != "IFC2X3" && (set("StartParam") || set("EndParam"))
            })
        {
            report.warnings.push(format!(
                "Pipes of {} that start or end in a bend may change: it has another unit for angles.",
                name(m)
            ));
        }

        let mut ids: FxHashMap<u64, u64> = replaced
            .into_iter()
            .map(|(i, j)| (m.id(i), a.id(j)))
            .collect();
        for (i, x, y) in programs(m, &p) {
            match known_programs.iter().find(|k| k.1 == x || k.2 == y) {
                Some(k) => {
                    p.deleted[i as usize] = true;
                    ids.insert(m.id(i), k.0);
                }
                None => known_programs.push((m.id(i) + offset, x, y)),
            }
        }

        // GlobalIds.
        let mut fresh = FxHashMap::default();
        let mut mine = Vec::new();
        for (i, g) in guids(m, &p) {
            if !used.contains(&g) {
                mine.push(g);
                continue;
            }
            if let Value::Str(s) = new_guids.next() {
                fresh.insert(i, s);
            }
            report.renewed += usize::from(m.product_of.contains_key(&i));
        }
        used.extend(mine);
        used.extend(added_guids(&p));

        let next = offset + max_id(m, &p);
        ready.push(Ready {
            m,
            plan: p,
            offset,
            replaced: ids,
            guids: fresh,
            factors,
        });
        offset = next;
    }
    let mut extend = |rec: Option<u32>, n: &str, more: Vec<Value>| {
        let Some(rec) = rec.filter(|_| !more.is_empty()) else {
            return;
        };
        let mut l = match attr(a, &plan, rec, n) {
            Some(Value::List(l)) => l,
            _ => Vec::new(),
        };
        l.extend(more);
        set(a, &mut plan, rec, n, Value::List(l));
    };
    extend(Some(home), "RepresentationContexts", more_contexts);
    extend(
        target(a, a.attr(home, "UnitsInContext")),
        "Units",
        more_units,
    );
    Ok((plan, ready, report))
}

/// Whether a file has values of a kind that take the unit of the project.
fn measures(m: &Model, kind: &str) -> bool {
    let kind = kind.to_ascii_uppercase();
    let quantity = match kind.as_str() {
        "MASS" => "IFCQUANTITYWEIGHT".to_string(),
        k => format!("IFCQUANTITY{k}"),
    };
    let value = format!("IFC{kind}MEASURE(");
    m.type_names.contains(&quantity) || memchr::memmem::find(m.data(), value.as_bytes()).is_some()
}

/// The programs in a file: identifier, and name with version. Each may be there only once.
fn programs(m: &Model, plan: &SavePlan) -> Vec<(u32, String, [String; 2])> {
    let text = |i, n| m.attr(i, n).unwrap_or(Value::Null).display();
    of_type(m, plan, "IFCAPPLICATION")
        .map(|i| {
            let full = ["ApplicationFullName", "Version"].map(|n| text(i, n));
            (i, text(i, "ApplicationIdentifier"), full)
        })
        .collect()
}

/// Two units without a known factor that are written the same.
fn same_unit(m: &Model, i: u32, a: &Model, j: u32) -> bool {
    j != NONE
        && m.type_name(i) == a.type_name(j)
        && m.type_name(i) == "IFCSIUNIT"
        && m.params(i) == a.params(j)
}
