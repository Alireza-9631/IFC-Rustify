//! Selecting elements by their data: class, attributes (Name, Tag, ...) and property values.
//!
//! A condition is written `Field Op Value`, for example:
//! - `Class = IfcBeam` (subtypes included)
//! - `Name ~ HEA` (contains), `Tag = W01`, `ObjectType != Steel`
//! - `Pset_BeamCommon.LoadBearing = TRUE`, `Profile = HEA200` (any property set),
//!   `*.Weight > 100`, `Qto_BeamBaseQuantities.Length >= 6000`
//! - `Pset_X.Fire rating exists`, `Finish missing`
//! - `Anything ~ HEA200`: in any attribute or property
//! - `Material = S355`, `Storey = Level 2`, `Container = Level 2` (the storey, space, ... it is in)
//! - `Group ~ Lot 1`: the names of all groups it is in
//! - `Changed exists`, `Changed = Tag`: elements with unsaved changes
//!
//! Text comparisons ignore case. `>`, `<`, `>=`, `<=` compare numbers. An instance's own
//! property set value wins over its type's.

use crate::edit::Edit;
use crate::model::{flags, Model, NONE};
use crate::props::{changed_names, pending_values};
use crate::step::Value;
use rayon::prelude::*;
use rustc_hash::FxHashMap;

/// Attributes matched by name (anything else is a property name).
pub const ATTRIBUTES: &[&str] = &[
    "Class",
    "Name",
    "Tag",
    "ObjectType",
    "Description",
    "GlobalId",
    "LongName",
    "PredefinedType",
    "Material",
    "Storey",
    "Container",
    "Group",
    "Document",
    "Anything",
    "Changed",
];

/// Those of [`ATTRIBUTES`] that say what an element is made of and where it is.
pub const DERIVED: &[&str] = &["Material", "Storey", "Container", "Group", "Document"];

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Field {
    Class,
    /// Every attribute and property.
    Any,
    /// Names of what unsaved changes affect.
    Changed,
    Attr(String),
    /// Property `name` in property sets named `pset` (None: any property set).
    Prop {
        pset: Option<String>,
        name: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Equals,
    NotEquals,
    Contains,
    NotContains,
    StartsWith,
    Greater,
    GreaterEq,
    Less,
    LessEq,
    Exists,
    Missing,
}

impl Op {
    pub const ALL: [Op; 11] = [
        Op::Equals,
        Op::NotEquals,
        Op::Contains,
        Op::NotContains,
        Op::StartsWith,
        Op::Greater,
        Op::GreaterEq,
        Op::Less,
        Op::LessEq,
        Op::Exists,
        Op::Missing,
    ];

    pub fn symbol(self) -> &'static str {
        match self {
            Op::Equals => "=",
            Op::NotEquals => "!=",
            Op::Contains => "~",
            Op::NotContains => "!~",
            Op::StartsWith => "^=",
            Op::Greater => ">",
            Op::GreaterEq => ">=",
            Op::Less => "<",
            Op::LessEq => "<=",
            Op::Exists => "exists",
            Op::Missing => "missing",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Op::Equals => "equals",
            Op::NotEquals => "not equal to",
            Op::Contains => "contains",
            Op::NotContains => "does not contain",
            Op::StartsWith => "starts with",
            Op::Greater => ">",
            Op::GreaterEq => ">=",
            Op::Less => "<",
            Op::LessEq => "<=",
            Op::Exists => "has a value",
            Op::Missing => "has no value",
        }
    }

    pub fn takes_value(self) -> bool {
        !matches!(self, Op::Exists | Op::Missing)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Cond {
    pub field: Field,
    pub op: Op,
    pub value: String,
}

impl Field {
    /// `Class`, an attribute name, `Pset.Property`, `*.Property` or a bare property name.
    pub fn parse(s: &str) -> Field {
        let s = s.trim();
        if s.eq_ignore_ascii_case("class") {
            return Field::Class;
        }
        if s.eq_ignore_ascii_case("anything") {
            return Field::Any;
        }
        if s.eq_ignore_ascii_case("changed") {
            return Field::Changed;
        }
        if let Some(a) = ATTRIBUTES.iter().find(|a| a.eq_ignore_ascii_case(s)) {
            return Field::Attr(a.to_string());
        }
        match s.split_once('.') {
            Some((p, n)) if !p.trim().is_empty() && !n.trim().is_empty() => Field::Prop {
                pset: (p.trim() != "*").then(|| p.trim().to_string()),
                name: n.trim().to_string(),
            },
            _ => Field::Prop {
                pset: None,
                name: s.to_string(),
            },
        }
    }

    pub fn text(&self) -> String {
        match self {
            Field::Class => "Class".into(),
            Field::Any => "Anything".into(),
            Field::Changed => "Changed".into(),
            Field::Attr(a) => a.clone(),
            Field::Prop {
                pset: Some(p),
                name,
            } => format!("{p}.{name}"),
            Field::Prop { pset: None, name } => name.clone(),
        }
    }
}

impl Cond {
    /// Parses `Field Op Value`, e.g. `Pset_WallCommon.FireRating = EI60` or `Tag exists`.
    pub fn parse(s: &str) -> Result<Cond, String> {
        let s = s.trim();
        let lower = s.to_ascii_lowercase();
        for (word, op) in [(" exists", Op::Exists), (" missing", Op::Missing)] {
            if lower.ends_with(word) {
                let f = &s[..s.len() - word.len()];
                return Ok(Cond {
                    field: Field::parse(f),
                    op,
                    value: String::new(),
                });
            }
        }
        // Longest symbols first so ">=" is not read as ">".
        let ops = [
            ("!=", Op::NotEquals),
            ("!~", Op::NotContains),
            ("^=", Op::StartsWith),
            (">=", Op::GreaterEq),
            ("<=", Op::LessEq),
            ("=", Op::Equals),
            ("~", Op::Contains),
            (">", Op::Greater),
            ("<", Op::Less),
        ];
        let mut best: Option<(usize, &str, Op)> = None;
        for (sym, op) in ops {
            if let Some(i) = s.find(sym) {
                if best.is_none_or(|(b, bs, _)| i < b || (i == b && sym.len() > bs.len())) {
                    best = Some((i, sym, op));
                }
            }
        }
        let Some((i, sym, op)) = best else {
            return Err(format!(
                "no operator in \"{s}\" (use = != ~ !~ ^= > >= < <= exists missing)"
            ));
        };
        let field = s[..i].trim();
        if field.is_empty() {
            return Err(format!("no field before \"{sym}\" in \"{s}\""));
        }
        Ok(Cond {
            field: Field::parse(field),
            op,
            value: unquote(s[i + sym.len()..].trim()).to_string(),
        })
    }

    pub fn text(&self) -> String {
        if self.op.takes_value() {
            format!("{} {} {}", self.field.text(), self.op.symbol(), self.value)
        } else {
            format!("{} {}", self.field.text(), self.op.symbol())
        }
    }

    /// Does a value (the field is present) satisfy the condition?
    fn test(&self, text: &str) -> bool {
        let v = self.value.trim();
        let t = text.trim();
        let num = || Some((parse_num(t)?, parse_num(v)?));
        match self.op {
            Op::Exists => !t.is_empty(),
            Op::Missing => t.is_empty(),
            Op::Equals => match num() {
                Some((a, b)) => (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1.0),
                None => {
                    t.to_lowercase() == v.to_lowercase()
                        || (bool_word(t).is_some() && bool_word(t) == bool_word(v))
                }
            },
            Op::NotEquals => !Cond {
                op: Op::Equals,
                ..self.clone()
            }
            .test(text),
            Op::Contains => t.to_lowercase().contains(&v.to_lowercase()),
            Op::NotContains => !t.to_lowercase().contains(&v.to_lowercase()),
            Op::StartsWith => t.to_lowercase().starts_with(&v.to_lowercase()),
            Op::Greater => num().is_some_and(|(a, b)| a > b),
            Op::GreaterEq => num().is_some_and(|(a, b)| a >= b),
            Op::Less => num().is_some_and(|(a, b)| a < b),
            Op::LessEq => num().is_some_and(|(a, b)| a <= b),
        }
    }
}

/// IFC booleans and logicals are written .T. / .F. / .U.; accept yes/no words too.
pub(crate) fn bool_word(s: &str) -> Option<u8> {
    match s.trim().trim_matches('.').to_ascii_lowercase().as_str() {
        "t" | "true" | "yes" | "y" | "1" => Some(1),
        "f" | "false" | "no" | "n" | "0" => Some(0),
        "u" | "unknown" => Some(2),
        _ => None,
    }
}

fn unquote(s: &str) -> &str {
    for q in ['"', '\''] {
        if s.len() >= 2 && s.starts_with(q) && s.ends_with(q) {
            return &s[1..s.len() - 1];
        }
    }
    s
}

/// A number at the start of `s` ("6000", "6000.", "1.5E3", "12 mm").
fn parse_num(s: &str) -> Option<f64> {
    let s = s.trim();
    let end = s
        .char_indices()
        .take_while(|&(i, c)| {
            c.is_ascii_digit()
                || c == '.'
                || ((c == '-' || c == '+') && i == 0)
                || c == 'e'
                || c == 'E'
        })
        .map(|(i, c)| i + c.len_utf8())
        .last()?;
    let n = &s[..end];
    n.parse::<f64>()
        .ok()
        .or_else(|| n.trim_end_matches(['e', 'E', '.']).parse().ok())
}

/// Which products (by index in `m.products`) satisfy all conditions, with `edits` applied.
/// `progress` gets 0..1.
pub fn matches(
    m: &Model,
    conds: &[Cond],
    edits: &[Edit],
    progress: &(dyn Fn(f32) + Sync),
) -> Vec<bool> {
    let mut out = vec![true; m.products.len()];
    for (k, c) in conds.iter().enumerate() {
        let step = |f: f32| progress((k as f32 + f) / conds.len() as f32);
        let r = eval(m, c, edits, &step);
        for (o, r) in out.iter_mut().zip(r) {
            *o &= r;
        }
    }
    progress(1.0);
    out
}

/// What an element is made of and where it is: these are not attributes of its record. None for a
/// real attribute.
fn derived(m: &Model, attr: &str, edits: &[Edit]) -> Option<Vec<Option<String>>> {
    let place = |storey: bool| {
        let of = |p: &crate::model::Product| {
            let mut n = p.container;
            if storey {
                if let Some(&own) = m.spatial_of.get(&p.rec) {
                    n = own;
                }
                let mut guard = 0;
                while n != NONE && m.type_name(m.spatial[n as usize].rec) != "IFCBUILDINGSTOREY" {
                    n = m.spatial[n as usize].parent;
                    guard += 1;
                    if guard > 64 {
                        return None;
                    }
                }
            }
            (n != NONE).then(|| m.spatial[n as usize].name.clone())
        };
        m.products.par_iter().map(of).collect()
    };
    match attr {
        "Material" => {
            let mut v = crate::quantity::material_names(m);
            // Some programs only write it as a property.
            if v.iter().any(|v| v.is_none()) {
                for (v, p) in v.iter_mut().zip(prop_values(m, edits, None, "Material")) {
                    *v = v.take().or(p);
                }
            }
            Some(v)
        }
        "Storey" => Some(place(true)),
        "Container" => Some(place(false)),
        "Group" => Some(crate::groups::names(m, edits)),
        "Document" => Some(crate::documents::names(m, edits)),
        _ => None,
    }
}

/// Unsaved values of the attributes: (record, attribute in lower case).
fn edited_attrs(edits: &[Edit]) -> FxHashMap<(u32, String), String> {
    let mut out = FxHashMap::default();
    for e in edits {
        if let Edit::SetAttr {
            targets,
            attr,
            value,
        } = e
        {
            let (attr, value) = (attr.to_ascii_lowercase(), value.display());
            for &t in targets {
                out.insert((t, attr.clone()), value.clone());
            }
        }
    }
    out
}

fn eval(m: &Model, c: &Cond, edits: &[Edit], progress: &(dyn Fn(f32) + Sync)) -> Vec<bool> {
    // "Not" about several values: none of them does.
    if matches!(c.field, Field::Any | Field::Changed) {
        let op = match c.op {
            Op::NotEquals => Some(Op::Equals),
            Op::NotContains => Some(Op::Contains),
            Op::Missing => Some(Op::Exists),
            _ => None,
        };
        if let Some(op) = op {
            let mut r = eval(m, &Cond { op, ..c.clone() }, edits, progress);
            r.iter_mut().for_each(|x| *x = !*x);
            return r;
        }
    }
    match &c.field {
        Field::Class => m
            .products
            .par_iter()
            .map(|p| {
                let name = m.class_name(p.class);
                match c.op {
                    // Subtypes included: "IfcBuildingElement" matches walls, beams, ...
                    Op::Equals => m.is_a(p.rec, c.value.trim()),
                    Op::NotEquals => !m.is_a(p.rec, c.value.trim()),
                    _ => c.test(name),
                }
            })
            .collect(),
        Field::Attr(a) => {
            if let Some(v) = derived(m, a, edits) {
                let test = |t: &Option<String>| c.test(t.as_deref().unwrap_or_default());
                return v.par_iter().map(test).collect();
            }
            let edited = edited_attrs(edits);
            let low = a.to_ascii_lowercase();
            m.products
                .par_iter()
                .map(|p| {
                    if !edited.is_empty() {
                        if let Some(v) = edited.get(&(p.rec, low.clone())) {
                            return c.test(v);
                        }
                    }
                    let text = match a.as_str() {
                        "Name" => p.name.to_string(),
                        "Tag" => p.tag.to_string(),
                        "GlobalId" => p.guid.to_string(),
                        _ => m.attr(p.rec, a).map(|v| v.display()).unwrap_or_default(),
                    };
                    c.test(&text)
                })
                .collect()
        }
        Field::Prop { pset, name } => eval_prop(m, c, edits, pset.as_deref(), Some(name), progress),
        Field::Any => {
            let mut hit = eval_prop(m, c, edits, None, None, progress);
            let edited = edited_attrs(edits);
            let attrs: Vec<&str> = ATTRIBUTES
                .iter()
                .copied()
                .filter(|a| matches!(Field::parse(a), Field::Attr(_)))
                .collect();
            hit.par_iter_mut().zip(&m.products).for_each(|(h, p)| {
                if *h {
                    return;
                }
                let values = m.params(p.rec).unwrap_or_default();
                *h = c.test(m.class_name(p.class))
                    || attrs.iter().any(|a| {
                        let new = (!edited.is_empty())
                            .then(|| edited.get(&(p.rec, a.to_ascii_lowercase())))
                            .flatten();
                        match new {
                            Some(v) => c.test(v),
                            None => m
                                .attr_index(p.rec, a)
                                .and_then(|i| values.get(i))
                                .is_some_and(|v| c.test(&v.display())),
                        }
                    });
            });
            hit
        }
        Field::Changed => {
            let names = changed_names(edits);
            m.products
                .iter()
                .map(|p| {
                    names.get(&p.rec).is_some_and(|l| {
                        l.iter().any(|n| {
                            // "Pset.Property", and just "Property".
                            c.test(n) || n.split_once('.').is_some_and(|(_, p)| c.test(p))
                        })
                    })
                })
                .collect()
        }
    }
}

/// The value every product has for one attribute or property.
pub struct Values {
    /// The different values, sorted (numbers by size).
    pub texts: Vec<String>,
    /// Per product: index in `texts`, or [`NO_VALUE`].
    pub of: Vec<u32>,
}

pub const NO_VALUE: u32 = u32::MAX;

/// The values of a field, with `edits` applied. An element's own value wins over its type's; of
/// several, the first one counts. Empty ones count as no value.
pub fn values(m: &Model, field: &Field, edits: &[Edit]) -> Values {
    let texts: Vec<Option<String>> = match field {
        Field::Class => {
            let class = |p: &crate::model::Product| Some(m.class_name(p.class).to_string());
            m.products.par_iter().map(class).collect()
        }
        Field::Attr(a) if DERIVED.contains(&&**a) => derived(m, a, edits).unwrap_or_default(),
        Field::Attr(a) => {
            let edited = edited_attrs(edits);
            let low = a.to_ascii_lowercase();
            let text = |p: &crate::model::Product| {
                if !edited.is_empty() {
                    if let Some(v) = edited.get(&(p.rec, low.clone())) {
                        return Some(v.clone());
                    }
                }
                m.attr(p.rec, a).map(|v| v.display())
            };
            m.products.par_iter().map(text).collect()
        }
        Field::Prop { pset, name } => prop_values(m, edits, pset.as_deref(), name),
        Field::Changed => {
            let names = changed_names(edits);
            let text = |p: &crate::model::Product| Some(names.get(&p.rec)?.join(", "));
            m.products.iter().map(text).collect()
        }
        Field::Any => vec![None; m.products.len()],
    };
    sort_values(texts)
}

/// What is known about one product: its class, attributes and properties that have a value.
pub fn data_of(m: &Model, product: u32, edits: &[Edit]) -> Vec<(Field, String)> {
    let p = &m.products[product as usize];
    let mut out: Vec<(Field, String)> = Vec::new();
    let mut add = |f: Field, v: String| {
        if !v.trim().is_empty() && out.iter().all(|(o, _)| *o != f) {
            out.push((f, v.trim().to_string()));
        }
    };
    let edited = edited_attrs(edits);
    for a in ATTRIBUTES {
        let field = Field::parse(a);
        let text = match &field {
            Field::Class => Some(m.class_name(p.class).to_string()),
            Field::Attr(a) if DERIVED.contains(&&**a) => {
                derived(m, a, edits).and_then(|mut v| v.get_mut(product as usize)?.take())
            }
            Field::Attr(a) => match edited.get(&(p.rec, a.to_ascii_lowercase())) {
                Some(v) => Some(v.clone()),
                None => m.attr(p.rec, a).map(|v| v.display()),
            },
            _ => None,
        };
        add(field, text.unwrap_or_default());
    }
    let mut sets = crate::props::pending_property_sets(m, p.rec, edits);
    // Its own values win.
    sets.sort_by_key(|s| s.from_type);
    for s in sets {
        for p in s.props {
            let pset = Some(s.name.clone()).filter(|n| !n.is_empty());
            add(Field::Prop { pset, name: p.name }, p.value);
        }
    }
    out
}

/// The products that have the same values as this one in all `fields`, and these values. Numbers
/// may differ by a millionth. An error: the field that this product does not have.
pub fn similar<'a>(
    m: &Model,
    product: u32,
    fields: &'a [Field],
    edits: &[Edit],
) -> Result<(Vec<bool>, Vec<String>), &'a Field> {
    let mut hits = vec![true; m.products.len()];
    let mut own = Vec::new();
    for f in fields {
        let v = values(m, f, edits);
        let k = v.of[product as usize];
        let text = v.texts.get(k as usize).ok_or(f)?;
        // (Tags and names such as 007 are not numbers.)
        let number = |t: &str| {
            t.parse::<f64>()
                .ok()
                .filter(|_| matches!(f, Field::Prop { .. }))
        };
        let near = |t: &String| match (number(t), number(text)) {
            (Some(a), Some(b)) if t.contains('.') || text.contains('.') => {
                (a - b).abs() <= 1e-6 * a.abs().max(b.abs())
            }
            _ => t == text,
        };
        let same: Vec<bool> = v.texts.iter().map(near).collect();
        let fits = |k: &u32| same.get(*k as usize).copied().unwrap_or(false);
        hits.iter_mut().zip(&v.of).for_each(|(h, k)| *h &= fits(k));
        own.push(text.clone());
    }
    Ok((hits, own))
}

/// The order people expect: numbers in the texts by size ("Level 2" before "Level 10"), and
/// upper and lower case together.
pub fn by_eye(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering::Equal;
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    // The digits that come next, without zeros in front.
    let digits = |c: &mut std::iter::Peekable<std::str::Chars>| {
        while c.next_if_eq(&'0').is_some() {}
        let mut s = String::new();
        while let Some(d) = c.next_if(|d| d.is_ascii_digit()) {
            s.push(d);
        }
        s
    };
    loop {
        let (Some(&p), Some(&q)) = (x.peek(), y.peek()) else {
            return x.peek().is_some().cmp(&y.peek().is_some());
        };
        let order = if p.is_ascii_digit() && q.is_ascii_digit() {
            let (m, n) = (digits(&mut x), digits(&mut y));
            m.len().cmp(&n.len()).then(m.cmp(&n))
        } else {
            x.next();
            y.next();
            p.to_lowercase().cmp(q.to_lowercase())
        };
        if order != Equal {
            return order;
        }
    }
}

/// Numbers the different values.
pub(crate) fn sort_values(texts: Vec<Option<String>>) -> Values {
    let filled = |t: &Option<String>| {
        let t = t.as_ref()?.trim();
        (!t.is_empty()).then(|| t.to_string())
    };
    let texts: Vec<Option<String>> = texts.par_iter().map(filled).collect();
    let different: rustc_hash::FxHashSet<&str> = texts.iter().flatten().map(|t| &**t).collect();
    let mut sorted: Vec<&str> = different.into_iter().collect();
    let number = |s: &str| s.replace(',', "").parse::<f64>().ok();
    sorted.par_sort_by(|a, b| match (number(a), number(b)) {
        (Some(x), Some(y)) => x.total_cmp(&y).then(a.cmp(b)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => by_eye(a, b).then_with(|| a.cmp(b)),
    });
    let at: FxHashMap<&str, u32> = sorted.iter().zip(0..).map(|(t, i)| (*t, i)).collect();
    let of = texts.par_iter();
    let of = of.map(|t| t.as_ref().map_or(NO_VALUE, |t| at[&**t]));
    Values {
        of: of.collect(),
        texts: sorted.into_iter().map(String::from).collect(),
    }
}

/// See [`values`].
fn prop_values(m: &Model, edits: &[Edit], pset: Option<&str>, name: &str) -> Vec<Option<String>> {
    let n = m.len() as u32;
    let is = |i: u32, t: &str| m.type_name(i) == t;
    // The value in each property set that has the property.
    let in_set: FxHashMap<u32, String> = (0..n)
        .into_par_iter()
        .filter(|&i| is(i, "IFCPROPERTYSET") || is(i, "IFCELEMENTQUANTITY"))
        .filter_map(|i| {
            if pset.is_some_and(|ps| {
                let set = m.attr(i, "Name");
                let set = set.as_ref().and_then(|v| v.as_str()).unwrap_or_default();
                !set.eq_ignore_ascii_case(ps)
            }) {
                return None;
            }
            let list = m.attr(i, "HasProperties");
            let list = list.or_else(|| m.attr(i, "Quantities"))?;
            let ids = crate::step::ref_ids(&list).into_iter();
            let mut props = ids
                .filter_map(|id| m.idx_of(id))
                .filter(|&p| first_string_is(m, p, name));
            let p = props.next()?;
            Some((i, m.property_value_text(p, &m.params(p).ok()?)))
        })
        .collect();
    let value_of = |v: &Value| {
        let ids = crate::step::ref_ids(v).into_iter();
        let mut values = ids.filter_map(|id| in_set.get(&m.idx_of(id)?));
        values.next()
    };
    let related = |r: u32| {
        let v = m.attr(r, "RelatedObjects");
        let ids = v.map(|v| crate::step::ref_ids(&v)).unwrap_or_default();
        ids.into_iter().filter_map(|id| m.idx_of(id))
    };
    // Per element: the lowest relationship with a value, so the result is always the same.
    let own: Vec<(u32, &String)> = (0..n)
        .into_par_iter()
        .filter(|&r| is(r, "IFCRELDEFINESBYPROPERTIES"))
        .filter_map(|r| {
            let v = value_of(&m.attr(r, "RelatingPropertyDefinition")?)?;
            Some((r, v))
        })
        .collect();
    let mut found: Vec<Option<&String>> = vec![None; m.len()];
    for (r, v) in own {
        for e in related(r) {
            let slot = &mut found[e as usize];
            // An empty value gives way to a filled one.
            if slot.is_none_or(|s| s.trim().is_empty()) {
                *slot = Some(v);
            }
        }
    }
    let types: FxHashMap<u32, &String> = m
        .products
        .par_iter()
        .filter(|p| m.flags(p.rec) & flags::TYPE_OBJECT != 0)
        .filter_map(|p| Some((p.rec, value_of(&m.attr(p.rec, "HasPropertySets")?)?)))
        .collect();
    let by_type: Vec<(u32, &String)> = (0..n)
        .into_par_iter()
        .filter(|&r| is(r, "IFCRELDEFINESBYTYPE"))
        .filter_map(|r| {
            let t = m.attr(r, "RelatingType")?.as_ref_id()?;
            Some((r, *types.get(&m.idx_of(t)?)?))
        })
        .collect();
    for (r, v) in by_type {
        for e in related(r) {
            found[e as usize].get_or_insert(v);
        }
    }
    for (&t, &v) in &types {
        found[t as usize].get_or_insert(v);
    }
    let pending = pending_values(m, edits, pset, Some(name));
    let first = |l: &[String]| {
        let filled = l.iter().find(|v| !v.trim().is_empty());
        filled.or(l.first()).cloned()
    };
    let products = m.products.par_iter();
    products
        .map(|p| match pending.get(&p.rec) {
            Some((own, its)) => first(own).or_else(|| first(its)),
            None => found[p.rec as usize].cloned(),
        })
        .collect()
}

/// Per record: 0 = property not there, 1 = there and matches, 2 = there, no match.
fn eval_prop(
    m: &Model,
    c: &Cond,
    edits: &[Edit],
    pset: Option<&str>,
    name: Option<&str>,
    progress: &(dyn Fn(f32) + Sync),
) -> Vec<bool> {
    let n = m.len();
    let ty = |i: usize| m.type_name(i as u32);

    // 1. Property sets and quantity sets that hold the property.
    let set_status: FxHashMap<u32, u8> = (0..n)
        .into_par_iter()
        .filter(|&i| matches!(ty(i), "IFCPROPERTYSET" | "IFCELEMENTQUANTITY"))
        .filter_map(|i| {
            let s = set_status(m, i as u32, c, pset, name);
            (s != 0).then_some((i as u32, s))
        })
        .collect();
    progress(0.4);

    // 2. Elements: own property sets, then their type's.
    let mut own = vec![0u8; n];
    let mut from_type = vec![0u8; n];
    let merge = |slot: &mut u8, s: u8| {
        // A match anywhere wins over a non-match.
        if *slot != 1 {
            *slot = s;
        }
    };
    let sets_of = |v: &Value| -> u8 {
        let mut st = 0u8;
        let mut visit = |id: u64| {
            if let Some(&s) = m.idx_of(id).and_then(|i| set_status.get(&i)) {
                if st != 1 {
                    st = s;
                }
            }
        };
        crate::step::ref_ids(v).into_iter().for_each(&mut visit);
        st
    };
    let related = |r: u32| -> Vec<u32> {
        match m.attr(r, "RelatedObjects") {
            Some(Value::List(l)) => l
                .iter()
                .filter_map(|x| x.as_ref_id())
                .filter_map(|id| m.idx_of(id))
                .collect(),
            _ => Vec::new(),
        }
    };
    let own_hits: Vec<(u32, u8)> = (0..n)
        .into_par_iter()
        .filter(|&i| ty(i) == "IFCRELDEFINESBYPROPERTIES")
        .flat_map_iter(|i| {
            let r = i as u32;
            let s = m
                .attr(r, "RelatingPropertyDefinition")
                .map(|v| sets_of(&v))
                .unwrap_or(0);
            let objs = if s != 0 { related(r) } else { Vec::new() };
            objs.into_iter().map(move |o| (o, s))
        })
        .collect();
    for (o, s) in own_hits {
        merge(&mut own[o as usize], s);
    }
    progress(0.7);
    // Type objects: their HasPropertySets.
    let type_status: FxHashMap<u32, u8> = m
        .products
        .par_iter()
        .filter(|p| m.flags(p.rec) & flags::TYPE_OBJECT != 0)
        .filter_map(|p| {
            let s = m
                .attr(p.rec, "HasPropertySets")
                .map(|v| sets_of(&v))
                .unwrap_or(0);
            (s != 0).then_some((p.rec, s))
        })
        .collect();
    for (&t, &s) in &type_status {
        merge(&mut own[t as usize], s);
    }
    let type_hits: Vec<(u32, u8)> = (0..n)
        .into_par_iter()
        .filter(|&i| ty(i) == "IFCRELDEFINESBYTYPE")
        .flat_map_iter(|i| {
            let r = i as u32;
            let s = m
                .attr(r, "RelatingType")
                .and_then(|v| v.as_ref_id())
                .and_then(|id| m.idx_of(id))
                .and_then(|t| type_status.get(&t).copied())
                .unwrap_or(0);
            let objs = if s != 0 { related(r) } else { Vec::new() };
            objs.into_iter().map(move |o| (o, s))
        })
        .collect();
    for (o, s) in type_hits {
        merge(&mut from_type[o as usize], s);
    }
    progress(0.9);
    // 3. Unsaved values.
    let status = |values: &[String]| {
        let ok = |v: &String| match c.op {
            Op::Exists | Op::Missing => !v.trim().is_empty(),
            _ => c.test(v),
        };
        match values {
            [] => 0,
            v if v.iter().any(ok) => 1,
            _ => 2,
        }
    };
    for (e, (mine, its)) in pending_values(m, edits, pset, name) {
        own[e as usize] = status(&mine);
        from_type[e as usize] = status(&its);
    }
    progress(0.95);

    m.products
        .iter()
        .map(|p| {
            let i = p.rec as usize;
            if name.is_none() {
                return own[i] == 1 || from_type[i] == 1;
            }
            let s = if own[i] != 0 { own[i] } else { from_type[i] };
            match c.op {
                // Not there, or there without a value.
                Op::Missing => s != 1,
                Op::Exists => s == 1,
                _ => s == 1,
            }
        })
        .collect()
}

/// Status of one property set for the condition (see [`eval_prop`]).
fn set_status(m: &Model, d: u32, c: &Cond, pset: Option<&str>, name: Option<&str>) -> u8 {
    let Ok(p) = m.params(d) else { return 0 };
    if let Some(ps) = pset {
        let set_name = m
            .attr_index(d, "Name")
            .and_then(|i| p.get(i))
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        if !set_name.eq_ignore_ascii_case(ps) {
            return 0;
        }
    }
    let list = m
        .attr_index(d, "HasProperties")
        .or_else(|| m.attr_index(d, "Quantities"))
        .and_then(|i| p.get(i))
        .and_then(|v| v.as_list().map(|l| l.to_vec()))
        .unwrap_or_default();
    let mut status = 0u8;
    for v in list {
        let Some(pi) = v.as_ref_id().and_then(|id| m.idx_of(id)) else {
            continue;
        };
        if name.is_some_and(|n| !first_string_is(m, pi, n)) {
            continue;
        }
        let Ok(pp) = m.params(pi) else { continue };
        let text = m.property_value_text(pi, &pp);
        let ok = match c.op {
            // A property with an empty value counts as missing.
            Op::Exists | Op::Missing => !text.trim().is_empty(),
            _ => c.test(&text),
        };
        if ok {
            return 1;
        }
        status = 2;
    }
    status
}

/// Quick check of a property's Name (its first attribute) without parsing the record.
pub(crate) fn first_string_is(m: &Model, idx: u32, name: &str) -> bool {
    let raw = m.params_bytes(idx);
    let Some(start) = raw.iter().position(|&b| b == b'\'') else {
        return false;
    };
    // Find the closing quote ('' is an escaped quote).
    let mut i = start + 1;
    while i < raw.len() {
        if raw[i] == b'\'' {
            if raw.get(i + 1) == Some(&b'\'') {
                i += 2;
                continue;
            }
            break;
        }
        i += 1;
    }
    let s = &raw[start + 1..i.min(raw.len())];
    if s.contains(&b'\\') || !s.is_ascii() || !name.is_ascii() {
        // Encoded characters: decode properly.
        return crate::step::decode_string(s).eq_ignore_ascii_case(name);
    }
    s.eq_ignore_ascii_case(name.as_bytes())
}

/// Names of the properties used in the model, as `Pset.Property`, for suggestions.
/// Looks at up to `limit` property sets.
pub fn property_names(m: &Model, limit: usize) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut sets = 0;
    for i in 0..m.len() as u32 {
        if !matches!(m.type_name(i), "IFCPROPERTYSET" | "IFCELEMENTQUANTITY") {
            continue;
        }
        sets += 1;
        if sets > limit {
            break;
        }
        let Ok(p) = m.params(i) else { continue };
        let set_name = m
            .attr_index(i, "Name")
            .and_then(|k| p.get(k))
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let list = m
            .attr_index(i, "HasProperties")
            .or_else(|| m.attr_index(i, "Quantities"))
            .and_then(|k| p.get(k))
            .and_then(|v| v.as_list().map(|l| l.to_vec()))
            .unwrap_or_default();
        for v in list {
            if let Some(pi) = v.as_ref_id().and_then(|id| m.idx_of(id)) {
                if let Ok(pp) = m.params(pi) {
                    if let Some(n) = pp.first().and_then(|v| v.as_str()) {
                        seen.insert(format!("{set_name}.{n}"));
                    }
                }
            }
        }
    }
    seen.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_conditions() {
        let c = Cond::parse("Pset_WallCommon.FireRating = EI 60").unwrap();
        assert_eq!(
            c.field,
            Field::Prop {
                pset: Some("Pset_WallCommon".into()),
                name: "FireRating".into()
            }
        );
        assert_eq!(c.op, Op::Equals);
        assert_eq!(c.value, "EI 60");
        assert_eq!(Cond::parse("tag exists").unwrap().op, Op::Exists);
        assert_eq!(
            Cond::parse("tag exists").unwrap().field,
            Field::Attr("Tag".into())
        );
        assert_eq!(Cond::parse("*.Length >= 6000").unwrap().op, Op::GreaterEq);
        assert_eq!(Cond::parse("Name != 'a=b'").unwrap().value, "a=b");
        assert_eq!(Cond::parse("class = IfcBeam").unwrap().field, Field::Class);
        assert!(Cond::parse("Name").is_err());
    }

    #[test]
    fn numbers_and_text() {
        let c = |s: &str| Cond::parse(s).unwrap();
        assert!(c("x > 5").test("6000."));
        assert!(c("x = 6000").test("6000."));
        assert!(c("x < 7").test("6.5 m"));
        assert!(!c("x > 5").test("abc"));
        assert!(c("x = abc").test("ABC"));
        assert!(c("x ~ hea").test("HEA200"));
        assert!(c("x ^= hea").test("HEA200"));
        assert!(c("x != hea").test("HEB"));
    }
}

#[cfg(test)]
mod order {
    #[test]
    fn numbers_by_size() {
        let mut l = [
            "Zone 10", "zone 2", "Zone 1", "A", "Zone 1b", "Zone 01c", "Zone",
        ];
        l.sort_by(|a, b| super::by_eye(a, b));
        let right = [
            "A", "Zone", "Zone 1", "Zone 1b", "Zone 01c", "zone 2", "Zone 10",
        ];
        assert_eq!(l, right);
    }
}
