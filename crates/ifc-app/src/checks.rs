//! The window that checks the model against rules, and makes rules.

use super::*;
use egui_extras::{Column, TableBuilder};
use ifc_core::rules::{self, Facet, Kind, Need, Presence, Rule, Rules, Test};
use ifc_core::sheet::{save_list, Item};

/// The rules stay here, for every model.
const KEPT: &str = "rules.ids";

/// What one file has to say about one rule.
#[derive(Default)]
struct Result1 {
    about: usize,
    skipped: Option<String>,
    presence: bool,
    /// Product, need, text in `reasons`.
    fails: Vec<(u32, u16, u32)>,
    reasons: Vec<String>,
}

struct Results {
    /// Files, and the state of their edits.
    files: Vec<(u64, u64)>,
    /// For each rule and file.
    found: Vec<Vec<Result1>>,
}

/// How a value is tested, for the form.
#[derive(Clone, Copy, PartialEq, Debug)]
enum How {
    Filled,
    Is,
    OneOf,
    Contains,
    Starts,
    AtLeast,
    AtMost,
    Like,
}

const HOWS: [(How, &str, &str); 8] = [
    (How::Filled, "is filled in", ""),
    (How::Is, "is", "Value"),
    (How::OneOf, "is one of", "A; B; C"),
    (How::Contains, "contains", "Text"),
    (How::Starts, "starts with", "Text"),
    (How::AtLeast, "is at least", "Number, in m, m², kg"),
    (How::AtMost, "is at most", "Number, in m, m², kg"),
    (How::Like, "has the pattern", "[A-Z]{2}[0-9]+"),
];

/// A line of the form.
#[derive(Clone, PartialEq, Debug)]
struct Row {
    kind: Kind,
    field: String,
    how: How,
    value: String,
    /// Something the form cannot change. It is only shown.
    fixed: Option<Facet>,
    data_type: String,
    instructions: String,
}

struct Form {
    /// The rule it changes. None: a new one.
    at: Option<usize>,
    base: Rule,
    class: Option<Test>,
    only: Vec<Row>,
    must: Vec<Row>,
}

#[derive(Default)]
pub struct Checks {
    pub open: bool,
    loaded: bool,
    rules: Rules,
    results: Option<Results>,
    current: Option<usize>,
    form: Option<Form>,
    want: Option<Want>,
    /// The element that was clicked: number in the list.
    picked: Option<usize>,
}

enum Want {
    Open,
    Save,
    List,
}

/// Marks what has a meaning in patterns.
fn escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if r"\.[]{}()*+?|-^$".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The text of a pattern without any special part.
fn plain(p: &str) -> Option<String> {
    let (mut out, mut c) = (String::new(), p.chars());
    while let Some(x) = c.next() {
        match x {
            '\\' => out.push(c.next().filter(|x| !x.is_alphanumeric())?),
            x if ".[]{}()*+?|".contains(x) => return None,
            x => out.push(x),
        }
    }
    Some(out)
}

fn to_test(how: How, value: &str) -> Result<Option<Test>, String> {
    let v = value.trim();
    if how != How::Filled && v.is_empty() {
        return Err("Fill in what the value must be.".into());
    }
    let number = || {
        let n = v.replace(',', ".").parse::<f64>();
        n.map_err(|_| format!("“{v}” is not a number."))
    };
    Ok(Some(match how {
        How::Filled => return Ok(None),
        How::Is => Test::Is(v.into()),
        How::OneOf => {
            let all = v.split(';').map(str::trim).filter(|x| !x.is_empty());
            Test::OneOf(all.map(Into::into).collect())
        }
        How::Contains => Test::Pattern(vec![format!(".*{}.*", escape(v))]),
        How::Starts => Test::Pattern(vec![format!("{}.*", escape(v))]),
        How::AtLeast => Test::Range(Some((number()?, true)), None),
        How::AtMost => Test::Range(None, Some((number()?, true))),
        How::Like => Test::Pattern(vec![v.into()]),
    }))
}

fn from_test(t: &Option<Test>) -> Option<(How, String)> {
    Some(match t {
        None => (How::Filled, String::new()),
        Some(Test::Is(s)) => (How::Is, s.clone()),
        Some(Test::OneOf(l)) if !l.iter().any(|x| x.contains(';')) => (How::OneOf, l.join("; ")),
        Some(Test::Range(Some((x, true)), None)) => (How::AtLeast, x.to_string()),
        Some(Test::Range(None, Some((x, true)))) => (How::AtMost, x.to_string()),
        Some(Test::Pattern(l)) if l.len() == 1 => {
            let p = l[0].as_str();
            let start = p.strip_suffix(".*");
            let inside = start.and_then(|p| p.strip_prefix(".*"));
            if let Some(t) = inside.and_then(plain) {
                (How::Contains, t)
            } else if let Some(t) = start.and_then(plain) {
                (How::Starts, t)
            } else {
                (How::Like, p.into())
            }
        }
        _ => return None,
    })
}

const ANY_SET: &str = ".*";

impl Row {
    fn new(field: &str) -> Row {
        Row {
            kind: Kind::Must,
            field: field.into(),
            how: How::Filled,
            value: String::new(),
            fixed: None,
            data_type: String::new(),
            instructions: String::new(),
        }
    }

    fn from(f: &Facet, kind: Kind, instructions: &str) -> Row {
        let any = Test::Pattern(vec![ANY_SET.into()]);
        let (field, value) = match f {
            Facet::Attribute(Test::Is(n), v) => (Some(n.clone()), v),
            Facet::Material(v) => (Some("Material".into()), v),
            Facet::Property {
                set,
                name: Test::Is(n),
                value,
                ..
            } => {
                let set = match set {
                    Test::Is(s) => Some(format!("{s}.{n}")),
                    s if *s == any => Some(n.clone()),
                    _ => None,
                };
                // (A name with a dot would be read as something else.)
                let same = |s: &String| match Field::parse(s) {
                    Field::Prop { name, .. } => name == *n,
                    _ => false,
                };
                (set.filter(same), value)
            }
            _ => (None, &None),
        };
        let mut row = Row::new("");
        (row.kind, row.instructions) = (kind, instructions.into());
        if let Facet::Property { data_type, .. } = f {
            row.data_type = data_type.clone();
        }
        match (field, from_test(value)) {
            (Some(f), Some((how, v))) => (row.field, row.how, row.value) = (f, how, v),
            _ => row.fixed = Some(f.clone()),
        }
        row
    }

    fn facet(&self) -> Result<Facet, String> {
        if let Some(f) = &self.fixed {
            return Ok(f.clone());
        }
        if self.field.trim().is_empty() {
            return Err("Choose a property.".into());
        }
        let test = to_test(self.how, &self.value)?;
        Ok(match Field::parse(&self.field) {
            Field::Attr(a) if a == "Material" => Facet::Material(test),
            Field::Attr(a) => Facet::Attribute(Test::Is(a), test),
            Field::Prop { pset, name } => Facet::Property {
                set: pset.map_or(Test::Pattern(vec![ANY_SET.into()]), Test::Is),
                name: Test::Is(name),
                value: test,
                data_type: self.data_type.clone(),
            },
            _ => return Err("Choose a property.".into()),
        })
    }
}

/// Elements that are not only a name for other elements.
const PARTS: &str = "parts";

/// A class with its subclasses, as they are in IDS files.
fn class_test(m: &Model, class: &str) -> Test {
    let (class, parts) = match class {
        PARTS => ("IfcElement", true),
        c => (c, false),
    };
    let s = m.schema;
    let all = s.entities.iter().enumerate();
    let of = all.filter(|(k, d)| {
        let whole = parts && d.name == "IfcElementAssembly";
        !d.is_abstract && !whole && s.is_a_name(*k as u16, class)
    });
    let mut names: Vec<String> = of.map(|(_, d)| d.name.to_ascii_uppercase()).collect();
    names.retain(|n| class == "IfcOpeningElement" || !n.starts_with("IFCOPENING"));
    names.sort_by_key(|n| (!n.eq_ignore_ascii_case(class), n.clone()));
    match names.len() {
        1 => Test::Is(names.remove(0)),
        _ => Test::OneOf(names),
    }
}

/// What a rule is about, in words.
fn class_text(m: Option<&Model>, t: &Test) -> String {
    let nice = |n: &str| {
        let e = m.and_then(|m| Some(m.schema.def(m.schema.entity(n)?).name.to_string()));
        explore::plain_class(&e.unwrap_or(n.into()))
    };
    match t {
        Test::Is(n) => nice(n),
        Test::OneOf(l)
            if ["IFCBEAM", "IFCWALL"]
                .iter()
                .all(|n| l.iter().any(|x| x == n)) =>
        {
            match l.iter().any(|x| x == "IFCELEMENTASSEMBLY") {
                true => "All elements".into(),
                false => "All parts (no assemblies)".into(),
            }
        }
        Test::OneOf(l) => {
            let first = l.first().map(|n| nice(n)).unwrap_or_default();
            // The others are only kinds of the first one, if the schema says so.
            let below = |n: &String| {
                m.and_then(|m| Some(m.schema.is_a_name(m.schema.entity(n)?, &l[0])))
                    .unwrap_or(false)
            };
            match l.iter().all(below) {
                true => first,
                false => l.iter().map(|n| nice(n)).collect::<Vec<_>>().join(", "),
            }
        }
        t => t.text(),
    }
}

impl Form {
    fn new(at: Option<usize>, rule: &Rule) -> Form {
        let class = rule.about.iter().find_map(|f| match f {
            Facet::Entity(c, None) => Some(c.clone()),
            _ => None,
        });
        let rest = rule.about.iter().filter(|f| match f {
            Facet::Entity(c, None) => Some(c) != class.as_ref(),
            _ => true,
        });
        let must = rule.must.iter();
        Form {
            at,
            base: rule.clone(),
            only: rest.map(|f| Row::from(f, Kind::Must, "")).collect(),
            must: must
                .map(|n| Row::from(&n.facet, n.kind, &n.instructions))
                .collect(),
            class,
        }
    }

    fn rule(&self) -> Result<Rule, String> {
        let mut r = self.base.clone();
        r.name = r.name.trim().to_string();
        r.about.clear();
        r.about
            .extend(self.class.clone().map(|c| Facet::Entity(c, None)));
        for x in &self.only {
            r.about.push(x.facet()?);
        }
        r.must.clear();
        for x in &self.must {
            r.must.push(Need {
                facet: x.facet()?,
                kind: x.kind,
                instructions: x.instructions.clone(),
            });
        }
        if r.about.is_empty() {
            return Err("Choose which elements it is about.".into());
        }
        if r.must.is_empty() && r.elements == Presence::Optional {
            return Err("Add what the elements must have.".into());
        }
        if r.name.is_empty() {
            let must: Vec<String> = r.must.iter().map(|n| n.text()).collect();
            let about = self.class.as_ref().map(|c| class_text(None, c));
            r.name = format!(
                "{}: {}",
                about.unwrap_or("Elements".into()),
                must.join(", ")
            );
        }
        Ok(r)
    }
}

/// Choosing a property and what it must be.
fn row_form(ui: &mut egui::Ui, row: &mut Row, names: &[String], needs: bool) -> bool {
    let mut remove = false;
    if needs {
        let kinds = [
            (Kind::Must, "Must:"),
            (Kind::IfPresent, "If present:"),
            (Kind::MustNot, "Must not:"),
        ];
        let now = kinds.iter().find(|k| k.0 == row.kind).map_or("", |k| k.1);
        egui::ComboBox::from_id_salt("kind")
            .selected_text(now)
            .width(80.0)
            .show_ui(ui, |ui| {
                for (k, name) in kinds {
                    ui.selectable_value(&mut row.kind, k, name);
                }
            });
    }
    if let Some(f) = &row.fixed {
        ui.label(f.text());
    } else {
        let title = match row.field.as_str() {
            "" => "Choose…".to_string(),
            f => explore::short(explore::field_title(f)),
        };
        if let Some(f) = lists::field_menu(ui, &title, names, false) {
            row.field = f;
        }
        let now = HOWS.iter().find(|h| h.0 == row.how).unwrap_or(&HOWS[0]);
        egui::ComboBox::from_id_salt("how")
            .selected_text(now.1)
            .width(110.0)
            .show_ui(ui, |ui| {
                for (h, name, _) in HOWS {
                    ui.selectable_value(&mut row.how, h, name);
                }
            });
        if row.how != How::Filled {
            let edit = egui::TextEdit::singleline(&mut row.value).hint_text(now.2);
            ui.add(edit.desired_width(150.0));
        }
    }
    remove |= ui
        .small_button("x")
        .on_hover_text("Take this away")
        .clicked();
    remove
}

impl App {
    pub fn open_checks(&mut self) {
        self.checks.open = true;
        self.load_find_names();
        if self.checks.loaded {
            return;
        }
        self.checks.loaded = true;
        let Some(path) = setting_path(KEPT).filter(|p| p.exists()) else {
            return;
        };
        match rules::read(&path) {
            Ok(r) => self.checks.rules = r,
            Err(e) => log(&format!("rules: {} cannot be read: {e}", path.display())),
        }
    }

    fn store_rules(&mut self) {
        let Some(path) = setting_path(KEPT) else {
            return;
        };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).ok();
        }
        if let Err(e) = rules::write(&path, &self.checks.rules) {
            log(&format!("rules: cannot write {}: {e}", path.display()));
        }
    }

    fn rules_changed(&mut self) {
        self.checks.results = None;
        self.checks.picked = None;
        self.clear_marks();
        self.store_rules();
    }

    fn run_checks(&mut self) {
        let files: Vec<_> = self
            .docs()
            .iter()
            .filter_map(|d| Some((d.key, d.generation, d.model.clone()?, d.edits.clone())))
            .collect();
        let rules = self.checks.rules.rules.clone();
        let gone: Vec<HashSet<u32>> = self
            .docs()
            .iter()
            .filter(|d| d.model.is_some())
            .map(|d| d.user_deleted.iter().copied().collect())
            .collect();
        self.clear_marks();
        self.checks.picked = None;
        self.work(
            "Checking the rules",
            move |f| {
                let mut found: Vec<Vec<Result1>> = rules.iter().map(|_| Vec::new()).collect();
                let mut keys = Vec::new();
                let n = files.len() as f32;
                for (k, ((key, generation, m, edits), gone)) in files.iter().zip(&gone).enumerate()
                {
                    let part = |x: f32| f((k as f32 + x) / n);
                    let out = rules::check(m, &rules, edits, &part)?;
                    keys.push((*key, *generation));
                    for (all, o) in found.iter_mut().zip(out) {
                        // Deleted elements need nothing any more.
                        let there = |r: &u32| !gone.contains(r);
                        let product = |r: u32| m.product_of.get(&r).copied();
                        let fails = o.fails.iter().filter(|x| there(&x.0));
                        all.push(Result1 {
                            about: o.about.iter().filter(|r| there(r)).count(),
                            presence: o.presence,
                            fails: fails
                                .map(|&(r, need, why)| (product(r).unwrap_or(NONE), need, why))
                                .collect(),
                            skipped: o.skipped,
                            reasons: o.reasons,
                        });
                    }
                }
                Ok(Results { files: keys, found })
            },
            |res| {
                Msg::Do(Box::new(move |app: &mut App| {
                    app.busy = None;
                    match res {
                        Ok(r) => {
                            let bad = r.found.iter().filter(|x| state(x) == State::Bad).count();
                            app.status = match bad {
                                0 => "All rules are met.".into(),
                                n => format!("{n} of {} rules are not met.", r.found.len()),
                            };
                            let first = r.found.iter().position(|x| state(x) == State::Bad);
                            app.checks.current = app.checks.current.or(first);
                            app.checks.results = Some(r);
                            app.mark_fails();
                        }
                        Err(e) => app.error = Some(format!("The check failed:\n{e}")),
                    }
                }))
            },
        );
    }

    /// Red: fails the current rule. Green: meets it.
    fn mark_fails(&mut self) {
        let c = &self.checks;
        let (Some(r), Some(k)) = (&c.results, c.current) else {
            return;
        };
        let Some(found) = r.found.get(k) else { return };
        let red = ifc_core::color::pack([225, 60, 50], 0.0);
        let mut marks = Vec::new();
        for ((key, _), x) in r.files.iter().zip(found) {
            let docs = self.docs();
            let m = docs.iter().find(|d| d.key == *key);
            let Some(m) = m.and_then(|d| d.model.clone()) else {
                continue;
            };
            let mut list = vec![ifc_core::geometry::NO_COLOR; m.products.len()];
            let whole = m.assemblies();
            for f in &x.fails {
                // An assembly is seen by its parts.
                let parts = match f.0 != NONE && whole.is_whole(f.0) {
                    true => whole.with(f.0),
                    false => &[],
                };
                for p in parts.iter().chain([&f.0]) {
                    if let Some(x) = list.get_mut(*p as usize) {
                        *x = red;
                    }
                }
            }
            marks.push((*key, list, x.fails.is_empty()));
        }
        let any = marks.iter().any(|m| !m.2);
        self.clear_marks();
        for (key, list, _) in marks.into_iter().filter(|_| any) {
            if let Some(d) = self.doc_mut(key) {
                d.marks = Some(Arc::new(list));
            }
        }
    }

    pub fn checks_window(&mut self, ctx: &egui::Context) {
        if !self.checks.open {
            return;
        }
        // Files that are gone take their results with them.
        let keys: Vec<u64> = self.docs().iter().map(|d| d.key).collect();
        let there = |r: &Results| r.files.iter().all(|f| keys.contains(&f.0));
        if self.checks.results.as_ref().is_some_and(|r| !there(r)) {
            self.checks.results = None;
            self.clear_marks();
        }
        let mut open = true;
        let low = tools::over_table(ctx);
        let title = "Check rules";
        egui::Window::new(title)
            .open(&mut open)
            .default_size([760.0, low.1])
            .default_pos(low.0)
            .show(ctx, |ui| match self.checks.form.take() {
                Some(form) => self.rule_form(ui, form),
                None => {
                    egui::Panel::left("rules")
                        .resizable(true)
                        .default_size(300.0)
                        .show(ui, |ui| self.rule_list(ui));
                    egui::CentralPanel::default().show(ui, |ui| self.rule_result(ui));
                }
            });
        if !open {
            self.checks.open = false;
            self.checks.form = None;
            self.clear_marks();
        }
    }

    fn rule_list(&mut self, ui: &mut egui::Ui) {
        let idle = self.busy.is_none();
        let any = !self.checks.rules.rules.is_empty();
        let mut run = false;
        ui.horizontal_wrapped(|ui| {
            let b = egui::Button::new(egui::RichText::new("Check now").strong());
            run = ui.add_enabled(idle && any, b).clicked();
            if ui.button("New rule…").clicked() {
                self.checks.form = Some(self.empty_form());
            }
            if ui
                .button("Open IDS…")
                .on_hover_text("Rules from a file, as clients send them (IDS)")
                .clicked()
            {
                self.checks.want = Some(Want::Open);
            }
            if ui
                .add_enabled(any, egui::Button::new("Save as IDS…"))
                .on_hover_text("The rules as a file for others")
                .clicked()
            {
                self.checks.want = Some(Want::Save);
            }
        });
        ui.separator();
        if !any {
            ui.weak("No rules yet. Make your own, open an IDS file, or start with one of these:");
            let ready = [
                ("Every element has a name", "Name"),
                ("Every element has a tag", "Tag"),
                ("Every part has a material", "Material"),
            ];
            for (name, field) in ready {
                if ui.button(name).clicked() {
                    let mut f = self.empty_form();
                    f.base.name = name.into();
                    f.must = vec![Row::new(field)];
                    if let Some(m) = self.doc.model.as_ref().filter(|_| field == "Material") {
                        f.class = Some(class_test(m, PARTS));
                    }
                    if let Ok(r) = f.rule() {
                        self.checks.rules.rules.push(r);
                        self.rules_changed();
                    }
                }
            }
        }
        let c = &self.checks;
        let mut chosen = None;
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                for (k, r) in c.rules.rules.iter().enumerate() {
                    let found = c.results.as_ref().and_then(|x| x.found.get(k));
                    let s = found.map_or(State::Unknown, |f| state(f));
                    ui.horizontal(|ui| {
                        let (rect, _) =
                            ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                        ui.painter().circle_filled(rect.center(), 5.0, s.color());
                        let bad: usize = found.map_or(0, |f| f.iter().map(failed).sum());
                        let text = match bad {
                            0 => r.name.clone(),
                            n => format!("{}  ({})", r.name, fmt_n(n)),
                        };
                        let b = egui::Button::selectable(c.current == Some(k), text).truncate();
                        if ui.add(b).clicked() {
                            chosen = Some(k);
                        }
                    });
                }
            });
        if let Some(k) = chosen {
            self.checks.current = Some(k);
            self.checks.picked = None;
            self.mark_fails();
        }
        if run {
            self.run_checks();
        }
    }

    fn empty_form(&self) -> Form {
        let m = self.doc.model.as_ref();
        let class = m.map(|m| class_test(m, "IfcElement"));
        Form {
            at: None,
            base: Rule::default(),
            class,
            only: Vec::new(),
            must: vec![Row::new("")],
        }
    }

    fn rule_result(&mut self, ui: &mut egui::Ui) {
        let Some(k) = self.checks.current else {
            ui.weak("Choose a rule on the left.");
            return;
        };
        let Some(r) = self.checks.rules.rules.get(k).cloned() else {
            self.checks.current = None;
            return;
        };
        let m = self.doc.model.clone();
        let about: Vec<String> = r
            .about
            .iter()
            .map(|f| match f {
                Facet::Entity(c, None) => class_text(m.as_deref(), c),
                f => f.text(),
            })
            .collect();
        ui.strong(&r.name);
        ui.label(format!("For: {}", about.join(", with ")));
        for n in &r.must {
            ui.label(format!("Must have: {}", n.text()));
        }
        match r.elements {
            Presence::Optional => {}
            Presence::Required => drop(ui.label("There must be such elements.")),
            Presence::Prohibited => drop(ui.label("There must be no such elements.")),
        }
        for t in [&r.description, &r.instructions] {
            if !t.is_empty() {
                ui.weak(t);
            }
        }
        let (mut edit, mut delete, mut select, mut only) = (false, false, false, false);
        let generations: Vec<(u64, u64)> =
            self.docs().iter().map(|d| (d.key, d.generation)).collect();
        let c = &self.checks;
        let found = c.results.as_ref().and_then(|x| Some((x, x.found.get(k)?)));
        let fails: Vec<(u64, usize, (u32, u16, u32))> = found.map_or(Vec::new(), |(x, f)| {
            let files = x.files.iter().zip(f).enumerate();
            files
                .flat_map(|(i, (file, f))| f.fails.iter().map(move |x| (file.0, i, *x)))
                .collect()
        });
        let mut list = false;
        ui.horizontal_wrapped(|ui| {
            if !fails.is_empty() {
                select = ui
                    .button("Select them")
                    .on_hover_text("Select the elements that fail, to change them on the right")
                    .clicked();
                only = ui.button("Show only them").clicked();
                list = ui
                    .button("List…")
                    .on_hover_text("All that fails, for Excel")
                    .clicked();
            }
            edit = ui.button("Change rule…").clicked();
            delete = ui.button("Delete rule").clicked();
        });
        ui.separator();
        let mut picked = None;
        match found {
            None => drop(ui.weak("Click Check now.")),
            Some((x, f)) => {
                if x.files.iter().any(|f| !generations.contains(f)) {
                    ui.colored_label(
                        egui::Color32::from_rgb(240, 190, 60),
                        "The model has changed since: check again.",
                    );
                }
                let n: usize = f.iter().map(|x| x.about).sum();
                for why in f.iter().filter_map(|x| x.skipped.as_ref()) {
                    ui.weak(format!("Not checked: {why}."));
                }
                ui.label(match (n, f.iter().map(failed).sum::<usize>()) {
                    (0, _) => "There are no such elements.".to_string(),
                    (n, 0) if state(f) == State::Good => format!("All {} are right.", fmt_n(n)),
                    (n, 0) => format!("There are {}.", fmt_n(n)),
                    (n, bad) => format!("{} of {} fail:", fmt_n(bad), fmt_n(n)),
                });
                if !fails.is_empty() {
                    let docs = self.docs();
                    let product = |key: u64, p: u32| {
                        let d = docs.iter().find(|d| d.key == key)?;
                        let m = d.model.as_ref()?;
                        Some((m, m.products.get(p as usize)?))
                    };
                    TableBuilder::new(ui)
                        .id_salt("fails")
                        .striped(true)
                        .resizable(true)
                        .auto_shrink(false)
                        .sense(egui::Sense::click())
                        .column(Column::initial(200.0).clip(true))
                        .column(Column::remainder().at_least(100.0).clip(true))
                        .body(|body| {
                            body.rows(20.0, fails.len(), |mut row| {
                                let i = row.index();
                                let (key, file, (p, _, why)) = fails[i];
                                row.set_selected(c.picked == Some(i));
                                let text = match product(key, p) {
                                    Some((m, p)) => {
                                        let class = explore::plain_class(m.class_name(p.class));
                                        format!("{}  {}  ({class})", p.name, p.tag)
                                    }
                                    None => "(not an element)".into(),
                                };
                                for t in [text.as_str(), &f[file].reasons[why as usize]] {
                                    row.col(|ui| {
                                        let l = egui::Label::new(t);
                                        ui.add(l.truncate().selectable(false));
                                    });
                                }
                                if row.response().clicked() {
                                    picked = Some(i);
                                }
                            });
                        });
                }
            }
        }
        if let Some(i) = picked {
            self.checks.picked = Some(i);
            let (key, _, (p, ..)) = fails[i];
            if p != NONE {
                self.activate(key);
                self.doc.selected = HashSet::from([p]);
                self.doc.focus = Some(p);
                self.scroll_to(p);
                self.fit_3d();
            }
        }
        if list {
            self.checks.want = Some(Want::List);
        }
        if select || only {
            // Those of one file: the active one, if some are in there.
            let here = fails.iter().any(|f| f.0 == self.doc.key);
            let key = if here { self.doc.key } else { fails[0].0 };
            let of = |key: u64| -> HashSet<u32> {
                let l = fails.iter().filter(|f| f.0 == key && f.2 .0 != NONE);
                l.map(|f| f.2 .0).collect()
            };
            if select {
                self.activate(key);
                self.doc.selected = of(key);
                self.doc.focus = self.doc.selected.iter().min().copied();
                self.status = format!("{} selected.", fmt_n(self.doc.selected.len()));
            } else {
                for d in std::iter::once(&mut self.doc).chain(&mut self.others) {
                    d.isolate_3d = Some(of(d.key));
                }
            }
            self.touch_3d();
        }
        if edit {
            self.checks.form = Some(Form::new(Some(k), &r));
        }
        if delete {
            self.checks.rules.rules.remove(k);
            self.checks.current = None;
            self.rules_changed();
        }
    }

    fn rule_form(&mut self, ui: &mut egui::Ui, mut f: Form) {
        let m = self.doc.model.clone();
        let names = self.doc.find_names.clone().unwrap_or_default();
        let (mut done, mut cancel) = (false, false);
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.strong("Name");
                    let edit = egui::TextEdit::singleline(&mut f.base.name);
                    ui.add(edit.hint_text("Optional").desired_width(380.0));
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.strong("For");
                    let now = f.class.as_ref().map(|c| class_text(m.as_deref(), c));
                    egui::ComboBox::from_id_salt("class")
                        .selected_text(now.unwrap_or("Anything in the file".into()))
                        .width(220.0)
                        .show_ui(ui, |ui| {
                            let Some(m) = &m else { return };
                            for (name, class) in [
                                ("All elements", "IfcElement"),
                                ("All parts (no assemblies)", PARTS),
                            ] {
                                if ui.selectable_label(false, name).clicked() {
                                    f.class = Some(class_test(m, class));
                                }
                            }
                            let used: HashSet<u16> = m.products.iter().map(|p| p.class).collect();
                            let mut used: Vec<&str> =
                                used.iter().map(|t| m.class_name(*t)).collect();
                            used.sort_unstable();
                            for c in used {
                                if ui
                                    .selectable_label(false, explore::plain_class(c))
                                    .clicked()
                                {
                                    f.class = Some(class_test(m, c));
                                }
                            }
                        });
                    if ui
                        .button("+ Only if…")
                        .on_hover_text("Only elements with this too")
                        .clicked()
                    {
                        f.only.push(Row::new(""));
                    }
                });
                for (part, needs) in [(&mut f.only, false), (&mut f.must, true)] {
                    if needs {
                        ui.add_space(6.0);
                        ui.strong("What they need");
                    }
                    let mut remove = None;
                    for (k, row) in part.iter_mut().enumerate() {
                        ui.push_id((needs, k), |ui| {
                            ui.horizontal(|ui| {
                                if !needs {
                                    ui.label("      only if");
                                }
                                if row_form(ui, row, &names, needs) {
                                    remove = Some(k);
                                }
                            });
                        });
                    }
                    if let Some(k) = remove {
                        part.remove(k);
                    }
                }
                if ui
                    .button("+ And…")
                    .on_hover_text("Something else they need")
                    .clicked()
                {
                    f.must.push(Row::new(""));
                }
                ui.add_space(10.0);
                let rule = f.rule();
                ui.horizontal(|ui| {
                    let b = ui.add_enabled(rule.is_ok(), egui::Button::new("Keep rule"));
                    done = b.clicked();
                    cancel = ui.button("Cancel").clicked();
                    if let Err(e) = &rule {
                        ui.weak(e);
                    }
                });
            });
        if cancel {
            return;
        }
        if let (true, Ok(r)) = (done, f.rule()) {
            let all = &mut self.checks.rules.rules;
            let k = match f.at.filter(|k| *k < all.len()) {
                Some(k) => {
                    all[k] = r;
                    k
                }
                None => {
                    all.push(r);
                    all.len() - 1
                }
            };
            self.checks.current = Some(k);
            self.rules_changed();
            if self.busy.is_none() {
                self.run_checks();
            }
            return;
        }
        self.checks.form = Some(f);
    }

    pub fn checks_dialogs(&mut self, frame: &eframe::Frame) {
        let Some(want) = self.checks.want.take() else {
            return;
        };
        let m = self.doc.model.clone();
        let dir = m.as_ref().and_then(|m| m.path.parent());
        let mut dialog = rfd::FileDialog::new()
            .set_parent(frame)
            .add_filter("IDS rules", &["ids", "xml"]);
        if let Some(dir) = dir {
            dialog = dialog.set_directory(dir);
        }
        match want {
            Want::Open => {
                let Some(path) = dialog.set_title("Open rules").pick_file() else {
                    return;
                };
                match rules::read(&path) {
                    Ok(new) => {
                        self.status = format!("{} rule(s) added.", new.rules.len());
                        let old = &mut self.checks.rules;
                        if old.rules.is_empty() {
                            *old = new;
                        } else {
                            // The same file again changes nothing.
                            let more = new.rules.into_iter();
                            let more: Vec<Rule> = more.filter(|r| !old.rules.contains(r)).collect();
                            old.rules.extend(more);
                        }
                        self.checks.current = None;
                        self.rules_changed();
                    }
                    Err(e) => {
                        self.error = Some(format!("{}\ncannot be read: {e}", path.display()));
                    }
                }
            }
            Want::Save => {
                let dialog = dialog.set_title("Save rules as").set_file_name("rules.ids");
                let Some(mut path) = dialog.save_file() else {
                    return;
                };
                if path.extension().is_none() {
                    path.set_extension("ids");
                }
                match rules::write(&path, &self.checks.rules) {
                    Ok(()) => self.status = format!("Rules saved: {}", path.display()),
                    Err(e) => self.error = Some(format!("The rules were not saved:\n{e}")),
                }
            }
            Want::List => {
                let Some(m) = m else { return };
                let name = format!("{}_rules.xlsx", tools::stem(&m));
                let path = tools::list_dialog(frame, "Save the list as", name, m.path.parent());
                if let Some(path) = path {
                    self.save_fails(&path);
                }
            }
        }
    }

    fn save_fails(&mut self, path: &Path) {
        let Some(x) = &self.checks.results else {
            return;
        };
        let docs = self.docs();
        let mut rows = Vec::new();
        for (r, found) in self.checks.rules.rules.iter().zip(&x.found) {
            for ((key, _), f) in x.files.iter().zip(found) {
                let d = docs.iter().find(|d| d.key == *key);
                let Some(m) = d.and_then(|d| d.model.as_ref()) else {
                    continue;
                };
                for (p, need, why) in &f.fails {
                    let mut row = vec![
                        r.name.clone(),
                        r.must
                            .get(*need as usize)
                            .map_or(String::new(), |n| n.text()),
                        f.reasons[*why as usize].clone(),
                    ];
                    if let Some(p) = m.products.get(*p as usize) {
                        let class = m.class_name(p.class).to_string();
                        row.extend([
                            class,
                            p.name.to_string(),
                            p.tag.to_string(),
                            p.guid.to_string(),
                        ]);
                    }
                    rows.push(row.into_iter().map(Item::Text).collect());
                }
            }
        }
        let titles = ["Rule", "Needs", "Found", "Class", "Name", "Tag", "GlobalId"];
        let res = save_list(path, &titles, &rows);
        match res {
            Ok(()) => self.status = format!("Saved {} rows to {}.", rows.len(), path.display()),
            Err(e) => self.error = Some(format!("The list was not saved:\n{e}")),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Unknown,
    Good,
    Bad,
}

impl State {
    fn color(self) -> egui::Color32 {
        match self {
            State::Unknown => egui::Color32::GRAY,
            State::Good => egui::Color32::from_rgb(90, 190, 110),
            State::Bad => egui::Color32::from_rgb(235, 80, 70),
        }
    }
}

/// The state of a rule for all files.
fn state(found: &[Result1]) -> State {
    // It is enough if one of the files has the elements.
    let none = found.iter().all(|f| f.presence || f.skipped.is_some());
    let wrong = |f: &Result1| !f.fails.is_empty() || f.presence && f.about > 0;
    if found.iter().any(wrong) || none && found.iter().any(|f| f.presence) {
        State::Bad
    } else if found.iter().all(|f| f.skipped.is_some()) {
        State::Unknown
    } else {
        State::Good
    }
}

/// Elements that fail: one can fail for several reasons.
fn failed(f: &Result1) -> usize {
    let mut n: Vec<u32> = f.fails.iter().map(|x| x.0).collect();
    n.sort_unstable();
    n.dedup();
    n.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forms_keep_what_a_rule_says() {
        let mut rows = Vec::new();
        for (how, value) in [
            (How::Filled, ""),
            (How::Is, "a.b"),
            (How::OneOf, "a; b"),
            (How::Contains, "HEA 2.0"),
            (How::Starts, "W("),
            (How::AtLeast, "1.5"),
            (How::AtMost, "3"),
            (How::Like, "[A-Z]+"),
        ] {
            for field in ["Name", "Material", "Pset_X.Fire rating"] {
                let mut r = Row::new(field);
                (r.how, r.value) = (how, value.into());
                rows.push(r);
            }
        }
        for r in rows {
            let f = r.facet().unwrap();
            assert_eq!(Row::from(&f, Kind::Must, ""), r);
        }
        let mut r = Row::new("Name");
        r.how = How::AtLeast;
        r.value = "x".into();
        assert!(r.facet().is_err());
        // What the form does not know stays as it is.
        let f = Facet::Attribute(Test::Is("Name".into()), Some(Test::Length(None, Some(3))));
        assert_eq!(Row::from(&f, Kind::Must, "").facet(), Ok(f));
    }
}
