//! Assemblies: elements that are made of other elements.

use crate::model::{flags, Model, NONE};
use rustc_hash::FxHashSet;

/// The elements (product indices) that belong together.
#[derive(Default)]
pub struct Assemblies {
    /// The group of each product, or [`NONE`].
    group: Vec<u32>,
    /// Where each group starts in `members`, and the end of the last one.
    from: Vec<u32>,
    /// The outermost assembly of each group first, then all that is in it.
    members: Vec<u32>,
    /// Is it made of parts?
    whole: Vec<bool>,
}

impl Assemblies {
    pub fn new(m: &Model) -> Assemblies {
        let n = m.products.len();
        let mut up = vec![NONE; n];
        let mut whole = vec![false; n];
        // (Ports are nested in the element they are on. They are no parts.)
        let no_part = |rec: u32| {
            let t = m.type_name(rec);
            t == "IFCPORT" || t == "IFCDISTRIBUTIONPORT"
        };
        for class in ["IFCRELAGGREGATES", "IFCRELNESTS"] {
            for (a, b) in m.relation_pairs(class, "RelatingObject", "RelatedObjects") {
                if (m.flags(a) | m.flags(b)) & (flags::SPATIAL | flags::TYPE_OBJECT) != 0
                    || no_part(b)
                {
                    continue;
                }
                if let (Some(&a), Some(&b)) = (m.product_of.get(&a), m.product_of.get(&b)) {
                    if a != b && up[b as usize] == NONE {
                        up[b as usize] = a;
                        whole[a as usize] = true;
                    }
                }
            }
        }
        let mut pairs: Vec<(u32, bool, u32)> = Vec::new();
        for p in 0..n as u32 {
            if up[p as usize] == NONE && !whole[p as usize] {
                continue;
            }
            // (Wrong files have circles: these belong to no assembly.)
            let mut top = p;
            let mut seen = FxHashSet::default();
            while top != NONE && up[top as usize] != NONE {
                top = if seen.insert(top) {
                    up[top as usize]
                } else {
                    NONE
                };
            }
            if top != NONE {
                pairs.push((top, top != p, p));
            }
        }
        pairs.sort_unstable();
        let mut out = Assemblies {
            group: vec![NONE; n],
            from: vec![0],
            members: pairs.iter().map(|x| x.2).collect(),
            whole,
        };
        for (g, same) in pairs.chunk_by(|a, b| a.0 == b.0).enumerate() {
            for &(_, _, p) in same {
                out.group[p as usize] = g as u32;
            }
            out.from.push(out.from[g] + same.len() as u32);
        }
        out
    }

    /// How many assemblies there are; those in others don't count.
    pub fn count(&self) -> usize {
        self.from.len().saturating_sub(1)
    }

    /// All that belongs together with `p`, the outermost assembly first. Empty if `p` is in no
    /// assembly.
    pub fn with(&self, p: u32) -> &[u32] {
        match self.group.get(p as usize) {
            None | Some(&NONE) => &[],
            Some(&g) => {
                let g = g as usize;
                &self.members[self.from[g] as usize..self.from[g + 1] as usize]
            }
        }
    }

    /// The outermost assembly that `p` is or is in.
    pub fn top(&self, p: u32) -> Option<u32> {
        self.with(p).first().copied()
    }

    /// Is it an assembly, made of parts?
    pub fn is_whole(&self, p: u32) -> bool {
        self.whole.get(p as usize).is_some_and(|&w| w)
    }
}
