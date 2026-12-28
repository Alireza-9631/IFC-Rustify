//! Drawings of sections.
use glam::{DMat4, DVec2, DVec3};
use ifc_core::dims::Dim;
use ifc_core::drawing::{draw, dxf, extent, pdf, Drawing, Options, Plane, Sheet, Source, PAPERS};
use ifc_core::geometry::{Geometry, MeshF};

/// A closed box, facing outwards.
fn block(lo: [f32; 3], hi: [f32; 3]) -> MeshF {
    let mut m = MeshF::default();
    for i in 0..8 {
        m.positions
            .push([0, 1, 2].map(|k| if i >> k & 1 == 0 { lo[k] } else { hi[k] }));
    }
    for [p, q, r, s] in [
        [0, 2, 3, 1],
        [4, 5, 7, 6],
        [0, 1, 5, 4],
        [2, 6, 7, 3],
        [0, 4, 6, 2],
        [1, 3, 7, 5],
    ] {
        m.indices.extend([p, q, r, p, r, s]);
    }
    m
}

fn tube() -> MeshF {
    let mut m = MeshF::default();
    let n = 48;
    for i in 0..n {
        let a = i as f32 / n as f32 * std::f32::consts::TAU;
        m.positions.push([10.0 + a.cos(), a.sin(), 0.0]);
        m.positions.push([10.0 + a.cos(), a.sin(), 8.0]);
    }
    for i in 0..n {
        let [a, b] = [i * 2, (i + 1) % n * 2];
        m.indices.extend([a, b, b + 1, a, b + 1, a + 1]);
        if i > 0 && i + 1 < n {
            m.indices.extend([0, b, a, 1, a + 1, b + 1]);
        }
    }
    m
}

fn model(meshes: Vec<MeshF>) -> Geometry {
    let bounds = |m: &MeshF| {
        let mut b = [f32::MAX, f32::MAX, f32::MAX, f32::MIN, f32::MIN, f32::MIN];
        for p in &m.positions {
            for k in 0..3 {
                b[k] = b[k].min(p[k]);
                b[k + 3] = b[k + 3].max(p[k]);
            }
        }
        b
    };
    Geometry {
        product_bounds: meshes.iter().map(bounds).collect(),
        bounds: [-100., -100., -100., 100., 100., 100.],
        inline: (0..).zip(meshes.into_iter().map(Into::into)).collect(),
        unit: 1.0,
        ..Default::default()
    }
}

fn drawn(g: &Geometry, normal: DVec3, pos: f64, behind: Option<f64>, others: &[Plane]) -> Drawing {
    let source = Source {
        geometry: g,
        place: DMat4::IDENTITY,
        show: &|_| true,
        kind: &|p| format!("Kind {p}"),
        text: &|p| Some((format!("T{p}"), p as u64)),
    };
    let o = Options {
        plane: Plane { normal, pos },
        behind,
        unit: 1.0,
    };
    draw(&[source], &o, others, &|_| {})
}

fn length(d: &Drawing, cut: bool) -> f64 {
    let lines = d.lines.iter().filter(|l| l.cut == cut);
    lines.map(|l| l.ends[0].distance(l.ends[1])).sum()
}

#[test]
fn plan_of_a_block() {
    // From above: a cut block of 4 x 2, and one below it that sticks out by 1 on the right.
    let g = model(vec![
        block([0., 0., 0.], [4., 2., 3.]),
        block([1., 0.5, -2.], [5., 1.5, -1.]),
    ]);
    let d = drawn(&g, DVec3::Z, 1.0, Some(100.0), &[]);
    assert_eq!(d.cut, 1);
    assert!((length(&d, true) - 12.0).abs() < 1e-6);
    let area: f64 = d
        .fills
        .iter()
        .map(|t| (t[1] - t[0]).perp_dot(t[2] - t[0]).abs() / 2.0)
        .sum();
    assert!((area - 8.0).abs() < 1e-6, "{area}");
    // The lower one: 1 along both sides and 1 across. What is under the cut one is hidden.
    let below: f64 = d
        .lines
        .iter()
        .filter(|l| !l.cut && l.kind == 1)
        .map(|l| l.ends[0].distance(l.ends[1]))
        .sum();
    assert!((below - 3.0).abs() < 0.05, "{below}");
    let [lo, hi] = d.bounds().unwrap();
    assert!(lo.distance(DVec2::ZERO) < 0.01 && hi.distance(DVec2::new(5.0, 2.0)) < 0.01);
    // Texts are on what can be seen.
    let t = d.texts.iter().find(|t| t.text == "T1").unwrap();
    assert!((4.0..5.0).contains(&t.at.x), "{t:?}");
    // Without what is behind: only the cut.
    assert_eq!(length(&drawn(&g, DVec3::Z, 1.0, None, &[]), false), 0.0);
    // Only as deep as asked for.
    let near = drawn(&g, DVec3::Z, 1.0, Some(1.5), &[]);
    assert!(near
        .lines
        .iter()
        .all(|l| near.kinds[l.kind as usize] == "Kind 0"));
}

#[test]
fn a_tube_has_an_outline() {
    let g = model(vec![tube()]);
    // From the front (looking along +Y), nothing cut.
    let d = drawn(&g, -DVec3::Y, 50.0, Some(1000.0), &[]);
    assert_eq!(d.cut, 0);
    let upright = d
        .lines
        .iter()
        .filter(|l| (l.ends[0].x - l.ends[1].x).abs() < 1e-6);
    let upright: f64 = upright.map(|l| l.ends[0].distance(l.ends[1])).sum();
    assert!((upright - 16.0).abs() < 0.1, "{upright}");
    // X goes to the right, Z up.
    let [lo, hi] = d.bounds().unwrap();
    assert!((lo - DVec2::new(9.0, 0.0)).length() < 0.02, "{lo}");
    assert!((hi - DVec2::new(11.0, 8.0)).length() < 0.02, "{hi}");
}

#[test]
fn other_planes_cut_too() {
    let g = model(vec![block([0., 0., 0.], [4., 2., 3.])]);
    let half = Plane {
        normal: DVec3::X,
        pos: 1.0,
    };
    let d = drawn(&g, DVec3::Z, 1.0, Some(10.0), &[half]);
    let [_, hi] = d.bounds().unwrap();
    assert!((hi.x - 1.0).abs() < 1e-6);
    let area: f64 = d
        .fills
        .iter()
        .map(|t| (t[1] - t[0]).perp_dot(t[2] - t[0]).abs() / 2.0)
        .sum();
    assert!((area - 2.0).abs() < 1e-6);
}

#[test]
fn files() {
    let g = model(vec![block([0., 0., 0.], [4., 2., 3.])]);
    let d = drawn(&g, DVec3::Z, 1.0, Some(10.0), &[]);
    let a4 = PAPERS[0];
    let size = DVec2::new(4.0, 2.0);
    assert_eq!(a4.best_scale(|_| size), 20);
    let sheet = Sheet {
        paper: a4,
        scale: 20,
        title: "Façade (1)",
        note: "",
        letters: 2.5,
        fill: true,
    };
    let p = pdf(&d, &[], &sheet);
    assert!(p.starts_with(b"%PDF-1.4") && p.ends_with(b"%%EOF\n"));
    let x = String::from_utf8(dxf(&d, &[], 100.0, true)).unwrap();
    assert_eq!(x.matches("\r\nLINE\r\n").count(), d.lines.len());
    assert!(x.contains("CUT_KIND_0") && x.contains("4000.0000"));
}

#[test]
fn dimensions_take_room_and_are_written() {
    let g = model(vec![block([0., 0., 0.], [4., 2., 3.])]);
    let d = drawn(&g, DVec3::Z, 1.0, Some(10.0), &[]);
    let dims = [Dim::Distance {
        ends: [DVec2::new(0.0, 0.0), DVec2::new(4.0, 0.0)],
        text: "4000".into(),
    }];
    let size = |s: u32| {
        let [lo, hi] = extent(&d, &dims, 2.5e-3 * s as f64).unwrap();
        hi - lo
    };
    // On 1:20 the letters are 50 mm high: the line is 200 mm below the block.
    assert!((size(20).y - 2.2).abs() < 0.05, "{}", size(20));
    // Not all of it fits in 1:10 any more, but it does in 1:20.
    assert_eq!(PAPERS[0].best_scale(size), 20);
    let x = String::from_utf8(dxf(&d, &dims, 50.0, true)).unwrap();
    assert!(
        x.contains("DIMENSIONS\r\n10\r\n2000.0000\r\n20\r\n-162.5000"),
        "{x}"
    );
    assert!(x.contains("\r\n4000\r\n"));
    // It says that it is in millimetres, and its texts have a font with all letters.
    assert!(x.contains("$INSUNITS\r\n70\r\n4\r\n") && x.contains("\r\narial.ttf\r\n"));
    assert_eq!(
        x.matches("\r\nTEXT\r\n8\r\n").count(),
        x.matches("\r\n7\r\nIFC_TEXT\r\n").count()
    );
    // Two percent signs would start a special character.
    let note = Dim::Note {
        at: DVec2::ZERO,
        text: "100%%d".into(),
    };
    let x = String::from_utf8(dxf(&d, &[note], 50.0, true)).unwrap();
    assert!(x.contains("\r\n100%%%%%%d\r\n"));
}

/// Empty or nothing in reach: no crash.
#[test]
fn nothing() {
    let g = model(vec![block([0., 0., 0.], [4., 2., 3.])]);
    let d = drawn(&g, DVec3::Z, -5.0, Some(10.0), &[]);
    assert!(d.lines.is_empty() && d.bounds().is_none());
    assert!(!dxf(&d, &[], 1.0, false).is_empty());
}
