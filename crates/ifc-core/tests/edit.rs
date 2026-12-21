use ifc_core::{plan, save_as, Edit, Model, Value};
use std::path::PathBuf;

fn data(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(name)
}

fn count_class(m: &Model, class: &str) -> usize {
    (0..m.len() as u32).filter(|&i| m.is_a(i, class)).count()
}

fn roundtrip(m: &Model, edits: &[Edit]) -> Model {
    let p = plan(m, edits).unwrap();
    let mut out = Vec::new();
    ifc_core::edit::write(m, &p, &mut out, &mut |_| {}).unwrap();
    Model::from_bytes(out).unwrap()
}

#[test]
fn unchanged_save_is_byte_identical() {
    for f in ["small_ifc4.ifc", "small_ifc2x3.ifc"] {
        let bytes = std::fs::read(data(f)).unwrap();
        let m = Model::from_bytes(bytes.clone()).unwrap();
        let p = plan(&m, &[]).unwrap();
        let mut out = Vec::new();
        ifc_core::edit::write(&m, &p, &mut out, &mut |_| {}).unwrap();
        assert_eq!(out, bytes, "{f}");
    }
}

#[test]
fn delete_furniture_keeps_file_consistent() {
    for f in ["small_ifc4.ifc", "small_ifc2x3.ifc"] {
        let m = Model::open(&data(f), &|_, _| {}).unwrap();
        assert_eq!(m.count_dangling_refs(), 0);
        let furniture: Vec<u32> = m
            .products
            .iter()
            .map(|p| p.rec)
            .filter(|&r| m.is_a(r, "IfcFurnishingElement"))
            .collect();
        assert_eq!(furniture.len(), 12);
        let walls_before = count_class(&m, "IfcWall");
        let psets_before = count_class(&m, "IfcPropertySet");

        let out = roundtrip(&m, &[Edit::Delete(furniture)]);
        assert_eq!(out.count_dangling_refs(), 0, "{f}");
        assert_eq!(count_class(&out, "IfcFurnishingElement"), 0);
        assert_eq!(count_class(&out, "IfcMappedItem"), 0);
        assert_eq!(count_class(&out, "IfcWall"), walls_before);
        assert_eq!(count_class(&out, "IfcFurnitureType"), 1, "types are kept");
        // 12 per-table psets go; wall and type psets stay.
        assert_eq!(count_class(&out, "IfcPropertySet"), psets_before - 12);
        // The type's geometry is still there for future use.
        assert_eq!(count_class(&out, "IfcRepresentationMap"), 1);
        assert_eq!(out.spatial_roots().len(), 1);
    }
}

#[test]
fn delete_wall_removes_opening_and_keeps_window() {
    let m = Model::open(&data("small_ifc4.ifc"), &|_, _| {}).unwrap();
    let wall = m
        .products
        .iter()
        .find(|p| m.is_a(p.rec, "IfcWall"))
        .unwrap()
        .rec;
    let stair = m
        .products
        .iter()
        .find(|p| m.is_a(p.rec, "IfcStair"))
        .unwrap()
        .rec;
    let out = roundtrip(&m, &[Edit::Delete(vec![wall, stair])]);
    assert_eq!(out.count_dangling_refs(), 0);
    assert_eq!(count_class(&out, "IfcWall"), 5);
    assert_eq!(count_class(&out, "IfcOpeningElement"), 5);
    assert_eq!(count_class(&out, "IfcWindow"), 6);
    assert_eq!(count_class(&out, "IfcRelFillsElement"), 5);
    assert_eq!(count_class(&out, "IfcStair"), 1);
    assert_eq!(
        count_class(&out, "IfcStairFlight"),
        2,
        "flights of the deleted stair go too"
    );
}

#[test]
fn set_tag_with_unicode() {
    let m = Model::open(&data("small_ifc4.ifc"), &|_, _| {}).unwrap();
    let win = m
        .products
        .iter()
        .find(|p| m.is_a(p.rec, "IfcWindow"))
        .unwrap();
    let guid = win.guid.to_string();
    let out = roundtrip(
        &m,
        &[Edit::SetAttr {
            targets: vec![win.rec],
            attr: "Tag".into(),
            value: Value::string("Fenêtre 'A' 床"),
        }],
    );
    let p = &out.products[out.product_by_guid(&guid).unwrap() as usize];
    assert_eq!(&*p.tag, "Fenêtre 'A' 床");
}

#[test]
fn refuses_to_overwrite_open_file() {
    let m = Model::open(&data("small_ifc4.ifc"), &|_, _| {}).unwrap();
    let p = plan(&m, &[]).unwrap();
    assert!(save_as(&m, &p, &data("small_ifc4.ifc"), &mut |_| {}).is_err());
}
