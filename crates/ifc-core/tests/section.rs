//! Cutting the geometry with a plane.
use ifc_core::geometry::{build, Geometry, Instance, MeshF};
use ifc_core::section::{cut, cut_edges, cut_one, edges, hit_cut, raycast, snaps};
use ifc_core::Model;

/// Box from `lo` to `hi`, facing outwards (or inwards).
fn cube(m: &mut MeshF, lo: [f32; 3], hi: [f32; 3], outwards: bool) {
    let b = m.positions.len() as u32;
    for i in 0..8 {
        m.positions
            .push([0, 1, 2].map(|k| if i >> k & 1 == 0 { lo[k] } else { hi[k] }));
    }
    let quads = [
        [0, 2, 3, 1],
        [4, 5, 7, 6],
        [0, 1, 5, 4],
        [2, 6, 7, 3],
        [0, 4, 6, 2],
        [1, 3, 7, 5],
    ];
    for [p, q, r, s] in quads {
        for t in [[p, q, r], [p, r, s]] {
            let t = if outwards { t } else { [t[0], t[2], t[1]] };
            m.indices.extend(t.map(|i| b + i));
        }
    }
}

fn model(inline: Vec<MeshF>) -> Geometry {
    Geometry {
        product_bounds: vec![[-100., -100., -100., 100., 100., 100.]; inline.len()],
        bounds: [-100., -100., -100., 100., 100., 100.],
        inline: (0..).zip(inline.into_iter().map(Into::into)).collect(),
        ..Default::default()
    }
}

/// Area of the triangles of a cut.
fn filled(c: &ifc_core::section::Cut) -> f64 {
    let p = |i: u32| glam::Vec3::from(c.points[i as usize]).as_dvec3();
    c.triangles
        .chunks_exact(3)
        .map(|t| (p(t[1]) - p(t[0])).cross(p(t[2]) - p(t[0])).length() * 0.5)
        .sum()
}

fn close(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-3 * b.abs().max(1.0), "{a} is not {b}");
}

#[test]
fn cuts_solids_tubes_and_nested_bodies() {
    let z = [0.0, 0.0, 1.0];
    let mut solid = MeshF::default();
    cube(&mut solid, [0.; 3], [4., 3., 2.], true);
    // A hollow box with another solid inside the hole.
    let mut hollow = MeshF::default();
    cube(&mut hollow, [0.; 3], [10.; 3], true);
    cube(&mut hollow, [1., 1., -1.], [9., 9., 11.], false);
    cube(&mut hollow, [4.; 3], [6.; 3], true);
    // Two bodies side by side, sharing a face.
    let mut pair = MeshF::default();
    cube(&mut pair, [0.; 3], [2.; 3], true);
    cube(&mut pair, [2., 0., 0.], [5., 2., 2.], true);
    // Inside out.
    let mut inverted = MeshF::default();
    cube(&mut inverted, [0.; 3], [4., 3., 2.], false);
    // Open: a side is missing.
    let mut open = solid.clone();
    open.indices.truncate(30);
    let g = model(vec![solid, hollow, pair, inverted, open]);
    // z = 0 and z = 2 go exactly through faces.
    for pos in [0.5, 1.0, 1.999] {
        let c = cut(&g, z, pos);
        assert_eq!(c.len(), 5);
        for (k, want) in [(0, 12.0), (2, 10.0), (3, 12.0)] {
            close(c[k].area, want);
            close(filled(&c[k]), want);
        }
        close(filled(&c[1]), 36.0);
        assert!(c[4].triangles.is_empty() && !c[4].lines.is_empty());
    }
    close(filled(&cut(&g, z, 5.0)[0]), 40.0);
    close(filled(&cut(&g, z, 2.0)[0]), 12.0);
    assert_eq!(cut(&g, z, 0.0).len(), 1); // only the opening of the hollow box, below z = 0
                                          // A slanted plane.
    let n = glam::DVec3::new(1.0, 0.0, 1.0).normalize();
    let c = cut(&g, n.to_array(), n.dot(glam::DVec3::new(1.0, 0.0, 1.0)));
    close(filled(&c[0]), 3.0 * 8f64.sqrt());
}

/// A cut along a face of a turned box, far from the origin where rounding is worst.
#[test]
fn cutting_along_a_face_is_clean() {
    let q = glam::Quat::from_euler(glam::EulerRot::XYZ, 0.3, 0.5, 0.7);
    let mut m = MeshF::default();
    cube(&mut m, [0.; 3], [4., 3., 2.], true);
    // A fine grid of points on the top face.
    m.indices.truncate(30);
    let top = m.positions.len() as u32;
    for i in 0..=20u32 {
        for j in 0..=20u32 {
            m.positions.push([i as f32 * 0.2, j as f32 * 0.15, 2.0]);
            if i < 20 && j < 20 {
                let a = top + i * 21 + j;
                m.indices.extend([a, a + 21, a + 22, a, a + 22, a + 1]);
            }
        }
    }
    let at = |p: glam::Vec3| q * p + glam::Vec3::new(90.0, -80.0, 70.0);
    for p in &mut m.positions {
        *p = at((*p).into()).to_array();
    }
    let n = (q * glam::Vec3::Z).as_dvec3().normalize();
    let pos = n.dot(at(glam::Vec3::new(1.0, 1.0, 2.0)).as_dvec3());
    let c = cut(&model(vec![m]), n.to_array(), pos);
    assert!(
        c.len() == 1 && c[0].lines.len() < 20,
        "{}",
        c[0].lines.len()
    );
}

#[test]
fn instances_are_placed_and_mirrored() {
    let mut m = MeshF::default();
    cube(&mut m, [0.; 3], [1., 2., 3.], true);
    let inst = |product, rows| Instance {
        shared: 0,
        product,
        rows,
    };
    let g = Geometry {
        shared: vec![m.into()],
        instances: vec![
            inst(0, [[1., 0., 0., 50.], [0., 1., 0., 0.], [0., 0., 1., 7.]]),
            inst(1, [[-1., 0., 0., 0.], [0., 1., 0., 0.], [0., 0., 2., 7.]]),
        ],
        ..model(vec![])
    };
    let g = Geometry {
        product_bounds: vec![[-100., -100., -100., 100., 100., 100.]; 2],
        ..g
    };
    let c = cut(&g, [1.0, 0.0, 0.0], 50.5);
    assert_eq!((c.len(), c[0].product), (1, 0));
    close(filled(&c[0]), 6.0);
    let c = cut(&g, [1.0, 0.0, 0.0], -0.5);
    assert_eq!((c.len(), c[0].product), (1, 1));
    close(filled(&c[0]), 12.0);
    let (p, n) = raycast(&g, 0, [50.5, 1.0, 90.0], [0.0, 0.0, -1.0], |_| true).unwrap();
    assert_eq!((p[2], n), (10.0, [0.0, 0.0, 1.0]));
    // The top is cut away: the ray reaches the bottom, whose visible side faces up.
    let (p, n) = raycast(&g, 0, [50.5, 1.0, 90.0], [0.0, 0.0, -1.0], |p| p[2] < 9.0).unwrap();
    assert_eq!((p[2], n), (7.0, [0.0, 0.0, 1.0]));
}

/// The areas of parallel cuts add up to the volume of each element.
#[test]
fn cut_areas_add_up_to_volumes() {
    for f in ["geometry_ifc4.ifc", "cuts_ifc2x3.ifc"] {
        let path = format!("{}/tests/data/{f}", env!("CARGO_MANIFEST_DIR"));
        let m = Model::open(path.as_ref(), &|_, _| {}).unwrap();
        check_volumes(&m, build(&m, &|_| {}), 1, 0);
    }
}

/// Checks one in `every` product; `allowed` percent may differ.
fn check_volumes(m: &Model, mut g: Geometry, every: usize, allowed: usize) {
    let mut bad = Vec::new();
    let mut volume = vec![0f64; g.product_bounds.len()];
    let mut add = |p: u32, mesh: &MeshF, rows: Option<&[[f32; 4]; 3]>| {
        let at = |i: u32| {
            let p = glam::Vec3::from(mesh.positions[i as usize]);
            let q = match rows {
                Some(r) => [0, 1, 2]
                    .map(|k| glam::Vec4::from(r[k]).dot(p.extend(1.0)))
                    .into(),
                None => p,
            };
            q.as_dvec3()
        };
        // From a nearby point, for precision.
        let o = at(0);
        volume[p as usize] += mesh
            .indices
            .chunks_exact(3)
            .map(|t| (at(t[0]) - o).dot((at(t[1]) - o).cross(at(t[2]) - o)) / 6.0)
            .sum::<f64>();
    };
    g.inline.iter().for_each(|(p, x)| add(*p, x, None));
    for i in &g.instances {
        add(i.product, &g.shared[i.shared as usize], Some(&i.rows));
    }
    let mut n = 0;
    let bounds = std::mem::take(&mut g.product_bounds);
    for (p, b) in bounds.iter().enumerate().step_by(every) {
        if b[0].is_nan() || volume[p] == 0.0 {
            continue;
        }
        n += 1;
        // Only this element is cut, in 400 slices.
        g.product_bounds = vec![[f32::NAN; 6]; bounds.len()];
        g.product_bounds[p] = *b;
        let h = (b[5] - b[2]) as f64 / 400.0;
        let a: f64 = (0..400)
            .flat_map(|k| cut(&g, [0.0, 0.0, 1.0], b[2] as f64 + (k as f64 + 0.5) * h))
            .map(|c| filled(&c) * h)
            .sum();
        let v = volume[p].abs();
        if (a - v).abs() > 0.02 * v {
            bad.push(format!("{}: cuts give {a}, volume {v}", m.products[p].name));
        }
    }
    assert!(
        bad.len() * 100 <= n * allowed,
        "{} of {n}: {bad:#?}",
        bad.len()
    );
    assert!(n > 2, "{n} checked");
}

/// The same on a real file: `IFC_FILE=model.ifc cargo test -- --ignored`.
#[test]
#[ignore]
fn cut_areas_on_a_real_file() {
    let m = Model::open(std::env::var("IFC_FILE").unwrap().as_ref(), &|_, _| {}).unwrap();
    let g = build(&m, &|_| {});
    let t = std::time::Instant::now();
    let c = cut(
        &g,
        [0.0, 0.0, 1.0],
        (g.bounds[2] + g.bounds[5]) as f64 / 2.0,
    );
    println!("{} elements cut in {:?}", c.len(), t.elapsed());
    check_volumes(&m, g, 40, 2);
}

#[test]
fn points_snap_to_corners_and_edges() {
    let mut m = MeshF::default();
    cube(&mut m, [0.; 3], [4., 3., 2.], true);
    let g = model(vec![m]);
    let e = edges(&g, 0);
    assert_eq!(e.len(), 12, "no diagonals");
    // Seen from straight above, 10 pixels per unit; then with perspective, from a height of 12.
    let flat = |p: [f64; 3]| Some(([p[0] * 10.0, p[1] * 10.0], 1.0));
    let near = |a: [f64; 3], b: [f64; 3]| (0..3).all(|k| (a[k] - b[k]).abs() < 1e-3);
    let s = snaps(&e, [39.0, 29.0], 5.0, flat);
    let corners: Vec<_> = s.iter().filter(|s| s.corner).collect();
    assert_eq!(corners.len(), 2, "top and bottom");
    assert!(corners.iter().any(|s| near(s.point, [4., 3., 2.])));
    let s = snaps(&e, [20.0, 29.0], 5.0, flat);
    assert!(s.len() == 2 && s.iter().all(|s| !s.corner));
    assert!(s
        .iter()
        .any(|s| near(s.point, [2., 3., 2.]) && s.distance == 1.0));
    assert!(snaps(&e, [20.0, 15.0], 5.0, flat).is_empty());
    let eye = |p: [f64; 3]| {
        let w = 12.0 - p[2];
        Some(([p[0] / w * 100.0, p[1] / w * 100.0], w))
    };
    // The upright edge at (4, 3) runs from 33.3 to 40 on the screen; its middle is at 36.36.
    let x = 4.0 / 11.0 * 100.0;
    let s = snaps(&e, [x, x * 0.75], 0.5, eye);
    assert!(s.len() == 1 && near(s[0].point, [4., 3., 1.]), "{s:?}");
    // On a cut surface; where the triangles of a side meet is not a corner.
    let z = [0.0, 0.0, 1.0];
    let c = cut_one(&g, 0, z, 1.0).unwrap();
    let hit = |x| hit_cut(&c, z, [x, 1.0, 9.0], [0.0, 0.0, -1.0]);
    assert!(near(hit(1.0).unwrap(), [1., 1., 1.]) && hit(5.0).is_none());
    let e = cut_edges(&c);
    assert!(e.len() > 4, "sides are cut in two triangles");
    let corner = |x| snaps(&e, x, 3.0, flat).iter().any(|s| s.corner);
    assert!(corner([0.5, 0.5]) && !corner([20.0, 0.5]));
}
