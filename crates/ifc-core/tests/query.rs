use ifc_core::query::{data_of, matches, similar, values, Cond, Field};
use ifc_core::{Edit, Model, Value};
use std::path::PathBuf;

fn count(m: &Model, conds: &[&str]) -> usize {
    let c: Vec<Cond> = conds.iter().map(|s| Cond::parse(s).unwrap()).collect();
    matches(m, &c, &[], &|_| {}).iter().filter(|&&b| b).count()
}

#[test]
fn select_by_class_attributes_and_properties() {
    for f in ["small_ifc4.ifc", "small_ifc2x3.ifc"] {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/data")
            .join(f);
        let m = Model::open(&path, &|_, _| {}).unwrap();
        let walls = count(&m, &["Class = IfcWall"]);
        assert_eq!(walls, 6, "{f}");
        assert_eq!(
            count(&m, &["Pset_WallCommon.FireRating = rei60"]),
            walls,
            "{f}"
        );
        assert_eq!(count(&m, &["FireRating exists"]), walls, "{f}");
        assert_eq!(count(&m, &["*.IsExternal = true"]), walls, "{f}");
        assert_eq!(
            count(&m, &["Class = IfcWall", "FireRating missing"]),
            0,
            "{f}"
        );
        assert_eq!(count(&m, &["Owner = Dept 1"]), 6, "{f}");
        assert_eq!(count(&m, &["Pset_Custom.Note ~ café"]), 12, "{f}");
        assert_eq!(count(&m, &["Pset_Other.Note ~ café"]), 0, "{f}");
        // From the type: 12 tables and the type itself.
        assert_eq!(
            count(&m, &["Pset_FurnitureTypeCommon.Reference = T-1000"]),
            13,
            "{f}"
        );
        assert_eq!(count(&m, &["Tag ^= W0"]), 3, "{f}");
        assert_eq!(count(&m, &["Class = IfcWall", "Tag = w01"]), 1, "{f}");
        assert_eq!(count(&m, &["Name ~ table", "Class != IfcWall"]), 13, "{f}"); // 12 tables + the type
                                                                                 // Subtypes: IfcBuildingElement (IFC2X3) / IfcBuiltElement (IFC4) covers walls and more.
        assert!(count(&m, &["Class = IfcProduct"]) > walls, "{f}");
    }
}

/// Everything that is offered for an element must be found again, also by other elements.
#[test]
fn similar_by_any_data() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    for f in std::fs::read_dir(dir).unwrap() {
        let path = f.unwrap().path();
        if path.extension().is_none_or(|e| e != "ifc") {
            continue;
        }
        let m = Model::open(&path, &|_, _| {}).unwrap();
        let mut known = std::collections::HashMap::new();
        for p in 0..m.products.len() as u32 {
            let data = data_of(&m, p, &[]);
            assert!(data.iter().any(|(f, _)| *f == Field::Class));
            for (f, text) in &data {
                let v = known.entry(f.text()).or_insert_with(|| values(&m, f, &[]));
                assert_eq!(&v.texts[v.of[p as usize] as usize], text, "{path:?} {f:?}");
            }
        }
        // With several fields: those that fit each of them.
        let p = m.products.len() as u32 / 2;
        let all: Vec<Field> = data_of(&m, p, &[]).into_iter().map(|d| d.0).collect();
        for two in all.windows(2) {
            let hits = |f: &[Field]| similar(&m, p, f, &[]).unwrap().0;
            let (a, b) = (hits(&two[..1]), hits(&two[1..]));
            let both: Vec<bool> = a.iter().zip(&b).map(|(a, b)| *a && *b).collect();
            assert!(both[p as usize]);
            assert_eq!(hits(two), both, "{two:?}");
        }
    }
}

#[test]
fn similar_with_changes_and_numbers() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/small_ifc4.ifc");
    let m = Model::open(&path, &|_, _| {}).unwrap();
    let walls = matches(&m, &[Cond::parse("Class = IfcWall").unwrap()], &[], &|_| {});
    let walls: Vec<u32> = (0..walls.len() as u32)
        .filter(|&i| walls[i as usize])
        .collect();
    let rec = |k: usize| m.products[walls[k] as usize].rec;
    let fields = [Field::Class, Field::parse("Mine.Length")];
    let one = |k: usize, x: &str| {
        let v = ifc_core::NewProp::parse("IfcReal", x).unwrap();
        Edit::add_prop(vec![rec(k)], "Mine", "Length", v)
    };
    let edits = [
        one(0, "6000.0"),
        one(1, "6000.0004"),
        one(2, "6000.2"),
        one(3, "6000"),
    ];
    let (hits, own) = similar(&m, walls[0], &fields, &edits).unwrap();
    let found: Vec<u32> = (0..hits.len() as u32)
        .filter(|&i| hits[i as usize])
        .collect();
    assert_eq!(found, [walls[0], walls[1], walls[3]]);
    assert_eq!(own, ["IfcWall", "6000"]);
    // One without this property.
    assert_eq!(
        similar(&m, walls[5], &fields, &edits).err(),
        Some(&fields[1])
    );
    // Names are compared as they are written, with unsaved changes.
    let name = |k: usize, x: &str| Edit::SetAttr {
        targets: vec![rec(k)],
        attr: "Name".into(),
        value: Value::Str(x.into()),
    };
    let edits = [name(0, "7.0"), name(1, "7.00"), name(2, "7.0")];
    let (hits, _) = similar(&m, walls[0], &[Field::parse("Name")], &edits).unwrap();
    assert_eq!(hits.iter().filter(|h| **h).count(), 2);
}
