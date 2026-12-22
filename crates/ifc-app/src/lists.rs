//! The table of elements: its columns, groups with totals, and Excel and CSV files.

use super::*;
use ifc_core::quantity::Quantity;
use ifc_core::sheet::{self, Changes, Sheet};
use ifc_core::table::{self, number_text, Cells, Column as Col, Groups, Measure};

/// Columns whose values are always at hand.
const DIRECT: &[&str] = &["Class", "Name", "Tag", "Container", "GlobalId"];
/// Marks a row that is a group (its number follows).
const GROUP: u32 = 1 << 31;

/// Columns and groups of the table, the same for all files.
pub struct Layout {
    pub columns: Vec<String>,
    pub by: Vec<String>,
    /// The window to change them is open.
    pub open: bool,
    only_selected: bool,
    pub want_export: bool,
    pub want_import: bool,
}

impl Layout {
    pub fn load() -> Layout {
        let lines = |name: &str| -> Option<Vec<String>> {
            let text = std::fs::read_to_string(setting_path(name)?).ok()?;
            let titles = text.lines().filter(|l| !l.trim().is_empty());
            Some(titles.map(|l| Col::parse(l).title()).collect())
        };
        Layout {
            columns: lines("columns")
                .filter(|c| !c.is_empty())
                .unwrap_or_else(Layout::usual),
            by: lines("groups").unwrap_or_default(),
            open: false,
            only_selected: false,
            want_export: false,
            want_import: false,
        }
    }

    fn usual() -> Vec<String> {
        DIRECT.iter().map(|s| s.to_string()).collect()
    }

    fn save(&self) {
        for (name, list) in [("columns", &self.columns), ("groups", &self.by)] {
            let Some(path) = setting_path(name) else {
                return;
            };
            let res = std::fs::create_dir_all(path.parent().unwrap_or(&path))
                .and_then(|_| std::fs::write(&path, list.join("\n")));
            if let Err(e) = res {
                log(&format!("could not save the {name} of the table: {e}"));
            }
        }
    }
}

/// What the table of one file shows.
#[derive(Default)]
pub struct Rows {
    /// Per product. None: the shapes are not ready.
    pub quantities: Option<Arc<Vec<Quantity>>>,
    /// Column title → state of the edits, and the values.
    cells: HashMap<String, (u64, Arc<Cells>)>,
    loading: bool,
    /// The groups have to be made again.
    pub dirty: bool,
    groups: Option<Groups>,
    /// Per group: tells it apart, also after the groups are made again.
    keys: Vec<u64>,
    open: HashSet<u64>,
    /// Products and groups, as shown.
    rows: Vec<u32>,
    /// Of the selection: the state it is for, and sums with the number of known values.
    totals: Option<((u64, usize), [(f64, usize); 4])>,
}

impl Rows {
    fn flatten(&mut self) {
        self.rows.clear();
        let Some(g) = &self.groups else { return };
        let mut i = 0;
        while let Some(x) = g.groups.get(i) {
            self.rows.push(GROUP | i as u32);
            if !self.open.contains(&self.keys[i]) {
                i = x.next;
                continue;
            }
            if x.next == i + 1 {
                self.rows.extend(&g.order[x.from..x.to]);
            }
            i += 1;
        }
    }
}

/// An imported table, waiting for a yes.
pub struct Import {
    path: PathBuf,
    sheet: Arc<Sheet>,
    clear: bool,
    /// For this state of the edits and `clear`.
    result: Option<(u64, bool, Changes)>,
    apply: bool,
}

/// Never different after an edit.
fn lasting(title: &str) -> bool {
    matches!(title, "Class" | "GlobalId" | "Storey" | "Container")
        || matches!(Col::parse(title), Col::Shape(_))
}

/// A menu with attributes, calculated quantities and properties: returns the chosen one.
pub fn field_menu(
    ui: &mut egui::Ui,
    label: &str,
    names: &[String],
    shapes: bool,
) -> Option<String> {
    let mut chosen = None;
    // (A click in the search box must not close the menu.)
    use egui::containers::menu::{MenuButton, MenuConfig};
    let config = MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    MenuButton::new(label).config(config).ui(ui, |ui| {
        ui.set_min_width(340.0);
        ui.set_max_width(480.0);
        ui.set_max_height(420.0);
        let id = ui.scope_id().with("property search");
        let mut q: String = ui.data(|d| d.get_temp(id)).unwrap_or_default();
        let search = egui::TextEdit::singleline(&mut q).hint_text("Search");
        let r = ui.add(search.desired_width(f32::INFINITY));
        if ui.memory(|m| m.focused().is_none()) {
            r.request_focus();
        }
        ui.data_mut(|d| d.insert_temp(id, q.clone()));
        let q = q.to_lowercase();
        egui::ScrollArea::vertical().show(ui, |ui| {
            let own = ifc_core::query::ATTRIBUTES.iter().copied();
            let own = own.filter(|a| *a != "Anything").map(String::from);
            let shape = Measure::ALL.into_iter().filter(|_| shapes);
            let shape = shape.map(|m| Col::Shape(m).title());
            let all = shape.chain(own).chain(names.iter().cloned());
            let fits = all.filter(|s| s.to_lowercase().contains(&q));
            for s in fits.take(500) {
                if ui.button(&s).clicked() {
                    chosen = Some(s);
                    ui.data_mut(|d| d.remove::<String>(id));
                    ui.close();
                }
            }
        });
    });
    chosen
}

impl App {
    /// Something that the table shows changed: which columns, or how it is grouped.
    fn layout_changed(&mut self) {
        self.layout.save();
        self.doc.rows.dirty = true;
        for d in &mut self.others {
            d.rows.dirty = true;
        }
    }

    /// Gets the values of the columns, in the background.
    fn load_cells(&mut self) {
        let Some(m) = self.doc.model.clone() else {
            return;
        };
        let rows = &mut self.doc.rows;
        if rows.loading {
            return;
        }
        let generation = self.doc.generation;
        let shown = self.layout.columns.iter();
        let shown = shown.filter(|c| !DIRECT.contains(&c.as_str()));
        let mut missing: Vec<String> = Vec::new();
        for c in shown.chain(&self.layout.by) {
            let ready = match rows.cells.get(c) {
                Some((g, _)) => *g == generation || lasting(c),
                None => false,
            };
            let shape = matches!(Col::parse(c), Col::Shape(_));
            if !ready && !(shape && rows.quantities.is_none()) && !missing.contains(c) {
                missing.push(c.clone());
            }
        }
        if missing.is_empty() {
            return;
        }
        rows.loading = true;
        let quantities = rows.quantities.clone().unwrap_or_default();
        let edits = self.doc.edits.clone();
        let (tx, ctx, key) = (self.tx.clone(), self.ctx.clone(), self.doc.key);
        std::thread::spawn(move || {
            let of = |c: String| {
                let cells = table::cells(&m, &Col::parse(&c), &edits, &quantities);
                (c, Arc::new(cells))
            };
            let cells = missing.into_iter().map(of).collect();
            tx.send(Msg::Cells(key, generation, cells)).ok();
            ctx.request_repaint();
        });
    }

    pub fn cells_ready(&mut self, key: u64, generation: u64, cells: Vec<(String, Arc<Cells>)>) {
        if let Some(d) = self.doc_mut(key) {
            d.rows.loading = false;
            d.rows.dirty = true;
            for (c, v) in cells {
                d.rows.cells.insert(c, (generation, v));
            }
        }
    }

    /// Makes the groups again if needed. False: the values are not there yet.
    fn regroup(&mut self) -> bool {
        let rows = &mut self.doc.rows;
        if self.layout.by.is_empty() {
            rows.groups = None;
            return true;
        }
        if !rows.dirty {
            return rows.groups.is_some();
        }
        let by: Option<Vec<&Cells>> = self
            .layout
            .by
            .iter()
            .map(|c| rows.cells.get(c).map(|c| &*c.1))
            .collect();
        let Some(by) = by else {
            return rows.groups.is_some();
        };
        let none = Cells {
            texts: Vec::new(),
            of: Vec::new(),
            numbers: Vec::new(),
        };
        let columns = self.layout.columns.iter();
        let columns: Vec<&Cells> = columns
            .map(|c| rows.cells.get(c).map_or(&none, |c| &*c.1))
            .collect();
        let g = table::group(&self.doc.filtered, &by, &columns);
        // The way to a group tells it apart.
        let mut way: Vec<u64> = Vec::new();
        rows.keys.clear();
        for x in &g.groups {
            use std::hash::{Hash, Hasher};
            way.truncate(x.level);
            let mut h = std::hash::DefaultHasher::new();
            (&way, &self.layout.by[..=x.level], &x.name).hash(&mut h);
            way.push(h.finish());
            rows.keys.push(h.finish());
        }
        rows.groups = Some(g);
        rows.dirty = false;
        rows.flatten();
        self.doc.anchor = None;
        true
    }

    /// Scrolls the table to an element, and opens the groups it is in.
    pub fn scroll_to(&mut self, product: u32) {
        let rows = &mut self.doc.rows;
        let grouped = !self.layout.by.is_empty();
        let list = match &rows.groups {
            Some(g) if grouped => {
                let Some(at) = g.order.iter().position(|&p| p == product) else {
                    return;
                };
                let around = |x: &table::Group| x.from <= at && at < x.to;
                let keys = g.groups.iter().zip(&rows.keys);
                let mut new = false;
                for (_, k) in keys.filter(|(x, _)| around(x)) {
                    new |= rows.open.insert(*k);
                }
                if new {
                    rows.flatten();
                    self.doc.anchor = None;
                }
                &rows.rows
            }
            _ => &self.doc.filtered,
        };
        self.doc.scroll_to = list.iter().position(|&x| x == product);
    }

    /// Length, area, volume and weight of the selected elements.
    fn totals(&mut self, ui: &mut egui::Ui) {
        let rows = &mut self.doc.rows;
        let n = self.doc.selected.len();
        let Some(q) = rows.quantities.as_ref().filter(|_| n > 0) else {
            return;
        };
        let state = (self.doc.state_sig.0, n);
        if rows.totals.is_none_or(|(s, _)| s != state) {
            let zero = [(0.0, 0); 4];
            let selected: Vec<u32> = self.doc.selected.iter().copied().collect();
            let sum = selected
                .par_chunks(4096)
                .map(|l| {
                    let mut t = zero;
                    for &p in l {
                        for (t, m) in t.iter_mut().zip(Measure::ALL) {
                            let v = m.of(&q[p as usize]);
                            if !v.is_nan() {
                                *t = (t.0 + v, t.1 + 1);
                            }
                        }
                    }
                    t
                })
                .reduce(
                    || zero,
                    |a, b| std::array::from_fn(|k| (a[k].0 + b[k].0, a[k].1 + b[k].1)),
                );
            rows.totals = Some((state, sum));
        }
        let Some((_, sums)) = rows.totals else { return };
        ui.separator();
        let mut parts = Vec::new();
        let mut about = String::from(
            "Totals of the selected elements, calculated from their 3D shapes (holes are taken \
             off).\nLength: the longest side of each. Area: the whole surface. Weight: volume × \
             density of the material.",
        );
        for (m, (sum, known)) in Measure::ALL.into_iter().zip(sums) {
            if known == 0 {
                continue;
            }
            parts.push(format!("{} {}", spaced(sum, 2), m.unit()));
            if known < n {
                let name = m.name().trim_start_matches("3D ");
                about += &format!("\nNo {name} for {} of them.", fmt_n(n - known));
            }
        }
        if !parts.is_empty() {
            ui.label(egui::RichText::new(format!("Selected: {}", parts.join(" · "))).strong())
                .on_hover_text(about);
        }
    }

    pub fn table(&mut self, ui: &mut egui::Ui) {
        let Some(m) = self.doc.model.clone() else {
            ui.centered_and_justified(|ui| {
                ui.label(
                    egui::RichText::new("Open an IFC file (Ctrl+O) or drop it here").size(18.0),
                );
            });
            return;
        };
        self.load_cells();
        let grouped = !self.layout.by.is_empty();
        let ready = self.regroup();
        ui.horizontal_wrapped(|ui| {
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.doc.search)
                    .hint_text("Search name, tag, GlobalId or class")
                    .desired_width(260.0),
            );
            if r.changed() {
                self.doc.filter_dirty = true;
            }
            if !self.doc.search.is_empty() && ui.small_button("x").clicked() {
                self.doc.search.clear();
                self.doc.filter_dirty = true;
            }
            if ui
                .button("Columns and groups…")
                .on_hover_text(
                    "Choose what the table shows, group it by properties, and see totals",
                )
                .clicked()
            {
                self.layout.open = !self.layout.open;
            }
            let idle = self.busy.is_none();
            if ui
                .add_enabled(idle, egui::Button::new("Export…"))
                .on_hover_text("Save this table for Excel (.xlsx) or as CSV")
                .clicked()
            {
                self.layout.want_export = true;
            }
            if ui
                .add_enabled(idle, egui::Button::new("Import…"))
                .on_hover_text(
                    "Take over names, tags and properties that you changed in an exported table",
                )
                .clicked()
            {
                self.layout.want_import = true;
            }
            ui.label(format!(
                "{} shown · {} selected",
                fmt_n(self.doc.filtered.len()),
                fmt_n(self.doc.selected.len())
            ));
            self.totals(ui);
            let mut clear = false;
            if let Some((desc, _)) = &self.doc.data_filter {
                ui.separator();
                ui.label(
                    egui::RichText::new(format!("Only: {desc}"))
                        .color(egui::Color32::from_rgb(120, 180, 255)),
                );
                clear = ui
                    .small_button("x")
                    .on_hover_text("Remove this filter")
                    .clicked();
            }
            if clear {
                self.doc.data_filter = None;
                self.doc.filter_dirty = true;
                self.touch_3d();
            }
        });
        ui.separator();
        if grouped && !ready {
            ui.weak("Making the groups…");
            return;
        }
        egui::ScrollArea::horizontal()
            .id_salt("table across")
            .auto_shrink(false)
            .show(ui, |ui| self.table_rows(ui, &m, grouped));
    }

    fn table_rows(&mut self, ui: &mut egui::Ui, m: &Model, grouped: bool) {
        /// What was clicked in the title of a column.
        enum Title {
            Group(String),
            Remove(usize),
        }
        let mut clicked: Option<(usize, u32)> = None;
        let mut toggled: Option<u32> = None;
        let mut title: Option<Title> = None;
        let columns = &self.layout.columns;
        let rows = &self.doc.rows;
        let mut table = TableBuilder::new(ui)
            .id_salt((columns, grouped))
            .auto_shrink(false)
            .striped(true)
            .resizable(true)
            .sense(egui::Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center));
        if grouped {
            table = table.column(Column::initial(280.0).at_least(80.0).clip(true));
        }
        for (k, c) in columns.iter().enumerate() {
            let width = match c.as_str() {
                "Name" => 260.0,
                "Container" | "GlobalId" => 170.0,
                "Tag" => 110.0,
                _ => 140.0,
            };
            let last = k + 1 == columns.len();
            let c = if last && !grouped {
                Column::remainder().at_least(100.0)
            } else {
                Column::initial(width).at_least(40.0)
            };
            table = table.column(c.clip(true));
        }
        if let Some(r) = self.doc.scroll_to.take() {
            table = table.scroll_to_row(r, Some(egui::Align::Center));
        }
        let list = if grouped {
            &rows.rows
        } else {
            &self.doc.filtered
        };
        let cells: Vec<Option<&Cells>> = columns
            .iter()
            .map(|c| rows.cells.get(c).map(|c| &*c.1))
            .collect();
        let selected = &self.doc.selected;
        table
            .header(22.0, |mut h| {
                if grouped {
                    h.col(|ui| {
                        ui.strong(self.layout.by.join(" / "));
                    });
                }
                for (k, c) in columns.iter().enumerate() {
                    let (_, r) = h.col(|ui| {
                        ui.add(egui::Label::new(egui::RichText::new(c).strong()).truncate());
                    });
                    r.context_menu(|ui| {
                        if ui.button("Group by this").clicked() {
                            title = Some(Title::Group(c.clone()));
                            ui.close();
                        }
                        let more = columns.len() > 1;
                        if ui
                            .add_enabled(more, egui::Button::new("Remove this column"))
                            .clicked()
                        {
                            title = Some(Title::Remove(k));
                            ui.close();
                        }
                    });
                }
            })
            .body(|body| {
                body.rows(20.0, list.len(), |mut row| {
                    let ri = row.index();
                    let pi = list[ri];
                    let label = |ui: &mut egui::Ui, text: egui::RichText| {
                        ui.add(egui::Label::new(text).truncate().selectable(false))
                    };
                    let right = egui::Layout::right_to_left(egui::Align::Center);
                    if let (true, Some(g)) = (pi & GROUP != 0, &rows.groups) {
                        let i = (pi & !GROUP) as usize;
                        let x = &g.groups[i];
                        let n = x.to - x.from;
                        let inside = &g.order[x.from..x.to];
                        row.set_selected(
                            n <= selected.len() && inside.iter().all(|p| selected.contains(p)),
                        );
                        row.col(|ui| {
                            ui.add_space(x.level as f32 * 16.0);
                            let open = rows.open.contains(&rows.keys[i]);
                            if arrow(ui, open).clicked() {
                                toggled = Some(i as u32);
                            }
                            let text = format!("{}  ({})", x.name, fmt_n(n));
                            label(ui, egui::RichText::new(text).strong());
                        });
                        for (c, sum) in columns.iter().zip(&x.sums) {
                            row.col(|ui| {
                                let Some((sum, known @ 1..)) = *sum else {
                                    return;
                                };
                                ui.with_layout(right, |ui| {
                                    let text = egui::RichText::new(spaced(sum, 2)).strong();
                                    let r = label(ui, text);
                                    let mut about = format!("Total of {c}");
                                    if known < n {
                                        let none = fmt_n(n - known);
                                        about += &format!("; {none} have no value");
                                    }
                                    r.on_hover_text(about);
                                });
                            });
                        }
                    } else {
                        let p = &m.products[pi as usize];
                        row.set_selected(selected.contains(&pi));
                        if grouped {
                            row.col(|_| {});
                        }
                        for (c, cells) in columns.iter().zip(&cells) {
                            let text = match c.as_str() {
                                "Class" => m.class_name(p.class).to_string(),
                                "Name" | "Tag" => self.display_attr(m, pi, c),
                                "Container" if p.container == NONE => String::new(),
                                "Container" => m.spatial[p.container as usize].name.clone(),
                                "GlobalId" => p.guid.to_string(),
                                _ => cells.map_or("…", |c| c.text(pi)).to_string(),
                            };
                            let number = cells.is_some_and(|c| c.adds_up());
                            row.col(|ui| {
                                if number {
                                    ui.with_layout(right, |ui| label(ui, text.into()));
                                } else {
                                    label(ui, text.into());
                                }
                            });
                        }
                    }
                    if row.response().clicked() {
                        clicked = Some((ri, pi));
                    }
                });
            });
        match title {
            Some(Title::Group(c)) => {
                if !self.layout.by.contains(&c) {
                    self.layout.by.push(c);
                }
                self.layout_changed();
            }
            Some(Title::Remove(k)) => {
                self.layout.columns.remove(k);
                self.layout_changed();
            }
            None => {}
        }
        if let Some(i) = toggled {
            let rows = &mut self.doc.rows;
            let key = rows.keys[i as usize];
            if !rows.open.remove(&key) {
                rows.open.insert(key);
            }
            rows.flatten();
            self.doc.anchor = None;
        } else if let Some((ri, pi)) = clicked {
            let mods = ui.input(|i| i.modifiers);
            self.click_row(ri, pi, mods, grouped);
        }
    }

    fn click_row(&mut self, ri: usize, pi: u32, mods: egui::Modifiers, grouped: bool) {
        let rows = &self.doc.rows;
        let list = if grouped {
            &rows.rows
        } else {
            &self.doc.filtered
        };
        if let (true, Some(g)) = (pi & GROUP != 0, &rows.groups) {
            // A group: all its elements.
            let x = &g.groups[(pi & !GROUP) as usize];
            let inside = &g.order[x.from..x.to];
            let selected = &mut self.doc.selected;
            if !mods.command && !mods.shift {
                selected.clear();
            }
            if mods.command && inside.iter().all(|p| selected.contains(p)) {
                for p in inside {
                    selected.remove(p);
                }
            } else {
                selected.extend(inside);
            }
            if self.doc.focus.is_none_or(|f| !selected.contains(&f)) {
                let first = inside.first().copied();
                self.doc.focus = first.filter(|f| selected.contains(f));
                if self.doc.focus.is_none() {
                    self.doc.focus = selected.iter().next().copied();
                }
            }
            self.doc.anchor = Some(ri);
        } else if mods.shift {
            let a = self.doc.anchor.unwrap_or(ri);
            let (lo, hi) = if a <= ri { (a, ri) } else { (ri, a) };
            if !mods.command {
                self.doc.selected.clear();
            }
            let hi = hi.min(list.len() - 1);
            let range = list[lo.min(hi)..=hi].iter().copied();
            self.doc.selected.extend(range.filter(|p| p & GROUP == 0));
            self.doc.focus = Some(pi);
        } else if mods.command {
            if self.doc.selected.remove(&pi) {
                // Unselected: show another selected element, if any.
                if self.doc.focus == Some(pi) {
                    self.doc.focus = self.doc.selected.iter().next().copied();
                }
            } else {
                self.doc.selected.insert(pi);
                self.doc.focus = Some(pi);
            }
            self.doc.anchor = Some(ri);
        } else {
            self.doc.selected.clear();
            self.doc.selected.insert(pi);
            self.doc.anchor = Some(ri);
            self.doc.focus = Some(pi);
        }
    }

    /// The window to choose columns and groups.
    pub fn layout_window(&mut self, ctx: &egui::Context) {
        if !self.layout.open || self.doc.model.is_none() {
            return;
        }
        self.load_find_names();
        let names = self.doc.find_names.clone().unwrap_or_default();
        let mut open = true;
        let mut changed = false;
        // A list with buttons to move and remove; `min`: how many must stay.
        fn list(ui: &mut egui::Ui, id: &str, l: &mut Vec<String>, min: usize) -> bool {
            let (mut up, mut out) = (None, None);
            let more = l.len() > min;
            egui::ScrollArea::vertical()
                .id_salt(id)
                .max_height(190.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (k, c) in l.iter().enumerate() {
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(k > 0, egui::Button::new("Up").small())
                                .on_hover_text("Move up")
                                .clicked()
                            {
                                up = Some(k);
                            }
                            if ui
                                .add_enabled(more, egui::Button::new("x").small())
                                .on_hover_text("Remove")
                                .clicked()
                            {
                                out = Some(k);
                            }
                            ui.add(egui::Label::new(c).truncate());
                        });
                    }
                });
            if let Some(k) = up {
                l.swap(k - 1, k);
            }
            if let Some(k) = out {
                l.remove(k);
            }
            up.is_some() || out.is_some()
        }
        egui::Window::new("Columns and groups")
            .open(&mut open)
            .default_width(380.0)
            .default_pos([300.0, 120.0])
            .show(ctx, |ui| {
                let l = &mut self.layout;
                ui.strong("Columns");
                changed |= list(ui, "columns", &mut l.columns, 1);
                ui.horizontal(|ui| {
                    if let Some(c) = field_menu(ui, "Add column…", &names, true) {
                        let c = Col::parse(&c).title();
                        if !l.columns.contains(&c) {
                            l.columns.push(c);
                            changed = true;
                        }
                    }
                    if ui
                        .button("Add quantities")
                        .on_hover_text("Length, area, volume and weight, from the 3D shapes")
                        .clicked()
                    {
                        for m in Measure::ALL {
                            let c = Col::Shape(m).title();
                            if !l.columns.contains(&c) {
                                l.columns.push(c);
                                changed = true;
                            }
                        }
                    }
                    if ui.button("Reset").clicked() {
                        l.columns = Layout::usual();
                        l.by.clear();
                        changed = true;
                    }
                });
                ui.separator();
                ui.strong("Group by");
                if l.by.is_empty() {
                    ui.weak("Nothing: the table lists the elements.");
                }
                changed |= list(ui, "groups", &mut l.by, 0);
                ui.horizontal(|ui| {
                    if let Some(c) = field_menu(ui, "Add group…", &names, true) {
                        let c = Col::parse(&c).title();
                        if !l.by.contains(&c) {
                            l.by.push(c);
                            changed = true;
                        }
                    }
                });
                ui.separator();
                ui.weak(
                    "Columns with numbers show their total in each group. Click a group to select \
                     its elements.",
                );
                if !self.doc.selected.is_empty() {
                    ui.checkbox(&mut l.only_selected, "Export only the selected elements");
                }
            });
        self.layout.open = open;
        if changed {
            self.layout_changed();
        }
    }

    pub fn export(&mut self, frame: &eframe::Frame) {
        let Some(m) = self.doc.model.clone() else {
            return;
        };
        let columns: Vec<Col> = self.layout.columns.iter().map(|c| Col::parse(c)).collect();
        let by: Vec<Col> = self.layout.by.iter().map(|c| Col::parse(c)).collect();
        let quantities = self.doc.rows.quantities.clone();
        let mut all = columns.iter().chain(&by);
        if quantities.is_none() && all.any(|c| matches!(c, Col::Shape(_))) {
            self.status = "The 3D shapes are not ready yet: export again in a moment.".into();
            return;
        }
        let selected = &self.doc.selected;
        let only = self.layout.only_selected && !selected.is_empty();
        let products: Vec<u32> = if only {
            let mut l: Vec<u32> = selected.iter().copied().collect();
            l.sort_unstable();
            l
        } else {
            self.doc.filtered.clone()
        };
        let stem = m.path.file_stem().unwrap_or_default().to_string_lossy();
        let mut dialog = rfd::FileDialog::new()
            .set_parent(frame)
            .set_title("Export the table as")
            .add_filter("Excel", &["xlsx"])
            .add_filter("CSV", &["csv"])
            .set_file_name(format!("{stem}.xlsx"));
        if let Some(dir) = m.path.parent() {
            dialog = dialog.set_directory(dir);
        }
        let Some(mut path) = dialog.save_file() else {
            return;
        };
        let known = path
            .extension()
            .is_some_and(|e| ["xlsx", "csv"].iter().any(|x| e.eq_ignore_ascii_case(x)));
        if !known {
            let mut name = path.file_name().unwrap_or_default().to_os_string();
            name.push(".xlsx");
            path.set_file_name(name);
        }
        self.busy = Some(("Exporting".into(), 0.5));
        let edits = self.doc.edits.clone();
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let run = || -> Result<String, String> {
                let q = quantities.unwrap_or_default();
                let cells = |c: &Col| table::cells(&m, c, &edits, &q);
                let data: Vec<Cells> = columns.iter().map(cells).collect();
                let by_data: Vec<Cells> = by.iter().map(cells).collect();
                let groups = (!by.is_empty()).then(|| {
                    let by: Vec<&Cells> = by_data.iter().collect();
                    table::group(&products, &by, &data.iter().collect::<Vec<_>>())
                });
                let t = sheet::Table {
                    columns: columns.into_iter().zip(&data).collect(),
                    products: &products,
                    groups: groups.as_ref().map(|g| (by, g)),
                };
                let notes = sheet::export(&m, &t, &path)?;
                let n = fmt_n(products.len());
                let mut s = format!("Exported {n} elements to {}.", path.display());
                for x in notes {
                    s += " ";
                    s += &x;
                }
                Ok(s)
            };
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
            let res = res.unwrap_or_else(|e| Err(format!("internal error: {}", panic_text(&e))));
            tx.send(Msg::Exported(res)).ok();
            ctx.request_repaint();
        });
    }

    pub fn pick_import(&mut self, frame: &eframe::Frame) {
        let Some(m) = self.doc.model.clone() else {
            return;
        };
        let mut dialog = rfd::FileDialog::new()
            .set_parent(frame)
            .set_title("Import a table with a GlobalId column")
            .add_filter(
                "Tables",
                &["xlsx", "xlsm", "xlsb", "xls", "ods", "csv", "txt"],
            );
        if let Some(dir) = m.path.parent() {
            dialog = dialog.set_directory(dir);
        }
        let Some(path) = dialog.pick_file() else {
            return;
        };
        self.busy = Some(("Reading the table".into(), 0.5));
        let (tx, ctx, key) = (self.tx.clone(), self.ctx.clone(), self.doc.key);
        std::thread::spawn(move || {
            let run = || sheet::read(&path);
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
            let res = res.unwrap_or_else(|e| Err(format!("internal error: {}", panic_text(&e))));
            tx.send(Msg::Sheet(key, path, res)).ok();
            ctx.request_repaint();
        });
    }

    pub fn sheet_ready(&mut self, key: u64, path: PathBuf, res: Result<Sheet, String>) {
        self.busy = None;
        match res {
            Ok(s) if key == self.doc.key => {
                self.import = Some(Import {
                    path,
                    sheet: Arc::new(s),
                    clear: false,
                    result: None,
                    apply: false,
                })
            }
            Ok(_) => {}
            Err(e) => self.error = Some(format!("The table could not be read:\n{e}")),
        }
    }

    pub fn changes_ready(&mut self, key: u64, generation: u64, clear: bool, c: Changes) {
        self.busy = None;
        if let Some(d) = self.import.as_mut().filter(|_| key == self.doc.key) {
            d.result = Some((generation, clear, c));
        }
    }

    /// Compares the table with the model, unless that is done already.
    fn compare(&mut self) {
        let (Some(d), Some(m)) = (&self.import, self.doc.model.clone()) else {
            return;
        };
        let generation = self.doc.generation;
        let done = |r: &(u64, bool, Changes)| r.0 == generation && r.1 == d.clear;
        if self.busy.is_some() || d.result.as_ref().is_some_and(done) {
            return;
        }
        let (sheet, clear) = (d.sheet.clone(), d.clear);
        let edits = self.doc.edits.clone();
        let deleted = self.doc.user_deleted.clone();
        self.busy = Some(("Comparing the table with the model".into(), 0.5));
        let (tx, ctx, key) = (self.tx.clone(), self.ctx.clone(), self.doc.key);
        std::thread::spawn(move || {
            let gone = |r: u32| deleted.contains(&r);
            let c = sheet::changes(&m, &sheet, &edits, &gone, clear);
            tx.send(Msg::Changes(key, generation, clear, c)).ok();
            ctx.request_repaint();
        });
    }

    pub fn import_window(&mut self, ctx: &egui::Context) {
        self.compare();
        let current = self.doc.generation;
        let Some(d) = &mut self.import else { return };
        let (mut open, mut cancel) = (true, false);
        egui::Window::new("Import table")
            .open(&mut open)
            .collapsible(false)
            .default_width(620.0)
            .default_pos([300.0, 120.0])
            .show(ctx, |ui| {
                ui.monospace(d.path.display().to_string());
                ui.checkbox(&mut d.clear, "Empty cells remove the value")
                    .on_hover_text("Otherwise an empty cell means: leave it as it is");
                let clear = d.clear;
                let result = d.result.as_ref();
                let result = result.filter(|r| r.0 == current && r.1 == clear);
                let Some((_, _, c)) = result else {
                    ui.weak("Comparing the table with the model…");
                    return;
                };
                ui.label(format!(
                    "{} elements in the table, {} of them change.",
                    fmt_n(c.rows),
                    fmt_n(c.elements)
                ));
                if c.unknown > 0 {
                    let n = fmt_n(c.unknown);
                    ui.label(format!(
                        "{n} rows left out: their GlobalId is not in the model."
                    ));
                }
                if c.repeated > 0 {
                    let n = fmt_n(c.repeated);
                    ui.label(format!(
                        "{n} rows left out: their GlobalId occurs more than once."
                    ));
                }
                ui.separator();
                egui::ScrollArea::both().max_height(320.0).show(ui, |ui| {
                    egui::Grid::new("changes")
                        .striped(true)
                        .num_columns(5)
                        .show(ui, |ui| {
                            for t in [
                                "Column", "Changed", "Added", "Emptied", "Left out", "Example",
                            ] {
                                ui.strong(t);
                            }
                            ui.end_row();
                            for x in &c.columns {
                                ui.label(&x.title);
                                for n in [x.changed, x.added, x.emptied, x.skipped] {
                                    ui.label(if n > 0 { fmt_n(n) } else { "-".into() });
                                }
                                let mut text = String::new();
                                if let Some([_, old, new]) = &x.example {
                                    text = format!("“{old}” to “{new}”");
                                }
                                if !x.note.is_empty() {
                                    text += &format!("  Left out: {}", x.note);
                                }
                                ui.label(text);
                                ui.end_row();
                            }
                        });
                });
                if c.columns.is_empty() {
                    ui.label("The table has the same values as the model: nothing to change.");
                }
                ui.weak(
                    "Class, Material, Storey, Container and the 3D quantities are only for \
                     reading. Nothing is written until you save, and Undo takes everything back.",
                );
                ui.horizontal(|ui| {
                    let any = !c.edits.is_empty();
                    if ui.add_enabled(any, egui::Button::new("Apply")).clicked() {
                        d.apply = true;
                    }
                    cancel = ui.button("Cancel").clicked();
                });
            });
        if d.apply {
            let (_, _, c) = self.import.take().and_then(|d| d.result).unwrap();
            let start = self.doc.edits.len();
            let text = format!("importing a table for {} element(s)", fmt_n(c.elements));
            self.doc.batches.push((start, c.edits.len(), text));
            self.doc.edits.extend(c.edits);
            self.status = format!(
                "The table changed {} element(s). Nothing is written until you save.",
                fmt_n(c.elements)
            );
            self.edits_changed();
        } else if !open || cancel {
            self.import = None;
        }
    }
}

/// The button that opens and closes a group.
fn arrow(ui: &mut egui::Ui, open: bool) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::click());
    let c = rect.center();
    let points = if open {
        [[-4.0, -2.5], [4.0, -2.5], [0.0, 3.5]]
    } else {
        [[-2.5, -4.0], [3.5, 0.0], [-2.5, 4.0]]
    };
    let points = points.map(|p| c + egui::Vec2::from(p)).to_vec();
    let color = ui.style().interact(&r).fg_stroke.color;
    let shape = egui::Shape::convex_polygon(points, color, egui::Stroke::NONE);
    ui.painter().add(shape);
    r
}

/// A number with commas between the thousands.
fn spaced(v: f64, digits: usize) -> String {
    let s = number_text(v, digits);
    let (whole, rest) = s.split_once('.').unwrap_or((&s, ""));
    let (sign, whole) = match whole.strip_prefix('-') {
        Some(w) => ("-", w),
        None => ("", whole),
    };
    let whole = whole.parse().map_or(whole.to_string(), fmt_n);
    let point = if rest.is_empty() { "" } else { "." };
    format!("{sign}{whole}{point}{rest}")
}
