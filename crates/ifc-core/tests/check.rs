//! Splitting a file, comparing two versions, and finding clashes.
use ifc_core::clash::{self, Clash, Elem};
use ifc_core::compare::{compare, Comparison, Kind, Options, Version};
use ifc_core::geometry::{build, Geometry};
use ifc_core::measure::Index;
use ifc_core::position::{Position, Space};
use ifc_core::query::Field;
use ifc_core::{edit, split, Edit, Model};
use std::sync::atomic::AtomicBool;

/// A box: name, storey, corner, size and the angle about Z, in millimetres and degrees.
#[derive(Clone)]
struct Block {
    name: String,
    guid: String,
    storey: usize,
    at: [f64; 3],
    size: [f64; 3],
    turn: f64,
    /// Number of the assembly it belongs to.
    assembly: Option<usize>,
    hole: Option<[f64; 2]>,
    mark: String,
}

fn guid(k: usize) -> String {
    format!("0000000000000000000{k:03}")
}

fn block(k: usize, storey: usize, at: [f64; 3], size: [f64; 3]) -> Block {
    Block {
        name: format!("B{k}"),
        guid: guid(k),
        storey,
        at,
        size,
        turn: 0.0,
        assembly: None,
        hole: None,
        mark: format!("M{k}"),
    }
}

/// Two storeys with blocks; assemblies are in the first storey.
fn model(blocks: &[Block]) -> Model {
    let mut s = String::from(
        "ISO-10303-21;
HEADER;
FILE_DESCRIPTION((''),'2;1');
FILE_NAME('','',(''),(''),'','','');
FILE_SCHEMA(('IFC2X3'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000900',#2,'P',$,$,$,$,(#6),#7);
#2=IFCOWNERHISTORY($,$,$,.ADDED.,$,$,$,0);
#3=IFCCARTESIANPOINT((0.,0.,0.));
#4=IFCAXIS2PLACEMENT3D(#3,$,$);
#5=IFCLOCALPLACEMENT($,#4);
#6=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#4,$);
#7=IFCUNITASSIGNMENT((#8));
#8=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#9=IFCDIRECTION((0.,0.,1.));
#10=IFCBUILDING('0000000000000000000901',#2,'House',$,$,#5,$,$,.ELEMENT.,$,$,$);
#11=IFCBUILDINGSTOREY('0000000000000000000902',#2,'Ground',$,$,#5,$,$,.ELEMENT.,0.);
#12=IFCBUILDINGSTOREY('0000000000000000000903',#2,'1/2',$,$,#5,$,$,.ELEMENT.,3000.);
#13=IFCRELAGGREGATES('0000000000000000000904',#2,$,$,#1,(#10));
#14=IFCRELAGGREGATES('0000000000000000000905',#2,$,$,#10,(#11,#12));
#15=IFCBEAMTYPE('0000000000000000000906',#2,'Used',$,$,$,$,$,$,.BEAM.);
#16=IFCBEAMTYPE('0000000000000000000907',#2,'Upstairs',$,$,$,$,$,$,.BEAM.);
",
    );
    let mut inside: [Vec<String>; 2] = Default::default();
    let mut assemblies: std::collections::BTreeMap<usize, Vec<String>> = Default::default();
    for (k, b) in blocks.iter().enumerate() {
        let n = 100 + k * 40;
        let [x, y, z] = b.at;
        let [l, w, h] = b.size;
        let (sin, cos) = b.turn.to_radians().sin_cos();
        s += &format!(
            "#{}=IFCCARTESIANPOINT(({x:.6},{y:.6},{z:.6}));
#{}=IFCDIRECTION(({cos:.12},{sin:.12},0.));
#{}=IFCAXIS2PLACEMENT3D(#{},#9,#{});
#{}=IFCLOCALPLACEMENT($,#{});
#{}=IFCCARTESIANPOINT(({:.6},{:.6}));
#{}=IFCAXIS2PLACEMENT2D(#{},$);
#{}=IFCRECTANGLEPROFILEDEF(.AREA.,$,#{},{l:.6},{w:.6});
#{}=IFCEXTRUDEDAREASOLID(#{},#4,#9,{h:.6});
#{}=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#{}));
#{}=IFCPRODUCTDEFINITIONSHAPE($,$,(#{}));
#{n}=IFCBEAM('{}',#2,'{}',$,$,#{},#{},'T{k}');
#{}=IFCPROPERTYSINGLEVALUE('Mark',$,IFCLABEL('{}'),$);
#{}=IFCPROPERTYSET('{}',#2,'Set',$,(#{}));
#{}=IFCRELDEFINESBYPROPERTIES('{}',#2,$,$,(#{n}),#{});
",
            n + 1,
            n + 2,
            n + 3,
            n + 1,
            n + 2,
            n + 4,
            n + 3,
            n + 5,
            l / 2.0,
            w / 2.0,
            n + 6,
            n + 5,
            n + 7,
            n + 6,
            n + 8,
            n + 7,
            n + 9,
            n + 8,
            n + 10,
            n + 9,
            b.guid,
            b.name,
            n + 4,
            n + 10,
            n + 11,
            b.mark,
            n + 12,
            guid(300 + k),
            n + 11,
            n + 13,
            guid(400 + k),
            n + 12,
        );
        if let Some([hx, hy]) = b.hole {
            s += &format!(
                "#{}=IFCCARTESIANPOINT(({hx:.6},{hy:.6},-10.));
#{}=IFCAXIS2PLACEMENT3D(#{},$,$);
#{}=IFCLOCALPLACEMENT(#{},#{});
#{}=IFCCIRCLEPROFILEDEF(.AREA.,$,#{},11.);
#{}=IFCCARTESIANPOINT((0.,0.));
#{}=IFCAXIS2PLACEMENT2D(#{},$);
#{}=IFCEXTRUDEDAREASOLID(#{},#4,#9,{:.6});
#{}=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#{}));
#{}=IFCPRODUCTDEFINITIONSHAPE($,$,(#{}));
#{}=IFCOPENINGELEMENT('{}',#2,'Hole',$,$,#{},#{},$);
#{}=IFCRELVOIDSELEMENT('{}',#2,$,$,#{n},#{});
",
                n + 20,
                n + 21,
                n + 20,
                n + 22,
                n + 4,
                n + 21,
                n + 23,
                n + 25,
                n + 24,
                n + 25,
                n + 24,
                n + 26,
                n + 23,
                h + 20.0,
                n + 27,
                n + 26,
                n + 28,
                n + 27,
                n + 29,
                guid(500 + k),
                n + 22,
                n + 28,
                n + 30,
                guid(600 + k),
                n + 29,
            );
        }
        match b.assembly {
            Some(a) => assemblies.entry(a).or_default().push(format!("#{n}")),
            None => inside[b.storey].push(format!("#{n}")),
        }
    }
    for (a, parts) in assemblies {
        let n = 90000 + a * 10;
        s += &format!(
            "#{n}=IFCELEMENTASSEMBLY('{}',#2,'A{a}',$,$,#5,$,$,.SITE.,.NOTDEFINED.);
#{}=IFCRELAGGREGATES('{}',#2,$,$,#{n},({}));
",
            guid(700 + a),
            n + 1,
            guid(720 + a),
            parts.join(",")
        );
        inside[0].push(format!("#{n}"));
    }
    for (k, l) in inside.iter().enumerate().filter(|x| !x.1.is_empty()) {
        s += &format!(
            "#{}=IFCRELCONTAINEDINSPATIALSTRUCTURE('{}',#2,$,$,({}),#{});
#{}=IFCRELDEFINESBYTYPE('{}',#2,$,$,({}),#{});
",
            95000 + k,
            guid(740 + k),
            l.join(","),
            11 + k,
            95010 + k,
            guid(750 + k),
            l.join(","),
            15 + k,
        );
    }
    s += "ENDSEC;\nEND-ISO-10303-21;\n";
    let m = Model::from_bytes(s.into_bytes()).unwrap();
    assert_eq!(m.count_dangling_refs(), 0);
    m
}

fn names(m: &Model) -> Vec<String> {
    let mut v: Vec<String> = m.products.iter().map(|p| p.name.to_string()).collect();
    v.sort();
    v
}

fn product(m: &Model, name: &str) -> u32 {
    m.products.iter().position(|p| &*p.name == name).unwrap() as u32
}

/// The file with only these products.
fn only(m: &Model, edits: &[Edit], chosen: &[&str]) -> Model {
    let chosen: Vec<u32> = chosen.iter().map(|n| product(m, n)).collect();
    written(m, edits, &chosen)
}

fn written(m: &Model, edits: &[Edit], chosen: &[u32]) -> Model {
    let plan = edit::plan(m, &split::keep_only(m, edits, chosen)).unwrap();
    assert_eq!(plan.warnings, Vec::<String>::new());
    let mut out = Vec::new();
    edit::write(m, &plan, &mut out, &mut |_| {}).unwrap();
    let r = Model::from_bytes(out).unwrap();
    assert_eq!(r.count_dangling_refs(), 0);
    r
}

fn house() -> Model {
    let mut b: Vec<Block> = (0..7)
        .map(|k| {
            let at = [k as f64 * 1000.0, 0.0, 0.0];
            block(k, usize::from(k == 6), at, [500.0, 200.0, 100.0])
        })
        .collect();
    for (k, a) in [(1, 0), (2, 0), (3, 0), (4, 1), (5, 1)] {
        b[k].assembly = Some(a);
    }
    b[2].hole = Some([250.0, 100.0]);
    model(&b)
}

#[test]
fn parts_of_a_file() {
    let m = house();
    let around = ["Ground", "House", "P", "Used"];
    let with = |more: &[&str]| {
        let mut v: Vec<String> = around.iter().chain(more).map(|s| s.to_string()).collect();
        v.sort();
        v
    };
    // An element with its storey and its type; nothing else.
    assert_eq!(names(&only(&m, &[], &["B0"])), with(&["B0"]));
    // An assembly comes with its parts, and these with their openings.
    let all = ["A0", "B1", "B2", "B3", "Hole"];
    assert_eq!(names(&only(&m, &[], &["A0"])), with(&all));
    // Only one of its parts, or the assembly and some of its parts.
    assert_eq!(names(&only(&m, &[], &["B1"])), with(&["A0", "B1"]));
    let some = only(&m, &[], &["A0", "B1", "B2"]);
    assert_eq!(names(&some), with(&["A0", "B1", "B2", "Hole"]));
    // The other storey, with its own type.
    let up = names(&only(&m, &[], &["B6"]));
    assert_eq!(up, ["1/2", "B6", "House", "P", "Upstairs"]);
    // Choosing a storey means what is in it; choosing it with some elements only these.
    assert_eq!(names(&only(&m, &[], &["1/2"])), up);
    let few = only(&m, &[], &["P", "House", "Ground", "1/2", "B0"]);
    assert_eq!(names(&few), with(&["1/2", "B0"]));
    // Changes that are not saved yet are included.
    let edits = [
        Edit::Delete(vec![m.products[product(&m, "B2") as usize].rec]),
        Edit::SetAttr {
            targets: vec![m.products[product(&m, "B1") as usize].rec],
            attr: "Name".into(),
            value: ifc_core::Value::string("New"),
        },
    ];
    assert_eq!(
        names(&only(&m, &edits, &["A0"])),
        with(&["A0", "B3", "New"])
    );
}

#[test]
fn a_file_for_each_value() {
    let m = house();
    let list = |f: &str| -> Vec<(Option<String>, usize)> {
        let parts = split::by_value(&m, &Field::parse(f), &[], &|_| false);
        parts
            .into_iter()
            .map(|p| (p.name, p.products.len()))
            .collect()
    };
    let some = |s: &str| Some(s.to_string());
    assert_eq!(list("Storey"), [(some("Ground"), 6), (some("1/2"), 1)]);
    assert_eq!(list("Set.Mark").len(), 7);
    assert_eq!(list("Set.Nothing"), [(None, 7)]);

    // On the disk; the files together hold every element once.
    let dir = std::env::temp_dir().join(format!("ifc-split-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let parts = split::by_value(&m, &Field::parse("Storey"), &[], &|_| false);
    let saved = split::save_parts(&m, &[], &parts, &dir, "house", &|_| {}).unwrap();
    let file = |k: usize| {
        saved[k]
            .path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned()
    };
    assert_eq!(file(0), "house - Ground.ifc");
    assert_eq!(file(1), "house - 1_2.ifc");
    let mut found = Vec::new();
    for s in &saved {
        let r = Model::open(&s.path, &|_, _| {}).unwrap();
        found.extend(names(&r).into_iter().filter(|n| n.starts_with('B')));
    }
    found.sort();
    assert_eq!(found, ["B0", "B1", "B2", "B3", "B4", "B5", "B6"]);
    // Files that are there already are not replaced.
    let again = split::save_parts(&m, &[], &parts[..1], &dir, "house", &|_| {}).unwrap();
    assert!(again[0].path.ends_with("house - Ground (2).ifc"));
    std::fs::remove_dir_all(&dir).unwrap();
}

fn compared(a: &Model, b: &Model, edits: &[Edit]) -> Comparison {
    let (ga, gb) = (build(a, &|_| {}), build(b, &|_| {}));
    let none = |_: u32| false;
    let old = Version {
        model: a,
        geometry: &ga,
        edits: &[],
        gone: &none,
    };
    let new = Version {
        model: b,
        geometry: &gb,
        edits,
        gone: &none,
    };
    compare(&old, &new, Options::default(), &|_| {})
}

#[test]
fn versions() {
    let blocks: Vec<Block> = (0..9)
        .map(|k| {
            // (Not on round numbers, and far from the zero point.)
            let at = [100_000.3 + k as f64 * 1000.7, 40_000.1, 0.0];
            let mut b = block(k, 0, at, [500.0, 200.0, 12.0]);
            b.hole = Some([100.0, 100.0]);
            b
        })
        .collect();
    let a = model(&blocks);
    let same = compared(&a, &a, &[]);
    assert_eq!((same.differences.len(), same.same), (0, 9));

    let mut b = blocks.clone();
    b[0].at[1] += 120.0;
    b[1].size[2] = 15.0;
    // A hole that is somewhere else: the size stays.
    b[2].hole = Some([150.0, 100.0]);
    b[3].mark = "Changed".into();
    b[4].guid = guid(200);
    b[5].at[0] += 0.2;
    b[6].name = "Renamed".into();
    b[7].turn = 90.0;
    b[8] = block(8, 0, [0.0; 3], [10.0, 10.0, 10.0]);
    b[8].guid = guid(201);
    let mut b2 = b.clone();
    b2.rotate_left(3);
    for new in [model(&b), model(&b2)] {
        let c = compared(&a, &new, &[]);
        let mut all: Vec<(String, String)> = c
            .differences
            .iter()
            .map(|d| {
                let (m, p) = d.new.map_or((&a, d.old), |p| (&new, Some(p)));
                (m.products[p.unwrap() as usize].name.to_string(), d.text())
            })
            .filter(|d| d.0 != "B8")
            .collect();
        // The order in the file changes the tags of this model.
        all.retain(|d| d.1 != "Tag");
        all.sort();
        let kinds = [Kind::Added, Kind::Removed].map(|k| c.count(k));
        assert_eq!(kinds, [1, 1]);
        assert_eq!(c.renamed, 1);
        let text = |n: &str| all.iter().find(|d| d.0 == n).map_or("", |d| &d.1);
        assert!(text("B0").starts_with("Moved 120 mm"), "{all:?}");
        assert!(text("B1").starts_with("Shape"), "{all:?}");
        assert!(text("B2").starts_with("Shape"), "{all:?}");
        assert!(text("B7").contains("turned"), "{all:?}");
        assert!(!text("B7").contains("shape"), "{all:?}");
        assert!(!text("B4").contains("oved") && !text("B5").contains("oved"));
    }
    let new = model(&b);
    let c = compared(&a, &new, &[]);
    assert_eq!((c.same, c.count(Kind::Changed)), (2, 6));
    let of = |name: &str| {
        let p = product(&new, name);
        c.differences.iter().find(|d| d.new == Some(p)).unwrap()
    };
    assert_eq!(of("Renamed").text(), "Name");
    let v = &of("B3").values;
    assert_eq!((v.len(), &*v[0].name), (1, "Set.Mark"));
    assert_eq!((&*v[0].old, &*v[0].new), ("M3", "Changed"));

    // Unsaved changes count.
    let rec = a.products[product(&a, "B3") as usize].rec;
    let e = Edit::set_prop(&a, vec![rec], "Set", "Mark", Some("Edited"));
    let c = compared(&a, &a, &[e]);
    assert_eq!((c.differences.len(), c.same), (1, 8));
    assert_eq!(c.differences[0].values[0].new, "Edited");
}

fn clashes(blocks: &[Block], tolerance: f64) -> Vec<Clash> {
    let m = model(blocks);
    let g = build(&m, &|_| {});
    let all: Vec<Elem> = (0..m.products.len() as u32).map(|p| (0, p)).collect();
    let found = find(&[&g], &[Position::default()], &all, &all, tolerance);
    // The other way round it is the same.
    let mut parts = all.clone();
    parts.reverse();
    let again = find(&[&g], &[Position::default()], &parts, &all, tolerance);
    assert_eq!(found, again);
    found
}

fn find(g: &[&Geometry], at: &[Position], a: &[Elem], b: &[Elem], tol: f64) -> Vec<Clash> {
    let index: Vec<Index> = g.iter().map(|g| Index::new(g)).collect();
    let space = Space {
        unit: 1.0,
        origin: [0.0; 3],
    };
    let files: Vec<clash::File> = g
        .iter()
        .zip(&index)
        .zip(at)
        .map(|((g, index), at)| clash::File {
            geometry: g,
            index,
            place: at.matrix(space, g.unit, g.origin),
        })
        .collect();
    let stop = AtomicBool::new(false);
    clash::find(&files, a, b, &|_, _| false, tol, &|_| {}, &stop).unwrap()
}

/// Depth in millimetres of the only clash; 0: there is none.
fn depth(a: Block, b: Block, turn: f64) -> f64 {
    // Both turned about the zero point, and far from it.
    let turned = [a, b].map(|mut b| {
        let (s, c) = (turn.to_radians()).sin_cos();
        let [x, y, z] = b.at;
        b.at = [x * c - y * s + 70_000.0, x * s + y * c - 30_000.0, z];
        b.turn += turn;
        b
    });
    let found = clashes(&turned, 0.001);
    assert!(found.len() < 2);
    found.first().map_or(0.0, |c| c.depth * 1000.0)
}

#[test]
fn how_deep() {
    let b = |k, at, size| block(k, 0, at, size);
    let beam = || b(0, [0.0, 0.0, 0.0], [3000.0, 100.0, 200.0]);
    for turn in [0.0, 30.0, 45.0, 90.0, 137.0] {
        let check = |name: &str, other: Block, want: f64| {
            let d = depth(beam(), other, turn);
            assert!(
                (d - want).abs() < want * 0.02 + 0.01,
                "{name} at {turn}: {d}, not {want}"
            );
        };
        // Touching: at a face, along an edge, a smaller one on a face, the ends.
        check("side", b(1, [0.0, 100.0, 0.0], [3000.0, 50.0, 200.0]), 0.0);
        check("edge", b(1, [0.0, 100.0, 200.0], [3000.0, 50.0, 50.0]), 0.0);
        check("on it", b(1, [500.0, 20.0, 200.0], [80.0, 50.0, 50.0]), 0.0);
        check("end", b(1, [3000.0, 0.0, 0.0], [500.0, 100.0, 200.0]), 0.0);
        check("apart", b(1, [0.0, 105.0, 0.0], [3000.0, 50.0, 200.0]), 0.0);
        // Less than the tolerance of 1 mm.
        check("little", b(1, [0.0, 99.5, 0.0], [3000.0, 50.0, 200.0]), 0.0);
        // Into it from the side, on top, and at the end (the sides are flush).
        check("into", b(1, [900.0, 88.0, 50.0], [60.0, 300.0, 60.0]), 12.0);
        check("top", b(1, [500.0, 20.0, 195.0], [80.0, 50.0, 50.0]), 5.0);
        check(
            "ends",
            b(1, [2950.0, 0.0, 0.0], [500.0, 100.0, 200.0]),
            50.0,
        );
        check(
            "ends 2",
            b(1, [2850.0, 0.0, 0.0], [500.0, 100.0, 200.0]),
            100.0,
        );
        // Right through: as deep as the thinner one is thick.
        check(
            "plate",
            b(1, [900.0, -200.0, -50.0], [10.0, 600.0, 400.0]),
            10.0,
        );
        check(
            "through",
            b(1, [900.0, -200.0, 50.0], [40.0, 600.0, 60.0]),
            40.0,
        );
        // One inside the other, and the same twice.
        check(
            "inside",
            b(1, [900.0, 30.0, 50.0], [90.0, 20.0, 40.0]),
            20.0,
        );
        check(
            "twice",
            b(1, [0.0, 0.0, 0.0], [3000.0, 100.0, 200.0]),
            100.0,
        );
        // Only a corner.
        check(
            "corner",
            b(1, [2997.0, 96.0, 194.0], [50.0, 50.0, 50.0]),
            3.0,
        );
    }
    // Crossing at an angle.
    let mut plate = b(1, [1000.0, -300.0, 0.0], [900.0, 8.0, 200.0]);
    plate.turn = 45.0;
    let d = depth(beam(), plate, 20.0);
    assert!((d - 8.0).abs() < 0.1, "{d}");
    // Through the hole of a plate, without touching it; then 3 mm to the side.
    let mut plate = b(0, [0.0, 0.0, 0.0], [200.0, 200.0, 20.0]);
    plate.hole = Some([100.0, 100.0]);
    let bar = |x: f64| b(1, [x - 5.0, 95.0, -50.0], [10.0, 10.0, 100.0]);
    assert_eq!(depth(plate.clone(), bar(100.0), 0.0), 0.0);
    let d = depth(plate, bar(108.0), 0.0);
    assert!((2.0..4.0).contains(&d), "{d}");
}

#[test]
fn two_files_and_many_elements() {
    // Two files, one of them moved until it reaches 30 mm into the other.
    let a = model(&[block(0, 0, [0.0; 3], [1000.0, 100.0, 100.0])]);
    let b = model(&[block(0, 0, [0.0; 3], [1000.0, 100.0, 100.0])]);
    let (ga, gb) = (build(&a, &|_| {}), build(&b, &|_| {}));
    let one = |m: &Model, f: u32| vec![(f, product(m, "B0"))];
    let moved = |x: f64| Position {
        at: [x, 0.0, 0.0],
        ..Default::default()
    };
    let run = |x: f64| {
        let at = [Position::default(), moved(x)];
        find(&[&ga, &gb], &at, &one(&a, 0), &one(&b, 1), 0.001)
    };
    assert!(run(1.0).is_empty());
    let c = run(0.97);
    assert!((c[0].depth - 0.03).abs() < 1e-5);
    assert!((c[0].at[0] - 0.985).abs() < 1e-5);

    // A grid of blocks that touch, of which every tenth is 4 mm too long.
    let blocks: Vec<Block> = (0..400)
        .map(|k| {
            let at = [(k % 20) as f64 * 100.0, (k / 20) as f64 * 100.0, 0.0];
            let long = if k % 10 == 0 { 104.0 } else { 100.0 };
            let mut b = block(k, 0, at, [long, 100.0, 100.0]);
            b.guid = format!("00000000000000000G{k:04}");
            b
        })
        .collect();
    let c = clashes(&blocks, 0.001);
    assert_eq!(c.len(), 40);
    assert!(c.iter().all(|c| (c.depth - 0.004).abs() < 1e-5));
}
