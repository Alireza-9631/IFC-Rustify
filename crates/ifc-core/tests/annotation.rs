//! Lines, areas and texts of annotations: a floor with a room name, a dimension, a zone, a text on a
//! wall, a circle with its centre, an arrow used twice as large and turned, and a text without a size.

use glam::{DVec2, DVec3};
use ifc_core::annotation::{self, Annotations, Drawn};
use ifc_core::Model;
use std::path::PathBuf;

fn read(name: &str) -> (Model, Annotations) {
    let data = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    let m = Model::open(&data.join(name), &|_, _| {}).unwrap();
    let a = annotation::read(&m);
    (m, a)
}

/// In metres from the zero point of the site.
fn near(p: DVec3, to: [f64; 3]) {
    let p = p / 1000.0 - DVec3::new(500.0, 300.0, 10.0);
    assert!(p.distance(DVec3::from(to)) < 1e-6, "{p} is not {to:?}");
}

fn both(name: &str) -> (Model, Annotations) {
    let (m, a) = read(name);
    let find = |n: &str| -> &Drawn {
        let mut l = a.list.iter();
        let l = l.find(|d| m.products[d.product as usize].name.as_ref() == n);
        l.unwrap_or_else(|| panic!("no {n}"))
    };
    const RED: u32 = 0x0000ff;

    let t = &find("Room").texts[0];
    assert_eq!((t.text.as_str(), t.color), ("Kitchen", Some(RED)));
    assert_eq!((t.across, t.up), (0.5, Some(0.5)));
    near(t.place.w_axis.truncate(), [5.0, 4.0, 0.0]);
    // Its size is that of the style, in millimetres.
    assert!((t.place.x_axis.truncate() - DVec3::X * 600.0).length() < 1e-6);

    let d = find("Dimension");
    assert_eq!(d.lines.len(), 3);
    assert!(d.lines.iter().all(|l| l.0 == Some(0)));
    near(d.lines[0].1[0], [1.0, 1.0, 0.0]);
    near(d.lines[0].1[1], [9.0, 1.0, 0.0]);
    // 2.5 mm on paper, at 1:50.
    let t = &d.texts[0];
    assert!((t.place.x_axis.length() - 125.0).abs() < 1e-6);
    assert_eq!((t.across, t.up), (0.5, Some(0.0)));

    let (color, points, indices) = &find("Zone").areas[0];
    assert_eq!(*color, Some(0x339900));
    let one = |t: &[u32]| {
        let [a, b, c] = [t[0], t[1], t[2]].map(|i| points[i as usize]);
        (b - a).cross(c - a).length() / 2e6
    };
    let area: f64 = indices.chunks_exact(3).map(one).sum();
    assert!((area - 5.0).abs() < 1e-9, "{area}");

    // Standing on a wall; its height follows from the box around two lines.
    let t = &find("On the wall").texts[0];
    assert_eq!((t.text.as_str(), t.color), ("Paint\nblue", None));
    assert!((t.place.y_axis.truncate() - DVec3::Z * 375.0).length() < 1e-6);

    let d = find("Round");
    let (circle, dot) = (&d.lines[0].1, &d.lines[1].1);
    assert!(circle.len() > 30 && circle.first() == circle.last());
    assert_eq!(dot.len(), 2);
    near(dot[0], [7.5, 3.0, 0.0]);
    near(dot[1], [7.5, 3.0, 0.0]);

    let t = &find("Plain").texts[0];
    assert_eq!((t.across, t.up), (0.0, None));
    assert!((t.place.x_axis.length() - 250.0).abs() < 1e-6);
    (m, a)
}

#[test]
fn annotations_of_ifc4x3() {
    let (m, a) = both("annotations.ifc");
    let arrow = a.list.iter();
    let arrow = arrow.map(|d| (m.products[d.product as usize].name.to_string(), d));
    let (_, d) = arrow.into_iter().find(|x| x.0 == "Arrow").unwrap();
    near(d.lines[0].1[0], [9.0, 2.0, 0.0]);
    near(d.lines[0].1[1], [9.0, 4.0, 0.0]);
    // A plane without an end.
    assert_eq!((a.list.len(), a.missing), (7, 1));
}

#[test]
fn annotations_of_ifc2x3() {
    let (_, a) = both("annotations_ifc2x3.ifc");
    assert_eq!((a.list.len(), a.missing), (6, 0));
}

#[test]
fn outlines_have_holes() {
    let square = |a: f64, b: f64| {
        let l = [[a, a], [b, a], [b, b], [a, b]];
        l.map(DVec2::from).to_vec()
    };
    // A ring, with a dot in it.
    let t = annotation::filled(vec![square(4.0, 6.0), square(0.0, 10.0), square(2.0, 8.0)]);
    let one = |t: &[DVec2]| (t[1] - t[0]).perp_dot(t[2] - t[0]).abs() / 2.0;
    let area: f64 = t.chunks_exact(3).map(one).sum();
    assert!((area - (100.0 - 36.0 + 4.0)).abs() < 1e-9, "{area}");
}
