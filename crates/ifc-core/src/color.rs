//! Changing the colour of elements.
//!
//! In IFC a colour belongs to the items of a shape (IfcStyledItem), and equal parts often share
//! their items. Where elements that are not chosen use an item too, the chosen ones get a copy of
//! that one record (what it refers to stays shared), so the others keep their colour.
//!
//! Annotations have styles for lines, texts and areas. These get the colour and keep the rest: how
//! wide a line is, the font and size of a text, a pattern.

use crate::annotation::is_curve;
use crate::edit::{Added, Edit, SavePlan};
use crate::geometry::{items_of, shape_of};
use crate::model::Model;
use crate::step::{ref_ids, Value};
use rustc_hash::FxHashMap;

/// A colour as in [`crate::geometry::Geometry::product_colors`]. `transparency`: 0 to 1.
pub fn pack(rgb: [u8; 3], transparency: f64) -> u32 {
    let clear = (transparency.clamp(0.0, 1.0) * 254.0).round() as u32;
    rgb[0] as u32 | (rgb[1] as u32) << 8 | (rgb[2] as u32) << 16 | clear << 24
}

/// Those of the elements (record indices) that have a shape to colour. Assemblies, storeys and
/// the like don't.
pub fn colorable(m: &Model, targets: &[u32]) -> Vec<u32> {
    let has_shape = |&&t: &&u32| match is_annotation(m, t) {
        true => drawn_shape(m, t).is_some(),
        false => shape_of(m, t).is_some(),
    };
    targets.iter().filter(has_shape).copied().collect()
}

fn is_annotation(m: &Model, t: u32) -> bool {
    m.type_name(t) == "IFCANNOTATION"
}

fn refs(m: &Model, r: u32, attr: &str) -> Vec<u32> {
    let ids = m.attr(r, attr).map(|v| ref_ids(&v)).unwrap_or_default();
    ids.into_iter().filter_map(|id| m.idx_of(id)).collect()
}

/// The shape of an annotation, and all representations in it that have something to draw.
fn drawn_shape(m: &Model, t: u32) -> Option<(u32, Vec<u32>)> {
    let shape = refs(m, t, "Representation").first().copied()?;
    let mut reps = refs(m, shape, "Representations");
    reps.retain(|&r| {
        let name = m.attr(r, "RepresentationIdentifier");
        let name = name.and_then(|v| v.as_str());
        name.as_deref() != Some("Box") && !items_of(m, r).is_empty()
    });
    (!reps.is_empty()).then_some((shape, reps))
}

/// What has a style of its own kind.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Line,
    Text,
    Area,
    Surface,
}

impl Kind {
    fn of_item(class: &str) -> Kind {
        match class {
            "IFCTEXTLITERAL" | "IFCTEXTLITERALWITHEXTENT" => Kind::Text,
            "IFCANNOTATIONFILLAREA" => Kind::Area,
            "IFCCARTESIANPOINT" => Kind::Line,
            c if is_curve(c) => Kind::Line,
            _ => Kind::Surface,
        }
    }

    fn of_style(class: &str) -> Option<Kind> {
        Some(match class {
            "IFCCURVESTYLE" => Kind::Line,
            "IFCTEXTSTYLE" => Kind::Text,
            "IFCFILLAREASTYLE" => Kind::Area,
            "IFCSURFACESTYLE" => Kind::Surface,
            _ => return None,
        })
    }
}

/// The attribute with the parts of something that only holds others together.
fn parts_of(class: &str) -> Option<&'static str> {
    match class {
        "IFCGEOMETRICSET" | "IFCGEOMETRICCURVESET" => Some("Elements"),
        "IFCDRAUGHTINGCALLOUT"
        | "IFCDIMENSIONCURVEDIRECTEDCALLOUT"
        | "IFCLINEARDIMENSION"
        | "IFCANGULARDIMENSION"
        | "IFCDIAMETERDIMENSION"
        | "IFCRADIUSDIMENSION"
        | "IFCSTRUCTUREDDIMENSIONCALLOUT" => Some("Contents"),
        _ => None,
    }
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
        drawn: FxHashMap::default(),
    };
    for (t, color) in order {
        if is_annotation(m, t) {
            if let Some((shape, reps)) = drawn_shape(m, t) {
                p.annotation(t, shape, &reps, color)?;
                p.plan.colors_changed += 1;
            }
            continue;
        }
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
    /// Styles of lines, texts and areas, made from others.
    drawn: FxHashMap<(Kind, Option<u32>, u32), u64>,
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
                _ if parts_of(class).is_some() => self.color_of(u, depth + 1),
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
        let style = self.style(color);
        self.styled(item, color, Value::List(vec![style]))
    }

    /// Gives an item, or a copy of it, these styles.
    fn styled(&mut self, item: u32, color: u32, style: Value) -> Result<u64, String> {
        let m = self.m;
        let id = if self.only(item, color) {
            // An item has one styled item at most: change that, if there is one.
            match self
                .style_of(item)
                .and_then(|r| Some((r, m.attr_index(r, "Styles")?)))
            {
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

    /// The styled item of an item.
    fn style_of(&self, item: u32) -> Option<u32> {
        let m = self.m;
        m.referrers(item).iter().copied().find(|&r| {
            m.type_name(r) == "IFCSTYLEDITEM"
                && m.attr(r, "Item").and_then(|v| v.as_ref_id()) == Some(m.id(item))
        })
    }

    // ----- annotations -----------------------------------------------------------------------

    fn annotation(&mut self, t: u32, shape: u32, reps: &[u32], color: u32) -> Result<(), String> {
        let mut new = Vec::new();
        for &rep in reps {
            let mut items = Vec::new();
            for i in items_of(self.m, rep) {
                items.push((i, self.drawn_item(i, color, &[], 0)?));
            }
            new.push((rep, self.with(rep, color, "Items", &items)?));
        }
        let new_shape = self.with(shape, color, "Representations", &new)?;
        if new_shape != self.m.id(shape) {
            self.replace(t, "Representation", &[(shape, new_shape)])?;
        }
        Ok(())
    }

    /// The styles of a styled item, without what IFC2X3 puts around them.
    fn styles_of(&self, styled: u32) -> Vec<u32> {
        let m = self.m;
        let list = refs(m, styled, "Styles").into_iter();
        let inner = |s| match m.type_name(s) {
            "IFCPRESENTATIONSTYLEASSIGNMENT" => refs(m, s, "Styles"),
            _ => vec![s],
        };
        list.flat_map(inner).collect()
    }

    /// `around`: the styles of what it is in.
    fn drawn_item(
        &mut self,
        item: u32,
        color: u32,
        around: &[u32],
        depth: u32,
    ) -> Result<u64, String> {
        if let Some(&id) = self.done.get(&(item, color)) {
            return Ok(id);
        }
        let m = self.m;
        let class = m.type_name(item);
        if depth > 8 {
            return Ok(m.id(item));
        }
        // An item with its style, up to IFC2X3.
        let itself = m.attr_index(item, "Styles");
        let own = match itself {
            Some(_) => self.styles_of(item),
            None => self
                .style_of(item)
                .map(|s| self.styles_of(s))
                .unwrap_or_default(),
        };
        let above: Vec<u32> = own.iter().chain(around).copied().collect();
        if let Some(attr) = parts_of(class) {
            let mut new = Vec::new();
            for i in refs(m, item, attr) {
                new.push((i, self.drawn_item(i, color, &above, depth + 1)?));
            }
            return self.with(item, color, attr, &new);
        }
        // What there is in it, with the style it has now.
        let mut looks: Vec<(Kind, Vec<Option<u32>>)> = Vec::new();
        self.looks(item, &above, &mut looks, 0);
        let kept = |s: &&u32| {
            let kind = Kind::of_style(m.type_name(**s));
            kind.is_none_or(|k| looks.iter().all(|l| l.0 != k))
        };
        let mut styles: Vec<Value> = own
            .iter()
            .filter(kept)
            .map(|&s| Value::Ref(m.id(s)))
            .collect();
        for (kind, old) in &looks {
            // (Different ones in a symbol can't all be kept: then only the colour is given.)
            let same = old.iter().all(|s| *s == old[0]);
            let new = self.drawn_style(*kind, old[0].filter(|_| same), color)?;
            styles.push(Value::Ref(new));
        }
        let mut list = Value::List(styles);
        if self.old_way() {
            let id = self.add("IFCPRESENTATIONSTYLEASSIGNMENT", vec![list]);
            list = Value::List(vec![Value::Ref(id)]);
        }
        let Some(k) = itself else {
            return self.styled(item, color, list);
        };
        let id = if self.only(item, color) {
            let mut p = self.params(item)?;
            if let Some(v) = p.get_mut(k) {
                *v = list;
            }
            self.plan.patched.insert(item, p);
            m.id(item)
        } else {
            let id = self.copy(item)?;
            let added = self.plan.added.last_mut().unwrap();
            if let Some(v) = added.params.get_mut(k) {
                *v = list;
            }
            id
        };
        self.done.insert((item, color), id);
        Ok(id)
    }

    /// The kinds of things in an item, each with the styles it has.
    fn looks(&self, item: u32, above: &[u32], out: &mut Vec<(Kind, Vec<Option<u32>>)>, depth: u32) {
        let m = self.m;
        let class = m.type_name(item);
        if depth > 8 {
            return;
        }
        let inner = if class == "IFCMAPPEDITEM" {
            let map = refs(m, item, "MappingSource").into_iter();
            let reps = map.flat_map(|s| refs(m, s, "MappedRepresentation"));
            reps.flat_map(|r| items_of(m, r)).collect()
        } else if let Some(attr) = parts_of(class) {
            refs(m, item, attr)
        } else if m.attr_index(item, "Styles").is_some() {
            refs(m, item, "Item")
        } else {
            let kind = Kind::of_item(class);
            let is = |s: &&u32| Kind::of_style(m.type_name(**s)) == Some(kind);
            let style = above.iter().find(is).copied();
            match out.iter_mut().find(|l| l.0 == kind) {
                Some(l) => l.1.push(style),
                None => out.push((kind, vec![style])),
            }
            return;
        };
        for i in inner {
            let own = match m.attr_index(i, "Styles") {
                Some(_) => Some(i),
                None => self.style_of(i),
            };
            let own = own.map(|s| self.styles_of(s)).unwrap_or_default();
            // (The style of a symbol counts more than those in it.)
            let all: Vec<u32> = match class {
                "IFCMAPPEDITEM" => above.iter().chain(&own).copied().collect(),
                _ => own.iter().chain(above).copied().collect(),
            };
            self.looks(i, &all, out, depth + 1);
        }
    }

    /// A style like the old one, in another colour.
    fn drawn_style(&mut self, kind: Kind, old: Option<u32>, color: u32) -> Result<u64, String> {
        if kind == Kind::Surface {
            return Ok(self.surface(color));
        }
        if let Some(&id) = self.drawn.get(&(kind, old, color)) {
            return Ok(id);
        }
        let m = self.m;
        let class = match kind {
            Kind::Line => "IFCCURVESTYLE",
            Kind::Text => "IFCTEXTSTYLE",
            _ => "IFCFILLAREASTYLE",
        };
        let def = m.schema.entity(class);
        let def = def.ok_or_else(|| format!("{class} is not in this version of IFC"))?;
        let place = |attr: &str| m.schema.attr_index(def, attr).unwrap_or(0);
        let mut p = match old {
            Some(s) => m.params(s)?,
            None => Vec::new(),
        };
        p.resize(m.schema.def(def).attrs.len(), Value::Null);
        p[0] = Value::string(&name_of(color));
        let rgb = Value::Ref(self.rgb(color));
        match kind {
            Kind::Text => {
                let look = refs_in(m, &p[place("TextCharacterAppearance")]);
                let back = look.first().and_then(|&l| m.attr(l, "BackgroundColour"));
                let look = vec![rgb, back.unwrap_or(Value::Null)];
                let look = self.add("IFCTEXTSTYLEFORDEFINEDFONT", look);
                p[place("TextCharacterAppearance")] = Value::Ref(look);
                let font = &mut p[place("TextFontStyle")];
                if *font == Value::Null {
                    // One is needed. (Without a size: the text stays as large as it is.)
                    let new = vec![Value::Null, Value::Null, Value::string("Arial")];
                    *font = Value::Ref(self.add("IFCEXTERNALLYDEFINEDTEXTFONT", new));
                }
            }
            Kind::Area => {
                let mut fill = Vec::new();
                let (mut plain, mut pattern) = (false, false);
                for f in refs_in(m, &p[place("FillStyles")]) {
                    match m.type_name(f) {
                        "IFCCOLOURRGB" | "IFCDRAUGHTINGPREDEFINEDCOLOUR" => plain = true,
                        "IFCFILLAREASTYLEHATCHING" => {
                            let line = refs(m, f, "HatchLineAppearance").first().copied();
                            let line = self.drawn_style(Kind::Line, line, color)?;
                            let mut hatch = m.params(f)?;
                            if let Some(v) = hatch.first_mut() {
                                *v = Value::Ref(line);
                            }
                            let hatch = self.add("IFCFILLAREASTYLEHATCHING", hatch);
                            fill.push(Value::Ref(hatch));
                            pattern = true;
                        }
                        _ => fill.push(Value::Ref(m.id(f))),
                    }
                }
                if plain || !pattern {
                    fill.insert(0, rgb);
                }
                p[place("FillStyles")] = Value::List(fill);
            }
            _ => p[place("CurveColour")] = rgb,
        }
        let id = self.add(class, p);
        self.drawn.insert((kind, old, color), id);
        Ok(id)
    }

    /// Does this version of IFC want something around styles?
    fn old_way(&self) -> bool {
        self.m.schema.name.eq_ignore_ascii_case("IFC2X3")
    }

    fn rgb(&mut self, color: u32) -> u64 {
        let part = |k: u32| Value::Real(real(((color >> (8 * k)) & 255) as f64 / 255.0));
        self.add("IFCCOLOURRGB", vec![Value::Null, part(0), part(1), part(2)])
    }

    // -----------------------------------------------------------------------------------------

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
        let mut style = Value::Ref(self.surface(color));
        if self.old_way() {
            let list = vec![Value::List(vec![style])];
            style = Value::Ref(self.add("IFCPRESENTATIONSTYLEASSIGNMENT", list));
        }
        self.styles.insert(color, style.clone());
        style
    }

    fn surface(&mut self, color: u32) -> u64 {
        if let Some(&id) = self.drawn.get(&(Kind::Surface, None, color)) {
            return id;
        }
        let rgb = self.rgb(color);
        let clear = (color >> 24) as f64 / 254.0;
        let mut look = vec![Value::Ref(rgb), Value::Real(real(clear))];
        look.extend(vec![Value::Null; 6]);
        look.push(Value::Enum("NOTDEFINED".into()));
        let look = self.add("IFCSURFACESTYLERENDERING", look);
        let name = Value::string(&name_of(color));
        let both = Value::Enum("BOTH".into());
        let look = Value::List(vec![Value::Ref(look)]);
        let id = self.add("IFCSURFACESTYLE", vec![name, both, look]);
        self.drawn.insert((Kind::Surface, None, color), id);
        id
    }
}

fn refs_in(m: &Model, v: &Value) -> Vec<u32> {
    let ids = ref_ids(v).into_iter();
    ids.filter_map(|id| m.idx_of(id)).collect()
}

fn name_of(color: u32) -> String {
    let [r, g, b] = [0, 8, 16].map(|k| color >> k & 255);
    format!("#{r:02X}{g:02X}{b:02X}")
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
