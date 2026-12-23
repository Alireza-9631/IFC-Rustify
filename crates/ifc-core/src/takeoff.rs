//! Writing calculated lengths, areas, volumes and weights into the file, as IFC quantities.
//!
//! They go where the standard wants them (`Qto_BeamBaseQuantities.NetVolume`; `BaseQuantities` in
//! IFC2X3), the others into a set of their own. What the file says already is never changed.
//! Elements with the same numbers share one set.

use crate::edit::{Edit, SavePlan};
use crate::model::{flags, Model};
use crate::props::real_text;
use crate::quantity::Quantity;
use crate::schedule::Writer;
use crate::step::Value;
use rayon::prelude::*;
use rustc_hash::FxHashMap;

/// Length, surface, volume and weight of an element (record), in m, m², m³ and kg.
pub type Sizes = (u32, [Option<f64>; 4]);

/// For what has no place in the standard sets.
pub const OWN_SET: &str = "Calculated quantities";

/// What to write for these products. `wanted`: length, surface, volume and weight.
pub fn sizes(m: &Model, products: &[u32], all: &[Quantity], wanted: [bool; 4]) -> Vec<Sizes> {
    let one = |&p: &u32| {
        let rec = m.products.get(p as usize)?.rec;
        let not = flags::SPATIAL | flags::TYPE_OBJECT | flags::PROJECT;
        if m.flags(rec) & not != 0 {
            return None;
        }
        let q = all.get(p as usize)?;
        let mut of = [q.length, q.area, q.volume, q.weight].map(|x| (x > 0.0).then_some(x));
        for (x, on) in of.iter_mut().zip(wanted) {
            *x = x.filter(|_| on);
        }
        of.iter().any(|x| x.is_some()).then_some((rec, of))
    };
    products.iter().filter_map(one).collect()
}

/// The standard set of a class, and the names of its quantities.
fn standard(class: &str, old: bool) -> Option<(String, [Option<&'static str>; 4])> {
    // Beams and the like are measured along their length; the longest side of a wall or slab may
    // be another than the standard's length.
    let (name, long) = [
        ("Beam", true),
        ("Column", true),
        ("Member", true),
        ("Pile", true),
        ("Wall", false),
        ("Slab", false),
        ("Plate", false),
        ("Footing", false),
    ]
    .into_iter()
    .find(|(n, _)| {
        let rest = class.strip_prefix("IFC").unwrap_or(class);
        let rest = rest.strip_prefix(&n.to_ascii_uppercase());
        rest.is_some_and(|r| matches!(r, "" | "STANDARDCASE" | "ELEMENTEDCASE"))
    })?;
    let set = match old {
        true => "BaseQuantities".to_string(),
        false => format!("Qto_{name}BaseQuantities"),
    };
    let area = match (old, name) {
        (_, "Pile") => None,
        (true, _) => Some("TotalSurfaceArea"),
        (false, _) => Some("NetSurfaceArea"),
    };
    let length = Some("Length").filter(|_| long);
    let area = area.filter(|_| long);
    Some((set, [length, area, Some("NetVolume"), Some("NetWeight")]))
}

const OWN: [&str; 4] = ["Length", "SurfaceArea", "NetVolume", "NetWeight"];

const KINDS: [(&str, &str, &str); 4] = [
    ("IfcQuantityLength", "LengthValue", "LENGTHUNIT"),
    ("IfcQuantityArea", "AreaValue", "AREAUNIT"),
    ("IfcQuantityVolume", "VolumeValue", "VOLUMEUNIT"),
    ("IfcQuantityWeight", "WeightValue", "MASSUNIT"),
];

/// With eight digits: more would only be noise.
fn rounded(x: f64) -> f64 {
    format!("{x:.7e}").parse().unwrap_or(x)
}

/// A quantity set: its name, and per quantity its kind, name and value.
type Set = (String, Vec<(usize, &'static str, u64)>);

pub(crate) fn apply(m: &Model, edits: &[Edit], plan: &mut SavePlan) -> Result<(), String> {
    // A later calculation counts, element by element.
    let mut all: FxHashMap<u32, [Option<f64>; 4]> = FxHashMap::default();
    for e in edits {
        if let Edit::Quantities(l) = e {
            all.extend(l.iter().copied());
        }
    }
    all.retain(|&r, _| !plan.deleted[r as usize]);
    if all.is_empty() {
        return Ok(());
    }
    let units = crate::rules::units(m);
    let factor = KINDS.map(|k| units.get(k.2).copied().filter(|f| *f > 0.0));
    let old = m.schema.name == "IFC2X3";
    let sets: Vec<(u32, Vec<Set>)> = all
        .par_iter()
        .map(|(&r, sizes)| {
            let there = m.property_sets(r);
            let has = |set: &str| there.iter().find(|s| s.name.eq_ignore_ascii_case(set));
            let known = |name: &str| {
                let mut all = there
                    .iter()
                    .filter(|s| s.class.eq_ignore_ascii_case("IfcElementQuantity"));
                all.any(|s| s.props.iter().any(|p| p.name.eq_ignore_ascii_case(name)))
            };
            let standard = standard(m.type_name(r), old);
            let (mut good, mut own) = (Vec::new(), Vec::new());
            for (k, x) in sizes.iter().enumerate() {
                let Some(x) = x else { continue };
                let x = rounded(x / factor[k].unwrap_or(1.0)).to_bits();
                match standard.as_ref().and_then(|s| Some((&s.0, s.1[k]?))) {
                    Some((_, name)) if known(name) => {}
                    // A set of the file is left as it is.
                    Some((set, name)) if has(set).is_none() => good.push((k, name, x)),
                    _ if known(OWN[k]) => {}
                    _ => own.push((k, OWN[k], x)),
                }
            }
            let mut out = Vec::new();
            if let Some((set, _)) = standard.filter(|_| !good.is_empty()) {
                out.push((set, good));
            }
            if !own.is_empty() {
                let mut name = OWN_SET.to_string();
                let mut k = 1;
                while has(&name).is_some() {
                    k += 1;
                    name = format!("{OWN_SET} {k}");
                }
                out.push((name, own));
            }
            (r, out)
        })
        .collect();
    plan.quantities = sets.iter().filter(|x| !x.1.is_empty()).count();
    let mut same: FxHashMap<Set, Vec<u32>> = FxHashMap::default();
    for (r, l) in sets {
        for s in l {
            same.entry(s).or_default().push(r);
        }
    }
    let mut same: Vec<(Set, Vec<u32>)> = same.into_iter().collect();
    for (_, l) in &mut same {
        l.sort_unstable();
    }
    same.sort_unstable_by(|a, b| (a.1[0], &a.0 .0).cmp(&(b.1[0], &b.0 .0)));

    let mut w = Writer::new(m, plan);
    let mut own_units: [Option<u64>; 4] = [None; 4];
    for ((name, list), elements) in same {
        let mut quantities = Vec::new();
        for (k, name, x) in list {
            let (class, attr, kind) = KINDS[k];
            let mut attrs = vec![
                ("Name", Value::string(name)),
                (attr, Value::Real(real_text(f64::from_bits(x)))),
            ];
            // A file that does not say in what it measures this: SI.
            if factor[k].is_none() {
                let id = own_units[k].unwrap_or_else(|| si_unit(&mut w, kind));
                own_units[k] = Some(id);
                attrs.push(("Unit", Value::Ref(id)));
            }
            quantities.push(Value::Ref(w.put(None, class, attrs)));
        }
        let how = "Calculated from the 3D shape by IFC-Rustify";
        let set = vec![
            ("Name", Value::string(&name)),
            ("MethodOfMeasurement", Value::string(how)),
            ("Quantities", Value::List(quantities)),
        ];
        let set = w.put(None, "IfcElementQuantity", set);
        let elements = elements.iter().map(|&r| Value::Ref(m.id(r))).collect();
        let link = vec![
            ("RelatedObjects", Value::List(elements)),
            ("RelatingPropertyDefinition", Value::Ref(set)),
        ];
        w.put(None, "IfcRelDefinesByProperties", link);
    }
    Ok(())
}

fn si_unit(w: &mut Writer, kind: &str) -> u64 {
    let word = |s: &str| Value::Enum(s.into());
    let (prefix, name) = match kind {
        "LENGTHUNIT" => (Value::Null, "METRE"),
        "AREAUNIT" => (Value::Null, "SQUARE_METRE"),
        "VOLUMEUNIT" => (Value::Null, "CUBIC_METRE"),
        _ => (word("KILO"), "GRAM"),
    };
    let attrs = vec![
        ("Dimensions", Value::Derived),
        ("UnitType", word(kind)),
        ("Prefix", prefix),
        ("Name", word(name)),
    ];
    w.put(None, "IfcSIUnit", attrs)
}
