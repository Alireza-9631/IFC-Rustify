//! Calculated quantities, groups with totals, and tables written and read back.
use ifc_core::table::{self, Cells, Column, Measure};
use ifc_core::{quantity, sheet, Edit, Model};

/// Two concrete columns (one with a round hole), a steel plate as a brep whose faces share no
/// points, and a beam as a mapped item twice the size.
fn model() -> Model {
    let corners = [
        (0, 0, 0),
        (2000, 0, 0),
        (2000, 500, 0),
        (0, 500, 0),
        (0, 0, 10),
        (2000, 0, 10),
        (2000, 500, 10),
        (0, 500, 10),
    ];
    let faces = [
        [0, 3, 2, 1],
        [4, 5, 6, 7],
        [0, 1, 5, 4],
        [1, 2, 6, 5],
        [2, 3, 7, 6],
        [3, 0, 4, 7],
    ];
    let mut brep = String::new();
    let mut id = 500;
    let mut list = Vec::new();
    for f in faces {
        let mut points = Vec::new();
        for c in f {
            let (x, y, z) = corners[c];
            brep += &format!("#{id}=IFCCARTESIANPOINT(({x}.,{y}.,{z}.));\n");
            points.push(format!("#{id}"));
            id += 1;
        }
        brep += &format!("#{id}=IFCPOLYLOOP(({}));\n", points.join(","));
        brep += &format!("#{}=IFCFACEOUTERBOUND(#{id},.T.);\n", id + 1);
        brep += &format!("#{}=IFCFACE((#{}));\n", id + 2, id + 1);
        list.push(format!("#{}", id + 2));
        id += 3;
    }
    let text = format!(
        "ISO-10303-21;
HEADER;
FILE_DESCRIPTION((''),'2;1');
FILE_NAME('','',(''),(''),'','','');
FILE_SCHEMA(('IFC2X3'));
ENDSEC;
DATA;
#1=IFCPROJECT('1xS3BCk291UvhgP2a6eflA',#2,'P',$,$,$,$,(#6),#7);
#2=IFCOWNERHISTORY($,$,$,.ADDED.,$,$,$,0);
#3=IFCCARTESIANPOINT((0.,0.,0.));
#4=IFCAXIS2PLACEMENT3D(#3,$,$);
#5=IFCLOCALPLACEMENT($,#4);
#6=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#4,$);
#7=IFCUNITASSIGNMENT((#8));
#8=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#9=IFCDIRECTION((0.,0.,1.));
#10=IFCCARTESIANPOINT((0.,0.));
#11=IFCAXIS2PLACEMENT2D(#10,$);
#20=IFCRECTANGLEPROFILEDEF(.AREA.,$,#11,400.,300.);
#21=IFCEXTRUDEDAREASOLID(#20,#4,#9,3000.);
#22=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#21));
#23=IFCPRODUCTDEFINITIONSHAPE($,$,(#22));
#24=IFCCIRCLEPROFILEDEF(.AREA.,$,#11,100.);
#25=IFCEXTRUDEDAREASOLID(#24,#4,#9,5000.);
#26=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#25));
#27=IFCPRODUCTDEFINITIONSHAPE($,$,(#26));
#30=IFCCOLUMN('0000000000000000000030',#2,'C1',$,$,#5,#23,'007');
#31=IFCCOLUMN('0000000000000000000031',#2,'C2',$,$,#5,#23,'T;1');
#32=IFCOPENINGELEMENT('0000000000000000000032',#2,'Hole',$,$,#5,#27,$);
#33=IFCRELVOIDSELEMENT('0000000000000000000033',#2,$,$,#31,#32);
#34=IFCCLOSEDSHELL(({faces}));
#35=IFCFACETEDBREP(#34);
#36=IFCSHAPEREPRESENTATION(#6,'Body','Brep',(#35));
#37=IFCPRODUCTDEFINITIONSHAPE($,$,(#36));
#38=IFCPLATE('0000000000000000000038',#2,'Pl \"1\", big',$,$,#5,#37,$);
#40=IFCREPRESENTATIONMAP(#4,#22);
#41=IFCCARTESIANTRANSFORMATIONOPERATOR3D($,$,#3,2.,$);
#42=IFCMAPPEDITEM(#40,#41);
#43=IFCSHAPEREPRESENTATION(#6,'Body','MappedRepresentation',(#42));
#44=IFCPRODUCTDEFINITIONSHAPE($,$,(#43));
#45=IFCBEAM('0000000000000000000045',#2,'B',$,$,#5,#44,$);
#50=IFCMATERIAL('CONCRETE/C30/37');
#51=IFCMATERIAL('STEEL/S355');
#52=IFCMATERIAL('Unobtainium');
#53=IFCRELASSOCIATESMATERIAL('0000000000000000000053',#2,$,$,(#30,#31),#50);
#54=IFCRELASSOCIATESMATERIAL('0000000000000000000054',#2,$,$,(#38),#51);
#55=IFCRELASSOCIATESMATERIAL('0000000000000000000055',#2,$,$,(#45),#52);
#60=IFCPROPERTYSINGLEVALUE('Class',$,IFCLABEL('3024'),$);
#61=IFCPROPERTYSINGLEVALUE('Height',$,IFCLENGTHMEASURE(1300.5),$);
#62=IFCPROPERTYSINGLEVALUE('Done',$,IFCBOOLEAN(.F.),$);
#63=IFCPROPERTYSET('0000000000000000000063',#2,'Tekla',$,(#60,#61,#62));
#64=IFCRELDEFINESBYPROPERTIES('0000000000000000000064',#2,$,$,(#30,#31,#38),#63);
#70=IFCBUILDINGSTOREY('0000000000000000000070',#2,'Level 1',$,$,#5,$,$,.ELEMENT.,0.);
#71=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000071',#2,$,$,(#30,#38),#70);
#72=IFCRELAGGREGATES('0000000000000000000072',#2,$,$,#1,(#70));
{brep}ENDSEC;
END-ISO-10303-21;
",
        faces = list.join(",")
    );
    Model::from_bytes(text.into_bytes()).unwrap()
}

fn product(m: &Model, name: &str) -> u32 {
    m.products.iter().position(|p| &*p.name == name).unwrap() as u32
}

fn near(a: f64, b: f64, within: f64) {
    assert!((a - b).abs() <= within * b, "{a} is not {b}");
}

#[test]
fn quantities_from_shapes() {
    let m = model();
    let q = quantity::calculate(&m);
    let of = |n: &str| q[product(&m, n) as usize];
    let c = of("C1");
    near(c.length, 3.0, 1e-9);
    near(c.area, 2.0 * 0.12 + 1.4 * 3.0, 1e-9);
    near(c.volume, 0.36, 1e-9);
    near(c.weight, 900.0, 1e-9);
    // The hole is taken off, and its wall added.
    let pi = std::f64::consts::PI;
    let c = of("C2");
    near(c.volume, 0.36 - pi * 0.01 * 3.0, 0.002);
    near(c.area, 4.44 - 2.0 * pi * 0.01 + 0.2 * pi * 3.0, 0.002);
    near(c.length, 3.0, 1e-9);
    let p = of("Pl \"1\", big");
    near(p.length, 2.0, 1e-9);
    near(p.volume, 0.01, 1e-9);
    near(p.area, 2.05, 1e-9);
    near(p.weight, 78.5, 1e-9);
    // Twice as large; the density of its material is not known.
    let b = of("B");
    near(b.length, 6.0, 1e-6);
    near(b.volume, 0.36 * 8.0, 1e-6);
    assert!(b.weight.is_nan());
    assert!(of("P").volume.is_nan());
}

#[test]
fn densities_by_name() {
    let d = quantity::usual_density;
    for s in [
        "STEEL/S235JR",
        "S420NL",
        "SB8.8",
        "10.9",
        "Acier inox",
        "B500B",
    ] {
        assert_eq!(d(s), Some(7850.0), "{s}");
    }
    for s in ["C25/30", "Béton C30/37", "CONCRETE/B35", "LC30/33"] {
        assert_eq!(d(s), Some(2500.0), "{s}");
    }
    for s in ["TFR", "Paint 235", "Default", "", "C200", "S1"] {
        assert_eq!(d(s), None, "{s}");
    }
}

fn cells(m: &Model, title: &str, edits: &[Edit]) -> Cells {
    let q = quantity::calculate(m);
    table::cells(m, &Column::parse(title), edits, &q)
}

#[test]
fn columns_and_groups() {
    let m = model();
    for x in Measure::ALL {
        let c = Column::Shape(x);
        assert_eq!(Column::parse(&c.title()), c);
        assert_eq!(Column::parse(x.name()), c);
    }
    let all: Vec<u32> = ["C1", "C2", "Pl \"1\", big", "B"]
        .iter()
        .map(|n| product(&m, n))
        .collect();
    let material = cells(&m, "Material", &[]);
    let storey = cells(&m, "Storey", &[]);
    assert_eq!(material.text(all[0]), "CONCRETE/C30/37");
    assert_eq!(storey.text(all[0]), "Level 1");
    assert_eq!(storey.text(all[1]), "");
    let height = cells(&m, "Tekla.Height", &[]);
    let class = cells(&m, "Tekla.Class", &[]);
    // A text that looks like a number is not added up.
    assert!(height.adds_up() && !class.adds_up());
    let g = table::group(&all, &[&material, &storey], &[&height, &class]);
    let got: Vec<(usize, &str, usize, Option<(f64, usize)>)> = g
        .groups
        .iter()
        .map(|x| (x.level, &*x.name, x.to - x.from, x.sums[0]))
        .collect();
    assert_eq!(
        got,
        [
            (0, "CONCRETE/C30/37", 2, Some((2601.0, 2))),
            (1, "Level 1", 1, Some((1300.5, 1))),
            (1, "(no value)", 1, Some((1300.5, 1))),
            (0, "STEEL/S355", 1, Some((1300.5, 1))),
            (1, "Level 1", 1, Some((1300.5, 1))),
            (0, "Unobtainium", 1, Some((0.0, 0))),
            (1, "(no value)", 1, Some((0.0, 0))),
        ]
    );
    let next: Vec<usize> = g.groups.iter().map(|x| x.next).collect();
    assert_eq!(next, [3, 2, 3, 5, 5, 7, 7]);
    assert!(g.groups.iter().all(|x| x.sums[1].is_none()));
    assert!(table::group(&[], &[&material], &[]).groups.is_empty());
}

/// Writes a table, reads it, changes it and compares it with the model.
#[test]
fn there_and_back() {
    let m = model();
    let titles = [
        "Name",
        "Tag",
        "Tekla.Class",
        "Tekla.Height",
        "Tekla.Done",
        "3D weight",
    ];
    let data: Vec<Cells> = titles.iter().map(|t| cells(&m, t, &[])).collect();
    let all: Vec<u32> = (0..m.products.len() as u32).collect();
    let material = cells(&m, "Material", &[]);
    let groups = table::group(&all, &[&material], &data.iter().collect::<Vec<_>>());
    for ext in ["xlsx", "csv"] {
        let t = sheet::Table {
            columns: titles.iter().map(|t| Column::parse(t)).zip(&data).collect(),
            products: &all,
            groups: (ext == "xlsx").then(|| (vec![Column::parse("Material")], &groups)),
        };
        let path = std::env::temp_dir().join(format!("table-{}.{ext}", std::process::id()));
        sheet::export(&m, &t, &path).unwrap();
        let mut s = sheet::read(&path).unwrap();
        std::fs::remove_file(&path).ok();
        assert_eq!(s.titles.last().unwrap(), "GlobalId");
        assert_eq!(s.rows.len(), all.len());
        // Nothing changed, also when empty cells count.
        for clear in [false, true] {
            let c = sheet::changes(&m, &s, &[], &|_| false, clear);
            assert!(c.edits.is_empty(), "{ext}: {:?}", c.columns);
            assert_eq!((c.rows, c.unknown, c.repeated), (all.len(), 0, 0));
        }
        let row = |s: &sheet::Sheet, id: &str| {
            let r = s.rows.iter().position(|r| r.last().unwrap().ends_with(id));
            r.unwrap()
        };
        assert_eq!(s.rows[row(&s, "30")][1], "007");
        s.titles.push("Mine.Checked".into());
        s.titles.push("Remark".into());
        let (c1, c2, plate, beam) = (row(&s, "30"), row(&s, "31"), row(&s, "38"), row(&s, "45"));
        for r in &mut s.rows {
            r.extend([String::new(), String::new()]);
        }
        s.rows[c1][1] = "7".into();
        s.rows[c1][3] = "1400,25".into();
        s.rows[c2][4] = "TRUE".into();
        s.rows[c2][5] = "1".into();
        s.rows[plate][3] = "tall".into();
        s.rows[plate][0] = String::new();
        s.rows[beam][3] = "12".into();
        s.rows[beam][7] = "yes, by A".into();
        s.rows[beam][8] = "nice".into();
        let c = sheet::changes(&m, &s, &[], &|_| false, false);
        let column = |t: &str| c.columns.iter().find(|x| x.title == t).unwrap();
        assert_eq!(column("Tag").changed, 1);
        let h = column("Tekla.Height");
        assert_eq!((h.changed, h.added, h.skipped), (1, 1, 1));
        assert_eq!(h.note, "\"tall\" is not a number");
        assert_eq!(column("Mine.Checked").added, 1);
        assert_eq!(column("Remark").skipped, 1);
        assert!(c.columns.iter().all(|x| x.title != "Name"));
        assert_eq!(c.elements, 3);
        // With empty cells that count, the name goes as well.
        let e = sheet::changes(&m, &s, &[], &|_| false, true);
        assert_eq!(
            e.columns
                .iter()
                .find(|x| x.title == "Name")
                .unwrap()
                .emptied,
            1
        );

        let plan = ifc_core::plan(&m, &c.edits).unwrap();
        assert!(plan.warnings.is_empty(), "{:?}", plan.warnings);
        let out = std::env::temp_dir().join(format!("table-{}-{ext}.ifc", std::process::id()));
        ifc_core::save_as(&m, &plan, &out, &mut |_| {}).unwrap();
        let text = std::fs::read_to_string(&out).unwrap();
        let n = Model::open(&out, &|_, _| {}).unwrap();
        std::fs::remove_file(&out).ok();
        assert_eq!(n.count_dangling_refs(), 0);
        assert!(text.contains("IFCLENGTHMEASURE(1400.25)"));
        // The added one has the type that the others have.
        assert!(text.contains("IFCLENGTHMEASURE(12.0)"));
        let get = |t: &str, p: &str| cells(&n, t, &[]).text(product(&n, p)).to_string();
        assert_eq!(get("Tag", "C1"), "7");
        assert_eq!(get("Tekla.Height", "C2"), "1300.5");
        assert_eq!(get("Tekla.Done", "C2"), "T");
        assert_eq!(get("Tekla.Done", "C1"), "F");
        assert_eq!(get("Mine.Checked", "B"), "yes, by A");
        // The same table again, on top of the unsaved edits: only what cannot be done is left.
        let again = sheet::changes(&m, &s, &c.edits, &|_| false, false);
        assert!(again.edits.is_empty(), "{:?}", again.columns);
    }
}

#[test]
fn other_programs_files() {
    let dir = std::env::temp_dir();
    let read = |name: &str, bytes: &[u8]| {
        let path = dir.join(format!("{}-{name}", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        let s = sheet::read(&path);
        std::fs::remove_file(&path).ok();
        s
    };
    // Semicolons, Windows encoding, a heading first, quotes and a line break.
    let s = read(
        "a.csv",
        b"My list\r\nGlobalId;Name;Tag\r\nabc;\"P\xe9 \"\"x\"\"; y\";\"1\r\n2\"\r\nd;e;f",
    )
    .unwrap();
    assert_eq!(s.titles, ["GlobalId", "Name", "Tag"]);
    assert_eq!(s.rows, [["abc", "Pé \"x\"; y", "1\r\n2"], ["d", "e", "f"]]);
    let e = read("b.csv", b"Name,Tag\r\n1,2\r\n").unwrap_err();
    assert!(e.contains("GlobalId"), "{e}");
    assert!(read("c.xlsx", b"not a workbook").is_err());

    // Unknown and repeated elements are left out.
    let m = model();
    let s = read(
        "d.csv",
        b"GlobalId,Tag\nnobody,1\n0000000000000000000030,2\n0000000000000000000030,3\n0000000000000000000031,4\n0000000000000000000038,5\n",
    )
    .unwrap();
    let plate = m.products[product(&m, "Pl \"1\", big") as usize].rec;
    let c = sheet::changes(&m, &s, &[], &|r| r == plate, false);
    assert_eq!((c.rows, c.unknown, c.repeated, c.elements), (1, 2, 2, 1));
}
