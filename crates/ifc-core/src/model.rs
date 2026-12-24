//! An opened IFC file: record index, schema, inverse references, products and the
//! spatial structure.

use crate::grow::{Origin, Stretch};
use crate::schema::Schema;
use crate::step::{self, for_each_ref, Rec, Value};
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

pub const NONE: u32 = u32::MAX;

pub enum Source {
    Mmap(memmap2::Mmap),
    Owned(Vec<u8>),
}

impl std::ops::Deref for Source {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Source::Mmap(m) => m,
            Source::Owned(v) => v,
        }
    }
}

/// Bit flags describing an entity type, precomputed per interned type.
pub mod flags {
    pub const ROOT: u16 = 1;
    pub const PRODUCT: u16 = 2;
    pub const TYPE_OBJECT: u16 = 4;
    pub const SPATIAL: u16 = 8;
    pub const RELATIONSHIP: u16 = 16;
    pub const PROPERTY_DEF: u16 = 32;
    /// Shared library data kept even when nothing references it any more (materials).
    pub const KEEP: u16 = 64;
    pub const PROJECT: u16 = 128;
}

/// A product (`IfcProduct` subtype) or type object (`IfcTypeObject` subtype) shown in the app.
#[derive(Debug, Clone)]
pub struct Product {
    pub rec: u32,
    pub class: u16,
    /// Index into [`Model::spatial`] of the containing spatial node, or [`NONE`].
    pub container: u32,
    pub guid: Box<str>,
    pub name: Box<str>,
    pub tag: Box<str>,
}

#[derive(Debug, Clone)]
pub struct SpatialNode {
    pub rec: u32,
    pub parent: u32,
    pub children: Vec<u32>,
    pub name: String,
    pub class: u16,
    /// Number of products contained in this node and its descendants.
    pub count: u32,
}

enum Lookup {
    Dense(Vec<u32>),
    Map(FxHashMap<u64, u32>),
}

/// What was read from a file, and the copies made since then (see [`crate::grow`]).
#[derive(Clone)]
pub struct Model {
    pub path: PathBuf,
    data: Arc<Source>,
    /// Text of the records that are not in the file.
    pub(crate) more: Vec<u8>,
    pub schema: &'static Schema,
    /// `FILE_SCHEMA` identifier as written in the file.
    pub schema_id: String,
    pub recs: Stretch<Rec>,
    pub ids: Stretch<u64>,
    lookup: Arc<Lookup>,
    pub(crate) more_ids: FxHashMap<u64, u32>,
    pub type_names: Vec<String>,
    /// Schema entity per interned type (None for unknown types).
    pub type_ent: Vec<Option<u16>>,
    pub type_flags: Vec<u16>,
    inv_off: Arc<Vec<u32>>,
    inv: Arc<Vec<u32>>,
    /// Records whose references are others than in the file.
    pub(crate) more_inv: FxHashMap<u32, Vec<u32>>,
    pub products: Vec<Product>,
    /// Of the last products, which are not in the file.
    pub(crate) origins: Vec<Origin>,
    /// How many edits that make copies are taken in.
    pub copied: usize,
    /// Record index → product index.
    pub product_of: FxHashMap<u32, u32>,
    pub guid_map: FxHashMap<Box<str>, u32>,
    pub spatial: Vec<SpatialNode>,
    pub spatial_of: FxHashMap<u32, u32>,
    pub load_seconds: f32,
    pub(crate) assemblies: std::sync::OnceLock<Arc<crate::assembly::Assemblies>>,
}

/// The flags of an entity type.
pub(crate) fn kinds(schema: &Schema, e: Option<u16>) -> u16 {
    const KINDS: [(&str, u16); 9] = [
        ("IfcRoot", flags::ROOT),
        ("IfcProduct", flags::PRODUCT),
        ("IfcTypeObject", flags::TYPE_OBJECT),
        ("IfcSpatialStructureElement", flags::SPATIAL),
        ("IfcSpatialElement", flags::SPATIAL),
        ("IfcProject", flags::SPATIAL | flags::PROJECT),
        ("IfcRelationship", flags::RELATIONSHIP),
        ("IfcPropertyDefinition", flags::PROPERTY_DEF),
        ("IfcMaterialDefinition", flags::KEEP),
    ];
    let Some(e) = e else { return 0 };
    let is = |a: &str| schema.entity(a).is_some_and(|a| schema.is_a(e, a));
    let mut f = KINDS.iter().filter(|k| is(k.0)).fold(0, |f, k| f | k.1);
    let name = &schema.def(e).name;
    if name.starts_with("IfcMaterial") && !name.ends_with("Usage") {
        f |= flags::KEEP;
    }
    f
}

/// Loading stages reported to the progress callback.
pub type Progress<'a> = &'a (dyn Fn(&str, f32) + Sync);

impl Model {
    /// Opens a file with memory mapping. The file must not be modified while open.
    pub fn open(path: &Path, progress: Progress) -> Result<Model, String> {
        let file = std::fs::File::open(path)
            .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        // SAFETY: the map is read-only; we document that the file must not change while open.
        let mmap =
            unsafe { memmap2::Mmap::map(&file) }.map_err(|e| format!("cannot map file: {e}"))?;
        Self::build(path.to_path_buf(), Source::Mmap(mmap), progress)
    }

    pub fn from_bytes(bytes: Vec<u8>) -> Result<Model, String> {
        Self::build(PathBuf::from("<memory>"), Source::Owned(bytes), &|_, _| {})
    }

    fn build(path: PathBuf, data: Source, progress: Progress) -> Result<Model, String> {
        let t0 = std::time::Instant::now();
        let ix = step::index(&data, &mut |f| progress("Reading file", f))?;
        let schema = Schema::for_identifier(&ix.schema_id);

        progress("Indexing", 0.0);
        let n = ix.recs.len();
        let max_id = ix.ids.iter().copied().max().unwrap_or(0);
        let lookup = if (max_id as u128) < (n as u128) * 4 + 1024 {
            let mut v = vec![NONE; max_id as usize + 1];
            for (i, &id) in ix.ids.iter().enumerate() {
                v[id as usize] = i as u32;
            }
            Lookup::Dense(v)
        } else {
            Lookup::Map(
                ix.ids
                    .iter()
                    .enumerate()
                    .map(|(i, &id)| (id, i as u32))
                    .collect(),
            )
        };

        let type_ent: Vec<Option<u16>> = ix.type_names.iter().map(|t| schema.entity(t)).collect();
        let type_flags = type_ent.iter().map(|&e| kinds(schema, e)).collect();

        let mut model = Model {
            path,
            data: Arc::new(data),
            more: Vec::new(),
            schema,
            schema_id: ix.schema_id,
            recs: Stretch::new(ix.recs),
            ids: Stretch::new(ix.ids),
            lookup: Arc::new(lookup),
            more_ids: FxHashMap::default(),
            type_names: ix.type_names,
            type_ent,
            type_flags,
            inv_off: Default::default(),
            inv: Default::default(),
            more_inv: FxHashMap::default(),
            products: Vec::new(),
            origins: Vec::new(),
            copied: 0,
            product_of: FxHashMap::default(),
            guid_map: FxHashMap::default(),
            spatial: Vec::new(),
            spatial_of: FxHashMap::default(),
            load_seconds: 0.0,
            assemblies: Default::default(),
        };

        progress("Linking references", 0.0);
        model.build_inverse();
        progress("Reading elements", 0.0);
        model.build_products();
        progress("Building spatial structure", 0.0);
        model.build_spatial();
        model.load_seconds = t0.elapsed().as_secs_f32();
        progress("Done", 1.0);
        Ok(model)
    }

    /// Which elements are parts of which; worked out the first time.
    pub fn assemblies(&self) -> &crate::assembly::Assemblies {
        self.assemblies
            .get_or_init(|| Arc::new(crate::assembly::Assemblies::new(self)))
    }

    // ----- basic access ----------------------------------------------------------------------

    /// The file as it was read.
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    fn bytes(&self, from: u64, to: u64) -> &[u8] {
        match from.checked_sub(self.data.len() as u64) {
            None => &self.data[from as usize..to as usize],
            Some(at) => &self.more[at as usize..(at + to - from) as usize],
        }
    }

    pub fn len(&self) -> usize {
        self.recs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.recs.is_empty()
    }

    pub fn id(&self, idx: u32) -> u64 {
        self.ids[idx as usize]
    }

    pub fn idx_of(&self, id: u64) -> Option<u32> {
        let known = match &*self.lookup {
            Lookup::Dense(v) => v.get(id as usize).copied().filter(|&i| i != NONE),
            Lookup::Map(m) => m.get(&id).copied(),
        };
        known.or_else(|| self.more_ids.get(&id).copied())
    }

    /// Full record text `#id=TYPE(...);`.
    pub fn rec_bytes(&self, idx: u32) -> &[u8] {
        let r = self.recs[idx as usize];
        self.bytes(r.start, r.start + r.len as u64)
    }

    /// Parameter list text, from `(` up to (not including) the closing `;`.
    pub fn params_bytes(&self, idx: u32) -> &[u8] {
        let r = self.recs[idx as usize];
        self.bytes(r.start + r.pofs as u64, r.start + r.len as u64 - 1)
    }

    pub fn params(&self, idx: u32) -> Result<Vec<Value>, String> {
        step::parse_params(self.params_bytes(idx)).map_err(|e| format!("#{}: {e}", self.id(idx)))
    }

    /// Uppercase type name as in the file, e.g. `IFCWALL`.
    pub fn type_name(&self, idx: u32) -> &str {
        &self.type_names[self.recs[idx as usize].ty as usize]
    }

    /// CamelCase class name from the schema (`IfcWall`), or the file's name if unknown.
    pub fn class_name(&self, ty: u16) -> &str {
        match self.type_ent[ty as usize] {
            Some(e) => &self.schema.def(e).name,
            None => &self.type_names[ty as usize],
        }
    }

    pub fn flags(&self, idx: u32) -> u16 {
        self.type_flags[self.recs[idx as usize].ty as usize]
    }

    pub fn entity(&self, idx: u32) -> Option<u16> {
        self.type_ent[self.recs[idx as usize].ty as usize]
    }

    /// True if the record is an instance of `class` or one of its subtypes.
    pub fn is_a(&self, idx: u32, class: &str) -> bool {
        self.entity(idx)
            .is_some_and(|e| self.schema.is_a_name(e, class))
    }

    pub fn attr_index(&self, idx: u32, attr: &str) -> Option<usize> {
        self.entity(idx)
            .and_then(|e| self.schema.attr_index(e, attr))
    }

    pub fn attr(&self, idx: u32, attr: &str) -> Option<Value> {
        let i = self.attr_index(idx, attr)?;
        self.params(idx).ok()?.into_iter().nth(i)
    }

    /// Records that reference `idx` (one entry per reference).
    pub fn referrers(&self, idx: u32) -> &[u32] {
        if !self.more_inv.is_empty() {
            if let Some(l) = self.more_inv.get(&idx) {
                return l;
            }
        }
        let i = idx as usize;
        if i + 1 >= self.inv_off.len() {
            return &[];
        }
        &self.inv[self.inv_off[i] as usize..self.inv_off[i + 1] as usize]
    }

    /// Records referenced by `idx` (one entry per reference, missing ids skipped).
    pub fn refs(&self, idx: u32) -> Vec<u32> {
        let mut out = Vec::new();
        for_each_ref(self.params_bytes(idx), |id| {
            if let Some(t) = self.idx_of(id) {
                out.push(t);
            }
        });
        out
    }

    pub fn product_by_guid(&self, guid: &str) -> Option<u32> {
        self.guid_map.get(guid.trim()).copied()
    }

    /// Number of references to ids that do not exist in the file.
    pub fn count_dangling_refs(&self) -> usize {
        (0..self.len() as u32)
            .into_par_iter()
            .map(|i| {
                let mut c = 0;
                for_each_ref(self.params_bytes(i), |id| {
                    if self.idx_of(id).is_none() {
                        c += 1;
                    }
                });
                c
            })
            .sum()
    }

    // ----- derived data ----------------------------------------------------------------------

    fn build_inverse(&mut self) {
        let n = self.len();
        let counts: Vec<AtomicU32> = (0..n).map(|_| AtomicU32::new(0)).collect();
        (0..n as u32).into_par_iter().for_each(|i| {
            for_each_ref(self.params_bytes(i), |id| {
                if let Some(t) = self.idx_of(id) {
                    counts[t as usize].fetch_add(1, Ordering::Relaxed);
                }
            });
        });
        let mut off = Vec::with_capacity(n + 1);
        let mut total: u64 = 0;
        off.push(0u32);
        for c in &counts {
            total += c.load(Ordering::Relaxed) as u64;
            off.push(u32::try_from(total).expect("more than 4 billion references"));
        }
        let cursor: Vec<AtomicU32> = off[..n].iter().map(|&o| AtomicU32::new(o)).collect();
        let mut inv = vec![0u32; total as usize];
        struct Ptr(*mut u32);
        unsafe impl Sync for Ptr {}
        let ptr = Ptr(inv.as_mut_ptr());
        let ptr = &ptr;
        (0..n as u32).into_par_iter().for_each(|i| {
            for_each_ref(self.params_bytes(i), |id| {
                if let Some(t) = self.idx_of(id) {
                    let slot = cursor[t as usize].fetch_add(1, Ordering::Relaxed);
                    // SAFETY: each slot index is handed out exactly once by fetch_add and lies
                    // within [off[t], off[t+1]) because the counts match the first pass.
                    unsafe { *ptr.0.add(slot as usize) = i };
                }
            });
        });
        self.inv_off = Arc::new(off);
        self.inv = Arc::new(inv);
    }

    pub(crate) fn product(&self, rec: u32) -> Product {
        let params = self.params(rec).unwrap_or_default();
        let get = |name: &str| -> Box<str> {
            self.attr_index(rec, name)
                .and_then(|i| params.get(i))
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .into_boxed_str()
        };
        Product {
            rec,
            class: self.recs[rec as usize].ty,
            container: NONE,
            guid: get("GlobalId"),
            name: get("Name"),
            tag: get("Tag"),
        }
    }

    fn build_products(&mut self) {
        let wanted = flags::PRODUCT | flags::TYPE_OBJECT | flags::PROJECT;
        let recs: Vec<u32> = (0..self.len() as u32)
            .filter(|&i| self.flags(i) & wanted != 0)
            .collect();
        let products: Vec<Product> = recs.par_iter().map(|&rec| self.product(rec)).collect();
        self.product_of = products
            .iter()
            .enumerate()
            .map(|(i, p)| (p.rec, i as u32))
            .collect();
        self.guid_map = products
            .iter()
            .enumerate()
            .map(|(i, p)| (p.guid.clone(), i as u32))
            .collect();
        self.products = products;
    }

    /// Indices of records whose type is `class` (exact, not subtypes).
    fn records_of_type(&self, class: &str) -> Vec<u32> {
        let Some(ty) = self.type_names.iter().position(|t| t == class) else {
            return Vec::new();
        };
        (0..self.len() as u32)
            .filter(|&i| self.recs[i as usize].ty as usize == ty)
            .collect()
    }

    /// For each relationship record of `class`, yields (relating, related) record pairs.
    pub(crate) fn relation_pairs(
        &self,
        class: &str,
        relating: &str,
        related: &str,
    ) -> Vec<(u32, u32)> {
        let recs = self.records_of_type(class);
        recs.par_iter()
            .flat_map_iter(|&r| {
                let mut out = Vec::new();
                if let (Some(a), Some(b), Ok(p)) = (
                    self.attr_index(r, relating),
                    self.attr_index(r, related),
                    self.params(r),
                ) {
                    let parent = p
                        .get(a)
                        .and_then(|v| v.as_ref_id())
                        .and_then(|id| self.idx_of(id));
                    if let Some(parent) = parent {
                        let kids: Vec<&Value> = match p.get(b) {
                            Some(Value::List(l)) => l.iter().collect(),
                            Some(v) => vec![v],
                            None => vec![],
                        };
                        for k in kids {
                            if let Some(c) = k.as_ref_id().and_then(|id| self.idx_of(id)) {
                                out.push((parent, c));
                            }
                        }
                    }
                }
                out
            })
            .collect()
    }

    fn build_spatial(&mut self) {
        let mut contained: FxHashMap<u32, u32> = FxHashMap::default();
        for (s, e) in self.relation_pairs(
            "IFCRELCONTAINEDINSPATIALSTRUCTURE",
            "RelatingStructure",
            "RelatedElements",
        ) {
            contained.insert(e, s);
        }
        let mut parent: FxHashMap<u32, u32> = FxHashMap::default();
        for cls in ["IFCRELAGGREGATES", "IFCRELNESTS"] {
            for (p, c) in self.relation_pairs(cls, "RelatingObject", "RelatedObjects") {
                parent.entry(c).or_insert(p);
            }
        }
        for (h, o) in self.relation_pairs(
            "IFCRELVOIDSELEMENT",
            "RelatingBuildingElement",
            "RelatedOpeningElement",
        ) {
            parent.entry(o).or_insert(h);
        }

        // Spatial nodes.
        let node_recs: Vec<u32> = self
            .products
            .iter()
            .map(|p| p.rec)
            .filter(|&r| self.flags(r) & flags::SPATIAL != 0)
            .collect();
        let mut nodes: Vec<SpatialNode> = node_recs
            .iter()
            .map(|&rec| {
                let p = &self.products[self.product_of[&rec] as usize];
                SpatialNode {
                    rec,
                    parent: NONE,
                    children: Vec::new(),
                    name: p.name.to_string(),
                    class: p.class,
                    count: 0,
                }
            })
            .collect();
        let spatial_of: FxHashMap<u32, u32> = node_recs
            .iter()
            .enumerate()
            .map(|(i, &r)| (r, i as u32))
            .collect();
        for i in 0..nodes.len() {
            let rec = nodes[i].rec;
            let up = parent.get(&rec).or_else(|| contained.get(&rec));
            if let Some(&pn) = up.and_then(|p| spatial_of.get(p)) {
                if pn as usize != i {
                    nodes[i].parent = pn;
                    nodes[pn as usize].children.push(i as u32);
                }
            }
        }

        // Container of each product: direct containment, else walk up aggregation.
        let resolve = |rec: u32| -> u32 {
            let mut x = rec;
            for _ in 0..64 {
                if x != rec {
                    if let Some(&n) = spatial_of.get(&x) {
                        return n;
                    }
                }
                if let Some(&s) = contained.get(&x) {
                    return spatial_of.get(&s).copied().unwrap_or(NONE);
                }
                match parent.get(&x) {
                    Some(&p) => x = p,
                    None => return NONE,
                }
            }
            NONE
        };
        let containers: Vec<u32> = self.products.par_iter().map(|p| resolve(p.rec)).collect();
        for (p, c) in self.products.iter_mut().zip(containers) {
            p.container = c;
        }

        // Counts per node including descendants (skip the nodes themselves).
        for p in &self.products {
            if spatial_of.contains_key(&p.rec) {
                continue;
            }
            let mut c = p.container;
            let mut guard = 0;
            while c != NONE && guard < 64 {
                nodes[c as usize].count += 1;
                c = nodes[c as usize].parent;
                guard += 1;
            }
        }
        self.spatial = nodes;
        self.spatial_of = spatial_of;
    }

    /// Root spatial nodes (normally the project).
    pub fn spatial_roots(&self) -> Vec<u32> {
        (0..self.spatial.len() as u32)
            .filter(|&i| self.spatial[i as usize].parent == NONE)
            .collect()
    }

    /// True if spatial node `node` is `ancestor` or below it.
    pub fn node_within(&self, mut node: u32, ancestor: u32) -> bool {
        let mut guard = 0;
        while node != NONE && guard < 64 {
            if node == ancestor {
                return true;
            }
            node = self.spatial[node as usize].parent;
            guard += 1;
        }
        false
    }

    // ----- properties ------------------------------------------------------------------------

    /// Property sets and quantity sets of an element, including those inherited from its type.
    pub fn property_sets(&self, idx: u32) -> Vec<PropertySet> {
        let mut out = Vec::new();
        let mut defs: Vec<(u32, bool)> = Vec::new();
        for &r in self.referrers(idx) {
            match self.type_name(r) {
                "IFCRELDEFINESBYPROPERTIES" => {
                    if let Some(d) = self.attr(r, "RelatingPropertyDefinition") {
                        let ids = step::ref_ids(&d);
                        defs.extend(
                            ids.into_iter()
                                .filter_map(|id| self.idx_of(id))
                                .map(|i| (i, false)),
                        );
                    }
                }
                "IFCRELDEFINESBYTYPE" => {
                    let ty = self
                        .attr(r, "RelatingType")
                        .and_then(|v| v.as_ref_id())
                        .and_then(|id| self.idx_of(id));
                    if let Some(ty) = ty {
                        if ty != idx {
                            if let Some(Value::List(l)) = self.attr(ty, "HasPropertySets") {
                                defs.extend(
                                    l.iter()
                                        .filter_map(|v| v.as_ref_id())
                                        .filter_map(|id| self.idx_of(id))
                                        .map(|i| (i, true)),
                                );
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        if self.flags(idx) & flags::TYPE_OBJECT != 0 {
            if let Some(Value::List(l)) = self.attr(idx, "HasPropertySets") {
                defs.extend(
                    l.iter()
                        .filter_map(|v| v.as_ref_id())
                        .filter_map(|id| self.idx_of(id))
                        .map(|i| (i, false)),
                );
            }
        }
        out.extend(
            defs.into_iter()
                .filter_map(|(d, from_type)| self.property_set(d, from_type)),
        );
        out
    }

    /// One property set or quantity set.
    pub(crate) fn property_set(&self, d: u32, from_type: bool) -> Option<PropertySet> {
        let p = self.params(d).ok()?;
        let name = self
            .attr_index(d, "Name")
            .and_then(|i| p.get(i))
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let list = self
            .attr_index(d, "HasProperties")
            .or_else(|| self.attr_index(d, "Quantities"))
            .and_then(|i| p.get(i))
            .and_then(|v| v.as_list().map(|l| l.to_vec()))
            .unwrap_or_default();
        let mut props = Vec::new();
        for v in list {
            let Some(pi) = v.as_ref_id().and_then(|id| self.idx_of(id)) else {
                continue;
            };
            let Ok(pp) = self.params(pi) else { continue };
            let pname = pp.first().and_then(|v| v.as_str()).unwrap_or_default();
            let val = self.property_value_text(pi, &pp);
            props.push(Prop {
                rec: pi,
                name: pname,
                value: val,
                edited: false,
                new: None,
            });
        }
        Some(PropertySet {
            rec: d,
            name,
            class: self.class_name(self.recs[d as usize].ty).to_string(),
            from_type,
            props,
        })
    }

    pub(crate) fn property_value_text(&self, idx: u32, p: &[Value]) -> String {
        let pick = |names: &[&str]| -> Option<String> {
            for n in names {
                if let Some(v) = self.attr_index(idx, n).and_then(|i| p.get(i)) {
                    // (A list of one choice reads as that choice.)
                    let v = match v {
                        Value::List(l) if l.len() == 1 => &l[0],
                        v => v,
                    };
                    if *v != Value::Null {
                        return Some(v.display());
                    }
                }
            }
            None
        };
        pick(&[
            "NominalValue",
            "EnumerationValues",
            "ListValues",
            "LengthValue",
            "AreaValue",
            "VolumeValue",
            "CountValue",
            "WeightValue",
            "TimeValue",
            "NumberValue",
        ])
        .unwrap_or_else(|| match self.type_name(idx) {
            "IFCPROPERTYSINGLEVALUE" | "IFCPROPERTYENUMERATEDVALUE" => String::new(),
            _ => self.class_name(self.recs[idx as usize].ty).to_string(),
        })
    }
}

#[derive(Debug, Clone)]
pub struct PropertySet {
    pub rec: u32,
    pub name: String,
    pub class: String,
    pub from_type: bool,
    pub props: Vec<Prop>,
}

#[derive(Debug, Clone)]
pub struct Prop {
    pub rec: u32,
    pub name: String,
    pub value: String,
    /// The value comes from an edit that is not saved yet.
    pub edited: bool,
    /// A property that is not in the file yet (`rec` is [`NONE`]).
    pub new: Option<crate::props::NewProp>,
}
