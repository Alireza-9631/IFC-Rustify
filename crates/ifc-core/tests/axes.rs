//! Grids and road axes as lines: a building with two grids of the same names, a turned wing with a
//! round axis, and a road with a bend that rises by 2 %.

use glam::DVec3;
use ifc_core::{axes, Model};
use std::path::PathBuf;

fn open(name: &str) -> Model {
    let data = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    Model::open(&data.join(name), &|_, _| {}).unwrap()
}

/// In metres from the zero point of the site.
fn near(p: DVec3, to: [f64; 3]) {
    let p = p / 1000.0 - DVec3::new(1000.0, 2000.0, 50.0);
    assert!(p.distance(DVec3::from(to)) < 2e-3, "{p} is not {to:?}");
}

#[test]
fn grids_and_roads_have_lines_and_names() {
    let m = open("axes.ifc");
    let a = axes::read(&m);
    let names: Vec<&str> = a.list.iter().map(|a| a.name.as_str()).collect();
    let building = ["A", "B", "C", "1", "2", "3", "4"];
    let wing = ["P", "Q", "R", ""];
    let mut all: Vec<&str> = [&building[..], &wing, &["Main road"], &building].concat();
    let mut sorted = names.clone();
    all.sort();
    sorted.sort();
    assert_eq!(sorted, all);
    // The road without a line.
    assert_eq!(a.missing, 1);

    let ends = |name: &str, nth: usize| {
        let mut l = a.list.iter().filter(|a| a.name == name);
        let l = l.nth(nth).unwrap();
        (l.points[0], *l.points.last().unwrap(), l.points.len())
    };
    let (p, q, n) = ends("B", 0);
    near(p, [-2.0, 5.0, 0.0]);
    near(q, [20.0, 5.0, 0.0]);
    assert_eq!(n, 2);
    near(ends("B", 1).0, [-2.0, 5.0, 3.5]);

    // Turned by 30 degrees; Q goes the other way.
    let (c, s) = (30f64.to_radians().cos(), 0.5);
    let wing = |x: f64, y: f64| [26.0 + c * x - s * y, s * x + c * y, 0.0];
    near(ends("P", 0).1, wing(10.0, 0.0));
    near(ends("Q", 0).0, wing(10.0, 6.0));
    let (p, q, n) = ends("R", 0);
    near(p, wing(8.0, 0.0));
    near(q, wing(0.0, 8.0));
    assert!((20..200).contains(&n), "{n}");

    // 60 m straight, and 50 m to the left with a radius of 200 m.
    let road = a.list.iter().find(|a| a.road).unwrap();
    let (p, q, n) = ends("Main road", 0);
    near(p, [-30.0, -12.0, 0.0]);
    let (sin, cos) = 0.25f64.sin_cos();
    near(
        q,
        [
            30.0 + 200.0 * sin,
            -12.0 + 200.0 * (1.0 - cos),
            110.0 * 0.02,
        ],
    );
    assert!(n < 100, "{n}");
    assert_eq!(
        m.type_name(m.products[road.product as usize].rec),
        "IFCALIGNMENT"
    );
}

#[test]
fn a_file_without_any() {
    let a = axes::read(&open("standard_shapes_ifc2x3.ifc"));
    assert!(a.list.is_empty() && a.missing == 0);
}
