//! Build sequences: the work schedules of IFC, with their tasks (here called steps), dates, the
//! elements of each step, and which step follows which.
//!
//! In the file these are `IfcWorkSchedule`, `IfcTask`, `IfcRelSequence` and, for the elements,
//! `IfcRelAssignsToProcess`, or `IfcRelAssignsToProduct` for what a step makes in IFC4. Dates are
//! in `IfcTaskTime`; in IFC2X3 in `IfcScheduleTimeControl`. Saving changes only what was
//! edited, so everything else that planning software has put into the tasks stays.

use crate::edit::{Added, Edit, SavePlan};
use crate::model::{flags, Model, NONE};
use crate::props::Guids;
use crate::sheet::{save_list, Item};
use crate::split::{Family, Part};
use crate::step::Value;
use rustc_hash::{FxHashMap, FxHashSet};
use std::path::Path;
use std::sync::Arc;

/// Seconds since 1970, in the local time of the project.
pub type Time = i64;

pub const DAY: i64 = 86_400;
/// When work starts and ends on days without a time.
const MORNING: i64 = 8 * 3600;
const EVENING: i64 = 17 * 3600;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Kind {
    /// The elements are there from now on.
    Build,
    /// The elements are gone afterwards.
    Remove,
    /// Something is done with the elements: maintenance, transport, ...
    Other,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Step {
    /// Tells steps apart.
    pub key: u64,
    /// The task in the file; None: not saved yet.
    pub rec: Option<u32>,
    pub name: String,
    /// Number in the plan.
    pub code: String,
    pub kind: Kind,
    pub start: Option<Time>,
    pub finish: Option<Time>,
    /// 0 for steps that are not part of another one.
    pub level: u16,
    pub milestone: bool,
    /// Steps that must be ready before this one starts.
    pub after: Vec<u64>,
    /// Products, sorted.
    pub elements: Arc<Vec<u32>>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Schedule {
    pub rec: Option<u32>,
    pub name: String,
    /// By date; steps that are part of another one come after it.
    pub steps: Vec<Step>,
}

// ----- dates ---------------------------------------------------------------------------------

/// Days since 1970 of a date.
pub fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// Year, month and day.
pub fn date(day: i64) -> [i64; 3] {
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    [y, m, doy - (153 * mp + 2) / 5 + 1]
}

pub fn date_text(day: i64) -> String {
    let [y, m, d] = date(day);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Reads `2026-01-31`, with or without a time such as `T08:00:00`.
pub fn parse_time(s: &str) -> Option<Time> {
    let s = s.trim();
    let (d, t) = match s.split_once(['T', ' ']) {
        Some((d, t)) => (d, Some(t)),
        None => (s, None),
    };
    let mut it = d.split('-').map(|x| x.parse::<i64>().ok());
    let (y, m, d) = (it.next()??, it.next()??, it.next()??);
    if it.next().is_some() || !valid(y, m, d) {
        return None;
    }
    let mut secs = 0;
    if let Some(t) = t {
        let t = t.split(['Z', '+', '-']).next().unwrap_or("");
        let mut it = t.split(':').map(|x| x.parse::<f64>().unwrap_or(0.0) as i64);
        let mut part = || it.next().unwrap_or(0);
        secs = part() * 3600 + part() * 60 + part();
    }
    Some(days(y, m, d) * DAY + secs)
}

fn valid(y: i64, m: i64, d: i64) -> bool {
    (1..=12).contains(&m) && d >= 1 && (0..=9999).contains(&y) && date(days(y, m, d)) == [y, m, d]
}

fn time_text(t: Time) -> String {
    let s = t.rem_euclid(DAY);
    let day = date_text(t.div_euclid(DAY));
    format!("{day}T{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// Saturday or Sunday?
pub fn weekend(day: i64) -> bool {
    // 1970-01-01 was a Thursday.
    (day + 3).rem_euclid(7) >= 5
}

/// The next day on which work is done, `day` included.
pub fn work_day(mut day: i64, weekdays: bool) -> i64 {
    while weekdays && weekend(day) {
        day += 1;
    }
    day
}

/// The day `n` days of work after `day` (before it if negative).
pub fn add_days(mut day: i64, n: i64, weekdays: bool) -> i64 {
    if !weekdays {
        return day + n;
    }
    day += n / 5 * 7;
    for _ in 0..(n % 5).abs() {
        day += n.signum();
        while weekend(day) {
            day += n.signum();
        }
    }
    day
}

/// Days of work from `a` up to, not including, `b`; negative if `b` is earlier.
pub fn days_between(a: i64, b: i64, weekdays: bool) -> i64 {
    if !weekdays {
        return b - a;
    }
    if b < a {
        return -days_between(b, a, true);
    }
    let weeks = (b - a) / 7;
    let rest = (a + weeks * 7..b).filter(|&d| !weekend(d)).count();
    weeks * 5 + rest as i64
}

impl Step {
    /// First and last day, both included.
    pub fn days(&self) -> Option<[i64; 2]> {
        let (a, b) = self.span()?;
        let first = a.div_euclid(DAY);
        // Some software ends at midnight, the beginning of the next day.
        let last = if b > a { b - 1 } else { b }.div_euclid(DAY);
        Some([first, last])
    }

    /// Start and finish; the same if there is only one of them.
    pub fn span(&self) -> Option<(Time, Time)> {
        let a = self.start.or(self.finish)?;
        Some((a, self.finish.unwrap_or(a).max(a)))
    }

    /// Sets the first and last day; the times of day stay.
    pub fn set_days(&mut self, first: i64, last: i64) {
        let last = last.max(first);
        let old = self.span().filter(|(a, b)| b > a);
        let (from, to) = match old {
            None => (MORNING, EVENING),
            Some((a, b)) => match b.rem_euclid(DAY) {
                0 => (a.rem_euclid(DAY), DAY),
                t => (a.rem_euclid(DAY), t),
            },
        };
        self.start = Some(first * DAY + from);
        self.finish = Some(last * DAY + to);
        if self.finish <= self.start {
            self.finish = Some(last * DAY + DAY);
        }
        if self.milestone {
            self.finish = self.start;
        }
    }

    /// How many days of work it takes.
    pub fn length(&self, weekdays: bool) -> Option<i64> {
        let [a, b] = self.days()?;
        Some(days_between(a, b + 1, weekdays).max(1))
    }
}

// ----- reading -------------------------------------------------------------------------------

/// Keys of steps that are not in the file start here.
const NEW: u64 = 1 << 40;

pub(crate) fn reference(m: &Model, r: u32, attr: &str) -> Option<u32> {
    m.idx_of(m.attr(r, attr)?.as_ref_id()?)
}

/// A date in a file: text, or in IFC2X3 records.
fn read_time(m: &Model, v: Option<Value>, end: bool) -> Option<Time> {
    let v = v?;
    if let Some(s) = v.as_str() {
        let t = parse_time(&s)?;
        return Some(if s.len() <= 10 && end { t + DAY } else { t });
    }
    let r = m.idx_of(v.as_ref_id()?)?;
    let num = |r: u32, a: &str| m.attr(r, a).and_then(|v| v.as_f64()).map(|x| x as i64);
    let day = |r: u32| {
        let part = |a| num(r, a);
        let [y, mo, d] = [
            part("YearComponent")?,
            part("MonthComponent")?,
            part("DayComponent")?,
        ];
        valid(y, mo, d).then(|| days(y, mo, d) * DAY)
    };
    match m.type_name(r) {
        "IFCCALENDARDATE" => day(r).map(|t| if end { t + DAY } else { t }),
        "IFCDATEANDTIME" => {
            let t = reference(m, r, "TimeComponent");
            let part = |a: &str| t.and_then(|t| num(t, a)).unwrap_or(0);
            let secs = part("HourComponent") * 3600
                + part("MinuteComponent") * 60
                + part("SecondComponent");
            Some(day(reference(m, r, "DateComponent")?)? + secs)
        }
        _ => None,
    }
}

/// The record with the dates of a task.
fn time_of(m: &Model, task: u32) -> Option<u32> {
    if m.attr_index(task, "TaskTime").is_some() {
        return reference(m, task, "TaskTime");
    }
    m.referrers(task)
        .iter()
        .filter(|&&r| m.type_name(r) == "IFCRELASSIGNSTASKS")
        .find_map(|&r| reference(m, r, "TimeForTask"))
}

fn kind_of(name: &str) -> Kind {
    match name.to_ascii_uppercase().as_str() {
        "DEMOLITION" | "DISMANTLE" | "DISPOSAL" | "REMOVAL" => Kind::Remove,
        "ATTENDANCE" | "LOGISTIC" | "MAINTENANCE" | "MOVE" | "OPERATION" | "ADJUSTMENT"
        | "CALIBRATION" | "EMERGENCY" | "INSPECTION" | "SAFETY" | "SHUTDOWN" | "STARTUP"
        | "TESTING" | "TROUBLESHOOTING" => Kind::Other,
        _ => Kind::Build,
    }
}

fn text(m: &Model, r: u32, attr: &str) -> String {
    let v = m.attr(r, attr).and_then(|v| v.as_str());
    v.unwrap_or_default()
}

pub(crate) fn related(m: &Model, rel: u32) -> Vec<u32> {
    let Some(Value::List(l)) = m.attr(rel, "RelatedObjects") else {
        return Vec::new();
    };
    let ids = l.iter().filter_map(|v| v.as_ref_id());
    ids.filter_map(|id| m.idx_of(id)).collect()
}

fn read_step(m: &Model, task: u32, level: u16) -> Step {
    let kind = match m.attr(task, "PredefinedType") {
        Some(Value::Enum(e)) if e != "USERDEFINED" => e,
        _ => text(m, task, "ObjectType"),
    };
    let (mut start, mut finish) = (None, None);
    if let Some(t) = time_of(m, task) {
        for by in ["Schedule", "Early", "Actual"] {
            start = start.or_else(|| read_time(m, m.attr(t, &format!("{by}Start")), false));
            finish = finish.or_else(|| read_time(m, m.attr(t, &format!("{by}Finish")), true));
        }
    }
    let (mut elements, mut after) = (Vec::new(), Vec::new());
    let mut seen = FxHashSet::default();
    for &r in m.referrers(task) {
        if !seen.insert(r) {
            continue;
        }
        match m.type_name(r) {
            "IFCRELASSIGNSTOPROCESS" if reference(m, r, "RelatingProcess") == Some(task) => {
                let products = related(m, r);
                elements.extend(products.iter().filter_map(|x| m.product_of.get(x)));
            }
            "IFCRELASSIGNSTOPRODUCT" => {
                let p = reference(m, r, "RelatingProduct");
                elements.extend(p.and_then(|p| m.product_of.get(&p)));
            }
            "IFCRELSEQUENCE" if reference(m, r, "RelatedProcess") == Some(task) => {
                let first = matches!(m.attr(r, "SequenceType"),
                    Some(Value::Enum(e)) if e != "FINISH_START");
                if let Some(p) = reference(m, r, "RelatingProcess").filter(|_| !first) {
                    after.push(p as u64);
                }
            }
            _ => {}
        }
    }
    elements.sort_unstable();
    elements.dedup();
    after.sort_unstable();
    after.dedup();
    let code = ["TaskId", "Identification"].map(|a| text(m, task, a));
    Step {
        key: task as u64,
        rec: Some(task),
        name: text(m, task, "Name"),
        code: code.concat(),
        kind: kind_of(&kind),
        start,
        finish,
        level,
        milestone: matches!(m.attr(task, "IsMilestone"), Some(Value::Enum(e)) if e == "T"),
        after,
        elements: Arc::new(elements),
    }
}

/// The schedules in a file. Tasks that are in none come as one more, without a record.
pub fn read(m: &Model) -> Vec<Schedule> {
    let is = |class: &str| -> Vec<bool> {
        let of = |e: &Option<u16>| e.is_some_and(|e| m.schema.is_a_name(e, class));
        m.type_ent.iter().map(of).collect()
    };
    let (task, plan) = (is("IfcTask"), is("IfcWorkSchedule"));
    let of = |list: &[bool]| -> Vec<u32> {
        let all = 0..m.len() as u32;
        all.filter(|&r| list[m.recs[r as usize].ty as usize])
            .collect()
    };
    if !task.contains(&true) && !plan.contains(&true) {
        return Vec::new();
    }
    let is_task = |r: u32| task[m.recs[r as usize].ty as usize];
    let mut parent: FxHashMap<u32, u32> = FxHashMap::default();
    let mut parts: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
    for class in ["IFCRELNESTS", "IFCRELAGGREGATES"] {
        for (up, down) in m.relation_pairs(class, "RelatingObject", "RelatedObjects") {
            if is_task(up) && is_task(down) && up != down && !parent.contains_key(&down) {
                parent.insert(down, up);
                parts.entry(up).or_default().push(down);
            }
        }
    }
    let mut done: FxHashSet<u32> = FxHashSet::default();
    let mut collect = |rec: Option<u32>, name: String, roots: Vec<u32>| {
        // (Depth first; a task only once, whatever the file says.)
        let mut stack: Vec<(u32, u16)> = roots.into_iter().rev().map(|r| (r, 0)).collect();
        let mut steps = Vec::new();
        while let Some((r, level)) = stack.pop() {
            if done.insert(r) {
                steps.push(read_step(m, r, level));
                let below = parts.get(&r).into_iter().flatten().rev();
                stack.extend(below.map(|&c| (c, (level + 1).min(30))));
            }
        }
        let keys: FxHashSet<u64> = steps.iter().map(|s| s.key).collect();
        for s in &mut steps {
            s.after.retain(|k| keys.contains(k));
        }
        let mut s = Schedule { rec, name, steps };
        s.sort();
        s
    };
    let mut out = Vec::new();
    for r in of(&plan) {
        let mut roots = Vec::new();
        for &rel in m.referrers(r) {
            let class = m.type_name(rel);
            if matches!(class, "IFCRELASSIGNSTOCONTROL" | "IFCRELASSIGNSTASKS")
                && reference(m, rel, "RelatingControl") == Some(r)
            {
                roots.extend(related(m, rel).into_iter().filter(|&t| is_task(t)));
            }
        }
        // Parts come with the task they are in, if that is in the schedule too.
        let all: FxHashSet<u32> = roots.iter().copied().collect();
        roots.retain(|t| {
            let up = |x: &u32| parent.get(x).copied();
            !std::iter::successors(up(t), up)
                .take(64)
                .any(|u| all.contains(&u))
        });
        out.push(collect(Some(r), text(m, r, "Name"), roots));
    }
    let rest: Vec<u32> = of(&task)
        .into_iter()
        .filter(|t| !parent.contains_key(t))
        .collect();
    let rest = collect(None, "Tasks without a schedule".into(), rest);
    if !rest.steps.is_empty() {
        out.push(rest);
    }
    out
}

/// The schedules after some edits, if they change them.
pub fn edited(edits: &[Edit]) -> Option<Arc<Vec<Schedule>>> {
    edits.iter().rev().find_map(|e| match e {
        Edit::Schedules(s) => Some(s.clone()),
        _ => None,
    })
}

// ----- editing -------------------------------------------------------------------------------

/// Elements and what they are in: parts of assemblies, openings, storeys.
pub struct Tree {
    family: Family,
}

impl Tree {
    pub fn new(m: &Model) -> Tree {
        Tree {
            family: Family::new(m),
        }
    }

    /// `products` and all their parts.
    fn with_parts(&self, m: &Model, products: &[u32]) -> FxHashSet<u32> {
        let mut out: FxHashSet<u32> = products.iter().copied().collect();
        let chosen = out.clone();
        for p in 0..m.products.len() as u32 {
            if self.family.above(p).any(|w| chosen.contains(&w)) {
                out.insert(p);
            }
        }
        out
    }
}

/// Can this product be in a step? (Types and the project can't.)
pub fn can_plan(m: &Model, p: u32) -> bool {
    m.flags(m.products[p as usize].rec) & (flags::TYPE_OBJECT | flags::PROJECT) == 0
}

impl Schedule {
    pub fn new(name: &str) -> Schedule {
        Schedule {
            rec: None,
            name: name.into(),
            steps: Vec::new(),
        }
    }

    pub fn index(&self, key: u64) -> Option<usize> {
        self.steps.iter().position(|s| s.key == key)
    }

    /// The steps that are part of step `k` follow it: up to where?
    pub fn end_of(&self, k: usize) -> usize {
        let level = self.steps[k].level;
        let after = self.steps[k + 1..].iter().position(|s| s.level <= level);
        after.map_or(self.steps.len(), |n| k + 1 + n)
    }

    /// Start and finish of a step, or of its parts if it has no dates.
    pub fn span(&self, k: usize) -> Option<(Time, Time)> {
        self.steps[k].span().or_else(|| {
            let parts = self.steps[k + 1..self.end_of(k)].iter();
            join(parts.filter_map(|s| s.span()))
        })
    }

    /// First start and last finish of all.
    pub fn range(&self) -> Option<(Time, Time)> {
        join(self.steps.iter().filter_map(|s| s.span()))
    }

    /// Puts the steps in the order of their dates, each with its parts.
    pub fn sort(&mut self) {
        let old = std::mem::take(&mut self.steps);
        let all = Schedule {
            rec: None,
            name: String::new(),
            steps: old,
        };
        // Blocks of a step and its parts, sorted level by level.
        fn put(all: &Schedule, from: usize, to: usize, out: &mut Vec<usize>) {
            let mut blocks = Vec::new();
            let mut k = from;
            while k < to {
                let end = all.end_of(k).min(to);
                blocks.push((all.span(k).map_or(Time::MAX, |s| s.0), k, end));
                k = end;
            }
            blocks.sort_by_key(|b| b.0);
            for (_, k, end) in blocks {
                out.push(k);
                put(all, k + 1, end, out);
            }
        }
        let mut order = Vec::new();
        put(&all, 0, all.steps.len(), &mut order);
        let mut steps: Vec<Option<Step>> = all.steps.into_iter().map(Some).collect();
        self.steps = order.iter().filter_map(|&k| steps[k].take()).collect();
    }

    /// The step that ends last, of those that are not part of another one.
    fn last(&self) -> Option<usize> {
        let top = (0..self.steps.len()).filter(|&k| self.steps[k].level == 0);
        top.filter_map(|k| Some((self.span(k)?.1, k)))
            .max()
            .map(|x| x.1)
    }

    /// Adds a step after the last one, or on `today` if it is the first. Gives its key.
    pub fn add_step(&mut self, name: &str, today: i64, length: i64, weekdays: bool) -> u64 {
        // Different from all others, also of other schedules, as long as they are not saved.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(NEW);
        let key = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let before = self.last();
        let first = match before.and_then(|k| self.span(k)) {
            Some((a, b)) => (if b > a { b - 1 } else { b }).div_euclid(DAY) + 1,
            None => today,
        };
        let first = work_day(first, weekdays);
        let mut code = self.steps.len() + 1;
        while self.steps.iter().any(|s| s.code == code.to_string()) {
            code += 1;
        }
        let mut s = Step {
            key,
            rec: None,
            name: name.into(),
            code: code.to_string(),
            kind: Kind::Build,
            start: None,
            finish: None,
            level: 0,
            milestone: false,
            after: before.map(|k| self.steps[k].key).into_iter().collect(),
            elements: Arc::default(),
        };
        s.set_days(first, add_days(first, length.max(1) - 1, weekdays));
        self.steps.push(s);
        self.sort();
        key
    }

    /// Takes a step and its parts out. What came after it comes after what was before it.
    pub fn remove_step(&mut self, k: usize) {
        for s in self.steps.drain(k..self.end_of(k)).collect::<Vec<_>>() {
            for o in &mut self.steps {
                if let Some(i) = o.after.iter().position(|&a| a == s.key) {
                    o.after.remove(i);
                    let own = o.key;
                    let more = s.after.iter().filter(|&&a| a != own);
                    o.after.extend(more);
                    o.after.sort_unstable();
                    o.after.dedup();
                }
            }
        }
        let keys: FxHashSet<u64> = self.steps.iter().map(|s| s.key).collect();
        for s in &mut self.steps {
            s.after.retain(|a| keys.contains(a));
        }
    }

    /// Puts elements into a step, and takes them (and their parts) out of the others of its kind.
    pub fn assign(&mut self, m: &Model, tree: &Tree, k: usize, products: &[u32]) {
        let products: Vec<u32> = products
            .iter()
            .copied()
            .filter(|&p| can_plan(m, p))
            .collect();
        let taken = tree.with_parts(m, &products);
        let kind = self.steps[k].kind;
        for (i, s) in self.steps.iter_mut().enumerate() {
            let hit = i != k && s.kind == kind && s.elements.iter().any(|p| taken.contains(p));
            if hit {
                Arc::make_mut(&mut s.elements).retain(|p| !taken.contains(p));
            }
        }
        let list = Arc::make_mut(&mut self.steps[k].elements);
        list.extend(products);
        list.sort_unstable();
        list.dedup();
    }

    /// Takes elements out of a step; gives how many were in it.
    pub fn unassign(&mut self, k: usize, products: &FxHashSet<u32>) -> usize {
        let list = &mut self.steps[k].elements;
        let n = list.len();
        if list.iter().any(|p| products.contains(p)) {
            Arc::make_mut(list).retain(|p| !products.contains(p));
        }
        n - self.steps[k].elements.len()
    }

    /// More steps than this can't be handled well.
    pub const MOST: usize = 2000;

    /// A step for each part, one after the other; `length` days each.
    pub fn add_parts(
        &mut self,
        m: &Model,
        tree: &Tree,
        mut parts: Vec<Part>,
        first: i64,
        length: i64,
        weekdays: bool,
    ) {
        parts.retain(|p| p.name.as_ref().is_some_and(|n| !n.trim().is_empty()));
        parts.sort_by_cached_key(|p| natural(p.name.as_deref().unwrap_or_default()));
        // As `assign` for each, but in one go: the last step that takes an element, or what it
        // is in, has it.
        let mut takes: Vec<u32> = vec![0; m.products.len()];
        let mut keys = vec![0];
        for p in parts {
            let key = self.add_step(&p.name.unwrap(), first, length, weekdays);
            let mut list = p.products;
            list.retain(|&p| can_plan(m, p));
            list.sort_unstable();
            list.dedup();
            for &p in &list {
                takes[p as usize] = keys.len() as u32;
            }
            keys.push(key);
            let k = self.index(key).unwrap();
            self.steps[k].elements = Arc::new(list);
        }
        let last = |p: u32| {
            let above = tree.family.above(p).map(|w| takes[w as usize]);
            above.fold(takes[p as usize], u32::max) as usize
        };
        for s in self.steps.iter_mut().filter(|s| s.kind == Kind::Build) {
            let key = s.key;
            let mine = |&p: &u32| last(p) == 0 || keys[last(p)] == key;
            if !s.elements.iter().all(mine) {
                Arc::make_mut(&mut s.elements).retain(mine);
            }
        }
    }

    /// Would `a` after `b` be a circle?
    pub fn depends(&self, b: u64, a: u64) -> bool {
        let mut seen = FxHashSet::default();
        let mut stack = vec![b];
        while let Some(k) = stack.pop() {
            if k == a {
                return true;
            }
            if seen.insert(k) {
                let s = self.steps.iter().find(|s| s.key == k);
                stack.extend(s.iter().flat_map(|s| &s.after));
            }
        }
        false
    }

    /// Moves a step to other days. With `follow`, the steps after it keep their distance; a
    /// step that waits for several starts when the last one allows it. Its parts move along.
    pub fn move_step(&mut self, k: usize, first: i64, last: i64, follow: bool, weekdays: bool) {
        let before = self.steps.clone();
        let old = before[k].days();
        let end = self.end_of(k);
        self.steps[k].set_days(first, last);
        if let Some([a, _]) = old {
            for s in &mut self.steps[k + 1..end] {
                shift(s, days_between(a, first, weekdays), weekdays);
            }
        }
        if follow {
            let at: FxHashMap<u64, usize> =
                before.iter().enumerate().map(|(i, s)| (s.key, i)).collect();
            // Again until nothing moves; circles in a file end by the limit.
            let mut moved: Vec<usize> = (k..end).collect();
            for _ in 0..before.len() {
                let mut next = Vec::new();
                for i in 0..before.len() {
                    let waits = before[i].after.iter().filter_map(|a| at.get(a));
                    let waits: Vec<usize> = waits.copied().collect();
                    if (k..end).contains(&i) || !waits.iter().any(|w| moved.contains(w)) {
                        continue;
                    }
                    let Some([a, _]) = before[i].days() else {
                        continue;
                    };
                    let starts = waits.iter().filter_map(|&w| {
                        let gap = days_between(before[w].days()?[1], a, weekdays);
                        Some(add_days(self.steps[w].days()?[1], gap, weekdays))
                    });
                    let Some(start) = starts.max() else { continue };
                    let mut s = before[i].clone();
                    shift(&mut s, days_between(a, start, weekdays), weekdays);
                    if s.start != self.steps[i].start {
                        (self.steps[i].start, self.steps[i].finish) = (s.start, s.finish);
                        next.push(i);
                    }
                }
                if next.is_empty() {
                    break;
                }
                moved = next;
            }
        }
        self.sort();
    }
}

fn shift(s: &mut Step, by: i64, weekdays: bool) {
    if let (Some([a, _]), Some(n)) = (s.days(), s.length(weekdays)) {
        if by != 0 {
            let first = work_day(add_days(a, by, weekdays), weekdays);
            s.set_days(first, add_days(first, n - 1, weekdays));
        }
    }
}

fn join(spans: impl Iterator<Item = (Time, Time)>) -> Option<(Time, Time)> {
    spans.reduce(|x, y| (x.0.min(y.0), x.1.max(y.1)))
}

/// Sorts `2` before `10`.
fn natural(s: &str) -> Vec<(u64, String)> {
    let mut out: Vec<(u64, String)> = Vec::new();
    for c in s.to_lowercase().chars() {
        let digit = c.to_digit(10).map(u64::from);
        match (digit, out.last_mut()) {
            (Some(d), Some((n, t))) if t.is_empty() => *n = n.saturating_mul(10).saturating_add(d),
            (Some(d), _) => out.push((d, String::new())),
            (None, Some((_, t))) if !t.is_empty() => t.push(c),
            (None, _) => out.push((u64::MAX, c.to_string())),
        }
    }
    out
}

// ----- the state on a date -------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// In no step that has a date.
    Free,
    /// Not there yet.
    Later,
    /// Being built or worked on, in this step.
    Active(u32),
    /// There, built in this step.
    Built(u32),
    /// There from the beginning.
    There,
    /// Being taken away.
    Leaving(u32),
    Gone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    Never,
    Before,
    During,
    After,
}

/// The steps of each product.
pub struct Timeline {
    /// Where the steps of a product begin in `steps`.
    from: Vec<u32>,
    steps: Vec<u32>,
    kinds: Vec<Kind>,
    spans: Vec<Option<(Time, Time)>>,
}

impl Timeline {
    /// Parts that are in no step themselves go with their assembly, else with their storey or
    /// building.
    pub fn new(m: &Model, tree: &Tree, s: &Schedule) -> Timeline {
        let n = m.products.len();
        let mut own: Vec<Vec<u32>> = vec![Vec::new(); n];
        for (k, s) in s.steps.iter().enumerate() {
            for &p in s.elements.iter() {
                own[p as usize].push(k as u32);
            }
        }
        let mut out = Timeline {
            from: vec![0],
            steps: Vec::new(),
            kinds: s.steps.iter().map(|s| s.kind).collect(),
            spans: s.steps.iter().map(|s| s.span()).collect(),
        };
        for p in 0..n as u32 {
            let above = std::iter::once(p).chain(tree.family.above(p));
            let mut found = above.map(|x| x as usize).find(|&x| !own[x].is_empty());
            if found.is_none() {
                let mut last = p;
                tree.family.above(p).for_each(|x| last = x);
                let x = &m.products[last as usize];
                let mut node = m.spatial_of.get(&x.rec).copied().unwrap_or(x.container);
                for _ in 0..64 {
                    if node == NONE || found.is_some() {
                        break;
                    }
                    let s = &m.spatial[node as usize];
                    let of = m.product_of.get(&s.rec).map(|&x| x as usize);
                    found = of.filter(|&x| !own[x].is_empty());
                    node = s.parent;
                }
            }
            if let Some(x) = found {
                out.steps.extend(&own[x]);
            }
            out.from.push(out.steps.len() as u32);
        }
        out
    }

    /// The steps of a product.
    pub fn of(&self, p: u32) -> &[u32] {
        let p = p as usize;
        &self.steps[self.from[p] as usize..self.from[p + 1] as usize]
    }

    /// Where a date is compared to every step.
    pub fn when(&self, t: Time) -> Vec<When> {
        let of = |s: &Option<(Time, Time)>| match *s {
            None => When::Never,
            Some((a, _)) if t < a => When::Before,
            Some((_, b)) if t < b => When::During,
            _ => When::After,
        };
        self.spans.iter().map(of).collect()
    }

    /// The state of each product, for what [`Timeline::when`] gives.
    pub fn states(&self, when: &[When]) -> Vec<State> {
        (0..self.from.len() as u32 - 1)
            .map(|p| self.state(p, when))
            .collect()
    }

    fn state(&self, p: u32, when: &[When]) -> State {
        let (mut planned, mut built, mut out) = (false, None, State::There);
        let (mut later, mut active, mut leaving, mut gone) = (false, None, None, false);
        for &k in self.of(p) {
            let w = when[k as usize];
            planned |= w != When::Never;
            match (self.kinds[k as usize], w) {
                (_, When::Never) => {}
                (Kind::Build, When::Before) => later = true,
                (Kind::Build | Kind::Other, When::During) => active = Some(k),
                (Kind::Build, When::After) => built = Some(k),
                (Kind::Remove, When::During) => leaving = Some(k),
                (Kind::Remove, When::After) => gone = true,
                _ => {}
            }
        }
        if !planned {
            return State::Free;
        }
        if let Some(k) = built {
            out = State::Built(k);
        } else if later {
            out = State::Later;
        }
        if let Some(k) = active {
            out = State::Active(k);
        }
        if let Some(k) = leaving {
            out = State::Leaving(k);
        }
        if gone && active.is_none() {
            out = State::Gone;
        }
        out
    }
}

/// Writes the steps of a schedule as a list for Excel, or as CSV.
pub fn save_table(s: &Schedule, weekdays: bool, path: &Path) -> Result<(), String> {
    let titles = [
        "No.", "Step", "Type", "Start", "Finish", "Days", "Elements", "After",
    ];
    let rows: Vec<Vec<Item>> = s
        .steps
        .iter()
        .map(|x| {
            let day = |k: usize| x.days().map_or(String::new(), |d| date_text(d[k]));
            let codes = |a: &u64| s.index(*a).map(|k| s.steps[k].code.clone());
            let after: Vec<String> = x.after.iter().filter_map(codes).collect();
            let kind = match x.kind {
                Kind::Build => "Build",
                Kind::Remove => "Remove",
                Kind::Other => "Other",
            };
            let indent = "   ".repeat(x.level as usize);
            vec![
                x.code.clone().into(),
                format!("{indent}{}", x.name).into(),
                kind.into(),
                day(0).into(),
                day(1).into(),
                match x.length(weekdays) {
                    Some(n) => Item::Number(n as f64),
                    None => "".into(),
                },
                Item::Number(x.elements.len() as f64),
                after.join(", ").into(),
            ]
        })
        .collect();
    save_list(path, &titles, &rows)
}

// ----- saving --------------------------------------------------------------------------------

/// Records that go because their step or schedule was deleted. (What only describes them is
/// found by the planner.)
pub(crate) fn removed(m: &Model, edits: &[Edit]) -> Vec<u32> {
    let Some(new) = edited(edits) else {
        return Vec::new();
    };
    let mut keep: FxHashSet<u32> = new.iter().filter_map(|s| s.rec).collect();
    keep.extend(new.iter().flat_map(|s| &s.steps).filter_map(|s| s.rec));
    let mut out = Vec::new();
    for s in read(m) {
        out.extend(s.rec.filter(|r| !keep.contains(r)));
        for r in s.steps.iter().filter_map(|s| s.rec) {
            if !keep.contains(&r) {
                out.push(r);
                out.extend(time_of(m, r).filter(|&t| m.flags(t) & flags::ROOT != 0));
            }
        }
    }
    out
}

pub(crate) struct Writer<'a, 'p> {
    m: &'a Model,
    plan: &'p mut SavePlan,
    next: u64,
    guids: Guids,
    owner: Value,
    /// Date records, by time.
    times: FxHashMap<Time, u64>,
    old: bool,
    /// Ids of the tasks, by the key of the step.
    ids: FxHashMap<u64, u64>,
    /// Date records that were replaced.
    old_dates: Vec<u32>,
}

fn project(m: &Model) -> Option<u32> {
    (0..m.len() as u32).find(|&r| m.type_name(r) == "IFCPROJECT")
}

impl<'a, 'p> Writer<'a, 'p> {
    pub(crate) fn new(m: &'a Model, plan: &'p mut SavePlan) -> Writer<'a, 'p> {
        let next = m.ids.iter().copied().max().unwrap_or(0) + 1;
        let next = plan.added.iter().fold(next, |n, a| n.max(a.id + 1));
        let owner = project(m).and_then(|p| m.attr(p, "OwnerHistory"));
        let owner = owner.filter(|v| *v != Value::Null).or_else(|| {
            let r = (0..m.len() as u32).find(|&r| m.type_name(r) == "IFCOWNERHISTORY")?;
            Some(Value::Ref(m.id(r)))
        });
        Writer {
            m,
            plan,
            next,
            guids: Guids::new(),
            owner: owner.unwrap_or(Value::Null),
            times: FxHashMap::default(),
            old: m.schema.name == "IFC2X3",
            ids: FxHashMap::default(),
            old_dates: Vec::new(),
        }
    }

    /// A new record number.
    pub(crate) fn id(&mut self) -> u64 {
        self.next += 1;
        self.next - 1
    }

    pub(crate) fn guid(&mut self) -> Value {
        self.guids.next()
    }

    /// Adds a record with these parameters.
    pub(crate) fn add(&mut self, id: u64, class: &str, params: Vec<Value>) {
        self.plan.added.push(Added {
            id,
            class: class.to_ascii_uppercase(),
            params,
        });
    }

    pub(crate) fn added(&mut self) -> &mut Vec<Added> {
        &mut self.plan.added
    }

    pub(crate) fn is_deleted(&self, r: u32) -> bool {
        self.plan.deleted[r as usize]
    }

    /// Leaves a record out that nothing uses any more.
    pub(crate) fn drop_record(&mut self, r: u32) {
        self.plan.deleted[r as usize] = true;
    }

    pub(crate) fn patch(&mut self, r: u32, params: Vec<Value>) {
        self.plan.patched.insert(r, params);
    }
}

pub(crate) fn apply(m: &Model, edits: &[Edit], plan: &mut SavePlan) -> Result<(), String> {
    let Some(new) = edited(edits) else {
        return Ok(());
    };
    let mut w = Writer::new(m, plan);
    let project = project(m);
    let before = read(m);
    let was: FxHashMap<u32, &Step> = before
        .iter()
        .flat_map(|s| &s.steps)
        .filter_map(|s| Some((s.rec?, s)))
        .collect();
    // Steps get their ids first, so that they can refer to each other.
    for s in new.iter().flat_map(|s| &s.steps) {
        let id = match s.rec {
            Some(r) => m.id(r),
            None => {
                w.next += 1;
                w.next - 1
            }
        };
        w.ids.insert(s.key, id);
    }
    for s in new.iter() {
        let old = before.iter().find(|b| b.rec == s.rec);
        if old == Some(s) || (s.rec.is_none() && s.steps.is_empty()) {
            continue;
        }
        w.schedule(s, old.filter(|_| s.rec.is_some()), &was, project)?;
        w.plan.schedule_changed = true;
    }
    let dates = std::mem::take(&mut w.old_dates);
    w.drop_dates(dates);
    w.plan.schedule_changed |= before
        .iter()
        .any(|b| b.rec.is_some() && !new.iter().any(|s| s.rec == b.rec));
    Ok(())
}

impl Writer<'_, '_> {
    /// Adds a record with these attributes; the others are empty.
    pub(crate) fn put(&mut self, id: Option<u64>, class: &str, attrs: Vec<(&str, Value)>) -> u64 {
        let id = id.unwrap_or_else(|| {
            self.next += 1;
            self.next - 1
        });
        let e = self.m.schema.entity(class).expect("a class of the schema");
        let def = self.m.schema.def(e);
        let mut params = vec![Value::Null; def.attrs.len()];
        if def.attrs.first().is_some_and(|a| a.name == "GlobalId") {
            params[0] = self.guids.next();
            params[1] = self.owner.clone();
        }
        for (name, v) in attrs {
            if let Some(k) = self.m.schema.attr_index(e, name) {
                params[k] = v;
            }
        }
        self.plan.added.push(Added {
            id,
            class: class.to_ascii_uppercase(),
            params,
        });
        id
    }

    pub(crate) fn params(&self, r: u32) -> Result<Vec<Value>, String> {
        match self.plan.patched.get(&r) {
            Some(p) => Ok(p.clone()),
            None => self.m.params(r),
        }
    }

    pub(crate) fn set(&mut self, r: u32, attr: &str, v: Value) -> Result<(), String> {
        let mut p = self.params(r)?;
        if let Some(x) = self.m.attr_index(r, attr).and_then(|k| p.get_mut(k)) {
            *x = v;
            self.plan.patched.insert(r, p);
        }
        Ok(())
    }

    pub(crate) fn delete(&mut self, r: u32) {
        self.plan.deleted[r as usize] = true;
        self.plan.patched.remove(&r);
    }

    fn time(&mut self, t: Option<Time>) -> Value {
        let Some(t) = t else { return Value::Null };
        if !self.old {
            return Value::string(&time_text(t));
        }
        if let Some(&id) = self.times.get(&t) {
            return Value::Ref(id);
        }
        let ([y, mo, d], s) = (date(t.div_euclid(DAY)), t.rem_euclid(DAY));
        let day = vec![
            ("DayComponent", Value::Int(d)),
            ("MonthComponent", Value::Int(mo)),
            ("YearComponent", Value::Int(y)),
        ];
        let clock = vec![
            ("HourComponent", Value::Int(s / 3600)),
            ("MinuteComponent", Value::Int(s / 60 % 60)),
            ("SecondComponent", Value::Real(format!("{}.", s % 60))),
        ];
        let day = self.put(None, "IfcCalendarDate", day);
        let clock = self.put(None, "IfcLocalTime", clock);
        let both = vec![
            ("DateComponent", Value::Ref(day)),
            ("TimeComponent", Value::Ref(clock)),
        ];
        let id = self.put(None, "IfcDateAndTime", both);
        self.times.insert(t, id);
        Value::Ref(id)
    }

    /// The time from start to finish.
    fn duration(&self, s: &Step) -> Value {
        let (Some(a), Some(b)) = (s.start, s.finish) else {
            return Value::Null;
        };
        let n = (b - a).max(0);
        if self.old {
            return Value::Real(format!("{n}."));
        }
        let mut text = String::from("P");
        if n / DAY > 0 || n == 0 {
            text += &format!("{}D", n / DAY);
        }
        if n % DAY > 0 {
            text.push('T');
            for (k, unit) in [(n / 3600 % 24, 'H'), (n / 60 % 60, 'M'), (n % 60, 'S')] {
                if k > 0 {
                    text += &format!("{k}{unit}");
                }
            }
        }
        Value::string(&text)
    }

    fn dates(&mut self, s: &Step) -> Vec<(&'static str, Value)> {
        let mut v = vec![
            ("ScheduleStart", self.time(s.start)),
            ("ScheduleFinish", self.time(s.finish)),
            ("ScheduleDuration", self.duration(s)),
        ];
        if !self.old {
            v.push(("DurationType", Value::Enum("ELAPSEDTIME".into())));
        }
        v
    }

    fn schedule(
        &mut self,
        s: &Schedule,
        old: Option<&Schedule>,
        was: &FxHashMap<u32, &Step>,
        project: Option<u32>,
    ) -> Result<(), String> {
        let m = self.m;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        let range = s.range();
        let ends = |r: Option<(Time, Time)>| [r.map(|r| r.0), r.map(|r| r.1)];
        let id = match s.rec {
            Some(r) => {
                if old.is_none_or(|o| o.name != s.name) {
                    self.set(r, "Name", Value::string(&s.name))?;
                }
                if range.is_some() && old.is_none_or(|o| o.range() != range) {
                    let old = ["StartTime", "FinishTime"].map(|a| reference(m, r, a));
                    self.old_dates.extend(old.into_iter().flatten());
                    let [a, b] = ends(range).map(|t| self.time(t));
                    self.set(r, "StartTime", a)?;
                    self.set(r, "FinishTime", b)?;
                }
                m.id(r)
            }
            None => {
                let [a, b] = ends(range.or(Some((now, now)))).map(|t| self.time(t));
                let mut attrs = vec![
                    ("Name", Value::string(&s.name)),
                    ("Identifier", Value::string("1")),
                    ("Identification", Value::string("1")),
                    ("CreationDate", self.time(Some(now))),
                    ("StartTime", a),
                    ("FinishTime", b),
                ];
                let planned = Value::Enum("PLANNED".into());
                attrs.push(("WorkControlType", planned.clone()));
                attrs.push(("PredefinedType", planned));
                let id = self.put(None, "IfcWorkSchedule", attrs);
                if let (false, Some(p)) = (self.old, project) {
                    let attrs = vec![
                        ("RelatingContext", Value::Ref(m.id(p))),
                        ("RelatedDefinitions", Value::List(vec![Value::Ref(id)])),
                    ];
                    self.put(None, "IfcRelDeclares", attrs);
                }
                id
            }
        };
        let mut roots = Vec::new();
        for x in &s.steps {
            let before = x.rec.and_then(|r| was.get(&r).copied());
            if before != Some(x) {
                self.step(x, before)?;
            }
            // Dates and schedule of a task are one relation in IFC2X3.
            let there = x.rec.is_some() && s.rec.is_some();
            let dated = before.is_some_and(|b| (b.start, b.finish) == (x.start, x.finish));
            if self.old && !(there && dated) {
                self.control(x, id)?;
            } else if !self.old && !there && x.level == 0 {
                roots.push(Value::Ref(self.ids[&x.key]));
            }
        }
        if !roots.is_empty() {
            let attrs = vec![
                ("RelatedObjects", Value::List(roots)),
                ("RelatingControl", Value::Ref(id)),
            ];
            self.put(None, "IfcRelAssignsToControl", attrs);
        }
        for x in &s.steps {
            let before = x.rec.and_then(|r| was.get(&r).copied());
            let had = before.map_or(&[][..], |b| &b.after);
            if had != x.after {
                self.links(x, had)?;
            }
        }
        Ok(())
    }

    /// Dates of a task in IFC2X3, and its schedule.
    fn control(&mut self, x: &Step, schedule: u64) -> Result<(), String> {
        let m = self.m;
        let rels: Vec<u32> = x.rec.map_or(Vec::new(), |r| {
            let is = |&&u: &&u32| {
                m.type_name(u) == "IFCRELASSIGNSTASKS" && !self.plan.deleted[u as usize]
            };
            m.referrers(r).iter().filter(is).copied().collect()
        });
        if let Some(t) = x.rec.and_then(|r| time_of(m, r)) {
            let old = ["ScheduleStart", "ScheduleFinish"].map(|a| reference(m, t, a));
            for (a, v) in self.dates(x) {
                self.set(t, a, v)?;
            }
            self.old_dates.extend(old.into_iter().flatten());
            return Ok(());
        }
        let time = self.dates(x);
        let time = Value::Ref(self.put(None, "IfcScheduleTimeControl", time));
        if let Some(&r) = rels.first() {
            return self.set(r, "TimeForTask", time);
        }
        let task = Value::Ref(self.ids[&x.key]);
        let attrs = vec![
            ("RelatedObjects", Value::List(vec![task])),
            ("RelatedObjectsType", Value::Enum("PROCESS".into())),
            ("RelatingControl", Value::Ref(schedule)),
            ("TimeForTask", time),
        ];
        self.put(None, "IfcRelAssignsTasks", attrs);
        Ok(())
    }

    /// Deletes dates that nothing refers to any more, with their day and time.
    fn drop_dates(&mut self, mut list: Vec<u32>) {
        let m = self.m;
        while let Some(d) = list.pop() {
            let used = m.referrers(d).iter().any(|u| {
                let p = self.plan.patched.get(u);
                !self.plan.deleted[*u as usize]
                    && p.is_none_or(|p| p.contains(&Value::Ref(m.id(d))))
            });
            if !used && !self.plan.deleted[d as usize] {
                self.delete(d);
                let parts = ["DateComponent", "TimeComponent"];
                list.extend(parts.iter().filter_map(|a| reference(m, d, a)));
            }
        }
    }

    fn step(&mut self, x: &Step, before: Option<&Step>) -> Result<(), String> {
        let m = self.m;
        let kind = Value::Enum(
            match x.kind {
                Kind::Build => "CONSTRUCTION",
                Kind::Remove => "DEMOLITION",
                Kind::Other => "OPERATION",
            }
            .into(),
        );
        // IFC2X3 has no attribute for it.
        let kind = match (&kind, self.old) {
            (Value::Enum(e), true) => ("ObjectType", Value::string(e)),
            _ => ("PredefinedType", kind),
        };
        let code = if self.old { "TaskId" } else { "Identification" };
        let flag = Value::Enum(if x.milestone { "T" } else { "F" }.into());
        match (x.rec, before) {
            (Some(r), Some(b)) => {
                if b.name != x.name {
                    self.set(r, "Name", Value::string(&x.name))?;
                }
                if b.code != x.code {
                    self.set(r, code, Value::string(&x.code))?;
                }
                if b.kind != x.kind {
                    self.set(r, kind.0, kind.1)?;
                }
                if b.milestone != x.milestone {
                    self.set(r, "IsMilestone", flag)?;
                }
                if !self.old && (b.start, b.finish) != (x.start, x.finish) {
                    let dates = self.dates(x);
                    match time_of(m, r) {
                        Some(t) => {
                            for (a, v) in dates {
                                self.set(t, a, v)?;
                            }
                        }
                        None => {
                            let t = self.put(None, "IfcTaskTime", dates);
                            self.set(r, "TaskTime", Value::Ref(t))?;
                        }
                    }
                }
            }
            _ => {
                let mut attrs = vec![
                    ("Name", Value::string(&x.name)),
                    (code, Value::string(&x.code)),
                    ("IsMilestone", flag),
                    kind,
                ];
                if !self.old && x.start.is_some() {
                    let dates = self.dates(x);
                    let t = self.put(None, "IfcTaskTime", dates);
                    attrs.push(("TaskTime", Value::Ref(t)));
                }
                self.put(Some(self.ids[&x.key]), "IfcTask", attrs);
            }
        }
        let had = before.map_or(&[][..], |b| &b.elements);
        if had != x.elements.as_slice() {
            self.elements(x, had)?;
        }
        Ok(())
    }

    fn elements(&mut self, x: &Step, had: &[u32]) -> Result<(), String> {
        let m = self.m;
        let rec = |p: &u32| m.products[*p as usize].rec;
        let without = |a: &[u32], b: &[u32]| -> Vec<u32> {
            let b: FxHashSet<u32> = b.iter().copied().collect();
            a.iter().filter(|p| !b.contains(p)).map(rec).collect()
        };
        let out: FxHashSet<u32> = without(had, &x.elements).into_iter().collect();
        let mut new = without(&x.elements, had);
        new.retain(|&r| !self.plan.deleted[r as usize]);
        let mut list: Vec<Value> = new.iter().map(|&r| Value::Ref(m.id(r))).collect();
        let task = Value::Ref(self.ids[&x.key]);
        let mut rels: Vec<u32> = x.rec.map_or(Vec::new(), |r| m.referrers(r).to_vec());
        rels.sort_unstable();
        rels.dedup();
        let leaves = |v: &Value| {
            let r = v.as_ref_id().and_then(|id| m.idx_of(id));
            r.is_some_and(|r| out.contains(&r))
        };
        for r in rels {
            if self.plan.deleted[r as usize] {
                continue;
            }
            let class = m.type_name(r);
            let process =
                class == "IFCRELASSIGNSTOPROCESS" && reference(m, r, "RelatingProcess") == x.rec;
            let product = class == "IFCRELASSIGNSTOPRODUCT"
                && reference(m, r, "RelatingProduct").is_some_and(|p| out.contains(&p));
            if !process && !product {
                continue;
            }
            let mut p = self.params(r)?;
            let k = m.attr_index(r, "RelatedObjects");
            let Some(Value::List(l)) = k.and_then(|k| p.get_mut(k)) else {
                continue;
            };
            let n = l.len();
            if process {
                l.retain(|v| !leaves(v));
                // New ones join those that are there.
                let grows = !list.is_empty() && !l.is_empty();
                if n == l.len() && !grows {
                    continue;
                }
                if grows {
                    l.append(&mut list);
                }
            } else {
                l.retain(|v| *v != task);
            }
            if l.is_empty() {
                self.delete(r);
            } else {
                self.plan.patched.insert(r, p);
            }
        }
        if list.is_empty() {
            return Ok(());
        }
        // What a task makes is its product in IFC4; what it takes away or works on goes into it.
        if self.old || x.kind != Kind::Build {
            let mut attrs = vec![
                ("RelatedObjects", Value::List(list)),
                ("RelatingProcess", task),
            ];
            if self.old {
                attrs.push(("RelatedObjectsType", Value::Enum("PRODUCT".into())));
            }
            self.put(None, "IfcRelAssignsToProcess", attrs);
        } else {
            for v in list {
                let attrs = vec![
                    ("RelatedObjects", Value::List(vec![task.clone()])),
                    ("RelatingProduct", v),
                ];
                self.put(None, "IfcRelAssignsToProduct", attrs);
            }
        }
        Ok(())
    }

    fn links(&mut self, x: &Step, had: &[u64]) -> Result<(), String> {
        let m = self.m;
        for a in had.iter().filter(|a| !x.after.contains(a)) {
            let rels = x.rec.map_or(&[][..], |r| m.referrers(r)).to_vec();
            for r in rels {
                if m.type_name(r) == "IFCRELSEQUENCE"
                    && !self.plan.deleted[r as usize]
                    && reference(m, r, "RelatedProcess") == x.rec
                    && reference(m, r, "RelatingProcess").map(u64::from) == Some(*a)
                {
                    self.delete(r);
                }
            }
        }
        for a in x.after.iter().filter(|a| !had.contains(a)) {
            let Some(&first) = self.ids.get(a) else {
                continue;
            };
            let mut attrs = vec![
                ("RelatingProcess", Value::Ref(first)),
                ("RelatedProcess", Value::Ref(self.ids[&x.key])),
                ("SequenceType", Value::Enum("FINISH_START".into())),
            ];
            if self.old {
                attrs.push(("TimeLag", Value::Real("0.".into())));
            }
            self.put(None, "IfcRelSequence", attrs);
        }
        Ok(())
    }
}
