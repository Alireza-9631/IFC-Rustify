//! Changing property values and adding properties.
//!
//! Property sets, and single properties inside them, are often shared by many elements. An edit
//! must only affect the chosen ones, so a shared record is copied for them and left alone for the
//! rest; a record that only chosen elements use is changed in place. A value inherited from the
//! element's type is overridden on the element, as IFC prescribes: the type is not changed.

use crate::edit::{Edit, SavePlan};
use crate::model::{flags, Model, Prop, PropertySet};
use crate::query::bool_word;
use crate::step::{ref_ids, Value};
use rustc_hash::{FxHashMap, FxHashSet};
use std::hash::{BuildHasher, Hasher};
use std::rc::Rc;

// ----- values --------------------------------------------------------------------------------

const QUANTITY_VALUES: &[&str] = &[
    "LengthValue",
    "AreaValue",
    "VolumeValue",
    "CountValue",
    "WeightValue",
    "TimeValue",
    "NumberValue",
];

#[derive(Clone, Copy, PartialEq)]
enum Slot {
    Plain,
    Quantity,
    /// An enumerated value: a list, used here when it holds one value at most.
    Listed,
}

/// Where a property keeps its value. None if it does not have a single one (lists, tables, ...).
fn value_slot(m: &Model, p: u32) -> Option<(usize, Slot)> {
    match m.type_name(p) {
        "IFCPROPERTYSINGLEVALUE" => m.attr_index(p, "NominalValue").map(|i| (i, Slot::Plain)),
        "IFCPROPERTYENUMERATEDVALUE" => m
            .attr_index(p, "EnumerationValues")
            .map(|i| (i, Slot::Listed)),
        _ => QUANTITY_VALUES
            .iter()
            .find_map(|n| m.attr_index(p, n))
            .map(|i| (i, Slot::Quantity)),
    }
}

/// The value of a property that has a single value (`Value::Null` when it is empty).
pub fn single_value(m: &Model, p: u32) -> Option<Value> {
    let (i, slot) = value_slot(m, p)?;
    let v = m.params(p).ok()?.into_iter().nth(i)?;
    match (slot, v) {
        (Slot::Listed, Value::List(l)) if l.len() < 2 => {
            Some(l.into_iter().next().unwrap_or(Value::Null))
        }
        (Slot::Listed, Value::List(_)) => None,
        (_, v) => Some(v),
    }
}

/// The values an enumerated property may have, if the file says so.
pub fn choices(m: &Model, p: u32) -> Option<Vec<String>> {
    let e = m.attr(p, "EnumerationReference")?.as_ref_id()?;
    let v = m.attr(m.idx_of(e)?, "EnumerationValues")?;
    Some(v.as_list()?.iter().map(|x| x.display()).collect())
}

/// A property that is not in the file yet.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct NewProp {
    /// Class of the record, e.g. IFCPROPERTYSINGLEVALUE.
    class: String,
    pub value: Value,
    /// The value as typed.
    text: String,
}

impl NewProp {
    /// The value as it was typed.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// `kind`: a value type (`IfcLabel`), choices (`=NEW|EXISTING`) or a quantity (`#Length`).
    pub fn parse(kind: &str, text: &str) -> Result<NewProp, String> {
        if text.trim().is_empty() {
            return Err("enter a value".into());
        }
        let make = |class: &str, value| NewProp {
            class: class.to_string(),
            value,
            text: text.to_string(),
        };
        if let Some(list) = kind.strip_prefix('=') {
            let Some(v) = list
                .split('|')
                .find(|v| v.eq_ignore_ascii_case(text.trim()))
            else {
                return Err(format!("\"{text}\" is not one of the choices"));
            };
            let v = text_value("IFCLABEL", v);
            return Ok(make("IFCPROPERTYENUMERATEDVALUE", v));
        }
        if let Some(q) = kind.strip_prefix('#') {
            let old = match q {
                "Count" => Value::Int(0),
                _ => Value::Real(String::new()),
            };
            let class = format!("IFCQUANTITY{}", q.to_ascii_uppercase());
            return Ok(make(&class, convert_inner("", &old, text)?));
        }
        let ty = kind.to_ascii_uppercase();
        let old = match ty.as_str() {
            "IFCLABEL" => return Ok(make("IFCPROPERTYSINGLEVALUE", text_value(&ty, text))),
            "IFCTEXT" | "IFCIDENTIFIER" | "IFCDATE" | "IFCDATETIME" | "IFCTIME" | "IFCDURATION"
            | "IFCURIREFERENCE" => Value::Str(String::new().into()),
            "IFCBOOLEAN" | "IFCLOGICAL" => Value::Enum("T".into()),
            "IFCINTEGER"
            | "IFCPOSITIVEINTEGER"
            | "IFCTIMESTAMP"
            | "IFCCOUNTMEASURE"
            | "IFCINTEGERCOUNTRATEMEASURE" => Value::Int(0),
            t if t == "IFCREAL" || t.ends_with("MEASURE") => Value::Real(String::new()),
            _ => return Err(format!("{kind} is not a known value type")),
        };
        let v = convert_inner(&ty, &old, text)?;
        Ok(make(
            "IFCPROPERTYSINGLEVALUE",
            Value::Typed(ty, Box::new(v)),
        ))
    }

    pub fn is_quantity(&self) -> bool {
        self.class.starts_with("IFCQUANTITY")
    }

    /// The property after setting its value.
    fn set(&self, text: Option<&str>, like: Option<&Value>) -> Result<NewProp, String> {
        let value = match text {
            None if self.is_quantity() => return Err("a quantity cannot be empty".into()),
            None => Value::Null,
            Some(t) => convert(&self.value, like, t)?,
        };
        Ok(NewProp {
            value,
            ..self.clone()
        })
    }

    fn set_class(&self) -> &'static str {
        if self.is_quantity() {
            "IFCELEMENTQUANTITY"
        } else {
            "IFCPROPERTYSET"
        }
    }

    fn params(&self, m: &Model, name: &str) -> Vec<Value> {
        let e = m.schema.entity(&self.class);
        let n = e.map_or(4, |e| m.schema.def(e).attrs.len());
        let mut p = vec![Value::Null; n];
        p[0] = Value::string(name);
        match self.class.as_str() {
            "IFCPROPERTYSINGLEVALUE" => p[2] = self.value.clone(),
            "IFCPROPERTYENUMERATEDVALUE" => {
                if self.value != Value::Null {
                    p[2] = Value::List(vec![self.value.clone()]);
                }
            }
            _ => p[3] = self.value.clone(),
        }
        p
    }
}

/// `text` as a value of the same IFC type as `old`. An empty `old` has no type: then the type of
/// `like` is used, or plain text (IfcLabel) without one.
pub fn convert(old: &Value, like: Option<&Value>, text: &str) -> Result<Value, String> {
    match (old, like) {
        (Value::Null, Some(l)) if *l != Value::Null => convert(l, None, text),
        (Value::Null, _) => Ok(text_value("IFCLABEL", text)),
        (Value::Typed(t, inner), _) => {
            if matches!(**inner, Value::Str(_)) {
                return Ok(text_value(t, text));
            }
            Ok(Value::Typed(
                t.clone(),
                Box::new(convert_inner(t, inner, text)?),
            ))
        }
        (v, _) => convert_inner("", v, text),
    }
}

fn text_value(ty: &str, text: &str) -> Value {
    // IfcLabel holds at most 255 characters.
    let ty = if ty == "IFCLABEL" && text.chars().count() > 255 {
        "IFCTEXT"
    } else {
        ty
    };
    Value::Typed(ty.to_string(), Box::new(Value::string(text)))
}

fn convert_inner(ty: &str, old: &Value, text: &str) -> Result<Value, String> {
    let t = text.trim();
    match old {
        Value::Str(_) => Ok(Value::string(text)),
        Value::Enum(_) => match bool_word(t) {
            Some(1) => Ok(Value::Enum("T".into())),
            Some(0) => Ok(Value::Enum("F".into())),
            Some(2) if ty == "IFCLOGICAL" => Ok(Value::Enum("U".into())),
            _ => Err(format!("\"{t}\" is not true or false")),
        },
        Value::Int(_) | Value::Real(_) => {
            // A single comma is a decimal comma.
            let n = if t.matches(',').count() == 1 && !t.contains('.') {
                t.replace(',', ".")
            } else {
                t.to_string()
            };
            let integer = matches!(ty, "IFCINTEGER" | "IFCPOSITIVEINTEGER" | "IFCTIMESTAMP");
            let v = match n.parse::<i64>() {
                Ok(i) if integer || matches!(old, Value::Int(_)) => Value::Int(i),
                _ if integer => return Err(format!("\"{t}\" is not a whole number")),
                _ => match n.parse::<f64>() {
                    Ok(f) if f.is_finite() => Value::Real(real_text(f)),
                    _ => return Err(format!("\"{t}\" is not a number")),
                },
            };
            if ty.starts_with("IFCPOSITIVE") && v.as_f64().is_some_and(|f| f <= 0.0) {
                return Err(format!("\"{t}\" must be greater than 0"));
            }
            Ok(v)
        }
        _ => Err("this kind of value cannot be edited".into()),
    }
}

/// STEP reals need a decimal point, and an upper-case exponent.
pub(crate) fn real_text(f: f64) -> String {
    let s = format!("{f:?}");
    match s.split_once('e') {
        Some((a, e)) if a.contains('.') => format!("{a}E{e}"),
        Some((a, e)) => format!("{a}.E{e}"),
        None => s,
    }
}

fn same_value(a: &Value, b: &Value) -> bool {
    if a == b {
        return true;
    }
    if let (Some(x), Some(y)) = (a.as_f64(), b.as_f64()) {
        return x == y;
    }
    matches!((a.as_str(), b.as_str()), (Some(x), Some(y)) if x == y)
}

/// The value property `p` gets from an edit; None if that is what it has already.
fn new_value(
    m: &Model,
    p: u32,
    text: Option<&str>,
    like: Option<&Value>,
) -> Result<Option<Value>, String> {
    let old = single_value(m, p).ok_or("it does not hold a single value")?;
    let quantity = value_slot(m, p).is_some_and(|s| s.1 == Slot::Quantity);
    let new = match text {
        None if quantity => return Err("a quantity cannot be empty".into()),
        None => Value::Null,
        Some(t) => match choices(m, p) {
            Some(c) => {
                let v = c.iter().find(|v| v.eq_ignore_ascii_case(t.trim()));
                convert(
                    &old,
                    like,
                    v.ok_or(format!("\"{t}\" is not one of the choices"))?,
                )?
            }
            None => convert(&old, like, t)?,
        },
    };
    Ok((!same_value(&old, &new)).then_some(new))
}

// ----- looking properties up -----------------------------------------------------------------

struct Set {
    name: String,
    props: Vec<(String, u32)>,
}

/// Cached lookups: relationships can list 100,000 elements, so each is parsed once.
struct Lookup<'a> {
    m: &'a Model,
    rel_defs: FxHashMap<u32, Rc<Vec<u32>>>,
    rel_type: FxHashMap<u32, Option<u32>>,
    type_defs: FxHashMap<u32, Rc<Vec<u32>>>,
    sets: FxHashMap<u32, Rc<Set>>,
}

enum Found {
    /// The element's own properties, as (property set, property).
    Own(Vec<(u32, u32)>),
    /// Only its type has it: (type, the type's property set, property, the element's own
    /// property set of that name).
    FromType(u32, u32, u32, Option<u32>),
    Missing,
}

fn idx_list(m: &Model, v: Option<&Value>) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::new();
    for i in v
        .map(ref_ids)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|id| m.idx_of(id))
    {
        if !out.contains(&i) {
            out.push(i);
        }
    }
    out
}

fn list_attr(m: &Model, d: u32) -> Option<usize> {
    m.attr_index(d, "HasProperties")
        .or_else(|| m.attr_index(d, "Quantities"))
}

impl<'a> Lookup<'a> {
    fn new(m: &'a Model) -> Self {
        Lookup {
            m,
            rel_defs: Default::default(),
            rel_type: Default::default(),
            type_defs: Default::default(),
            sets: Default::default(),
        }
    }

    fn rel_defs(&mut self, r: u32) -> Rc<Vec<u32>> {
        let m = self.m;
        self.rel_defs
            .entry(r)
            .or_insert_with(|| {
                Rc::new(idx_list(
                    m,
                    m.attr(r, "RelatingPropertyDefinition").as_ref(),
                ))
            })
            .clone()
    }

    fn type_defs(&mut self, t: u32) -> Rc<Vec<u32>> {
        let m = self.m;
        self.type_defs
            .entry(t)
            .or_insert_with(|| Rc::new(idx_list(m, m.attr(t, "HasPropertySets").as_ref())))
            .clone()
    }

    fn set(&mut self, d: u32) -> Rc<Set> {
        let m = self.m;
        self.sets
            .entry(d)
            .or_insert_with(|| {
                let p = m.params(d).unwrap_or_default();
                let name = m
                    .attr_index(d, "Name")
                    .and_then(|i| p.get(i))
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                let props = idx_list(m, list_attr(m, d).and_then(|i| p.get(i)))
                    .into_iter()
                    .map(|q| {
                        let n = m.params(q).ok().and_then(|v| v.first()?.as_str());
                        (n.unwrap_or_default(), q)
                    })
                    .collect();
                Rc::new(Set { name, props })
            })
            .clone()
    }

    /// The element's own property sets, and its types.
    fn own_and_types(&mut self, e: u32, deleted: &[bool]) -> (Vec<u32>, Vec<u32>) {
        let m = self.m;
        let mut own: Vec<u32> = Vec::new();
        let mut types: Vec<u32> = Vec::new();
        for &r in m.referrers(e) {
            if deleted.get(r as usize) == Some(&true) {
                continue;
            }
            match m.type_name(r) {
                "IFCRELDEFINESBYPROPERTIES" => own.extend(self.rel_defs(r).iter()),
                "IFCRELDEFINESBYTYPE" => {
                    let t = *self.rel_type.entry(r).or_insert_with(|| {
                        m.attr(r, "RelatingType")
                            .and_then(|v| v.as_ref_id())
                            .and_then(|id| m.idx_of(id))
                    });
                    types.extend(t.filter(|&t| t != e));
                }
                _ => {}
            }
        }
        if m.flags(e) & flags::TYPE_OBJECT != 0 {
            own.extend(self.type_defs(e).iter());
        }
        own.sort_unstable();
        own.dedup();
        (own, types)
    }

    /// The element's own set with this name and class.
    fn own_set(&mut self, e: u32, pset: &str, class: &str, deleted: &[bool]) -> Option<u32> {
        let (own, _) = self.own_and_types(e, deleted);
        own.into_iter()
            .find(|&d| self.m.type_name(d) == class && self.set(d).name == pset)
    }

    fn find(&mut self, e: u32, pset: &str, name: &str, deleted: &[bool]) -> Found {
        let m = self.m;
        let (own, types) = self.own_and_types(e, deleted);
        let mut hits = Vec::new();
        let mut named = None;
        for d in own {
            let s = self.set(d);
            if s.name != pset {
                continue;
            }
            named = named.or(Some(d));
            hits.extend(
                s.props
                    .iter()
                    .filter(|(n, _)| n == name)
                    .map(|&(_, p)| (d, p)),
            );
        }
        if !hits.is_empty() {
            return Found::Own(hits);
        }
        for t in types {
            for &d in self.type_defs(t).iter() {
                let s = self.set(d);
                if s.name != pset {
                    continue;
                }
                if let Some(&(_, p)) = s.props.iter().find(|(n, _)| n == name) {
                    let into = named.filter(|&o| m.type_name(o) == m.type_name(d));
                    return Found::FromType(t, d, p, into);
                }
            }
        }
        Found::Missing
    }
}

impl Edit {
    /// Sets property `pset`.`name` on `targets` (None: make it empty). Elements that don't have
    /// the property are skipped. Where the property is empty, and so has no value type, the type
    /// comes from another target that has a value.
    pub fn set_prop(
        m: &Model,
        targets: Vec<u32>,
        pset: &str,
        name: &str,
        value: Option<&str>,
    ) -> Edit {
        let mut look = Lookup::new(m);
        let like = targets.iter().take(20_000).find_map(|&t| {
            let p = match look.find(t, pset, name, &[]) {
                Found::Own(v) => v.first()?.1,
                Found::FromType(_, _, p, _) => p,
                Found::Missing => return None,
            };
            single_value(m, p).filter(|v| *v != Value::Null)
        });
        Edit::SetProp {
            targets,
            pset: pset.to_string(),
            name: name.to_string(),
            value: value.map(str::to_string),
            like,
        }
    }

    /// Gives `targets` the property `pset`.`name`. Elements that have it already keep its value
    /// type and get the value.
    pub fn add_prop(targets: Vec<u32>, pset: &str, name: &str, prop: NewProp) -> Edit {
        Edit::AddProp {
            targets,
            pset: pset.trim().to_string(),
            name: name.trim().to_string(),
            prop,
        }
    }
}

/// What setting and adding a property have in common.
#[derive(Clone, Copy)]
struct Put<'e> {
    targets: &'e [u32],
    pset: &'e str,
    name: &'e str,
    text: Option<&'e str>,
    like: Option<&'e Value>,
    add: Option<&'e NewProp>,
}

fn put(e: &Edit) -> Option<Put<'_>> {
    match e {
        Edit::SetProp {
            targets,
            pset,
            name,
            value,
            like,
        } => Some(Put {
            targets,
            pset,
            name,
            text: value.as_deref(),
            like: like.as_ref(),
            add: None,
        }),
        Edit::AddProp {
            targets,
            pset,
            name,
            prop,
        } => Some(Put {
            targets,
            pset,
            name,
            text: Some(&prop.text),
            like: Some(&prop.value),
            add: Some(prop),
        }),
        _ => None,
    }
}

/// Property sets of one element as they will be after `edits`; changed values are marked.
pub fn pending_property_sets(m: &Model, rec: u32, edits: &[Edit]) -> Vec<PropertySet> {
    let type_rec = m
        .referrers(rec)
        .iter()
        .filter(|&&r| m.type_name(r) == "IFCRELDEFINESBYTYPE")
        .filter_map(|&r| m.attr(r, "RelatingType")?.as_ref_id())
        .find_map(|id| m.idx_of(id).filter(|&t| t != rec));
    let puts: Vec<Put> = edits.iter().filter_map(put).collect();
    let has = |k: usize, r: u32| puts[k].targets.contains(&r);
    after(m, rec, type_rec, m.property_sets(rec), &puts, &has)
}

/// Like [`pending_property_sets`], for an element whose sets are known.
pub(crate) fn sets_after(
    m: &Model,
    rec: u32,
    type_rec: Option<u32>,
    sets: Vec<PropertySet>,
    edits: &[Edit],
) -> Vec<PropertySet> {
    let puts: Vec<Put> = edits.iter().filter_map(put).collect();
    let has = |k: usize, r: u32| puts[k].targets.contains(&r);
    after(m, rec, type_rec, sets, &puts, &has)
}

/// `sets` after the edits. `has`: is a record a target of an edit?
fn after(
    m: &Model,
    rec: u32,
    type_rec: Option<u32>,
    mut sets: Vec<PropertySet>,
    puts: &[Put],
    has: &dyn Fn(usize, u32) -> bool,
) -> Vec<PropertySet> {
    // Values the element gets instead of its type's: (set, property).
    let mut added: Vec<(usize, u32)> = Vec::new();
    // Changes the value of a property, if the text fits it.
    let change = |p: &mut Prop, e: &Put| {
        if let Some(n) = &p.new {
            if let Ok(n) = n.set(e.text, e.like) {
                p.value = n.value.display();
                p.new = Some(n);
            }
        } else if let Ok(v) = new_value(m, p.rec, e.text, e.like) {
            let old = || single_value(m, p.rec).map(|v| v.display());
            p.edited = v.is_some();
            p.value = v.map(|v| v.display()).or_else(old).unwrap_or_default();
        }
    };
    let add = |sets: &mut Vec<PropertySet>, e: &Put, from_type: bool| {
        let Some(n) = e.add else { return };
        let class = m.schema.entity(n.set_class());
        let class = class.map_or(n.set_class(), |c| &m.schema.def(c).name);
        let p = Prop {
            rec: crate::model::NONE,
            name: e.name.to_string(),
            value: n.value.display(),
            edited: true,
            new: Some(n.clone()),
        };
        let at = sets
            .iter_mut()
            .find(|s| s.from_type == from_type && s.name == e.pset && s.class == class);
        match at {
            Some(s) => s.props.push(p),
            None => sets.push(PropertySet {
                rec: crate::model::NONE,
                name: e.pset.to_string(),
                class: class.to_string(),
                from_type,
                props: vec![p],
            }),
        }
    };
    for (k, e) in puts.iter().enumerate() {
        // Changes the property wherever the element (or its type) has it.
        let change_all = |sets: &mut Vec<PropertySet>, from_type: bool| {
            let mut any = false;
            for s in sets
                .iter_mut()
                .filter(|s| s.from_type == from_type && s.name == e.pset)
            {
                for p in s.props.iter_mut().filter(|p| p.name == e.name) {
                    any = true;
                    change(p, e);
                }
            }
            any
        };
        if type_rec.is_some_and(|t| has(k, t)) && !change_all(&mut sets, true) {
            add(&mut sets, e, true);
        }
        if !has(k, rec) || change_all(&mut sets, false) {
            continue;
        }
        // Inherited from the type: the element gets its own value.
        let found = sets
            .iter()
            .filter(|s| s.from_type && s.name == e.pset)
            .find_map(|s| {
                let mut props = s.props.iter();
                let p = props.find(|p| p.name == e.name && p.new.is_none())?;
                Some((s.clone(), p.clone()))
            });
        let Some((from, mut p)) = found else {
            add(&mut sets, e, false);
            continue;
        };
        if new_value(m, p.rec, e.text, e.like).is_err() {
            continue;
        }
        change(&mut p, e);
        p.edited = true;
        let own = sets
            .iter()
            .position(|s| !s.from_type && s.name == e.pset && s.class == from.class);
        added.push((own.unwrap_or(sets.len()), p.rec));
        match own {
            Some(i) => sets[i].props.push(p),
            None => sets.push(PropertySet {
                from_type: false,
                props: vec![p],
                ..from
            }),
        }
    }
    // An element only gets its own value if it differs from its type's.
    for (i, rec) in added {
        let inherited = sets
            .iter()
            .filter(|s| s.from_type && s.name == sets[i].name)
            .flat_map(|s| &s.props)
            .find(|p| p.rec == rec)
            .map(|p| p.value.clone());
        sets[i].props.retain_mut(|p| {
            if p.rec != rec {
                return true;
            }
            p.edited = true;
            Some(&p.value) != inherited.as_ref()
        });
    }
    sets.retain(|s| s.from_type || !s.props.is_empty());
    sets
}

/// Values of a property after the edits, for the elements that edits of it reach: (own, from the
/// type). None for `pset` or `name`: any. Names ignore case.
pub(crate) fn pending_values(
    m: &Model,
    edits: &[Edit],
    pset: Option<&str>,
    name: Option<&str>,
) -> FxHashMap<u32, (Vec<String>, Vec<String>)> {
    let fits = |want: Option<&str>, n: &str| want.is_none_or(|w| w.eq_ignore_ascii_case(n));
    let puts: Vec<Put> = edits
        .iter()
        .filter_map(put)
        .filter(|e| fits(pset, e.pset) && fits(name, e.name))
        .collect();
    let targets: Vec<FxHashSet<u32>> = puts
        .iter()
        .map(|e| e.targets.iter().copied().collect())
        .collect();
    // The edits that reach each record, so that many edits (an imported table) stay fast.
    let mut puts_of: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
    for (k, t) in targets.iter().enumerate() {
        for &r in t {
            puts_of.entry(r).or_default().push(k as u32);
        }
    }
    let mut reached: FxHashSet<u32> = targets.iter().flatten().copied().collect();
    let types: Vec<u32> = reached
        .iter()
        .copied()
        .filter(|&r| m.flags(r) & flags::TYPE_OBJECT != 0)
        .collect();
    for t in types {
        for &r in m.referrers(t) {
            if m.type_name(r) == "IFCRELDEFINESBYTYPE" {
                reached.extend(idx_list(m, m.attr(r, "RelatedObjects").as_ref()));
            }
        }
    }
    // The matching properties of each set.
    let mut cache: FxHashMap<u32, Rc<PropertySet>> = FxHashMap::default();
    let mut look = Lookup::new(m);
    let mut part = |look: &mut Lookup, d: u32, from_type: bool| -> Option<PropertySet> {
        let s = cache
            .entry(d)
            .or_insert_with(|| {
                let s = look.set(d);
                let mut props = Vec::new();
                if fits(pset, &s.name) {
                    for (n, p) in s.props.iter().filter(|(n, _)| fits(name, n)) {
                        let v = m.params(*p).map(|v| m.property_value_text(*p, &v));
                        props.push(Prop {
                            rec: *p,
                            name: n.clone(),
                            value: v.unwrap_or_default(),
                            edited: false,
                            new: None,
                        });
                    }
                }
                Rc::new(PropertySet {
                    rec: d,
                    name: s.name.clone(),
                    class: m.class_name(m.recs[d as usize].ty).to_string(),
                    from_type: false,
                    props,
                })
            })
            .clone();
        (!s.props.is_empty()).then(|| PropertySet {
            from_type,
            ..(*s).clone()
        })
    };
    let mut out = FxHashMap::default();
    for e in reached {
        let (own, types) = look.own_and_types(e, &[]);
        let mut sets = Vec::new();
        for d in own {
            sets.extend(part(&mut look, d, false));
        }
        for &t in &types {
            for &d in look.type_defs(t).iter() {
                sets.extend(part(&mut look, d, true));
            }
        }
        let mut of: Vec<u32> = Vec::new();
        for r in std::iter::once(&e).chain(types.first()) {
            of.extend(puts_of.get(r).into_iter().flatten());
        }
        of.sort_unstable();
        of.dedup();
        let some: Vec<Put> = of.iter().map(|&k| puts[k as usize]).collect();
        let has = |k: usize, r: u32| targets[of[k] as usize].contains(&r);
        let sets = after(m, e, types.first().copied(), sets, &some, &has);
        let mut vals = (Vec::new(), Vec::new());
        for s in sets {
            let l = if s.from_type {
                &mut vals.1
            } else {
                &mut vals.0
            };
            l.extend(s.props.into_iter().map(|p| p.value));
        }
        out.insert(e, vals);
    }
    out
}

/// Names of what the edits change (`Tag`, `Pset.Property`), per record.
pub(crate) fn changed_names(edits: &[Edit]) -> FxHashMap<u32, Vec<String>> {
    let mut out: FxHashMap<u32, Vec<String>> = FxHashMap::default();
    for e in edits {
        let (targets, name) = match (e, put(e)) {
            (Edit::SetAttr { targets, attr, .. }, _) => (&targets[..], attr.clone()),
            (Edit::SetColor { targets, .. }, _) => (&targets[..], "Colour".into()),
            (_, Some(p)) => (p.targets, format!("{}.{}", p.pset, p.name)),
            _ => continue,
        };
        for &t in targets {
            let l = out.entry(t).or_default();
            if !l.contains(&name) {
                l.push(name.clone());
            }
        }
    }
    out
}

// ----- planning ------------------------------------------------------------------------------

/// One change inside a property set.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Change {
    /// Property to replace, or to take as the model for an added one; from [`NEW`] on: a
    /// property that is not in the file.
    prop: u32,
    /// Which edit gives the value.
    edit: u32,
    add: bool,
}

/// A record of the file, or one added by this plan.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum At {
    Rec(u32),
    Added(usize),
}

/// References to new property records, until their final ids are known.
const SLOT: u64 = 1 << 63;
/// Numbers of new properties in a [`Change`].
const NEW: u32 = 1 << 31;

struct Build<'a, 'p> {
    m: &'a Model,
    plan: &'p mut SavePlan,
    next_id: u64,
    guids: Guids,
    /// Changed properties: (original, edit) → slot.
    slots: FxHashMap<(u32, u32), usize>,
    pool: Vec<(u32, u32)>,
    /// References to a property lost or gained by the changes.
    lost: FxHashMap<u32, usize>,
    gained: FxHashMap<u32, usize>,
    /// Property sets that hold slot references.
    touched: Vec<At>,
    /// Extra relationships from splitting one that had several property sets.
    split: FxHashMap<(u32, u32), usize>,
}

impl Build<'_, '_> {
    fn params(&mut self, at: At) -> Result<&mut Vec<Value>, String> {
        match at {
            At::Added(i) => Ok(&mut self.plan.added[i].params),
            At::Rec(r) => {
                use std::collections::hash_map::Entry;
                match self.plan.patched.entry(r) {
                    Entry::Occupied(e) => Ok(e.into_mut()),
                    Entry::Vacant(e) => Ok(e.insert(self.m.params(r)?)),
                }
            }
        }
    }

    /// Current parameters, without marking the record as changed.
    fn peek(&self, at: At) -> Result<Vec<Value>, String> {
        match at {
            At::Added(i) => Ok(self.plan.added[i].params.clone()),
            At::Rec(r) => match self.plan.patched.get(&r) {
                Some(p) => Ok(p.clone()),
                None => self.m.params(r),
            },
        }
    }

    fn add(&mut self, class: &str, params: Vec<Value>) -> usize {
        self.plan.added.push(crate::edit::Added {
            id: self.next_id,
            class: class.to_string(),
            params,
        });
        self.next_id += 1;
        self.plan.added.len() - 1
    }

    fn slot(&mut self, c: Change) -> Value {
        let n = self.pool.len();
        let k = *self.slots.entry((c.prop, c.edit)).or_insert(n);
        if k == n {
            self.pool.push((c.prop, c.edit));
        }
        Value::Ref(SLOT + k as u64)
    }

    /// Applies changes to the list of properties of a set.
    fn change_list(&mut self, list: &[Value], changes: &[Change], in_place: bool) -> Vec<Value> {
        let m = self.m;
        let mut out = Vec::with_capacity(list.len());
        for v in list {
            let p = v.as_ref_id().and_then(|id| m.idx_of(id));
            match changes.iter().find(|c| !c.add && Some(c.prop) == p) {
                Some(&c) => {
                    out.push(self.slot(c));
                    if in_place {
                        *self.lost.entry(c.prop).or_default() += 1;
                    }
                }
                None => {
                    out.push(v.clone());
                    if let (false, Some(p)) = (in_place, p) {
                        *self.gained.entry(p).or_default() += 1;
                    }
                }
            }
        }
        for &c in changes.iter().filter(|c| c.add) {
            out.push(self.slot(c));
        }
        out
    }

    /// The relationship `r` for property set `d` only. IFC4 allows several property sets in one
    /// relationship: then it is split into one per set first.
    fn rel_for(&mut self, r: u32, d: u32) -> Result<At, String> {
        let m = self.m;
        if let Some(&i) = self.split.get(&(r, d)) {
            return Ok(At::Added(i));
        }
        let ai = m
            .attr_index(r, "RelatingPropertyDefinition")
            .ok_or("bad relationship")?;
        let p = self.peek(At::Rec(r))?;
        let defs = idx_list(m, p.get(ai));
        if defs.len() < 2 {
            return Ok(At::Rec(r));
        }
        for (k, &x) in defs.iter().enumerate() {
            let def = Value::Ref(m.id(x));
            if k == 0 {
                self.params(At::Rec(r))?[ai] = def;
            } else {
                let mut q = p.clone();
                q[0] = self.guids.next();
                q[ai] = def;
                let i = self.add(m.type_name(r), q);
                self.split.insert((r, x), i);
            }
        }
        self.rel_for(r, d)
    }

    /// Changes property set `d` for groups of elements, each with its own changes.
    fn change_set(&mut self, d: u32, groups: Vec<(Vec<Change>, Vec<u32>)>) -> Result<(), String> {
        let m = self.m;
        let mut group_of: FxHashMap<u64, usize> = FxHashMap::default();
        for (g, (_, els)) in groups.iter().enumerate() {
            for &e in els {
                group_of.insert(m.id(e), g);
            }
        }
        // Who uses the set: relationships and types. `shared`: someone who is not changed.
        let mut shared = false;
        let mut rels: Vec<(At, usize, usize)> = Vec::new();
        let mut types = Vec::new();
        let mut seen = FxHashSet::default();
        for &r in m.referrers(d) {
            if self.plan.deleted[r as usize] || !seen.insert(r) {
                continue;
            }
            if m.type_name(r) == "IFCRELDEFINESBYPROPERTIES" {
                let at = self.rel_for(r, d)?;
                let (Some(def), Some(objs)) = (
                    m.attr_index(r, "RelatingPropertyDefinition"),
                    m.attr_index(r, "RelatedObjects"),
                ) else {
                    continue;
                };
                let p = self.peek(at)?;
                shared |= p
                    .get(objs)
                    .is_some_and(|v| ref_ids(v).iter().any(|id| !group_of.contains_key(id)));
                rels.push((at, def, objs));
            } else if m.flags(r) & flags::TYPE_OBJECT != 0 {
                match group_of.get(&m.id(r)) {
                    Some(&g) => types.push((r, g)),
                    None => shared = true,
                }
            } else {
                shared = true;
            }
        }
        // The largest group keeps the original set if nobody else needs it.
        let stay = if shared {
            None
        } else {
            (0..groups.len()).max_by_key(|&g| (groups[g].1.len(), std::cmp::Reverse(g)))
        };
        let li = list_attr(m, d).ok_or("property set without a list")?;
        let base = self.peek(At::Rec(d))?;
        let list = base
            .get(li)
            .and_then(|v| v.as_list().map(|l| l.to_vec()))
            .unwrap_or_default();
        let mut set_id = Vec::with_capacity(groups.len());
        for (g, (changes, _)) in groups.iter().enumerate() {
            let new = Value::List(self.change_list(&list, changes, stay == Some(g)));
            if stay == Some(g) {
                self.params(At::Rec(d))?[li] = new;
                self.touched.push(At::Rec(d));
                set_id.push(m.id(d));
            } else {
                let mut p = base.clone();
                p[0] = self.guids.next();
                p[li] = new;
                let i = self.add(m.type_name(d), p);
                self.touched.push(At::Added(i));
                set_id.push(self.plan.added[i].id);
            }
        }
        for (at, def, objs) in rels {
            let p = self.peek(at)?;
            let mut keep = Vec::new();
            let mut moved: Vec<Vec<Value>> = vec![Vec::new(); groups.len()];
            for v in p[objs].as_list().unwrap_or_default() {
                match v.as_ref_id().and_then(|id| group_of.get(&id)) {
                    Some(&g) if stay != Some(g) => moved[g].push(v.clone()),
                    _ => keep.push(v.clone()),
                }
            }
            let mut moved: Vec<(usize, Vec<Value>)> = moved
                .into_iter()
                .enumerate()
                .filter(|(_, l)| !l.is_empty())
                .collect();
            if moved.is_empty() {
                continue;
            }
            // A relationship is never left empty: it follows its largest group instead.
            if keep.is_empty() {
                let k = (0..moved.len()).max_by_key(|&k| moved[k].1.len()).unwrap();
                let (g, l) = moved.swap_remove(k);
                let q = self.params(at)?;
                q[def] = Value::Ref(set_id[g]);
                q[objs] = Value::List(l);
            } else {
                self.params(at)?[objs] = Value::List(keep);
            }
            for (g, l) in moved {
                let mut q = p.clone();
                q[0] = self.guids.next();
                q[def] = Value::Ref(set_id[g]);
                q[objs] = Value::List(l);
                self.add("IFCRELDEFINESBYPROPERTIES", q);
            }
        }
        for (t, g) in types {
            if stay == Some(g) {
                continue;
            }
            let Some(ai) = m.attr_index(t, "HasPropertySets") else {
                continue;
            };
            if let Some(Value::List(l)) = self.params(At::Rec(t))?.get_mut(ai) {
                for v in l.iter_mut().filter(|v| v.as_ref_id() == Some(m.id(d))) {
                    *v = Value::Ref(set_id[g]);
                }
            }
        }
        Ok(())
    }

    /// Gives elements a new property set, or quantity set.
    fn new_set(
        &mut self,
        pset: &str,
        class: &str,
        changes: &[Change],
        els: &[u32],
    ) -> Result<(), String> {
        let m = self.m;
        // (IFC2X3 requires an owner history: that of the first element will do.)
        let history = m.params(els[0])?.into_iter().nth(1).unwrap_or(Value::Null);
        let list = Value::List(self.change_list(&[], changes, false));
        let mut p = vec![
            self.guids.next(),
            history.clone(),
            Value::string(pset),
            Value::Null,
        ];
        if class == "IFCELEMENTQUANTITY" {
            p.push(Value::Null);
        }
        p.push(list);
        let i = self.add(class, p);
        self.touched.push(At::Added(i));
        let set = Value::Ref(self.plan.added[i].id);
        let (types, objects): (Vec<u32>, Vec<u32>) = els
            .iter()
            .partition(|&&e| m.flags(e) & flags::TYPE_OBJECT != 0);
        for t in types {
            let ai = m.attr_index(t, "HasPropertySets").ok_or("bad type")?;
            let v = self.params(At::Rec(t))?.get_mut(ai).ok_or("bad type")?;
            match v {
                Value::List(l) => l.push(set.clone()),
                _ => *v = Value::List(vec![set.clone()]),
            }
        }
        if !objects.is_empty() {
            let rel = vec![
                self.guids.next(),
                history,
                Value::Null,
                Value::Null,
                Value::List(objects.iter().map(|&e| Value::Ref(m.id(e))).collect()),
                set,
            ];
            self.add("IFCRELDEFINESBYPROPERTIES", rel);
        }
        Ok(())
    }

    /// Gives elements their own property set for values they had from their type.
    fn override_type(&mut self, d: u32, changes: &[Change], els: &[u32]) -> Result<(), String> {
        let m = self.m;
        let li = list_attr(m, d).ok_or("property set without a list")?;
        let mut p = m.params(d)?;
        let history = p[1].clone();
        p[0] = self.guids.next();
        p[li] = Value::List(self.change_list(&[], changes, false));
        let i = self.add(m.type_name(d), p);
        self.touched.push(At::Added(i));
        let rel = vec![
            self.guids.next(),
            history,
            Value::Null,
            Value::Null,
            Value::List(els.iter().map(|&e| Value::Ref(m.id(e))).collect()),
            Value::Ref(self.plan.added[i].id),
        ];
        self.add("IFCRELDEFINESBYPROPERTIES", rel);
        Ok(())
    }
}

/// Adds the property edits to a plan whose deletions are done.
pub(crate) fn apply(m: &Model, edits: &[Edit], plan: &mut SavePlan) -> Result<(), String> {
    struct Job<'e> {
        key: u32,
        text: Option<&'e str>,
        like: Option<&'e Value>,
        add: Option<&'e NewProp>,
        changed: usize,
        missing: usize,
        invalid: usize,
        why: String,
    }
    let mut jobs: Vec<Job> = Vec::new();
    let mut keys: Vec<(&str, &str)> = Vec::new();
    let mut key_of: FxHashMap<(&str, &str), u32> = FxHashMap::default();
    // Edits per element, oldest first.
    let mut order: Vec<u32> = Vec::new();
    let mut todo: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
    // Equal edits share their new records.
    type Same<'e> = (u32, Option<&'e str>, Option<String>, bool);
    let mut same: FxHashMap<Same, u32> = FxHashMap::default();
    for e in edits.iter().filter_map(put) {
        let key = *key_of.entry((e.pset, e.name)).or_insert_with(|| {
            keys.push((e.pset, e.name));
            keys.len() as u32 - 1
        });
        let kind = match e.add {
            Some(n) => Some(format!("{n:?}")),
            None => e.like.map(|l| format!("{l:?}")),
        };
        let j = *same
            .entry((key, e.text, kind, e.add.is_some()))
            .or_insert_with(|| {
                jobs.push(Job {
                    key,
                    text: e.text,
                    like: e.like,
                    add: e.add,
                    changed: 0,
                    missing: 0,
                    invalid: 0,
                    why: String::new(),
                });
                jobs.len() as u32 - 1
            });
        for &t in e.targets {
            if plan.deleted[t as usize] {
                continue;
            }
            let l = todo.entry(t).or_insert_with(|| {
                order.push(t);
                Vec::new()
            });
            // (The first time a property is added decides its value type.)
            if e.add.is_none() {
                l.retain(|&x| x != j);
            }
            l.push(j);
        }
    }
    if jobs.is_empty() {
        return Ok(());
    }

    // 1. What changes in which property set, for which elements.
    let mut look = Lookup::new(m);
    let mut values: FxHashMap<(u32, u32), Result<Option<Value>, String>> = FxHashMap::default();
    let mut by_set: FxHashMap<u32, FxHashMap<Vec<Change>, Vec<u32>>> = FxHashMap::default();
    let mut overrides: FxHashMap<(u32, Vec<Change>), Vec<u32>> = FxHashMap::default();
    // New properties, and what a list of edits makes of a property that an element does not have:
    // (new property, the edit that counts).
    let mut news: Vec<(u32, NewProp)> = Vec::new();
    let mut made: FxHashMap<Vec<u32>, Option<(u32, u32)>> = FxHashMap::default();
    let mut fresh: FxHashMap<(&str, &str, Vec<Change>), Vec<u32>> = FxHashMap::default();
    for &e in &order {
        let list = &todo[&e];
        let mut done: Vec<u32> = Vec::new();
        let mut local: Vec<(u32, Change)> = Vec::new();
        let mut own_new: Vec<(u32, Change)> = Vec::new();
        let mut added: Vec<(u32, u32)> = Vec::new();
        for &j in list.iter().rev() {
            let key = jobs[j as usize].key;
            if done.contains(&key) {
                continue;
            }
            done.push(key);
            // The newest edit whose value fits the property, and that value (None: unchanged).
            let mut pick = |list: &[u32], p: u32, jobs: &mut Vec<Job>| {
                for &j in list.iter().rev() {
                    let job = &mut jobs[j as usize];
                    if job.key != key {
                        continue;
                    }
                    let v = values
                        .entry((p, j))
                        .or_insert_with(|| new_value(m, p, job.text, job.like));
                    match v {
                        Ok(v) => return Some((j, v.clone())),
                        Err(why) => {
                            job.invalid += 1;
                            job.why.clone_from(why);
                        }
                    }
                }
                None
            };
            let (pset, name) = keys[key as usize];
            match look.find(e, pset, name, &plan.deleted) {
                Found::Missing => {
                    let of_key = |j: &&u32| jobs[**j as usize].key == key;
                    let l: Vec<u32> = list.iter().filter(of_key).copied().collect();
                    let new = *made.entry(l).or_insert_with_key(|l| {
                        let mut cur: Option<(NewProp, u32)> = None;
                        for &j in l {
                            let job = &mut jobs[j as usize];
                            cur = match (cur, job.add) {
                                (None, None) => None,
                                (None, Some(n)) => Some((n.clone(), j)),
                                (Some((c, was)), _) => match c.set(job.text, job.like) {
                                    Ok(n) => Some((n, j)),
                                    Err(why) => {
                                        job.invalid += 1;
                                        job.why = why;
                                        Some((c, was))
                                    }
                                },
                            };
                        }
                        let (n, j) = cur?;
                        // Properties with the same name and value are written once.
                        let same = |x: &(u32, NewProp)| {
                            x.0 == key && x.1.class == n.class && x.1.value == n.value
                        };
                        let k = news.iter().position(same).unwrap_or_else(|| {
                            news.push((key, n));
                            news.len() - 1
                        });
                        Some((k as u32, j))
                    });
                    match new {
                        Some((k, edit)) => {
                            jobs[edit as usize].changed += 1;
                            added.push((k, key));
                        }
                        None => jobs[j as usize].missing += 1,
                    }
                }
                Found::Own(v) => {
                    let mut hit = None;
                    for (d, p) in v {
                        if let Some((edit, Some(_))) = pick(list, p, &mut jobs) {
                            hit = Some(edit);
                            let add = false;
                            local.push((d, Change { prop: p, edit, add }));
                        }
                    }
                    if let Some(h) = hit {
                        jobs[h as usize].changed += 1;
                    }
                }
                Found::FromType(t, d, p, into) => {
                    let Some((edit, mine)) = pick(list, p, &mut jobs) else {
                        continue;
                    };
                    if mine.is_some() {
                        jobs[edit as usize].changed += 1;
                    }
                    // An own value is only needed if it differs from what the type will have.
                    let (types, invalid) = (todo.get(&t), jobs[edit as usize].invalid);
                    let its = types.and_then(|l| pick(l, p, &mut jobs)?.1);
                    jobs[edit as usize].invalid = invalid;
                    let same = match (&mine, &its) {
                        (None, None) => true,
                        (Some(a), Some(b)) => same_value(a, b),
                        _ => false,
                    };
                    if same {
                        continue;
                    }
                    let c = Change {
                        prop: p,
                        edit,
                        add: true,
                    };
                    match into {
                        Some(o) => local.push((o, c)),
                        None => own_new.push((d, c)),
                    }
                }
            }
        }
        // New properties go into the element's own set of that name, else into a new one.
        let mut sets: Vec<(&str, &str, Vec<Change>)> = Vec::new();
        for (k, key) in added {
            let pset = keys[key as usize].0;
            let class = news[k as usize].1.set_class();
            let c = Change {
                prop: NEW + k,
                edit: 0,
                add: true,
            };
            if let Some(d) = look.own_set(e, pset, class, &plan.deleted) {
                local.push((d, c));
                continue;
            }
            let same =
                |d: u32, look: &mut Lookup| m.type_name(d) == class && look.set(d).name == pset;
            if let Some(d) = own_new.iter().map(|x| x.0).find(|&d| same(d, &mut look)) {
                own_new.push((d, c));
            } else if let Some(s) = sets.iter_mut().find(|s| s.0 == pset && s.1 == class) {
                s.2.push(c);
            } else {
                sets.push((pset, class, vec![c]));
            }
        }
        for (pset, class, mut changes) in sets {
            changes.sort_unstable();
            fresh.entry((pset, class, changes)).or_default().push(e);
        }
        for (v, new) in [(&mut local, false), (&mut own_new, true)] {
            v.sort_unstable();
            for part in v.chunk_by(|a, b| a.0 == b.0) {
                let d = part[0].0;
                let changes: Vec<Change> = part.iter().map(|x| x.1).collect();
                if new {
                    overrides.entry((d, changes)).or_default().push(e);
                } else {
                    by_set
                        .entry(d)
                        .or_default()
                        .entry(changes)
                        .or_default()
                        .push(e);
                }
            }
        }
    }

    // 2. Change or copy the property sets.
    let mut b = Build {
        m,
        plan,
        next_id: m.ids.iter().copied().max().unwrap_or(0) + 1,
        guids: Guids::new(),
        slots: Default::default(),
        pool: Vec::new(),
        lost: Default::default(),
        gained: Default::default(),
        touched: Vec::new(),
        split: Default::default(),
    };
    let mut sets: Vec<_> = by_set.into_iter().collect();
    sets.sort_unstable_by_key(|x| x.0);
    for (d, groups) in sets {
        let mut groups: Vec<_> = groups.into_iter().collect();
        groups.sort_unstable();
        b.change_set(d, groups)?;
    }
    let mut overrides: Vec<_> = overrides.into_iter().collect();
    overrides.sort_unstable();
    for ((d, changes), els) in overrides {
        b.override_type(d, &changes, &els)?;
    }

    let mut fresh: Vec<_> = fresh.into_iter().collect();
    fresh.sort_unstable();
    for ((pset, class, changes), els) in fresh {
        b.new_set(pset, class, &changes, &els)?;
    }

    // 3. The properties: a property nobody uses any more is changed in place, others are copied.
    let mut ids = Vec::with_capacity(b.pool.len());
    let mut reused = FxHashSet::default();
    for (p, j) in std::mem::take(&mut b.pool) {
        if p >= NEW {
            let (key, n) = &news[(p - NEW) as usize];
            let i = b.add(&n.class, n.params(m, keys[*key as usize].1));
            ids.push(b.plan.added[i].id);
            continue;
        }
        let mut params = m.params(p)?;
        if let (Some((i, slot)), Some(Ok(Some(v)))) = (value_slot(m, p), values.remove(&(p, j))) {
            params[i] = match (slot, v) {
                (Slot::Listed, Value::Null) => Value::Null,
                (Slot::Listed, v) => Value::List(vec![v]),
                (_, v) => v,
            };
        }
        let used = m
            .referrers(p)
            .iter()
            .filter(|&&r| !b.plan.deleted[r as usize])
            .count()
            + b.gained.get(&p).copied().unwrap_or(0);
        if used <= b.lost.get(&p).copied().unwrap_or(0) && reused.insert(p) {
            b.plan.patched.insert(p, params);
            ids.push(m.id(p));
        } else {
            let i = b.add(m.type_name(p), params);
            ids.push(b.plan.added[i].id);
        }
    }
    for at in std::mem::take(&mut b.touched) {
        for v in b.params(at)?.iter_mut() {
            if let Value::List(l) = v {
                for x in l {
                    if let Value::Ref(id) = x {
                        if *id >= SLOT {
                            *id = ids[(*id - SLOT) as usize];
                        }
                    }
                }
            }
        }
        // A set whose properties all changed in place reads as before: keep its bytes.
        if let At::Rec(d) = at {
            if b.plan.patched.get(&d) == Some(&m.params(d)?) {
                b.plan.patched.remove(&d);
            }
        }
    }

    for j in &jobs {
        let (pset, name) = keys[j.key as usize];
        plan.props_changed += j.changed;
        if j.missing > 0 {
            plan.warnings.push(format!(
                "{} element(s) skipped: they have no property {pset}.{name}.",
                j.missing
            ));
        }
        if j.invalid > 0 {
            plan.warnings.push(format!(
                "{pset}.{name} not changed on {} element(s): {}.",
                j.invalid, j.why
            ));
        }
    }
    Ok(())
}

// ----- GlobalIds -----------------------------------------------------------------------------

/// Random GlobalIds (a version 4 UUID in IFC's 22-character form).
pub(crate) struct Guids {
    seed: std::collections::hash_map::RandomState,
    /// Not random: always the same ones for this.
    fixed: Option<(u64, u64)>,
    n: u64,
}

impl Guids {
    pub(crate) fn new() -> Self {
        Guids {
            seed: Default::default(),
            fixed: None,
            n: 0,
        }
    }

    /// The same ones each time for the same text and number.
    pub(crate) fn of(text: &[u8], seed: u64) -> Self {
        let text = text.iter().fold(0xcbf29ce484222325, |h: u64, &b| {
            (h ^ b as u64).wrapping_mul(0x100000001b3)
        });
        Guids {
            fixed: Some((text, seed)),
            ..Guids::new()
        }
    }

    pub(crate) fn next(&mut self) -> Value {
        const DIGITS: &[u8; 64] =
            b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz_$";
        let half = |k: u64| {
            if let Some((a, b)) = self.fixed {
                return [a, b, self.n].into_iter().fold(k, |h, x| mix(h ^ mix(x))) as u128;
            }
            let mut h = self.seed.build_hasher();
            h.write_u64(self.n);
            h.write_u64(k);
            h.finish() as u128
        };
        let mut x = half(0) << 64 | half(1);
        self.n += 1;
        x = x & !(0xF << 76) | 4 << 76;
        x = x & !(3 << 62) | 2 << 62;
        let s = (0..22).rev().map(|i| DIGITS[(x >> (6 * i)) as usize & 63]);
        Value::Str(s.collect())
    }
}

/// Spreads the bits of a number (splitmix64).
fn mix(x: u64) -> u64 {
    let x = x.wrapping_add(0x9e3779b97f4a7c15);
    let x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    let x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
    x ^ (x >> 31)
}
