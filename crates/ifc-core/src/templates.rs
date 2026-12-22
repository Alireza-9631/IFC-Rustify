//! The standard property and quantity sets of buildingSMART (`Pset_...`, `Qto_...`): names,
//! value types and choices. Sets whose values are not a single one are left out.

use crate::model::Model;
use crate::step::Value;
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::OnceLock;

pub struct Template {
    pub name: &'static str,
    /// Classes it is meant for, with a predefined type if it is only for that.
    classes: Vec<(&'static str, Option<&'static str>)>,
    /// Name and kind of each property (see [`crate::props::NewProp::parse`]).
    pub props: Vec<(&'static str, &'static str)>,
}

fn read(text: &'static str) -> Vec<Template> {
    let mut out: Vec<Template> = Vec::new();
    for line in text.lines() {
        if let Some((name, kind)) = line.strip_prefix('\t').and_then(|l| l.split_once('\t')) {
            if let Some(t) = out.last_mut() {
                t.props.push((name, kind));
            }
        } else if let Some((name, classes)) = line.split_once('\t') {
            out.push(Template {
                name,
                classes: classes
                    .split(',')
                    .map(|c| match c.split_once('/') {
                        Some((c, p)) => (c, Some(p)),
                        None => (c, None),
                    })
                    .collect(),
                props: Vec::new(),
            });
        }
    }
    out
}

/// All standard sets for the schema of the model.
pub fn all(m: &Model) -> &'static [Template] {
    static X2: OnceLock<Vec<Template>> = OnceLock::new();
    static X4: OnceLock<Vec<Template>> = OnceLock::new();
    static X43: OnceLock<Vec<Template>> = OnceLock::new();
    let name = m.schema.name.to_ascii_uppercase();
    if name.starts_with("IFC2X3") {
        X2.get_or_init(|| read(include_str!("psets/ifc2x3.txt")))
    } else if name.starts_with("IFC4X3") {
        X43.get_or_init(|| read(include_str!("psets/ifc4x3.txt")))
    } else {
        X4.get_or_init(|| read(include_str!("psets/ifc4.txt")))
    }
}

/// The kind of a standard property.
pub fn kind_of(m: &Model, pset: &str, name: &str) -> Option<&'static str> {
    let t = all(m).iter().find(|t| t.name == pset)?;
    Some(t.props.iter().find(|p| p.0 == name)?.1)
}

/// The standard sets that fit every one of these elements.
pub fn fitting(m: &Model, recs: &[u32]) -> Vec<&'static Template> {
    // Each different (class, predefined type) of an element and of its type.
    type Kind = (Option<u16>, String);
    let mut kinds: FxHashSet<(Kind, Option<Kind>)> = FxHashSet::default();
    let mut type_of_rel: FxHashMap<u32, Option<Kind>> = FxHashMap::default();
    let kind = |r: u32| -> Kind {
        let p = match m.attr(r, "PredefinedType") {
            Some(Value::Enum(p)) => p.to_string(),
            _ => String::new(),
        };
        (m.schema.entity(m.type_name(r)), p)
    };
    for &e in recs {
        let rel = m
            .referrers(e)
            .iter()
            .find(|&&r| m.type_name(r) == "IFCRELDEFINESBYTYPE");
        let ty = rel.and_then(|&r| {
            type_of_rel
                .entry(r)
                .or_insert_with(|| {
                    let t = m.attr(r, "RelatingType")?.as_ref_id()?;
                    m.idx_of(t).map(kind)
                })
                .clone()
        });
        kinds.insert((kind(e), ty));
    }
    let fits = |t: &Template, (e, p): &Kind| {
        t.classes.iter().any(|(class, pre)| {
            e.is_some_and(|e| {
                m.schema.is_a_name(e, class) || m.schema.is_a_name(e, &format!("{class}Type"))
            }) && pre.is_none_or(|x| x.eq_ignore_ascii_case(p))
        })
    };
    all(m)
        .iter()
        .filter(|t| {
            let mut kinds = kinds.iter();
            kinds.all(|(e, ty)| fits(t, e) || ty.as_ref().is_some_and(|k| fits(t, k)))
        })
        .collect()
}
