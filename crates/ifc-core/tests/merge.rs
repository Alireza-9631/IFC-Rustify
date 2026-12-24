use glam::{DVec3, Vec3};
use ifc_core::geometry::{build, Geometry};
use ifc_core::merge::{write, Options, Part, Report};
use ifc_core::position::{Position, Space};
use ifc_core::{Edit, Model, SavePlan, Value};

fn text(name: &str) -> String {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/");
    std::fs::read_to_string(format!("{dir}{name}")).unwrap()
}

fn model(text: String) -> Model {
    Model::from_bytes(text.into_bytes()).unwrap()
}

fn merged(files: &[(&Model, Position)], join: bool) -> (Model, Report) {
    let plans: Vec<SavePlan> = files
        .iter()
        .map(|f| ifc_core::plan(f.0, &[]).unwrap())
        .collect();
    merged_with(files, &plans, join)
}

fn merged_with(files: &[(&Model, Position)], plans: &[SavePlan], join: bool) -> (Model, Report) {
    let parts: Vec<Part> = files
        .iter()
        .zip(plans)
        .map(|(f, plan)| Part {
            model: f.0,
            plan,
            position: f.1,
        })
        .collect();
    let mut out = Vec::new();
    let report = write(&parts, Options { join }, &mut out, &mut |_| {}).unwrap();
    let m = Model::from_bytes(out).unwrap();
    assert_eq!(m.count_dangling_refs(), 0);
    let mut ids: Vec<u64> = m.ids.iter().copied().collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), m.len(), "an id is used twice");
    let mut guids: Vec<String> = (0..m.len() as u32)
        .filter_map(|i| m.attr(i, "GlobalId")?.as_str())
        .collect();
    let all = guids.len();
    guids.sort_unstable();
    guids.dedup();
    assert_eq!(guids.len(), all, "a GlobalId is used twice");
    (m, report)
}

/// Corners of the box around every element with a shape, in metres, in the order of the file.
fn boxes(g: &Geometry, position: Position) -> Vec<[DVec3; 2]> {
    let space = Space {
        unit: 1.0,
        origin: [0.0; 3],
    };
    let place = position.matrix(space, g.unit, g.origin);
    let mut all = vec![[DVec3::INFINITY, DVec3::NEG_INFINITY]; g.product_bounds.len()];
    let mut add = |p: u32, v: Vec3| {
        let v = place.transform_point3(v.as_dvec3());
        let b = &mut all[p as usize];
        *b = [b[0].min(v), b[1].max(v)];
    };
    for (p, m) in &g.inline {
        m.positions.iter().for_each(|v| add(*p, Vec3::from(*v)));
    }
    for i in &g.instances {
        for v in &g.shared[i.shared as usize].positions {
            let v = Vec3::from(*v).extend(1.0);
            let v = i.rows.map(|r| glam::Vec4::from(r).dot(v));
            add(i.product, Vec3::from(v));
        }
    }
    all.retain(|b| b[0].x.is_finite());
    all
}

/// Every element must be where it was, and as large.
fn same_shapes(files: &[(&Model, Position)], m: &Model, room: f64) -> usize {
    let mut before = Vec::new();
    for (f, p) in files {
        before.extend(boxes(&build(f, &|_| {}), *p));
    }
    let after = boxes(&build(m, &|_| {}), Position::default());
    assert_eq!(before.len(), after.len());
    for (i, (b, a)) in before.iter().zip(&after).enumerate() {
        let off = (b[0] - a[0]).abs().max((b[1] - a[1]).abs()).max_element();
        assert!(off < room, "element {i}: {b:?} became {a:?}");
    }
    before.len()
}

fn position(at: [f64; 3], turn: [f64; 3]) -> Position {
    Position { at, turn }
}

/// The same file in metres (1000 times as large).
fn large(text: &str) -> String {
    let t = text.replace(".LENGTHUNIT.,.MILLI.,.METRE.", ".LENGTHUNIT.,$,.METRE.");
    assert_ne!(t, text);
    t
}

#[test]
fn moved_turned_and_converted() {
    for name in ["geometry_ifc2x3.ifc", "geometry_ifc4.ifc"] {
        let t = text(name);
        let degrees = t.lines().find(|l| l.contains("IFCUNITASSIGNMENT")).unwrap();
        assert!(degrees.contains("#10"), "{degrees}");
        let radians = t.replace(degrees, &degrees.replace("#10", "#7"));
        let (small, big, other) = (model(t.clone()), model(large(&t)), model(radians));
        let p = position([12.5, -3.0, 4.0], [0.0, 0.0, 30.0]);
        let q = position([1.0, 2.0, 3.0], [90.0, 20.0, -45.0]);
        for files in [
            [(&small, Position::default()), (&small, p)],
            [(&small, p), (&big, q)],
            [(&big, Position::default()), (&small, q)],
            [(&other, p), (&small, q)],
            [(&small, q), (&other, Position::default())],
        ] {
            for join in [false, true] {
                let (m, _) = merged(&files, join);
                // Large models are drawn with f32: their own error is larger.
                assert!(same_shapes(&files, &m, 2e-2) > 20);
            }
        }
        let files = [(&small, p), (&small, q), (&small, Position::default())];
        let (m, r) = merged(&files, true);
        // Polygons of pipes may start at another angle, which moves their corners a little.
        same_shapes(&files, &m, 1e-3);
        assert!(r.renewed > 20);
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
    }
}

#[test]
fn one_project_and_shared_storeys() {
    for name in ["small_ifc2x3.ifc", "small_ifc4.ifc"] {
        let a = model(text(name));
        let zero = Position::default();
        let count = |m: &Model, c: &str| (0..m.len() as u32).filter(|&i| m.is_a(i, c)).count();
        let walls = |m: &Model| {
            m.spatial_roots()
                .iter()
                .map(|&r| m.spatial[r as usize].count)
                .sum::<u32>()
        };
        let (m, r) = merged(&[(&a, zero), (&a, zero)], true);
        assert_eq!(count(&m, "IfcProject"), 1);
        assert_eq!(count(&m, "IfcUnitAssignment"), 1);
        assert_eq!(
            count(&m, "IfcRepresentationContext"),
            count(&a, "IfcRepresentationContext")
        );
        for c in ["IfcSite", "IfcBuilding", "IfcBuildingStorey"] {
            assert_eq!(count(&m, c), count(&a, c), "{c}");
        }
        assert_eq!(r.joined, 2 + count(&a, "IfcBuildingStorey"));
        assert_eq!(count(&m, "IfcWall"), 2 * count(&a, "IfcWall"));
        assert_eq!(m.spatial_roots().len(), 1);
        assert_eq!(walls(&m), 2 * walls(&a));

        // Every storey is a part once.
        let mut parts = Vec::new();
        for i in (0..m.len() as u32).filter(|&i| m.is_a(i, "IfcRelAggregates")) {
            let l = m.attr(i, "RelatedObjects").unwrap();
            parts.extend(ifc_core::step::ref_ids(&l));
        }
        let all = parts.len();
        parts.sort_unstable();
        parts.dedup();
        assert_eq!(parts.len(), all);

        let (m, r) = merged(&[(&a, zero), (&a, zero)], false);
        assert_eq!(r.joined, 0);
        assert_eq!(count(&m, "IfcProject"), 1);
        assert_eq!(count(&m, "IfcSite"), 2);
        assert_eq!(walls(&m), 2 * walls(&a));
        // Deleting still works on the result.
        let wall = (0..m.len() as u32).find(|&i| m.is_a(i, "IfcWall")).unwrap();
        ifc_core::plan(&m, &[Edit::Delete(vec![wall])]).unwrap();
    }
}

#[test]
fn values_get_the_units_of_the_first_file() {
    const HEAD: &str = "ISO-10303-21;\nHEADER;\nFILE_DESCRIPTION((''),'2;1');\nFILE_NAME('','',(''),(''),'','','');\nFILE_SCHEMA(('IFC4'));\nENDSEC;\nDATA;\n";
    let file = |g: &str, units: &str, rest: &str| {
        model(format!(
            "{HEAD}#1=IFCPROJECT('{g}00000000000000000000A',$,'P',$,$,$,$,(#2),#3);
#2=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-5,#4,$);
#4=IFCAXIS2PLACEMENT3D(#5,$,$);\n#5=IFCCARTESIANPOINT((0.,0.,0.));\n{units}\n{rest}\nENDSEC;\nEND-ISO-10303-21;\n"
        ))
    };
    let a = file(
        "1",
        "#3=IFCUNITASSIGNMENT((#6,#7));
#6=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);\n#7=IFCSIUNIT(*,.AREAUNIT.,$,.SQUARE_METRE.);",
        "",
    );
    let b = file(
        "2",
        "#3=IFCUNITASSIGNMENT((#6,#7,#8,#13));
#6=IFCCONVERSIONBASEDUNIT(#9,.LENGTHUNIT.,'FOOT',#10);
#7=IFCCONVERSIONBASEDUNIT(#9,.AREAUNIT.,'SQUARE FOOT',#11);
#8=IFCSIUNIT(*,.MASSUNIT.,.KILO.,.GRAM.);
#9=IFCDIMENSIONALEXPONENTS(1,0,0,0,0,0,0);
#10=IFCMEASUREWITHUNIT(IFCLENGTHMEASURE(0.3048),#12);
#11=IFCMEASUREWITHUNIT(IFCAREAMEASURE(0.09290304),#14);
#12=IFCSIUNIT(*,.LENGTHUNIT.,$,.METRE.);
#13=IFCMONETARYUNIT('USD');
#14=IFCSIUNIT(*,.AREAUNIT.,$,.SQUARE_METRE.);",
        "#20=IFCPROPERTYSINGLEVALUE('Long',$,IFCPOSITIVELENGTHMEASURE(10.),$);
#21=IFCPROPERTYSINGLEVALUE('Own unit',$,IFCLENGTHMEASURE(10.),#12);
#22=IFCPROPERTYSINGLEVALUE('It''s #20',$,IFCLABEL('10 #6'),$);
#23=IFCQUANTITYAREA('Area',$,$,100.,$);
#24=IFCQUANTITYWEIGHT('Weight',$,$,7.,$);
#25=IFCELEMENTQUANTITY('300000000000000000000A',$,'Q',$,$,(#23,#24));
#26=IFCPROPERTYSET('300000000000000000000B',$,'P',$,(#20,#21,#22));
#27=IFCWALL('300000000000000000000C',$,'W',$,$,$,$,$,$);
#28=IFCRELDEFINESBYPROPERTIES('300000000000000000000D',$,$,$,(#27),#25);
#29=IFCRELDEFINESBYPROPERTIES('300000000000000000000E',$,$,$,(#27,#1),#26);
#30=IFCPROPERTYLISTVALUE('List',$,(IFCLENGTHMEASURE(1.),IFCLENGTHMEASURE(2)),$);
#31=IFCRELDEFINESBYPROPERTIES('300000000000000000000F',$,$,$,(#1),#26);",
    );
    let zero = Position::default();
    let (m, r) = merged(&[(&a, zero), (&b, zero)], true);
    let value = |n: &str, attr: &str| {
        let i = (0..m.len() as u32)
            .find(|&i| m.attr(i, "Name").and_then(|v| v.as_str()).as_deref() == Some(n));
        m.attr(i.unwrap(), attr).unwrap()
    };
    assert_eq!(value("Long", "NominalValue").as_f64(), Some(3048.0));
    assert_eq!(value("Own unit", "NominalValue").as_f64(), Some(10.0));
    assert_eq!(value("It's #20", "NominalValue").display(), "10 #6");
    assert_eq!(value("Area", "AreaValue").as_f64(), Some(9.290304));
    assert_eq!(value("Weight", "WeightValue").as_f64(), Some(7.0));
    assert_eq!(value("List", "ListValues").display(), "(304.8, 609.6)");
    // The first file did not say what its masses and money are in.
    assert_eq!(value("P", "UnitsInContext").as_ref_id(), Some(3));
    let units = m.attr(m.idx_of(3).unwrap(), "Units").unwrap();
    assert_eq!(units.as_list().unwrap().len(), 4);
    assert!(r.warnings.is_empty(), "{:?}", r.warnings);
    // The project of the second file is gone, and with it its properties.
    let rels = (0..m.len() as u32).filter(|&i| m.is_a(i, "IfcRelDefinesByProperties"));
    let of: Vec<usize> = rels
        .map(|i| ifc_core::step::ref_ids(&m.attr(i, "RelatedObjects").unwrap()).len())
        .collect();
    assert_eq!(of, [1, 1]);
}

#[test]
fn takes_changes_along_and_refuses_what_does_not_fit() {
    let a = model(text("small_ifc4.ifc"));
    let b = model(text("geometry_ifc4.ifc"));
    let zero = Position::default();
    let rec = b.products.iter().find(|p| &*p.name == "Brep").unwrap().rec;
    let edits = [Edit::SetAttr {
        targets: vec![rec],
        attr: "Name".into(),
        value: Value::string("Néw name"),
    }];
    let gone = a
        .products
        .iter()
        .find(|p| a.is_a(p.rec, "IfcWall"))
        .unwrap();
    let plans = [
        ifc_core::plan(&a, &[Edit::Delete(vec![gone.rec])]).unwrap(),
        ifc_core::plan(&b, &edits).unwrap(),
    ];
    let (m, _) = merged_with(&[(&a, zero), (&b, zero)], &plans, true);
    assert!(m.product_by_guid(&gone.guid).is_none());
    assert!(m.products.iter().any(|p| &*p.name == "Néw name"));

    let old = model(text("small_ifc2x3.ifc"));
    let plan = ifc_core::plan(&old, &[]).unwrap();
    let part = |model, plan| Part {
        model,
        plan,
        position: zero,
    };
    let parts = [part(&a, &plans[0]), part(&old, &plan)];
    let e = write(&parts, Options::default(), &mut Vec::new(), &mut |_| {}).unwrap_err();
    assert!(e.contains("same IFC version"), "{e}");
}

/// IFC_FILE=model.ifc cargo test --release -p ifc-core --test merge -- --ignored --nocapture
#[test]
#[ignore]
fn a_real_file_twice() {
    let file = std::env::var("IFC_FILE").expect("IFC_FILE");
    let a = Model::open(file.as_ref(), &|_, _| {}).unwrap();
    let files = [
        (&a, Position::default()),
        (&a, position([20.0, 5.0, 1.0], [0.0, 0.0, 90.0])),
    ];
    for join in [true, false] {
        let t = std::time::Instant::now();
        let (m, r) = merged(&files, join);
        println!("{r:?}, merged and read in {:.1?}", t.elapsed());
        println!(
            "{} elements are where they should be",
            same_shapes(&files, &m, 1e-3)
        );
    }
}
