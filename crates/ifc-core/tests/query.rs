use ifc_core::query::{matches, Cond};
use ifc_core::Model;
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
