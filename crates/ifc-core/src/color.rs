//! Changing the colour of elements.
//!
//! In IFC a colour belongs to the items of a shape (IfcStyledItem), and equal parts often share
//! their items. Where elements that are not chosen use an item too, the chosen ones get a copy of
//! that one record (what it refers to stays shared), so the others keep their colour.

use crate::edit::{Added, Edit, SavePlan};
use crate::geometry::{items_of, shape_of};
use crate::model::Model;
use crate::step::Value;
use rustc_hash::FxHashMap;

/// A colour as in [`crate::geometry::Geometry::product_colors`]. `transparency`: 0 to 1.
pub fn pack(rgb: [u8; 3], transparency: f64) -> u32 {
    let clear = (transparency.clamp(0.0, 1.0) * 254.0).round() as u32;
    rgb[0] as u32 | (rgb[1] as u32) << 8 | (rgb[2] as u32) << 16 | clear << 24
}

/// Those of the elements (record indices) that have a shape to colour. Assemblies, storeys and
/// the like don't.
pub fn colorable(m: &Model, targets: &[u32]) -> Vec<u32> {
    let has_shape = |&&t: &&u32| shape_of(m, t).is_some();
    targets.iter().filter(has_shape).copied().collect()
}

/// The colour each element gets.
pub fn new_colors(edits: &[Edit]) -> FxHashMap<u32, u32> {
    let mut out = FxHashMap::default();
    for e in edits {
        if let Edit::SetColor { targets, color } = e {
            out.extend(targets.iter().map(|&t| (t, *color)));
        }
    }
    out
}

pub(crate) fn apply(m: &Model, edits: &[Edit], plan: &mut SavePlan) -> Result<(), String> {
    let mut colors = new_colors(edits);
    colors.retain(|&t, _| !plan.deleted[t as usize]);
    if colors.is_empty() {
        return Ok(());
    }
    let next = m.ids.iter().copied().max().unwrap_or(0) + 1;
    let next = plan.added.iter().fold(next, |n, a| n.max(a.id + 1));
    let mut order: Vec<(u32, u32)> = colors.iter().map(|(&t, &c)| (t, c)).collect();
    order.sort_unstable();
    let mut p = Painter {
        m,
        plan,
        next,
        colors,
        styles: FxHashMap::default(),
        done: FxHashMap::default(),
        alone: FxHashMap::default(),
    };
    for (t, color) in order {
        let Some([shape, rep]) = shape_of(m, t) else {
            continue;
        };
        let new_rep = p.representation(rep, color)?;
        let new_shape = p.with(shape, color, "Representations", &[(rep, new_rep)])?;
        if new_shape != m.id(shape) {
            p.replace(t, "Representation", &[(shape, new_shape)])?;
        }
        p.plan.colors_changed += 1;
    }
    Ok(())
}

struct Painter<'a, 'p> {
    m: &'a Model,
    plan: &'p mut SavePlan,
    next: u64,
    colors: FxHashMap<u32, u32>,
    styles: FxHashMap<u32, Value>,
    /// (Record, colour) → the id of the record to use in that colour.
    done: FxHashMap<(u32, u32), u64>,
    /// The one colour of all elements that use a record; None if there are several, or none.
    alone: FxHashMap<u32, Option<u32>>,
}

impl Painter<'_, '_> {
    fn add(&mut self, class: &str, params: Vec<Value>) -> u64 {
        self.next += 1;
        self.plan.added.push(Added {
            id: self.next - 1,
            class: class.into(),
            params,
        });
        self.next - 1
    }

    /// Parameters with the changes so far.
    fn params(&self, r: u32) -> Result<Vec<Value>, String> {
        match self.plan.patched.get(&r) {
            Some(p) => Ok(p.clone()),
            None => self.m.params(r),
        }
    }

    /// Is a record (shape, representation or item) used only by elements that get this colour?
    fn only(&mut self, r: u32, color: u32) -> bool {
        self.color_of(r, 0) == Some(color)
    }

    fn color_of(&mut self, r: u32, depth: u32) -> Option<u32> {
        if let Some(&c) = self.alone.get(&r) {
            return c;
        }
        let m = self.m;
        let mut all: Option<u32> = None;
        let mut same = depth < 4;
        for &u in m.referrers(r) {
            if !same {
                break;
            }
            let class = m.type_name(u);
            if self.plan.deleted[u as usize]
                || class == "IFCSTYLEDITEM"
                || class == "IFCSHAPEASPECT"
                || class.starts_with("IFCPRESENTATIONLAYER")
            {
                continue;
            }
            let c = match class {
                "IFCSHAPEREPRESENTATION" | "IFCPRODUCTDEFINITIONSHAPE" => {
                    self.color_of(u, depth + 1)
                }
                _ => self.colors.get(&u).copied(),
            };
            same = c.is_some() && (all.is_none() || all == c);
            all = c;
        }
        let out = all.filter(|_| same);
        self.alone.insert(r, out);
        out
    }

    /// The representation to use for a colour, with its items in that colour.
    fn representation(&mut self, rep: u32, color: u32) -> Result<u64, String> {
        if let Some(&id) = self.done.get(&(rep, color)) {
            return Ok(id);
        }
        let mut items = Vec::new();
        for item in items_of(self.m, rep) {
            if !self.plan.deleted[item as usize] {
                items.push((item, self.item(item, color)?));
            }
        }
        self.with(rep, color, "Items", &items)
    }

    /// An item in a colour: itself, or a copy when others use it too.
    fn item(&mut self, item: u32, color: u32) -> Result<u64, String> {
        if let Some(&id) = self.done.get(&(item, color)) {
            return Ok(id);
        }
        let m = self.m;
        let style = Value::List(vec![self.style(color)]);
        let id = if self.only(item, color) {
            // An item has one styled item at most: change that, if there is one.
            let old = m.referrers(item).iter().copied().find(|&r| {
                m.type_name(r) == "IFCSTYLEDITEM"
                    && m.attr(r, "Item").and_then(|v| v.as_ref_id()) == Some(m.id(item))
            });
            match old.and_then(|r| Some((r, m.attr_index(r, "Styles")?))) {
                Some((r, k)) => {
                    let mut p = self.params(r)?;
                    if let Some(v) = p.get_mut(k) {
                        *v = style;
                    }
                    self.plan.patched.insert(r, p);
                }
                None => {
                    let p = vec![Value::Ref(m.id(item)), style, Value::Null];
                    self.add("IFCSTYLEDITEM", p);
                }
            }
            m.id(item)
        } else {
            let id = self.copy(item)?;
            self.add("IFCSTYLEDITEM", vec![Value::Ref(id), style, Value::Null]);
            id
        };
        self.done.insert((item, color), id);
        Ok(id)
    }

    /// A new record with the same content, on the same layers.
    fn copy(&mut self, r: u32) -> Result<u64, String> {
        let m = self.m;
        let p = self.params(r)?;
        let id = self.add(m.type_name(r), p);
        for &l in m.referrers(r) {
            if self.plan.deleted[l as usize] || !m.type_name(l).starts_with("IFCPRESENTATIONLAYER")
            {
                continue;
            }
            if let Some(k) = m.attr_index(l, "AssignedItems") {
                let mut p = match self.plan.patched.remove(&l) {
                    Some(p) => p,
                    None => m.params(l)?,
                };
                if let Some(Value::List(l)) = p.get_mut(k) {
                    l.push(Value::Ref(id));
                }
                self.plan.patched.insert(l, p);
            }
        }
        Ok(id)
    }

    /// A record in which some references of a list are replaced: itself, or a copy when others
    /// use it too.
    fn with(
        &mut self,
        r: u32,
        color: u32,
        attr: &str,
        changes: &[(u32, u64)],
    ) -> Result<u64, String> {
        if let Some(&id) = self.done.get(&(r, color)) {
            return Ok(id);
        }
        let changed = changes.iter().any(|&(old, new)| self.m.id(old) != new);
        let id = if !changed {
            self.m.id(r)
        } else if self.only(r, color) {
            self.replace(r, attr, changes)?;
            self.m.id(r)
        } else {
            let id = self.copy(r)?;
            let k = self.m.attr_index(r, attr);
            let added = self.plan.added.last_mut().unwrap();
            if let Some(v) = k.and_then(|k| added.params.get_mut(k)) {
                swap(self.m, v, changes);
            }
            id
        };
        self.done.insert((r, color), id);
        Ok(id)
    }

    fn replace(&mut self, r: u32, attr: &str, changes: &[(u32, u64)]) -> Result<(), String> {
        let mut p = self.params(r)?;
        if let Some(v) = self.m.attr_index(r, attr).and_then(|k| p.get_mut(k)) {
            swap(self.m, v, changes);
        }
        self.plan.patched.insert(r, p);
        Ok(())
    }

    /// What a styled item refers to for a colour.
    fn style(&mut self, color: u32) -> Value {
        if let Some(v) = self.styles.get(&color) {
            return v.clone();
        }
        let part = |k: u32| Value::Real(real(((color >> (8 * k)) & 255) as f64 / 255.0));
        let rgb = self.add("IFCCOLOURRGB", vec![Value::Null, part(0), part(1), part(2)]);
        let clear = (color >> 24) as f64 / 254.0;
        let mut look = vec![Value::Ref(rgb), Value::Real(real(clear))];
        look.extend(vec![Value::Null; 6]);
        look.push(Value::Enum("NOTDEFINED".into()));
        let look = self.add("IFCSURFACESTYLERENDERING", look);
        let [r, g, b] = [0, 8, 16].map(|k| color >> k & 255);
        let name = Value::string(&format!("#{r:02X}{g:02X}{b:02X}"));
        let both = Value::Enum("BOTH".into());
        let look = Value::List(vec![Value::Ref(look)]);
        let mut style = Value::Ref(self.add("IFCSURFACESTYLE", vec![name, both, look]));
        if self.m.schema.name.eq_ignore_ascii_case("IFC2X3") {
            let list = vec![Value::List(vec![style])];
            style = Value::Ref(self.add("IFCPRESENTATIONSTYLEASSIGNMENT", list));
        }
        self.styles.insert(color, style.clone());
        style
    }
}

fn swap(m: &Model, v: &mut Value, changes: &[(u32, u64)]) {
    let new = |id: u64| changes.iter().find(|c| m.id(c.0) == id).map(|c| c.1);
    match v {
        Value::Ref(id) => *id = new(*id).unwrap_or(*id),
        Value::List(l) => l.iter_mut().for_each(|v| swap(m, v, changes)),
        _ => {}
    }
}

/// A number as STEP wants it: with a point.
fn real(x: f64) -> String {
    let s = format!("{x:.6}");
    let s = s.trim_end_matches('0');
    s.to_string()
}
