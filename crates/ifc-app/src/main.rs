//! IFC-Rustify desktop app (Phase 1: element table, filters, properties, delete and edit).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use egui_extras::{Column, TableBuilder};
use ifc_core::{model::flags, Edit, Model, PropertySet, SavePlan, Value, NONE};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{mpsc, Arc};

mod viewer;
use viewer::{GpuScene, ViewEvent, Viewer};

/// Diagnostic log in the temp folder (%TEMP%\\IFC-Rustify.log on Windows).
fn log_path() -> PathBuf {
    std::env::temp_dir().join("IFC-Rustify.log")
}

fn log(msg: &str) {
    use std::io::Write;
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log_path()) {
        writeln!(f, "[{t}] {msg}").ok();
    }
}

fn panic_text(e: &Box<dyn std::any::Any + Send>) -> String {
    e.downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| e.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown error".into())
}

fn show_in_folder(path: &std::path::Path) {
    #[cfg(windows)]
    {
        let mut arg = std::ffi::OsString::from("/select,");
        arg.push(path);
        std::process::Command::new("explorer").arg(arg).spawn().ok();
    }
    #[cfg(not(windows))]
    if let Some(dir) = path.parent() {
        std::process::Command::new("xdg-open").arg(dir).spawn().ok();
    }
}

fn main() -> eframe::Result {
    log(&format!("start, version {}", env!("CARGO_PKG_VERSION")));
    std::panic::set_hook(Box::new(|info| {
        let bt = std::backtrace::Backtrace::force_capture();
        log(&format!("PANIC: {info}\n{bt}"));
    }));
    let start_file = std::env::args_os().nth(1).map(PathBuf::from);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("IFC-Rustify")
            .with_inner_size([1400.0, 860.0])
            .with_min_inner_size([800.0, 500.0])
            .with_drag_and_drop(true),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    eframe::run_native(
        "IFC-Rustify",
        options,
        Box::new(move |cc| {
            let mut app = App::new(cc.egui_ctx.clone());
            app.viewer = cc.wgpu_render_state.as_ref().map(Viewer::new);
            if let Some(p) = start_file {
                app.open_file(p);
            }
            Ok(Box::new(app))
        }),
    )
}

enum Msg {
    Progress(String, f32),
    Loaded(PathBuf, Result<Model, String>),
    Planned(u64, Result<SavePlan, String>),
    Saved(Result<(PathBuf, u64, String), String>),
    GeomProgress(u64, f32),
    Scene(u64, Box<GpuScene>),
}

/// Attribute types offered for text editing.
const TEXT_TYPES: &[&str] = &["IfcLabel", "IfcText", "IfcIdentifier"];

struct App {
    ctx: egui::Context,
    tx: mpsc::Sender<Msg>,
    rx: mpsc::Receiver<Msg>,

    model: Option<Arc<Model>>,
    busy: Option<(String, f32)>,
    status: String,

    // Pending edits.
    edits: Vec<Edit>,
    generation: u64,
    plan: Option<(u64, Arc<SavePlan>)>,
    user_deleted: HashSet<u32>,
    overrides: HashMap<(u32, String), String>,

    // Filters.
    search: String,
    class_filter: HashSet<u16>,
    node_filter: Option<u32>,
    show_types: bool,
    class_counts: Vec<(u16, usize)>,
    /// Elements per spatial node (including descendants), without deleted ones.
    node_counts: Vec<u32>,
    filtered: Vec<u32>,
    filter_dirty: bool,

    // Selection (product indices).
    selected: HashSet<u32>,
    anchor: Option<usize>,
    focus: Option<u32>,
    focus_psets: Option<(u32, Vec<PropertySet>)>,
    scroll_to: Option<usize>,

    // Editing.
    edit_attr: String,
    edit_value: String,
    edit_for: Option<(u32, String)>,
    guid_dialog: bool,
    guid_text: String,
    about: bool,
    /// Dialogs are opened at the end of the frame, attached to the main window.
    want_save: bool,
    want_open: bool,
    error: Option<String>,
    saved: Option<(PathBuf, u64)>,

    // 3D view.
    viewer: Option<Viewer>,
    model_gen: u64,
    geom_progress: Option<f32>,
    show_3d: bool,
    show_spaces: bool,
    filters_3d: bool,
    hidden_3d: HashSet<u32>,
    isolate_3d: Option<HashSet<u32>>,
    class_colors: Vec<u32>,
    state_sig: (u64, u64),
}

impl App {
    fn new(ctx: egui::Context) -> Self {
        let (tx, rx) = mpsc::channel();
        App {
            ctx,
            tx,
            rx,
            model: None,
            busy: None,
            status: "Open an IFC file to start (Ctrl+O), or drop one on this window.".into(),
            edits: Vec::new(),
            generation: 0,
            plan: None,
            user_deleted: HashSet::new(),
            overrides: HashMap::new(),
            search: String::new(),
            class_filter: HashSet::new(),
            node_filter: None,
            show_types: false,
            class_counts: Vec::new(),
            node_counts: Vec::new(),
            filtered: Vec::new(),
            filter_dirty: false,
            selected: HashSet::new(),
            anchor: None,
            focus: None,
            focus_psets: None,
            scroll_to: None,
            edit_attr: "Tag".into(),
            edit_value: String::new(),
            edit_for: None,
            guid_dialog: false,
            guid_text: String::new(),
            about: false,
            want_save: false,
            want_open: false,
            error: None,
            saved: None,
            viewer: None,
            model_gen: 0,
            geom_progress: None,
            show_3d: true,
            show_spaces: false,
            filters_3d: true,
            hidden_3d: HashSet::new(),
            isolate_3d: None,
            class_colors: Vec::new(),
            state_sig: (u64::MAX, 0),
        }
    }

    // ----- background work -------------------------------------------------------------------

    fn open_file(&mut self, path: PathBuf) {
        if self.busy.is_some() {
            return;
        }
        self.model = None;
        self.model_gen += 1;
        self.geom_progress = None;
        self.hidden_3d.clear();
        self.isolate_3d = None;
        if let Some(v) = &mut self.viewer {
            v.clear();
        }
        self.edits.clear();
        self.edits_changed();
        self.selected.clear();
        self.focus = None;
        self.focus_psets = None;
        self.class_filter.clear();
        self.node_filter = None;
        self.filtered.clear();
        self.busy = Some(("Opening".into(), 0.0));
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let tx2 = tx.clone();
            let ctx2 = ctx.clone();
            let progress = move |stage: &str, f: f32| {
                tx2.send(Msg::Progress(stage.to_string(), f)).ok();
                ctx2.request_repaint();
            };
            let res = Model::open(&path, &progress);
            tx.send(Msg::Loaded(path, res)).ok();
            ctx.request_repaint();
        });
    }

    /// Recomputes derived edit state and starts planning the save in the background.
    fn edits_changed(&mut self) {
        self.generation += 1;
        self.user_deleted.clear();
        self.overrides.clear();
        for e in &self.edits {
            match e {
                Edit::Delete(t) => self.user_deleted.extend(t.iter().copied()),
                Edit::SetAttr {
                    targets,
                    attr,
                    value,
                } => {
                    for &t in targets {
                        self.overrides.insert(
                            (t, attr.to_ascii_lowercase()),
                            value.as_str().unwrap_or_default(),
                        );
                    }
                }
            }
        }
        self.filter_dirty = true;
        self.edit_for = None;
        let Some(m) = self.model.clone() else { return };
        if self.edits.is_empty() {
            self.plan = None;
            return;
        }
        let edits = self.edits.clone();
        let gen = self.generation;
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let res = ifc_core::plan(&m, &edits);
            tx.send(Msg::Planned(gen, res)).ok();
            ctx.request_repaint();
        });
    }

    fn start_geometry(&mut self, m: Arc<Model>) {
        let Some(v) = &self.viewer else { return };
        let device = v.device();
        let gen = self.model_gen;
        self.geom_progress = Some(0.0);
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let tx2 = tx.clone();
            let ctx2 = ctx.clone();
            let g = ifc_core::geometry::build(&m, &move |f| {
                tx2.send(Msg::GeomProgress(gen, f)).ok();
                ctx2.request_repaint();
            });
            let scene = GpuScene::upload(&device, g);
            tx.send(Msg::Scene(gen, Box::new(scene))).ok();
            ctx.request_repaint();
        });
    }

    /// Uploads colours and visibility to the viewer when anything they depend on changed.
    fn sync_3d(&mut self) {
        let (Some(m), Some(v)) = (self.model.clone(), self.viewer.as_mut()) else {
            return;
        };
        if v.scene.is_none() {
            return;
        }
        let mut h: u64 = self.selected.len() as u64;
        for &i in &self.selected {
            h ^= (i as u64 + 1).wrapping_mul(0x9E3779B97F4A7C15);
        }
        let sig = (h, self.generation ^ (self.filtered.len() as u64) << 32);
        if sig == self.state_sig {
            return;
        }
        self.state_sig = sig;
        let plan = self
            .plan
            .as_ref()
            .filter(|(g, _)| *g == self.generation)
            .map(|(_, p)| p.as_ref());
        let mut in_filter = vec![!self.filters_3d; m.products.len()];
        if self.filters_3d {
            for &i in &self.filtered {
                in_filter[i as usize] = true;
            }
        }
        let state: Vec<u32> = (0..m.products.len())
            .into_par_iter()
            .map(|i| {
                let p = &m.products[i];
                let mut s = self
                    .class_colors
                    .get(p.class as usize)
                    .copied()
                    .unwrap_or(0xaaaaaa);
                let space = m.type_name(p.rec).starts_with("IFCSPACE");
                let hide = !in_filter[i]
                    || hidden(&self.user_deleted, plan, p.rec)
                    || (space && !self.show_spaces)
                    || self.hidden_3d.contains(&(i as u32))
                    || self
                        .isolate_3d
                        .as_ref()
                        .is_some_and(|iso| !iso.contains(&(i as u32)));
                if hide {
                    s |= viewer::HIDDEN;
                }
                if self.selected.contains(&(i as u32)) {
                    s |= viewer::SELECTED;
                }
                s
            })
            .collect();
        v.set_state(&state);
    }

    /// Forces the 3D colours and visibility to be uploaded again.
    fn touch_3d(&mut self) {
        self.state_sig = (u64::MAX, 0);
    }

    fn selection_bounds(&self) -> Option<[f32; 6]> {
        let scene = self.viewer.as_ref()?.scene.as_ref()?;
        let mut b = [
            f32::INFINITY,
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        ];
        let mut any = false;
        for &i in &self.selected {
            let pb = scene.product_bounds[i as usize];
            if pb[0].is_nan() {
                continue;
            }
            any = true;
            for k in 0..3 {
                b[k] = b[k].min(pb[k]);
                b[k + 3] = b[k + 3].max(pb[k + 3]);
            }
        }
        any.then_some(b)
    }

    fn fit_3d(&mut self) {
        let b = self
            .selection_bounds()
            .or_else(|| self.viewer.as_ref()?.scene.as_ref().map(|s| s.bounds));
        if let (Some(b), Some(v)) = (b, self.viewer.as_mut()) {
            v.fit(b);
        }
    }

    fn hide_selected(&mut self) {
        self.hidden_3d.extend(self.selected.iter().copied());
        self.selected.clear();
        self.focus = None;
        self.touch_3d();
    }

    fn isolate_selected(&mut self) {
        if !self.selected.is_empty() {
            self.isolate_3d = Some(self.selected.clone());
            self.touch_3d();
        }
    }

    fn show_all_3d(&mut self) {
        self.hidden_3d.clear();
        self.isolate_3d = None;
        self.touch_3d();
    }

    fn view_3d(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            if ui
                .button("Fit")
                .on_hover_text("Zoom to the selection, or to everything (F)")
                .clicked()
            {
                self.fit_3d();
            }
            if ui
                .add_enabled(!self.selected.is_empty(), egui::Button::new("Hide"))
                .on_hover_text("Hide selected (H)")
                .clicked()
            {
                self.hide_selected();
            }
            if ui
                .add_enabled(!self.selected.is_empty(), egui::Button::new("Isolate"))
                .on_hover_text("Show only the selected elements (I)")
                .clicked()
            {
                self.isolate_selected();
            }
            let any_hidden = !self.hidden_3d.is_empty() || self.isolate_3d.is_some();
            if ui
                .add_enabled(any_hidden, egui::Button::new("Show all"))
                .on_hover_text("Undo hide and isolate (Shift+H)")
                .clicked()
            {
                self.show_all_3d();
            }
            ui.separator();
            if ui.checkbox(&mut self.show_spaces, "Spaces").changed() {
                self.touch_3d();
            }
            if ui
                .checkbox(&mut self.filters_3d, "Filters apply to 3D")
                .on_hover_text(
                    "Show only the elements listed in the table (storey, class and search filters)",
                )
                .changed()
            {
                self.touch_3d();
            }
            if let Some(f) = self.geom_progress {
                ui.add(
                    egui::ProgressBar::new(f)
                        .desired_width(160.0)
                        .text(format!("Building 3D… {:.0}%", f * 100.0)),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.weak("Drag: orbit · Right/Shift+drag: pan · Wheel: zoom · Click: select");
            });
        });
        let Some(v) = self.viewer.as_mut() else {
            return;
        };
        if let Some(ViewEvent::Picked { product, add }) = v.ui(ui) {
            match product {
                Some(pi) => {
                    if add {
                        if !self.selected.remove(&pi) {
                            self.selected.insert(pi);
                            self.focus = Some(pi);
                        }
                    } else {
                        self.selected.clear();
                        self.selected.insert(pi);
                        self.focus = Some(pi);
                    }
                    self.scroll_to = self.filtered.iter().position(|&x| x == pi);
                }
                None if !add => {
                    self.selected.clear();
                    self.focus = None;
                }
                None => {}
            }
        }
    }

    fn save(&mut self, frame: &eframe::Frame) {
        let Some(m) = self.model.clone() else { return };
        if self.busy.is_some() {
            return;
        }
        let stem = m
            .path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "model".into());
        let mut dialog = rfd::FileDialog::new()
            .set_parent(frame)
            .set_title("Save edited IFC as")
            .add_filter("IFC", &["ifc"])
            .set_file_name(format!("{stem}_edited.ifc"));
        if let Some(dir) = m.path.parent() {
            dialog = dialog.set_directory(dir);
        }
        log("save: opening dialog");
        let Some(mut path) = dialog.save_file() else {
            log("save: dialog returned no file (cancelled)");
            self.status = "Save cancelled.".into();
            return;
        };
        if path.extension().is_none() {
            path.set_extension("ifc");
        }
        log(&format!("save: chosen {}", path.display()));
        let plan = self
            .plan
            .as_ref()
            .filter(|(g, _)| *g == self.generation)
            .map(|(_, p)| p.clone());
        let edits = self.edits.clone();
        self.busy = Some(("Saving".into(), 0.0));
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let run = || -> Result<(PathBuf, u64, String), String> {
                let plan = match plan {
                    Some(p) => p,
                    None => Arc::new(ifc_core::plan(&m, &edits)?),
                };
                let t = std::time::Instant::now();
                let tx2 = tx.clone();
                let ctx2 = ctx.clone();
                ifc_core::save_as(&m, &plan, &path, &mut |f| {
                    tx2.send(Msg::Progress("Saving".into(), f)).ok();
                    ctx2.request_repaint();
                })?;
                let size = std::fs::metadata(&path)
                    .map_err(|e| format!("the file was written but cannot be found at {}: {e}", path.display()))?
                    .len();
                let abs = std::fs::canonicalize(&path).unwrap_or(path.clone());
                let msg = format!(
                    "Saved {} in {:.1}s ({} records removed, {} changed).",
                    abs.display(),
                    t.elapsed().as_secs_f32(),
                    fmt_n(plan.deleted_count()),
                    fmt_n(plan.patched.len())
                );
                Ok((abs, size, msg))
            };
            let res = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
                Ok(r) => r,
                Err(e) => Err(format!("internal error: {}", panic_text(&e))),
            };
            match &res {
                Ok((_, size, msg)) => log(&format!("save: ok, {size} bytes. {msg}")),
                Err(e) => log(&format!("save: FAILED: {e}")),
            }
            tx.send(Msg::Saved(res)).ok();
            ctx.request_repaint();
        });
    }

    fn poll(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Progress(stage, f) => self.busy = Some((stage, f)),
                Msg::Loaded(path, res) => {
                    self.busy = None;
                    match res {
                        Ok(m) => {
                            self.status = format!(
                                "Opened {} in {:.1}s: {} entities, {} elements, schema {}.",
                                path.file_name().unwrap_or_default().to_string_lossy(),
                                m.load_seconds,
                                fmt_n(m.len()),
                                fmt_n(m.products.len()),
                                m.schema_id
                            );
                            let m = Arc::new(m);
                            self.class_colors = (0..m.type_names.len())
                                .map(|t| viewer::class_color(m.class_name(t as u16)))
                                .collect();
                            self.model = Some(m.clone());
                            self.filter_dirty = true;
                            self.start_geometry(m);
                        }
                        Err(e) => self.status = format!("Could not open {}: {e}", path.display()),
                    }
                }
                Msg::Planned(gen, res) => {
                    if gen == self.generation {
                        match res {
                            Ok(p) => {
                                if !p.warnings.is_empty() {
                                    self.status = format!("Note: {}", p.warnings.join(" "));
                                }
                                self.plan = Some((gen, Arc::new(p)));
                                self.filter_dirty = true;
                            }
                            Err(e) => self.status = format!("Error: {e}"),
                        }
                    }
                }
                Msg::GeomProgress(gen, f) => {
                    if gen == self.model_gen {
                        self.geom_progress = Some(f);
                    }
                }
                Msg::Scene(gen, scene) => {
                    if gen == self.model_gen {
                        self.geom_progress = None;
                        let unsupported: usize = scene.unsupported.iter().map(|(_, n)| n).sum();
                        self.status = format!(
                            "3D ready in {:.1}s: {} elements, {} triangles{}.",
                            scene.seconds,
                            fmt_n(scene.products_with_geometry),
                            fmt_n(scene.triangles),
                            if unsupported > 0 {
                                format!(" ({} shapes not supported yet)", fmt_n(unsupported))
                            } else {
                                String::new()
                            }
                        );
                        if let Some(v) = &mut self.viewer {
                            v.set_scene(*scene);
                        }
                        self.state_sig = (u64::MAX, 0);
                    }
                }
                Msg::Saved(res) => {
                    self.busy = None;
                    self.status = match res {
                        Ok((path, size, s)) => {
                            self.saved = Some((path, size));
                            s
                        }
                        Err(e) => {
                            self.error = Some(format!(
                                "Save failed:\n{e}\n\nDetails are in {}",
                                log_path().display()
                            ));
                            format!("Save failed: {e}")
                        }
                    };
                }
            }
        }
    }

    // ----- filtering and selection -----------------------------------------------------------

    fn current_plan(&self) -> Option<&SavePlan> {
        self.plan
            .as_ref()
            .filter(|(g, _)| *g == self.generation)
            .map(|(_, p)| p.as_ref())
    }

    fn is_hidden(&self, rec: u32) -> bool {
        hidden(&self.user_deleted, self.current_plan(), rec)
    }

    fn display_attr(&self, m: &Model, pi: u32, attr: &str) -> String {
        display_attr(&self.overrides, m, pi, attr)
    }

    fn refilter(&mut self) {
        self.filter_dirty = false;
        let Some(m) = self.model.clone() else { return };
        let q = self.search.trim().to_lowercase();
        let (deleted, plan, overrides) = (&self.user_deleted, self.current_plan(), &self.overrides);
        let (show_types, node_filter) = (self.show_types, self.node_filter);
        let visible: Vec<u32> = (0..m.products.len() as u32)
            .into_par_iter()
            .filter(|&i| {
                let p = &m.products[i as usize];
                if hidden(deleted, plan, p.rec) {
                    return false;
                }
                let f = m.flags(p.rec);
                if !show_types && f & flags::TYPE_OBJECT != 0 {
                    return false;
                }
                if let Some(n) = node_filter {
                    let own = m.spatial_of.get(&p.rec).copied();
                    let inside = (p.container != NONE && m.node_within(p.container, n))
                        || own.is_some_and(|o| o != n && m.node_within(o, n));
                    if !inside {
                        return false;
                    }
                }
                if !q.is_empty() {
                    let hit = |s: &str| s.to_lowercase().contains(&q);
                    if !(hit(&display_attr(overrides, &m, i, "Name"))
                        || hit(&display_attr(overrides, &m, i, "Tag"))
                        || hit(&p.guid)
                        || hit(m.class_name(p.class)))
                    {
                        return false;
                    }
                }
                true
            })
            .collect();
        // Live element counts for the spatial tree.
        let mut nc = vec![0u32; m.spatial.len()];
        for p in &m.products {
            if p.container == NONE
                || m.spatial_of.contains_key(&p.rec)
                || hidden(deleted, plan, p.rec)
            {
                continue;
            }
            let (mut c, mut guard) = (p.container, 0);
            while c != NONE && guard < 64 {
                nc[c as usize] += 1;
                c = m.spatial[c as usize].parent;
                guard += 1;
            }
        }
        self.node_counts = nc;
        // Class counts follow the other filters, so the list shows what each class would add.
        let mut counts: HashMap<u16, usize> = HashMap::new();
        for &i in &visible {
            *counts.entry(m.products[i as usize].class).or_default() += 1;
        }
        let mut cc: Vec<(u16, usize)> = counts.into_iter().collect();
        for &c in &self.class_filter {
            if !cc.iter().any(|(k, _)| *k == c) {
                cc.push((c, 0));
            }
        }
        cc.sort_by(|a, b| m.class_name(a.0).cmp(m.class_name(b.0)));
        self.class_counts = cc;
        self.filtered = if self.class_filter.is_empty() {
            visible
        } else {
            visible
                .into_iter()
                .filter(|&i| self.class_filter.contains(&m.products[i as usize].class))
                .collect()
        };
        let still: HashSet<u32> = self
            .selected
            .iter()
            .copied()
            .filter(|&i| !self.is_hidden(m.products[i as usize].rec))
            .collect();
        self.selected = still;
        if self.focus.is_some_and(|f| !self.selected.contains(&f)) {
            self.focus = self.selected.iter().next().copied();
        }
        self.anchor = None;
    }

    fn select_all(&mut self) {
        self.selected = self.filtered.iter().copied().collect();
        if self.focus.is_none() {
            self.focus = self.filtered.first().copied();
        }
    }

    fn delete_selected(&mut self) {
        let Some(m) = self.model.clone() else { return };
        if self.selected.is_empty() {
            return;
        }
        let mut recs: Vec<u32> = self
            .selected
            .iter()
            .map(|&i| m.products[i as usize].rec)
            .collect();
        recs.sort_unstable();
        let n = recs.len();
        self.edits.push(Edit::Delete(recs));
        self.selected.clear();
        self.focus = None;
        self.status = format!(
            "Deleted {} element(s). Nothing is written until you save. Ctrl+Z to undo.",
            fmt_n(n)
        );
        self.edits_changed();
    }

    fn undo(&mut self) {
        if let Some(e) = self.edits.pop() {
            self.status = match e {
                Edit::Delete(t) => format!("Undid deleting {} element(s).", fmt_n(t.len())),
                Edit::SetAttr { targets, attr, .. } => {
                    format!(
                        "Undid setting {attr} on {} element(s).",
                        fmt_n(targets.len())
                    )
                }
            };
            self.edits_changed();
        }
    }

    fn select_guids(&mut self) {
        let Some(m) = self.model.clone() else { return };
        let mut found = 0;
        let mut missing = 0;
        let mut first = None;
        for tok in self
            .guid_text
            .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
        {
            let tok = tok.trim().trim_matches('"').trim_matches('\'');
            if tok.is_empty() {
                continue;
            }
            match m.product_by_guid(tok) {
                Some(pi) if !self.is_hidden(m.products[pi as usize].rec) => {
                    self.selected.insert(pi);
                    first.get_or_insert(pi);
                    found += 1;
                }
                _ => missing += 1,
            }
        }
        if let Some(pi) = first {
            self.focus = Some(pi);
            // Make sure the selection is visible.
            if !self.filtered.contains(&pi) {
                self.search.clear();
                self.class_filter.clear();
                self.node_filter = None;
                let keep = self.selected.clone();
                self.refilter();
                self.selected = keep;
                self.focus = Some(pi);
            }
            self.scroll_to = self.filtered.iter().position(|&x| x == pi);
        }
        self.status = format!("Selected {found} element(s) by GlobalId; {missing} not found.");
    }

    fn apply_attr(&mut self, clear: bool) {
        let Some(m) = self.model.clone() else { return };
        let attr = self.edit_attr.clone();
        let targets: Vec<u32> = self
            .selected
            .iter()
            .map(|&i| m.products[i as usize].rec)
            .filter(|&r| m.attr_index(r, &attr).is_some())
            .collect();
        if targets.is_empty() {
            self.status = format!("None of the selected elements has a {attr} attribute.");
            return;
        }
        let value = if clear {
            Value::Null
        } else {
            Value::string(&self.edit_value)
        };
        let n = targets.len();
        self.edits.push(Edit::SetAttr {
            targets,
            attr: attr.clone(),
            value,
        });
        self.status = format!(
            "Set {attr} on {} element(s). Nothing is written until you save.",
            fmt_n(n)
        );
        self.edits_changed();
    }

    // ----- UI --------------------------------------------------------------------------------

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        let has_model = self.model.is_some();
        let idle = self.busy.is_none();
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(idle, egui::Button::new("Open…"))
                .on_hover_text("Ctrl+O")
                .clicked()
            {
                self.pick_and_open();
            }
            if ui
                .add_enabled(
                    has_model && idle,
                    egui::Button::new("Save as…"),
                )
                .on_hover_text("Ctrl+S")
                .clicked()
            {
                self.want_save = true;
            }
            if ui
                .add_enabled(!self.edits.is_empty(), egui::Button::new("Undo"))
                .on_hover_text("Ctrl+Z")
                .clicked()
            {
                self.undo();
            }
            ui.separator();
            let n = self.selected.len();
            if ui
                .add_enabled(
                    n > 0,
                    egui::Button::new(format!("Delete selected ({})", fmt_n(n))),
                )
                .on_hover_text("Delete key")
                .clicked()
            {
                self.delete_selected();
            }
            if ui
                .add_enabled(
                    has_model,
                    egui::Button::new(format!("Select all shown ({})", fmt_n(self.filtered.len()))),
                )
                .on_hover_text("Ctrl+A")
                .clicked()
            {
                self.select_all();
            }
            if ui
                .add_enabled(n > 0, egui::Button::new("Clear selection"))
                .on_hover_text("Esc")
                .clicked()
            {
                self.selected.clear();
                self.focus = None;
            }
            if ui
                .add_enabled(has_model, egui::Button::new("Select by GlobalId…"))
                .clicked()
            {
                self.guid_dialog = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("About").clicked() {
                    self.about = true;
                }
            });
        });
    }

    fn pick_and_open(&mut self) {
        self.want_open = true;
    }

    fn open_dialog(&mut self, frame: &eframe::Frame) {
        if let Some(p) = rfd::FileDialog::new()
            .set_parent(frame)
            .add_filter("IFC", &["ifc", "IFC"])
            .pick_file()
        {
            self.open_file(p);
        }
    }

    fn bottom_bar(&mut self, ui: &mut egui::Ui) {
        // Right side first, so a long status message is cut short instead of overlapping it.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if !self.edits.is_empty() {
                let removed = match &self.plan {
                    Some((g, p)) if *g == self.generation => {
                        format!(
                            " · {} records will be removed on save",
                            fmt_n(p.deleted_count())
                        )
                    }
                    _ => " · working out what to remove…".into(),
                };
                ui.label(
                    egui::RichText::new(format!("{} pending change(s){removed}", self.edits.len()))
                        .strong(),
                );
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                if let Some((stage, f)) = &self.busy {
                    ui.add(
                        egui::ProgressBar::new(*f)
                            .desired_width(260.0)
                            .text(format!("{stage}… {:.0}%", f * 100.0))
                            .animate(true),
                    );
                } else {
                    ui.add(egui::Label::new(&self.status).truncate())
                        .on_hover_text(&self.status);
                }
            });
        });
    }

    fn left_panel(&mut self, ui: &mut egui::Ui) {
        let Some(m) = self.model.clone() else {
            ui.label("No file open.");
            return;
        };
        ui.heading("Spatial structure");
        let all = ui
            .selectable_label(self.node_filter.is_none(), "All")
            .on_hover_text("Show elements from everywhere");
        if all.clicked() {
            self.node_filter = None;
            self.filter_dirty = true;
        }
        egui::ScrollArea::vertical()
            .id_salt("tree")
            .max_height(ui.available_height() * 0.45)
            .show(ui, |ui| {
                for r in m.spatial_roots() {
                    self.tree_node(ui, &m, r, 0);
                }
            });
        ui.separator();
        ui.horizontal(|ui| {
            ui.heading("Classes");
            if !self.class_filter.is_empty() && ui.small_button("clear").clicked() {
                self.class_filter.clear();
                self.filter_dirty = true;
            }
        });
        if ui
            .checkbox(&mut self.show_types, "Include type objects")
            .changed()
        {
            self.filter_dirty = true;
        }
        egui::ScrollArea::vertical()
            .id_salt("classes")
            .show(ui, |ui| {
                let counts = self.class_counts.clone();
                for (c, n) in counts {
                    let mut on = self.class_filter.contains(&c);
                    if ui
                        .checkbox(&mut on, format!("{}  ({})", m.class_name(c), fmt_n(n)))
                        .changed()
                    {
                        if on {
                            self.class_filter.insert(c);
                        } else {
                            self.class_filter.remove(&c);
                        }
                        self.filter_dirty = true;
                    }
                }
            });
    }

    fn tree_node(&mut self, ui: &mut egui::Ui, m: &Model, n: u32, depth: usize) {
        let node = &m.spatial[n as usize];
        let label = format!(
            "{} {}  ({})",
            m.class_name(node.class).trim_start_matches("Ifc"),
            if node.name.is_empty() {
                "-"
            } else {
                &node.name
            },
            fmt_n(
                self.node_counts
                    .get(n as usize)
                    .copied()
                    .unwrap_or(node.count) as usize
            )
        );
        let selected = self.node_filter == Some(n);
        if node.children.is_empty() {
            ui.horizontal(|ui| {
                ui.add_space(ui.spacing().indent);
                if ui.selectable_label(selected, label).clicked() {
                    self.node_filter = Some(n);
                    self.filter_dirty = true;
                }
            });
            return;
        }
        let id = ui.make_persistent_id(("node", n));
        egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, depth < 3)
            .show_header(ui, |ui| {
                if ui.selectable_label(selected, label).clicked() {
                    self.node_filter = Some(n);
                    self.filter_dirty = true;
                }
            })
            .body(|ui| {
                for &c in &node.children {
                    self.tree_node(ui, m, c, depth + 1);
                }
            });
    }

    fn table(&mut self, ui: &mut egui::Ui) {
        let Some(m) = self.model.clone() else {
            ui.centered_and_justified(|ui| {
                ui.label(
                    egui::RichText::new("Open an IFC file (Ctrl+O) or drop it here").size(18.0),
                );
            });
            return;
        };
        ui.horizontal(|ui| {
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text("Search name, tag, GlobalId or class")
                    .desired_width(320.0),
            );
            if r.changed() {
                self.filter_dirty = true;
            }
            if !self.search.is_empty() && ui.small_button("x").clicked() {
                self.search.clear();
                self.filter_dirty = true;
            }
            ui.label(format!(
                "{} shown · {} selected",
                fmt_n(self.filtered.len()),
                fmt_n(self.selected.len())
            ));
        });
        ui.separator();

        let mut clicked: Option<(usize, u32)> = None;
        let mut table = TableBuilder::new(ui)
            .striped(true)
            .resizable(true)
            .sense(egui::Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::initial(150.0).at_least(60.0).clip(true))
            .column(Column::initial(260.0).at_least(60.0).clip(true))
            .column(Column::initial(110.0).at_least(40.0).clip(true))
            .column(Column::initial(170.0).at_least(60.0).clip(true))
            .column(Column::remainder().at_least(100.0).clip(true));
        if let Some(r) = self.scroll_to.take() {
            table = table.scroll_to_row(r, Some(egui::Align::Center));
        }
        let filtered = &self.filtered;
        let selected = &self.selected;
        table
            .header(22.0, |mut h| {
                for t in ["Class", "Name", "Tag", "Container", "GlobalId"] {
                    h.col(|ui| {
                        ui.strong(t);
                    });
                }
            })
            .body(|body| {
                body.rows(20.0, filtered.len(), |mut row| {
                    let ri = row.index();
                    let pi = filtered[ri];
                    let p = &m.products[pi as usize];
                    row.set_selected(selected.contains(&pi));
                    let cell = |row: &mut egui_extras::TableRow, text: String| {
                        row.col(|ui| {
                            ui.add(egui::Label::new(text).truncate().selectable(false));
                        });
                    };
                    cell(&mut row, m.class_name(p.class).to_string());
                    cell(&mut row, self.display_attr(&m, pi, "Name"));
                    cell(&mut row, self.display_attr(&m, pi, "Tag"));
                    let cont = if p.container == NONE {
                        String::new()
                    } else {
                        m.spatial[p.container as usize].name.clone()
                    };
                    cell(&mut row, cont);
                    cell(&mut row, p.guid.to_string());
                    if row.response().clicked() {
                        clicked = Some((ri, pi));
                    }
                });
            });

        if let Some((ri, pi)) = clicked {
            let mods = ui.input(|i| i.modifiers);
            if mods.shift {
                let a = self.anchor.unwrap_or(ri);
                let (lo, hi) = if a <= ri { (a, ri) } else { (ri, a) };
                if !mods.command {
                    self.selected.clear();
                }
                self.selected.extend(self.filtered[lo..=hi].iter().copied());
                self.focus = Some(pi);
            } else if mods.command {
                if self.selected.remove(&pi) {
                    // Unselected: show another selected element, if any.
                    if self.focus == Some(pi) {
                        self.focus = self.selected.iter().next().copied();
                    }
                } else {
                    self.selected.insert(pi);
                    self.focus = Some(pi);
                }
                self.anchor = Some(ri);
            } else {
                self.selected.clear();
                self.selected.insert(pi);
                self.anchor = Some(ri);
                self.focus = Some(pi);
            }
        }
    }

    fn properties(&mut self, ui: &mut egui::Ui) {
        let Some(m) = self.model.clone() else { return };
        let Some(pi) = self.focus else {
            ui.heading("Properties");
            ui.label("Click an element to see its properties.");
            return;
        };
        let p = m.products[pi as usize].clone();
        let rec = p.rec;
        ui.heading(m.class_name(p.class));
        ui.label(egui::RichText::new(self.display_attr(&m, pi, "Name")).strong());
        ui.label(format!("#{}  ·  {}", m.id(rec), p.guid));
        ui.separator();

        // Edit box for text attributes.
        let ent = m.entity(rec);
        let text_attrs: Vec<String> = ent
            .map(|e| {
                m.schema
                    .def(e)
                    .attrs
                    .iter()
                    .filter(|a| TEXT_TYPES.contains(&a.ty.as_str()) && a.name != "GlobalId")
                    .map(|a| a.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        if !text_attrs.is_empty() {
            if !text_attrs.contains(&self.edit_attr) {
                self.edit_attr = text_attrs
                    .iter()
                    .find(|a| *a == "Name")
                    .cloned()
                    .unwrap_or_else(|| text_attrs[0].clone());
            }
            let key = (rec, self.edit_attr.clone());
            if self.edit_for.as_ref() != Some(&key) {
                self.edit_value = self
                    .overrides
                    .get(&(rec, self.edit_attr.to_ascii_lowercase()))
                    .cloned()
                    .unwrap_or_else(|| {
                        m.attr(rec, &self.edit_attr)
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                    });
                self.edit_for = Some(key);
            }
            ui.strong(format!("Edit ({} selected)", fmt_n(self.selected.len())));
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("edit_attr")
                    .selected_text(&self.edit_attr)
                    .show_ui(ui, |ui| {
                        for a in &text_attrs {
                            ui.selectable_value(&mut self.edit_attr, a.clone(), a);
                        }
                    });
                ui.add(
                    egui::TextEdit::singleline(&mut self.edit_value).desired_width(f32::INFINITY),
                );
            });
            ui.horizontal(|ui| {
                if ui.button("Apply to selected").clicked() {
                    self.apply_attr(false);
                }
                if ui
                    .button("Clear value")
                    .on_hover_text("Set the attribute to empty ($)")
                    .clicked()
                {
                    self.apply_attr(true);
                }
            });
            ui.separator();
        }

        egui::ScrollArea::vertical()
            .id_salt("props")
            .show(ui, |ui| {
                egui::CollapsingHeader::new("Attributes")
                    .default_open(true)
                    .show(ui, |ui| {
                        let params = m.params(rec).unwrap_or_default();
                        let defs = ent.map(|e| &m.schema.def(e).attrs);
                        egui::Grid::new("attrs")
                            .num_columns(2)
                            .striped(true)
                            .show(ui, |ui| {
                                for (i, v) in params.iter().enumerate() {
                                    let name = defs
                                        .and_then(|d| d.get(i))
                                        .map(|a| a.name.clone())
                                        .unwrap_or_else(|| format!("[{i}]"));
                                    let text =
                                        match self.overrides.get(&(rec, name.to_ascii_lowercase()))
                                        {
                                            Some(o) => format!("{o}  (edited)"),
                                            None => match v {
                                                Value::Ref(id) => match m.idx_of(*id) {
                                                    Some(t) => format!(
                                                        "#{id} {}",
                                                        m.class_name(m.recs[t as usize].ty)
                                                    ),
                                                    None => format!("#{id} (missing)"),
                                                },
                                                _ => v.display(),
                                            },
                                        };
                                    ui.label(name);
                                    ui.add(egui::Label::new(text).wrap());
                                    ui.end_row();
                                }
                            });
                    });
                if self.focus_psets.as_ref().map(|(r, _)| *r) != Some(rec) {
                    self.focus_psets = Some((rec, m.property_sets(rec)));
                }
                if let Some((_, psets)) = &self.focus_psets {
                    for (k, ps) in psets.iter().enumerate() {
                        let title = format!(
                            "{}{}",
                            if ps.name.is_empty() {
                                &ps.class
                            } else {
                                &ps.name
                            },
                            if ps.from_type { "  (from type)" } else { "" }
                        );
                        egui::CollapsingHeader::new(title)
                            .id_salt(("pset", k))
                            .default_open(true)
                            .show(ui, |ui| {
                                egui::Grid::new(("pgrid", k))
                                    .num_columns(2)
                                    .striped(true)
                                    .show(ui, |ui| {
                                        for (n, v) in &ps.props {
                                            ui.label(n);
                                            ui.add(egui::Label::new(v).wrap());
                                            ui.end_row();
                                        }
                                    });
                            });
                    }
                }
            });
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        if self.guid_dialog {
            let mut open = true;
            let mut go = false;
            egui::Window::new("Select by GlobalId").open(&mut open).default_width(420.0).show(ctx, |ui| {
                ui.label(
                    "Paste one or more GlobalIds (for example copied from BIMvision or Trimble Connect), \
                     separated by spaces, commas or new lines.",
                );
                ui.add(egui::TextEdit::multiline(&mut self.guid_text).desired_rows(8).desired_width(f32::INFINITY));
                ui.horizontal(|ui| {
                    if ui.button("Add to selection").clicked() {
                        go = true;
                    }
                    if ui.button("Clear text").clicked() {
                        self.guid_text.clear();
                    }
                });
            });
            if go {
                self.select_guids();
            }
            self.guid_dialog = open;
        }
        if self.about {
            egui::Window::new("About IFC-Rustify")
                .open(&mut self.about)
                .collapsible(false)
                .show(ctx, |ui| {
                    ui.label(format!("IFC-Rustify {}", env!("CARGO_PKG_VERSION")));
                    ui.label("Fast viewing and editing of very large IFC files.");
                    ui.label(
                        "Edits are kept in memory and written only when you choose Save as. \
                     The original file is never changed.",
                    );
                    ui.hyperlink("https://github.com/Alireza-9631/IFC-Rustify");
                });
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if let Some(p) = ctx.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf()))
        {
            self.open_file(p);
        }
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        use egui::{Key, Modifiers};
        let (fit, hide, iso, show_all) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::F),
                i.consume_key(Modifiers::NONE, Key::H),
                i.consume_key(Modifiers::NONE, Key::I),
                i.consume_key(Modifiers::SHIFT, Key::H),
            )
        });
        if fit {
            self.fit_3d();
        }
        if hide {
            self.hide_selected();
        }
        if iso {
            self.isolate_selected();
        }
        if show_all {
            self.show_all_3d();
        }
        let (del, undo, all, save, open, esc) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::Delete),
                i.consume_key(Modifiers::COMMAND, Key::Z),
                i.consume_key(Modifiers::COMMAND, Key::A),
                i.consume_key(Modifiers::COMMAND, Key::S),
                i.consume_key(Modifiers::COMMAND, Key::O),
                i.consume_key(Modifiers::NONE, Key::Escape),
            )
        });
        if del {
            self.delete_selected();
        }
        if undo {
            self.undo();
        }
        if all {
            self.select_all();
        }
        if save && self.model.is_some() {
            self.want_save = true;
        }
        if open && self.busy.is_none() {
            self.pick_and_open();
        }
        if esc {
            self.selected.clear();
            self.focus = None;
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll();
        self.shortcuts(&ctx);
        if self.filter_dirty {
            self.refilter();
        }
        let title = match &self.model {
            Some(m) => format!(
                "IFC-Rustify — {}{}",
                m.path.file_name().unwrap_or_default().to_string_lossy(),
                if self.edits.is_empty() { "" } else { " •" }
            ),
            None => "IFC-Rustify".into(),
        };
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));

        egui::Panel::top("top").show(ui, |ui| {
            ui.add_space(4.0);
            self.top_bar(ui);
            ui.add_space(2.0);
        });
        egui::Panel::bottom("bottom").show(ui, |ui| self.bottom_bar(ui));
        egui::Panel::left("left")
            .resizable(true)
            .default_size(270.0)
            .min_size(200.0)
            .show(ui, |ui| self.left_panel(ui));
        egui::Panel::right("right")
            .resizable(true)
            .default_size(360.0)
            .min_size(280.0)
            .show(ui, |ui| self.properties(ui));
        egui::CentralPanel::default().show(ui, |ui| {
            if self.viewer.is_some() && self.model.is_some() && self.show_3d {
                let h = ui.available_height();
                egui::Panel::bottom("table_panel")
                    .resizable(true)
                    .default_size(h * 0.4)
                    .min_size(120.0)
                    .show(ui, |ui| self.table(ui));
                self.view_3d(ui);
            } else {
                self.table(ui);
            }
        });
        self.sync_3d();
        if let Some(e) = self.error.clone() {
            let mut open = true;
            egui::Window::new("Error").collapsible(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).open(&mut open).show(&ctx, |ui| {
                ui.label(e);
                if ui.button("OK").clicked() {
                    self.error = None;
                }
            });
            if !open {
                self.error = None;
            }
        }
        if let Some((path, size)) = self.saved.clone() {
            let mut open = true;
            let mut close = false;
            egui::Window::new("Saved").collapsible(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).open(&mut open).show(&ctx, |ui| {
                ui.label("The edited model was saved to:");
                ui.monospace(path.display().to_string());
                ui.label(format!("Size: {:.1} MB", size as f64 / 1e6));
                ui.horizontal(|ui| {
                    if ui.button("Show in folder").clicked() {
                        show_in_folder(&path);
                    }
                    if ui.button("OK").clicked() {
                        close = true;
                    }
                });
            });
            if !open || close {
                self.saved = None;
            }
        }
        if let Some((stage, f)) = self.busy.clone().filter(|(s, _)| s == "Saving") {
            egui::Window::new("Saving")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(&ctx, |ui| {
                    ui.label(format!("{stage}… do not close the app."));
                    ui.add(egui::ProgressBar::new(f).show_percentage().desired_width(300.0));
                });
        }
        if std::mem::take(&mut self.want_save) {
            self.save(frame);
        }
        if std::mem::take(&mut self.want_open) && self.busy.is_none() {
            self.open_dialog(frame);
        }
        self.dialogs(&ctx);
    }
}

fn hidden(deleted: &HashSet<u32>, plan: Option<&SavePlan>, rec: u32) -> bool {
    // Once planned, the plan decides: it may keep some selected records (the project, and
    // storeys that still hold elements).
    match plan {
        Some(p) => p.deleted[rec as usize],
        None => deleted.contains(&rec),
    }
}

/// Name or Tag of a product, with pending edits applied.
fn display_attr(
    overrides: &HashMap<(u32, String), String>,
    m: &Model,
    pi: u32,
    attr: &str,
) -> String {
    let p = &m.products[pi as usize];
    if let Some(v) = overrides.get(&(p.rec, attr.to_ascii_lowercase())) {
        return v.clone();
    }
    match attr {
        "Name" => p.name.to_string(),
        "Tag" => p.tag.to_string(),
        _ => String::new(),
    }
}

fn fmt_n(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}
