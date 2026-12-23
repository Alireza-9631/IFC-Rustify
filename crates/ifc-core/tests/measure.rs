//! Lines and surfaces of elements, and the distances between them.
use ifc_core::geometry::{Geometry, MeshF};
use ifc_core::measure::{angle, distance, Body, Feature, Index, Shape, Way};

fn add(m: &mut MeshF, t: [[f32; 3]; 3]) {
    let b = m.positions.len() as u32;
    m.positions.extend(t);
    m.indices.extend([b, b + 1, b + 2]);
}

fn quad(m: &mut MeshF, q: [[f32; 3]; 4]) {
    add(m, [q[0], q[1], q[2]]);
    add(m, [q[0], q[2], q[3]]);
}

/// A plate 4 × 3 × 0.2 whose top is made of two parts that do not share corners, and a tube of
/// radius 1 and height 5 around (10, 0).
fn body(product: u32, planes: Vec<([f64; 3], f64)>) -> Body {
    let mut plate = MeshF::default();
    let (x, y, z) = (4.0, 3.0, 0.2);
    quad(
        &mut plate,
        [[0., 0., z], [1., 0., z], [1., y, z], [0., y, z]],
    );
    quad(
        &mut plate,
        [[1., 0., z], [x, 0., z], [x, 1., z], [1., 1., z]],
    );
    quad(&mut plate, [[1., 1., z], [x, 1., z], [x, y, z], [1., y, z]]);
    quad(
        &mut plate,
        [[0., 0., 0.], [0., y, 0.], [x, y, 0.], [x, 0., 0.]],
    );
    quad(
        &mut plate,
        [[0., 0., 0.], [x, 0., 0.], [x, 0., z], [0., 0., z]],
    );
    quad(&mut plate, [[0., y, 0.], [0., y, z], [x, y, z], [x, y, 0.]]);
    quad(
        &mut plate,
        [[0., 0., 0.], [0., 0., z], [0., y, z], [0., y, 0.]],
    );
    quad(&mut plate, [[x, 0., 0.], [x, y, 0.], [x, y, z], [x, 0., z]]);
    let mut tube = MeshF::default();
    let p = |k: usize, z: f32| {
        let a = (k % 72) as f32 * std::f32::consts::TAU / 72.0;
        [10.0 + a.cos(), a.sin(), z]
    };
    for k in 0..72 {
        quad(&mut tube, [p(k, 0.), p(k + 1, 0.), p(k + 1, 5.), p(k, 5.)]);
        add(&mut tube, [[10., 0., 5.], p(k, 5.), p(k + 1, 5.)]);
    }
    let g = Geometry {
        unit: 1.0,
        product_bounds: vec![[-50., -50., -50., 50., 50., 50.]; 2],
        bounds: [-50., -50., -50., 50., 50., 50.],
        inline: vec![(0, plate.into()), (1, tube.into())],
        ..Default::default()
    };
    Body::new(&g, &Index::new(&g), product, planes, 1e-5)
}

fn face(b: &Body, from: [f64; 3], dir: [f64; 3]) -> Feature {
    b.surface(&b.hit(from, dir).unwrap())
}

/// The line nearest to a point, seen from above.
fn line(b: &Body, x: f64, y: f64) -> Feature {
    let flat = |p: [f64; 3]| Some(([p[0], p[1]], 1.0));
    let s = b.snaps([x, y], 0.3, flat);
    let top = s.iter().filter(|s| !s.corner && s.point[2] > 0.1);
    let s = top
        .min_by(|a, b| a.distance.total_cmp(&b.distance))
        .unwrap();
    b.line(s.edge, s.point)
}

fn area(t: &[[[f64; 3]; 3]]) -> f64 {
    let v = |p: [f64; 3]| glam::DVec3::from(p);
    let one = |t: &[[f64; 3]; 3]| (v(t[1]) - v(t[0])).cross(v(t[2]) - v(t[0])).length() * 0.5;
    t.iter().map(one).sum()
}

const DOWN: [f64; 3] = [0.0, 0.0, -1.0];

fn close(a: f64, b: f64) {
    assert!((a - b).abs() < 2e-3, "{a} is not {b}");
}

#[test]
fn whole_lines_and_surfaces() {
    let b = body(0, vec![]);
    for (x, y) in [(0.5, 0.5), (3.0, 0.5), (3.0, 2.0)] {
        let Shape::Flat { normal, triangles } = face(&b, [x, y, 9.0], DOWN).shape else {
            panic!("not flat");
        };
        close(area(&triangles), 12.0);
        close(normal[2], 1.0);
    }
    // The lines between the parts of the top are not edges.
    assert!(b.edges().iter().all(|e| e
        .iter()
        .all(|p| p[2] == 0.0 || p[0] != 1.0 || p[1] % 3.0 == 0.0)));
    // Drawn in two pieces on top.
    let l = line(&b, 0.5, -0.1);
    assert_eq!(
        l.shape,
        line(&b, 3.0, -0.1).shape,
        "the same line at both places"
    );
    close(l.length().unwrap(), 4.0);
    let t = body(1, vec![]);
    let side = face(&t, [10.0, -9.0, 2.0], [0.0, 1.0, 0.0]);
    let Shape::Round(triangles) = &side.shape else {
        panic!("not round");
    };
    assert_eq!(triangles.len(), 144);
    let rim = line(&t, 11.0, 0.05);
    assert!(matches!(&rim.shape, Shape::Curve(e) if e.len() == 72));
    close(rim.length().unwrap(), std::f64::consts::TAU);
    // The rim has no corners, the plate has.
    let flat = |p: [f64; 3]| Some(([p[0], p[1]], 1.0));
    let corners = |b: &Body, at| {
        let s = b.snaps(at, 0.1, flat).into_iter().filter(|s| s.corner);
        s.filter(|s| !b.within_curve(s)).count()
    };
    assert_eq!((corners(&t, [11.0, 0.0]), corners(&b, [4.0, 3.0])), (0, 2));
    // Cut at x = 2, looking at the cut surface and at the rest of the top.
    let c = body(0, vec![([1.0, 0.0, 0.0], 2.0)]);
    let Shape::Flat { triangles, .. } = face(&c, [1.5, 0.5, 9.0], DOWN).shape else {
        panic!("not flat");
    };
    close(area(&triangles), 6.0);
    let Shape::Flat { triangles, .. } = face(&c, [9.0, 1.0, 0.1], [-1.0, 0.0, 0.0]).shape else {
        panic!("not flat");
    };
    close(area(&triangles), 0.6);
}

#[test]
fn distances_between_all_kinds() {
    let (b, t) = (body(0, vec![]), body(1, vec![]));
    let point = |x, y, z| Feature::point([x, y, z]);
    let check = |a: &Feature, b: &Feature, way, length| {
        for d in [distance(a, b), distance(b, a)] {
            assert_eq!(d.way, way, "{} – {}", a.name(), b.name());
            close(d.length(), length);
        }
        distance(a, b)
    };
    let top = face(&b, [1.5, 0.5, 9.0], DOWN);
    let bottom = face(&b, [1.5, 0.5, -9.0], [0.0, 0.0, 1.0]);
    let front = face(&b, [1.0, -9.0, 0.1], [0.0, 1.0, 0.0]);
    let (south, north, west) = (line(&b, 0.5, 0.1), line(&b, 2.0, 3.1), line(&b, 0.1, 1.5));
    check(&point(0., 0., 0.), &point(3., 4., 0.), Way::Direct, 5.0);
    // Beside the end of the line: at a right angle to where it would go on.
    let d = check(&point(6., 2., 0.2), &south, Way::Perpendicular, 2.0);
    close(d.ends[1][0], 6.0);
    close(d.beside[1].unwrap()[0], 4.0);
    let d = check(&point(1., 1., 3.2), &top, Way::Perpendicular, 3.0);
    assert!(d.beside == [None; 2] && d.angle.is_none());
    let d = check(&point(6., 1., 3.2), &top, Way::Perpendicular, 3.0);
    close(d.beside[1].unwrap()[0], 4.0);
    check(&south, &north, Way::Perpendicular, 3.0);
    check(&south, &south, Way::Length, 4.0);
    check(&top, &bottom, Way::Perpendicular, 0.2);
    check(&south, &bottom, Way::Perpendicular, 0.2);
    let d = check(&south, &west, Way::Shortest, 0.0);
    close(d.angle.unwrap(), 90.0);
    close(check(&top, &front, Way::Shortest, 0.0).angle.unwrap(), 90.0);
    // To a round surface: the nearest place on it.
    let side = face(&t, [10.0, -9.0, 2.0], [0.0, 1.0, 0.0]);
    check(&point(5., 0., 2.0), &side, Way::Shortest, 4.0);
    check(&line(&b, 4.1, 1.5), &side, Way::Shortest, 5.0);
    let rim = line(&t, 11.0, 0.05);
    check(&point(13., 0., 5.0), &rim, Way::Shortest, 2.0);
    check(&point(10., 0., 7.0), &rim, Way::Shortest, 5f64.sqrt());
}

#[test]
fn circles_cylinders_areas_and_angles() {
    let turn = glam::DMat3::from_rotation_x(0.7) * glam::DMat3::from_rotation_y(0.4);
    let at = |angle: f64, z: f64| {
        let p = glam::DVec3::new(250.0 * angle.cos(), 250.0 * angle.sin(), z);
        (turn * p + glam::DVec3::new(5000.0, -300.0, 40.0)).to_array()
    };
    let part = |sides: usize, all: f64| {
        let a = |k: usize| all * k as f64 / sides as f64;
        let rim = (0..sides).map(|k| [at(a(k), 0.0), at(a(k + 1), 0.0)]);
        let wall = (0..sides).flat_map(|k| {
            let q = [(k, 0.0), (k + 1, 0.0), (k + 1, 800.0), (k, 800.0)];
            let q = q.map(|(k, z)| at(a(k), z));
            [[q[0], q[1], q[2]], [q[0], q[2], q[3]]]
        });
        let shapes = [Shape::Curve(rim.collect()), Shape::Round(wall.collect())];
        shapes.map(|shape| Feature {
            shape,
            at: at(0.1, 300.0),
        })
    };
    let tau = std::f64::consts::TAU;
    let [rim, wall] = part(24, tau);
    let d = distance(&rim, &rim);
    assert_eq!(d.way, Way::Diameter);
    close(d.length(), 500.0);
    close(rim.length().unwrap(), tau * 250.0);
    close(wall.area().unwrap(), tau * 250.0 * 800.0);
    assert_eq!(distance(&wall, &wall).way, Way::Diameter);
    close(distance(&wall, &wall).length(), 500.0);

    let gap = |a: [f64; 3], b: [f64; 3]| glam::DVec3::from(a).distance(b.into());
    let Shape::Point(c) = rim.centre().unwrap().shape else {
        panic!("a circle has a centre")
    };
    close(gap(c, [5000.0, -300.0, 40.0]), 0.0);
    let axis = wall.centre().unwrap();
    close(axis.length().unwrap(), 800.0);
    // The centre lies on the axis.
    close(distance(&rim.centre().unwrap(), &axis).length(), 0.0);

    let [rim, wall] = part(8, tau / 4.0);
    let d = distance(&rim, &rim);
    assert_eq!(d.way, Way::Radius);
    close(d.length(), 250.0);
    assert_eq!(distance(&wall, &wall).way, Way::Radius);

    // An ellipse and a cone are round, but have no radius.
    let oval = |k: usize| {
        let a = tau * k as f64 / 40.0;
        [300.0 * a.cos(), 200.0 * a.sin(), 0.0]
    };
    let cone = |k: usize| {
        let a = tau * k as f64 / 40.0;
        [200.0 * a.cos(), 200.0 * a.sin(), 0.0]
    };
    let oval = Shape::Curve((0..40).map(|k| [oval(k), oval(k + 1)]).collect());
    let cone = Shape::Round(
        (0..40)
            .map(|k| [cone(k), cone(k + 1), [0.0, 0.0, 300.0]])
            .collect(),
    );
    for shape in [oval, cone] {
        assert!(Feature {
            shape,
            at: [0.0; 3]
        }
        .round()
        .is_none());
    }

    let flat = Feature {
        shape: Shape::Flat {
            normal: [0.0, 0.0, 1.0],
            triangles: vec![
                [[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [4.0, 3.0, 0.0]],
                [[0.0, 0.0, 0.0], [4.0, 3.0, 0.0], [0.0, 3.0, 0.0]],
            ],
        },
        at: [1.0, 1.0, 0.0],
    };
    assert_eq!(distance(&flat, &flat).way, Way::Area(12.0));

    let a = angle([1.0, 0.0, 0.0], [0.0; 3], [-1.0, 1.0, 0.0]);
    close(a.angle.unwrap(), 135.0);
}

/// IFC_FILE=model.ifc cargo test --release -p ifc-core --test measure -- --ignored --nocapture
///
/// Where round edges only meet themselves, no corner may be found.
#[test]
#[ignore]
fn round_edges_of_a_real_file() {
    let file = std::env::var("IFC_FILE").expect("IFC_FILE");
    let m = ifc_core::Model::open(file.as_ref(), &|_, _| {}).unwrap();
    let g = ifc_core::geometry::build(&m, &|_| {});
    let v = |p: [f64; 3]| glam::DVec3::from(p);
    let start = std::time::Instant::now();
    let index = Index::new(&g);
    let (mut bodies, mut round, mut slowest) = (0, 0, 0.0f64);
    let (mut circles, mut curves) = (0, 0);
    for p in 0..g.product_bounds.len() as u32 {
        if g.product_bounds[p as usize][0].is_nan() {
            continue;
        }
        let t = std::time::Instant::now();
        let b = Body::new(&g, &index, p, vec![], 1e-3);
        let edges = b.edges();
        let lines: Vec<_> = (0..edges.len().min(1000))
            .map(|i| b.line(i, edges[i][0]))
            .collect();
        slowest = slowest.max(t.elapsed().as_secs_f64());
        bodies += 1;
        for l in &lines {
            let circle = l.round().filter(|r| r.whole);
            circles += usize::from(circle.is_some());
            curves += usize::from(matches!(l.shape, Shape::Curve(_)));
        }
        if edges.len() > 1000 || !lines.iter().all(|l| matches!(l.shape, Shape::Curve(_))) {
            continue;
        }
        round += 1;
        // From the side, so that nothing lies over anything else.
        let (x, y) = (v([0.6, 0.64, 0.48]), v([-0.8, 0.48, 0.36]));
        let flat = |p: [f64; 3]| Some(([x.dot(v(p)), y.dot(v(p))], 1.0));
        for e in edges {
            let at = flat(e[0]).unwrap().0;
            let found = b.snaps(at, 1e-3 / g.unit * 0.1, flat);
            let corner = found.iter().find(|s| s.corner && !b.within_curve(s));
            assert!(corner.is_none(), "element {p}: {corner:?}");
        }
    }
    println!("{circles} pieces of whole circles, of {curves} of round edges");
    println!(
        "{bodies} elements ({round} with only round edges) in {:.1?}, at most {:.0} ms",
        start.elapsed(),
        slowest * 1e3
    );
}
