//! Edits (delete, set attribute, set property) and saving.
//!
//! Saving streams the original file to the output: untouched records are copied byte for byte,
//! deleted ones are skipped and changed ones are rewritten. Deleting an element also:
//! - removes it from relationship lists (and deletes relationships that become empty),
//! - deletes its openings and aggregated parts,
//! - deletes data that only it used (placement, geometry, property sets, ...).

use crate::model::{flags, Model};
use crate::step::{write_list, Value};
use rustc_hash::FxHashMap;
use std::collections::VecDeque;
use std::io::Write;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum Edit {
    /// Delete these records (record indices).
    Delete(Vec<u32>),
    /// Set a named attribute on these records.
    SetAttr {
        targets: Vec<u32>,
        attr: String,
        value: Value,
    },
    /// Set a property on these elements (see [`Edit::set_prop`]).
    SetProp {
        targets: Vec<u32>,
        pset: String,
        name: String,
        /// New value as typed; None empties the property.
        value: Option<String>,
        /// Gives the value type where the property is empty.
        like: Option<Value>,
    },
    /// Give these elements a property (see [`Edit::add_prop`]).
    AddProp {
        targets: Vec<u32>,
        pset: String,
        name: String,
        prop: crate::props::NewProp,
    },
    /// Give these elements a colour (see [`crate::color`]).
    SetColor {
        /// See [`crate::color::colorable`].
        targets: Vec<u32>,
        /// See [`crate::color::pack`].
        color: u32,
    },
    /// Move these elements (see [`crate::place`]), in the unit and along the axes of the file.
    Move { targets: Vec<u32>, by: [f64; 3] },
    /// Turn these elements around a line through `at`, counter-clockwise seen against its
    /// direction, in the unit and along the axes of the file.
    Turn {
        targets: Vec<u32>,
        at: [f64; 3],
        axis: [f64; 3],
        degrees: f64,
    },
    /// Copy these elements to a place this far from where they are.
    /// Later edits can change the copies, which come after the other records and products (see
    /// [`crate::place::with_copies`]).
    Copy {
        targets: Vec<u32>,
        by: [f64; 3],
        /// Any number of its own: the copies get the same GlobalIds each time.
        #[serde(default)]
        seed: u64,
    },
    /// Write these calculated sizes (see [`crate::takeoff`]).
    Quantities(std::sync::Arc<Vec<crate::takeoff::Sizes>>),
    /// The build sequences are now these (see [`crate::schedule`]).
    Schedules(std::sync::Arc<Vec<crate::schedule::Schedule>>),
    /// The groups are now these (see [`crate::groups`]).
    Groups(std::sync::Arc<Vec<crate::groups::Group>>),
    /// All documents as they are to be. The last one counts.
    Documents(std::sync::Arc<Vec<crate::documents::Document>>),
}

impl Edit {
    /// Does everything that is changed exist in a file with so many records and products?
    pub fn fits(&self, records: usize, products: usize) -> bool {
        let there = |l: &[u32], n: usize| l.iter().all(|&i| (i as usize) < n);
        let rec = |r: &Option<u32>| r.is_none_or(|r| (r as usize) < records);
        match self {
            Edit::Delete(targets)
            | Edit::SetAttr { targets, .. }
            | Edit::SetProp { targets, .. }
            | Edit::AddProp { targets, .. }
            | Edit::SetColor { targets, .. }
            | Edit::Move { targets, .. }
            | Edit::Turn { targets, .. }
            | Edit::Copy { targets, .. } => there(targets, records),
            Edit::Quantities(all) => all.iter().all(|x| (x.0 as usize) < records),
            Edit::Schedules(all) => all.iter().all(|s| {
                let fits = |s: &crate::schedule::Step| rec(&s.rec) && there(&s.elements, products);
                rec(&s.rec) && s.steps.iter().all(fits)
            }),
            Edit::Groups(all) => all
                .iter()
                .all(|g| rec(&g.rec) && there(&g.elements, products)),
            Edit::Documents(all) => all
                .iter()
                .all(|d| rec(&d.rec) && there(&d.elements, products)),
        }
    }
}

/// A new record.
#[derive(Debug, Clone)]
pub struct Added {
    pub id: u64,
    pub class: String,
    pub params: Vec<Value>,
}

#[derive(Default, Clone)]
pub struct SavePlan {
    pub deleted: Vec<bool>,
    pub patched: FxHashMap<u32, Vec<Value>>,
    /// New records, written after the last one of the file.
    pub added: Vec<Added>,
    /// How many property values change, counted per element.
    pub props_changed: usize,
    /// Elements that get another colour.
    pub colors_changed: usize,
    /// Elements that get calculated quantities.
    pub quantities: usize,
    pub moved: usize,
    /// New elements that are copies.
    pub copied: usize,
    /// Steps, dates or elements of a build sequence change.
    pub schedule_changed: bool,
    /// Names or elements of groups change.
    pub groups_changed: bool,
    pub warnings: Vec<String>,
}

impl SavePlan {
    pub fn deleted_count(&self) -> usize {
        self.deleted.iter().filter(|&&d| d).count()
    }

    /// Deleted record counts per class, largest first.
    pub fn deleted_by_class(&self, m: &Model) -> Vec<(String, usize)> {
        let mut c: FxHashMap<u16, usize> = FxHashMap::default();
        for (i, _) in self.deleted.iter().enumerate().filter(|(_, &d)| d) {
            *c.entry(m.recs[i].ty).or_default() += 1;
        }
        let mut v: Vec<(String, usize)> = c
            .into_iter()
            .map(|(t, n)| (m.class_name(t).to_string(), n))
            .collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        v
    }
}

/// Works out every record to delete or rewrite for a list of edits. If there are copies among
/// them, `m` must have these already (see [`crate::place::with_copies`]).
pub fn plan(m: &Model, edits: &[Edit]) -> Result<SavePlan, String> {
    let copies = edits.iter().filter(|e| matches!(e, Edit::Copy { .. }));
    if copies.count() != m.copied {
        return Err("the copies are not made yet".into());
    }
    let mut st = Planner {
        m,
        plan: SavePlan {
            deleted: vec![false; m.len()],
            ..Default::default()
        },
        remaining: FxHashMap::default(),
        queue: VecDeque::new(),
        processed: vec![false; m.len()],
        index: FxHashMap::default(),
        dirty: Vec::new(),
    };
    for e in edits {
        if let Edit::SetAttr {
            targets,
            attr,
            value,
        } = e
        {
            for &t in targets {
                let Some(i) = m.attr_index(t, attr) else {
                    st.plan.warnings.push(format!(
                        "#{} ({}) has no attribute {attr}",
                        m.id(t),
                        m.type_name(t)
                    ));
                    continue;
                };
                let params = st.params_mut(t)?;
                if i < params.len() {
                    params[i] = value.clone();
                }
            }
        }
    }
    let targets = protect(m, edits, &mut st.plan.warnings);
    for t in targets
        .into_iter()
        .chain(crate::schedule::removed(m, edits))
        .chain(crate::groups::removed(m, edits))
        .chain(crate::documents::removed(m, edits))
    {
        st.delete(t);
    }
    st.run()?;
    let mut plan = st.plan;
    crate::props::apply(m, edits, &mut plan)?;
    crate::color::apply(m, edits, &mut plan)?;
    crate::schedule::apply(m, edits, &mut plan)?;
    crate::groups::apply(m, edits, &mut plan)?;
    crate::documents::apply(m, edits, &mut plan)?;
    crate::takeoff::apply(m, edits, &mut plan)?;
    crate::place::apply(m, edits, &mut plan)?;
    Ok(plan)
}

/// The records to delete, minus those that must stay: the project, and spatial containers
/// (site, building, storey, ...) that still hold something that is not deleted.
fn protect(m: &Model, edits: &[Edit], warnings: &mut Vec<String>) -> Vec<u32> {
    let mut targeted = vec![false; m.len()];
    for e in edits {
        if let Edit::Delete(t) = e {
            for &i in t {
                targeted[i as usize] = true;
            }
        }
    }
    // Assemblies (and other elements with aggregated or nested parts) follow the selection
    // of their parts: deleting an assembly alone deletes its parts, but if some of its parts
    // are selected and others not, the unselected parts stay and so does the assembly.
    let parts_of = |a: u32| -> Vec<u32> {
        let aid = m.id(a);
        let mut v = Vec::new();
        for &r in m.referrers(a) {
            let tn = m.type_name(r);
            if tn != "IFCRELAGGREGATES" && tn != "IFCRELNESTS" {
                continue;
            }
            let Ok(p) = m.params(r) else { continue };
            let get = |name: &str| m.attr_index(r, name).and_then(|i| p.get(i));
            if get("RelatingObject").and_then(|v| v.as_ref_id()) != Some(aid) {
                continue;
            }
            if let Some(Value::List(l)) = get("RelatedObjects") {
                v.extend(
                    l.iter()
                        .filter_map(|x| x.as_ref_id())
                        .filter_map(|id| m.idx_of(id)),
                );
            }
        }
        v
    };
    let groups: Vec<(u32, Vec<u32>)> = m
        .products
        .iter()
        .map(|p| p.rec)
        .filter(|&r| targeted[r as usize] && m.flags(r) & flags::SPATIAL == 0)
        .map(|r| (r, parts_of(r)))
        .filter(|(_, parts)| !parts.is_empty())
        .collect();
    let mut assemblies = 0usize;
    loop {
        let mut changed = false;
        for (a, parts) in &groups {
            if !targeted[*a as usize] {
                continue;
            }
            let some_deleted = parts.iter().any(|&x| targeted[x as usize]);
            let some_kept = parts.iter().any(|&x| !targeted[x as usize]);
            if some_deleted && some_kept {
                targeted[*a as usize] = false;
                assemblies += 1;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    if assemblies > 0 {
        warnings.push(format!(
            "{assemblies} assembly(ies) kept because some of their parts were not selected (only the selected parts are deleted)."
        ));
    }

    // Spatial nodes that hold something that stays.
    let mut needed = vec![false; m.spatial.len()];
    for p in &m.products {
        if targeted[p.rec as usize] {
            continue;
        }
        let mut c = match m.spatial_of.get(&p.rec) {
            Some(&n) => m.spatial[n as usize].parent,
            None => p.container,
        };
        let mut guard = 0;
        while c != crate::model::NONE && guard < 64 && !needed[c as usize] {
            needed[c as usize] = true;
            c = m.spatial[c as usize].parent;
            guard += 1;
        }
    }
    let (mut project, mut containers) = (0usize, 0usize);
    let out = (0..m.len() as u32)
        .filter(|&i| targeted[i as usize])
        .filter(|&i| {
            if m.flags(i) & flags::PROJECT != 0 {
                project += 1;
                return false;
            }
            if let Some(&n) = m.spatial_of.get(&i) {
                if needed[n as usize] {
                    containers += 1;
                    return false;
                }
            }
            true
        })
        .collect();
    let elements_left = m.products.iter().any(|p| {
        !targeted[p.rec as usize]
            && m.flags(p.rec) & (flags::SPATIAL | flags::TYPE_OBJECT | flags::PROJECT) == 0
    });
    if !elements_left
        && m.products
            .iter()
            .any(|p| m.flags(p.rec) & (flags::SPATIAL | flags::TYPE_OBJECT | flags::PROJECT) == 0)
    {
        warnings.push("Every element is deleted: the saved file will have no elements and nothing to show in 3D.".into());
    }
    if project > 0 {
        warnings.push("The project (IfcProject) is never deleted.".into());
    }
    if containers > 0 {
        warnings.push(format!(
            "{containers} spatial container(s) (site, building, storey, ...) kept because elements that stay are inside them."
        ));
    }
    out
}

/// Records that point at something only to describe it (layers, styles). They do not keep
/// it alive, and go with it when it is deleted.
fn is_annotating(m: &Model, r: u32) -> bool {
    matches!(
        m.type_name(r),
        "IFCPRESENTATIONLAYERASSIGNMENT"
            | "IFCPRESENTATIONLAYERWITHSTYLE"
            | "IFCSTYLEDITEM"
            | "IFCANNOTATIONSURFACEOCCURRENCE"
            | "IFCANNOTATIONCURVEOCCURRENCE"
            | "IFCANNOTATIONFILLAREAOCCURRENCE"
            | "IFCANNOTATIONSYMBOLOCCURRENCE"
            | "IFCANNOTATIONTEXTOCCURRENCE"
    )
}

/// Where a record's references sit, for records with long reference lists (a layer with
/// 100,000 items, a storey containing 100,000 elements). Built once, so each deletion costs
/// O(1) instead of a scan of the whole list.
struct RefIndex {
    /// Referenced id → (attribute, occurrences) pairs.
    at: FxHashMap<u64, Vec<(usize, u32)>>,
    /// Live entries left per list attribute (attribute → count).
    live: FxHashMap<usize, u32>,
}

/// Lists shorter than this are scanned directly.
const INDEX_MIN: usize = 32;

struct Planner<'a> {
    m: &'a Model,
    plan: SavePlan,
    /// Live reference count of records touched by deletions.
    remaining: FxHashMap<u32, u32>,
    queue: VecDeque<u32>,
    /// Deleted records whose referrers have been updated.
    processed: Vec<bool>,
    index: FxHashMap<u32, RefIndex>,
    /// Records whose lists still hold deleted entries, filtered once at the end.
    dirty: Vec<u32>,
}

impl Planner<'_> {
    fn params_mut(&mut self, idx: u32) -> Result<&mut Vec<Value>, String> {
        if !self.plan.patched.contains_key(&idx) {
            let p = self.m.params(idx)?;
            self.plan.patched.insert(idx, p);
        }
        Ok(self.plan.patched.get_mut(&idx).unwrap())
    }

    fn delete(&mut self, idx: u32) {
        if !self.plan.deleted[idx as usize] {
            self.plan.deleted[idx as usize] = true;
            self.queue.push_back(idx);
        }
    }

    fn run(&mut self) -> Result<(), String> {
        while let Some(x) = self.queue.pop_front() {
            self.detach_from_referrers(x)?;
            self.processed[x as usize] = true;
            self.release_targets(x)?;
        }
        // Drop deleted entries from long lists in one pass each.
        let m = self.m;
        for r in std::mem::take(&mut self.dirty) {
            if self.plan.deleted[r as usize] {
                continue;
            }
            let deleted = &self.plan.deleted;
            if let Some(params) = self.plan.patched.get_mut(&r) {
                for v in params.iter_mut() {
                    if let Value::List(l) = v {
                        l.retain(|i| {
                            i.as_ref_id()
                                .and_then(|id| m.idx_of(id))
                                .is_none_or(|t| !deleted[t as usize])
                        });
                    }
                }
            }
        }
        Ok(())
    }

    /// The index of a record with long lists (None for short ones).
    fn ref_index(&mut self, r: u32) -> Result<Option<&mut RefIndex>, String> {
        if !self.index.contains_key(&r) {
            let m = self.m;
            self.params_mut(r)?;
            let params = &self.plan.patched[&r];
            if !params
                .iter()
                .any(|v| matches!(v, Value::List(l) if l.len() >= INDEX_MIN))
            {
                return Ok(None);
            }
            let mut at: FxHashMap<u64, Vec<(usize, u32)>> = FxHashMap::default();
            let mut live: FxHashMap<usize, u32> = FxHashMap::default();
            for (ai, v) in params.iter().enumerate() {
                match v {
                    Value::Ref(id) => at.entry(*id).or_default().push((ai, 1)),
                    Value::List(l) => {
                        let mut n = 0;
                        for id in l.iter().filter_map(|i| i.as_ref_id()) {
                            // Entries already detached don't count; later ones are subtracted
                            // when they are processed.
                            if m.idx_of(id).is_some_and(|t| self.processed[t as usize]) {
                                continue;
                            }
                            n += 1;
                            let e = at.entry(id).or_default();
                            match e.iter_mut().find(|(a, _)| *a == ai) {
                                Some((_, c)) => *c += 1,
                                None => e.push((ai, 1)),
                            }
                        }
                        live.insert(ai, n);
                    }
                    _ => {}
                }
            }
            self.index.insert(r, RefIndex { at, live });
            self.dirty.push(r);
        }
        Ok(self.index.get_mut(&r))
    }

    /// True if `r` is an annotating record that points at `t` as the thing it describes
    /// (StyledItem.Item, PresentationLayerAssignment.AssignedItems), not at one of its styles.
    fn annotates(&mut self, r: u32, t: u32) -> Result<bool, String> {
        let m = self.m;
        if !is_annotating(m, r) {
            return Ok(false);
        }
        let attr = if m.type_name(r).starts_with("IFCPRESENTATIONLAYER") {
            2
        } else {
            0
        };
        let tid = m.id(t);
        if self.plan.deleted[r as usize] {
            // Deleted records are not patched; read them as written.
            return Ok(match m.params(r)?.into_iter().nth(attr) {
                Some(Value::Ref(id)) => id == tid,
                Some(Value::List(l)) => l.iter().any(|v| v.as_ref_id() == Some(tid)),
                _ => false,
            });
        }
        if let Some(ix) = self.ref_index(r)? {
            return Ok(ix
                .at
                .get(&tid)
                .is_some_and(|v| v.iter().any(|(a, _)| *a == attr)));
        }
        let params = self.params_mut(r)?;
        Ok(match params.get(attr) {
            Some(Value::Ref(id)) => *id == tid,
            Some(Value::List(l)) => l.iter().any(|v| v.as_ref_id() == Some(tid)),
            _ => false,
        })
    }

    /// Removes references to the deleted record `x` from the records that point at it.
    fn detach_from_referrers(&mut self, x: u32) -> Result<(), String> {
        let m = self.m;
        let xid = m.id(x);
        let mut seen = rustc_hash::FxHashSet::default();
        for &r in m.referrers(x) {
            if self.plan.deleted[r as usize] || !seen.insert(r) {
                continue;
            }
            let rflags = m.flags(r);
            let is_rel = rflags & flags::RELATIONSHIP != 0;
            let is_root = rflags & flags::ROOT != 0;
            let styled = is_annotating(m, r) && !m.type_name(r).starts_with("IFCPRESENTATIONLAYER");
            let ent = m.entity(r);
            let optional = |ai: usize| {
                ent.and_then(|e| m.schema.def(e).attrs.get(ai))
                    .is_some_and(|a| a.optional)
            };
            let mut delete_r = false;
            let mut cascade: Vec<u64> = Vec::new();

            // Attributes of `r` that point at `x`: (attribute, is a list, list now empty).
            let mut hits: Vec<(usize, bool, bool)> = Vec::new();
            if let Some(ix) = self.ref_index(r)? {
                if let Some(v) = ix.at.get(&xid) {
                    for &(ai, occ) in v {
                        match ix.live.get_mut(&ai) {
                            Some(n) => {
                                *n = n.saturating_sub(occ);
                                hits.push((ai, true, *n == 0));
                            }
                            None => hits.push((ai, false, false)),
                        }
                    }
                }
                let params = self.params_mut(r)?;
                for &(ai, is_list, empty) in &hits {
                    if is_list {
                        if empty {
                            if is_rel || !is_root || !optional(ai) {
                                delete_r = true;
                            } else {
                                params[ai] = Value::Null;
                            }
                        }
                    } else if is_rel || styled || !optional(ai) {
                        delete_r = true;
                    } else {
                        params[ai] = Value::Null;
                    }
                }
            } else {
                let params = self.params_mut(r)?;
                for (ai, v) in params.iter_mut().enumerate() {
                    match v {
                        Value::Ref(id) if *id == xid => {
                            if is_rel || styled || !optional(ai) {
                                delete_r = true;
                            } else {
                                *v = Value::Null;
                            }
                        }
                        Value::List(list) if list.iter().any(|i| i.as_ref_id() == Some(xid)) => {
                            list.retain(|i| i.as_ref_id() != Some(xid));
                            if list.is_empty() {
                                if is_rel || !is_root || !optional(ai) {
                                    delete_r = true;
                                } else {
                                    *v = Value::Null;
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }

            if delete_r && is_rel {
                // What else goes when this relationship goes because `x` was deleted.
                let params = self.params_mut(r)?;
                let tn = m.type_name(r);
                let attr = |name: &str| m.attr_index(r, name).and_then(|i| params.get(i)).cloned();
                match tn {
                    "IFCRELVOIDSELEMENT" => {
                        if attr("RelatingBuildingElement").and_then(|v| v.as_ref_id()) == Some(xid)
                        {
                            cascade
                                .extend(attr("RelatedOpeningElement").and_then(|v| v.as_ref_id()));
                        }
                    }
                    "IFCRELAGGREGATES" | "IFCRELNESTS" => {
                        if attr("RelatingObject").and_then(|v| v.as_ref_id()) == Some(xid)
                            && m.flags(x) & flags::SPATIAL == 0
                        {
                            if let Some(Value::List(l)) = attr("RelatedObjects") {
                                cascade.extend(l.iter().filter_map(|v| v.as_ref_id()));
                            }
                        }
                    }
                    _ => {}
                }
            }
            if delete_r {
                self.plan.patched.remove(&r);
                self.delete(r);
            }
            for id in cascade {
                if let Some(c) = m.idx_of(id) {
                    if m.flags(c) & flags::SPATIAL == 0 {
                        self.delete(c);
                    }
                }
            }
        }
        Ok(())
    }

    /// Drops one reference from each record `x` used; records nobody uses any more go too.
    fn release_targets(&mut self, x: u32) -> Result<(), String> {
        let m = self.m;
        for t in m.refs(x) {
            if self.plan.deleted[t as usize] {
                continue;
            }
            if !self.remaining.contains_key(&t) {
                let mut n = 0u32;
                for &r in m.referrers(t) {
                    if !self.annotates(r, t)? {
                        n += 1;
                    }
                }
                self.remaining.insert(t, n);
            }
            let x_counts = !self.annotates(x, t)?;
            let left = self.remaining.get_mut(&t).unwrap();
            if x_counts {
                *left = left.saturating_sub(1);
            }
            if *left == 0 {
                let f = m.flags(t);
                let collectable = f & flags::KEEP == 0
                    && (f & flags::ROOT == 0 || f & flags::PROPERTY_DEF != 0)
                    && m.entity(t).is_some();
                if collectable {
                    self.delete(t);
                }
            }
        }
        Ok(())
    }
}

/// Streams the edited file. `progress` receives values from 0.0 to 1.0.
pub fn write(
    m: &Model,
    plan: &SavePlan,
    out: &mut dyn Write,
    progress: &mut dyn FnMut(f32),
) -> std::io::Result<()> {
    write_with(m, plan, out, &mut |_, _| Ok(()), progress)?;
    progress(1.0);
    Ok(())
}

/// Writes records, each after the given line break.
pub(crate) type More<'a> = &'a mut dyn FnMut(&mut dyn Write, &[u8]) -> std::io::Result<()>;

/// Like [`write`], with `more` records after the last one.
pub(crate) fn write_with(
    m: &Model,
    plan: &SavePlan,
    out: &mut dyn Write,
    more: More,
    progress: &mut dyn FnMut(f32),
) -> std::io::Result<()> {
    let data = m.data();
    let mut prev_end = 0usize;
    let mut buf = Vec::new();
    let write_changed = |i: u32, params: &[Value], buf: &mut Vec<u8>| {
        buf.push(b'#');
        buf.extend_from_slice(m.id(i).to_string().as_bytes());
        buf.push(b'=');
        buf.extend_from_slice(m.type_name(i).as_bytes());
        write_list(params, buf);
        buf.push(b';');
    };
    let n = m.recs.base().len();
    for (i, r) in m.recs.base().iter().enumerate() {
        let start = r.start as usize;
        let end = start + r.len as usize;
        let gap = &data[prev_end..start];
        let gap_blank = gap.iter().all(|b| b.is_ascii_whitespace());
        prev_end = end;
        if plan.deleted[i] {
            if !gap_blank {
                out.write_all(gap)?;
            }
            continue;
        }
        out.write_all(gap)?;
        match plan.patched.get(&(i as u32)) {
            Some(params) => {
                buf.clear();
                write_changed(i as u32, params, &mut buf);
                out.write_all(&buf)?;
            }
            None if m.recs.is_changed(i as u32) => out.write_all(m.rec_bytes(i as u32))?,
            None => out.write_all(&data[start..end])?,
        }
        if i % 1_000_000 == 0 {
            progress(i as f32 / n.max(1) as f32);
        }
    }
    let rest = &data[prev_end..];
    let newline: &[u8] = if rest.starts_with(b"\r\n") {
        b"\r\n"
    } else {
        b"\n"
    };
    // Copies.
    for i in (n..m.len()).filter(|&i| !plan.deleted[i]) {
        buf.clear();
        buf.extend_from_slice(newline);
        match plan.patched.get(&(i as u32)) {
            Some(params) => write_changed(i as u32, params, &mut buf),
            None => buf.extend_from_slice(m.rec_bytes(i as u32)),
        }
        out.write_all(&buf)?;
    }
    for a in &plan.added {
        buf.clear();
        buf.extend_from_slice(newline);
        buf.push(b'#');
        buf.extend_from_slice(a.id.to_string().as_bytes());
        buf.push(b'=');
        buf.extend_from_slice(a.class.as_bytes());
        write_list(&a.params, &mut buf);
        buf.push(b';');
        out.write_all(&buf)?;
    }
    more(out, newline)?;
    out.write_all(rest)
}

/// Writes a planned save to `path` (via a temporary file). Refuses to overwrite the open file.
pub fn save_as(
    m: &Model,
    plan: &SavePlan,
    path: &std::path::Path,
    progress: &mut dyn FnMut(f32),
) -> Result<(), String> {
    if let (Ok(a), Ok(b)) = (std::fs::canonicalize(path), std::fs::canonicalize(&m.path)) {
        if a == b {
            return Err("Cannot overwrite the file that is open. Choose a new file name.".into());
        }
    }
    write_file(path, &mut |w| write(m, plan, w, progress))
}

/// Writes a temporary file and gives it its name when it is complete.
pub(crate) fn write_file(
    path: &std::path::Path,
    write: &mut dyn FnMut(&mut dyn Write) -> std::io::Result<()>,
) -> Result<(), String> {
    let tmp = path.with_extension("ifc.part");
    let f =
        std::fs::File::create(&tmp).map_err(|e| format!("cannot create {}: {e}", tmp.display()))?;
    let mut w = std::io::BufWriter::with_capacity(8 << 20, f);
    write(&mut w).map_err(|e| format!("write failed: {e}"))?;
    w.flush().map_err(|e| format!("write failed: {e}"))?;
    drop(w);
    std::fs::rename(&tmp, path).map_err(|e| format!("cannot rename to {}: {e}", path.display()))?;
    Ok(())
}
