//! Edits (delete, set attribute) and saving.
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

#[derive(Debug, Clone)]
pub enum Edit {
    /// Delete these records (record indices).
    Delete(Vec<u32>),
    /// Set a named attribute on these records.
    SetAttr {
        targets: Vec<u32>,
        attr: String,
        value: Value,
    },
}

#[derive(Default)]
pub struct SavePlan {
    pub deleted: Vec<bool>,
    pub patched: FxHashMap<u32, Vec<Value>>,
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

/// Works out every record to delete or rewrite for a list of edits.
pub fn plan(m: &Model, edits: &[Edit]) -> Result<SavePlan, String> {
    let mut st = Planner {
        m,
        plan: SavePlan {
            deleted: vec![false; m.len()],
            ..Default::default()
        },
        remaining: FxHashMap::default(),
        queue: VecDeque::new(),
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
    for e in edits {
        if let Edit::Delete(targets) = e {
            for &t in targets {
                st.delete(t);
            }
        }
    }
    st.run()?;
    Ok(st.plan)
}

struct Planner<'a> {
    m: &'a Model,
    plan: SavePlan,
    /// Live reference count of records touched by deletions.
    remaining: FxHashMap<u32, u32>,
    queue: VecDeque<u32>,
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
            self.release_targets(x);
        }
        Ok(())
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
            let ent = m.entity(r);
            let mut delete_r = false;
            let mut cascade: Vec<u64> = Vec::new();
            {
                let params = self.params_mut(r)?;
                for (ai, v) in params.iter_mut().enumerate() {
                    let optional = ent
                        .and_then(|e| m.schema.def(e).attrs.get(ai))
                        .is_some_and(|a| a.optional);
                    match v {
                        Value::Ref(id) if *id == xid => {
                            if is_rel || !optional {
                                delete_r = true;
                            } else {
                                *v = Value::Null;
                            }
                        }
                        Value::List(list) if list.iter().any(|i| i.as_ref_id() == Some(xid)) => {
                            list.retain(|i| i.as_ref_id() != Some(xid));
                            if list.is_empty() {
                                if is_rel || !is_root || !optional {
                                    delete_r = true;
                                } else {
                                    *v = Value::Null;
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if delete_r && is_rel {
                    // What else goes when this relationship goes because `x` was deleted.
                    let tn = m.type_name(r);
                    let attr =
                        |name: &str| m.attr_index(r, name).and_then(|i| params.get(i)).cloned();
                    match tn {
                        "IFCRELVOIDSELEMENT" => {
                            if attr("RelatingBuildingElement").and_then(|v| v.as_ref_id())
                                == Some(xid)
                            {
                                cascade.extend(
                                    attr("RelatedOpeningElement").and_then(|v| v.as_ref_id()),
                                );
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
    fn release_targets(&mut self, x: u32) {
        let m = self.m;
        for t in m.refs(x) {
            if self.plan.deleted[t as usize] {
                continue;
            }
            let left = self
                .remaining
                .entry(t)
                .or_insert_with(|| m.referrers(t).len() as u32);
            *left = left.saturating_sub(1);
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
    }
}

/// Streams the edited file. `progress` receives values from 0.0 to 1.0.
pub fn write(
    m: &Model,
    plan: &SavePlan,
    out: &mut dyn Write,
    progress: &mut dyn FnMut(f32),
) -> std::io::Result<()> {
    let data = m.data();
    let mut prev_end = 0usize;
    let mut buf = Vec::new();
    let n = m.len();
    for i in 0..n {
        let r = m.recs[i];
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
                buf.push(b'#');
                buf.extend_from_slice(m.ids[i].to_string().as_bytes());
                buf.push(b'=');
                buf.extend_from_slice(m.type_name(i as u32).as_bytes());
                write_list(params, &mut buf);
                buf.push(b';');
                out.write_all(&buf)?;
            }
            None => out.write_all(&data[start..end])?,
        }
        if i % 1_000_000 == 0 {
            progress(i as f32 / n.max(1) as f32);
        }
    }
    out.write_all(&data[prev_end..])?;
    progress(1.0);
    Ok(())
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
    let tmp = path.with_extension("ifc.part");
    let f =
        std::fs::File::create(&tmp).map_err(|e| format!("cannot create {}: {e}", tmp.display()))?;
    let mut w = std::io::BufWriter::with_capacity(8 << 20, f);
    write(m, plan, &mut w, progress).map_err(|e| format!("write failed: {e}"))?;
    w.flush().map_err(|e| format!("write failed: {e}"))?;
    drop(w);
    std::fs::rename(&tmp, path).map_err(|e| format!("cannot rename to {}: {e}", path.display()))?;
    Ok(())
}
