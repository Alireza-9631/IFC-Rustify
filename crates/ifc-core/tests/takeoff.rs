use ifc_core::takeoff::{sizes, OWN_SET};
use ifc_core::{quantity, Edit, Model};

fn model(name: &str) -> Model {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/");
    Model::open(format!("{dir}{name}").as_ref(), &|_, _| {}).unwrap()
}

fn saved(m: &Model, edits: &[Edit]) -> Model {
    let plan = ifc_core::plan(m, edits).unwrap();
    let mut out = Vec::new();
    ifc_core::edit::write(m, &plan, &mut out, &mut |_| {}).unwrap();
    let new = Model::from_bytes(out).unwrap();
    assert_eq!(new.count_dangling_refs(), 0);
    new
}

fn written(m: &Model, wanted: [bool; 4]) -> Edit {
    let all: Vec<u32> = (0..m.products.len() as u32).collect();
    Edit::Quantities(sizes(m, &all, &quantity::calculate(m), wanted).into())
}

/// (Set, quantity, value) of an element.
fn quantities(m: &Model, p: u32) -> Vec<(String, String, f64)> {
    let sets = m.property_sets(m.products[p as usize].rec).into_iter();
    sets.filter(|s| s.class.eq_ignore_ascii_case("IfcElementQuantity"))
        .flat_map(|s| {
            let of = s.props.into_iter();
            of.map(move |p| {
                let kinds = ["LengthValue", "AreaValue", "VolumeValue", "WeightValue"];
                let v = kinds.iter().find_map(|k| m.attr(p.rec, k));
                (s.name.clone(), p.name, v.unwrap().as_f64().unwrap())
            })
        })
        .collect()
}

#[test]
fn quantities_are_written_in_the_units_of_the_file() {
    for name in ["geometry_ifc4.ifc", "geometry_ifc2x3.ifc"] {
        let m = model(name);
        let q = quantity::calculate(&m);
        let new = saved(&m, &[written(&m, [true; 4])]);
        let unit = ifc_core::geometry::build(&m, &|_| {}).unit;
        let mut seen = 0;
        for (p, x) in m.products.iter().enumerate() {
            let r = new.product_by_guid(&x.guid).unwrap();
            let before = quantities(&m, p as u32);
            for (set, name, v) in quantities(&new, r) {
                if before.contains(&(set.clone(), name.clone(), v)) {
                    continue;
                }
                let own = set == OWN_SET;
                let base = set == "BaseQuantities" || set.starts_with("Qto_");
                assert!(own || base, "{set}");
                let real = match name.as_str() {
                    "Length" => q[p].length / unit,
                    "NetVolume" => q[p].volume,
                    "NetWeight" => q[p].weight,
                    _ => q[p].area,
                };
                assert!((v / real - 1.0).abs() < 1e-6, "{name} {v} {real}");
                seen += 1;
            }
        }
        assert!(seen > 30, "{seen}");
        // Again: everything is there already.
        let again = saved(&new, &[written(&new, [true; 4])]);
        assert_eq!(again.len(), new.len());
    }
}

#[test]
fn a_known_beam() {
    let m = model("geometry_ifc4.ifc");
    let beam = |m: &Model| {
        let all = m.products.iter();
        let p = all.clone().position(|p| m.type_name(p.rec) == "IFCBEAM");
        p.unwrap() as u32
    };
    let new = saved(&m, &[written(&m, [true, false, true, false])]);
    let q = quantities(&new, beam(&new));
    let names: Vec<_> = q.iter().map(|x| (x.0.as_str(), x.1.as_str())).collect();
    let set = "Qto_BeamBaseQuantities";
    assert_eq!(names, [(set, "Length"), (set, "NetVolume")]);
}
