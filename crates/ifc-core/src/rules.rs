//! Checking elements against rules: which properties, names or materials they must have.
//!
//! Rules are read and written as IDS files (Information Delivery Specification 1.0 of
//! buildingSMART), so they can be exchanged with other software. Numbers are compared in SI units
//! as the standard says, whatever the units of the model are.

use crate::edit::Edit;
use crate::model::{flags, Model};
use crate::props::{convert, pending_property_sets, pending_values, single_value};
use crate::step::{ref_ids, Value};
use crate::xml::{Node, Writer};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

/// A set of rules.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rules {
    pub title: String,
    /// The other texts about the file: (name, text).
    pub info: Vec<(String, String)>,
    pub rules: Vec<Rule>,
}

/// What some of the elements must have.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rule {
    pub name: String,
    pub description: String,
    pub instructions: String,
    pub identifier: String,
    /// Such as IFC2X3 and IFC4. Empty: all.
    pub versions: Vec<String>,
    pub elements: Presence,
    /// It is about elements to which all of this applies.
    pub about: Vec<Facet>,
    pub must: Vec<Need>,
}

/// Must there be elements a rule is about?
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Presence {
    #[default]
    Optional,
    Required,
    Prohibited,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Need {
    pub facet: Facet,
    pub kind: Kind,
    pub instructions: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Kind {
    #[default]
    Must,
    /// If it is there, it must fit.
    IfPresent,
    MustNot,
}

/// Something about an element.
#[derive(Clone, Debug, PartialEq)]
pub enum Facet {
    /// Class in capitals and predefined type. Subclasses are not included.
    Entity(Test, Option<Test>),
    Attribute(Test, Option<Test>),
    Property {
        set: Test,
        name: Test,
        value: Option<Test>,
        /// Such as IFCLABEL. Empty: any.
        data_type: String,
    },
    Material(Option<Test>),
    Classification {
        system: Option<Test>,
        value: Option<Test>,
    },
    PartOf {
        /// Class of the relationship in capitals. Empty: any.
        relation: String,
        class: Test,
        predefined: Option<Test>,
    },
}

/// What a text or number must be.
#[derive(Clone, Debug, PartialEq)]
pub enum Test {
    Is(String),
    OneOf(Vec<String>),
    /// Any of these patterns, as in XML schemas.
    Pattern(Vec<String>),
    /// Smallest and largest, and whether these are allowed themselves.
    Range(Option<(f64, bool)>, Option<(f64, bool)>),
    /// Fewest and most characters.
    Length(Option<usize>, Option<usize>),
}

/// A value of an element.
#[derive(Clone, Debug, PartialEq)]
enum Found {
    Text(String),
    Number(f64),
    Bool(bool),
    /// Something else that is there.
    Other,
    Many(Vec<Found>),
}

impl std::fmt::Display for Found {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Found::Text(t) => write!(f, "{t}"),
            Found::Number(x) => {
                let t = format!("{x:.6}");
                write!(f, "{}", t.trim_end_matches('0').trim_end_matches('.'))
            }
            Found::Bool(b) => write!(f, "{b}"),
            Found::Other => write!(f, "something else"),
            Found::Many(l) => {
                let l: Vec<String> = l.iter().map(|x| x.to_string()).collect();
                write!(f, "{}", l.join(", "))
            }
        }
    }
}

// ----- tests on values -------------------------------------------------------------------------

/// [`Test`] ready to be used on many values.
struct Ready {
    test: Test,
    patterns: Vec<regex::Regex>,
}

/// Patterns of XML schemas in the notation of the regex library.
fn pattern(p: &str) -> Result<regex::Regex, String> {
    let mut out = String::from("^(?:");
    let (mut c, mut depth) = (p.chars().peekable(), 0);
    while let Some(x) = c.next() {
        match x {
            '\\' => match c.next() {
                Some('i') if depth > 0 => out.push_str(r"\p{L}_:"),
                Some('c') if depth > 0 => out.push_str(r"\p{L}\p{N}_:.\-"),
                Some('i') => out.push_str(r"[\p{L}_:]"),
                Some('c') => out.push_str(r"[\p{L}\p{N}_:.\-]"),
                Some(y) => out.extend(['\\', y]),
                None => return Err(format!("the pattern “{p}” ends with a backslash")),
            },
            '[' => {
                depth += 1;
                out.push('[');
                if c.next_if_eq(&'^').is_some() {
                    out.push('^');
                }
            }
            ']' => {
                depth -= 1;
                out.push(']');
            }
            // Taking away from a class is written with two of them.
            '-' if depth > 0 && c.peek() == Some(&'[') => out.push_str("--"),
            '&' | '~' if depth > 0 => out.extend(['\\', x]),
            '^' | '$' => out.extend(['\\', x]),
            x => out.push(x),
        }
    }
    out.push_str(")$");
    let r = regex::RegexBuilder::new(&out).size_limit(1 << 20).build();
    r.map_err(|_| format!("the pattern “{p}” cannot be read"))
}

/// Equal within a millionth, as the standard says.
fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-6 * b.abs()
}

fn is(want: &str, v: &Found) -> bool {
    match v {
        Found::Text(t) => t == want,
        Found::Number(x) => want.trim().parse().is_ok_and(|w| close(*x, w)),
        // (Older files write them in capitals.)
        Found::Bool(b) => match want.to_ascii_lowercase().as_str() {
            "true" | "1" => *b,
            "false" | "0" => !*b,
            _ => false,
        },
        Found::Other => false,
        Found::Many(l) => l.iter().any(|v| is(want, v)),
    }
}

impl Ready {
    fn new(test: &Test) -> Result<Ready, String> {
        let patterns = match test {
            Test::Pattern(l) => l.iter().map(|p| pattern(p)).collect::<Result<_, _>>()?,
            _ => Vec::new(),
        };
        Ok(Ready {
            test: test.clone(),
            patterns,
        })
    }

    fn fits(&self, v: &Found) -> bool {
        if let Found::Many(l) = v {
            return l.iter().any(|v| self.fits(v));
        }
        match &self.test {
            Test::Is(w) => is(w, v),
            Test::OneOf(l) => l.iter().any(|w| is(w, v)),
            Test::Pattern(_) => match v {
                Found::Text(t) => self.patterns.iter().any(|p| p.is_match(t)),
                _ => false,
            },
            Test::Range(lo, hi) => {
                let x = match v {
                    Found::Number(x) => *x,
                    Found::Text(t) => match t.trim().parse() {
                        Ok(x) => x,
                        Err(_) => return false,
                    },
                    _ => return false,
                };
                lo.is_none_or(|(l, with)| x > l || with && x >= l)
                    && hi.is_none_or(|(h, with)| x < h || with && x <= h)
            }
            Test::Length(lo, hi) => {
                let n = v.to_string().chars().count();
                lo.is_none_or(|l| n >= l) && hi.is_none_or(|h| n <= h)
            }
        }
    }

    fn fits_text(&self, t: &str) -> bool {
        match &self.test {
            Test::Is(w) => w == t,
            _ => self.fits(&Found::Text(t.to_string())),
        }
    }
}

impl Test {
    /// In words.
    pub fn text(&self) -> String {
        match self {
            Test::Is(t) => format!("“{t}”"),
            Test::OneOf(l) => format!("one of “{}”", l.join("”, “")),
            Test::Pattern(l) => format!("like {}", l.join(" or ")),
            Test::Range(lo, hi) => {
                let lo =
                    lo.map(|(x, w)| format!("{} {x}", if w { "at least" } else { "more than" }));
                let hi =
                    hi.map(|(x, w)| format!("{} {x}", if w { "at most" } else { "less than" }));
                let both: Vec<String> = lo.into_iter().chain(hi).collect();
                both.join(" and ")
            }
            Test::Length(Some(a), Some(b)) if a == b => format!("{a} characters long"),
            Test::Length(lo, hi) => {
                let lo = lo.map(|n| format!("at least {n}"));
                let hi = hi.map(|n| format!("at most {n}"));
                let both: Vec<String> = lo.into_iter().chain(hi).collect();
                format!("{} characters long", both.join(" and "))
            }
        }
    }

    /// Only the value where there is just one.
    fn short(&self) -> String {
        match self {
            Test::Is(t) => t.clone(),
            t => t.text(),
        }
    }
}

impl Facet {
    /// In words, as what an element has.
    pub fn text(&self) -> String {
        let with = |v: &Option<Test>| v.as_ref().map(|v| format!(" {}", v.text()));
        let with = |v: &Option<Test>| with(v).unwrap_or_default();
        match self {
            Facet::Entity(c, p) => format!("class {}{}", c.short(), with(p)),
            Facet::Attribute(n, v) => format!("{}{}", n.short(), with(v)),
            Facet::Property {
                set, name, value, ..
            } => format!("{}.{}{}", set.short(), name.short(), with(value)),
            Facet::Material(v) => format!("material{}", with(v)),
            Facet::Classification { system, value } => {
                format!("classification{}{}", with(system), with(value))
            }
            Facet::PartOf {
                relation, class, ..
            } => {
                let how = match relation.as_str() {
                    "IFCRELASSIGNSTOGROUP" => "in a group",
                    "IFCRELCONTAINEDINSPATIALSTRUCTURE" => "placed in",
                    "IFCRELVOIDSELEMENT IFCRELFILLSELEMENT" => "an opening or filling of",
                    _ => "part of",
                };
                format!("{how} {}", class.short())
            }
        }
    }
}

impl Need {
    pub fn text(&self) -> String {
        let t = self.facet.text();
        match self.kind {
            Kind::Must => t,
            Kind::IfPresent => format!("{t} (if there is one)"),
            Kind::MustNot => format!("not: {t}"),
        }
    }
}

// ----- checking --------------------------------------------------------------------------------

/// What the check of one rule found. Elements are record indices.
#[derive(Clone, Debug, Default)]
pub struct Outcome {
    /// Why the rule was not checked.
    pub skipped: Option<String>,
    /// The elements it is about.
    pub about: Vec<u32>,
    /// Those that fail: (element, need, text in `reasons`).
    pub fails: Vec<(u32, u16, u32)>,
    pub reasons: Vec<String>,
    /// There must be elements, or must be none.
    pub presence: bool,
}

impl Outcome {
    pub fn failed(&self) -> Vec<u32> {
        let mut v: Vec<u32> = self.fails.iter().map(|f| f.0).collect();
        v.dedup();
        v
    }

    pub fn passed(&self) -> bool {
        self.skipped.is_none() && self.fails.is_empty() && !self.presence
    }
}

/// How elements belong together: for each record.
#[derive(Default)]
struct Links {
    sets: FxHashMap<u32, Vec<u32>>,
    of_type: FxHashMap<u32, u32>,
    materials: FxHashMap<u32, u32>,
    classes: FxHashMap<u32, Vec<u32>>,
    whole: FxHashMap<u32, u32>,
    nest: FxHashMap<u32, u32>,
    place: FxHashMap<u32, u32>,
    groups: FxHashMap<u32, Vec<u32>>,
    voids: FxHashMap<u32, u32>,
    fills: FxHashMap<u32, u32>,
}

impl Links {
    fn new(m: &Model) -> Links {
        let one = |class: &str, a: &str, b: &str| -> FxHashMap<u32, u32> {
            let mut out = FxHashMap::default();
            for (a, b) in m.relation_pairs(class, a, b) {
                out.entry(b).or_insert(a);
            }
            out
        };
        let many = |class: &str, a: &str, b: &str| -> FxHashMap<u32, Vec<u32>> {
            let mut out: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
            for (a, b) in m.relation_pairs(class, a, b) {
                out.entry(b).or_default().push(a);
            }
            out
        };
        let related = "RelatedObjects";
        let mut sets = many(
            "IFCRELDEFINESBYPROPERTIES",
            "RelatingPropertyDefinition",
            related,
        );
        for p in &m.products {
            if m.flags(p.rec) & flags::TYPE_OBJECT != 0 {
                let ids = m.attr(p.rec, "HasPropertySets");
                let ids = ids.map(|v| ref_ids(&v)).unwrap_or_default();
                let own = ids.into_iter().filter_map(|id| m.idx_of(id));
                sets.entry(p.rec).or_default().extend(own);
            }
        }
        Links {
            sets,
            of_type: one("IFCRELDEFINESBYTYPE", "RelatingType", related),
            materials: one("IFCRELASSOCIATESMATERIAL", "RelatingMaterial", related),
            classes: many(
                "IFCRELASSOCIATESCLASSIFICATION",
                "RelatingClassification",
                related,
            ),
            whole: one("IFCRELAGGREGATES", "RelatingObject", related),
            nest: one("IFCRELNESTS", "RelatingObject", related),
            place: one(
                "IFCRELCONTAINEDINSPATIALSTRUCTURE",
                "RelatingStructure",
                "RelatedElements",
            ),
            groups: many("IFCRELASSIGNSTOGROUP", "RelatingGroup", related),
            voids: one(
                "IFCRELVOIDSELEMENT",
                "RelatingBuildingElement",
                "RelatedOpeningElement",
            ),
            fills: one(
                "IFCRELFILLSELEMENT",
                "RelatingOpeningElement",
                "RelatedBuildingElement",
            ),
        }
    }
}

/// Factors to SI units, by the name of the unit's kind (LENGTHUNIT).
pub(crate) fn units(m: &Model) -> FxHashMap<String, f64> {
    let mut out = FxHashMap::default();
    let recs = 0..m.len() as u32;
    let all = recs
        .into_par_iter()
        .filter(|&r| m.type_name(r) == "IFCUNITASSIGNMENT");
    let Some(a) = all.min() else { return out };
    let list = m.attr(a, "Units").map(|v| ref_ids(&v)).unwrap_or_default();
    for u in list.into_iter().filter_map(|id| m.idx_of(id)) {
        if let Some((kind, f)) = unit(m, u, 0) {
            out.insert(kind, f);
        }
    }
    out
}

/// Kind of a unit, and its factor to SI.
fn unit(m: &Model, u: u32, depth: usize) -> Option<(String, f64)> {
    let word = |name: &str| match m.attr(u, name) {
        Some(Value::Enum(e)) => Some(e),
        _ => None,
    };
    let kind = word("UnitType")?;
    let factor = match m.type_name(u) {
        "IFCSIUNIT" => {
            let p = match word("Prefix").as_deref() {
                Some("EXA") => 1e18,
                Some("PETA") => 1e15,
                Some("TERA") => 1e12,
                Some("GIGA") => 1e9,
                Some("MEGA") => 1e6,
                Some("KILO") => 1e3,
                Some("HECTO") => 1e2,
                Some("DECA") => 1e1,
                Some("DECI") => 1e-1,
                Some("CENTI") => 1e-2,
                Some("MILLI") => 1e-3,
                Some("MICRO") => 1e-6,
                Some("NANO") => 1e-9,
                Some("PICO") => 1e-12,
                _ => 1.0f64,
            };
            match word("Name")?.as_str() {
                "SQUARE_METRE" => p * p,
                "CUBIC_METRE" => p * p * p,
                "GRAM" => p * 1e-3,
                _ => p,
            }
        }
        "IFCCONVERSIONBASEDUNIT" | "IFCCONVERSIONBASEDUNITWITHOFFSET" if depth < 4 => {
            let c = m.idx_of(m.attr(u, "ConversionFactor")?.as_ref_id()?)?;
            let x = m.attr(c, "ValueComponent")?.as_f64()?;
            let of = m.attr(c, "UnitComponent")?.as_ref_id()?;
            x * unit(m, m.idx_of(of)?, depth + 1)?.1
        }
        "IFCDERIVEDUNIT" if depth < 4 => {
            let mut f = 1.0;
            for e in ref_ids(&m.attr(u, "Elements")?) {
                let e = m.idx_of(e)?;
                let of = m.idx_of(m.attr(e, "Unit")?.as_ref_id()?)?;
                let power = m.attr(e, "Exponent")?.as_f64()?;
                f *= unit(m, of, depth + 1)?.1.powf(power);
            }
            f
        }
        _ => return None,
    };
    Some((kind, factor))
}

/// The value type of a quantity.
fn quantity_type(class: &str) -> Option<&'static str> {
    Some(match class {
        "IFCQUANTITYLENGTH" => "IFCLENGTHMEASURE",
        "IFCQUANTITYAREA" => "IFCAREAMEASURE",
        "IFCQUANTITYVOLUME" => "IFCVOLUMEMEASURE",
        "IFCQUANTITYWEIGHT" => "IFCMASSMEASURE",
        "IFCQUANTITYTIME" => "IFCTIMEMEASURE",
        "IFCQUANTITYCOUNT" => "IFCCOUNTMEASURE",
        "IFCQUANTITYNUMBER" => "IFCNUMERICMEASURE",
        _ => return None,
    })
}

struct Checker<'a> {
    m: &'a Model,
    links: Links,
    units: FxHashMap<String, f64>,
    edits: &'a [Edit],
    /// Unsaved attributes: (record, name).
    attrs: FxHashMap<(u32, String), Value>,
    /// Records with unsaved properties.
    changed: FxHashSet<u32>,
}

/// What a property set holds about a wanted property.
#[derive(Clone, Debug, PartialEq)]
enum Held {
    Nothing,
    WrongType(String),
    Value(Found),
}

/// A facet, ready for many elements.
enum Prepared {
    Entity(Ready, Option<Ready>),
    Attribute(Ready, Option<Ready>),
    Property {
        /// Name of each property set that is meant, and what it holds.
        held: FxHashMap<u32, (String, Vec<(String, Held)>)>,
        set: Ready,
        name: Ready,
        value: Option<Ready>,
        data_type: String,
    },
    Material(Option<Ready>),
    Classification(Option<Ready>, Option<Ready>),
    PartOf(String, Ready, Option<Ready>),
}

/// None: it fits. Else why not.
type Verdict = Result<(), Miss>;

enum Miss {
    /// There is nothing.
    Absent(String),
    Wrong(String),
}

impl Miss {
    fn text(self) -> String {
        match self {
            Miss::Absent(t) | Miss::Wrong(t) => t,
        }
    }
}

fn found(v: &Value) -> Option<Found> {
    Some(match v {
        Value::Null | Value::Derived => return None,
        Value::Int(i) => Found::Number(*i as f64),
        Value::Real(_) => Found::Number(v.as_f64()?),
        Value::Str(_) => Found::Text(v.as_str().filter(|s| !s.is_empty())?),
        Value::Enum(e) => match e.as_str() {
            "T" => Found::Bool(true),
            "F" => Found::Bool(false),
            // Unknown.
            "U" => return None,
            _ => Found::Text(e.clone()),
        },
        Value::Typed(_, v) => return found(v),
        Value::List(l) if l.is_empty() => return None,
        Value::List(l) => match l.iter().filter_map(found).collect::<Vec<_>>() {
            v if v.iter().all(|x| *x == Found::Other) => Found::Other,
            v => Found::Many(v),
        },
        Value::Ref(_) | Value::Binary(_) => Found::Other,
    })
}

impl<'a> Checker<'a> {
    fn new(m: &'a Model, edits: &'a [Edit]) -> Self {
        let mut attrs = FxHashMap::default();
        for e in edits {
            if let Edit::SetAttr {
                targets,
                attr,
                value,
            } = e
            {
                for &t in targets {
                    attrs.insert((t, attr.to_ascii_lowercase()), value.clone());
                }
            }
        }
        Checker {
            m,
            links: Links::new(m),
            units: units(m),
            edits,
            attrs,
            changed: pending_values(m, edits, None, None).into_keys().collect(),
        }
    }

    fn attr(&self, rec: u32, name: &str) -> Option<Value> {
        if !self.attrs.is_empty() {
            let new = self.attrs.get(&(rec, name.to_ascii_lowercase()));
            // (An entity need not have the attribute.)
            if let (Some(v), Some(_)) = (new, self.m.attr_index(rec, name)) {
                return Some(v.clone());
            }
        }
        self.m.attr(rec, name)
    }

    /// In SI units. `own`: the unit of the property itself.
    fn si(&self, v: Found, data_type: &str, own: Option<f64>) -> Found {
        let kind = data_type.strip_prefix("IFC").unwrap_or(data_type);
        let kind = kind.strip_suffix("MEASURE").unwrap_or(kind);
        let kind = kind.strip_prefix("POSITIVE").unwrap_or(kind);
        let kind = kind.strip_prefix("NONNEGATIVE").unwrap_or(kind);
        let f = own.or_else(|| self.units.get(&format!("{kind}UNIT")).copied());
        match (v, f) {
            (Found::Number(x), Some(f)) => Found::Number(x * f),
            (Found::Many(l), Some(f)) => {
                let l = l.into_iter().map(|v| self.si(v, data_type, Some(f)));
                Found::Many(l.collect())
            }
            (v, _) => v,
        }
    }

    /// The value of a property or quantity.
    fn held(&self, p: u32, want: &str) -> Held {
        let m = self.m;
        let own = |name: &str| {
            let u = m.attr(p, name)?.as_ref_id()?;
            Some(unit(m, m.idx_of(u)?, 0)?.1)
        };
        // Values, and the unit they are in.
        let class = m.type_name(p);
        let values: Vec<(Value, Option<f64>)> = match class {
            "IFCPROPERTYSINGLEVALUE" => vec![(m.attr(p, "NominalValue"), own("Unit"))],
            "IFCPROPERTYENUMERATEDVALUE" => vec![(m.attr(p, "EnumerationValues"), None)],
            "IFCPROPERTYLISTVALUE" => vec![(m.attr(p, "ListValues"), own("Unit"))],
            "IFCPROPERTYBOUNDEDVALUE" => ["UpperBoundValue", "LowerBoundValue", "SetPointValue"]
                .map(|n| (m.attr(p, n), own("Unit")))
                .to_vec(),
            "IFCPROPERTYTABLEVALUE" => vec![
                (m.attr(p, "DefiningValues"), own("DefiningUnit")),
                (m.attr(p, "DefinedValues"), own("DefinedUnit")),
            ],
            _ => match quantity_type(class) {
                Some(t) => {
                    let v = single_value(m, p).filter(|v| *v != Value::Null);
                    let v = v.map(|v| Value::Typed(t.into(), Box::new(v)));
                    vec![(v, own("Unit"))]
                }
                None => Vec::new(),
            },
        }
        .into_iter()
        .filter_map(|(v, u)| Some((v?, u)))
        .collect();
        self.judge(values, want)
    }

    fn judge(&self, values: Vec<(Value, Option<f64>)>, want: &str) -> Held {
        let (mut out, mut wrong) = (Vec::new(), None);
        for (v, unit) in values {
            let list = match v {
                Value::List(l) => l,
                v => vec![v],
            };
            for v in list {
                let kind = match &v {
                    Value::Typed(t, _) => t.to_ascii_uppercase(),
                    _ => String::new(),
                };
                let Some(x) = found(&v) else { continue };
                if !want.is_empty() && !kind.is_empty() && !kind.eq_ignore_ascii_case(want) {
                    wrong = Some(kind);
                    continue;
                }
                out.push(self.si(x, &kind, unit));
            }
        }
        match (out.len(), wrong) {
            (0, Some(k)) => Held::WrongType(k),
            (0, None) => Held::Nothing,
            (1, _) => Held::Value(out.remove(0)),
            _ => Held::Value(Found::Many(out)),
        }
    }

    fn prepare(&self, f: &Facet) -> Result<Prepared, String> {
        let maybe = |t: &Option<Test>| t.as_ref().map(Ready::new).transpose();
        Ok(match f {
            Facet::Entity(a, b) => Prepared::Entity(Ready::new(a)?, maybe(b)?),
            Facet::Attribute(a, b) => Prepared::Attribute(Ready::new(a)?, maybe(b)?),
            Facet::Material(v) => Prepared::Material(maybe(v)?),
            Facet::Classification { system, value } => {
                Prepared::Classification(maybe(system)?, maybe(value)?)
            }
            Facet::PartOf {
                relation,
                class,
                predefined,
            } => Prepared::PartOf(relation.clone(), Ready::new(class)?, maybe(predefined)?),
            Facet::Property {
                set,
                name,
                value,
                data_type,
            } => {
                let (set, name, value) = (Ready::new(set)?, Ready::new(name)?, maybe(value)?);
                let m = self.m;
                let recs = 0..m.len() as u32;
                let is_set =
                    |&i: &u32| matches!(m.type_name(i), "IFCPROPERTYSET" | "IFCELEMENTQUANTITY");
                let held = recs.into_par_iter().filter(is_set).filter_map(|i| {
                    let title = m.attr(i, "Name").and_then(|v| v.as_str());
                    let title = title.filter(|t| set.fits_text(t))?;
                    let list = m.attr(i, "HasProperties");
                    let list = list.or_else(|| m.attr(i, "Quantities"));
                    let ids = list.map(|l| ref_ids(&l)).unwrap_or_default();
                    let mut out = Vec::new();
                    for p in ids.into_iter().filter_map(|id| m.idx_of(id)) {
                        let n = m.attr(p, "Name").and_then(|v| v.as_str());
                        if let Some(n) = n.filter(|n| name.fits_text(n)) {
                            out.push((n, self.held(p, data_type)));
                        }
                    }
                    Some((i, (title, out)))
                });
                Prepared::Property {
                    held: held.collect(),
                    set,
                    name,
                    value,
                    data_type: data_type.clone(),
                }
            }
        })
    }

    /// Class in capitals, and predefined type.
    fn class_fits(&self, rec: u32, class: &Ready, kind: Option<&Ready>) -> Verdict {
        let m = self.m;
        let own = m.type_name(rec);
        let mut ok = class.fits_text(own);
        let of = self.links.of_type.get(&rec).copied();
        if !ok && is_2x3(m) {
            // There the type tells more than the element: IfcFlowTerminal and its type.
            if let Some(t) = of {
                let t = m.type_name(t);
                let t = t
                    .strip_suffix("TYPE")
                    .or(t.strip_suffix("STYLE"))
                    .unwrap_or(t);
                ok = class.fits_text(t);
            }
        }
        if !ok {
            return Err(Miss::Wrong(format!("class {}", self.nice(rec))));
        }
        let Some(want) = kind else { return Ok(()) };
        let now = self.predefined(rec);
        let fits = match &want.test {
            Test::Is(t) if t == "USERDEFINED" => now.1,
            _ => now.0.as_ref().is_some_and(|t| want.fits_text(t)),
        };
        if fits {
            return Ok(());
        }
        Err(match now.0 {
            Some(t) => Miss::Wrong(format!("predefined type “{t}”")),
            None => Miss::Wrong("no predefined type".into()),
        })
    }

    /// The predefined type, and whether it is one of the user's own.
    fn predefined(&self, rec: u32) -> (Option<String>, bool) {
        let of = |r: u32, names: &[&str]| {
            let Some(Value::Enum(e)) = self.attr(r, "PredefinedType") else {
                return None;
            };
            if e == "NOTDEFINED" {
                return None;
            }
            if e != "USERDEFINED" {
                return Some((Some(e), false));
            }
            let text = names.iter().find_map(|n| self.attr(r, n)?.as_str());
            Some((text, true))
        };
        let names = ["ObjectType", "ElementType", "ProcessType", "ResourceType"];
        let from_type = self
            .links
            .of_type
            .get(&rec)
            .and_then(|t| of(*t, &names[1..]));
        from_type.or_else(|| of(rec, &names)).unwrap_or_else(|| {
            let own = match self.attr(rec, "PredefinedType") {
                Some(Value::Enum(e)) => Some(e),
                _ => None,
            };
            (own, false)
        })
    }

    fn nice(&self, rec: u32) -> String {
        let m = self.m;
        m.entity(rec)
            .map_or(String::new(), |e| m.schema.def(e).name.to_string())
    }

    fn judge_attr(&self, rec: u32, name: &Ready, value: Option<&Ready>) -> Verdict {
        let names: Vec<String> = match &name.test {
            Test::Is(n) => vec![n.clone()],
            _ => {
                let def = self.m.entity(rec).map(|e| self.m.schema.def(e));
                let all = def.map_or(&[][..], |d| &d.attrs).iter();
                all.map(|a| a.name.to_string())
                    .filter(|a| name.fits_text(a))
                    .collect()
            }
        };
        let values: Vec<Found> = names
            .iter()
            .filter_map(|n| found(&self.attr(rec, n)?))
            .collect();
        let title = || match names.first() {
            Some(n) => n.clone(),
            None => name.test.short(),
        };
        if values.is_empty() {
            return Err(Miss::Absent(format!("no {}", title())));
        }
        if let Some(want) = value {
            if let Some(v) = values.iter().find(|v| !want.fits(v)) {
                return Err(Miss::Wrong(format!("{} is “{v}”", title())));
            }
        }
        Ok(())
    }

    /// The matching property sets of an element, by name: its own values before those of the type.
    fn sets_of(
        &self,
        rec: u32,
        held: &FxHashMap<u32, (String, Vec<(String, Held)>)>,
    ) -> Vec<(String, Vec<(String, Held)>)> {
        let of_type = self.links.of_type.get(&rec).filter(|t| **t != rec);
        let mut out: Vec<(String, Vec<(String, Held)>)> = Vec::new();
        for r in std::iter::once(&rec).chain(of_type) {
            for s in self.links.sets.get(r).into_iter().flatten() {
                let Some((name, props)) = held.get(s) else {
                    continue;
                };
                match out.iter_mut().find(|o| o.0 == *name) {
                    None => out.push((name.clone(), props.clone())),
                    Some(o) => {
                        for p in props {
                            if !o.1.iter().any(|q| q.0 == p.0) {
                                o.1.push(p.clone());
                            }
                        }
                    }
                }
            }
        }
        out
    }

    /// The same for an element with unsaved properties.
    fn sets_after(
        &self,
        rec: u32,
        set: &Ready,
        name: &Ready,
        data_type: &str,
    ) -> Vec<(String, Vec<(String, Held)>)> {
        let mut out: Vec<(String, Vec<(String, Held)>)> = Vec::new();
        let mut sets = pending_property_sets(self.m, rec, self.edits);
        sets.sort_by_key(|s| s.from_type);
        for s in sets.into_iter().filter(|s| set.fits_text(&s.name)) {
            let at = match out.iter().position(|o| o.0 == s.name) {
                Some(k) => k,
                None => {
                    out.push((s.name.clone(), Vec::new()));
                    out.len() - 1
                }
            };
            for p in s.props.iter().filter(|p| name.fits_text(&p.name)) {
                if out[at].1.iter().any(|q| q.0 == p.name) {
                    continue;
                }
                let held = match &p.new {
                    Some(n) => self.judge(vec![(n.value.clone(), None)], data_type),
                    None if p.edited => {
                        let old = single_value(self.m, p.rec).unwrap_or(Value::Null);
                        let new = convert(&old, None, &p.value).ok();
                        self.judge(new.map(|v| (v, None)).into_iter().collect(), data_type)
                    }
                    None => self.held(p.rec, data_type),
                };
                out[at].1.push((p.name.clone(), held));
            }
        }
        out
    }

    fn materials(&self, rec: u32) -> Option<Vec<String>> {
        let l = &self.links;
        let of_type = || l.materials.get(l.of_type.get(&rec)?);
        let top = *l.materials.get(&rec).or_else(of_type)?;
        let (mut out, mut todo) = (Vec::new(), vec![(top, 0)]);
        while let Some((r, depth)) = todo.pop() {
            for n in ["Name", "LayerSetName", "Category"] {
                out.extend(self.m.attr(r, n).and_then(|v| v.as_str()));
            }
            for n in [
                "ForLayerSet",
                "MaterialLayers",
                "ForProfileSet",
                "MaterialProfiles",
                "MaterialConstituents",
                "Materials",
                "Material",
            ] {
                let next = self.m.attr(r, n).map(|v| ref_ids(&v)).unwrap_or_default();
                if depth < 6 {
                    let next = next.into_iter().filter_map(|id| self.m.idx_of(id));
                    todo.extend(next.map(|x| (x, depth + 1)));
                }
            }
        }
        Some(out)
    }

    /// Codes and systems of the classifications, with what they are below.
    fn classes(&self, rec: u32) -> Option<(Vec<String>, Vec<String>)> {
        let l = &self.links;
        let of_type = l.of_type.get(&rec).and_then(|t| l.classes.get(t));
        let own = l.classes.get(&rec);
        let first: Vec<u32> = own.into_iter().chain(of_type).flatten().copied().collect();
        if first.is_empty() {
            return None;
        }
        let (mut codes, mut systems) = (Vec::new(), Vec::new());
        for r in first {
            let mut at = Some(r);
            for _ in 0..64 {
                let Some(r) = at else { break };
                if self.m.type_name(r) == "IFCCLASSIFICATION" {
                    systems.extend(self.m.attr(r, "Name").and_then(|v| v.as_str()));
                    break;
                }
                let code = self.m.attr(r, "Identification");
                let code = code.or_else(|| self.m.attr(r, "ItemReference"));
                codes.extend(code.and_then(|v| v.as_str()));
                let up = self
                    .m
                    .attr(r, "ReferencedSource")
                    .and_then(|v| v.as_ref_id());
                at = up.and_then(|id| self.m.idx_of(id));
            }
        }
        Some((codes, systems))
    }

    /// Everything an element is part of by a relationship, nearest first.
    fn wholes(&self, rec: u32, relation: &str) -> Vec<u32> {
        let l = &self.links;
        let climb = |map: &FxHashMap<u32, u32>| {
            let (mut out, mut at) = (Vec::new(), rec);
            while let Some(&up) = map.get(&at) {
                if out.contains(&up) {
                    break;
                }
                out.push(up);
                at = up;
            }
            out
        };
        let host = |r: u32| {
            let opening = l.fills.get(&r).copied().unwrap_or(r);
            l.voids.get(&opening).copied()
        };
        match relation {
            "IFCRELAGGREGATES" => climb(&l.whole),
            "IFCRELNESTS" => climb(&l.nest),
            "IFCRELASSIGNSTOGROUP" => l.groups.get(&rec).cloned().unwrap_or_default(),
            "IFCRELCONTAINEDINSPATIALSTRUCTURE" => {
                // The parts of an assembly are where it is, openings and doors where the wall is.
                let mut at = rec;
                for _ in 0..64 {
                    if let Some(p) = l.place.get(&at) {
                        return vec![*p];
                    }
                    let up = [&l.whole, &l.nest, &l.fills, &l.voids];
                    match up.into_iter().find_map(|m| m.get(&at)) {
                        Some(u) => at = *u,
                        None => break,
                    }
                }
                Vec::new()
            }
            "IFCRELVOIDSELEMENT IFCRELFILLSELEMENT" => host(rec).into_iter().collect(),
            _ => {
                let (mut out, mut todo): (Vec<u32>, Vec<u32>) = (Vec::new(), vec![rec]);
                while let Some(r) = todo.pop() {
                    let one = [&l.whole, &l.nest, &l.place, &l.fills, &l.voids];
                    let up = one.into_iter().filter_map(|m| m.get(&r).copied());
                    let groups = l.groups.get(&r).into_iter().flatten().copied();
                    for u in up.chain(groups).collect::<Vec<_>>() {
                        if !out.contains(&u) {
                            out.push(u);
                            todo.push(u);
                        }
                    }
                }
                out
            }
        }
    }

    fn judge_facet(&self, rec: u32, f: &Prepared) -> Verdict {
        match f {
            Prepared::Entity(class, kind) => self.class_fits(rec, class, kind.as_ref()),
            Prepared::Attribute(name, value) => self.judge_attr(rec, name, value.as_ref()),
            Prepared::Property {
                held,
                set,
                name,
                value,
                data_type,
            } => {
                let sets = match self.changed.contains(&rec) {
                    true => self.sets_after(rec, set, name, data_type),
                    false => self.sets_of(rec, held),
                };
                if sets.is_empty() {
                    return Err(Miss::Absent(format!(
                        "no property set {}",
                        set.test.short()
                    )));
                }
                for (s, props) in &sets {
                    let filled = props.iter().filter(|p| p.1 != Held::Nothing);
                    let filled: Vec<_> = filled.collect();
                    if filled.is_empty() {
                        return Err(Miss::Absent(format!("no {s}.{}", name.test.short())));
                    }
                    for (n, h) in filled {
                        match h {
                            Held::WrongType(t) => {
                                return Err(Miss::Wrong(format!("{s}.{n} is of type {t}")))
                            }
                            Held::Value(v) if value.as_ref().is_some_and(|w| !w.fits(v)) => {
                                return Err(Miss::Wrong(format!("{s}.{n} is “{v}”")))
                            }
                            _ => {}
                        }
                    }
                }
                Ok(())
            }
            Prepared::Material(value) => {
                let Some(names) = self.materials(rec) else {
                    return Err(Miss::Absent("no material".into()));
                };
                match value {
                    Some(w) if !names.iter().any(|n| w.fits_text(n)) => {
                        Err(Miss::Wrong(format!("material is “{}”", names.join(", "))))
                    }
                    _ => Ok(()),
                }
            }
            Prepared::Classification(system, value) => {
                let Some((codes, systems)) = self.classes(rec) else {
                    return Err(Miss::Absent("no classification".into()));
                };
                for (want, have) in [(value, codes), (system, systems)] {
                    if want
                        .as_ref()
                        .is_some_and(|w| !have.iter().any(|x| w.fits_text(x)))
                    {
                        let t = format!("classification is “{}”", have.join(", "));
                        return Err(Miss::Wrong(t));
                    }
                }
                Ok(())
            }
            Prepared::PartOf(relation, class, kind) => {
                let all = self.wholes(rec, relation);
                if all.is_empty() {
                    return Err(Miss::Absent(format!("not part of {}", class.test.short())));
                }
                let fits = |r: &u32| {
                    let ok = class.fits_text(self.m.type_name(*r));
                    ok && kind.as_ref().is_none_or(|k| {
                        let (t, own) = self.predefined(*r);
                        own && k.test == Test::Is("USERDEFINED".into())
                            || t.is_some_and(|t| k.fits_text(&t))
                    })
                };
                match all.iter().any(fits) {
                    true => Ok(()),
                    false => Err(Miss::Wrong(format!("part of {}", self.nice(all[0])))),
                }
            }
        }
    }

    fn judge_need(&self, rec: u32, f: &Prepared, kind: Kind) -> Option<String> {
        match (self.judge_facet(rec, f), kind) {
            (Ok(()), Kind::MustNot) => Some("it has this".into()),
            (Ok(()), _) | (Err(_), Kind::MustNot) => None,
            (Err(Miss::Absent(_)), Kind::IfPresent) => None,
            (Err(why), _) => Some(why.text()),
        }
    }

    fn check(&self, rule: &Rule) -> Result<Outcome, String> {
        let m = self.m;
        let mut out = Outcome::default();
        if !rule.versions.is_empty() {
            let this = m.schema_id.to_ascii_uppercase();
            let base = |v: &str| v.split('_').next().unwrap_or(v).to_ascii_uppercase();
            if !rule.versions.iter().any(|v| base(v) == base(&this)) {
                out.skipped = Some(format!("only for {}", rule.versions.join(", ")));
                return Ok(out);
            }
        }
        let about: Vec<Prepared> = rule
            .about
            .iter()
            .map(|f| self.prepare(f))
            .collect::<Result<_, _>>()?;
        let must: Vec<Prepared> = rule
            .must
            .iter()
            .map(|n| self.prepare(&n.facet))
            .collect::<Result<_, _>>()?;
        let fits = |rec: &u32| about.iter().all(|f| self.judge_facet(*rec, f).is_ok());
        // With a class anything in the file can be meant, such as a material.
        let by_class = about.iter().any(|f| matches!(f, Prepared::Entity(..)));
        let mut all: Vec<u32> = match by_class {
            true => {
                let recs = 0..m.len() as u32;
                let element = |r: u32| m.product_of.contains_key(&r);
                let named = |r: &u32| {
                    element(*r)
                        || about.iter().any(
                            |f| matches!(f, Prepared::Entity(c, _) if c.fits_text(m.type_name(*r))),
                        )
                };
                recs.into_par_iter().filter(named).filter(fits).collect()
            }
            false => {
                let recs = m.products.par_iter().map(|p| p.rec);
                recs.filter(fits).collect()
            }
        };
        all.sort_unstable();
        out.presence = match rule.elements {
            Presence::Optional => false,
            Presence::Required => all.is_empty(),
            Presence::Prohibited => !all.is_empty(),
        };
        if rule.elements != Presence::Prohibited {
            let fails: Vec<(u32, u16, String)> = all
                .par_iter()
                .flat_map_iter(|&rec| {
                    let each = must.iter().zip(&rule.must).enumerate();
                    each.filter_map(move |(k, (f, n))| {
                        Some((rec, k as u16, self.judge_need(rec, f, n.kind)?))
                    })
                })
                .collect();
            let mut known: FxHashMap<String, u32> = FxHashMap::default();
            for (rec, k, why) in fails {
                let next = known.len() as u32;
                let id = *known.entry(why).or_insert_with_key(|w| {
                    out.reasons.push(w.clone());
                    next
                });
                out.fails.push((rec, k, id));
            }
        }
        out.about = all;
        Ok(out)
    }
}

fn is_2x3(m: &Model) -> bool {
    m.schema_id.to_ascii_uppercase().starts_with("IFC2X")
}

/// Checks the elements as they will be after the edits. One outcome for each rule.
pub fn check(
    m: &Model,
    rules: &[Rule],
    edits: &[Edit],
    progress: &(dyn Fn(f32) + Sync),
) -> Result<Vec<Outcome>, String> {
    let c = Checker::new(m, edits);
    let mut out = Vec::new();
    for (k, r) in rules.iter().enumerate() {
        progress(k as f32 / rules.len() as f32);
        out.push(c.check(r).map_err(|e| format!("{}: {e}", r.name))?);
    }
    progress(1.0);
    Ok(out)
}

// ----- files -----------------------------------------------------------------------------------

const INFO: [&str; 7] = [
    "copyright",
    "version",
    "description",
    "author",
    "date",
    "purpose",
    "milestone",
];

pub fn read(path: &std::path::Path) -> Result<Rules, String> {
    parse(&std::fs::read(path).map_err(|e| e.to_string())?)
}

pub fn parse(data: &[u8]) -> Result<Rules, String> {
    let n = Node::parse(data)?;
    if n.name != "ids" {
        return Err("this is not an IDS file".into());
    }
    let mut out = Rules::default();
    if let Some(i) = n.child("info") {
        out.title = i.text_of("title");
        let texts = INFO.map(|k| (k.to_string(), i.text_of(k)));
        out.info = texts.into_iter().filter(|t| !t.1.is_empty()).collect();
    }
    for s in n
        .child("specifications")
        .iter()
        .flat_map(|s| s.all("specification"))
    {
        let text = |k: &str| s.attr(k).unwrap_or_default().to_string();
        let name = text("name");
        let bad = |e: String| format!("“{name}”: {e}");
        let a = s
            .child("applicability")
            .ok_or_else(|| bad("it says nothing about which elements".into()))?;
        let min = a.attr("minOccurs").or(s.attr("minOccurs"));
        let max = a.attr("maxOccurs").or(s.attr("maxOccurs"));
        let mut r = Rule {
            description: text("description"),
            instructions: text("instructions"),
            identifier: text("identifier"),
            versions: text("ifcVersion")
                .split_whitespace()
                .map(Into::into)
                .collect(),
            elements: match (min, max) {
                (_, Some("0")) => Presence::Prohibited,
                (Some("0"), _) => Presence::Optional,
                _ => Presence::Required,
            },
            ..Default::default()
        };
        for f in &a.children {
            r.about.push(facet(f).map_err(bad)?);
        }
        for f in s.child("requirements").iter().flat_map(|q| &q.children) {
            r.must.push(Need {
                facet: facet(f).map_err(bad)?,
                kind: match f.attr("cardinality") {
                    Some("optional") => Kind::IfPresent,
                    Some("prohibited") => Kind::MustNot,
                    _ => Kind::Must,
                },
                instructions: f.attr("instructions").unwrap_or_default().into(),
            });
        }
        r.name = name;
        out.rules.push(r);
    }
    Ok(out)
}

fn facet(n: &Node) -> Result<Facet, String> {
    let maybe = |n: &Node, k: &str| n.child(k).map(test).transpose();
    let need = |n: &Node, k: &str| maybe(n, k)?.ok_or(format!("{} has no {k}", n.name));
    Ok(match n.name.as_str() {
        "entity" => Facet::Entity(need(n, "name")?, maybe(n, "predefinedType")?),
        "attribute" => Facet::Attribute(need(n, "name")?, maybe(n, "value")?),
        "property" => Facet::Property {
            set: need(n, "propertySet")?,
            name: match n.child("baseName") {
                Some(_) => need(n, "baseName")?,
                // (So in older versions.)
                None => need(n, "name")?,
            },
            value: maybe(n, "value")?,
            data_type: n.attr("dataType").unwrap_or_default().into(),
        },
        "material" => Facet::Material(maybe(n, "value")?),
        "classification" => Facet::Classification {
            system: maybe(n, "system")?,
            value: maybe(n, "value")?,
        },
        "partOf" => {
            let e = n.child("entity").ok_or("partOf has no entity")?;
            Facet::PartOf {
                relation: n.attr("relation").unwrap_or_default().into(),
                class: need(e, "name")?,
                predefined: maybe(e, "predefinedType")?,
            }
        }
        x => return Err(format!("“{x}” is not known")),
    })
}

fn test(n: &Node) -> Result<Test, String> {
    if let Some(s) = n.child("simpleValue") {
        return Ok(Test::Is(s.text.clone()));
    }
    let Some(r) = n.child("restriction") else {
        return Err(format!("{} has no value", n.name));
    };
    let all = |k: &str| -> Vec<String> {
        let v = r.all(k).filter_map(|x| x.attr("value"));
        v.map(Into::into).collect()
    };
    let number = |k: &str| match r.child(k).and_then(|x| x.attr("value")) {
        Some(v) => match v.trim().parse::<f64>() {
            Ok(x) => Ok(Some(x)),
            Err(_) => Err(format!("“{v}” is not a number")),
        },
        None => Ok(None),
    };
    let one = |with: &str, without: &str| -> Result<_, String> {
        let a = number(with)?.map(|x| (x, true));
        Ok(a.or(number(without)?.map(|x| (x, false))))
    };
    let (list, patterns) = (all("enumeration"), all("pattern"));
    if !list.is_empty() {
        return Ok(Test::OneOf(list));
    }
    if !patterns.is_empty() {
        return Ok(Test::Pattern(patterns));
    }
    let (lo, hi) = (
        one("minInclusive", "minExclusive")?,
        one("maxInclusive", "maxExclusive")?,
    );
    if lo.is_some() || hi.is_some() {
        return Ok(Test::Range(lo, hi));
    }
    let count = |k: &str| Ok::<_, String>(number(k)?.map(|x| x as usize));
    let same = count("length")?;
    let (lo, hi) = (same.or(count("minLength")?), same.or(count("maxLength")?));
    match (lo, hi) {
        // Anything goes.
        (None, None) => Ok(Test::Length(Some(0), None)),
        _ => Ok(Test::Length(lo, hi)),
    }
}

fn put_test(w: &mut Writer, name: &'static str, t: &Test) {
    w.start(name, &[]);
    let number = matches!(t, Test::Range(..));
    let base = [("base", if number { "xs:double" } else { "xs:string" })];
    if let Test::Is(s) = t {
        w.text("simpleValue", s);
    } else {
        w.start("xs:restriction", &base);
        let mut put = |k: &str, v: &str| w.empty(&format!("xs:{k}"), &[("value", v)]);
        match t {
            Test::Is(_) => {}
            Test::OneOf(l) => l.iter().for_each(|x| put("enumeration", x)),
            Test::Pattern(l) => l.iter().for_each(|x| put("pattern", x)),
            Test::Range(lo, hi) => {
                if let Some((x, with)) = lo {
                    let k = if *with {
                        "minInclusive"
                    } else {
                        "minExclusive"
                    };
                    put(k, &x.to_string());
                }
                if let Some((x, with)) = hi {
                    let k = if *with {
                        "maxInclusive"
                    } else {
                        "maxExclusive"
                    };
                    put(k, &x.to_string());
                }
            }
            Test::Length(a, b) if a == b => {
                put("length", &a.unwrap_or(0).to_string());
            }
            Test::Length(a, b) => {
                if let Some(n) = a {
                    put("minLength", &n.to_string());
                }
                if let Some(n) = b {
                    put("maxLength", &n.to_string());
                }
            }
        }
        w.end();
    }
    w.end();
}

fn put_facet(w: &mut Writer, f: &Facet, need: Option<&Need>) {
    let mut attrs: Vec<(&str, &str)> = Vec::new();
    match f {
        Facet::PartOf { relation, .. } if !relation.is_empty() => {
            attrs.push(("relation", relation))
        }
        Facet::Property { data_type, .. } if !data_type.is_empty() => {
            attrs.push(("dataType", data_type))
        }
        _ => {}
    }
    if let Some(n) = need {
        // (A class is always a must.)
        if !matches!(f, Facet::Entity(..)) {
            let part = matches!(f, Facet::PartOf { .. });
            attrs.push((
                "cardinality",
                match n.kind {
                    Kind::MustNot => "prohibited",
                    Kind::IfPresent if !part => "optional",
                    _ => "required",
                },
            ));
        }
        if !n.instructions.is_empty() {
            attrs.push(("instructions", &n.instructions));
        }
    }
    let maybe = |w: &mut Writer, name, t: &Option<Test>| {
        if let Some(t) = t {
            put_test(w, name, t);
        }
    };
    match f {
        Facet::Entity(a, b) => {
            w.start("entity", &attrs);
            put_test(w, "name", a);
            maybe(w, "predefinedType", b);
        }
        Facet::Attribute(a, b) => {
            w.start("attribute", &attrs);
            put_test(w, "name", a);
            maybe(w, "value", b);
        }
        Facet::Property {
            set, name, value, ..
        } => {
            w.start("property", &attrs);
            put_test(w, "propertySet", set);
            put_test(w, "baseName", name);
            maybe(w, "value", value);
        }
        Facet::Material(v) => {
            w.start("material", &attrs);
            maybe(w, "value", v);
        }
        Facet::Classification { system, value } => {
            w.start("classification", &attrs);
            maybe(w, "value", value);
            let any = Test::Pattern(vec![".*".into()]);
            put_test(w, "system", system.as_ref().unwrap_or(&any));
        }
        Facet::PartOf {
            class, predefined, ..
        } => {
            w.start("partOf", &attrs);
            w.start("entity", &[]);
            put_test(w, "name", class);
            maybe(w, "predefinedType", predefined);
            w.end();
        }
    }
    w.end();
}

/// The order they have in a file.
fn order(f: &Facet) -> u8 {
    match f {
        Facet::Entity(..) => 0,
        Facet::PartOf { .. } => 1,
        Facet::Classification { .. } => 2,
        Facet::Attribute(..) => 3,
        Facet::Property { .. } => 4,
        Facet::Material(_) => 5,
    }
}

pub fn write(path: &std::path::Path, rules: &Rules) -> Result<(), String> {
    crate::drawing::write(path, text(rules).as_bytes())
}

/// The rules as an IDS file.
pub fn text(rules: &Rules) -> String {
    const SPACE: &str = "http://standards.buildingsmart.org/IDS";
    let mut w = Writer::default();
    let place = format!("{SPACE} {SPACE}/1.0/ids.xsd");
    w.start(
        "ids",
        &[
            ("xmlns", SPACE),
            ("xmlns:xs", "http://www.w3.org/2001/XMLSchema"),
            ("xmlns:xsi", "http://www.w3.org/2001/XMLSchema-instance"),
            ("xsi:schemaLocation", &place),
        ],
    );
    w.start("info", &[]);
    let title = if rules.title.is_empty() {
        "Rules"
    } else {
        &rules.title
    };
    w.text("title", title);
    for k in INFO {
        if let Some((_, t)) = rules.info.iter().find(|i| i.0 == k) {
            w.maybe(k, t);
        }
    }
    w.end();
    w.start("specifications", &[]);
    for r in &rules.rules {
        let versions = match r.versions.is_empty() {
            true => "IFC2X3 IFC4 IFC4X3_ADD2".to_string(),
            false => r.versions.join(" "),
        };
        let mut attrs = vec![("name", r.name.as_str()), ("ifcVersion", &versions)];
        for (k, v) in [
            ("identifier", &r.identifier),
            ("description", &r.description),
            ("instructions", &r.instructions),
        ] {
            if !v.is_empty() {
                attrs.push((k, v));
            }
        }
        w.start("specification", &attrs);
        let (min, max) = match r.elements {
            Presence::Optional => ("0", "unbounded"),
            Presence::Required => ("1", "unbounded"),
            Presence::Prohibited => ("0", "0"),
        };
        w.start("applicability", &[("minOccurs", min), ("maxOccurs", max)]);
        let mut about: Vec<&Facet> = r.about.iter().collect();
        about.sort_by_key(|f| order(f));
        about.into_iter().for_each(|f| put_facet(&mut w, f, None));
        w.end();
        if !r.must.is_empty() {
            w.start("requirements", &[]);
            let mut must: Vec<&Need> = r.must.iter().collect();
            must.sort_by_key(|n| order(&n.facet));
            must.into_iter()
                .for_each(|n| put_facet(&mut w, &n.facet, Some(n)));
            w.end();
        }
        w.end();
    }
    w.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_and_tests() {
        let fits = |t: Test, v: Found| Ready::new(&t).unwrap().fits(&v);
        let t = |s: &str| Found::Text(s.into());
        assert!(fits(Test::Is("42".into()), Found::Number(42.0)));
        assert!(fits(Test::Is("0.3".into()), Found::Number(0.30000000001)));
        assert!(!fits(Test::Is("a".into()), t("A")));
        assert!(fits(Test::Is("true".into()), Found::Bool(true)));
        assert!(!fits(Test::Is("FALSE".into()), Found::Bool(true)));
        assert!(fits(
            Test::OneOf(vec!["x".into(), "3".into()]),
            Found::Number(3.0)
        ));
        assert!(fits(
            Test::Range(Some((1.0, false)), None),
            Found::Number(1.1)
        ));
        assert!(!fits(
            Test::Range(Some((1.0, false)), None),
            Found::Number(1.0)
        ));
        assert!(fits(Test::Length(Some(2), Some(2)), t("éa")));
        assert!(fits(
            Test::Is("b".into()),
            Found::Many(vec![t("a"), t("b")])
        ));
    }

    #[test]
    fn patterns_of_xml_schemas() {
        let fits = |p: &str, v: &str| pattern(p).unwrap().is_match(v);
        assert!(fits("W[0-9]{2}|X", "W01"));
        assert!(!fits("W[0-9]{2}|X", "aX"));
        assert!(fits("[a-z-[aeiou]]+", "bcd"));
        assert!(!fits("[a-z-[aeiou]]+", "bad"));
        assert!(fits("$1^", "$1^"));
        assert!(fits(r"\i\c*", "a-1"));
        assert!(pattern("(").is_err());
    }

    #[test]
    fn files_there_and_back() {
        let rule = Rule {
            name: "Beams & <co>".into(),
            versions: vec!["IFC2X3".into(), "IFC4".into()],
            elements: Presence::Required,
            about: vec![
                Facet::Entity(
                    Test::OneOf(vec!["IFCBEAM".into(), "IFCCOLUMN".into()]),
                    None,
                ),
                Facet::Attribute(
                    Test::Is("Name".into()),
                    Some(Test::Pattern(vec!["B.*".into()])),
                ),
            ],
            must: vec![
                Need {
                    facet: Facet::Property {
                        set: Test::Is("Pset_BeamCommon".into()),
                        name: Test::Is("Span".into()),
                        value: Some(Test::Range(Some((1.0, true)), Some((12.5, false)))),
                        data_type: "IFCPOSITIVELENGTHMEASURE".into(),
                    },
                    kind: Kind::IfPresent,
                    instructions: "In metres".into(),
                },
                Need {
                    facet: Facet::Material(Some(Test::Length(None, Some(8)))),
                    kind: Kind::MustNot,
                    instructions: String::new(),
                },
            ],
            ..Default::default()
        };
        let rules = Rules {
            title: "T".into(),
            info: vec![("purpose".into(), "Test".into())],
            rules: vec![rule],
        };
        assert_eq!(parse(text(&rules).as_bytes()).unwrap(), rules);
        assert!(parse(b"<a/>").is_err());
    }
}
