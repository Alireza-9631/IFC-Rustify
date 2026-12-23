//! Groups of elements with a name (`IfcGroup`, `IfcZone`, `IfcSystem`), and the status of elements.
//!
//! An element can be in several groups. The status is a property, so that any software shows it.

use crate::edit::{Edit, SavePlan};
use crate::model::{flags, Model};
use crate::query::{Values, NO_VALUE};
use crate::schedule::{reference, related, Writer};
use crate::step::Value;
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::Arc;

/// Property set and name of the status.
pub const STATUS: (&str, &str) = ("Construction", "Status");
/// The same as a field for searching.
pub const STATUS_FIELD: &str = "Construction.Status";
/// The usual ones, in the order in which they happen, with a colour (red, green, blue).
pub const STATUSES: &[(&str, [u8; 3])] = &[
    ("Fabricated", [235, 200, 60]),
    ("Delivered", [70, 140, 235]),
    ("Erected", [80, 185, 95]),
    ("Checked", [40, 160, 165]),
    ("Problem", [225, 70, 60]),
];

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Group {
    /// The record, if it is in the file.
    pub rec: Option<u32>,
    pub name: String,
    /// Product indices, sorted.
    pub elements: Arc<Vec<u32>>,
}

/// The groups in a file, in the order of the file.
pub fn read(m: &Model) -> Vec<Group> {
    const CLASSES: [&str; 6] = [
        "IFCGROUP",
        "IFCZONE",
        "IFCSYSTEM",
        "IFCBUILDINGSYSTEM",
        "IFCBUILTSYSTEM",
        "IFCDISTRIBUTIONSYSTEM",
    ];
    let names = m.type_names.iter();
    let group: Vec<bool> = names.map(|t| CLASSES.contains(&t.as_str())).collect();
    if !group.contains(&true) {
        return Vec::new();
    }
    let all = 0..m.len() as u32;
    let all = all.filter(|&r| group[m.recs[r as usize].ty as usize]);
    all.map(|r| {
        let rels = relations(m, r).into_iter();
        let mut list: Vec<u32> = rels
            .flat_map(|rel| related(m, rel))
            .filter_map(|e| m.product_of.get(&e).copied())
            .collect();
        list.sort_unstable();
        list.dedup();
        let name = m.attr(r, "Name").and_then(|v| v.as_str());
        Group {
            rec: Some(r),
            name: name.unwrap_or_default(),
            elements: Arc::new(list),
        }
    })
    .collect()
}

/// The records that put something into the group.
fn relations(m: &Model, group: u32) -> Vec<u32> {
    let mut rels = m.referrers(group).to_vec();
    rels.sort_unstable();
    rels.dedup();
    rels.retain(|&r| {
        m.type_name(r).starts_with("IFCRELASSIGNSTOGROUP")
            && reference(m, r, "RelatingGroup") == Some(group)
    });
    rels
}

/// The groups after some edits, if they change them.
pub fn edited(edits: &[Edit]) -> Option<Arc<Vec<Group>>> {
    edits.iter().rev().find_map(|e| match e {
        Edit::Groups(g) => Some(g.clone()),
        _ => None,
    })
}

/// The groups with `edits` applied.
pub fn current(m: &Model, edits: &[Edit]) -> Arc<Vec<Group>> {
    edited(edits).unwrap_or_else(|| Arc::new(read(m)))
}

/// A text for each group that tells them apart: the name, with a number if it is there already.
pub fn titles(groups: &[Group]) -> Vec<String> {
    let mut used: FxHashSet<String> = FxHashSet::default();
    let title = |g: &Group| {
        let name = match g.name.trim() {
            "" => "(no name)",
            n => n,
        };
        let more = (2..).map(|k| format!("{name} ({k})"));
        let mut all = std::iter::once(name.to_string()).chain(more);
        let free = all.find(|t| !used.contains(t)).unwrap_or_default();
        used.insert(free.clone());
        free
    };
    groups.iter().map(title).collect()
}

/// Can this product be in a group? (Types and the project can't.)
pub fn can_join(m: &Model, p: u32) -> bool {
    m.flags(m.products[p as usize].rec) & (flags::TYPE_OBJECT | flags::PROJECT) == 0
}

impl Group {
    pub fn new(name: &str) -> Group {
        Group {
            rec: None,
            name: name.trim().to_string(),
            elements: Default::default(),
        }
    }

    pub fn has(&self, p: u32) -> bool {
        self.elements.binary_search(&p).is_ok()
    }

    /// Puts products in or takes them out. How many that changes.
    pub fn change(&mut self, m: &Model, products: &[u32], add: bool) -> usize {
        let before = self.elements.len();
        let mut list = self.elements.to_vec();
        if add {
            list.extend(products.iter().filter(|&&p| can_join(m, p)));
            list.sort_unstable();
            list.dedup();
        } else {
            let gone: FxHashSet<u32> = products.iter().copied().collect();
            list.retain(|p| !gone.contains(p));
        }
        let n = list.len().abs_diff(before);
        self.elements = Arc::new(list);
        n
    }
}

/// The groups as the values of a field, one for each group, sorted. Elements in several groups
/// have the first one as their value; `more` tells the others (product, place in the texts).
pub fn values(m: &Model, groups: &[Group]) -> (Values, Vec<(u32, u32)>) {
    let mut titled: Vec<(String, &Group)> = titles(groups).into_iter().zip(groups).collect();
    titled.sort_by(|a, b| crate::query::by_eye(&a.0, &b.0).then_with(|| a.0.cmp(&b.0)));
    let mut of = vec![NO_VALUE; m.products.len()];
    let mut more = Vec::new();
    for (k, (_, g)) in (0..).zip(&titled) {
        for &p in g.elements.iter() {
            match &mut of[p as usize] {
                v if *v == NO_VALUE => *v = k,
                _ => more.push((p, k)),
            }
        }
    }
    more.sort_unstable();
    let texts = titled.into_iter().map(|x| x.0).collect();
    (Values { texts, of }, more)
}

/// The names of the groups each product is in.
pub(crate) fn names(m: &Model, edits: &[Edit]) -> Vec<Option<String>> {
    let (v, more) = values(m, &current(m, edits));
    let text = |k: &u32| v.texts.get(*k as usize).cloned();
    let mut out: Vec<Option<String>> = v.of.iter().map(text).collect();
    for (p, k) in more {
        if let Some(t) = &mut out[p as usize] {
            *t += ", ";
            *t += &v.texts[k as usize];
        }
    }
    out
}

/// The records of groups that are gone after the edits.
pub(crate) fn removed(m: &Model, edits: &[Edit]) -> Vec<u32> {
    let Some(new) = edited(edits) else {
        return Vec::new();
    };
    let keep: FxHashSet<u32> = new.iter().filter_map(|g| g.rec).collect();
    let old = read(m).into_iter().filter_map(|g| g.rec);
    old.filter(|r| !keep.contains(r)).collect()
}

pub(crate) fn apply(m: &Model, edits: &[Edit], plan: &mut SavePlan) -> Result<(), String> {
    let Some(new) = edited(edits) else {
        return Ok(());
    };
    let before: FxHashMap<Option<u32>, Group> = read(m).into_iter().map(|g| (g.rec, g)).collect();
    let kept = new.iter().filter(|g| g.rec.is_some()).count();
    let mut changed = kept < before.len();
    let mut w = Writer::new(m, plan);
    let rec = |p: u32| m.products[p as usize].rec;
    let none = Group::new("");
    for g in new.iter() {
        let old = g.rec.and_then(|_| before.get(&g.rec));
        if old == Some(g) {
            continue;
        }
        changed = true;
        let old = old.unwrap_or(&none);
        let id = match g.rec {
            Some(r) => {
                if old.name != g.name {
                    w.set(r, "Name", Value::string(&g.name))?;
                }
                m.id(r)
            }
            None => w.put(None, "IfcGroup", vec![("Name", Value::string(&g.name))]),
        };
        let out = old.elements.iter().filter(|&&p| !g.has(p));
        let out: FxHashSet<u64> = out.map(|&p| m.id(rec(p))).collect();
        let list = g.elements.iter().filter(|&&p| !old.has(p));
        let list = list.map(|&p| rec(p)).filter(|&r| !w.is_deleted(r));
        let mut list: Vec<Value> = list.map(|r| Value::Ref(m.id(r))).collect();
        for r in g.rec.map_or(Vec::new(), |r| relations(m, r)) {
            if w.is_deleted(r) {
                continue;
            }
            let mut p = w.params(r)?;
            let k = m.attr_index(r, "RelatedObjects");
            let Some(Value::List(l)) = k.and_then(|k| p.get_mut(k)) else {
                continue;
            };
            let n = l.len();
            l.retain(|v| v.as_ref_id().is_none_or(|id| !out.contains(&id)));
            // New ones join those that are there. (Not where a factor says how much of them.)
            let grows =
                !list.is_empty() && !l.is_empty() && m.type_name(r) == "IFCRELASSIGNSTOGROUP";
            if grows {
                l.append(&mut list);
            } else if n == l.len() {
                continue;
            }
            if l.is_empty() {
                w.delete(r);
            } else {
                w.patch(r, p);
            }
        }
        if !list.is_empty() {
            let mut attrs = vec![
                ("RelatedObjects", Value::List(list)),
                ("RelatingGroup", Value::Ref(id)),
            ];
            if m.schema.name == "IFC2X3" {
                attrs.push(("RelatedObjectsType", Value::Enum("PRODUCT".into())));
            }
            w.put(None, "IfcRelAssignsToGroup", attrs);
        }
    }
    plan.groups_changed = changed;
    Ok(())
}
