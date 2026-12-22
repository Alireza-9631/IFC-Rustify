//! Which elements are parts of which.
use ifc_core::Model;

/// Elements and relations given as lines.
fn model(lines: &str) -> Model {
    let text = format!(
        "ISO-10303-21;\nHEADER;\nFILE_DESCRIPTION((''),'2;1');\nFILE_NAME('','',(''),(''),'','','');\n\
         FILE_SCHEMA(('IFC4'));\nENDSEC;\nDATA;\n\
         #1=IFCBUILDINGSTOREY('S',$,'S',$,$,$,$,$,$,$);\n{lines}\nENDSEC;\nEND-ISO-10303-21;\n"
    );
    Model::from_bytes(text.into_bytes()).unwrap()
}

fn beam(id: u32) -> String {
    format!("#{id}=IFCBEAM('B{id}',$,'B{id}',$,$,$,$,$,$);\n")
}

fn assembly(id: u32) -> String {
    format!("#{id}=IFCELEMENTASSEMBLY('A{id}',$,'A{id}',$,$,$,$,$,$,$);\n")
}

fn parts(id: u32, of: u32, list: &str) -> String {
    format!("#{id}=IFCRELAGGREGATES('R{id}',$,$,$,#{of},({list}));\n")
}

/// The STEP numbers of what belongs together with `id`.
fn with(m: &Model, id: u64) -> Vec<u64> {
    let p = (0..m.products.len()).find(|&p| m.id(m.products[p].rec) == id);
    let l = m.assemblies().with(p.unwrap() as u32);
    let mut l: Vec<u64> = l
        .iter()
        .map(|&p| m.id(m.products[p as usize].rec))
        .collect();
    if let Some(rest) = l.get_mut(1..) {
        rest.sort_unstable();
    }
    l
}

#[test]
fn nested_assemblies_are_one() {
    let mut t: String = (10..16).map(beam).collect();
    t += &(assembly(20) + &assembly(21) + &assembly(22));
    t += &(parts(30, 20, "#10,#11,#21") + &parts(31, 21, "#12,#13") + &parts(32, 22, "#14"));
    // Assemblies are parts of the storey: that makes no assembly.
    t += &parts(33, 1, "#20,#22,#15");
    let m = model(&t);
    let all = [20, 10, 11, 12, 13, 21];
    for id in all {
        assert_eq!(with(&m, id), all);
    }
    assert_eq!(with(&m, 14), [22, 14]);
    assert_eq!(with(&m, 15), []);
    assert_eq!(m.assemblies().count(), 2);
}

#[test]
fn openings_and_ports_are_no_parts() {
    let mut t = beam(10) + &beam(11);
    t += "#12=IFCOPENINGELEMENT('O',$,$,$,$,$,$,$,$);\n\
          #13=IFCRELVOIDSELEMENT('V',$,$,$,#10,#12);\n\
          #14=IFCDISTRIBUTIONPORT('P',$,$,$,$,$,$,$,$,$);\n\
          #15=IFCRELNESTS('N',$,$,$,#11,(#14));\n";
    let m = model(&t);
    assert_eq!(m.assemblies().count(), 0);
    assert_eq!(with(&m, 10), []);
    assert_eq!(with(&m, 11), []);
}

#[test]
fn circles_do_no_harm() {
    let mut t = assembly(20) + &assembly(21) + &beam(10) + &beam(11) + &assembly(22);
    t += &(parts(30, 20, "#21,#10") + &parts(31, 21, "#20") + &parts(32, 22, "#11"));
    let m = model(&t);
    assert_eq!(with(&m, 20), []);
    assert_eq!(with(&m, 10), []);
    assert_eq!(with(&m, 11), [22, 11]);
}
