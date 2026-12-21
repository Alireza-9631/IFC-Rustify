//! Compares element bounds with reference bounds computed by IfcOpenShell
//! (tests/data/*_bounds.csv, made with tools/make_geometry_test.py).

use ifc_core::geometry;
use ifc_core::Model;
use std::path::PathBuf;

fn data(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(name)
}

fn check(model: &str, reference: &str) {
    let m = Model::open(&data(model), &|_, _| {}).unwrap();
    let g = geometry::build(&m, &|_| {});
    assert!(g.unsupported.is_empty(), "unsupported: {:?}", g.unsupported);
    let text = std::fs::read_to_string(data(reference)).unwrap();
    let mut n = 0;
    for line in text.lines().filter(|l| !l.is_empty()) {
        let cols: Vec<&str> = line.split(',').collect();
        let (guid, name) = (cols[0], cols[1]);
        let want: Vec<f64> = cols[2..8].iter().map(|v| v.parse().unwrap()).collect();
        let pi = m
            .product_by_guid(guid)
            .unwrap_or_else(|| panic!("{name} not found"));
        let b = g.product_bounds[pi as usize];
        assert!(!b[0].is_nan(), "{name} has no geometry");
        let got: Vec<f64> = (0..6).map(|k| b[k] as f64 + g.origin[k % 3]).collect();
        let size = (0..3).map(|k| want[k + 3] - want[k]).fold(0.0, f64::max);
        // Curves are polygons here, so allow a little slack on curved elements.
        let tol = 0.03 * size + 0.5;
        for k in 0..6 {
            assert!(
                (got[k] - want[k]).abs() <= tol,
                "{name}: bound {k} is {} but IfcOpenShell says {}",
                got[k],
                want[k]
            );
        }
        n += 1;
    }
    assert!(n >= 15);
}

#[test]
fn bounds_match_ifcopenshell_ifc4() {
    check("geometry_ifc4.ifc", "geometry_ifc4_bounds.csv");
}

#[test]
fn bounds_match_ifcopenshell_ifc2x3() {
    check("geometry_ifc2x3.ifc", "geometry_ifc2x3_bounds.csv");
}

#[test]
fn mapped_items_are_instanced() {
    let m = Model::open(&data("small_ifc4.ifc"), &|_, _| {}).unwrap();
    let g = geometry::build(&m, &|_| {});
    assert_eq!(g.shared.len(), 1);
    assert_eq!(g.instances.len(), 12, "12 tables share one mesh");
    assert!(g.triangles > 0);
}
