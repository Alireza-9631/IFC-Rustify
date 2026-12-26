//! Colouring elements: the chosen ones get the colour in the saved file, the others keep theirs.
use ifc_core::{annotation, color, geometry, plan, query, Edit, Model};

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

/// What an annotation draws, without its colours; and all its colours.
type Look = (Vec<String>, Vec<Option<u32>>);

fn drawn(m: &Model, guid: &str) -> Look {
    let p = m.product_by_guid(guid).unwrap();
    let all = annotation::read(m);
    let Some(d) = all.list.iter().find(|d| d.product == p) else {
        return Look::default();
    };
    let (mut what, mut colors) = Look::default();
    for (c, l) in &d.lines {
        what.push(format!("line {l:?}"));
        colors.push(*c);
    }
    for (c, p, i) in &d.areas {
        what.push(format!("area {p:?} {i:?}"));
        colors.push(*c);
    }
    for t in &d.texts {
        let place = (t.place, t.across, t.up);
        what.push(format!("text {} {place:?}", t.text));
        colors.push(t.color);
    }
    (what, colors)
}

fn paint(m: &Model, guids: &[&str], color: u32) -> Model {
    let recs = guids.iter().map(|g| m.product_by_guid(g).unwrap());
    let recs: Vec<u32> = recs.map(|p| m.products[p as usize].rec).collect();
    let targets = color::colorable(m, &recs);
    assert_eq!(targets.len(), guids.len());
    save(m, &[Edit::SetColor { targets, color }])
}

fn count(m: &Model, class: &str) -> usize {
    let all = 0..m.len() as u32;
    all.filter(|&i| m.type_name(i) == class).count()
}

const VIOLET: u32 = 0xc01080;
const BROWN: u32 = 0x204060;

/// One annotation after the other gets a colour; the others and all shapes stay as they are.
#[test]
fn annotations_get_a_colour() {
    for f in ["annotations.ifc", "annotations_ifc2x3.ifc"] {
        let m = open(f);
        let all = annotation::read(&m);
        let guids: Vec<String> = all
            .list
            .iter()
            .map(|d| m.products[d.product as usize].guid.to_string())
            .collect();
        let old: Vec<Look> = guids.iter().map(|g| drawn(&m, g)).collect();
        for (i, g) in guids.iter().enumerate() {
            let r = paint(&m, &[g], VIOLET);
            for (k, other) in guids.iter().enumerate() {
                let (what, colors) = drawn(&r, other);
                assert_eq!(what, old[k].0, "{f} {i} {k}");
                if i == k {
                    assert!(colors.iter().all(|c| *c == Some(VIOLET)), "{f} {i}");
                } else {
                    assert_eq!(colors, old[k].1, "{f} {i} {k}");
                }
            }
        }
        // All at once, and then once more: no more styled items than needed.
        let all: Vec<&str> = guids.iter().map(|g| g.as_str()).collect();
        let once = paint(&m, &all, VIOLET);
        let twice = paint(&once, &all, BROWN);
        assert_eq!(
            count(&once, "IFCSTYLEDITEM"),
            count(&twice, "IFCSTYLEDITEM")
        );
        for (g, old) in all.iter().zip(&old) {
            let (what, colors) = drawn(&twice, g);
            assert_eq!(what, old.0);
            assert!(colors.iter().all(|c| *c == Some(BROWN)));
        }
    }
}

/// Two annotations with the same symbol, and two with the same set of lines.
#[test]
fn shared_symbols_and_what_a_style_says() {
    let m = Model::from_bytes(
        b"ISO-10303-21;
HEADER;
FILE_DESCRIPTION((''),'2;1');
FILE_NAME('','',(''),(''),'','','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',$,'P',$,$,$,$,$,$);
#10=IFCANNOTATION('0000000000000000000010',$,'a',$,$,$,#20);
#11=IFCANNOTATION('0000000000000000000011',$,'b',$,$,$,#21);
#12=IFCANNOTATION('0000000000000000000012',$,'c',$,$,$,#22);
#13=IFCANNOTATION('0000000000000000000013',$,'d',$,$,$,#22);
#20=IFCPRODUCTDEFINITIONSHAPE($,$,(#30));
#21=IFCPRODUCTDEFINITIONSHAPE($,$,(#31));
#22=IFCPRODUCTDEFINITIONSHAPE($,$,(#32));
#30=IFCSHAPEREPRESENTATION($,'Annotation','Annotation3D',(#40));
#31=IFCSHAPEREPRESENTATION($,'Annotation','Annotation3D',(#41));
#32=IFCSHAPEREPRESENTATION($,'Annotation','GeometricCurveSet',(#45));
#40=IFCMAPPEDITEM(#42,#43);
#41=IFCMAPPEDITEM(#42,#43);
#42=IFCREPRESENTATIONMAP(#54,#44);
#43=IFCCARTESIANTRANSFORMATIONOPERATOR3D($,$,#50,2.,$);
#44=IFCSHAPEREPRESENTATION($,'Annotation','Annotation3D',(#60,#61,#62));
#45=IFCGEOMETRICCURVESET((#60,#52));
#50=IFCCARTESIANPOINT((0.,0.,0.));
#51=IFCCARTESIANPOINT((4.,0.,0.));
#52=IFCCARTESIANPOINT((4.,3.,0.));
#54=IFCAXIS2PLACEMENT3D(#50,$,$);
#60=IFCPOLYLINE((#50,#51,#52,#50));
#61=IFCTEXTLITERAL('x',#54,.RIGHT.);
#62=IFCANNOTATIONFILLAREA(#60,$);
#70=IFCSTYLEDITEM(#60,(#80),$);
#71=IFCSTYLEDITEM(#61,(#81),$);
#72=IFCSTYLEDITEM(#62,(#82),$);
#80=IFCCURVESTYLE('thick',$,IFCPOSITIVELENGTHMEASURE(0.7),#90,$);
#81=IFCTEXTSTYLE('t',#83,$,#84,$);
#82=IFCFILLAREASTYLE('h',(#85),$);
#83=IFCTEXTSTYLEFORDEFINEDFONT(#90,$);
#84=IFCTEXTSTYLEFONTMODEL('f',('Arial'),$,$,$,IFCLENGTHMEASURE(0.5));
#85=IFCFILLAREASTYLEHATCHING(#80,IFCPOSITIVELENGTHMEASURE(1.),$,$,45.);
#90=IFCCOLOURRGB($,1.,0.,0.);
ENDSEC;
END-ISO-10303-21;
"
        .to_vec(),
    )
    .unwrap();
    let [a, b, c, d] = [10, 11, 12, 13].map(|n| format!("{n:022}"));
    let red = Some(0x0000ff);
    for g in [&a, &b] {
        assert_eq!(drawn(&m, g).1, [red; 3]);
    }
    let looks = |r: &Model| [&a, &b, &c, &d].map(|g| drawn(r, g));
    let r = paint(&m, &[&a], VIOLET);
    for (k, (new, old)) in looks(&r).iter().zip(looks(&m)).enumerate() {
        assert_eq!(new.0, old.0);
        match k {
            0 => assert_eq!(new.1, [Some(VIOLET); 3]),
            _ => assert_eq!(new.1, old.1),
        }
    }
    // The symbol has a style for lines, for texts and for areas; what they say besides the colour
    // is still there.
    let new = |class: &str| {
        let all = (0..r.len() as u32).filter(|&i| r.type_name(i) == class);
        all.last().unwrap()
    };
    let width = r.attr(new("IFCCURVESTYLE"), "CurveWidth").unwrap();
    assert_eq!(width.as_f64(), Some(0.7));
    let font = r.attr(new("IFCTEXTSTYLE"), "TextFontStyle").unwrap();
    assert_eq!(font.as_ref_id(), Some(84));
    let fill = r.attr(new("IFCFILLAREASTYLE"), "FillStyles").unwrap();
    let hatch = r.idx_of(ifc_core::step::ref_ids(&fill)[0]).unwrap();
    assert_eq!(r.type_name(hatch), "IFCFILLAREASTYLEHATCHING");
    let angle = r.attr(hatch, "HatchLineAngle").unwrap();
    assert_eq!(angle.as_f64(), Some(45.0));

    // One of two with the same lines, and both.
    let r = paint(&m, &[&c], VIOLET);
    assert_eq!(drawn(&r, &c).1, [Some(VIOLET); 2]);
    assert_eq!(looks(&r)[3], looks(&m)[3]);
    assert_eq!(looks(&r)[..2], looks(&m)[..2]);
    let r = paint(&m, &[&c, &d], VIOLET);
    assert_eq!(drawn(&r, &d).1, [Some(VIOLET); 2]);
    assert_eq!(looks(&r)[..2], looks(&m)[..2]);
    // (The set is still one; only its line was copied, as the symbol has that too.)
    assert_eq!(count(&r, "IFCGEOMETRICCURVESET"), 1);
    assert_eq!(count(&r, "IFCPOLYLINE"), 2);
}
