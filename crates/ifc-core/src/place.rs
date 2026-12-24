//! Moving, turning and copying elements.
//!
//! Elements move by a new `IfcLocalPlacement`, or a new location in the one they have if nothing
//! else depends on it. A copy is a new element with a shape made of the same items, and belongs
//! to what the original belongs to: storey, assembly, type, property sets, material, groups.

use crate::edit::{Edit, SavePlan};
use crate::model::{flags, Model};
use crate::props::real_text;
use crate::schedule::Writer;
use crate::step::Value;
use glam::{DAffine3, DMat3, DVec3};
use rustc_hash::{FxHashMap, FxHashSet};

/// Where elements are after some edits: how each point goes from its place in the file to the new
/// one, in the unit of the file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Placed {
    /// By record.
    pub moved: FxHashMap<u32, DAffine3>,
    /// Elements that were copied together.
    pub copies: Vec<Vec<(u32, DAffine3)>>,
}

/// Turning around a line through `at`.
pub fn turning(at: [f64; 3], axis: [f64; 3], degrees: f64) -> DAffine3 {
    let axis = DVec3::from(axis).normalize_or(DVec3::Z);
    let at = DVec3::from(at);
    // (A quarter turn has no noise like 6e-17.)
    let turn = DMat3::from_axis_angle(axis, degrees.rem_euclid(360.0).to_radians());
    let turn = turn
        .to_cols_array()
        .map(|x| (x * 1e15).round() / 1e15 + 0.0);
    let turn = DMat3::from_cols_array(&turn);
    DAffine3::from_mat3_translation(turn, at - turn * at)
}

/// Back where it was, but for the noise of calculating.
fn still(t: &DAffine3) -> bool {
    t.matrix3.abs_diff_eq(DMat3::IDENTITY, 1e-12) && t.translation.abs().max_element() < 1e-6
}

impl Placed {
    pub fn is_empty(&self) -> bool {
        self.moved.is_empty() && self.copies.is_empty()
    }
}

pub fn placed(edits: &[Edit]) -> Placed {
    let mut p = Placed::default();
    for e in edits {
        match e {
            Edit::Move { targets, by } => {
                let by = DAffine3::from_translation(DVec3::from(*by));
                for &t in targets {
                    let now = p.moved.entry(t).or_default();
                    *now = by * *now;
                }
            }
            Edit::Turn {
                targets,
                at,
                axis,
                degrees,
            } => {
                let turn = turning(*at, *axis, *degrees);
                for &t in targets {
                    let now = p.moved.entry(t).or_default();
                    *now = turn * *now;
                }
            }
            Edit::Copy { targets, by } => {
                // From where they are now.
                let at = |t: &u32| p.moved.get(t).copied().unwrap_or_default();
                let by = DAffine3::from_translation(DVec3::from(*by));
                p.copies
                    .push(targets.iter().map(|t| (*t, by * at(t))).collect());
            }
            _ => {}
        }
    }
    p.moved.retain(|_, by| !still(by));
    p
}

/// The relationships between two elements that go along: class, attribute of the element, and
/// attribute of what belongs to it.
const FAMILY: [(&str, &str, &str); 6] = [
    ("IFCRELAGGREGATES", "RelatingObject", "RelatedObjects"),
    ("IFCRELNESTS", "RelatingObject", "RelatedObjects"),
    (
        "IFCRELVOIDSELEMENT",
        "RelatingBuildingElement",
        "RelatedOpeningElement",
    ),
    (
        "IFCRELPROJECTSELEMENT",
        "RelatingElement",
        "RelatedFeatureElement",
    ),
    (
        "IFCRELFILLSELEMENT",
        "RelatingOpeningElement",
        "RelatedBuildingElement",
    ),
    (
        "IFCRELCONNECTSPORTTOELEMENT",
        "RelatedElement",
        "RelatingPort",
    ),
];

/// Lists of elements that something applies to: a copy is added next to the original.
const LISTS: [(&str, &str); 6] = [
    ("IFCRELCONTAINEDINSPATIALSTRUCTURE", "RelatedElements"),
    ("IFCRELREFERENCEDINSPATIALSTRUCTURE", "RelatedElements"),
    ("IFCRELDEFINESBYPROPERTIES", "RelatedObjects"),
    ("IFCRELDEFINESBYTYPE", "RelatedObjects"),
    ("IFCRELASSIGNSTOGROUP", "RelatedObjects"),
    ("IFCRELASSOCIATES", "RelatedObjects"),
];

fn refs(v: Option<&Value>) -> Vec<u64> {
    match v {
        Some(Value::Ref(id)) => vec![*id],
        Some(Value::List(l)) => l.iter().filter_map(|x| x.as_ref_id()).collect(),
        _ => Vec::new(),
    }
}

/// These elements (records) with everything that goes along: parts, openings, and the doors and
/// windows in them. Without storeys, buildings and others that have no place to change.
pub fn family(m: &Model, chosen: &[u32]) -> Vec<u32> {
    let mut all: FxHashSet<u32> = FxHashSet::default();
    let mut next: Vec<u32> = chosen.to_vec();
    while let Some(x) = next.pop() {
        if !movable(m, x) || !all.insert(x) {
            continue;
        }
        for &r in m.referrers(x) {
            let class = m.type_name(r);
            let Some(&(_, from, to)) = FAMILY.iter().find(|f| f.0 == class) else {
                continue;
            };
            if m.attr(r, from).and_then(|v| v.as_ref_id()) == Some(m.id(x)) {
                let to = refs(m.attr(r, to).as_ref());
                next.extend(to.into_iter().filter_map(|id| m.idx_of(id)));
            }
        }
    }
    let mut all: Vec<u32> = all.into_iter().collect();
    all.sort_unstable();
    all
}

/// The same for a copy: an opening or port makes no sense without what it belongs to.
pub fn family_to_copy(m: &Model, chosen: &[u32]) -> Vec<u32> {
    let all = family(m, chosen);
    let there: FxHashSet<u32> = all.iter().copied().collect();
    let alone = |x: u32| {
        m.referrers(x).iter().any(|&r| {
            let class = m.type_name(r);
            let part = FAMILY.iter().filter(|f| {
                matches!(
                    f.0,
                    "IFCRELVOIDSELEMENT" | "IFCRELPROJECTSELEMENT" | "IFCRELCONNECTSPORTTOELEMENT"
                )
            });
            let id = |attr| m.attr(r, attr).and_then(|v| v.as_ref_id());
            part.filter(|f| f.0 == class).any(|&(_, from, to)| {
                let host = id(from).and_then(|h| m.idx_of(h));
                id(to) == Some(m.id(x)) && host.is_none_or(|h| !there.contains(&h))
            })
        })
    };
    all.iter().copied().filter(|&x| !alone(x)).collect()
}

fn movable(m: &Model, r: u32) -> bool {
    let kind = flags::PRODUCT | flags::SPATIAL | flags::TYPE_OBJECT | flags::PROJECT;
    if m.flags(r) & kind != flags::PRODUCT {
        return false;
    }
    match m.attr(r, "ObjectPlacement") {
        Some(Value::Ref(id)) => m
            .idx_of(id)
            .is_some_and(|p| m.type_name(p) == "IFCLOCALPLACEMENT"),
        Some(_) => true,
        None => false,
    }
}

/// How the elements placed by something move.
#[derive(Clone, Copy, PartialEq, Debug)]
enum All {
    /// There are none.
    None,
    By(DAffine3),
    /// Not all in the same way.
    Mixed,
}

struct Places<'a, 'p> {
    w: Writer<'a, 'p>,
    m: &'a Model,
    moved: &'a FxHashMap<u32, DAffine3>,
    all: FxHashMap<u32, All>,
    /// Placements that change, and how what they place goes.
    changed: FxHashMap<u32, DAffine3>,
    /// Where new records of other changes are in the plan.
    known: FxHashMap<u64, usize>,
}

pub(crate) fn apply(m: &Model, edits: &[Edit], plan: &mut SavePlan) -> Result<(), String> {
    let mut p = placed(edits);
    if p.is_empty() {
        return Ok(());
    }
    let there = |r: u32, plan: &SavePlan| !plan.deleted[r as usize] && movable(m, r);
    p.moved.retain(|&r, _| there(r, plan));
    for c in &mut p.copies {
        c.retain(|x| there(x.0, plan));
    }
    p.copies.retain(|c| !c.is_empty());
    plan.moved = p.moved.len();
    plan.copied = p.copies.iter().map(Vec::len).sum();
    let mut x = Places {
        w: Writer::new(m, plan),
        m,
        moved: &p.moved,
        all: FxHashMap::default(),
        changed: FxHashMap::default(),
        known: FxHashMap::default(),
    };
    x.shift()?;
    x.copy(&p.copies)
}

impl Places<'_, '_> {
    fn reference(&self, r: u32, attr: &str) -> Option<u32> {
        let id = self.m.attr(r, attr)?.as_ref_id()?;
        self.m.idx_of(id)
    }

    /// How everything placed by `p` moves.
    fn all(&mut self, p: u32, depth: u32) -> All {
        if let Some(&a) = self.all.get(&p) {
            return a;
        }
        let m = self.m;
        let mut all = All::None;
        for &r in m.referrers(p) {
            if self.w.is_deleted(r) {
                continue;
            }
            let one = if m.type_name(r) == "IFCLOCALPLACEMENT" && depth < 32 {
                self.all(r, depth + 1)
            } else if self.reference(r, "ObjectPlacement") == Some(p) {
                self.moved.get(&r).map_or(All::Mixed, |&by| All::By(by))
            } else {
                All::Mixed
            };
            all = match (all, one) {
                (All::None, x) | (x, All::None) => x,
                (a, b) if a == b => a,
                _ => All::Mixed,
            };
            if all == All::Mixed {
                break;
            }
        }
        self.all.insert(p, all);
        all
    }

    /// A way in the world, in the coordinates that a placement is given in.
    fn inside(&self, placement: Option<u32>, by: DAffine3) -> DAffine3 {
        let parent = placement.and_then(|p| self.reference(p, "PlacementRelTo"));
        let cx = crate::geometry::Ctx::new_plain(self.m);
        parent.map_or(by, |p| {
            let p = DAffine3::from_mat4(cx.placement(p, 0));
            if by.matrix3 == DMat3::IDENTITY {
                return DAffine3::from_translation(p.matrix3.transpose() * by.translation);
            }
            p.inverse() * by * p
        })
    }

    fn direction(&mut self, d: DVec3) -> Value {
        // (Exact enough for a metre at the other end of the country.)
        let round = |x: f64| ((x * 1e14).round() / 1e14) + 0.0;
        let list = d.to_array().map(|x| Value::Real(real_text(round(x))));
        let d = vec![("DirectionRatios", Value::List(list.to_vec()))];
        Value::Ref(self.w.put(None, "IfcDirection", d))
    }

    fn coordinates(at: DVec3) -> Value {
        // (Without the noise of adding: 1000.3000000000001.)
        let round = |x: f64| ((x * 1e9).round() / 1e9) + 0.0;
        let list = at.to_array().map(|x| Value::Real(real_text(round(x))));
        Value::List(list.to_vec())
    }

    /// A new axis placement: that of `placement` (none: the origin) after going this way.
    fn axis(&mut self, placement: Option<u32>, by: DAffine3) -> u64 {
        let m = self.m;
        let old = placement.and_then(|p| self.reference(p, "RelativePlacement"));
        let cx = crate::geometry::Ctx::new_plain(m);
        let at = old.map(|a| DAffine3::from_mat4(cx.axis2(a)));
        let new = by * at.unwrap_or_default();
        let point = vec![("Coordinates", Self::coordinates(new.translation))];
        let point = self.w.put(None, "IfcCartesianPoint", point);
        let mut attrs = vec![("Location", Value::Ref(point))];
        if by.matrix3 != DMat3::IDENTITY {
            attrs.push(("Axis", self.direction(new.matrix3.z_axis)));
            attrs.push(("RefDirection", self.direction(new.matrix3.x_axis)));
        } else if let Some(old) = old {
            if m.type_name(old) == "IFCAXIS2PLACEMENT3D" {
                let same = |n| m.attr(old, n).unwrap_or(Value::Null);
                attrs.push(("Axis", same("Axis")));
                attrs.push(("RefDirection", same("RefDirection")));
            } else {
                attrs.push(("Axis", self.direction(DVec3::Z)));
                attrs.push(("RefDirection", self.direction(new.matrix3.x_axis)));
            }
        }
        self.w.put(None, "IfcAxis2Placement3D", attrs)
    }

    /// A new placement next to `old` (none: in the world).
    fn placement(&mut self, old: Option<u32>, by: DAffine3) -> u64 {
        let by = self.inside(old, by);
        let axis = self.axis(old, by);
        let parent = old.and_then(|p| self.m.attr(p, "PlacementRelTo"));
        let attrs = vec![
            ("PlacementRelTo", parent.unwrap_or(Value::Null)),
            ("RelativePlacement", Value::Ref(axis)),
        ];
        self.w.put(None, "IfcLocalPlacement", attrs)
    }

    /// Changes only the coordinates and directions, if nothing else uses them. The old records
    /// would stay in the file without use.
    fn shift_in_place(&mut self, p: u32, by: DAffine3) -> Result<bool, String> {
        let m = self.m;
        let Some(axis) = self.reference(p, "RelativePlacement") else {
            return Ok(false);
        };
        let point = self.reference(axis, "Location");
        let alone = |r: u32| m.referrers(r).len() == 1;
        let Some(point) = point.filter(|&x| alone(axis) && alone(x)) else {
            return Ok(false);
        };
        if m.type_name(axis) != "IFCAXIS2PLACEMENT3D" || m.type_name(point) != "IFCCARTESIANPOINT" {
            return Ok(false);
        }
        let cx = crate::geometry::Ctx::new_plain(m);
        let new = by * DAffine3::from_mat4(cx.axis2(axis));
        let at = Self::coordinates(new.translation);
        self.w.set(point, "Coordinates", at)?;
        if by.matrix3 != DMat3::IDENTITY {
            let to = [new.matrix3.z_axis, new.matrix3.x_axis];
            for (attr, d) in ["Axis", "RefDirection"].into_iter().zip(to) {
                if let Some(old) = self.reference(axis, attr).filter(|&d| alone(d)) {
                    self.w.drop_record(old);
                }
                let d = self.direction(d);
                self.w.set(axis, attr, d)?;
            }
        }
        Ok(true)
    }

    fn shift(&mut self) -> Result<(), String> {
        let mut order: Vec<(u32, DAffine3)> = self.moved.iter().map(|(&r, &by)| (r, by)).collect();
        order.sort_unstable_by_key(|x| x.0);
        // Elements that shared a placement still do.
        let mut new: FxHashMap<(u32, [u64; 12]), u64> = FxHashMap::default();
        for (r, by) in order {
            let Some(p) = self.reference(r, "ObjectPlacement") else {
                if self.m.attr(r, "Representation") != Some(Value::Null) {
                    let id = self.placement(None, by);
                    self.w.set(r, "ObjectPlacement", Value::Ref(id))?;
                }
                continue;
            };
            if self.all(p, 0) != All::By(by) {
                let key = (p, by.to_cols_array().map(f64::to_bits));
                let id = match new.get(&key) {
                    Some(&id) => id,
                    None => {
                        let id = self.placement(Some(p), by);
                        new.insert(key, id);
                        id
                    }
                };
                self.w.set(r, "ObjectPlacement", Value::Ref(id))?;
                continue;
            }
            // The outermost placement of which everything moves like this.
            let mut top = p;
            for _ in 0..64 {
                match self.reference(top, "PlacementRelTo") {
                    Some(up) if self.all(up, 0) == All::By(by) => top = up,
                    _ => break,
                }
            }
            if self.changed.insert(top, by).is_some() {
                continue;
            }
            let way = self.inside(Some(top), by);
            if !self.shift_in_place(top, way)? {
                let axis = self.axis(Some(top), way);
                self.w.set(top, "RelativePlacement", Value::Ref(axis))?;
            }
        }
        Ok(())
    }

    /// Where a placement goes by [`Self::shift`].
    fn went(&self, p: Option<u32>) -> DAffine3 {
        let up = |p: &u32| self.reference(*p, "PlacementRelTo");
        std::iter::successors(p, up)
            .take(64)
            .find_map(|p| self.changed.get(&p).copied())
            .unwrap_or_default()
    }

    fn copy(&mut self, copies: &[Vec<(u32, DAffine3)>]) -> Result<(), String> {
        if copies.is_empty() {
            return Ok(());
        }
        let m = self.m;
        // Copies to add to a list, by record or, for new ones, by their place in the plan.
        let mut more: FxHashMap<(bool, u32, usize), Vec<Value>> = FxHashMap::default();
        // What other changes added for the originals (such as new property sets).
        let originals: FxHashSet<u64> = copies.iter().flatten().map(|x| m.id(x.0)).collect();
        let mut added: FxHashMap<u64, Vec<(u32, usize)>> = FxHashMap::default();
        for (i, a) in self.w.added().iter().enumerate() {
            self.known.insert(a.id, i);
            let Some(k) = list_of(m, &a.class) else {
                continue;
            };
            for id in refs(a.params.get(k)) {
                if originals.contains(&id) {
                    added.entry(id).or_default().push((i as u32, k));
                }
            }
        }
        for set in copies {
            let shifts: FxHashMap<u32, DAffine3> = set.iter().copied().collect();
            let ids: FxHashMap<u32, u64> = set.iter().map(|x| (x.0, self.w.id())).collect();
            // Placements of the originals, and those of their copies.
            let mut places: FxHashMap<u32, (u64, DAffine3)> = FxHashMap::default();
            for &(r, by) in set {
                if let Some(p) = self.reference(r, "ObjectPlacement") {
                    if !places.contains_key(&p) {
                        let id = self.w.id();
                        places.insert(p, (id, by));
                    }
                }
            }
            let mut done: FxHashSet<u32> = FxHashSet::default();
            let mut links: FxHashSet<u32> = FxHashSet::default();
            for &(r, by) in set {
                let mut params = self.w.params(r)?;
                let put = |params: &mut Vec<Value>, attr: &str, v: Value| {
                    if let Some(x) = m.attr_index(r, attr).and_then(|k| params.get_mut(k)) {
                        *x = v;
                    }
                };
                put(&mut params, "GlobalId", self.w.guid());
                let old = self.reference(r, "ObjectPlacement");
                let shape = m.attr_index(r, "Representation");
                let shape = shape.and_then(|k| params.get(k)?.as_ref_id());
                let place = match old {
                    None if shape.is_none() => None,
                    None => Some(self.placement(None, by)),
                    Some(p) => match places[&p] {
                        (id, same) if same == by => {
                            if done.insert(p) {
                                self.place_copy(p, id, by, &places);
                            }
                            Some(id)
                        }
                        // It shares a placement with one that goes elsewhere.
                        _ => {
                            let up = self.reference(p, "PlacementRelTo");
                            let by = self.went(up).inverse() * by;
                            Some(self.placement(Some(p), by))
                        }
                    },
                };
                put(
                    &mut params,
                    "ObjectPlacement",
                    place.map_or(Value::Null, Value::Ref),
                );
                if let Some(id) = shape {
                    let new = self.shape(id, &mut more)?;
                    put(&mut params, "Representation", Value::Ref(new));
                }
                self.w.add(ids[&r], m.type_name(r), params);

                let me = Value::Ref(ids[&r]);
                let mut seen: FxHashSet<u32> = FxHashSet::default();
                for &rel in m.referrers(r) {
                    if self.w.is_deleted(rel) || !seen.insert(rel) {
                        continue;
                    }
                    let class = m.type_name(rel);
                    if let Some(k) = list_of(m, class) {
                        if refs(self.w.params(rel)?.get(k)).contains(&m.id(r)) {
                            let list = more.entry((false, rel, k)).or_default();
                            list.push(me.clone());
                        }
                        continue;
                    }
                    let Some(&(_, from, to)) = FAMILY.iter().find(|f| f.0 == class) else {
                        continue;
                    };
                    let whole = self.reference(rel, from);
                    if whole.is_some_and(|x| shifts.contains_key(&x)) {
                        links.insert(rel);
                    } else if to == "RelatedObjects" {
                        // One more part of the same assembly.
                        let k = m.attr_index(rel, to).unwrap_or(5);
                        more.entry((false, rel, k)).or_default().push(me.clone());
                    }
                }
                for &(i, k) in added.get(&m.id(r)).into_iter().flatten() {
                    more.entry((true, i, k)).or_default().push(me.clone());
                }
            }
            // The copies belong to each other as the originals do.
            let mut links: Vec<u32> = links.into_iter().collect();
            links.sort_unstable();
            for rel in links {
                let mut params = self.w.params(rel)?;
                let class = m.type_name(rel);
                let &(_, from, to) = FAMILY.iter().find(|f| f.0 == class).unwrap();
                let new = |id: u64| ids.get(&m.idx_of(id)?).map(|&n| Value::Ref(n));
                let mut whole = true;
                for attr in [from, to] {
                    let v = m.attr_index(rel, attr).and_then(|k| params.get_mut(k));
                    match v {
                        Some(Value::List(l)) => {
                            *l = l.iter().filter_map(|v| new(v.as_ref_id()?)).collect();
                            whole &= !l.is_empty();
                        }
                        Some(v) => match v.as_ref_id().and_then(new) {
                            Some(n) => *v = n,
                            None => whole = false,
                        },
                        None => whole = false,
                    }
                }
                if whole {
                    params[0] = self.w.guid();
                    let id = self.w.id();
                    self.w.add(id, class, params);
                }
            }
        }
        for ((new, at, k), items) in more {
            let mut params = match new {
                true => self.w.added()[at as usize].params.clone(),
                false => self.w.params(at)?,
            };
            if let Some(Value::List(l)) = params.get_mut(k) {
                l.extend(items);
            }
            match new {
                true => self.w.added()[at as usize].params = params,
                false => self.w.patch(at, params),
            }
        }
        Ok(())
    }

    /// The placement of a copy, relative to that of what it is copied with, if it was so before.
    fn place_copy(
        &mut self,
        p: u32,
        id: u64,
        by: DAffine3,
        places: &FxHashMap<u32, (u64, DAffine3)>,
    ) {
        let up = self.reference(p, "PlacementRelTo");
        let (parent, way) = match up.and_then(|u| places.get(&u)) {
            Some(&(new, same)) if same == by => (Value::Ref(new), DAffine3::IDENTITY),
            _ => {
                let old = self.m.attr(p, "PlacementRelTo").unwrap_or(Value::Null);
                (old, self.inside(Some(p), self.went(up).inverse() * by))
            }
        };
        let axis = self.axis(Some(p), way);
        let attrs = vec![
            ("PlacementRelTo", parent),
            ("RelativePlacement", Value::Ref(axis)),
        ];
        self.w.put(Some(id), "IfcLocalPlacement", attrs);
    }

    /// Class and parameters of a record of the file, or of a new one.
    fn record(&mut self, id: u64) -> Result<Option<(String, Vec<Value>)>, String> {
        if let Some(r) = self.m.idx_of(id) {
            return Ok(Some((self.m.type_name(r).to_string(), self.w.params(r)?)));
        }
        let Some(&i) = self.known.get(&id) else {
            return Ok(None);
        };
        let a = &self.w.added()[i];
        Ok(Some((a.class.clone(), a.params.clone())))
    }

    /// A shape of its own (each belongs to one element only), made of the same items.
    fn shape(
        &mut self,
        id: u64,
        more: &mut FxHashMap<(bool, u32, usize), Vec<Value>>,
    ) -> Result<u64, String> {
        let m = self.m;
        let Some((class, mut params)) = self.record(id)? else {
            return Ok(id);
        };
        // IfcProductRepresentation: Name, Description, Representations.
        if let Some(Value::List(l)) = params.get_mut(2) {
            for v in l {
                let Some(old) = v.as_ref_id() else { continue };
                let Some((class, rep)) = self.record(old)? else {
                    continue;
                };
                let new = self.w.id();
                self.w.add(new, &class, rep);
                *v = Value::Ref(new);
                // It is on the same layers.
                for &r in m.idx_of(old).map_or(&[][..], |i| m.referrers(i)) {
                    if m.type_name(r).starts_with("IFCPRESENTATIONLAYER") && !self.w.is_deleted(r) {
                        let list = more.entry((false, r, 2)).or_default();
                        list.push(Value::Ref(new));
                    }
                }
            }
        }
        let new = self.w.id();
        self.w.add(new, &class, params);
        Ok(new)
    }
}

/// The attribute with the elements that a relationship applies to.
fn list_of(m: &Model, class: &str) -> Option<usize> {
    let (_, attr) = LISTS.iter().find(|(c, _)| {
        class == *c || (*c == "IFCRELASSOCIATES" && class.starts_with("IFCRELASSOCIATES"))
    })?;
    m.schema.attr_index(m.schema.entity(class)?, attr)
}
