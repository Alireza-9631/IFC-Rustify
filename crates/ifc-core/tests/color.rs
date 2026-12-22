//! Colouring elements: the chosen ones get the colour in the saved file, the others keep theirs.
use ifc_core::{color, geometry, plan, query, Edit, Model};

const FILES: &[&str] = &[
    "styled_ifc2x3.ifc",
    "styled_ifc4.ifc",
    "geometry_ifc2x3.ifc",
    "geometry_ifc4.ifc",
    "cuts_ifc2x3.ifc",
];

fn open(name: &str) -> Model {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/");
    Model::from_bytes(std::fs::read(format!("{dir}{name}")).unwrap()).unwrap()
}

fn save(m: &Model, edits: &[Edit]) -> Model {
    let p = plan(m, edits).unwrap();
    let mut out = Vec::new();
    ifc_core::edit::write(m, &p, &mut out, &mut |_| {}).unwrap();
    let r = Model::from_bytes(out).unwrap();
    assert_eq!(r.count_dangling_refs(), m.count_dangling_refs());
    r
}

/// Colours every third element, then some of those again; returns how many got one.
fn check(m: &Model) -> usize {
    let old = geometry::build(m, &|_| {});
    let shown = |i: &usize| !old.product_bounds[*i][0].is_nan();
    let every = |n: usize| -> Vec<u32> {
        let i = (0..m.products.len()).filter(shown).step_by(n);
        i.map(|i| m.products[i].rec).collect()
    };
    let (red, clear) = (
        color::pack([200, 16, 3], 0.0),
        color::pack([1, 128, 255], 0.5),
    );
    let first = color::colorable(m, &every(3));
    assert_eq!(first.len(), every(3).len());
    let second = color::colorable(m, &every(6));
    let edits = [
        Edit::SetColor {
            targets: first.clone(),
            color: red,
        },
        Edit::SetColor {
            targets: second.clone(),
            color: clear,
        },
    ];
    let r = save(m, &edits);
    let new = geometry::build(&r, &|_| {});
    assert_eq!(new.triangles, old.triangles);
    for (i, p) in m.products.iter().enumerate() {
        let want = if second.contains(&p.rec) {
            clear
        } else if first.contains(&p.rec) {
            red
        } else {
            old.product_colors[i]
        };
        let j = r.product_by_guid(&p.guid).unwrap() as usize;
        assert_eq!(new.product_colors[j], want, "{} {}", p.guid, p.name);
    }
    // Again on the result: the styles are replaced, not added.
    let count = |m: &Model| {
        let n = m.len() as u32;
        (0..n)
            .filter(|&i| m.type_name(i) == "IFCSTYLEDITEM")
            .count()
    };
    let targets = first.iter().map(|&t| r.idx_of(m.id(t)).unwrap());
    let again = Edit::SetColor {
        targets: targets.collect(),
        color: clear,
    };
    assert_eq!(count(&save(&r, &[again])), count(&r));
    first.len()
}

#[test]
fn colours_are_saved() {
    for f in FILES {
        let n = check(&open(f));
        assert!(n > 0, "{f}");
    }
}

/// The same on a real file: `IFC_FILE=model.ifc cargo test --release -- --ignored`.
#[test]
#[ignore]
fn colours_on_a_real_file() {
    let file = std::fs::read(std::env::var("IFC_FILE").unwrap()).unwrap();
    println!("{} coloured", check(&Model::from_bytes(file).unwrap()));
}

/// Two beams with one shape record; one has a solid that a third uses too.
#[test]
fn shared_shapes() {
    let m = Model::from_bytes(
        b"ISO-10303-21;
HEADER;
FILE_DESCRIPTION((''),'2;1');
FILE_NAME('','',(''),(''),'','','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'P',$,$,$,$,$,$);
#10=IFCBEAM('0000000000000000000010',$,'a',$,$,$,#20,$,$);
#11=IFCBEAM('0000000000000000000011',$,'b',$,$,$,#20,$,$);
#12=IFCBEAM('0000000000000000000012',$,'c',$,$,$,#21,$,$);
#13=IFCBEAM('0000000000000000000013',$,'d',$,$,$,$,$,$);
#20=IFCPRODUCTDEFINITIONSHAPE($,$,(#30));
#21=IFCPRODUCTDEFINITIONSHAPE($,$,(#31));
#30=IFCSHAPEREPRESENTATION($,'Body','SweptSolid',(#40));
#31=IFCSHAPEREPRESENTATION($,'Body','SweptSolid',(#40,#41));
#40=IFCEXTRUDEDAREASOLID(#50,$,#51,1.);
#41=IFCEXTRUDEDAREASOLID(#50,$,#51,2.);
#50=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,1.,1.);
#51=IFCDIRECTION((0.,0.,1.));
#60=IFCPRESENTATIONLAYERASSIGNMENT('L',$,(#40),$);
ENDSEC;
END-ISO-10303-21;
"
        .to_vec(),
    )
    .unwrap();
    let red = color::pack([255, 0, 0], 0.0);
    // Colours after colouring some: of a, b and c.
    let after = |ids: &[u64]| {
        let recs: Vec<u32> = ids.iter().map(|&i| m.idx_of(i).unwrap()).collect();
        let targets = color::colorable(&m, &recs);
        let r = save(
            &m,
            &[Edit::SetColor {
                targets,
                color: red,
            }],
        );
        let g = geometry::build(&r, &|_| {});
        let layer = (0..r.len() as u32).find(|&i| r.type_name(i).contains("LAYER"));
        let on_layer = r.attr(layer.unwrap(), "AssignedItems").unwrap();
        let solids = r.len() - m.len();
        let colors = [10, 11, 12].map(|id| {
            let guid = &m.products.iter().find(|p| m.id(p.rec) == id).unwrap().guid;
            g.product_colors[r.product_by_guid(guid).unwrap() as usize] == red
        });
        (colors, on_layer.as_list().unwrap().len(), solids)
    };
    // Style and styled item: 4 new records. Copies of the solid, representation and shape.
    assert_eq!(after(&[10]), ([true, false, false], 2, 7));
    assert_eq!(after(&[10, 11, 13]), ([true, true, false], 2, 5));
    // (c has a second solid.)
    assert_eq!(after(&[12]), ([false, false, true], 2, 6));
    assert_eq!(after(&[10, 11, 12]), ([true, true, true], 1, 5));
}

/// The list of values agrees with searching for them.
#[test]
fn values_agree_with_search() {
    for f in ["small_ifc2x3.ifc", "small_ifc4.ifc", "styled_ifc4.ifc"] {
        let m = open(f);
        let mut fields = query::property_names(&m, usize::MAX);
        fields.extend(["Class", "Name", "Tag", "ObjectType", "GlobalId"].map(String::from));
        let mut found = 0;
        for name in fields {
            let field = query::Field::parse(&name);
            let v = query::values(&m, &field, &[]);
            assert_eq!(v.of.len(), m.products.len());
            let cond = query::Cond {
                field,
                op: query::Op::Exists,
                value: String::new(),
            };
            let there = query::matches(&m, &[cond], &[], &|_| {});
            for (&k, there) in v.of.iter().zip(there) {
                assert_eq!(k != query::NO_VALUE, there, "{f} {name}");
                found += there as usize;
            }
            assert!(v
                .texts
                .iter()
                .enumerate()
                .all(|(i, _)| v.of.contains(&(i as u32))));
        }
        assert!(found > 0, "{f}");
    }
}
