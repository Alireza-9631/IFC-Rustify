//! Build sequences: dates, reading, editing and saving.
use ifc_core::query::Field;
use ifc_core::schedule::*;
use ifc_core::{edit, split, Edit, Model};
use std::path::PathBuf;
use std::sync::Arc;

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

fn set(s: Schedule) -> Edit {
    Edit::Schedules(Arc::new(vec![s]))
}

fn elements(m: &Model, class: &str) -> Vec<u32> {
    let all = 0..m.products.len() as u32;
    all.filter(|&p| m.is_a(m.products[p as usize].rec, class))
        .collect()
}

fn count(m: &Model, class: &str) -> usize {
    (0..m.len() as u32).filter(|&r| m.is_a(r, class)).count()
}

fn guids(m: &Model, s: &Step) -> Vec<String> {
    let guid = |&p: &u32| m.products[p as usize].guid.to_string();
    let mut v: Vec<String> = s.elements.iter().map(guid).collect();
    v.sort();
    v
}

/// All that a step says, whatever file it is in.
fn say(m: &Model, s: &Schedule) -> Vec<String> {
    let codes = |a: &u64| s.steps[s.index(*a).unwrap()].code.clone();
    let line = |x: &Step| {
        let after: Vec<String> = x.after.iter().map(codes).collect();
        let (a, b) = (x.start, x.finish);
        format!(
            "{} {} {:?} {a:?} {b:?} {} {} {after:?} {:?}",
            x.code,
            x.name,
            x.kind,
            x.level,
            x.milestone,
            guids(m, x)
        )
    };
    s.steps.iter().map(line).collect()
}

#[test]
fn calendar() {
    for d in (-200_000..200_000).step_by(37) {
        let [y, m, dd] = date(d);
        assert_eq!(days(y, m, dd), d);
    }
    assert_eq!(date_text(0), "1970-01-01");
    assert_eq!(parse_time("2026-02-29"), None);
    let day = |s: &str| parse_time(s).unwrap() / DAY;
    assert_eq!(parse_time("2027-01-04T08:30:00Z").unwrap() % DAY, 30_600);
    let (monday, friday) = (day("2027-01-04"), day("2027-01-08"));
    assert!(!weekend(monday) && !weekend(friday) && weekend(friday + 1) && weekend(friday + 2));
    assert_eq!(work_day(friday + 1, true), monday + 7);
    assert_eq!(add_days(monday, 5, true), monday + 7);
    assert_eq!(add_days(friday, -5, true), friday - 7);
    for a in monday..monday + 7 {
        for n in -12..12 {
            let a = work_day(a, true);
            assert_eq!(days_between(a, add_days(a, n, true), true), n);
        }
    }
}

#[test]
fn a_new_sequence_is_saved_and_changed() {
    for f in ["small_ifc2x3.ifc", "small_ifc4.ifc"] {
        let m = open(f);
        assert!(read(&m).is_empty());
        let tree = Tree::new(&m);
        let (walls, chairs) = (
            elements(&m, "IfcWall"),
            elements(&m, "IfcFurnishingElement"),
        );
        let monday = parse_time("2027-01-04").unwrap() / DAY;
        let mut s = Schedule::new("Séquence");
        for (name, list) in [("Phase 1", &walls), ("Phase 2", &chairs)] {
            let key = s.add_step(name, monday, 5, true);
            let k = s.index(key).unwrap();
            s.assign(&m, &tree, k, list);
        }
        // Another week, linked.
        assert_eq!(s.steps[1].days(), Some([monday + 7, monday + 11]));
        assert_eq!(s.steps[1].after, [s.steps[0].key]);

        let one = save(&m, &[set(s.clone())]);
        let r = read(&one);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].name, "Séquence");
        assert_eq!(say(&one, &r[0]), say(&m, &s), "{f}");
        // Nothing changed: nothing is written.
        let same = edit::plan(&one, &[set(r[0].clone())]).unwrap();
        assert!(same.patched.is_empty() && same.added.is_empty() && !same.schedule_changed);

        // Two days later, the next one follows; one element changes its step.
        let mut s = r[0].clone();
        let tree = Tree::new(&one);
        s.move_step(0, monday, monday + 6 + 2, true, true);
        assert_eq!(s.steps[1].days(), Some([monday + 9, monday + 15]));
        let first = s.steps[0].elements[0];
        s.assign(&one, &tree, 1, &[first]);
        s.steps[1].name = "Deux".into();
        s.steps[1].kind = Kind::Remove;
        let dates = count(&one, "IfcCalendarDate");
        let two = save(&one, &[set(s.clone())]);
        assert_eq!(say(&two, &read(&two)[0]), say(&one, &s), "{f}");
        assert_eq!(count(&two, "IfcTask"), 2);
        assert!(count(&two, "IfcCalendarDate") <= dates, "old dates go");

        // Without the first step, then without any.
        let mut s = read(&two).remove(0);
        s.remove_step(0);
        let three = save(&two, &[set(s)]);
        assert_eq!(count(&three, "IfcTask"), 1);
        assert_eq!(count(&three, "IfcRelSequence"), 0);
        assert_eq!(read(&three)[0].steps[0].name, "Deux");
        let none = save(&two, &[Edit::Schedules(Arc::default())]);
        for class in [
            "IfcTask",
            "IfcControl",
            "IfcRelAssigns",
            "IfcRelSequence",
            "IfcCalendarDate",
            "IfcLocalTime",
        ] {
            assert_eq!(count(&none, class), 0, "{f} {class}");
        }
        assert_eq!(none.len(), m.len());
    }
}

#[test]
fn deleted_elements_leave_their_step() {
    for f in ["small_ifc2x3.ifc", "small_ifc4.ifc"] {
        let m = open(f);
        let tree = Tree::new(&m);
        let chairs = elements(&m, "IfcFurnishingElement");
        let mut s = Schedule::new("S");
        s.add_step("One", 20_000, 1, false);
        s.assign(&m, &tree, 0, &chairs);
        let recs = |l: &[u32]| l.iter().map(|&p| m.products[p as usize].rec).collect();
        let delete = Edit::Delete(recs(&chairs[..4]));
        // At once, and after saving.
        let a = save(&m, &[set(s.clone()), delete]);
        assert_eq!(read(&a)[0].steps[0].elements.len(), chairs.len() - 4);
        let gone = Edit::Delete(recs(&chairs));
        let b = save(&m, &[set(s), gone]);
        assert_eq!(read(&b)[0].steps[0].elements.len(), 0);
        let rest = read(&a)[0].steps[0].elements.to_vec();
        let rest = rest.iter().map(|&p| a.products[p as usize].rec).collect();
        let c = save(&a, &[Edit::Delete(rest)]);
        assert_eq!(count(&c, "IfcTask"), 1);
        assert_eq!(count(&c, "IfcRelAssignsToProcess"), 0);
    }
}

#[test]
fn the_state_on_a_date() {
    let m = open("small_ifc4.ifc");
    let tree = Tree::new(&m);
    let (walls, chairs) = (
        elements(&m, "IfcWall"),
        elements(&m, "IfcFurnishingElement"),
    );
    let mut s = Schedule::new("S");
    for (name, list) in [("A", &walls[..1]), ("B", &chairs[..1]), ("C", &walls[..1])] {
        let key = s.add_step(name, 20_000, 2, false);
        let k = s.index(key).unwrap();
        s.steps[k].kind = if name == "C" {
            Kind::Remove
        } else {
            Kind::Build
        };
        s.assign(&m, &tree, k, list);
    }
    let line = Timeline::new(&m, &tree, &s);
    let at = |day: i64, p: u32| line.states(&line.when(day * DAY + DAY / 2))[p as usize];
    let (wall, chair) = (walls[0], chairs[0]);
    let got = [19_999, 20_000, 20_002, 20_004, 20_006].map(|d| (at(d, wall), at(d, chair)));
    use State::*;
    let want = [
        (Later, Later),
        (Active(0), Later),
        (Built(0), Active(1)),
        (Leaving(2), Built(1)),
        (Gone, Built(1)),
    ];
    assert_eq!(got, want);
    assert_eq!(at(20_000, walls[1]), Free);

    // The whole building in one step; a step of its own comes first.
    let storey = elements(&m, "IfcBuilding");
    let mut s = Schedule::new("S");
    s.add_step("All", 20_000, 2, false);
    s.assign(&m, &tree, 0, &storey);
    s.add_step("Chair", 20_000, 2, false);
    s.assign(&m, &tree, 1, &chairs[..1]);
    let line = Timeline::new(&m, &tree, &s);
    assert_eq!(
        (line.of(chairs[0]), line.of(chairs[1])),
        (&[1][..], &[0][..])
    );
}

/// As planning software writes it: tasks in tasks, dates without times, other links.
#[test]
fn a_schedule_from_other_software() {
    let m = open("small_ifc4.ifc");
    let mut text = String::from_utf8(m.data().to_vec()).unwrap();
    let wall = m.id(m.products[elements(&m, "IfcWall")[0] as usize].rec);
    let more = format!(
        "#900001=IFCWORKSCHEDULE('0000000000000000000001',$,'Plan',$,$,'WS','2026-01-01T00:00:00',$,'Why',$,$,'2026-01-05T00:00:00',$,.BASELINE.);
#900002=IFCTASK('0000000000000000000002',$,'All','Keep me',$,'1',$,'Started',$,.F.,5,$,.CONSTRUCTION.);
#900003=IFCTASK('0000000000000000000003',$,'Late',$,$,'1.2',$,$,$,.F.,$,#900013,.INSTALLATION.);
#900004=IFCTASK('0000000000000000000004',$,'Early',$,$,'1.1',$,$,$,.F.,$,#900014,$);
#900013=IFCTASKTIME('t',.MEASURED.,$,.WORKTIME.,'P2D','2026-01-12','2026-01-13',$,$,$,$,$,$,.T.,$,$,$,$,$,0.5);
#900014=IFCTASKTIME($,$,$,$,$,'2026-01-05T07:00:00','2026-01-07T00:00:00',$,$,$,$,$,$,$,$,$,$,$,$,$);
#900020=IFCRELASSIGNSTOCONTROL('0000000000000000000005',$,$,$,(#900002),$,#900001);
#900021=IFCRELNESTS('0000000000000000000006',$,$,$,#900002,(#900003,#900004));
#900022=IFCRELSEQUENCE('0000000000000000000007',$,$,$,#900004,#900003,$,$,$);
#900023=IFCRELSEQUENCE('0000000000000000000008',$,$,$,#900004,#900003,$,.START_START.,$);
#900024=IFCRELASSIGNSTOPRODUCT('0000000000000000000009',$,$,$,(#900003,#900004),$,#{wall});
#900025=IFCTASK('000000000000000000000A',$,'Alone',$,$,$,$,$,$,.T.,$,$,$);
ENDSEC;\nEND-ISO"
    );
    let at = text.rfind("ENDSEC;").unwrap();
    text.replace_range(at..text.rfind("END-ISO").unwrap() + 7, &more);
    let m = Model::from_bytes(text.into_bytes()).unwrap();
    let all = read(&m);
    assert_eq!(all.len(), 2);
    let names = |s: &Schedule| -> Vec<(String, u16)> {
        s.steps.iter().map(|x| (x.name.clone(), x.level)).collect()
    };
    let want = [("All", 0), ("Early", 1), ("Late", 1)].map(|(n, l)| (n.to_string(), l));
    assert_eq!(names(&all[0]), want);
    assert_eq!(names(&all[1]), [("Alone".to_string(), 0)]);
    let day = |s: &str| parse_time(s).unwrap() / DAY;
    let s = &all[0];
    // Midnight is the end of the day before; a finish without a time includes its day.
    let (a, b) = (day("2026-01-05"), day("2026-01-12"));
    assert_eq!(s.steps[1].days(), Some([a, a + 1]));
    assert_eq!(s.steps[2].days(), Some([b, b + 1]));
    assert_eq!(s.steps[2].after, [s.steps[1].key]);
    let wall = elements(&m, "IfcWall")[0];
    assert_eq!(*s.steps[2].elements, [wall]);

    // Only what is edited changes.
    let mut new = all.clone();
    new[0].move_step(1, a + 1, a + 2, true, true);
    assert_eq!(new[0].steps[2].days(), Some([b + 1, b + 2]));
    let k = 2;
    new[0].unassign(k, &[wall].into_iter().collect());
    let out = save(&m, &[Edit::Schedules(Arc::new(new.clone()))]);
    assert_eq!(say(&out, &read(&out)[0]), say(&m, &new[0]));
    let task = |m: &Model, name: &str| -> String {
        let all = 0..m.len() as u32;
        let r = all.clone().find(|&r| {
            m.is_a(r, "IfcTask") && m.attr(r, "Name").unwrap().as_str().unwrap() == name
        });
        String::from_utf8(m.rec_bytes(r.unwrap()).to_vec()).unwrap()
    };
    for n in ["All", "Early", "Late", "Alone"] {
        assert_eq!(task(&out, n), task(&m, n));
    }
    let text = String::from_utf8(out.data().to_vec()).unwrap();
    assert!(text.contains("IFCTASKTIME('t',.MEASURED.,$,"));
    assert!(text.contains(",.T.,$,$,$,$,$,0.5)"));
    assert!(text.contains("(#900004),$,#"));
    assert_eq!(count(&out, "IfcRelSequence"), 2);

    // A step takes its parts along when it goes.
    let mut new = all;
    new[0].remove_step(0);
    let out = save(&m, &[Edit::Schedules(Arc::new(new))]);
    assert_eq!(count(&out, "IfcTask"), 1);
    assert_eq!(count(&out, "IfcTaskTime"), 0);
    assert_eq!(count(&out, "IfcWorkSchedule"), 1);
}

#[test]
fn steps_for_parts_are_as_one_by_one() {
    let m = open("small_ifc4.ifc");
    let tree = Tree::new(&m);
    // Classes and storeys overlap: the last one that takes an element has it.
    for field in ["Class", "Name", "Storey"] {
        let parts = split::by_value(&m, &Field::parse(field), &[], &|_| false);
        let all: Vec<u32> = (0..m.products.len() as u32).collect();
        let mut old = Schedule::new("s");
        let k = old.add_step("Before", days(2027, 1, 4), 1, true);
        old.assign(&m, &tree, old.index(k).unwrap(), &all);
        let mut one = old.clone();
        let steps = old.steps.len();
        old.add_parts(&m, &tree, parts.clone(), days(2027, 1, 4), 2, true);
        assert!(old.steps.len() > steps, "{field}");
        for s in old.steps[steps..].to_vec() {
            let from = parts.iter().find(|p| p.name.as_ref() == Some(&s.name));
            let key = one.add_step(&s.name, days(2027, 1, 4), 2, true);
            one.assign(&m, &tree, one.index(key).unwrap(), &from.unwrap().products);
        }
        for (a, b) in old.steps.iter().zip(&one.steps) {
            assert_eq!((&a.name, &a.elements), (&b.name, &b.elements), "{field}");
        }
    }
}
