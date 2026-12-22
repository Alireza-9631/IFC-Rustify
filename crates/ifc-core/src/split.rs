//! Saving some of the elements as a file of their own.

use crate::edit::{plan, save_as, Edit};
use crate::model::{flags, Model, NONE};
use crate::query::{self, Field, NO_VALUE};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

/// What elements belong to, as product indices ([`NONE`]: nothing).
pub(crate) struct Family {
    /// The assembly (or other whole) an element is a part of.
    whole: Vec<u32>,
    /// The element that an opening or port belongs to.
    host: Vec<u32>,
}

impl Family {
    pub(crate) fn new(m: &Model) -> Family {
        let mut f = Family {
            whole: vec![NONE; m.products.len()],
            host: vec![NONE; m.products.len()],
        };
        let set = |list: &mut Vec<u32>, pairs: Vec<(u32, u32)>| {
            for (up, down) in pairs {
                if m.flags(up) & flags::SPATIAL != 0 {
                    continue;
                }
                if let (Some(&u), Some(&d)) = (m.product_of.get(&up), m.product_of.get(&down)) {
                    if u != d {
                        list[d as usize] = u;
                    }
                }
            }
        };
        for class in ["IFCRELAGGREGATES", "IFCRELNESTS"] {
            let pairs = m.relation_pairs(class, "RelatingObject", "RelatedObjects");
            set(&mut f.whole, pairs);
        }
        for (class, host, thing) in [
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
                "IFCRELCONNECTSPORTTOELEMENT",
                "RelatedElement",
                "RelatingPort",
            ),
        ] {
            set(&mut f.host, m.relation_pairs(class, host, thing));
        }
        f
    }

    /// What `p` directly belongs to.
    fn up(&self, p: u32) -> u32 {
        match self.host[p as usize] {
            NONE => self.whole[p as usize],
            h => h,
        }
    }

    /// Everything `p` belongs to, nearest first.
    pub(crate) fn above(&self, p: u32) -> impl Iterator<Item = u32> + '_ {
        let next = |x: &u32| Some(self.up(*x)).filter(|&u| u != NONE);
        std::iter::successors(next(&p), next).take(64)
    }
}

/// The assembly each product is a part of (the outermost one), or [`NONE`].
pub fn assemblies(m: &Model) -> Vec<u32> {
    let f = Family::new(m);
    (0..m.products.len() as u32)
        .into_par_iter()
        .map(|p| f.above(p).last().unwrap_or(NONE))
        .collect()
}

/// Edits that delete everything but `chosen` (products), after `edits`.
///
/// An assembly comes with its parts, unless only some of the parts are chosen; an element comes
/// with its openings. What the chosen elements are in stays: assemblies, storeys, the building.
/// If only spatial containers are chosen, everything in them stays.
pub fn keep_only(m: &Model, edits: &[Edit], chosen: &[u32]) -> Vec<Edit> {
    let n = m.products.len();
    let f = Family::new(m);
    let rec = |p: u32| m.products[p as usize].rec;
    let flag = |p: u32, bits: u16| m.flags(rec(p)) & bits != 0;
    let mut picked = vec![false; n];
    if chosen.iter().all(|&p| flag(p, flags::SPATIAL)) {
        let nodes: FxHashSet<u32> = chosen
            .iter()
            .filter_map(|&p| m.spatial_of.get(&rec(p)).copied())
            .collect();
        for (p, x) in m.products.iter().enumerate() {
            let mut node = m.spatial_of.get(&x.rec).copied().unwrap_or(x.container);
            for _ in 0..64 {
                if node == NONE || picked[p] {
                    break;
                }
                picked[p] = nodes.contains(&node);
                node = m.spatial[node as usize].parent;
            }
        }
    } else {
        chosen.iter().for_each(|&p| picked[p as usize] = true);
    }

    // Wholes of which some part is chosen itself.
    let mut divided = vec![false; n];
    for p in (0..n as u32).filter(|&p| picked[p as usize]) {
        // (An opening is no part.)
        if f.host[p as usize] != NONE {
            continue;
        }
        for w in f.above(p) {
            if std::mem::replace(&mut divided[w as usize], true) {
                break;
            }
        }
    }
    let mut keep: Vec<bool> = (0..n as u32)
        .into_par_iter()
        .map(|p| {
            let mut below = p;
            if picked[p as usize] {
                return true;
            }
            for w in f.above(p) {
                let part = f.host[below as usize] == NONE;
                if part && divided[w as usize] {
                    return false;
                }
                if picked[w as usize] {
                    return true;
                }
                below = w;
            }
            false
        })
        .collect();
    // What they belong to stays around them, with its openings but without its other parts.
    let mut around = Vec::new();
    for p in (0..n as u32).filter(|&p| keep[p as usize]) {
        around.extend(f.above(p).take_while(|&w| !keep[w as usize]));
    }
    around.iter().for_each(|&w| keep[w as usize] = true);
    for p in 0..n {
        let h = f.host[p];
        if h != NONE && keep[h as usize] {
            keep[p] = true;
        }
    }
    // Types that are still used.
    for (t, e) in m.relation_pairs("IFCRELDEFINESBYTYPE", "RelatingType", "RelatedObjects") {
        if let (Some(&t), Some(&e)) = (m.product_of.get(&t), m.product_of.get(&e)) {
            if keep[e as usize] {
                keep[t as usize] = true;
            }
        }
    }

    // Containers around what stays: planning a save keeps them, and would warn about it.
    let mut needed = vec![false; m.spatial.len()];
    for (p, _) in m.products.iter().zip(&keep).filter(|x| *x.1) {
        let mut node = m.spatial_of.get(&p.rec).copied().unwrap_or(p.container);
        while node != NONE && !std::mem::replace(&mut needed[node as usize], true) {
            node = m.spatial[node as usize].parent;
        }
    }
    let gone = (0..n as u32).filter(|&p| {
        let node = m.spatial_of.get(&rec(p));
        !keep[p as usize] && !flag(p, flags::PROJECT) && !node.is_some_and(|&s| needed[s as usize])
    });
    let mut out = edits.to_vec();
    out.push(Edit::Delete(gone.map(rec).collect()));
    out
}

/// Elements that go into one file.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    /// The value they have in common; None: they have none.
    pub name: Option<String>,
    /// For [`keep_only`].
    pub products: Vec<u32>,
}

/// Sorts the elements by the values of a field, for a file each. Parts of an assembly are sorted
/// one by one; those without a value go where their assembly goes. Storeys are told apart also
/// if they have the same name.
pub fn by_value(
    m: &Model,
    field: &Field,
    edits: &[Edit],
    gone: &(dyn Fn(u32) -> bool + Sync),
) -> Vec<Part> {
    let f = Family::new(m);
    let n = m.products.len() as u32;
    let mut has_parts = vec![false; n as usize];
    for p in (0..n).filter(|&p| !gone(p)) {
        let w = f.whole[p as usize];
        if w != NONE {
            has_parts[w as usize] = true;
        }
    }
    let (names, of): (Vec<String>, Vec<u32>) = if *field == Field::parse("Storey") {
        let storey = |p: &crate::model::Product| {
            let mut node = m.spatial_of.get(&p.rec).copied().unwrap_or(p.container);
            for _ in 0..64 {
                if node == NONE || m.is_a(m.spatial[node as usize].rec, "IfcBuildingStorey") {
                    return node;
                }
                node = m.spatial[node as usize].parent;
            }
            NONE
        };
        (
            m.spatial.iter().map(|s| s.name.clone()).collect(),
            m.products.par_iter().map(storey).collect(),
        )
    } else {
        let v = query::values(m, field, edits);
        (v.texts, v.of)
    };
    const _: () = assert!(NO_VALUE == NONE);
    let mut parts: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
    for p in 0..n {
        let rec = m.products[p as usize].rec;
        let other = m.flags(rec) & (flags::TYPE_OBJECT | flags::PROJECT) != 0
            || (m.flags(rec) & flags::SPATIAL != 0 && !m.is_a(rec, "IfcSpace"))
            || f.host[p as usize] != NONE;
        if other || has_parts[p as usize] || gone(p) {
            continue;
        }
        let value = std::iter::once(p)
            .chain(f.above(p))
            .map(|x| of[x as usize])
            .find(|&v| v != NONE);
        parts.entry(value.unwrap_or(NONE)).or_default().push(p);
    }
    let mut keys: Vec<u32> = parts.keys().copied().collect();
    keys.sort_unstable();
    keys.into_iter()
        .map(|k| Part {
            name: names.get(k as usize).cloned(),
            products: parts.remove(&k).unwrap(),
        })
        .collect()
}

/// A name for a file that no other file has, in `dir` or in `used`.
pub fn file_name(
    dir: &Path,
    stem: &str,
    part: Option<&str>,
    used: &mut FxHashSet<String>,
) -> PathBuf {
    let clean: String = part
        .unwrap_or("without value")
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .take(80)
        .collect();
    // (Windows drops spaces and dots at the end.)
    let clean = clean.trim().trim_end_matches('.').trim_end();
    let clean = if clean.is_empty() { "unnamed" } else { clean };
    let mut k = 1;
    loop {
        let name = match k {
            1 => format!("{stem} - {clean}.ifc"),
            k => format!("{stem} - {clean} ({k}).ifc"),
        };
        let path = dir.join(&name);
        if !path.exists() && used.insert(name.to_lowercase()) {
            return path;
        }
        k += 1;
    }
}

/// A file that was written.
#[derive(Debug, Clone)]
pub struct Saved {
    pub path: PathBuf,
    pub size: u64,
    pub warnings: Vec<String>,
}

/// Saves the chosen elements as a file. See [`keep_only`].
pub fn save(
    m: &Model,
    edits: &[Edit],
    chosen: &[u32],
    path: &Path,
    progress: &mut dyn FnMut(f32),
) -> Result<Saved, String> {
    let plan = plan(m, &keep_only(m, edits, chosen))?;
    save_as(m, &plan, path, progress)?;
    let size = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Saved {
        path: path.to_path_buf(),
        size: size.len(),
        warnings: plan.warnings,
    })
}

/// Saves a file for each part, some at the same time. The names are those of [`file_name`].
pub fn save_parts(
    m: &Model,
    edits: &[Edit],
    parts: &[Part],
    dir: &Path,
    stem: &str,
    progress: &(dyn Fn(f32) + Sync),
) -> Result<Vec<Saved>, String> {
    let mut used = FxHashSet::default();
    let paths: Vec<PathBuf> = parts
        .iter()
        .map(|p| file_name(dir, stem, p.name.as_deref(), &mut used))
        .collect();
    let (next, done) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let out: Mutex<Vec<Option<Saved>>> = Mutex::new(vec![None; parts.len()]);
    let failed: Mutex<Option<String>> = Mutex::new(None);
    std::thread::scope(|s| {
        for _ in 0..parts.len().min(4) {
            s.spawn(|| loop {
                let k = next.fetch_add(1, Ordering::Relaxed);
                if k >= parts.len() || failed.lock().unwrap().is_some() {
                    return;
                }
                match save(m, edits, &parts[k].products, &paths[k], &mut |_| {}) {
                    Ok(r) => out.lock().unwrap()[k] = Some(r),
                    Err(e) => *failed.lock().unwrap() = Some(e),
                }
                let d = done.fetch_add(1, Ordering::Relaxed) + 1;
                progress(d as f32 / parts.len() as f32);
            });
        }
    });
    if let Some(e) = failed.into_inner().unwrap() {
        return Err(e);
    }
    Ok(out.into_inner().unwrap().into_iter().flatten().collect())
}
