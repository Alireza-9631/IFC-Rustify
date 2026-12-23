//! Documents of elements.
use ifc_core::documents::*;
use ifc_core::query::{matches, Cond};
use ifc_core::{edit, Edit, Model};
use std::path::PathBuf;
use std::sync::Arc;

const FILES: [&str; 2] = ["small_ifc2x3.ifc", "small_ifc4.ifc"];

fn open(name: &str) -> Model {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    Model::open(&dir.join(name), &|_, _| {}).unwrap()
}

fn text(m: &Model, edits: &[Edit]) -> String {
    let mut out = Vec::new();
    let p = edit::plan(m, edits).unwrap();
    edit::write(m, &p, &mut out, &mut |_| {}).unwrap();
    String::from_utf8(out).unwrap()
}

fn save(m: &Model, edits: &[Edit]) -> Model {
    let new = Model::from_bytes(text(m, edits).into_bytes()).unwrap();
    assert_eq!(new.count_dangling_refs(), 0);
    new
}

fn set(d: Vec<Document>) -> Edit {
    Edit::Documents(Arc::new(d))
}

fn elements(m: &Model) -> Vec<u32> {
    let all = 0..m.products.len() as u32;
    let a = m.assemblies();
    all.filter(|&p| m.is_a(m.products[p as usize].rec, "IfcElement") && a.with(p).is_empty())
        .filter(|&p| !m.is_a(m.products[p as usize].rec, "IfcFeatureElement"))
        .collect()
}

fn doc(m: &Model, name: &str, at: &str, l: &[u32]) -> Document {
    let mut d = Document::new(name, at);
    d.change(m, l, true);
    d
}

/// Name, place and GlobalIds.
fn say(m: &Model) -> Vec<(String, String, Vec<String>)> {
    let one = |d: Document| (d.name, d.location, guids(m, &d.elements));
    read(m).into_iter().map(one).collect()
}

fn guids(m: &Model, l: &[u32]) -> Vec<String> {
    let guid = |&p: &u32| m.products[p as usize].guid.to_string();
    let mut l: Vec<String> = l.iter().map(guid).collect();
    l.sort();
    l
}

#[test]
fn link_change_and_delete() {
    for file in FILES {
        let m = open(file);
        let e = elements(&m);
        let (had, base) = (read(&m), say(&m));
        let n = had.len();
        let mut all = had;
        all.push(doc(&m, "Plan é", "Plans/A 1.pdf", &e[..2]));
        all.push(doc(&m, "Web", "https://a.example/x?y=1", &e[1..3]));
        let edits = [set(all)];
        let hit = matches(
            &m,
            &[Cond::parse("Document ~ plan").unwrap()],
            &edits,
            &|_| {},
        );
        let hit: Vec<u32> = (0..).zip(hit).filter(|x| x.1).map(|x| x.0).collect();
        assert_eq!(hit, e[..2]);
        let m2 = save(&m, &edits);
        let mut want = base;
        want.push(("Plan é".into(), "Plans/A 1.pdf".into(), guids(&m, &e[..2])));
        let web = "https://a.example/x?y=1".to_string();
        want.push(("Web".into(), web, guids(&m, &e[1..3])));
        assert_eq!(say(&m2), want);

        // The same again changes nothing.
        let p = edit::plan(&m2, &[set(read(&m2))]).unwrap();
        assert!(p.patched.is_empty() && p.added.is_empty());
        assert_eq!(p.deleted_count(), 0);

        // Another place, one element for another, and a document less.
        let of = |p: u32| m2.product_by_guid(&m.products[p as usize].guid).unwrap();
        let e2: Vec<u32> = e.iter().map(|&p| of(p)).collect();
        let mut all = read(&m2);
        all[n].location = "B.pdf".into();
        assert_eq!(all[n].change(&m2, &e2[..1], false), 1);
        assert_eq!(all[n].change(&m2, &e2[2..3], true), 1);
        all.remove(n + 1);
        let m3 = save(&m2, &[set(all)]);
        want.truncate(n);
        want.push(("Plan é".into(), "B.pdf".into(), guids(&m, &e[1..3])));
        assert_eq!(say(&m3), want);
        assert_eq!(m3.products.len(), m.products.len());

        // An element that goes takes only itself.
        let gone = Edit::Delete(vec![m2.products[e2[1] as usize].rec]);
        let m4 = save(&m2, &[gone]);
        assert_eq!(say(&m4)[n].2, guids(&m, &e[..1]));
        assert_eq!(say(&m4)[n + 1].2, guids(&m, &e[2..3]));
    }
}

/// Other programs describe the document in a record of its own.
#[test]
fn with_information() {
    for (file, info, refer) in [
        (
            FILES[0],
            "IFCDOCUMENTINFORMATION('D1','Report',$,(#9000001),$,$,$,$,$,$,$,$,$,$,$,$,$)",
            "IFCDOCUMENTREFERENCE('r.pdf','1','Page')",
        ),
        (
            FILES[1],
            "IFCDOCUMENTINFORMATION('D1','Report',$,'r.pdf',$,$,$,$,$,$,$,$,$,$,$,$,$)",
            "IFCDOCUMENTREFERENCE($,$,$,$,#9000000)",
        ),
    ] {
        let m = open(file);
        let e = elements(&m);
        let n = read(&m).len();
        let to = if file == FILES[0] { 9000000 } else { 9000001 };
        let el = m.id(m.products[e[0] as usize].rec);
        let more = format!(
            "#9000000={info};\n#9000001={refer};\n#9000002=IFCRELASSOCIATESDOCUMENT(\
             '3vHRQ8oT0Hsm00051Mm008',$,$,$,(#{el}),#{to});\nENDSEC;\nEND-ISO"
        );
        let t = text(&m, &[]);
        let k = t.rfind("ENDSEC;\nEND-ISO").unwrap();
        let t = format!("{}{more}{}", &t[..k], &t[k + "ENDSEC;\nEND-ISO".len()..]);
        let m = Model::from_bytes(t.into_bytes()).unwrap();
        let mut all = read(&m);
        assert_eq!(all.len(), n + 1);
        assert_eq!(all[n].name, "Report");
        assert_eq!(
            (all[n].location.as_str(), all[n].elements.len()),
            ("r.pdf", 1)
        );
        all[n].location = "new.pdf".into();
        let m2 = save(&m, &[set(all.clone())]);
        assert_eq!(read(&m2)[n].location, "new.pdf");
        all.pop();
        let m3 = save(&m, &[set(all)]);
        assert_eq!(read(&m3).len(), n);
        assert_eq!(m3.products.len(), m.products.len());
    }
}
