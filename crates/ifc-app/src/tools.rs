//! The windows of the Tools menu: splitting a file, comparing versions, and finding clashes.

use super::*;
use ifc_core::clash::{self, Clash};
use ifc_core::compare::{self, Comparison, Kind};
use ifc_core::geometry::{Geometry, NO_COLOR};
use ifc_core::split::{self, Part};
use std::sync::atomic::{AtomicBool, Ordering};

/// An element that is not shown while results are.
pub const HIDE: u32 = NO_COLOR - 1;
/// An element that looks as always.
pub const KEEP: u32 = NO_COLOR - 2;

const GREEN: u32 = 0x4bb543;
const RED: u32 = 0x3c3ce6;
const YELLOW: u32 = 0x28c8f5;

pub fn color32(c: u32) -> egui::Color32 {
    egui::Color32::from_rgb(c as u8, (c >> 8) as u8, (c >> 16) as u8)
}

/// The windows, and what they found.
#[derive(Default)]
pub struct Tools {
    pub split: Option<Split>,
    pub versions: Option<Versions>,
    pub clashes: Option<Clashes>,
    pub takeoff: Option<Takeoff>,
    pub want: Option<Want>,
}

/// Writing calculated quantities.
pub struct Takeoff {
    /// Length, surface, volume and weight.
    wanted: [bool; 4],
    selected: bool,
}

/// Something that needs a file dialog, at the end of the frame.
#[derive(Clone, Copy, PartialEq)]
pub enum Want {
    SplitSelected,
    SplitAll,
    SaveVersions,
    /// As PDF, else as DXF.
    SaveDrawing(bool),
    SaveClashes,
    SaveSteps,
}

/// Saving parts of the file.
pub struct Split {
    by: String,
    /// File, state of its edits, what they are sorted by, and the parts.
    parts: Option<(u64, u64, String, Arc<Vec<Part>>)>,
}

/// Comparing two open files.
pub struct Versions {
    old: u64,
    new: u64,
    values: bool,
    /// Smaller movements don't count (mm).
    moved: f64,
    result: Option<Found<Comparison>>,
    show: [bool; 3],
    search: String,
    /// The rows that are listed, and what for.
    rows: Vec<u32>,
    rows_for: Option<([bool; 3], String)>,
    picked: Option<u32>,
}

/// A result, and the files it is about.
struct Found<T> {
    files: Vec<u64>,
    data: T,
}

/// What to check for clashes.
#[derive(Clone, PartialEq)]
enum Set {
    All,
    Selected,
    Table,
    File(u64),
    Class(String),
}

pub struct Clashes {
    a: Set,
    b: Set,
    /// In millimetres.
    tolerance: f64,
    assemblies: bool,
    /// Set to stop the check that is running.
    running: Option<Arc<AtomicBool>>,
    result: Option<Found<Vec<Clash>>>,
    /// Added to the places of the clashes, in metres.
    origin: [f64; 3],
    picked: Option<usize>,
}

impl Tools {
    /// Forgets results about a file that has fewer elements now.
    pub fn forget(&mut self, key: u64) {
        if let Some(v) = &mut self.versions {
            if v.result.as_ref().is_some_and(|r| r.files.contains(&key)) {
                v.result = None;
                v.rows.clear();
                v.picked = None;
            }
        }
        if let Some(c) = &mut self.clashes {
            if c.result.as_ref().is_some_and(|r| r.files.contains(&key)) {
                c.result = None;
                c.picked = None;
            }
        }
    }
}

/// Products of a file that are deleted.
pub fn gone(d: &Doc) -> Vec<bool> {
    let plan = d.plan.as_ref().filter(|(g, _)| *g == d.generation);
    let plan = plan.map(|(_, p)| &**p);
    let m = d.model.iter().flat_map(|m| &m.products);
    m.map(|p| hidden(&d.user_deleted, plan, p.rec)).collect()
}

pub fn list_dialog(
    frame: &eframe::Frame,
    title: &str,
    name: String,
    dir: Option<&Path>,
) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new()
        .set_parent(frame)
        .set_title(title)
        .add_filter("Excel", &["xlsx"])
        .add_filter("CSV", &["csv"])
        .set_file_name(name);
    if let Some(dir) = dir {
        dialog = dialog.set_directory(dir);
    }
    let mut path = dialog.save_file()?;
    let known = path
        .extension()
        .is_some_and(|e| ["xlsx", "csv"].iter().any(|x| e.eq_ignore_ascii_case(x)));
    if !known {
        let mut name = path.file_name().unwrap_or_default().to_os_string();
        name.push(".xlsx");
        path.set_file_name(name);
    }
    Some(path)
}

/// Place and height for a window that leaves the 3D view free.
pub fn over_table(ctx: &egui::Context) -> (egui::Pos2, f32) {
    let r = ctx.content_rect();
    let top = r.top() + r.height() * 0.59;
    (egui::pos2(r.left() + 335.0, top), r.bottom() - top - 75.0)
}

pub fn stem(m: &Model) -> String {
    let s = m.path.file_stem().unwrap_or_default();
    s.to_string_lossy().into_owned()
}

impl App {
    pub fn tools_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("Tools", |ui| {
            if explore::big_item(
                ui,
                "Split into files…",
                "Save the selection, or each storey, phase, …, as its own file",
            ) {
                self.tools.split = Some(Split {
                    by: "Storey".into(),
                    parts: None,
                });
                self.load_find_names();
            }
            if explore::big_item(
                ui,
                "Build sequence…",
                "Phases with dates; play them on a time slider",
            ) {
                self.open_sequence();
                self.load_find_names();
            }
            if explore::big_item(
                ui,
                "Compare two versions…",
                "See what was added, removed and changed",
            ) {
                self.open_versions();
            }
            if explore::big_item(
                ui,
                "Check rules…",
                "Find elements without a name, material or property; also IDS files",
            ) {
                self.close_sequence();
                self.open_checks();
            }
            if explore::big_item(
                ui,
                "3D file for other programs…",
                "glTF: for PowerPoint, Blender, web pages, games and VR",
            ) {
                self.open_gltf();
            }
            if explore::big_item(
                ui,
                "Write quantities into the file…",
                "Length, surface, volume and weight, for programs that only read them",
            ) {
                self.tools.takeoff = Some(Takeoff {
                    wanted: [true; 4],
                    selected: !self.doc.selected.is_empty(),
                });
            }
            if explore::big_item(ui, "Clash check…", "Find elements that run into each other")
                && self.tools.clashes.is_none()
            {
                self.close_sequence();
                self.tools.clashes = Some(Clashes {
                    a: Set::All,
                    b: Set::All,
                    tolerance: 1.0,
                    assemblies: false,
                    running: None,
                    result: None,
                    origin: [0.0; 3],
                    picked: None,
                });
            }
        });
    }

    pub fn tools_windows(&mut self, ctx: &egui::Context) {
        self.split_window(ctx);
        self.versions_window(ctx);
        self.clash_window(ctx);
        self.takeoff_window(ctx);
    }

    fn takeoff_window(&mut self, ctx: &egui::Context) {
        let Some(t) = &mut self.tools.takeoff else {
            return;
        };
        let n = self.doc.selected.len();
        t.selected &= n > 0;
        let ready = self.doc.rows.quantities.is_some();
        let (mut open, mut go) = (true, false);
        egui::Window::new("Write quantities into the file")
            .open(&mut open)
            .resizable(false)
            .default_pos([320.0, 120.0])
            .show(ctx, |ui| {
                ui.set_max_width(360.0);
                ui.label("IFC-Rustify calculates these from the 3D shapes. Add them to the file:");
                let names = ["Length", "Surface area", "Volume", "Weight"];
                for (on, text) in t.wanted.iter_mut().zip(names) {
                    ui.checkbox(on, text);
                }
                ui.weak("Weight only where the material is known.");
                ui.separator();
                ui.radio_value(&mut t.selected, false, "For all elements");
                let text = format!("Only for the {} selected", fmt_n(n));
                ui.add_enabled_ui(n > 0, |ui| ui.radio_value(&mut t.selected, true, text));
                ui.separator();
                let can = ready && t.wanted.contains(&true);
                go = ui.add_enabled(can, egui::Button::new("Add them")).clicked();
                match ready {
                    true => ui.weak("Quantities that the file has already stay as they are."),
                    false => ui.weak("The 3D shapes are not ready yet."),
                };
            });
        let (wanted, selected) = (t.wanted, t.selected);
        if !open || go {
            self.tools.takeoff = None;
        }
        let (Some(m), Some(all), true) =
            (self.doc.model.clone(), self.doc.rows.quantities.clone(), go)
        else {
            return;
        };
        let mut products: Vec<u32> = match selected {
            true => self.doc.selected.iter().copied().collect(),
            false => (0..m.products.len() as u32).collect(),
        };
        products.sort_unstable();
        products.retain(|&p| !self.is_hidden(m.products[p as usize].rec));
        let sizes = ifc_core::takeoff::sizes(&m, &products, &all, wanted);
        if sizes.is_empty() {
            self.status = "None of these elements has a shape to calculate from.".into();
            return;
        }
        self.status = format!(
            "Quantities of {} element(s) will be in the new file when you save. Ctrl+Z to undo.",
            fmt_n(sizes.len())
        );
        self.doc.edits.push(Edit::Quantities(Arc::new(sizes)));
        self.edits_changed();
    }

    /// Runs what needs a file dialog.
    pub fn tools_dialogs(&mut self, frame: &eframe::Frame) {
        match self.tools.want.take().filter(|_| self.busy.is_none()) {
            Some(Want::SplitSelected) => self.split_selected(frame),
            Some(Want::SplitAll) => self.split_all(frame),
            Some(Want::SaveDrawing(pdf)) => self.save_drawing(frame, pdf),
            Some(Want::SaveVersions) => self.save_versions(frame),
            Some(Want::SaveClashes) => self.save_clashes(frame),
            Some(Want::SaveSteps) => self.save_steps(frame),
            None => {}
        }
    }

    /// Takes away the colours of the results.
    pub fn clear_marks(&mut self) {
        for d in std::iter::once(&mut self.doc).chain(&mut self.others) {
            d.marks = None;
            d.marks_filtered = false;
        }
        self.sequence.resend();
        self.touch_3d();
    }

    fn doc_of(&self, key: u64) -> Option<&Doc> {
        std::iter::once(&self.doc)
            .chain(&self.others)
            .find(|d| d.key == key)
    }

    fn shape_of(&self, key: u64) -> Option<Arc<Geometry>> {
        let layer = self.viewer.as_ref()?.layer(key)?;
        Some(layer.scene.geometry.clone())
    }

    /// Runs something in the background; `done` makes the message with its result.
    pub fn work<T: Send + 'static>(
        &mut self,
        what: &str,
        run: impl FnOnce(&(dyn Fn(f32) + Sync)) -> Result<T, String> + Send + 'static,
        done: impl FnOnce(Result<T, String>) -> Msg + Send + 'static,
    ) {
        self.busy = Some((what.into(), 0.0));
        let (tx, ctx, what) = (self.tx.clone(), self.ctx.clone(), what.to_string());
        std::thread::spawn(move || {
            let progress = |f: f32| {
                tx.send(Msg::Progress(what.clone(), f)).ok();
                ctx.request_repaint();
            };
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&progress)));
            let res = res.unwrap_or_else(|e| Err(format!("internal error: {}", panic_text(&e))));
            if let Err(e) = &res {
                log(&format!("{what}: FAILED: {e}"));
            }
            tx.send(done(res)).ok();
            ctx.request_repaint();
        });
    }

    // ----- split -----------------------------------------------------------------------------

    fn load_parts(&mut self) {
        let Some(m) = self.doc.model.clone() else {
            return;
        };
        let (key, generation) = (self.doc.key, self.doc.generation);
        let Some(s) = &self.tools.split else { return };
        let by = s.by.clone();
        let ready = |p: &(u64, u64, String, _)| p.0 == key && p.1 == generation && p.2 == by;
        // (What is deleted is known when the plan is ready.)
        let planned = self.doc.edits.is_empty() || self.current_plan().is_some();
        if self.busy.is_some() || !planned || s.parts.as_ref().is_some_and(ready) {
            return;
        }
        let (edits, gone) = (self.doc.edits.clone(), gone(&self.doc));
        let field = Field::parse(&by);
        self.work(
            "Sorting elements",
            move |_| Ok(split::by_value(&m, &field, &edits, &|p| gone[p as usize])),
            move |r| Msg::Parts(key, generation, by, r.unwrap_or_default()),
        );
    }

    pub fn parts_ready(&mut self, key: u64, generation: u64, by: String, parts: Vec<Part>) {
        self.busy = None;
        if let Some(s) = &mut self.tools.split {
            s.parts = Some((key, generation, by, Arc::new(parts)));
        }
    }

    fn split_window(&mut self, ctx: &egui::Context) {
        if self.tools.split.is_none() {
            return;
        }
        self.load_parts();
        let Some(mut s) = self.tools.split.take() else {
            return;
        };
        let idle = self.busy.is_none() && self.doc.model.is_some();
        let names = self.doc.find_names.clone().unwrap_or_default();
        let mut open = true;
        egui::Window::new("Split into files")
            .open(&mut open)
            .collapsible(false)
            .default_width(420.0)
            .default_pos([300.0, 120.0])
            .show(ctx, |ui| {
                ui.strong("The selected elements as one file");
                let n = self.doc.selected.len();
                ui.horizontal(|ui| {
                    let save = egui::Button::new("Save selected as…");
                    if ui.add_enabled(idle && n > 0, save).clicked() {
                        self.tools.want = Some(Want::SplitSelected);
                    }
                    ui.weak(format!("{} selected", fmt_n(n)));
                });
                ui.separator();
                ui.strong("A file for each");
                ui.horizontal(|ui| {
                    for quick in ["Storey", "Class", "Material"] {
                        if ui.selectable_label(s.by == quick, quick).clicked() {
                            s.by = quick.into();
                        }
                    }
                    if let Some(f) = lists::field_menu(ui, "Other…", &names, false) {
                        s.by = f;
                    }
                });
                let current = (self.doc.key, self.doc.generation, &s.by);
                let parts = s.parts.as_ref();
                let parts = parts.filter(|p| (p.0, p.1, &p.2) == current).map(|p| &p.3);
                match parts {
                    None => {
                        ui.weak("Sorting the elements…");
                    }
                    Some(parts) => {
                        ui.label(format!("{}: {} file(s)", s.by, fmt_n(parts.len())));
                        egui::ScrollArea::vertical()
                            .max_height(240.0)
                            .auto_shrink([false, true])
                            .show_rows(ui, 18.0, parts.len(), |ui, range| {
                                for p in &parts[range] {
                                    let name = p.name.as_deref().unwrap_or("(without value)");
                                    let n = fmt_n(p.products.len());
                                    ui.add(egui::Label::new(format!("{name}  ({n})")).truncate());
                                }
                            });
                        let save = egui::Button::new("Choose a folder and save…");
                        if ui
                            .add_enabled(idle && !parts.is_empty(), save)
                            .on_hover_text("Files that are there already are not replaced")
                            .clicked()
                        {
                            self.tools.want = Some(Want::SplitAll);
                        }
                    }
                }
                ui.separator();
                ui.weak(
                    "Each file has the project, building and storeys around its elements, their \
                     types, materials and properties, and your unsaved changes. The open file \
                     stays as it is.",
                );
            });
        if open {
            self.tools.split = Some(s);
        }
    }

    fn split_selected(&mut self, frame: &eframe::Frame) {
        let Some(m) = self.doc.model.clone() else {
            return;
        };
        let mut dialog = rfd::FileDialog::new()
            .set_parent(frame)
            .set_title("Save the selected elements as")
            .add_filter("IFC", &["ifc"])
            .set_file_name(format!("{}_part.ifc", stem(&m)));
        if let Some(dir) = m.path.parent() {
            dialog = dialog.set_directory(dir);
        }
        let Some(mut path) = dialog.save_file() else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension("ifc");
        }
        let chosen: Vec<u32> = self.doc.selected.iter().copied().collect();
        let edits = self.doc.edits.clone();
        self.work(
            "Saving",
            move |f| split::save(&m, &edits, &chosen, &path, &mut |x| f(x)).map(|s| vec![s]),
            Msg::Split,
        );
    }

    fn split_all(&mut self, frame: &eframe::Frame) {
        let Some(m) = self.doc.model.clone() else {
            return;
        };
        let parts = self.tools.split.as_ref().and_then(|s| s.parts.as_ref());
        let Some((.., parts)) = parts.cloned() else {
            return;
        };
        let mut dialog = rfd::FileDialog::new()
            .set_parent(frame)
            .set_title("Folder for the new files");
        if let Some(dir) = m.path.parent() {
            dialog = dialog.set_directory(dir);
        }
        let Some(dir) = dialog.pick_folder() else {
            return;
        };
        let edits = self.doc.edits.clone();
        self.work(
            "Saving",
            move |f| split::save_parts(&m, &edits, &parts, &dir, &stem(&m), f),
            Msg::Split,
        );
    }

    pub fn split_ready(&mut self, res: Result<Vec<split::Saved>, String>) {
        self.busy = None;
        match res {
            Ok(files) => {
                let size = files.iter().map(|f| f.size).sum();
                let mut notes = Vec::new();
                if files.len() > 1 {
                    notes.push(format!("{} files:", files.len()));
                    for f in files.iter().take(12) {
                        let name = f.path.file_name().unwrap_or_default().to_string_lossy();
                        notes.push(format!("{name}  ({:.1} MB)", f.size as f64 / 1e6));
                    }
                    if files.len() > 12 {
                        notes.push(format!("and {} more", files.len() - 12));
                    }
                }
                let mut warnings: Vec<&String> = files.iter().flat_map(|f| &f.warnings).collect();
                warnings.sort();
                warnings.dedup();
                notes.extend(warnings.into_iter().cloned());
                let Some(first) = files.first() else { return };
                let path = match files.len() {
                    1 => first.path.clone(),
                    _ => first.path.parent().unwrap_or(&first.path).to_path_buf(),
                };
                self.status = format!("Saved {} file(s) to {}.", files.len(), path.display());
                self.saved = Some((path, size, notes, "The elements were saved to:"));
            }
            Err(e) => self.error = Some(format!("The file could not be split:\n{e}")),
        }
    }

    // ----- compare ---------------------------------------------------------------------------

    fn open_versions(&mut self) {
        if self.tools.versions.is_some() {
            return;
        }
        self.close_sequence();
        let keys: Vec<u64> = self.docs().iter().map(|d| d.key).collect();
        self.tools.versions = Some(Versions {
            old: keys.first().copied().unwrap_or_default(),
            new: keys.get(1).copied().unwrap_or_default(),
            values: true,
            moved: 1.0,
            result: None,
            show: [true; 3],
            search: String::new(),
            rows: Vec::new(),
            rows_for: None,
            picked: None,
        });
    }

    fn run_versions(&mut self, v: &mut Versions) {
        let part = |key: u64| {
            let d = self.doc_of(key)?;
            Some((
                d.model.clone()?,
                self.shape_of(key)?,
                d.edits.clone(),
                gone(d),
            ))
        };
        let (Some(a), Some(b)) = (part(v.old), part(v.new)) else {
            self.status = "The 3D shapes are not ready yet: try again in a moment.".into();
            return;
        };
        v.result = None;
        v.picked = None;
        let files = [v.old, v.new];
        let options = compare::Options {
            values: v.values,
            moved: v.moved / 1000.0,
        };
        self.clear_marks();
        self.work(
            "Comparing",
            move |f| {
                let gone_a = |p: u32| a.3[p as usize];
                let gone_b = |p: u32| b.3[p as usize];
                let old = compare::Version {
                    model: &a.0,
                    geometry: &a.1,
                    edits: &a.2,
                    gone: &gone_a,
                };
                let new = compare::Version {
                    model: &b.0,
                    geometry: &b.1,
                    edits: &b.2,
                    gone: &gone_b,
                };
                Ok(compare::compare(&old, &new, options, f))
            },
            move |r| Msg::Versions(files, r),
        );
    }

    pub fn versions_ready(&mut self, files: [u64; 2], res: Result<Comparison, String>) {
        self.busy = None;
        match res {
            Ok(data) => {
                let n = [Kind::Added, Kind::Removed, Kind::Changed].map(|k| fmt_n(data.count(k)));
                self.status = format!(
                    "Compared: {} added, {} removed, {} changed, {} the same.",
                    n[0],
                    n[1],
                    n[2],
                    fmt_n(data.same)
                );
                if let Some(v) = &mut self.tools.versions {
                    v.result = Some(Found {
                        files: files.into(),
                        data,
                    });
                    v.rows_for = None;
                }
                self.mark_versions();
            }
            Err(e) => self.error = Some(format!("The files could not be compared:\n{e}")),
        }
    }

    /// Added green, changed yellow, removed red, the others faintly.
    fn mark_versions(&mut self) {
        let Some(v) = &self.tools.versions else {
            return;
        };
        let Some(r) = &v.result else { return };
        let show = v.show;
        let size = |k: usize| {
            let m = self.doc_of(r.files[k]).and_then(|d| d.model.as_ref());
            m.map_or(0, |m| m.products.len())
        };
        // Of the old version only what is not there any more.
        let (mut old, mut new) = (vec![HIDE; size(0)], vec![NO_COLOR; size(1)]);
        for d in &r.data.differences {
            let (list, p, c) = match (d.kind, d.old, d.new) {
                (Kind::Removed, Some(p), _) if show[1] => (&mut old, p, RED),
                (Kind::Added, _, Some(p)) if show[0] => (&mut new, p, GREEN),
                (Kind::Changed, _, Some(p)) if show[2] => (&mut new, p, YELLOW),
                _ => continue,
            };
            if let Some(x) = list.get_mut(p as usize) {
                *x = c;
            }
        }
        let files = r.files.clone();
        self.clear_marks();
        for (key, marks) in files.into_iter().zip([old, new]) {
            if let Some(d) = self.doc_mut(key) {
                d.marks = Some(Arc::new(marks));
            }
        }
    }

    fn versions_window(&mut self, ctx: &egui::Context) {
        let Some(mut v) = self.tools.versions.take() else {
            return;
        };
        let docs: Vec<(u64, String, Arc<Model>)> = self
            .docs()
            .iter()
            .filter_map(|d| Some((d.key, d.name(), d.model.clone()?)))
            .collect();
        let has = |k: u64| docs.iter().any(|d| d.0 == k);
        if v.result
            .as_ref()
            .is_some_and(|r| !r.files.iter().all(|&k| has(k)))
        {
            v.result = None;
            self.clear_marks();
        }
        if !has(v.old) {
            v.old = docs
                .iter()
                .map(|d| d.0)
                .find(|&k| k != v.new)
                .unwrap_or_default();
        }
        if !has(v.new) || v.new == v.old {
            v.new = docs
                .iter()
                .map(|d| d.0)
                .find(|&k| k != v.old)
                .unwrap_or_default();
        }
        let idle = self.busy.is_none();
        let (mut open, mut run, mut marks) = (true, false, false);
        let mut picked = None;
        let low = over_table(ctx);
        egui::Window::new("Compare two versions")
            .open(&mut open)
            .default_size([700.0, low.1])
            .default_pos(low.0)
            .show(ctx, |ui| {
                if docs.len() < 2 {
                    ui.label("Open the other version of the model next to this one.");
                    let add = egui::Button::new("Open the other version…");
                    if ui.add_enabled(idle, add).clicked() {
                        self.want_open = true;
                        self.adding = true;
                    }
                    return;
                }
                let name = |k: u64| {
                    let d = docs.iter().find(|d| d.0 == k);
                    d.map_or(String::new(), |d| d.1.clone())
                };
                egui::Grid::new("versions").num_columns(3).show(ui, |ui| {
                    for (k, label) in ["Old version", "New version"].into_iter().enumerate() {
                        ui.label(label);
                        let this = if k == 0 { v.old } else { v.new };
                        egui::ComboBox::from_id_salt(label)
                            .width(330.0)
                            .truncate()
                            .selected_text(name(this))
                            .show_ui(ui, |ui| {
                                for d in &docs {
                                    if ui.selectable_label(d.0 == this, &d.1).clicked()
                                        && d.0 != this
                                    {
                                        let (x, y) = if k == 0 {
                                            (&mut v.old, &mut v.new)
                                        } else {
                                            (&mut v.new, &mut v.old)
                                        };
                                        if *y == d.0 {
                                            *y = *x;
                                        }
                                        *x = d.0;
                                    }
                                }
                            });
                        if k == 0 && ui.button("Swap").clicked() {
                            std::mem::swap(&mut v.old, &mut v.new);
                        }
                        ui.end_row();
                    }
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut v.values, "Names and properties")
                        .on_hover_text("Off: compare only shape and place");
                    ui.label("Ignore movements below");
                    ui.add(
                        egui::DragValue::new(&mut v.moved)
                            .range(0.01..=1000.0)
                            .speed(0.1)
                            .suffix(" mm"),
                    );
                    run = ui.add_enabled(idle, egui::Button::new("Compare")).clicked();
                });
                let Some(r) = &v.result else {
                    ui.weak(
                        "Elements are recognised by their GlobalId, else by their shape and place.",
                    );
                    return;
                };
                ui.separator();
                let kinds = [
                    (Kind::Added, "Added", GREEN),
                    (Kind::Removed, "Removed", RED),
                    (Kind::Changed, "Changed", YELLOW),
                ];
                ui.horizontal(|ui| {
                    for (k, (kind, name, c)) in kinds.iter().enumerate() {
                        let (rect, _) =
                            ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                        ui.painter().rect_filled(rect, 2.0, color32(*c));
                        let text = format!("{name} ({})", fmt_n(r.data.count(*kind)));
                        marks |= ui.checkbox(&mut v.show[k], text).changed();
                    }
                    ui.weak(format!("{} the same", fmt_n(r.data.same)));
                });
                if r.data.renamed > 0 {
                    ui.weak(format!(
                        "{} have a new GlobalId; they were recognised by shape and place.",
                        fmt_n(r.data.renamed)
                    ));
                }
                ui.horizontal(|ui| {
                    let hint = "Search name, tag or what changed";
                    ui.add(egui::TextEdit::singleline(&mut v.search).hint_text(hint));
                    let any = !r.data.differences.is_empty();
                    if ui
                        .add_enabled(any && idle, egui::Button::new("Export…"))
                        .on_hover_text(
                            "The whole list with old and new values, for Excel or as CSV",
                        )
                        .clicked()
                    {
                        self.tools.want = Some(Want::SaveVersions);
                    }
                });
                let model = |k: usize| docs.iter().find(|d| d.0 == r.files[k]).map(|d| &d.2);
                let (Some(old), Some(new)) = (model(0), model(1)) else {
                    return;
                };
                let element = |d: &compare::Difference| match (d.new, d.old) {
                    (Some(p), _) => (new, p),
                    (_, p) => (old, p.unwrap_or_default()),
                };
                let q = v.search.trim().to_lowercase();
                let wanted = Some((v.show, q.clone()));
                if v.rows_for != wanted {
                    let all = r.data.differences.iter().enumerate();
                    let fits = |d: &compare::Difference| {
                        let shown = kinds.iter().position(|k| k.0 == d.kind);
                        if !shown.is_some_and(|k| v.show[k]) {
                            return false;
                        }
                        let (m, p) = element(d);
                        let p = &m.products[p as usize];
                        let hit = |s: &str| s.to_lowercase().contains(&q);
                        q.is_empty()
                            || hit(&p.name)
                            || hit(&p.tag)
                            || hit(&p.guid)
                            || hit(m.class_name(p.class))
                            || hit(&d.text())
                            || d.values
                                .iter()
                                .any(|v| hit(&v.name) || hit(&v.old) || hit(&v.new))
                    };
                    v.rows = all
                        .filter(|(_, d)| fits(d))
                        .map(|(k, _)| k as u32)
                        .collect();
                    v.rows_for = wanted;
                }
                // The values of the chosen one, under the list.
                let detail = v.picked.and_then(|k| r.data.differences.get(k as usize));
                let detail = detail.filter(|d| !d.values.is_empty());
                let below = if detail.is_some() { 110.0 } else { 0.0 };
                let height = (ui.available_height() - below).max(100.0);
                TableBuilder::new(ui)
                    .id_salt("differences")
                    .striped(true)
                    .resizable(true)
                    .auto_shrink(false)
                    .max_scroll_height(height)
                    .min_scrolled_height(100.0)
                    .sense(egui::Sense::click())
                    .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                    .column(Column::initial(120.0).clip(true))
                    .column(Column::initial(150.0).clip(true))
                    .column(Column::initial(80.0).clip(true))
                    .column(Column::remainder().at_least(80.0).clip(true))
                    .header(20.0, |mut h| {
                        for t in ["Class", "Name", "Tag", "What"] {
                            h.col(|ui| {
                                ui.strong(t);
                            });
                        }
                    })
                    .body(|body| {
                        body.rows(20.0, v.rows.len(), |mut row| {
                            let k = v.rows[row.index()];
                            let d = &r.data.differences[k as usize];
                            let (m, p) = element(d);
                            let p = &m.products[p as usize];
                            row.set_selected(v.picked == Some(k));
                            let class = m.class_name(p.class);
                            for t in [class, &p.name, &p.tag] {
                                row.col(|ui| {
                                    ui.add(egui::Label::new(t).truncate().selectable(false));
                                });
                            }
                            let c = kinds.iter().find(|x| x.0 == d.kind).unwrap().2;
                            row.col(|ui| {
                                let (rect, _) = ui.allocate_exact_size(
                                    egui::vec2(10.0, 10.0),
                                    egui::Sense::hover(),
                                );
                                ui.painter().rect_filled(rect, 2.0, color32(c));
                                let text = egui::Label::new(d.text());
                                ui.add(text.truncate().selectable(false));
                            });
                            if row.response().clicked() {
                                picked = Some(k);
                            }
                        });
                    });
                if let Some(d) = detail {
                    ui.separator();
                    let area = egui::ScrollArea::vertical().id_salt("values");
                    area.auto_shrink(false).show(ui, |ui| {
                        egui::Grid::new("old and new")
                            .num_columns(3)
                            .striped(true)
                            .show(ui, |ui| {
                                for t in ["What", "Old", "New"] {
                                    ui.strong(t);
                                }
                                ui.end_row();
                                for x in &d.values {
                                    for t in [&x.name, &x.old, &x.new] {
                                        ui.label(if t.is_empty() { "-" } else { t });
                                    }
                                    ui.end_row();
                                }
                            });
                    });
                }
            });
        if run {
            self.run_versions(&mut v);
        }
        if let Some(k) = picked {
            v.picked = Some(k);
            let found = v.result.as_ref().map(|r| {
                let d = &r.data.differences[k as usize];
                match (d.new, d.old) {
                    (Some(p), _) => (r.files[1], p),
                    (_, p) => (r.files[0], p.unwrap_or_default()),
                }
            });
            if let Some((key, p)) = found {
                self.go_to(key, p);
            }
        }
        if open {
            self.tools.versions = Some(v);
            if marks {
                self.mark_versions();
            }
        } else {
            self.clear_marks();
        }
    }

    /// Selects an element of any file and shows it.
    fn go_to(&mut self, key: u64, product: u32) {
        self.activate(key);
        self.doc.selected.clear();
        self.doc.selected.insert(product);
        self.doc.focus = Some(product);
        self.scroll_to(product);
        // With some of what is around it.
        if let (Some(b), Some(v)) = (self.selection_bounds(), &mut self.viewer) {
            let room = (0.4 / v.space().unit) as f32;
            v.fit([0, 1, 2, 3, 4, 5].map(|k| if k < 3 { b[k] - room } else { b[k] + room }));
        }
    }

    fn save_versions(&mut self, frame: &eframe::Frame) {
        let Some(r) = self.tools.versions.as_ref().and_then(|v| v.result.as_ref()) else {
            return;
        };
        let model = |k: usize| self.doc_of(r.files[k])?.model.clone();
        let (Some(old), Some(new)) = (model(0), model(1)) else {
            return;
        };
        let name = format!("{}_changes.xlsx", stem(&new));
        let Some(path) = list_dialog(frame, "Export the changes as", name, new.path.parent())
        else {
            return;
        };
        self.status = match compare::save(&r.data, &old, &new, &path) {
            Ok(()) => format!("Exported the changes to {}.", path.display()),
            Err(e) => {
                self.error = Some(format!("The list was not exported:\n{e}"));
                return;
            }
        };
    }

    // ----- clashes ---------------------------------------------------------------------------

    fn set_name(&self, s: &Set) -> String {
        match s {
            Set::All => "All elements".into(),
            Set::Selected => format!("Selected elements ({})", fmt_n(self.doc.selected.len())),
            Set::Table => format!("Elements in the table ({})", fmt_n(self.doc.filtered.len())),
            Set::File(k) => self.doc_of(*k).map_or(String::new(), |d| d.name()),
            Set::Class(c) => c.clone(),
        }
    }

    /// The elements of a set, in files numbered as in `files`.
    fn set_elements(&self, s: &Set, files: &[u64]) -> Vec<clash::Elem> {
        let mut out = Vec::new();
        for (f, &key) in files.iter().enumerate() {
            let Some(d) = self.doc_of(key) else { continue };
            let Some(m) = &d.model else { continue };
            let gone = gone(d);
            let current = key == self.doc.key;
            let in_table: HashSet<u32> = if *s == Set::Table && current {
                d.filtered.iter().copied().collect()
            } else {
                HashSet::new()
            };
            let fits = |&p: &u32| {
                let class = m.class_name(m.products[p as usize].class);
                !gone[p as usize]
                    && match s {
                        Set::Class(c) => c == class,
                        Set::Selected => current && d.selected.contains(&p),
                        _ if class == "IfcSpace" => false,
                        Set::All => true,
                        Set::Table => in_table.contains(&p),
                        Set::File(k) => *k == key,
                    }
            };
            let all = (0..m.products.len() as u32).filter(fits);
            out.extend(all.map(|p| (f as u32, p)));
        }
        out
    }

    fn run_clashes(&mut self, c: &mut Clashes) {
        let Some(v) = &self.viewer else { return };
        let space = v.space();
        let mut files = Vec::new();
        let mut parts = Vec::new();
        for d in self.docs() {
            let Some(l) = v.layer(d.key) else {
                self.status = "The 3D shapes are not ready yet: try again in a moment.".into();
                return;
            };
            let named = [&c.a, &c.b].into_iter().any(|s| *s == Set::File(d.key));
            if l.visible || named {
                let Some(m) = d.model.clone() else { continue };
                files.push(d.key);
                parts.push((m, l.scene.geometry.clone(), d.position));
            }
        }
        let (a, b) = (
            self.set_elements(&c.a, &files),
            self.set_elements(&c.b, &files),
        );
        if a.is_empty() || b.is_empty() {
            self.status = "There is nothing to check: one of the two sets is empty.".into();
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        c.running = Some(stop.clone());
        c.result = None;
        c.picked = None;
        c.origin = space.origin.map(|x| x * space.unit);
        let metres = viewer::Space {
            unit: 1.0,
            origin: c.origin,
        };
        let (tolerance, assemblies) = (c.tolerance / 1000.0, c.assemblies);
        self.clear_marks();
        self.work(
            "Checking",
            move |f| {
                let index: Vec<_> = parts
                    .iter()
                    .map(|p| ifc_core::measure::Index::new(&p.1))
                    .collect();
                let bodies: Vec<clash::File> = parts
                    .iter()
                    .zip(&index)
                    .map(|((_, g, position), index)| clash::File {
                        geometry: g,
                        index,
                        place: position.matrix(metres, g.unit, g.origin),
                    })
                    .collect();
                let whole: Vec<Vec<u32>> = if assemblies {
                    Vec::new()
                } else {
                    parts.iter().map(|p| split::assemblies(&p.0)).collect()
                };
                let of = |e: clash::Elem| match whole[e.0 as usize][e.1 as usize] {
                    NONE => e,
                    w => (e.0, w),
                };
                let skip = |x, y| !assemblies && of(x) == of(y);
                Ok(clash::find(&bodies, &a, &b, &skip, tolerance, f, &stop))
            },
            move |r| Msg::Clashes(files, r),
        );
    }

    pub fn clashes_ready(&mut self, files: Vec<u64>, res: Result<Option<Vec<Clash>>, String>) {
        self.busy = None;
        let Some(c) = &mut self.tools.clashes else {
            return;
        };
        c.running = None;
        match res {
            Ok(Some(data)) => {
                self.status = format!("{} clash(es) found.", fmt_n(data.len()));
                c.result = Some(Found { files, data });
                self.mark_clashes();
            }
            Ok(None) => self.status = "The clash check was stopped.".into(),
            Err(e) => self.error = Some(format!("The clash check failed:\n{e}")),
        }
    }

    /// The chosen pair in red and green, or all elements that clash in red.
    fn mark_clashes(&mut self) {
        let Some(c) = &self.tools.clashes else { return };
        let Some(r) = &c.result else { return };
        let size = |&k: &u64| {
            let m = self.doc_of(k).and_then(|d| d.model.as_ref());
            vec![NO_COLOR; m.map_or(0, |m| m.products.len())]
        };
        let mut marks: Vec<Vec<u32>> = r.files.iter().map(size).collect();
        let mut set = |e: clash::Elem, c: u32| {
            if let Some(x) = marks[e.0 as usize].get_mut(e.1 as usize) {
                *x = c;
            }
        };
        match c.picked.and_then(|k| r.data.get(k)) {
            Some(x) => {
                set(x.a, RED);
                set(x.b, GREEN);
            }
            None => r.data.iter().for_each(|x| {
                set(x.a, RED);
                set(x.b, RED);
            }),
        }
        let any = !r.data.is_empty();
        let files = r.files.clone();
        self.clear_marks();
        for (key, marks) in files.into_iter().zip(marks).filter(|_| any) {
            if let Some(d) = self.doc_mut(key) {
                d.marks = Some(Arc::new(marks));
            }
        }
    }

    /// Looks at a clash: at the place that both elements reach.
    fn show_clash(&mut self, files: &[u64], x: Clash) {
        // Selected elements would hide the two colours.
        self.doc.selected.clear();
        self.doc.focus = None;
        let Some(v) = &mut self.viewer else { return };
        let unit = v.space().unit;
        let bounds = |e: clash::Elem| v.bounds_of(files[e.0 as usize], e.1);
        let (Some(a), Some(b)) = (bounds(x.a), bounds(x.b)) else {
            return;
        };
        let room = (0.4 / unit) as f32;
        v.fit([0, 1, 2, 3, 4, 5].map(|k| {
            let at = (x.at[k % 3] / unit) as f32;
            // Not more than a few metres around the middle.
            let far = (3.0 / unit) as f32;
            if k < 3 {
                (a[k].max(b[k]) - room).max(at - far)
            } else {
                (a[k].min(b[k]) + room).min(at + far)
            }
        }));
    }

    fn clash_window(&mut self, ctx: &egui::Context) {
        let Some(mut c) = self.tools.clashes.take() else {
            return;
        };
        let docs: Vec<(u64, String, Arc<Model>)> = self
            .docs()
            .iter()
            .filter_map(|d| Some((d.key, d.name(), d.model.clone()?)))
            .collect();
        let has = |k: u64| docs.iter().any(|d| d.0 == k);
        if c.result
            .as_ref()
            .is_some_and(|r| !r.files.iter().all(|&k| has(k)))
        {
            c.result = None;
            self.clear_marks();
        }
        for s in [&mut c.a, &mut c.b] {
            if matches!(s, Set::File(k) if !has(*k)) {
                *s = Set::All;
            }
        }
        let idle = self.busy.is_none();
        let (mut open, mut run) = (true, false);
        let mut picked = None;
        let mut select = None;
        let low = over_table(ctx);
        egui::Window::new("Clash check")
            .open(&mut open)
            .default_size([700.0, low.1])
            .default_pos(low.0)
            .show(ctx, |ui| {
                let mut sets = vec![Set::All, Set::Selected, Set::Table];
                if docs.len() > 1 {
                    sets.extend(docs.iter().map(|d| Set::File(d.0)));
                }
                let mut classes: Vec<String> = Vec::new();
                for (_, _, m) in &docs {
                    // (Types in the file, few.)
                    let used: HashSet<u16> = m.products.iter().map(|p| p.class).collect();
                    let element = |t: &u16| {
                        let e = m.type_ent[*t as usize];
                        e.is_some_and(|e| m.schema.is_a_name(e, "IfcProduct"))
                            && m.type_flags[*t as usize] & flags::SPATIAL == 0
                    };
                    classes.extend(
                        used.iter()
                            .filter(|t| element(t))
                            .map(|&t| m.class_name(t).to_string()),
                    );
                }
                classes.sort();
                classes.dedup();
                classes.retain(|c| c != "IfcOpeningElement");
                sets.extend(classes.into_iter().map(Set::Class));
                egui::Grid::new("clash sets").num_columns(2).show(ui, |ui| {
                    for (label, s) in [("Check", &mut c.a), ("against", &mut c.b)] {
                        ui.label(label);
                        egui::ComboBox::from_id_salt(label)
                            .width(340.0)
                            .truncate()
                            .selected_text(self.set_name(s))
                            .show_ui(ui, |ui| {
                                for x in &sets {
                                    let text = self.set_name(x);
                                    if ui.selectable_label(x == s, text).clicked() {
                                        *s = x.clone();
                                    }
                                }
                            });
                        ui.end_row();
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Ignore less than");
                    ui.add(
                        egui::DragValue::new(&mut c.tolerance)
                            .range(0.1..=1000.0)
                            .speed(0.1)
                            .suffix(" mm"),
                    )
                    .on_hover_text(
                        "How far the elements must be inside each other. Elements that only \
                         touch are never a clash.",
                    );
                    ui.checkbox(&mut c.assemblies, "Also within an assembly")
                        .on_hover_text("Check the parts of the same assembly against each other");
                    if let Some(stop) = &c.running {
                        if ui.button("Stop").clicked() {
                            stop.store(true, Ordering::Relaxed);
                        }
                    } else {
                        run = ui.add_enabled(idle, egui::Button::new("Check")).clicked();
                    }
                });
                let Some(r) = &c.result else {
                    return;
                };
                ui.separator();
                ui.horizontal(|ui| {
                    ui.strong(match r.data.len() {
                        0 => "No clashes".into(),
                        n => format!("{} clash(es)", fmt_n(n)),
                    });
                    if r.data.is_empty() {
                        return;
                    }
                    let pick = c.picked.and_then(|k| r.data.get(k));
                    ui.add_enabled_ui(pick.is_some(), |ui| {
                        for (text, first) in [("Select red", true), ("Select green", false)] {
                            if ui.button(text).clicked() {
                                select = pick.map(|x| if first { x.a } else { x.b });
                            }
                        }
                        if ui.button("Show all").clicked() {
                            picked = Some(None);
                        }
                    });
                    if ui
                        .add_enabled(idle, egui::Button::new("Export…"))
                        .on_hover_text(
                            "The list with names, places and GlobalIds, for Excel or as CSV",
                        )
                        .clicked()
                    {
                        self.tools.want = Some(Want::SaveClashes);
                    }
                });
                if r.data.is_empty() {
                    return;
                }
                let product = |e: clash::Elem| {
                    let d = docs.iter().find(|d| d.0 == r.files[e.0 as usize]);
                    d.map(|d| (&d.2, &d.2.products[e.1 as usize]))
                };
                TableBuilder::new(ui)
                    .id_salt("clashes")
                    .striped(true)
                    .resizable(true)
                    .auto_shrink(false)
                    .sense(egui::Sense::click())
                    .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                    .column(Column::initial(80.0))
                    .column(Column::initial(250.0).clip(true))
                    .column(Column::remainder().at_least(100.0).clip(true))
                    .header(20.0, |mut h| {
                        for t in ["Depth", "Element (red)", "Element (green)"] {
                            h.col(|ui| {
                                ui.strong(t);
                            });
                        }
                    })
                    .body(|body| {
                        body.rows(20.0, r.data.len(), |mut row| {
                            let k = row.index();
                            let x = &r.data[k];
                            row.set_selected(c.picked == Some(k));
                            let mm = x.depth * 1000.0;
                            let depth = if mm.is_nan() {
                                "unknown".into()
                            } else {
                                format!("{mm:.1} mm")
                            };
                            row.col(|ui| {
                                ui.add(egui::Label::new(depth).selectable(false));
                            });
                            for e in [x.a, x.b] {
                                row.col(|ui| {
                                    let Some((m, p)) = product(e) else { return };
                                    let class = m.class_name(p.class);
                                    let text = format!("{}  {}  ({class})", p.name, p.tag);
                                    ui.add(egui::Label::new(text).truncate().selectable(false));
                                });
                            }
                            if row.response().clicked() {
                                picked = Some(Some(k));
                            }
                        });
                    });
            });
        if run {
            self.run_clashes(&mut c);
        }
        let mut look = None;
        if let Some(k) = picked {
            c.picked = k;
            let r = c.result.as_ref();
            look = r.and_then(|r| Some((r.files.clone(), *r.data.get(k?)?)));
        }
        if let (Some(e), Some(r)) = (select, &c.result) {
            let key = r.files[e.0 as usize];
            self.activate(key);
            self.doc.selected.clear();
            self.doc.selected.insert(e.1);
            self.doc.focus = Some(e.1);
            self.scroll_to(e.1);
        }
        if open {
            self.tools.clashes = Some(c);
            if picked.is_some() {
                self.mark_clashes();
            }
            if let Some((files, x)) = look {
                self.show_clash(&files, x);
            }
        } else {
            if let Some(stop) = &c.running {
                stop.store(true, Ordering::Relaxed);
            }
            self.clear_marks();
        }
    }

    fn save_clashes(&mut self, frame: &eframe::Frame) {
        let Some(c) = &self.tools.clashes else { return };
        let Some(r) = &c.result else { return };
        let models: Option<Vec<Arc<Model>>> = r
            .files
            .iter()
            .map(|&k| self.doc_of(k)?.model.clone())
            .collect();
        let Some(models) = models else { return };
        let refs: Vec<&Model> = models.iter().map(|m| &**m).collect();
        let name = format!("{}_clashes.xlsx", stem(refs[0]));
        let dir = refs[0].path.parent();
        let Some(path) = list_dialog(frame, "Export the clashes as", name, dir) else {
            return;
        };
        self.status = match clash::save(&r.data, &refs, c.origin, &path) {
            Ok(()) => format!("Exported {} clash(es) to {}.", r.data.len(), path.display()),
            Err(e) => {
                self.error = Some(format!("The list was not exported:\n{e}"));
                return;
            }
        };
    }
}
