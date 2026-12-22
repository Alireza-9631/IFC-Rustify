//! Property editing: only the chosen elements change, whatever they share with others.
use ifc_core::{
    pending_property_sets, plan, query, templates, Edit, Model, NewProp, SavePlan, Value,
};
use rayon::prelude::*;
use std::collections::BTreeSet;

/// Elements 10..14 share property sets and properties; 10 and 11 are of type 20.
const SHARED: &str = "ISO-10303-21;
HEADER;
FILE_DESCRIPTION((''),'2;1');
FILE_NAME('','',(''),(''),'','','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0000000000000000000001',#2,'P',$,$,$,$,$,$);
#2=IFCOWNERHISTORY($,$,$,.ADDED.,$,$,$,0);
#10=IFCBEAM('0000000000000000000010',#2,'a',$,$,$,$,$,$);
#11=IFCBEAM('0000000000000000000011',#2,'b',$,$,$,$,$,$);
#12=IFCBEAM('0000000000000000000012',#2,'c',$,$,$,$,$,$);
#13=IFCBEAM('0000000000000000000013',#2,'d',$,$,$,$,$,$);
#14=IFCBEAM('0000000000000000000014',#2,'e',$,$,$,$,$,$);
#20=IFCBEAMTYPE('0000000000000000000020',#2,'T',$,$,(#40,#43),$,$,$,.BEAM.);
#21=IFCRELDEFINESBYTYPE('0000000000000000000021',#2,$,$,(#10,#11),#20);
#30=IFCPROPERTYSINGLEVALUE('Phase',$,IFCLABEL('1'),$);
#31=IFCPROPERTYSINGLEVALUE('Empty',$,$,$);
#32=IFCPROPERTYSINGLEVALUE('Weight',$,IFCMASSMEASURE(12.5),$);
#33=IFCPROPERTYSINGLEVALUE('Ok',$,IFCBOOLEAN(.T.),$);
#34=IFCPROPERTYSINGLEVALUE('Count',$,IFCINTEGER(3),$);
#35=IFCPROPERTYSINGLEVALUE('Grade',$,IFCLABEL('S235'),$);
#36=IFCPROPERTYSINGLEVALUE('Weight',$,$,$);
#37=IFCQUANTITYLENGTH('Length',$,$,6000.,$);
#38=IFCPROPERTYENUMERATEDVALUE('Status',$,(IFCLABEL('NEW')),#39);
#39=IFCPROPERTYENUMERATION('Choices',(IFCLABEL('NEW'),IFCLABEL('S235')),$);
#40=IFCPROPERTYSET('0000000000000000000040',#2,'Common',$,(#35,#30));
#41=IFCPROPERTYSET('0000000000000000000041',#2,'Common',$,(#30,#31,#32,#33,#38));
#42=IFCPROPERTYSET('0000000000000000000042',#2,'Other',$,(#30,#34,#36));
#43=IFCPROPERTYSET('0000000000000000000043',#2,'TypeOnly',$,(#35));
#44=IFCELEMENTQUANTITY('0000000000000000000044',#2,'Qto',$,$,(#37));
#50=IFCRELDEFINESBYPROPERTIES('0000000000000000000050',#2,$,$,(#11,#12,#13),#41);
#51=IFCRELDEFINESBYPROPERTIES('0000000000000000000051',#2,$,$,(#12),IFCPROPERTYSETDEFINITIONSET((#42,#44)));
#52=IFCRELDEFINESBYPROPERTIES('0000000000000000000052',#2,$,$,(#13,#14),#42);
#53=IFCRELDEFINESBYPROPERTIES('0000000000000000000053',#2,$,$,(#14),#41);
ENDSEC;
END-ISO-10303-21;
";

fn shared() -> Model {
    Model::from_bytes(SHARED.as_bytes().to_vec()).unwrap()
}

fn save(m: &Model, edits: &[Edit]) -> (Model, SavePlan) {
    let p = plan(m, edits).unwrap();
    let mut out = Vec::new();
    ifc_core::edit::write(m, &p, &mut out, &mut |_| {}).unwrap();
    let r = Model::from_bytes(out).unwrap();
    assert_eq!(r.count_dangling_refs(), m.count_dangling_refs());
    let ids: BTreeSet<u64> = r.ids.iter().copied().collect();
    assert_eq!(ids.len(), r.len(), "ids are unique");
    (r, p)
}

fn set(m: &Model, ids: &[u64], pset: &str, name: &str, v: Option<&str>) -> Edit {
    let t = ids.iter().map(|&i| m.idx_of(i).unwrap()).collect();
    Edit::set_prop(m, t, pset, name, v)
}

type Row = (String, bool, String, String);

fn rows(sets: Vec<ifc_core::PropertySet>) -> Vec<Row> {
    let mut v: Vec<Row> = sets
        .into_iter()
        .flat_map(|s| {
            let (n, t) = (s.name, s.from_type);
            s.props
                .into_iter()
                .map(move |p| (n.clone(), t, p.name, p.value))
        })
        .collect();
    v.sort();
    v
}

/// The element's own value, else its type's.
fn get(m: &Model, id: u64, pset: &str, name: &str) -> Option<String> {
    let r = rows(m.property_sets(m.idx_of(id).unwrap()));
    r.into_iter()
        .find(|x| x.0 == pset && x.2 == name)
        .map(|x| x.3)
}

/// Every element of the saved file has exactly what the app shows before saving.
fn check(m: &Model, edits: &[Edit]) -> (Model, SavePlan) {
    let (r, p) = save(m, edits);
    // On a big file: the edited elements, and a sample of the others.
    let step = (m.products.len() / 3000).max(1);
    let mut edited = vec![false; m.len()];
    for e in edits {
        if let Edit::SetProp { targets, .. } | Edit::AddProp { targets, .. } = e {
            targets.iter().for_each(|&t| edited[t as usize] = true);
        }
    }
    m.products.par_iter().enumerate().for_each(|(i, x)| {
        if p.deleted[x.rec as usize] || (i % step != 0 && !edited[x.rec as usize]) {
            return;
        }
        let want = rows(pending_property_sets(m, x.rec, edits));
        let got = rows(r.property_sets(r.idx_of(m.id(x.rec)).unwrap()));
        assert_eq!(got, want, "#{} {edits:?}", m.id(x.rec));
    });
    (r, p)
}

#[test]
fn shared_set_changes_only_for_the_chosen() {
    let m = shared();
    let (r, p) = check(&m, &[set(&m, &[12], "Common", "Phase", Some("2"))]);
    assert_eq!(p.props_changed, 1);
    assert_eq!(get(&r, 12, "Common", "Phase").unwrap(), "2");
    for e in [11, 13, 14] {
        assert_eq!(get(&r, e, "Common", "Phase").unwrap(), "1");
    }
    // "Other" shares the same property record.
    assert_eq!(get(&r, 12, "Other", "Phase").unwrap(), "1");
    assert_eq!(get(&r, 12, "Common", "Weight").unwrap(), "12.5");
}

#[test]
fn unshared_records_change_in_place() {
    let m = shared();
    // Everyone using set 41, and property 32 is only there.
    let e = [set(&m, &[11, 12, 13, 14], "Common", "Weight", Some("7,5"))];
    let (r, p) = check(&m, &e);
    assert!(p.added.is_empty());
    assert_eq!(p.patched.len(), 1); // only the property itself
    assert_eq!(r.len(), m.len());
    assert_eq!(get(&r, 13, "Common", "Weight").unwrap(), "7.5");
}

#[test]
fn value_types_are_kept() {
    let m = shared();
    let raw = |r: &Model, id: u64, pset: &str, name: &str| -> Value {
        let s = r.property_sets(r.idx_of(id).unwrap());
        let s = s.iter().find(|s| s.name == pset).unwrap();
        let p = s.props.iter().find(|p| p.name == name).unwrap();
        ifc_core::props::single_value(r, p.rec).unwrap()
    };
    let typed = |t: &str, v: Value| Value::Typed(t.into(), Box::new(v));
    let cases = [
        (
            "Common",
            "Weight",
            "8",
            "IFCMASSMEASURE",
            Value::Real("8.0".into()),
        ),
        (
            "Common",
            "Weight",
            "1e30",
            "IFCMASSMEASURE",
            Value::Real("1.E30".into()),
        ),
        ("Common", "Ok", "no", "IFCBOOLEAN", Value::Enum("F".into())),
        ("Other", "Count", "4", "IFCINTEGER", Value::Int(4)),
        (
            "Common",
            "Empty",
            "caf\u{e9}",
            "IFCLABEL",
            Value::string("caf\u{e9}"),
        ),
    ];
    for (ps, n, text, ty, v) in cases {
        let (r, _) = check(&m, &[set(&m, &[12], ps, n, Some(text))]);
        assert_eq!(raw(&r, 12, ps, n), typed(ty, v));
    }
    let (r, _) = check(&m, &[set(&m, &[12], "Qto", "Length", Some("5"))]);
    assert_eq!(raw(&r, 12, "Qto", "Length"), Value::Real("5.0".into()));
    let (r, _) = check(&m, &[set(&m, &[12], "Common", "Weight", None)]);
    assert_eq!(raw(&r, 12, "Common", "Weight"), Value::Null);
    // Values that don't fit change nothing and are reported.
    for (ps, n, text) in [
        ("Common", "Weight", Some("heavy")),
        ("Common", "Ok", Some("maybe")),
        ("Other", "Count", Some("1.5")),
        ("Common", "Status", Some("OLD")),
        ("Qto", "Length", None),
        ("Common", "Nothing", Some("x")),
    ] {
        let (_, p) = check(&m, &[set(&m, &[12], ps, n, text)]);
        assert_eq!((p.props_changed, p.warnings.len()), (0, 1), "{n}");
        assert!(p.added.is_empty() && p.patched.is_empty());
    }
}

#[test]
fn type_values_are_overridden_on_the_element() {
    let m = shared();
    let e = [
        set(&m, &[10], "TypeOnly", "Grade", Some("S355")),
        set(&m, &[11], "Common", "Grade", Some("S460")),
    ];
    let (r, _) = check(&m, &e);
    assert_eq!(get(&r, 10, "TypeOnly", "Grade").unwrap(), "S355");
    assert_eq!(get(&r, 11, "TypeOnly", "Grade").unwrap(), "S235");
    assert_eq!(get(&r, 11, "Common", "Grade").unwrap(), "S460");
    assert_eq!(get(&r, 20, "TypeOnly", "Grade").unwrap(), "S235");
    // Editing the type itself reaches its elements.
    let (r, _) = check(&m, &[set(&m, &[20], "TypeOnly", "Grade", Some("X"))]);
    assert_eq!(get(&r, 10, "TypeOnly", "Grade").unwrap(), "X");
}

#[test]
fn deletes_and_edits_together() {
    let m = shared();
    let del = |ids: &[u64]| Edit::Delete(ids.iter().map(|&i| m.idx_of(i).unwrap()).collect());
    let e = [
        set(&m, &[12, 13], "Common", "Phase", Some("9")),
        del(&[11, 13, 14]),
    ];
    let (r, p) = check(&m, &e);
    assert_eq!(p.props_changed, 1);
    assert_eq!(get(&r, 12, "Common", "Phase").unwrap(), "9");
}

/// Small deterministic random numbers.
struct Rng(u64);
impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

fn random_edits(m: &Model, rng: &mut Rng, max_targets: usize) -> Vec<Edit> {
    let all: Vec<u32> = m.products.iter().map(|p| p.rec).collect();
    let texts = [
        Some("1"),
        Some("2.5"),
        Some("abc"),
        Some("yes"),
        Some("S235"),
        None,
    ];
    let mut out = Vec::new();
    for _ in 0..1 + rng.below(5) {
        let n = 1 + rng.below(max_targets);
        let t: Vec<u32> = (0..n).map(|_| all[rng.below(all.len())]).collect();
        if rng.below(6) == 0 {
            // (The preview does not follow the deletion of a type.)
            let mut t = t[..n.div_ceil(4)].to_vec();
            t.retain(|&r| !m.is_a(r, "IfcTypeObject"));
            out.push(Edit::Delete(t));
            continue;
        }
        let props: Vec<(String, String)> = m
            .property_sets(t[0])
            .into_iter()
            .flat_map(|s| s.props.into_iter().map(move |p| (s.name.clone(), p.name)))
            .collect();
        if props.is_empty() {
            continue;
        }
        let (ps, n) = &props[rng.below(props.len())];
        if rng.below(3) == 0 {
            // New ones and existing ones, in new sets and in existing ones.
            let kinds = [
                ("IfcLabel", "x"),
                ("IfcReal", "2.5"),
                ("#Length", "7"),
                ("=A|S235", "S235"),
            ];
            let (k, v) = kinds[rng.below(kinds.len())];
            let ps = if rng.below(2) == 0 { ps } else { "Mine" };
            let n = if rng.below(3) == 0 {
                n
            } else {
                ["N1", "N2"][rng.below(2)]
            };
            out.push(Edit::add_prop(t, ps, n, NewProp::parse(k, v).unwrap()));
            continue;
        }
        if rng.below(3) == 0 {
            let ps = if rng.below(2) == 0 { ps } else { "Mine" };
            out.push(Edit::set_prop(
                m,
                t,
                ps,
                ["N1", "N2"][rng.below(2)],
                texts[rng.below(texts.len())],
            ));
            continue;
        }
        out.push(Edit::set_prop(m, t, ps, n, texts[rng.below(texts.len())]));
    }
    out
}

#[test]
fn random_edits_save_what_is_shown() {
    let mut rng = Rng(0x9E3779B97F4A7C15);
    let m = shared();
    for _ in 0..3000 {
        check(&m, &random_edits(&m, &mut rng, 4));
    }
    for f in ["small_ifc4.ifc", "small_ifc2x3.ifc"] {
        let path = format!("{}/tests/data/{f}", env!("CARGO_MANIFEST_DIR"));
        let m = Model::from_bytes(std::fs::read(path).unwrap()).unwrap();
        for _ in 0..200 {
            check(&m, &random_edits(&m, &mut rng, 20));
        }
    }
}

/// The same on a real file: `IFC_FILE=model.ifc cargo test --release -- --ignored`.
#[test]
#[ignore]
fn random_edits_on_a_real_file() {
    let m = Model::from_bytes(std::fs::read(std::env::var("IFC_FILE").unwrap()).unwrap()).unwrap();
    let mut rng = Rng(42);
    let rounds = std::env::var("ROUNDS").map_or(5, |r| r.parse().unwrap());
    for _ in 0..rounds {
        check(&m, &random_edits(&m, &mut rng, 400));
    }
}

fn add(m: &Model, ids: &[u64], pset: &str, name: &str, kind: &str, v: &str) -> Edit {
    let t = ids.iter().map(|&i| m.idx_of(i).unwrap()).collect();
    Edit::add_prop(t, pset, name, NewProp::parse(kind, v).unwrap())
}

#[test]
fn adding_properties() {
    let m = shared();
    let all = [10, 11, 12, 13, 14, 20];
    let e = [
        add(&m, &all, "Mine", "Status", "=NEW|EXISTING", "existing"),
        add(&m, &all, "Mine", "Zone", "IfcInteger", "4"),
        add(&m, &[10], "Mine", "Long", "#Length", "2,5"),
        // Into a set that 11, 13 and 14 share; and one that 10 only has from its type.
        add(&m, &[12], "Common", "Zone", "IfcLabel", "A"),
        add(&m, &[10], "Common", "Zone", "IfcLabel", "B"),
        // 12 has it (it keeps its type), 10 inherits it.
        add(&m, &[10, 12], "Common", "Phase", "IfcInteger", "8"),
        set(&m, &all, "Mine", "Zone", Some("5")),
        set(&m, &all, "Mine", "Zone", Some("five")),
    ];
    let (r, _) = check(&m, &e);
    let of = |c: &str| {
        let n = (0..r.len() as u32).filter(|&i| r.type_name(i) == c).count();
        n - (0..m.len() as u32).filter(|&i| m.type_name(i) == c).count()
    };
    // One new set and relationship for all of them, not one each.
    assert_eq!(
        (of("IFCPROPERTYENUMERATEDVALUE"), of("IFCQUANTITYLENGTH")),
        (1, 1)
    );
    for id in all {
        assert_eq!(get(&r, id, "Mine", "Status").unwrap(), "EXISTING");
        assert_eq!(get(&r, id, "Mine", "Zone").unwrap(), "5");
    }
    assert_eq!(get(&r, 12, "Common", "Zone").unwrap(), "A");
    assert_eq!(get(&r, 11, "Common", "Zone"), None);
    assert_eq!(get(&r, 10, "Common", "Phase").unwrap(), "8");
    assert_eq!(get(&r, 20, "Common", "Phase").unwrap(), "1");
    // The choice can be edited after saving.
    let (r2, _) = check(&r, &[set(&r, &[12], "Mine", "Status", Some("NEW"))]);
    assert_eq!(get(&r2, 12, "Mine", "Status").unwrap(), "NEW");
    assert_eq!(get(&r2, 13, "Mine", "Status").unwrap(), "EXISTING");
    for (k, v) in [
        ("IfcReal", "x"),
        ("IfcLabel", " "),
        ("=A|B", "C"),
        ("IfcWall", "1"),
    ] {
        assert!(NewProp::parse(k, v).is_err(), "{k} {v}");
    }
}

#[test]
fn standard_sets() {
    let m = shared();
    let at = |id| m.idx_of(id).unwrap();
    let names =
        |r: &[u32]| -> Vec<&str> { templates::fitting(&m, r).iter().map(|t| t.name).collect() };
    let beam = names(&[at(10), at(12)]);
    assert!(beam.contains(&"Pset_BeamCommon") && beam.contains(&"Qto_BeamBaseQuantities"));
    assert!(!beam.contains(&"Pset_WallCommon"));
    assert!(names(&[at(20)]).contains(&"Pset_BeamCommon"));
    assert!(!names(&[at(10), at(1)]).contains(&"Pset_BeamCommon"));
    let k = templates::kind_of(&m, "Pset_BeamCommon", "LoadBearing");
    assert_eq!(k, Some("IfcBoolean"));
    // Every kind in the lists can be written.
    for f in ["IFC2X3", "IFC4", "IFC4X3_ADD2"] {
        let m =
            Model::from_bytes(SHARED.replace("'IFC4'", &format!("'{f}'")).into_bytes()).unwrap();
        assert!(templates::all(&m).len() > 200);
        for t in templates::all(&m) {
            for (n, k) in &t.props {
                let text = match *k {
                    k if k.starts_with('=') => k[1..].split('|').next().unwrap(),
                    "IfcBoolean" | "IfcLogical" => "yes",
                    _ => "1",
                };
                assert!(NewProp::parse(k, text).is_ok(), "{f} {} {n} {k}", t.name);
            }
        }
    }
}

/// Searching with unsaved changes finds what searching the saved file finds.
fn check_search(m: &Model, edits: &[Edit], conds: &[&str]) {
    let (r, p) = save(m, edits);
    for c in conds {
        let c = [query::Cond::parse(c).unwrap()];
        let ids = |m: &Model, edits: &[Edit]| -> BTreeSet<u64> {
            let hits = query::matches(m, &c, edits, &|_| {});
            let hits = m.products.iter().zip(hits).filter(|x| x.1);
            hits.map(|(p, _)| m.id(p.rec)).collect()
        };
        let mut now = ids(m, edits);
        now.retain(|&i| !p.deleted[m.idx_of(i).unwrap() as usize]);
        assert_eq!(now, ids(&r, &[]), "{} {edits:?}", c[0].text());
    }
}

#[test]
fn search_sees_unsaved_changes() {
    let m = shared();
    let conds = [
        "Phase = 1",
        "Common.phase = 2.5",
        "Mine.N1 exists",
        "N2 missing",
        "*.N1 != x",
        "Weight > 2",
        "Anything = 2.5",
        "Anything !~ S23",
        "Anything ~ beam",
        "Tag = T9",
        "Tag missing",
    ];
    let mut rng = Rng(77);
    for _ in 0..1500 {
        let mut e = random_edits(&m, &mut rng, 4);
        e.push(Edit::SetAttr {
            targets: vec![m.idx_of(10 + rng.below(5) as u64).unwrap()],
            attr: "Tag".into(),
            value: Value::string("T9"),
        });
        check_search(&m, &e, &conds);
    }
    let e = [
        set(&m, &[11, 12], "Common", "Phase", Some("2")),
        add(&m, &[14], "Mine", "Zone", "IfcLabel", "A"),
    ];
    let n = |c: &str| {
        let c = [query::Cond::parse(c).unwrap()];
        let h = query::matches(&m, &c, &e, &|_| {});
        h.iter().filter(|&&x| x).count()
    };
    assert_eq!(
        (
            n("Changed exists"),
            n("Changed = Phase"),
            n("Changed ~ mine.")
        ),
        (3, 2, 1)
    );
}
