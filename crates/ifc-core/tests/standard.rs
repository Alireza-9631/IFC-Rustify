//! Shapes and places of the IFC standard, one of each kind, with the size and volume they should
//! have. The numbers in standard_shapes.csv follow from the definitions in the standard: guid, name,
//! lowest and highest corner, volume in m³ (empty: not compared).

use ifc_core::{geometry, Model};
use std::path::PathBuf;

#[test]
fn shapes_are_as_the_standard_says() {
    let data = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    let m = Model::open(&data.join("standard_shapes.ifc"), &|_, _| {}).unwrap();
    let g = geometry::build(&m, &|_| {});
    let list = std::fs::read_to_string(data.join("standard_shapes.csv")).unwrap();
    let mut wrong = Vec::new();
    for line in list.lines() {
        let cols: Vec<&str> = line.split(';').collect();
        let name = cols[1];
        let product = m.product_by_guid(cols[0]).unwrap() as usize;
        let b = g.product_bounds[product];
        for k in 0..6 {
            let Ok(want) = cols[2 + k].parse::<f64>() else {
                continue;
            };
            let got = b[k] as f64 + g.origin[k % 3];
            // (NaN: there is no shape. Round things have flat sides: a centimetre is allowed.)
            if got.is_nan() || (got - want).abs() > 0.011 {
                wrong.push(format!("{name}: side {k} at {got}, not {want}"));
            }
        }
        if let Ok(want) = cols[8].parse::<f64>() {
            let got = g.quantities[product].volume;
            if got.is_nan() || (got - want).abs() > 0.006 * want {
                wrong.push(format!("{name}: volume {got}, not {want}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(list.lines().count() >= 60);
}
