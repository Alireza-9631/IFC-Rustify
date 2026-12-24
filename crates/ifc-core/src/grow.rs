//! Elements that are added to an open model in memory: copies get records and products of their
//! own after those of the file, so that everything treats them like any other element.
//!
//! What was read stays as it is and is shared between the states of a model. Numbers of records
//! and products stay valid when a model grows.

use crate::edit::SavePlan;
use crate::model::{Model, Product, NONE};
use crate::step::{for_each_ref, write_list, Rec, Value};
use rustc_hash::FxHashMap;
use std::sync::Arc;

/// A long list that is shared, with changes and additions.
#[derive(Clone)]
pub struct Stretch<T> {
    base: Arc<Vec<T>>,
    changed: FxHashMap<u32, T>,
    more: Vec<T>,
}

impl<T: Copy> Stretch<T> {
    pub(crate) fn new(base: Vec<T>) -> Stretch<T> {
        Stretch {
            base: Arc::new(base),
            changed: FxHashMap::default(),
            more: Vec::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.base.len() + self.more.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// As it was read.
    pub(crate) fn base(&self) -> &[T] {
        &self.base
    }

    pub(crate) fn is_changed(&self, i: u32) -> bool {
        self.changed.contains_key(&i)
    }

    pub(crate) fn set(&mut self, i: u32, x: T) {
        match (i as usize).checked_sub(self.base.len()) {
            Some(k) => self.more[k] = x,
            None => {
                self.changed.insert(i, x);
            }
        }
    }

    pub(crate) fn push(&mut self, x: T) {
        self.more.push(x);
    }

    pub fn iter(&self) -> impl Iterator<Item = &T> + '_ {
        (0..self.len()).map(|i| &self[i])
    }
}

impl<T: Copy> std::ops::Index<usize> for Stretch<T> {
    type Output = T;

    #[inline]
    fn index(&self, i: usize) -> &T {
        match self.base.get(i) {
            Some(x) if self.changed.is_empty() => x,
            Some(x) => self.changed.get(&(i as u32)).unwrap_or(x),
            None => &self.more[i - self.base.len()],
        }
    }
}

/// Where an element that was added comes from.
#[derive(Clone, Copy, Debug)]
pub struct Origin {
    /// The product it is a copy of, maybe a copy itself.
    pub from: u32,
    /// The one in the file, and the way from its place there.
    pub root: u32,
    pub way: glam::DAffine3,
}

impl Model {
    /// How many records and products the file has, without copies.
    pub fn in_file(&self) -> (usize, usize) {
        (
            self.recs.base().len(),
            self.products.len() - self.origins.len(),
        )
    }

    /// Where a product that is not in the file comes from.
    pub fn origin(&self, product: u32) -> Option<&Origin> {
        let k = (product as usize).checked_sub(self.in_file().1)?;
        self.origins.get(k)
    }

    /// Takes changed and new records in. `copies`: the products that new ones are made from by
    /// the id of the new one, and how these are moved.
    pub(crate) fn grow(&mut self, plan: SavePlan, copies: &FxHashMap<u64, (u32, glam::DAffine3)>) {
        let mut patched: Vec<(u32, Vec<Value>)> = plan.patched.into_iter().collect();
        patched.sort_unstable_by_key(|x| x.0);
        let mut links: Vec<(u32, u32, i32)> = Vec::new();
        let first = self.len() as u32;
        for a in &plan.added {
            let ty = self.type_of(&a.class);
            let rec = self.text(a.id, ty, &a.params);
            self.more_ids.insert(a.id, self.recs.len() as u32);
            self.recs.push(rec);
            self.ids.push(a.id);
        }
        for (r, params) in patched {
            links.extend(self.refs(r).into_iter().map(|t| (t, r, -1)));
            let ty = self.recs[r as usize].ty;
            let rec = self.text(self.id(r), ty, &params);
            self.recs.set(r, rec);
            links.extend(self.refs(r).into_iter().map(|t| (t, r, 1)));
        }
        for r in first..self.len() as u32 {
            links.extend(self.refs(r).into_iter().map(|t| (t, r, 1)));
        }
        self.link(links);
        for r in first..self.len() as u32 {
            let Some(&(from, by)) = copies.get(&self.id(r)) else {
                continue;
            };
            let p = self.products.len() as u32;
            let mut new = self.product(r);
            new.container = self.products[from as usize].container;
            let (root, way) = self
                .origin(from)
                .map_or((from, by), |o| (o.root, by * o.way));
            self.count(&new);
            self.product_of.insert(r, p);
            self.guid_map.insert(new.guid.clone(), p);
            self.products.push(new);
            self.origins.push(Origin { from, root, way });
        }
        self.assemblies = Default::default();
    }

    /// Writes a record after the others.
    fn text(&mut self, id: u64, ty: u16, params: &[Value]) -> Rec {
        let at = self.more.len();
        self.more.extend_from_slice(format!("#{id}=").as_bytes());
        self.more
            .extend_from_slice(self.type_names[ty as usize].as_bytes());
        let pofs = (self.more.len() - at) as u16;
        write_list(params, &mut self.more);
        self.more.push(b';');
        Rec {
            start: (self.data().len() + at) as u64,
            len: (self.more.len() - at) as u32,
            ty,
            pofs,
        }
    }

    fn type_of(&mut self, class: &str) -> u16 {
        if let Some(k) = self.type_names.iter().position(|t| t == class) {
            return k as u16;
        }
        let e = self.schema.entity(class);
        self.type_names.push(class.to_string());
        self.type_ent.push(e);
        self.type_flags.push(crate::model::kinds(self.schema, e));
        self.type_names.len() as u16 - 1
    }

    /// References that come (1) or go (-1): the record they are to, and the one they are in.
    fn link(&mut self, mut links: Vec<(u32, u32, i32)>) {
        links.sort_unstable();
        for of in links.chunk_by(|a, b| (a.0, a.1) == (b.0, b.1)) {
            let (to, from) = (of[0].0, of[0].1);
            let change: i32 = of.iter().map(|x| x.2).sum();
            if change == 0 {
                continue;
            }
            if !self.more_inv.contains_key(&to) {
                let now = self.referrers(to).to_vec();
                self.more_inv.insert(to, now);
            }
            let list = self.more_inv.get_mut(&to).unwrap();
            for _ in 0..change {
                list.push(from);
            }
            for _ in change..0 {
                if let Some(k) = list.iter().position(|&x| x == from) {
                    list.remove(k);
                }
            }
        }
    }

    /// One more element in a storey and all that it is in.
    fn count(&mut self, p: &Product) {
        let (mut c, mut guard) = (p.container, 0);
        while c != NONE && guard < 64 {
            let node = &mut self.spatial[c as usize];
            node.count += 1;
            c = node.parent;
            guard += 1;
        }
    }

    /// References of a record as they are written, for tests.
    #[doc(hidden)]
    pub fn inverse_is_right(&self) -> bool {
        let mut all: Vec<Vec<u32>> = vec![Vec::new(); self.len()];
        for r in 0..self.len() as u32 {
            for_each_ref(self.params_bytes(r), |id| {
                if let Some(t) = self.idx_of(id) {
                    all[t as usize].push(r);
                }
            });
        }
        all.iter().enumerate().all(|(t, list)| {
            let mut is = self.referrers(t as u32).to_vec();
            is.sort_unstable();
            is == *list
        })
    }
}
