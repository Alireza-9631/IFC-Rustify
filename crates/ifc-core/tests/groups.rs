//! Groups and the status of elements.
use ifc_core::groups::*;
use ifc_core::query::{matches, values, Cond, Field};
use ifc_core::{edit, Edit, Model, NewProp};
use std::path::PathBuf;
use std::sync::Arc;

const FILES: [&str; 2] = ["small_ifc2x3.ifc", "small_ifc4.ifc"];

fn open(name: &str) -> Model {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    Model::open(&dir.join(name), &|_, _| {}).unwrap()
}

fn save(m: &Model, edits: &[Edit]) -> Model {
    let mut out = Vec::new();
    let p = edit::plan(m, edits).unwrap();
    edit::write(m, &p, &mut out, &mut |_| {}).unwrap();
    let new = Model::from_bytes(out).unwrap();
    assert_eq!(new.count_dangling_refs(), 0);
    new
}

fn set(g: Vec<Group>) -> Edit {
    Edit::Groups(Arc::new(g))
}

/// Some elements that are parts of nothing.
fn elements(m: &Model) -> Vec<u32> {
    let all = 0..m.products.len() as u32;
    let a = m.assemblies();
    let l: Vec<u32> = all
        .filter(|&p| m.is_a(m.products[p as usize].rec, "IfcElement") && a.with(p).is_empty())
        .filter(|&p| !m.is_a(m.products[p as usize].rec, "IfcFeatureElement"))
        .collect();
    assert!(l.len() >= 3, "{}", l.len());
    l
}

fn group(m: &Model, name: &str, l: &[u32]) -> Group {
    let mut g = Group::new(name);
    g.change(m, l, true);
    g
}

/// Name and GlobalIds, whatever file it is in.
fn say(m: &Model) -> Vec<(String, Vec<String>)> {
    let guid = |&p: &u32| m.products[p as usize].guid.to_string();
    let one = |g: Group| {
        let mut l: Vec<String> = g.elements.iter().map(guid).collect();
        l.sort();
        (g.name, l)
    };
    read(m).into_iter().map(one).collect()
}

fn guids(m: &Model, l: &[u32]) -> Vec<String> {
    let guid = |&p: &u32| m.products[p as usize].guid.to_string();
    let mut l: Vec<String> = l.iter().map(guid).collect();
    l.sort();
    l
}

fn by_guid(m: &Model, of: &Model, l: &[u32]) -> Vec<u32> {
    let guid = |&p: &u32| m.product_by_guid(&of.products[p as usize].guid).unwrap();
    l.iter().map(guid).collect()
}

#[test]
fn make_change_and_delete() {
    for file in FILES {
        let m = open(file);
        let e = elements(&m);
        let (had, base) = (read(&m), say(&m));
        let mut all = had.clone();
        all.push(group(&m, "Lot 1", &e[..2]));
        all.push(group(&m, "Façade é", &e[1..3]));
        all.push(Group::new("Empty"));
        let m2 = save(&m, &[set(all)]);
        let mut want = base.clone();
        want.push(("Lot 1".into(), guids(&m, &e[..2])));
        want.push(("Façade é".into(), guids(&m, &e[1..3])));
        want.push(("Empty".into(), vec![]));
        assert_eq!(say(&m2), want);

        // The same again changes nothing.
        let p = edit::plan(&m2, &[set(read(&m2))]).unwrap();
        assert!(p.patched.is_empty() && p.added.is_empty() && !p.groups_changed);
        assert_eq!(p.deleted_count(), 0);

        // Another name, one element for another, and a group less.
        let (n, e2) = (had.len(), by_guid(&m2, &m, &e));
        let mut all = read(&m2);
        all[n].name = "Lot A".into();
        assert_eq!(all[n].change(&m2, &e2[..1], false), 1);
        assert_eq!(all[n].change(&m2, &e2[1..3], true), 1);
        all.remove(n + 1);
        assert_eq!(all[n + 1].change(&m2, &e2[..1], true), 1);
        let m3 = save(&m2, &[set(all)]);
        let mut want = base;
        want.push(("Lot A".into(), guids(&m, &e[1..3])));
        want.push(("Empty".into(), guids(&m, &e[..1])));
        assert_eq!(say(&m3), want);
        assert_eq!(m3.products.len(), m.products.len());

        // Without elements the group stays.
        let mut all = read(&m3);
        let l = all[n].elements.to_vec();
        assert_eq!(all[n].change(&m3, &l, false), 2);
        let m4 = save(&m3, &[set(all)]);
        assert_eq!(say(&m4)[n], ("Lot A".into(), vec![]));
    }
}

#[test]
fn deleted_elements_leave() {
    for file in FILES {
        let m = open(file);
        let e = elements(&m);
        let mut all = read(&m);
        let n = all.len();
        all.push(group(&m, "Lot 1", &e[..3]));
        let gone = |m: &Model, p: u32| Edit::Delete(vec![m.products[p as usize].rec]);
        // Both new, and in either order.
        let a = save(&m, &[set(all.clone()), gone(&m, e[0])]);
        let b = save(&m, &[gone(&m, e[0]), set(all.clone())]);
        // In the file already.
        let c = save(&m, &[set(all)]);
        let p = by_guid(&c, &m, &e[..1])[0];
        let mut again = read(&c);
        again[n].name = "Lot 1".into();
        let c = save(&c, &[gone(&c, p), set(again)]);
        for x in [a, b, c] {
            assert_eq!(say(&x)[n], ("Lot 1".into(), guids(&m, &e[1..3])));
        }
    }
}

#[test]
fn as_values() {
    let m = open(FILES[1]);
    let e = elements(&m);
    let all = vec![
        group(&m, "Lot 10", &e[..2]),
        group(&m, "Lot 2", &e[1..3]),
        group(&m, "Lot 2", &e[..1]),
    ];
    assert_eq!(titles(&all), ["Lot 10", "Lot 2", "Lot 2 (2)"]);
    let (v, more) = ifc_core::groups::values(&m, &all);
    assert_eq!(v.texts, ["Lot 2", "Lot 2 (2)", "Lot 10"]);
    let of = |p: u32| {
        let first = std::iter::once(v.of[p as usize]);
        let rest = more.iter().filter(|x| x.0 == p).map(|x| x.1);
        first.chain(rest).collect::<Vec<u32>>()
    };
    assert_eq!(
        [of(e[0]), of(e[1]), of(e[2])],
        [vec![1, 2], vec![0, 2], vec![0]]
    );
    let edits = [set(all)];
    let found = |c: &str| {
        let hit = matches(&m, &[Cond::parse(c).unwrap()], &edits, &|_| {});
        (0..)
            .zip(hit)
            .filter(|x| x.1)
            .map(|x| x.0)
            .collect::<Vec<u32>>()
    };
    assert_eq!(found("Group ~ lot 10"), e[..2]);
    assert_eq!(found("Group exists"), e[..3]);
}

#[test]
fn status_is_a_property() {
    for file in FILES {
        let m = open(file);
        let e = elements(&m);
        let recs = |l: &[u32]| l.iter().map(|&p| m.products[p as usize].rec).collect();
        let to = |l: &[u32], s: &str| {
            let p = NewProp::parse("IfcLabel", s).unwrap();
            Edit::add_prop(recs(l), STATUS.0, STATUS.1, p)
        };
        let edits = [
            to(&e[..3], "Delivered"),
            to(&e[..1], "Erected"),
            Edit::set_prop(&m, recs(&e[2..3]), STATUS.0, STATUS.1, None),
        ];
        let m2 = save(&m, &edits);
        let e2 = by_guid(&m2, &m, &e);
        for (m, l, edits) in [(&m, &e, &edits[..]), (&m2, &e2, &[])] {
            let v = values(m, &Field::parse(STATUS_FIELD), edits);
            let text = |p: u32| v.texts.get(v.of[p as usize] as usize).map(|t| &**t);
            assert_eq!(text(l[0]), Some("Erected"));
            assert_eq!(text(l[1]), Some("Delivered"));
            assert_eq!(text(l[2]), None);
        }
    }
}
