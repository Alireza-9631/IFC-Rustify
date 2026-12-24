use glam::{DAffine3, DVec3};
use ifc_core::geometry::{build, Geometry};
use ifc_core::place::{family, family_to_copy, placed, repeated, turning, with_copies};
use ifc_core::{Edit, Model, Value};

fn model(name: &str) -> Model {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/");
    Model::open(format!("{dir}{name}").as_ref(), &|_, _| {}).unwrap()
}

/// With the copies in memory.
fn grown(m: &Model, edits: &[Edit]) -> Model {
    let new = with_copies(m, edits).unwrap();
    let new = new.unwrap_or_else(|| m.clone());
    assert!(new.inverse_is_right());
    assert_eq!(new.count_dangling_refs(), m.count_dangling_refs());
    new
}

fn saved(m: &Model, edits: &[Edit]) -> Model {
    let m = &grown(m, edits);
    let plan = ifc_core::plan(m, edits).unwrap();
    let mut out = Vec::new();
    ifc_core::edit::write(m, &plan, &mut out, &mut |_| {}).unwrap();
    let new = Model::from_bytes(out).unwrap();
    assert_eq!(new.count_dangling_refs(), 0);
    let mut ids: Vec<u64> = new.ids.iter().copied().collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), new.len(), "an id is used twice");
    let guid = |i| new.attr(i, "GlobalId")?.as_str();
    let mut guids: Vec<String> = (0..new.len() as u32).filter_map(guid).collect();
    let all = guids.len();
    guids.sort_unstable();
    guids.dedup();
    assert_eq!(guids.len(), all, "a GlobalId is used twice");
    new
}

fn shapes(m: &Model) -> Geometry {
    build(m, &|_| {})
}

/// The box around an element in the unit of the file.
fn bounds(g: &Geometry, p: u32) -> Option<[f64; 6]> {
    let b = g.product_bounds[p as usize];
    (!b[0].is_nan()).then(|| std::array::from_fn(|k| b[k] as f64 + g.origin[k % 3]))
}

fn near(a: [f64; 6], b: [f64; 6], by: [f64; 3], unit: f64) -> bool {
    (0..6).all(|k| (a[k] + by[k % 3] - b[k]).abs() * unit < 2e-4)
}

const FILES: [&str; 7] = [
    "geometry_ifc4.ifc",
    "geometry_ifc2x3.ifc",
    "cuts_ifc2x3.ifc",
    "small_ifc2x3.ifc",
    "small_ifc4.ifc",
    "styled_ifc2x3.ifc",
    "styled_ifc4.ifc",
];

/// Every element on its own, then all of them: only what was asked moves, and just as the 3D
/// view shows it.
#[test]
fn moved_elements() {
    for name in FILES {
        let m = model(name);
        let g = shapes(&m);
        let by = [1.25 / g.unit, -2.5 / g.unit, 0.3 / g.unit];
        let all: Vec<u32> = m.products.iter().map(|p| p.rec).collect();
        let mut sets: Vec<Vec<u32>> = all.iter().map(|&r| family(&m, &[r])).collect();
        sets.push(family(&m, &all));
        sets.retain(|s| !s.is_empty());
        assert!(sets.len() > 1, "{name}");
        for targets in sets {
            let edit = Edit::Move {
                targets: targets.clone(),
                by,
            };
            let new = saved(&m, &[edit]);
            assert_eq!(new.products.len(), m.products.len());
            let after = shapes(&new);
            let view: Vec<_> = targets
                .iter()
                .filter_map(|r| {
                    let by = DAffine3::from_translation(by.into());
                    Some((*m.product_of.get(r)?, by))
                })
                .collect();
            let view = g.placed(&view, &[]);
            for (p, x) in m.products.iter().enumerate() {
                let by = if targets.contains(&x.rec) {
                    by
                } else {
                    [0.0; 3]
                };
                let q = new.product_by_guid(&x.guid).unwrap();
                let (a, b) = (bounds(&g, p as u32), bounds(&after, q));
                assert_eq!(a.is_some(), b.is_some());
                if let (Some(a), Some(b)) = (a, b) {
                    assert!(near(a, b, by, g.unit), "{name} {} {a:?} {b:?}", x.name);
                    let v = bounds(&view, p as u32).unwrap();
                    assert!(near(v, b, [0.0; 3], g.unit), "{name} {}", x.name);
                }
            }
        }
    }
}

/// The box around each element after all of its points went another way.
fn boxes(g: &Geometry, way: impl Fn(u32) -> DAffine3) -> Vec<[f64; 6]> {
    let mut out = vec![[f64::NAN; 6]; g.product_bounds.len()];
    let origin = DVec3::from(g.origin);
    let mut add = |p: u32, v: DVec3| {
        let v = way(p).transform_point3(v + origin);
        for k in 0..3 {
            let b = &mut out[p as usize];
            b[k] = b[k].min(v[k]);
            b[k + 3] = b[k + 3].max(v[k]);
        }
    };
    for (p, mesh) in &g.inline {
        for v in &mesh.positions {
            add(*p, DVec3::from(v.map(f64::from)));
        }
    }
    for i in &g.instances {
        for v in &g.shared[i.shared as usize].positions {
            let r = i.rows.map(|r| r.map(f64::from));
            let v = v.map(f64::from);
            let at = |r: [f64; 4]| r[0] * v[0] + r[1] * v[1] + r[2] * v[2] + r[3];
            add(i.product, DVec3::from(r.map(at)));
        }
    }
    out
}

/// Turned elements, also after or before moving, and around a slanted axis: in the saved file,
/// in the 3D view, and calculated from the points.
#[test]
fn turned_elements() {
    for name in FILES {
        let m = model(name);
        let g = shapes(&m);
        let b = g.bounds.map(f64::from);
        let at = [0, 1, 2].map(|k| b[k] * 0.3 + b[k + 3] * 0.7 + g.origin[k]);
        let all: Vec<u32> = m.products.iter().map(|p| p.rec).collect();
        let mut sets: Vec<Vec<u32>> = all.iter().map(|&r| family(&m, &[r])).collect();
        sets.push(family(&m, &all));
        sets.retain(|s| !s.is_empty());
        for (axis, degrees) in [([0.0, 0.0, 1.0], 90.0), ([0.3, -0.5, 0.8], 33.3)] {
            let by = [1.25 / g.unit, -2.5 / g.unit, 0.3 / g.unit];
            for targets in &sets {
                let turn = Edit::Turn {
                    targets: targets.clone(),
                    at,
                    axis,
                    degrees,
                };
                let go = Edit::Move {
                    targets: targets.clone(),
                    by,
                };
                let way = DAffine3::from_translation(by.into()) * turning(at, axis, degrees);
                let of = |p: u32| match targets.contains(&m.products[p as usize].rec) {
                    true => way,
                    false => DAffine3::IDENTITY,
                };
                let should = boxes(&g, of);
                let new = saved(&m, &[turn, go]);
                let after = shapes(&new);
                let view: Vec<_> = targets.iter().map(|r| (m.product_of[r], way)).collect();
                let view = g.placed(&view, &[]);
                for (p, x) in m.products.iter().enumerate() {
                    let q = new.product_by_guid(&x.guid).unwrap();
                    let (a, b) = (should[p], bounds(&after, q));
                    assert_eq!(a[0].is_nan(), b.is_none(), "{name} {}", x.name);
                    // (A pipe gets its corners at other angles: up to 0.3 mm.)
                    let Some(b) = b else { continue };
                    assert!(
                        near(a, b, [0.0; 3], g.unit * 0.5),
                        "{name} {} {a:?} {b:?}",
                        x.name
                    );
                    let v = bounds(&view, p as u32).unwrap();
                    assert!(
                        near(a, v, [0.0; 3], g.unit),
                        "{name} {} {a:?} {v:?}",
                        x.name
                    );
                }
            }
        }
    }
}

/// Back to where it was.
#[test]
fn there_and_back() {
    let m = model("geometry_ifc4.ifc");
    let targets: Vec<u32> = family(&m, &m.products.iter().map(|p| p.rec).collect::<Vec<_>>());
    let go = |by| Edit::Move {
        targets: targets.clone(),
        by,
    };
    let edits = [go([100.0, 0.0, 0.0]), go([-100.0, 0.0, 0.0])];
    assert!(placed(&edits).is_empty());
    let plan = ifc_core::plan(&m, &edits).unwrap();
    assert!(plan.patched.is_empty() && plan.added.is_empty());
    // Four quarter turns, and a third back.
    let turn = |degrees| Edit::Turn {
        targets: targets.clone(),
        at: [123456.7, -7654321.0, 12.0],
        axis: [0.0, 0.0, 1.0],
        degrees,
    };
    assert!(placed(&[90.0; 4].map(turn)).is_empty());
    assert!(!placed(&[90.0; 3].map(turn)).is_empty());
    assert!(placed(&[33.0, -33.0].map(turn)).is_empty());
}

#[test]
fn copied_elements() {
    for name in FILES {
        let m = model(name);
        let g = shapes(&m);
        let by = [1.25 / g.unit, -2.5 / g.unit, 0.3 / g.unit];
        let all: Vec<u32> = m.products.iter().map(|p| p.rec).collect();
        let mut sets: Vec<Vec<u32>> = all.iter().map(|&r| family_to_copy(&m, &[r])).collect();
        sets.push(family_to_copy(&m, &all));
        sets.retain(|s| !s.is_empty());
        for targets in sets {
            // The original moves after that: the copy stays.
            for move_too in [false, true] {
                let to = |targets: &[u32], by| Edit::Move {
                    targets: targets.to_vec(),
                    by,
                };
                let mut edits = vec![Edit::Copy {
                    targets: targets.clone(),
                    by,
                    seed: 7,
                }];
                let away = [0.0, 7.0 / g.unit, 0.0];
                if move_too {
                    edits.push(to(&targets, away));
                }
                let new = saved(&m, &edits);
                let after = shapes(&new);
                assert_eq!(new.products.len(), m.products.len() + targets.len());
                let old: Vec<&str> = m.products.iter().map(|p| &*p.guid).collect();
                let mut fresh: Vec<u32> = (0..new.products.len() as u32)
                    .filter(|&p| !old.contains(&&*new.products[p as usize].guid))
                    .collect();
                assert_eq!(fresh.len(), targets.len());
                for (p, x) in m.products.iter().enumerate() {
                    let q = new.product_by_guid(&x.guid).unwrap();
                    let is = targets.contains(&x.rec);
                    let went = if move_too && is { away } else { [0.0; 3] };
                    if let Some(a) = bounds(&g, p as u32) {
                        let b = bounds(&after, q).unwrap();
                        assert!(near(a, b, went, g.unit), "{name} {}", x.name);
                    }
                    if !is {
                        continue;
                    }
                    // A copy with the same name, at the right place, that belongs to the same.
                    let k = fresh.iter().position(|&f| {
                        let (y, o) = (&new.products[f as usize], &new.products[q as usize]);
                        let place = match (bounds(&g, p as u32), bounds(&after, f)) {
                            (Some(a), Some(b)) => near(a, b, by, g.unit),
                            (None, None) => true,
                            _ => false,
                        };
                        y.name == o.name
                            && y.class == o.class
                            && y.container == o.container
                            && place
                    });
                    let k = k.unwrap_or_else(|| {
                        let list: Vec<_> = fresh
                            .iter()
                            .map(|&f| (&new.products[f as usize], bounds(&after, f)))
                            .collect();
                        panic!(
                            "{name}: no copy of {x:?} {:?} among {list:?}; now {:?}",
                            bounds(&g, p as u32),
                            new.products[q as usize]
                        )
                    });
                    let f = fresh.swap_remove(k);
                    let rec = |p: u32| new.products[p as usize].rec;
                    assert_eq!(
                        new.property_sets(rec(f)).len(),
                        new.property_sets(rec(q)).len()
                    );
                    assert_eq!(
                        after.product_colors[f as usize],
                        after.product_colors[q as usize]
                    );
                    // A shape of its own.
                    let shape = |p| new.attr(rec(p), "Representation");
                    let (a, b) = (shape(f), shape(q));
                    assert!(a == Some(Value::Null) || a != b);
                }
            }
        }
    }
}

/// A copy gets the data that its original has at that time. Later each is on its own.
#[test]
fn copies_with_other_changes() {
    let m = model("small_ifc4.ifc");
    let r = m
        .products
        .iter()
        .find(|p| m.type_name(p.rec).starts_with("IFCWALL"))
        .unwrap()
        .rec;
    let copy = Edit::Copy {
        targets: family_to_copy(&m, &[r]),
        by: [1.0, 0.0, 0.0],
        seed: 7,
    };
    let prop = ifc_core::props::NewProp::parse("IfcText", "x").unwrap();
    let add = Edit::AddProp {
        targets: vec![r],
        pset: "Mine".into(),
        name: "Note".into(),
        prop,
    };
    let with = |edits: &[Edit]| {
        let new = saved(&m, edits);
        let mine = |r: u32| new.property_sets(r).iter().any(|s| s.name == "Mine");
        new.products.iter().filter(|p| mine(p.rec)).count()
    };
    assert_eq!(with(&[copy.clone(), add.clone()]), 1);
    let mut edits = vec![add, copy.clone()];
    let first = m.products.len() as u32;
    let more = repeated(&grown(&m, &edits), &edits, first);
    assert_eq!(more.len(), 1);
    edits.extend(more);
    assert_eq!(with(&edits), 2);
    // Without the original, the copy stays with its parts.
    let delete = Edit::Delete(vec![r]);
    let alone = saved(&m, std::slice::from_ref(&delete)).products.len();
    let parts = family_to_copy(&m, &[r]).len();
    let gone = saved(&m, &[copy, delete]);
    assert_eq!(gone.products.len(), alone + parts);
}

/// In memory, a copy is the same as after saving and opening the new file.
#[test]
fn copies_are_full_elements() {
    for name in FILES {
        let m = model(name);
        let g = shapes(&m);
        let n = m.products.len();
        let all: Vec<u32> = m.products.iter().map(|p| p.rec).collect();
        let targets = family_to_copy(&m, &all);
        let by = |x: f64| [x / g.unit, 0.0, 0.0];
        let turn = |targets: Vec<u32>| Edit::Turn {
            targets,
            at: [0.0; 3],
            axis: [0.0, 0.0, 1.0],
            degrees: 30.0,
        };
        // Turned, copied, and these copied again after they were moved.
        let mut edits = vec![
            turn(targets.clone()),
            Edit::Copy {
                targets: targets.clone(),
                by: by(20.0),
                seed: 1,
            },
        ];
        let one = grown(&m, &edits);
        let copies =
            |m: &Model| -> Vec<u32> { m.products[m.in_file().1..].iter().map(|p| p.rec).collect() };
        edits.push(Edit::Move {
            targets: copies(&one),
            by: by(5.0),
        });
        let again = Edit::Copy {
            targets: copies(&one),
            by: by(100.0),
            seed: 1,
        };
        edits.push(again);
        let two = grown(&m, &edits);
        assert_eq!(two.products.len(), n + 2 * targets.len());
        assert_eq!(two.in_file(), (m.len(), n));
        // One after the other gives the same as all at once.
        let same = grown(&one, &edits);
        let guids = |m: &Model| -> Vec<_> { m.products.iter().map(|p| p.guid.clone()).collect() };
        assert_eq!(guids(&two), guids(&same));

        let new = saved(&m, &edits);
        let after = shapes(&new);
        // As the 3D view makes them.
        let made: Vec<_> = (n as u32..two.products.len() as u32)
            .map(|p| two.origin(p).map(|o| (o.root, o.way)).unwrap())
            .collect();
        let moved = placed(&edits);
        let ways = |p: u32| moved.get(&two.products[p as usize].rec).copied();
        let copied: Vec<_> = (n as u32..)
            .zip(made)
            .map(|(p, x)| (x.0, ways(p).unwrap_or_default() * x.1))
            .collect();
        let old: Vec<_> = (0..n as u32).filter_map(|p| Some((p, ways(p)?))).collect();
        let view = g.placed(&old, &copied);
        assert_eq!(view.product_bounds.len(), two.products.len());
        assert_eq!(view.products_with_geometry, after.products_with_geometry);
        // The shapes made from the records in memory.
        let inside = shapes(&two);
        for (p, x) in (0..).zip(&two.products) {
            let q = new.product_by_guid(&x.guid).unwrap();
            let y = &new.products[q as usize];
            assert_eq!((&x.name, &x.tag, x.class), (&y.name, &y.tag, y.class));
            assert_eq!(two.product_by_guid(&x.guid), Some(p));
            assert_eq!(two.product_of[&x.rec], p);
            let node =
                |m: &Model, c: u32| m.spatial.get(c as usize).map(|n| (n.name.clone(), n.count));
            assert_eq!(node(&two, x.container), node(&new, y.container));
            let sets = |m: &Model, r| -> Vec<String> {
                let sets = m.property_sets(r);
                let mut all: Vec<_> = sets
                    .iter()
                    .map(|s| format!("{} {}", s.name, s.props.len()))
                    .collect();
                all.sort();
                all
            };
            assert_eq!(sets(&two, x.rec), sets(&new, y.rec));
            match (bounds(&view, p), bounds(&after, q)) {
                (Some(a), Some(b)) => {
                    assert!(near(a, b, [0.0; 3], g.unit * 0.5), "{name} {a:?} {b:?}")
                }
                (a, b) => assert_eq!(a.is_none(), b.is_none(), "{name} {}", x.name),
            }
            // (There, what was moved is still at its place in the file.)
            let o = two.origin(p).map(|o| (o.root, o.way));
            if let Some((root, way)) = o.filter(|_| ways(p).is_none()) {
                let should = g.placed(&[], &[(root, way)]);
                let (a, b) = (bounds(&should, n as u32), bounds(&inside, p));
                if let (Some(a), Some(b)) = (a, b) {
                    assert!(near(a, b, [0.0; 3], g.unit * 0.5), "{name} {a:?} {b:?}");
                }
            }
        }
    }
}

/// Changes of the copies only, and all copies deleted again.
#[test]
fn changed_copies() {
    let m = model("small_ifc4.ifc");
    let g = shapes(&m);
    let n = m.products.len();
    let is_wall = |p: &&ifc_core::model::Product| m.type_name(p.rec).starts_with("IFCWALL");
    let wall = m.products.iter().find(is_wall).unwrap();
    let mut edits = vec![Edit::Copy {
        targets: family_to_copy(&m, &[wall.rec]),
        by: [3.0 / g.unit, 0.0, 0.0],
        seed: 5,
    }];
    let two = grown(&m, &edits);
    let k = two.products[n..]
        .iter()
        .position(|p| p.name == wall.name)
        .unwrap()
        + n;
    let copy = &two.products[k];
    edits.push(Edit::SetAttr {
        targets: vec![copy.rec],
        attr: "Name".into(),
        value: Value::string("Mine"),
    });
    edits.push(Edit::SetColor {
        targets: vec![copy.rec],
        color: 0x0000ff,
    });
    edits.push(Edit::SetProp {
        targets: vec![copy.rec],
        pset: "Pset_WallCommon".into(),
        name: "FireRating".into(),
        value: Some("REI999".into()),
        like: None,
    });
    let new = saved(&m, &edits);
    let after = shapes(&new);
    let look = |guid: &str| {
        let q = new.product_by_guid(guid).unwrap();
        let p = &new.products[q as usize];
        let fire = new.property_sets(p.rec).into_iter().flat_map(|s| s.props);
        let fire = fire.filter(|x| x.name == "FireRating").map(|x| x.value);
        (
            p.name.to_string(),
            after.product_colors[q as usize],
            fire.collect::<Vec<_>>(),
        )
    };
    let (a, b) = (look(&wall.guid), look(&copy.guid));
    assert_eq!(a.0, &*wall.name);
    assert_eq!(b.0, "Mine");
    assert_eq!(b.1, 0x0000ff);
    assert_ne!(a.1, b.1);
    assert_eq!(b.2, ["REI999"]);
    assert_ne!(a.2, b.2);
    // Deleted: nothing of them is left.
    edits.push(Edit::Delete(family(&two, &[copy.rec])));
    let gone = saved(&m, &edits);
    assert_eq!((gone.len(), gone.products.len()), (m.len(), n));
}

/// Joining files with changes gives the same as saving first and joining then.
#[test]
fn moved_and_joined() {
    use ifc_core::merge::{write, Options, Part};
    use ifc_core::position::Position;
    for name in FILES {
        let m = model(name);
        let g = shapes(&m);
        let all: Vec<u32> = m.products.iter().map(|p| p.rec).collect();
        let some: Vec<u32> = all.iter().copied().step_by(2).collect();
        for chosen in [all, some] {
            let edits = [
                Edit::Copy {
                    targets: family_to_copy(&m, &chosen),
                    by: [0.0, 0.0, 9.0 / g.unit],
                    seed: 3,
                },
                Edit::Move {
                    targets: family(&m, &chosen),
                    by: [3.0 / g.unit, 0.0, 0.0],
                },
            ];
            let position = Position {
                at: [10.0, 20.0, 0.0],
                turn: [0.0, 0.0, 30.0],
            };
            let joined = |m: &Model, edits: &[Edit]| {
                let m = &grown(m, edits);
                let plan = ifc_core::plan(m, edits).unwrap();
                let part = Part {
                    model: m,
                    plan: &plan,
                    position,
                };
                let mut out = Vec::new();
                write(&[part], Options { join: false }, &mut out, &mut |_| {}).unwrap();
                let m = Model::from_bytes(out).unwrap();
                assert_eq!(m.count_dangling_refs(), 0);
                let g = shapes(&m);
                let all = 0..m.products.len() as u32;
                let mut b: Vec<_> = all
                    .filter_map(|p| Some((m.products[p as usize].name.clone(), bounds(&g, p)?)))
                    .map(|(n, b)| (n, b.map(|x| (x * g.unit * 100.0).round() as i64)))
                    .collect();
                b.sort();
                b
            };
            let (a, b) = (joined(&m, &edits), joined(&saved(&m, &edits), &[]));
            assert_eq!(a.len(), b.len());
            for (a, b) in a.iter().zip(&b) {
                assert_eq!(a.0, b.0);
                let near = (0..6).all(|k| (a.1[k] - b.1[k]).abs() <= 1);
                assert!(near, "{name} {a:?} {b:?}");
            }
        }
    }
}

/// `cargo test --release -p ifc-core --test place -- --ignored --nocapture how_fast`
#[test]
#[ignore]
fn how_fast_are_copies() {
    let mut m = model("small_ifc4.ifc");
    let mut seed = 0;
    let mut copy = |targets: Vec<u32>| {
        seed += 1;
        let by = [seed as f64, 0.0, 0.0];
        Edit::Copy { targets, by, seed }
    };
    let size = std::env::var("ELEMENTS").ok().and_then(|n| n.parse().ok());
    while m.products.len() < size.unwrap_or(300_000) {
        let t = std::time::Instant::now();
        let all: Vec<u32> = m.products.iter().map(|p| p.rec).collect();
        let edits = [copy(family_to_copy(&m, &all))];
        let a = t.elapsed();
        let new = with_copies(&m, &edits).unwrap().unwrap();
        let b = t.elapsed();
        m = saved_only(&new, &edits);
        println!("{}: {a:.2?} {b:.2?} {:.2?}", m.products.len(), t.elapsed());
    }
    println!("{} elements, {} records", m.products.len(), m.len());
    let mut time = |what: &str, targets: Vec<u32>, times: usize| {
        let edits: Vec<Edit> = (0..times).map(|_| copy(targets.clone())).collect();
        let t = std::time::Instant::now();
        let new = with_copies(&m, &edits).unwrap().unwrap();
        let made = t.elapsed();
        let t = std::time::Instant::now();
        ifc_core::plan(&new, &edits).unwrap();
        println!("{what}: {made:.2?}, and planning {:.2?}", t.elapsed());
    };
    let wall = |p: &&ifc_core::model::Product| m.type_name(p.rec) == "IFCWALL";
    let walls: Vec<u32> = m.products.iter().filter(wall).map(|p| p.rec).collect();
    let one = family_to_copy(&m, &walls[..1]);
    time("one wall", one.clone(), 1);
    time("one wall, 100 times", one, 100);
    time("10,000 walls", family_to_copy(&m, &walls[..10_000]), 1);
}

fn saved_only(m: &Model, edits: &[Edit]) -> Model {
    let mut out = Vec::new();
    let plan = ifc_core::plan(m, edits).unwrap();
    ifc_core::edit::write(m, &plan, &mut out, &mut |_| {}).unwrap();
    Model::from_bytes(out).unwrap()
}
