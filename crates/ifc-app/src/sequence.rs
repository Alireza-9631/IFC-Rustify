//! The Build sequence window: steps with dates and elements, and the model on any date.

use super::*;
use egui_extras::DatePickerButton;
use ifc_core::geometry::NO_COLOR;
use ifc_core::schedule::{self, Kind, Schedule, State, Step, Time, Timeline, Tree, When, DAY};
use ifc_core::split::{by_value, Part};
use jiff::civil::Date;

const ACTIVE: u32 = 0x1e9bff;
const LEAVING: u32 = 0x3c3ce6;

/// How elements are shown that are not in the building on a date.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Show {
    Normal,
    Faint,
    Hidden,
}

/// What belongs to one open file.
struct Loaded {
    /// The schedules in the file, without pending edits.
    base: Arc<Vec<Schedule>>,
    tree: Arc<Tree>,
    /// The one that is shown.
    which: usize,
    line: Option<Line>,
    /// What the 3D view shows.
    sent: Option<(Vec<When>, Look)>,
}

/// Worked out for one state of the edits.
struct Line {
    generation: u64,
    which: usize,
    times: Timeline,
    /// Elements of each step that are not deleted.
    counts: Vec<usize>,
}

#[derive(Clone, Copy, PartialEq)]
struct Look {
    later: Show,
    free: Show,
    colors: bool,
}

/// Making steps from the values of a property.
struct Create {
    field: String,
    first: i64,
    length: i64,
}

pub struct Sequence {
    pub open: bool,
    files: HashMap<u64, Loaded>,
    loading: Option<u64>,
    /// The day that is shown.
    day: Option<f64>,
    playing: bool,
    /// Days per second.
    speed: Option<f64>,
    weekdays: bool,
    /// Steps move along with the ones they come after.
    follow: bool,
    look: Look,
    picked: Option<u64>,
    create: Option<Create>,
    /// Name, number and days of the picked step while they are being changed.
    typed: Option<(u64, String, String)>,
    length: Option<(u64, i64)>,
    rename: Option<String>,
    scroll: bool,
}

impl Default for Sequence {
    fn default() -> Self {
        Sequence {
            open: false,
            files: HashMap::new(),
            loading: None,
            day: None,
            playing: false,
            speed: None,
            weekdays: true,
            follow: true,
            look: Look {
                later: Show::Hidden,
                free: Show::Faint,
                colors: true,
            },
            picked: None,
            create: None,
            typed: None,
            length: None,
            rename: None,
            scroll: false,
        }
    }
}

/// What a click in the window does.
enum Do {
    New,
    NewSchedule,
    Rename(String),
    DeleteSchedule,
    Create,
    Put(usize),
    Take(usize),
    Select(Vec<usize>),
    SelectFree,
    Delete(usize),
    Set(usize, &'static str, Box<dyn FnOnce(&mut Step)>),
    Move(usize, i64, i64),
}

pub fn today() -> i64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.map_or(0, |d| d.as_secs() as i64) / DAY
}

fn to_date(day: i64) -> Date {
    let [y, m, d] = schedule::date(day);
    Date::new(y as i16, m as i8, d as i8).unwrap_or_default()
}

fn from_date(d: Date) -> i64 {
    schedule::days(d.year() as i64, d.month() as i64, d.day() as i64)
}

fn date_button(ui: &mut egui::Ui, id: &str, day: &mut i64) -> bool {
    let mut d = to_date(*day);
    let b = DatePickerButton::new(&mut d)
        .id_salt(id)
        .show_icon(false)
        .highlight_weekends(true);
    let changed = ui.add(b).changed();
    let new = from_date(d);
    let other = new != *day;
    *day = new;
    changed && other
}

/// The time that stands for a day: noon, when work goes on.
fn noon(day: f64) -> Time {
    day.round() as i64 * DAY + DAY / 2
}

fn color_of(k: usize) -> egui::Color32 {
    tools::color32(value_color(k))
}

impl Sequence {
    /// Forgets what the 3D view shows, so that it is sent again.
    pub fn resend(&mut self) {
        self.files.values_mut().for_each(|f| f.sent = None);
    }

    pub fn forget(&mut self, key: u64) {
        self.files.remove(&key);
    }
}

impl App {
    pub fn open_sequence(&mut self) {
        self.tools.versions = None;
        self.tools.clashes = None;
        self.clear_marks();
        self.sequence.open = true;
    }

    pub fn close_sequence(&mut self) {
        if self.sequence.open {
            self.sequence.open = false;
            self.sequence.playing = false;
            self.clear_marks();
        }
    }

    pub fn sequence_ready(&mut self, key: u64, base: Vec<Schedule>, tree: Tree) {
        self.sequence.loading = None;
        let loaded = Loaded {
            base: Arc::new(base),
            tree: Arc::new(tree),
            which: 0,
            line: None,
            sent: None,
        };
        self.sequence.files.insert(key, loaded);
    }

    /// Reads the schedules of the open files, one file at a time.
    fn load_sequences(&mut self) {
        let s = &self.sequence;
        if s.loading.is_some() {
            return;
        }
        let next = self.docs().into_iter().find_map(|d| {
            let m = d.model.clone()?;
            (!s.files.contains_key(&d.key)).then_some((d.key, m))
        });
        let Some((key, m)) = next else { return };
        self.sequence.loading = Some(key);
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            tx.send(Msg::Sequence(key, schedule::read(&m), Tree::new(&m)))
                .ok();
            ctx.request_repaint();
        });
    }

    fn schedules_of(&self, d: &Doc) -> Option<Arc<Vec<Schedule>>> {
        let base = self.sequence.files.get(&d.key)?;
        Some(schedule::edited(&d.edits).unwrap_or_else(|| base.base.clone()))
    }

    /// The schedules of the active file and the number of the one that is shown.
    fn shown_schedule(&self) -> Option<(Arc<Vec<Schedule>>, usize)> {
        let all = self.schedules_of(&self.doc)?;
        let which = self.sequence.files.get(&self.doc.key)?.which;
        let which = which.min(all.len().saturating_sub(1));
        Some((all, which))
    }

    /// Changes the schedules, as one edit that can be undone.
    fn edit_schedules(&mut self, what: String, f: impl FnOnce(&mut Vec<Schedule>)) {
        let Some((all, _)) = self.shown_schedule() else {
            return;
        };
        let mut new = (*all).clone();
        f(&mut new);
        if new == *all {
            return;
        }
        let at = self.doc.edits.len();
        self.doc.edits.push(Edit::Schedules(Arc::new(new)));
        self.status = format!("Build sequence: {what}. Ctrl+Z to undo.");
        self.doc.batches.push((at, 1, what));
        self.edits_changed();
    }

    /// Changes the schedule that is shown; makes one if there is none.
    fn edit_schedule(&mut self, what: String, f: impl FnOnce(&mut Schedule, &Model, &Tree)) {
        let Some((_, which)) = self.shown_schedule() else {
            return;
        };
        let (Some(m), Some(file)) = (
            self.doc.model.clone(),
            self.sequence.files.get(&self.doc.key),
        ) else {
            return;
        };
        let tree = file.tree.clone();
        self.edit_schedules(what, |all| {
            if all.is_empty() {
                all.push(Schedule::new("Build sequence"));
            }
            f(&mut all[which], &m, &tree);
        });
    }

    pub fn steps_ready(&mut self, key: u64, parts: Vec<Part>, first: i64, length: i64) {
        self.busy = None;
        if key != self.doc.key {
            return;
        }
        let named = |p: &&Part| p.name.as_ref().is_some_and(|n| !n.trim().is_empty());
        let n = parts.iter().filter(named).count();
        if n == 0 {
            self.status = "No element has a value for this.".into();
            return;
        }
        if n > Schedule::MOST {
            self.status = format!(
                "{} different values are too many for steps: choose another property.",
                fmt_n(n)
            );
            return;
        }
        let weekdays = self.sequence.weekdays;
        self.edit_schedule(format!("added {n} step(s)"), |s, m, tree| {
            s.add_parts(m, tree, parts, first, length, weekdays)
        });
        self.sequence.create = None;
        self.sequence.day = None;
        self.sequence.speed = None;
    }

    /// Brings the 3D view to the chosen day.
    fn mark_sequence(&mut self) {
        let day = self.sequence.day.unwrap_or_default();
        let look = self.sequence.look;
        let keys: Vec<u64> = self.docs().iter().map(|d| d.key).collect();
        for key in keys {
            let Some(d) = self.docs().into_iter().find(|d| d.key == key) else {
                continue;
            };
            let (Some(all), Some(m)) = (self.schedules_of(d), d.model.clone()) else {
                continue;
            };
            let generation = d.generation;
            // (Copied only when it is needed: this runs in every frame.)
            let old = self.sequence.files.get(&key);
            let file_which = old.map_or(0, |f| f.which.min(all.len().saturating_sub(1)));
            let old = old.and_then(|f| f.line.as_ref());
            let deleted = match old {
                Some(l) if l.generation == generation && l.which == file_which => HashSet::new(),
                _ => d.user_deleted.clone(),
            };
            let Some(file) = self.sequence.files.get_mut(&key) else {
                continue;
            };
            let which = file.which.min(all.len().saturating_sub(1));
            let Some(s) = all.get(which).filter(|s| !s.steps.is_empty()) else {
                file.line = None;
                file.sent = None;
                if let Some(d) = self.doc_mut(key).filter(|d| d.marks.is_some()) {
                    d.marks = None;
                    d.state_sig = (u64::MAX, 0);
                }
                continue;
            };
            let fresh = |l: &Line| l.generation == generation && l.which == which;
            if !file.line.as_ref().is_some_and(fresh) {
                let left = |p: &&u32| !deleted.contains(&m.products[**p as usize].rec);
                let count = |s: &Step| s.elements.iter().filter(left).count();
                file.line = Some(Line {
                    generation,
                    which,
                    times: Timeline::new(&m, &file.tree, s),
                    counts: s.steps.iter().map(count).collect(),
                });
                file.sent = None;
            }
            let line = file.line.as_ref().unwrap();
            let when = line.times.when(noon(day));
            if file
                .sent
                .as_ref()
                .is_some_and(|s| *s == (when.clone(), look))
            {
                continue;
            }
            let show = |s: Show| match s {
                Show::Normal => tools::KEEP,
                Show::Faint => NO_COLOR,
                Show::Hidden => tools::HIDE,
            };
            let mark = |s: State| match s {
                State::Free => show(look.free),
                State::Later => show(look.later),
                State::Active(_) => ACTIVE,
                State::Leaving(_) => LEAVING,
                State::Built(k) if look.colors => value_color(k as usize),
                State::Built(_) | State::There => tools::KEEP,
                State::Gone => tools::HIDE,
            };
            let marks: Vec<u32> = line.times.states(&when).into_par_iter().map(mark).collect();
            file.sent = Some((when, look));
            if let Some(d) = self.doc_mut(key) {
                d.marks = Some(Arc::new(marks));
                d.marks_filtered = true;
                d.state_sig = (u64::MAX, 0);
            }
        }
    }

    /// First and last day of all files.
    fn sequence_days(&self) -> Option<[i64; 2]> {
        let mut out: Option<[i64; 2]> = None;
        for d in self.docs() {
            let which = self.sequence.files.get(&d.key).map_or(0, |f| f.which);
            let all = self.schedules_of(d);
            let s = all
                .as_ref()
                .and_then(|a| a.get(which.min(a.len().max(1) - 1)));
            for [a, b] in s.iter().flat_map(|s| &s.steps).filter_map(|s| s.days()) {
                let [x, y] = out.unwrap_or([a, b]);
                out = Some([x.min(a), y.max(b)]);
            }
        }
        out
    }

    pub fn sequence_window(&mut self, ctx: &egui::Context) {
        if !self.sequence.open {
            return;
        }
        self.load_sequences();
        let days = self.sequence_days();
        // From the day before the first step to the day after the last.
        if let Some([a, b]) = days {
            let (a, b) = ((a - 1) as f64, (b + 1) as f64);
            let q = &mut self.sequence;
            let speed = *q
                .speed
                .get_or_insert(((b - a) / 20.0).clamp(1.0, 60.0).round());
            if q.playing {
                let dt = ctx.input(|i| i.stable_dt).min(0.2) as f64;
                let next = q.day.unwrap_or(a) + dt * speed;
                q.playing = next < b;
                q.day = Some(next);
                ctx.request_repaint();
            }
            q.day = Some(q.day.unwrap_or(b).clamp(a, b));
        } else {
            self.sequence.playing = false;
            self.sequence.day = None;
        }
        self.mark_sequence();

        let shown = self.shown_schedule();
        let selected = self.doc.selected.len();
        let focus = self.doc.focus;
        let names = self.doc.find_names.clone().unwrap_or_default();
        let idle = self.busy.is_none() && shown.is_some();
        let mut q = std::mem::take(&mut self.sequence);
        let mut open = true;
        let mut act: Option<Do> = None;
        let (at, height) = tools::over_table(ctx);
        egui::Window::new("Build sequence")
            .open(&mut open)
            .default_size([760.0, height])
            .default_pos(at)
            .show(ctx, |ui| {
                let Some((all, which)) = &shown else {
                    ui.weak("Reading the schedules in the file…");
                    return;
                };
                let s = all.get(*which);
                // ----- the schedule -----
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            idle,
                            egui::Button::new(match selected {
                                0 => "New step".to_string(),
                                n => format!("New step with the selected ({})", fmt_n(n)),
                            }),
                        )
                        .on_hover_text(
                            "Select elements in 3D, in the table or on the left (“Selects it”), \
                             then make them a step",
                        )
                        .clicked()
                    {
                        act = Some(Do::New);
                    }
                    if ui
                        .add_enabled(idle, egui::Button::new("Steps from a property…"))
                        .on_hover_text("A step for each phase, storey, class, …")
                        .clicked()
                    {
                        let first = match s.and_then(|s| s.range()) {
                            Some((_, b)) => (b - 1).div_euclid(DAY) + 1,
                            None => today(),
                        };
                        let phase = names.iter().find(|n| {
                            let n = n.to_lowercase();
                            n.ends_with(".phase") || n.ends_with(".phase number")
                        });
                        q.create = match q.create.take() {
                            Some(_) => None,
                            None => Some(Create {
                                field: phase.cloned().unwrap_or("Storey".into()),
                                first: schedule::work_day(first, q.weekdays),
                                length: 5,
                            }),
                        };
                    }
                    if all.len() > 1 {
                        let name = s.map_or("", |s| &s.name);
                        egui::ComboBox::from_id_salt("which schedule")
                            .width(150.0)
                            .truncate()
                            .selected_text(name)
                            .show_ui(ui, |ui| {
                                for (k, s) in all.iter().enumerate() {
                                    if ui.selectable_label(k == *which, &s.name).clicked() {
                                        if let Some(f) = q.files.get_mut(&self.doc.key) {
                                            f.which = k;
                                        }
                                        (q.day, q.speed, q.picked) = (None, None, None);
                                    }
                                }
                            });
                    } else if let Some(s) = s {
                        ui.add(egui::Label::new(egui::RichText::new(&s.name).weak()).truncate());
                    }
                    ui.menu_button("Options", |ui| {
                        options(ui, &mut q);
                        ui.separator();
                        ui.add_enabled_ui(s.is_some(), |ui| {
                            if ui.button("Select elements in no step").clicked() {
                                act = Some(Do::SelectFree);
                            }
                            if ui.button("Export the steps…").clicked() {
                                self.tools.want = Some(tools::Want::SaveSteps);
                            }
                            if ui.button("Rename the schedule…").clicked() {
                                q.rename = s.map(|s| s.name.clone());
                            }
                            if ui.button("Another schedule").clicked() {
                                act = Some(Do::NewSchedule);
                            }
                            if ui.button("Delete the schedule").clicked() {
                                act = Some(Do::DeleteSchedule);
                            }
                        });
                    });
                });
                if let Some(name) = &mut q.rename {
                    let mut done = false;
                    ui.horizontal(|ui| {
                        ui.label("Name");
                        let r = ui.text_edit_singleline(name);
                        done = r.lost_focus();
                        if !done {
                            r.request_focus();
                        }
                    });
                    if done {
                        act = q.rename.take().map(Do::Rename);
                    }
                }
                if let Some(c) = &mut q.create {
                    ui.horizontal(|ui| {
                        ui.label("A step for each");
                        if let Some(f) = lists::field_menu(ui, &c.field, &names, false) {
                            c.field = f;
                        }
                        ui.label("from");
                        date_button(ui, "first day", &mut c.first);
                        ui.add(
                            egui::DragValue::new(&mut c.length)
                                .range(1..=1000)
                                .suffix(" days each"),
                        );
                        if ui.add_enabled(idle, egui::Button::new("Create")).clicked() {
                            act = Some(Do::Create);
                        }
                    });
                }
                ui.separator();
                let (Some(s), Some([a, b])) = (s.filter(|s| !s.steps.is_empty()), days) else {
                    if s.is_none_or(|s| s.steps.is_empty()) {
                        ui.label(
                            "Select a group of elements and click “New step”; then the next \
                             group. Or make all steps at once from a property such as the phase.",
                        );
                        ui.weak(
                            "The steps are saved in the IFC file as a work schedule with tasks, \
                             which other planning software can read.",
                        );
                    }
                    return;
                };

                // ----- the player -----
                player(ui, &mut q, s, [a, b]);

                // ----- the steps -----
                let line = q.files.get(&self.doc.key).and_then(|f| f.line.as_ref());
                let line = line.filter(|l| l.counts.len() == s.steps.len());
                let when = line.map(|l| l.times.when(noon(q.day.unwrap_or_default())));
                let of_focus: Vec<u32> = match (focus, line) {
                    (Some(p), Some(l)) => l.times.of(p).to_vec(),
                    _ => Vec::new(),
                };
                let picked = q.picked.and_then(|k| s.index(k));
                let below = if picked.is_some() { 96.0 } else { 56.0 };
                let room = (ui.available_height() - below).max(90.0);
                let mut table = TableBuilder::new(ui)
                    .id_salt("steps")
                    .striped(true)
                    .resizable(true)
                    .auto_shrink(false)
                    .max_scroll_height(room)
                    .min_scrolled_height(90.0)
                    .sense(egui::Sense::click())
                    .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                    .column(Column::initial(36.0).clip(true))
                    .column(Column::initial(190.0).clip(true))
                    .column(Column::initial(76.0).clip(true))
                    .column(Column::initial(76.0).clip(true))
                    .column(Column::initial(36.0).clip(true))
                    .column(Column::initial(62.0).clip(true))
                    .column(Column::remainder().at_least(80.0).clip(true));
                if std::mem::take(&mut q.scroll) {
                    if let Some(k) = picked {
                        table = table.scroll_to_row(k, None);
                    }
                }
                let mut clicked = None;
                table
                    .header(20.0, |mut h| {
                        for t in ["No.", "Step", "Start", "Finish", "Days", "Elements", ""] {
                            h.col(|ui| {
                                ui.strong(t);
                            });
                        }
                    })
                    .body(|body| {
                        body.rows(20.0, s.steps.len(), |mut row| {
                            let k = row.index();
                            let x = &s.steps[k];
                            row.set_selected(picked == Some(k));
                            let now = when.as_ref().map(|w| w[k]);
                            let active = now == Some(When::During);
                            let text = |ui: &mut egui::Ui, t: String| {
                                let t = egui::RichText::new(t);
                                let t = if active { t.strong() } else { t };
                                ui.add(egui::Label::new(t).truncate().selectable(false));
                            };
                            row.col(|ui| text(ui, x.code.clone()));
                            row.col(|ui| {
                                ui.add_space(x.level as f32 * 12.0);
                                let size = egui::vec2(10.0, 10.0);
                                let (r, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                                let c = match x.kind {
                                    Kind::Remove => tools::color32(LEAVING),
                                    _ => color_of(k),
                                };
                                ui.painter().rect_filled(r, 2.0, c);
                                text(ui, x.name.clone());
                            });
                            let span = s.span(k);
                            let day = |t: Time| schedule::date_text(t.div_euclid(DAY));
                            row.col(|ui| text(ui, span.map_or("-".into(), |s| day(s.0))));
                            row.col(|ui| {
                                let last = |s: (Time, Time)| day((s.1 - 1).max(s.0));
                                text(ui, span.map_or("-".into(), last))
                            });
                            row.col(|ui| {
                                let n = x.length(q.weekdays);
                                text(ui, n.map_or(String::new(), |n| n.to_string()))
                            });
                            let n = line.map_or(x.elements.len(), |l| l.counts[k]);
                            row.col(|ui| text(ui, fmt_n(n)));
                            row.col(|ui| {
                                bar(ui, span, [a, b], q.day.unwrap_or_default(), color_of(k))
                            });
                            let r = row.response();
                            if r.clicked() {
                                clicked = Some((k, false));
                            }
                            if r.double_clicked() {
                                clicked = Some((k, true));
                            }
                        });
                    });
                if let Some((k, twice)) = clicked {
                    q.picked = Some(s.steps[k].key);
                    (q.typed, q.length) = (None, None);
                    if let (true, Some((t, _))) = (twice, s.span(k)) {
                        q.day = Some(t.div_euclid(DAY) as f64);
                        q.playing = false;
                    }
                }

                // ----- the chosen step -----
                match picked {
                    Some(k) => details(ui, &mut q, s, k, selected, idle, &mut act),
                    None => {
                        let mut t = "Click a step to change it; double-click to go to its date.";
                        let names: Vec<&str> = of_focus
                            .iter()
                            .map(|&k| s.steps[k as usize].name.as_str())
                            .collect();
                        let of;
                        if focus.is_some() {
                            of = match names.len() {
                                0 => "The selected element is in no step.".into(),
                                _ => format!("The selected element is in: {}", names.join(", ")),
                            };
                            t = &of;
                        }
                        ui.weak(t);
                    }
                }
            });
        self.sequence = q;
        if let Some(act) = act {
            self.sequence_do(act);
        }
        if !open {
            self.close_sequence();
        }
    }

    fn sequence_do(&mut self, act: Do) {
        let weekdays = self.sequence.weekdays;
        let shown = self.shown_schedule();
        let step = |k: usize| -> Option<Step> {
            let (all, which) = shown.as_ref()?;
            all.get(*which)?.steps.get(k).cloned()
        };
        let mut chosen: Vec<u32> = self.doc.selected.iter().copied().collect();
        chosen.sort_unstable();
        match act {
            Do::New => {
                let mut key = None;
                let n = chosen.len();
                let put = |s: &mut Schedule, m: &Model, tree: &Tree| {
                    let mut k = s.steps.iter().filter(|s| s.level == 0).count() + 1;
                    while s.steps.iter().any(|s| s.name == format!("Phase {k}")) {
                        k += 1;
                    }
                    // As long as the one before.
                    let days = s.steps.last().and_then(|s| s.length(weekdays)).unwrap_or(5);
                    let new = s.add_step(&format!("Phase {k}"), today(), days, weekdays);
                    let at = s.index(new).unwrap();
                    s.assign(m, tree, at, &chosen);
                    key = Some(new);
                };
                self.edit_schedule(format!("new step with {} element(s)", fmt_n(n)), put);
                self.sequence.picked = key;
                self.sequence.scroll = true;
                (self.sequence.typed, self.sequence.length) = (None, None);
                // Everything in view, ready for the next group.
                self.doc.selected.clear();
                self.doc.focus = None;
                self.sequence.day = None;
            }
            Do::NewSchedule => {
                let name = format!("Schedule {}", shown.map_or(0, |s| s.0.len()) + 1);
                self.edit_schedules("new schedule".into(), |all| all.push(Schedule::new(&name)));
                if let Some(f) = self.sequence.files.get_mut(&self.doc.key) {
                    f.which = usize::MAX;
                }
                self.sequence.picked = None;
            }
            Do::Rename(name) if !name.trim().is_empty() => {
                self.edit_schedule("renamed the schedule".into(), |s, _, _| {
                    s.name = name.trim().into()
                });
            }
            Do::Rename(_) => {}
            Do::DeleteSchedule => {
                let which = shown.map_or(0, |s| s.1);
                self.edit_schedules("deleted a schedule".into(), |all| {
                    all.remove(which);
                });
                self.sequence.picked = None;
            }
            Do::Create => {
                let (Some(c), Some(m)) = (&self.sequence.create, self.doc.model.clone()) else {
                    return;
                };
                let (field, first, length) = (Field::parse(&c.field), c.first, c.length);
                let (key, edits) = (self.doc.key, self.doc.edits.clone());
                let gone = tools::gone(&self.doc);
                self.work(
                    "Sorting elements",
                    move |_| Ok(by_value(&m, &field, &edits, &|p| gone[p as usize])),
                    move |r| Msg::Steps(key, r.unwrap_or_default(), first, length),
                );
            }
            Do::Put(k) => {
                let what = format!("put {} element(s) in a step", fmt_n(chosen.len()));
                self.edit_schedule(what, |s, m, tree| s.assign(m, tree, k, &chosen));
                self.doc.selected.clear();
                self.doc.focus = None;
            }
            Do::Take(k) => {
                let mut n = 0;
                let set = chosen.iter().copied().collect();
                let what = "took elements out of a step".to_string();
                self.edit_schedule(what, |s, _, _| n = s.unassign(k, &set));
                if n == 0 {
                    self.status =
                        "The selected elements are not in this step themselves (perhaps through \
                         their assembly or storey)."
                            .into();
                }
            }
            Do::Select(list) => {
                let gone = tools::gone(&self.doc);
                let all: HashSet<u32> = list
                    .into_iter()
                    .filter_map(step)
                    .flat_map(|s| s.elements.to_vec())
                    .filter(|&p| !gone[p as usize])
                    .collect();
                self.doc.focus = all.iter().min().copied();
                self.status = format!("{} element(s) selected.", fmt_n(all.len()));
                self.doc.selected = all;
            }
            Do::SelectFree => {
                let gone = tools::gone(&self.doc);
                let Some(m) = self.doc.model.clone() else {
                    return;
                };
                let line = self.sequence.files.get(&self.doc.key);
                let line = line.and_then(|f| f.line.as_ref());
                let v = self.viewer.as_ref();
                let free = |&p: &u32| {
                    !gone[p as usize]
                        && line.is_none_or(|l| l.times.of(p).is_empty())
                        && v.is_some_and(|v| v.bounds_of(self.doc.key, p).is_some())
                };
                let all = 0..m.products.len() as u32;
                let all: HashSet<u32> = all.filter(free).collect();
                self.status = format!("{} element(s) with a shape are in no step.", all.len());
                self.doc.focus = all.iter().min().copied();
                self.doc.selected = all;
            }
            Do::Delete(k) => {
                let name = step(k).map_or(String::new(), |s| s.name);
                self.edit_schedule(format!("deleted “{name}”"), |s, _, _| s.remove_step(k));
                self.sequence.picked = None;
            }
            Do::Set(k, what, f) => {
                self.edit_schedule(what.into(), |s, _, _| f(&mut s.steps[k]));
            }
            Do::Move(k, first, last) => {
                let follow = self.sequence.follow;
                self.edit_schedule("changed dates".into(), |s, _, _| {
                    s.move_step(k, first, last, follow, weekdays)
                });
                self.sequence.scroll = true;
            }
        }
    }

    pub fn save_steps(&mut self, frame: &eframe::Frame) {
        let (Some((all, which)), Some(m)) = (self.shown_schedule(), &self.doc.model) else {
            return;
        };
        let Some(s) = all.get(which) else { return };
        let name = format!("{}_sequence.xlsx", tools::stem(m));
        let dir = m.path.parent();
        let Some(path) = tools::list_dialog(frame, "Export the steps as", name, dir) else {
            return;
        };
        match schedule::save_table(s, self.sequence.weekdays, &path) {
            Ok(()) => {
                self.status = format!("Exported {} step(s) to {}.", s.steps.len(), path.display())
            }
            Err(e) => self.error = Some(format!("The list was not exported:\n{e}")),
        }
    }
}

fn options(ui: &mut egui::Ui, q: &mut Sequence) {
    ui.checkbox(&mut q.weekdays, "Work on weekdays only");
    ui.checkbox(&mut q.follow, "Linked steps move along")
        .on_hover_text("When a step moves, the steps after it keep their distance");
    ui.separator();
    ui.checkbox(&mut q.look.colors, "Colour finished elements by step");
    let mut choice = |label: &str, v: &mut Show, all: &[Show]| {
        ui.horizontal(|ui| {
            ui.label(label);
            for &s in all {
                let text = match s {
                    Show::Normal => "Normal",
                    Show::Faint => "Faint",
                    Show::Hidden => "Hidden",
                };
                ui.selectable_value(v, s, text);
            }
        });
    };
    use Show::*;
    choice("Not built yet", &mut q.look.later, &[Hidden, Faint]);
    choice("In no step", &mut q.look.free, &[Normal, Faint, Hidden]);
}

fn player(ui: &mut egui::Ui, q: &mut Sequence, s: &Schedule, [a, b]: [i64; 2]) {
    let mut day = q.day.unwrap_or_default();
    let (first, last) = ((a - 1) as f64, (b + 1) as f64);
    // Days on which something starts, or is ready.
    let mut stops: Vec<i64> = s
        .steps
        .iter()
        .filter_map(|s| s.days())
        .flat_map(|[a, b]| [a, b + 1])
        .collect();
    stops.sort_unstable();
    let now = day.round() as i64;
    ui.horizontal(|ui| {
        // (The font has no such signs.) Corners in a square of 10.
        let button = |ui: &mut egui::Ui, shapes: &[&[[f32; 2]]], tip: &str| {
            let b = egui::Button::new("").min_size(egui::vec2(28.0, 20.0));
            let r = ui.add(b).on_hover_text(tip);
            let from = r.rect.center() - egui::vec2(5.0, 5.0);
            let c = ui.style().interact(&r).fg_stroke.color;
            for s in shapes {
                let corners = s.iter().map(|p| from + egui::vec2(p[0], p[1]));
                let shape = egui::Shape::convex_polygon(corners.collect(), c, egui::Stroke::NONE);
                ui.painter().add(shape);
            }
            r.clicked()
        };
        fn block(x: f32) -> [[f32; 2]; 4] {
            [[x, 0.0], [x + 3.0, 0.0], [x + 3.0, 10.0], [x, 10.0]]
        }
        if button(
            ui,
            &[&block(0.0), &[[10.0, 0.0], [10.0, 10.0], [3.5, 5.0]]],
            "The change before",
        ) {
            let to = stops.iter().rev().find(|&&d| d < now);
            day = to.map_or(first, |&d| d as f64);
            q.playing = false;
        }
        let play: &[&[[f32; 2]]] = match q.playing {
            true => &[&block(1.0), &block(6.0)],
            false => &[&[[1.0, 0.0], [10.0, 5.0], [1.0, 10.0]]],
        };
        if button(ui, play, "Play or pause") {
            q.playing = !q.playing;
            if q.playing && day >= last {
                day = first;
            }
        }
        if button(
            ui,
            &[&[[0.0, 0.0], [6.5, 5.0], [0.0, 10.0]], &block(7.0)],
            "The next change",
        ) {
            let to = stops.iter().find(|&&d| d > now);
            day = to.map_or(last, |&d| d as f64);
            q.playing = false;
        }
        ui.strong(schedule::date_text(day.round() as i64));
        let speed = q.speed.get_or_insert(1.0);
        ui.spacing_mut().slider_width = (ui.available_width() - 90.0).max(80.0);
        let slider = egui::Slider::new(&mut day, first..=last).show_value(false);
        let r = ui.add(slider);
        if r.changed() {
            day = day.round();
            q.playing = false;
        }
        ui.add(
            egui::DragValue::new(speed)
                .range(0.2..=365.0)
                .speed(0.1)
                .max_decimals(1)
                .suffix(" days/s"),
        );
    });
    q.day = Some(day);
}

/// A step in the calendar, with a line for the day that is shown.
fn bar(ui: &mut egui::Ui, span: Option<(Time, Time)>, days: [i64; 2], day: f64, c: egui::Color32) {
    let size = egui::vec2(ui.available_width(), 18.0);
    let (r, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let whole = (days[1] - days[0] + 3) as f32;
    // (From the day before the first to the day after the last.)
    let x = |t: f64| r.left() + ((t - (days[0] - 1) as f64) as f32 / whole) * r.width();
    if let Some((a, b)) = span {
        let (a, b) = (
            a.div_euclid(DAY) as f64,
            (b - 1).max(a).div_euclid(DAY) as f64,
        );
        let left = x(a);
        let bar = egui::Rect::from_min_max(
            egui::pos2(left, r.top() + 4.0),
            egui::pos2(x(b + 1.0).max(left + 2.0), r.bottom() - 4.0),
        );
        ui.painter().rect_filled(bar, 2.0, c);
    }
    let line = egui::Stroke::new(1.0, ui.visuals().strong_text_color());
    ui.painter().vline(x(day + 0.5), r.y_range(), line);
}

/// Name, dates and elements of a step.
fn details(
    ui: &mut egui::Ui,
    q: &mut Sequence,
    s: &Schedule,
    k: usize,
    selected: usize,
    idle: bool,
    act: &mut Option<Do>,
) {
    let x = &s.steps[k];
    let same = q.typed.as_ref().is_some_and(|t| t.0 == x.key);
    if !same {
        q.typed = Some((x.key, x.name.clone(), x.code.clone()));
    }
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let (_, name, code) = q.typed.as_mut().unwrap();
        let r = ui.add(egui::TextEdit::singleline(code).desired_width(30.0));
        if r.lost_focus() && *code != x.code {
            let new = code.trim().to_string();
            *act = Some(Do::Set(k, "changed a number", Box::new(|s| s.code = new)));
        }
        let mut typing = r.has_focus();
        let r = ui.add(egui::TextEdit::singleline(name).desired_width(170.0));
        if r.lost_focus() && *name != x.name && !name.trim().is_empty() {
            let new = name.trim().to_string();
            *act = Some(Do::Set(k, "renamed a step", Box::new(|s| s.name = new)));
        }
        typing |= r.has_focus() || act.is_some();
        // Otherwise show what is there, also after an undo.
        if !typing {
            q.typed = None;
        }
        let kinds = [(Kind::Build, "Build"), (Kind::Remove, "Remove")];
        let now = kinds
            .iter()
            .find(|t| t.0 == x.kind)
            .map_or("Other", |t| t.1);
        egui::ComboBox::from_id_salt("kind")
            .width(70.0)
            .selected_text(now)
            .show_ui(ui, |ui| {
                for (kind, text) in kinds {
                    if ui.selectable_label(x.kind == kind, text).clicked() && x.kind != kind {
                        let set = Box::new(move |s: &mut Step| s.kind = kind);
                        *act = Some(Do::Set(k, "changed a step", set));
                    }
                }
            });
        let [first, _] = x.days().unwrap_or([today(); 2]);
        let mut start = first;
        let end = |start: i64, n: i64| schedule::add_days(start, n - 1, q.weekdays);
        let length = x.length(q.weekdays).unwrap_or(1);
        if date_button(ui, &format!("start {}", x.key), &mut start) {
            *act = Some(Do::Move(k, start, end(start, length)));
        }
        let mut n = q.length.filter(|l| l.0 == x.key).map_or(length, |l| l.1);
        let unit = if n == 1 { " day" } else { " days" };
        let r = ui.add(
            egui::DragValue::new(&mut n)
                .range(1..=10_000)
                .speed(0.1)
                .suffix(unit),
        );
        if r.changed() {
            q.length = Some((x.key, n));
        }
        if (r.drag_stopped() || r.lost_focus()) && q.length.is_some() {
            q.length = None;
            if n != length {
                *act = Some(Do::Move(k, first, end(first, n)));
            }
        }
        let after = match x.after.as_slice() {
            [] => "After: none".to_string(),
            [a] => {
                let name = s.index(*a).map_or("", |k| &s.steps[k].name);
                let short: String = name.chars().take(16).collect();
                format!("After: {short}")
            }
            l => format!("After: {} steps", l.len()),
        };
        use egui::containers::menu::{MenuButton, MenuConfig};
        let stay = MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        MenuButton::new(after).config(stay).ui(ui, |ui| {
            ui.weak("Steps that must be ready before this one");
            egui::ScrollArea::vertical()
                .max_height(260.0)
                .show(ui, |ui| {
                    for o in s.steps.iter().filter(|o| o.key != x.key) {
                        let mut on = x.after.contains(&o.key);
                        // (No circles.)
                        let ok = on || !s.depends(o.key, x.key);
                        let r = ui.add_enabled(ok, egui::Checkbox::new(&mut on, &o.name));
                        if r.changed() {
                            let key = o.key;
                            let set = Box::new(move |s: &mut Step| {
                                s.after.retain(|&a| a != key);
                                if on {
                                    s.after.push(key);
                                    s.after.sort_unstable();
                                }
                            });
                            *act = Some(Do::Set(k, "changed the order", set));
                        }
                    }
                });
        });
    });
    ui.horizontal(|ui| {
        let some = idle && selected > 0;
        let n = fmt_n(selected);
        let b = egui::Button::new(format!("Put selected here ({n})"));
        if ui
            .add_enabled(some, b)
            .on_hover_text("They leave the step they are in now")
            .clicked()
        {
            *act = Some(Do::Put(k));
        }
        if ui
            .add_enabled(some, egui::Button::new("Take selected out"))
            .clicked()
        {
            *act = Some(Do::Take(k));
        }
        if ui
            .button("Select its elements")
            .on_hover_text("With those of the steps in it")
            .clicked()
        {
            *act = Some(Do::Select((k..s.end_of(k)).collect()));
        }
        if ui
            .add_enabled(idle, egui::Button::new("Delete step"))
            .clicked()
        {
            *act = Some(Do::Delete(k));
        }
    });
}
