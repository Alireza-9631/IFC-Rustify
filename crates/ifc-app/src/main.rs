//! IFC-Rustify desktop app (Phase 1: element table, filters, properties, delete and edit).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use egui_extras::{Column, TableBuilder};
use ifc_core::query::{Cond, Field, Op};
use ifc_core::{model::flags, Edit, Model, PropertySet, SavePlan, Value, NONE};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{mpsc, Arc};

mod smooth;
mod viewer;
use viewer::{GpuScene, ViewEvent, Viewer};

/// Diagnostic log in the temp folder (%TEMP%\\IFC-Rustify.log on Windows).
fn log_path() -> PathBuf {
    std::env::temp_dir().join("IFC-Rustify.log")
}

/// Marker file: present when the user chose the light 3D background.
fn light_background_path() -> Option<PathBuf> {
    let dir = if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA")?)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))?
    };
    Some(dir.join("IFC-Rustify").join("light-background"))
}

fn save_light_background(on: bool) {
    let Some(path) = light_background_path() else {
        return;
    };
    let res = if on {
        std::fs::create_dir_all(path.parent().unwrap_or(&path))
            .and_then(|_| std::fs::write(&path, ""))
    } else {
        std::fs::remove_file(&path)
    };
    if let Err(e) = res {
        log(&format!("could not save the background choice: {e}"));
    }
}

fn log(msg: &str) {
    use std::io::Write;
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path())
    {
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
            if let Some(v) = &mut app.viewer {
                v.set_light_background(light_background_path().is_some_and(|p| p.exists()));
            }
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
    Scene(u64, Box<GpuScene>, Vec<u32>),
    Found(u64, FindAction, String, Vec<bool>),
    Names(u64, Vec<String>),
}

/// What to do with the elements a search finds.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FindAction {
    Select,
    Add,
    Remove,
    Filter,
}

/// One condition row in the Find window.
#[derive(Clone)]
struct FindRow {
    field: String,
    op: Op,
    value: String,
}

impl FindRow {
    fn cond(&self) -> Option<Cond> {
        let f = self.field.trim();
        if f.is_empty() {
            return None;
        }
        Some(Cond {
            field: Field::parse(f),
            op: self.op,
            value: self.value.trim().to_string(),
        })
    }
}

/// Attribute types offered for text editing.
const TEXT_TYPES: &[&str] = &["IfcLabel", "IfcText", "IfcIdentifier"];

/// The window that edits a property.
struct PropDialog {
    pset: String,
    name: String,
    /// What the clicked element has: the value as saved (it tells the type) and as shown.
    old: Value,
    /// The values it may have, if there is a list of them.
    choices: Option<Vec<String>>,
    shown: String,
    text: String,
    error: String,
    /// The text field still needs the keyboard focus.
    fresh: bool,
}

/// The window that adds a property.
#[derive(Default)]
struct AddDialog {
    /// Choose from the standard ones.
    standard: bool,
    pset: String,
    name: String,
    /// See [`ifc_core::NewProp::parse`].
    kind: String,
    text: String,
    search: String,
    error: String,
    done: String,
    /// The standard sets that fit the selection.
    sets: Vec<&'static ifc_core::templates::Template>,
    /// The selection they are for.
    fits: Option<(usize, Option<u32>)>,
}

/// Value types offered for own properties.
const KINDS: &[(&str, &str)] = &[
    ("Text", "IfcLabel"),
    ("Long text", "IfcText"),
    ("Yes / no", "IfcBoolean"),
    ("Whole number", "IfcInteger"),
    ("Number", "IfcReal"),
    ("Length", "IfcLengthMeasure"),
    ("Area", "IfcAreaMeasure"),
    ("Volume", "IfcVolumeMeasure"),
    ("Mass", "IfcMassMeasure"),
    ("Angle", "IfcPlaneAngleMeasure"),
];

/// Section planes of the 3D view and their controls.
#[derive(Default)]
struct Sections {
    on: bool,
    planes: Vec<SectionPlane>,
    /// The next click in the 3D view chooses the face for the last plane.
    pick_face: bool,
}

struct SectionPlane {
    label: &'static str,
    on: bool,
    normal: [f64; 3],
    pos: f64,
    /// Cut away what is below instead of above.
    flip: bool,
    /// Extent of the model along the normal.
    range: [f64; 2],
    /// The user has chosen the position.
    placed: bool,
}

impl SectionPlane {
    fn new(label: &'static str, normal: [f64; 3], b: [f32; 6]) -> Self {
        let (mut lo, mut hi) = (0.0, 0.0);
        for k in 0..3 {
            let (x, y) = (normal[k] * b[k] as f64, normal[k] * b[k + 3] as f64);
            lo += x.min(y);
            hi += x.max(y);
        }
        SectionPlane {
            label,
            on: false,
            normal,
            pos: (lo + hi) / 2.0,
            flip: false,
            range: [lo, hi],
            placed: false,
        }
    }

    /// Moves the plane through the middle of a box.
    fn centre_on(&mut self, b: [f32; 6]) {
        self.pos = (0..3)
            .map(|k| self.normal[k] * (b[k] as f64 + b[k + 3] as f64) / 2.0)
            .sum();
    }

    fn plane(&self) -> viewer::Plane {
        let s = if self.flip { -1.0 } else { 1.0 };
        viewer::Plane {
            normal: self.normal.map(|x| x * s),
            pos: self.pos * s,
        }
    }
}

impl Sections {
    fn new(b: [f32; 6]) -> Self {
        if !b.iter().all(|x| x.is_finite()) {
            return Sections::default();
        }
        let mut height = SectionPlane::new("Height", [0.0, 0.0, 1.0], b);
        height.on = true;
        Sections {
            on: false,
            planes: vec![
                height,
                SectionPlane::new("X", [1.0, 0.0, 0.0], b),
                SectionPlane::new("Y", [0.0, 1.0, 0.0], b),
                SectionPlane::new("Face", [0.0, 0.0, 1.0], b),
            ],
            pick_face: false,
        }
    }
}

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
    prop_dialog: Option<PropDialog>,
    add_dialog: Option<AddDialog>,
    guid_dialog: bool,
    guid_text: String,
    about: bool,
    /// Dialogs are opened at the end of the frame, attached to the main window.
    want_save: bool,
    want_open: bool,
    error: Option<String>,
    saved: Option<(PathBuf, u64)>,

    // Find by data.
    find_open: bool,
    find_rows: Vec<FindRow>,
    find_in_shown: bool,
    /// Property names in the model (`Pset.Property`), for suggestions.
    find_names: Option<Vec<String>>,
    /// Table filter from a search: description and match per product.
    data_filter: Option<(String, Arc<Vec<bool>>)>,

    // 3D view.
    viewer: Option<Viewer>,
    model_gen: u64,
    geom_progress: Option<f32>,
    show_3d: bool,
    show_spaces: bool,
    filters_3d: bool,
    /// Show everything but the selection faintly.
    fade_others: bool,
    sections: Sections,
    hidden_3d: HashSet<u32>,
    isolate_3d: Option<HashSet<u32>>,
    class_colors: Vec<u32>,
    /// Per product: its colour from the file, or NO_COLOR.
    file_colors: Vec<u32>,
    /// Draw elements in their colours from the file (else by class).
    use_file_colors: bool,
    state_sig: (u64, u64),
    /// Last colours and visibility sent to the viewer, per product.
    state_3d: Vec<u32>,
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
            prop_dialog: None,
            add_dialog: None,
            guid_dialog: false,
            guid_text: String::new(),
            about: false,
            want_save: false,
            want_open: false,
            error: None,
            saved: None,
            find_open: false,
            find_rows: vec![FindRow {
                field: "Anything".into(),
                op: Op::Contains,
                value: String::new(),
            }],
            find_in_shown: true,
            find_names: None,
            data_filter: None,
            state_3d: Vec::new(),
            viewer: None,
            model_gen: 0,
            geom_progress: None,
            show_3d: true,
            show_spaces: false,
            filters_3d: true,
            fade_others: false,
            sections: Sections::default(),
            hidden_3d: HashSet::new(),
            isolate_3d: None,
            class_colors: Vec::new(),
            file_colors: Vec::new(),
            use_file_colors: true,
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
        self.sections = Sections::default();
        self.edits.clear();
        self.prop_dialog = None;
        self.add_dialog = None;
        self.edits_changed();
        self.selected.clear();
        self.focus = None;
        self.focus_psets = None;
        self.class_filter.clear();
        self.node_filter = None;
        self.filtered.clear();
        self.data_filter = None;
        self.find_names = None;
        self.state_3d.clear();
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
                Edit::SetProp { .. } | Edit::AddProp { .. } => {}
            }
        }
        self.filter_dirty = true;
        self.edit_for = None;
        self.focus_psets = None;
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
            let mut g = ifc_core::geometry::build(&m, &move |f| {
                tx2.send(Msg::GeomProgress(gen, f)).ok();
                ctx2.request_repaint();
            });
            let colors = std::mem::take(&mut g.product_colors);
            let scene = GpuScene::upload(&device, g);
            tx.send(Msg::Scene(gen, Box::new(scene), colors)).ok();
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
        let fade = self.fade_others && !self.selected.is_empty();
        let state: Vec<u32> = (0..m.products.len())
            .into_par_iter()
            .map(|i| {
                let p = &m.products[i];
                let file = self
                    .file_colors
                    .get(i)
                    .copied()
                    .filter(|&c| self.use_file_colors && c != ifc_core::geometry::NO_COLOR);
                let file = file.map(|c| c & 0xffffff | viewer::transparency(c >> 24));
                let mut s = file.unwrap_or_else(|| {
                    self.class_colors
                        .get(p.class as usize)
                        .copied()
                        .unwrap_or(0xaaaaaa)
                });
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
                    // A selected element is always solid.
                    s = s & (viewer::FADED - 1) | viewer::SELECTED;
                } else if fade {
                    s = s & (viewer::FADED - 1) | viewer::FADED;
                }
                s
            })
            .collect();
        v.set_state(&state);
        self.state_3d = state;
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

    /// The last measurement in detail.
    fn measure_bar(&mut self, ui: &mut egui::Ui) {
        let Some(v) = self.viewer.as_mut().filter(|v| v.measuring) else {
            return;
        };
        let Some(unit) = v.scene.as_ref().map(|s| s.geometry.unit) else {
            return;
        };
        ui.horizontal_wrapped(|ui| {
            let Some(m) = v.measures.last() else {
                ui.weak("Nothing measured yet.");
                return;
            };
            let text = |x: f64| viewer::length_text(x * unit);
            let [x, y, z] = m.delta().map(text);
            ui.strong(format!("Distance {}", text(m.distance())));
            ui.separator();
            ui.label(format!("X {x}  ·  Y {y}  ·  Height {z}"));
            if let Some(g) = m.gap() {
                ui.separator();
                ui.label(format!("Between the faces {}", text(g)))
                    .on_hover_text(
                        "The two faces are parallel: the shortest distance between them",
                    );
            }
            ui.separator();
            if ui.button("Remove last").clicked() {
                v.measures.pop();
            }
            if ui.button("Remove all").clicked() {
                v.measures.clear();
            }
        });
    }

    /// When sections are switched on: planes the user has not moved go to the selection.
    fn section_start(&mut self) {
        if let (true, Some(b)) = (self.sections.on, self.selection_bounds()) {
            let planes = self.sections.planes.iter_mut().filter(|s| !s.placed);
            planes.for_each(|s| s.centre_on(b));
        }
    }

    /// One control per section plane, under the 3D toolbar.
    fn section_bar(&mut self, ui: &mut egui::Ui) {
        let origin = self
            .viewer
            .as_ref()
            .and_then(|v| v.scene.as_ref())
            .map_or([0.0; 3], |s| s.geometry.origin);
        let selection = self.selection_bounds();
        // Planes the user has not moved yet start at the selected elements.
        if let Some(b) = selection {
            for s in self
                .sections
                .planes
                .iter_mut()
                .filter(|s| !s.on && !s.placed)
            {
                s.centre_on(b);
            }
        }
        let mut look = None;
        let last = self.sections.planes.len().saturating_sub(1);
        ui.horizontal_wrapped(|ui| {
            for (k, s) in self.sections.planes.iter_mut().enumerate() {
                if k > 0 {
                    ui.separator();
                }
                ui.checkbox(&mut s.on, s.label);
                if k == last {
                    // No face chosen yet: ask for one.
                    if s.on && !s.placed {
                        s.on = false;
                        self.sections.pick_face = true;
                    }
                    let r = ui.toggle_value(&mut self.sections.pick_face, "Pick face…");
                    if r.on_hover_text("Click a face in the 3D view to cut parallel to it, for buildings that are not aligned with X and Y").changed() {
                        s.on = false;
                    }
                }
                if !s.on {
                    continue;
                }
                // Shown in the coordinates of the file.
                let offset: f64 = s.normal.iter().zip(origin).map(|(a, b)| a * b).sum();
                let size = (s.range[1] - s.range[0]).max(1e-9);
                let mut pos = s.pos + offset;
                let range = s.range[0] + offset..=s.range[1] + offset;
                ui.spacing_mut().slider_width = 150.0;
                ui.add(egui::Slider::new(&mut pos, range.clone()).show_value(false));
                ui.add(
                    egui::DragValue::new(&mut pos)
                        .range(range)
                        .speed(size / 2000.0)
                        .max_decimals(if size > 1000.0 { 0 } else { 3 }),
                )
                .on_hover_text("Drag for fine steps, or click and type");
                if pos - offset != s.pos {
                    s.pos = pos - offset;
                    s.placed = true;
                }
                ui.toggle_value(&mut s.flip, "Flip")
                    .on_hover_text("Show the other side");
                if ui
                    .button("Look")
                    .on_hover_text("Turn the view straight at the cut")
                    .clicked()
                {
                    look = Some(s.plane().normal);
                }
            }
            ui.separator();
            if ui
                .add_enabled(selection.is_some(), egui::Button::new("To selection"))
                .on_hover_text("Move the planes through the middle of the selected elements")
                .clicked()
            {
                let planes = self.sections.planes.iter_mut().filter(|s| s.on);
                planes.for_each(|s| s.centre_on(selection.unwrap()));
            }
        });
        if let (Some(n), Some(v)) = (look, self.viewer.as_mut()) {
            v.look_along(n);
        }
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
                .checkbox(&mut self.use_file_colors, "File colours")
                .on_hover_text(
                    "Colours from the file (styles of the shapes or their materials). \
                     Off: colour by class.",
                )
                .changed()
            {
                self.touch_3d();
            }
            if ui
                .checkbox(&mut self.fade_others, "Fade others")
                .on_hover_text("Make everything but the selected elements see-through (T)")
                .changed()
            {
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
            if let Some(v) = self.viewer.as_mut() {
                let mut light = v.light_background();
                if ui
                    .checkbox(&mut light, "Light background")
                    .on_hover_text("White background in the 3D view (off: dark)")
                    .changed()
                {
                    v.set_light_background(light);
                    save_light_background(light);
                }
            }
            if let Some(f) = self.geom_progress {
                ui.add(
                    egui::ProgressBar::new(f)
                        .desired_width(160.0)
                        .text(format!("Building 3D… {:.0}%", f * 100.0)),
                );
            }
            if let Some(v) = self.viewer.as_mut() {
                ui.separator();
                ui.toggle_value(&mut v.box_mode, "Box select")
                    .on_hover_text(
                        "Drag a box to select (B).\n\
                         Left to right: elements fully inside.\n\
                         Right to left: elements the box touches.\n\
                         Ctrl: add to selection · Alt: remove from selection",
                    );
            }
            if !self.sections.planes.is_empty()
                && ui
                    .toggle_value(&mut self.sections.on, "Section")
                    .on_hover_text("Cut the model open with section planes (X)")
                    .changed()
            {
                self.sections.pick_face = false;
                self.section_start();
            }
            if let Some(v) = self.viewer.as_mut() {
                if ui
                    .toggle_value(&mut v.measuring, "Measure")
                    .on_hover_text("Click two points to measure between them (M)")
                    .changed()
                {
                    v.measure_from = None;
                }
            }
            let measuring = self.viewer.as_ref().filter(|v| v.measuring);
            let hint = if self.sections.pick_face {
                "Click a face to cut along it"
            } else if let Some(v) = measuring {
                if v.measure_from.is_some() {
                    "Click the second point · Esc: cancel"
                } else {
                    "Click the first point (corners and edges attract)"
                }
            } else if self.viewer.as_ref().is_some_and(|v| v.box_mode) {
                "Drag right: fully inside · Drag left: touching · Ctrl: add · Alt: remove · Right-drag: pan"
            } else {
                "Drag: orbit · Right/Shift+drag: pan · Wheel: zoom · Click: select"
            };
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add(egui::Label::new(egui::RichText::new(hint).weak()).truncate());
            });
        });
        if self.sections.on {
            self.section_bar(ui);
        }
        self.measure_bar(ui);
        let Some(v) = self.viewer.as_mut() else {
            return;
        };
        let mut planes = [None; viewer::MAX_PLANES];
        if self.sections.on {
            for (p, s) in planes.iter_mut().zip(&self.sections.planes) {
                *p = s.on.then(|| s.plane());
            }
        }
        v.set_planes(planes);
        let event = v.ui(ui);
        if let (true, Some(ViewEvent::Picked { product, at, .. })) =
            (self.sections.pick_face, &event)
        {
            let hit = product.and_then(|p| v.surface_at(p, *at));
            if let (Some(h), Some(b)) = (hit, v.scene.as_ref().map(|s| s.bounds)) {
                let mut s = SectionPlane::new("Face", h.normal, b);
                s.pos = h.normal.iter().zip(h.point).map(|(a, b)| a * b).sum();
                s.on = true;
                s.placed = true;
                *self.sections.planes.last_mut().unwrap() = s;
                self.sections.pick_face = false;
                self.status = "Drag the Face slider to cut into the element.".into();
                ui.ctx().request_repaint();
            }
            return;
        }
        if let (true, Some(ViewEvent::Picked { at, .. })) = (v.measuring, &event) {
            // Corners and edges within 12 points on the screen attract the click.
            let reach = 12.0 * ui.ctx().pixels_per_point();
            if let Some(h) = v.measure_point(*at, reach) {
                match v.measure_from.take() {
                    None => v.measure_from = Some(h),
                    Some(a) => v.measures.push(viewer::Measure { a, b: h }),
                }
                ui.ctx().request_repaint();
            }
            return;
        }
        if let Some(ViewEvent::Boxed {
            rect,
            window,
            touched,
            add,
            remove,
        }) = event
        {
            self.box_select(rect, window, touched, add, remove);
        } else if let Some(ViewEvent::Picked { product, add, .. }) = event {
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
                    .map_err(|e| {
                        format!(
                            "the file was written but cannot be found at {}: {e}",
                            path.display()
                        )
                    })?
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
                            self.file_colors.clear();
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
                Msg::Found(gen, action, desc, hits) => {
                    self.busy = None;
                    if gen == self.model_gen {
                        self.apply_found(action, desc, hits);
                    }
                }
                Msg::Names(gen, names) => {
                    if gen == self.model_gen {
                        self.find_names = Some(names);
                    }
                }
                Msg::GeomProgress(gen, f) => {
                    if gen == self.model_gen {
                        self.geom_progress = Some(f);
                    }
                }
                Msg::Scene(gen, scene, colors) => {
                    if gen == self.model_gen {
                        self.file_colors = colors;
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
                            self.sections = Sections::new(scene.bounds);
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
        let data_filter = self.data_filter.as_ref().map(|(_, f)| f.clone());
        let visible: Vec<u32> = (0..m.products.len() as u32)
            .into_par_iter()
            .filter(|&i| {
                let p = &m.products[i as usize];
                if hidden(deleted, plan, p.rec) {
                    return false;
                }
                if data_filter.as_ref().is_some_and(|d| !d[i as usize]) {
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

    /// Runs the conditions of the Find window in the background.
    fn run_find(&mut self, action: FindAction) {
        let Some(m) = self.model.clone() else { return };
        if self.busy.is_some() {
            return;
        }
        let conds: Vec<Cond> = self.find_rows.iter().filter_map(|r| r.cond()).collect();
        if conds.is_empty() {
            self.status = "Find: enter at least one condition.".into();
            return;
        }
        let desc = conds
            .iter()
            .map(|c| c.text())
            .collect::<Vec<_>>()
            .join(" AND ");
        self.busy = Some(("Searching".into(), 0.0));
        let (tx, ctx, gen) = (self.tx.clone(), self.ctx.clone(), self.model_gen);
        let edits = self.edits.clone();
        std::thread::spawn(move || {
            let tx2 = tx.clone();
            let ctx2 = ctx.clone();
            let hits = ifc_core::query::matches(&m, &conds, &edits, &move |f| {
                tx2.send(Msg::Progress("Searching".into(), f)).ok();
                ctx2.request_repaint();
            });
            tx.send(Msg::Found(gen, action, desc, hits)).ok();
            ctx.request_repaint();
        });
    }

    /// Searches for one condition right away (from the Properties panel).
    fn quick_find(&mut self, field: &str, op: Op, value: &str, action: FindAction) {
        self.find_rows = vec![FindRow {
            field: field.to_string(),
            op,
            value: value.to_string(),
        }];
        self.find_in_shown = false;
        self.run_find(action);
    }

    fn apply_found(&mut self, action: FindAction, desc: String, hits: Vec<bool>) {
        let Some(m) = self.model.clone() else { return };
        if action == FindAction::Filter {
            let n = hits.iter().filter(|&&h| h).count();
            self.data_filter = Some((desc.clone(), Arc::new(hits)));
            self.refilter();
            self.status = format!(
                "Showing elements where {desc}: {} found, {} shown with the other filters.",
                fmt_n(n),
                fmt_n(self.filtered.len())
            );
            self.touch_3d();
            return;
        }
        let shown: Option<HashSet<u32>> = self
            .find_in_shown
            .then(|| self.filtered.iter().copied().collect());
        let found: Vec<u32> = (0..hits.len() as u32)
            .filter(|&i| hits[i as usize])
            .filter(|&i| !self.is_hidden(m.products[i as usize].rec))
            .filter(|&i| shown.as_ref().is_none_or(|s| s.contains(&i)))
            .filter(|&i| {
                self.show_types || m.flags(m.products[i as usize].rec) & flags::TYPE_OBJECT == 0
            })
            .collect();
        let n = found.len();
        match action {
            FindAction::Select => {
                self.selected = found.iter().copied().collect();
            }
            FindAction::Add => self.selected.extend(found.iter().copied()),
            FindAction::Remove => {
                for i in &found {
                    self.selected.remove(i);
                }
            }
            FindAction::Filter => unreachable!(),
        }
        self.reveal_selection();
        self.status = format!(
            "{} element(s) where {desc}{}. {} selected.",
            fmt_n(n),
            if self.find_in_shown {
                " (among those shown)"
            } else {
                ""
            },
            fmt_n(self.selected.len())
        );
    }

    /// After selecting by data or in 3D: focus an element and make sure it is listed.
    fn reveal_selection(&mut self) {
        if self.focus.is_none_or(|f| !self.selected.contains(&f)) {
            self.focus = self.selected.iter().min().copied();
        }
        let Some(pi) = self.focus else { return };
        let listed: HashSet<u32> = self.filtered.iter().copied().collect();
        if self.selected.iter().any(|i| !listed.contains(i)) {
            // Clear the table filters so the whole selection is listed.
            self.search.clear();
            self.class_filter.clear();
            self.node_filter = None;
            self.data_filter = None;
            let keep = self.selected.clone();
            self.refilter();
            self.selected = keep;
            self.focus = Some(pi);
        }
        self.scroll_to = self.filtered.iter().position(|&x| x == pi);
    }

    /// Loads property names for the Find window's suggestions (once per model).
    fn load_find_names(&mut self) {
        if self.find_names.is_some() {
            return;
        }
        let Some(m) = self.model.clone() else { return };
        self.find_names = Some(Vec::new());
        let (tx, ctx, gen) = (self.tx.clone(), self.ctx.clone(), self.model_gen);
        std::thread::spawn(move || {
            let names = ifc_core::query::property_names(&m, 200_000);
            tx.send(Msg::Names(gen, names)).ok();
            ctx.request_repaint();
        });
    }

    fn find_window(&mut self, ctx: &egui::Context) {
        if !self.find_open {
            return;
        }
        self.load_find_names();
        let mut open = true;
        let mut action = None;
        let idle = self.busy.is_none();
        let classes: Vec<String> = match &self.model {
            Some(m) => self
                .class_counts
                .iter()
                .map(|(c, _)| m.class_name(*c).to_string())
                .collect(),
            None => Vec::new(),
        };
        let focus_names: Vec<String> = self
            .focus_psets
            .as_ref()
            .map(|(_, ps)| {
                ps.iter()
                    .flat_map(|p| {
                        p.props
                            .iter()
                            .map(move |q| format!("{}.{}", p.name, q.name))
                    })
                    .collect()
            })
            .unwrap_or_default();
        egui::Window::new("Find elements by data")
            .open(&mut open)
            .min_width(600.0)
            .show(ctx, |ui| {
                ui.label("Every condition must match. Text ignores upper/lower case; > and < compare numbers.");
                ui.add_space(4.0);
                let mut remove = None;
                let rows = self.find_rows.len();
                egui::Grid::new("find_rows").num_columns(4).spacing([6.0, 6.0]).show(ui, |ui| {
                    for (k, row) in self.find_rows.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            ui.add_sized(
                                [220.0, 20.0],
                                egui::TextEdit::singleline(&mut row.field)
                                    .hint_text("Name, Tag, Class, Pset.Property…"),
                            );
                            ui.menu_button("…", |ui| {
                                ui.set_max_height(360.0);
                                egui::ScrollArea::vertical().show(ui, |ui| {
                                    let q = row.field.to_lowercase();
                                    let mut pick = |ui: &mut egui::Ui, s: &str| {
                                        if ui.button(s).clicked() {
                                            row.field = s.to_string();
                                            ui.close();
                                        }
                                    };
                                    ui.weak("Attributes");
                                    for a in ifc_core::query::ATTRIBUTES {
                                        pick(ui, a);
                                    }
                                    if !focus_names.is_empty() {
                                        ui.separator();
                                        ui.weak("Properties of the element shown on the right");
                                        for n in focus_names.iter().filter(|n| n.to_lowercase().contains(&q)).take(200) {
                                            pick(ui, n);
                                        }
                                    }
                                    ui.separator();
                                    match &self.find_names {
                                        Some(names) if !names.is_empty() => {
                                            ui.weak("Properties in this model");
                                            for n in names.iter().filter(|n| n.to_lowercase().contains(&q)).take(300) {
                                                pick(ui, n);
                                            }
                                        }
                                        _ => {
                                            ui.weak("Reading property names…");
                                        }
                                    }
                                });
                            });
                        });
                        egui::ComboBox::from_id_salt(("find_op", k))
                            .selected_text(row.op.label())
                            .width(130.0)
                            .show_ui(ui, |ui| {
                                for op in Op::ALL {
                                    ui.selectable_value(&mut row.op, op, op.label());
                                }
                            });
                        ui.horizontal(|ui| {
                            ui.add_enabled_ui(row.op.takes_value(), |ui| {
                                ui.add_sized(
                                    [170.0, 20.0],
                                    egui::TextEdit::singleline(&mut row.value).hint_text("value"),
                                );
                            });
                            if Field::parse(&row.field) == Field::Class && row.op.takes_value() {
                                ui.menu_button("…", |ui| {
                                    ui.set_max_height(360.0);
                                    egui::ScrollArea::vertical().show(ui, |ui| {
                                        for c in &classes {
                                            if ui.button(c).clicked() {
                                                row.value = c.clone();
                                                ui.close();
                                            }
                                        }
                                    });
                                });
                            }
                        });
                        if ui.add_enabled(rows > 1, egui::Button::new("x")).on_hover_text("Remove this condition").clicked() {
                            remove = Some(k);
                        }
                        ui.end_row();
                    }
                });
                if let Some(k) = remove {
                    self.find_rows.remove(k);
                }
                ui.horizontal(|ui| {
                    if ui.button("+ Add condition").clicked() {
                        self.find_rows.push(FindRow {
                            field: String::new(),
                            op: Op::Equals,
                            value: String::new(),
                        });
                    }
                    if ui
                        .add_enabled(
                            idle && !self.edits.is_empty(),
                            egui::Button::new("Select unsaved changes"),
                        )
                        .on_hover_text("Select every element with a changed attribute or property")
                        .clicked()
                    {
                        self.find_rows = vec![FindRow {
                            field: "Changed".into(),
                            op: Op::Exists,
                            value: String::new(),
                        }];
                        action = Some(FindAction::Select);
                    }
                });
                ui.add_space(4.0);
                ui.checkbox(&mut self.find_in_shown, "Only among the elements shown in the table");
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(idle, egui::Button::new("Select")).clicked() {
                        action = Some(FindAction::Select);
                    }
                    if ui.add_enabled(idle, egui::Button::new("Add to selection")).clicked() {
                        action = Some(FindAction::Add);
                    }
                    if ui.add_enabled(idle, egui::Button::new("Remove from selection")).clicked() {
                        action = Some(FindAction::Remove);
                    }
                    if ui
                        .add_enabled(idle, egui::Button::new("Show only these"))
                        .on_hover_text("Filter the table (and the 3D view) to the matching elements")
                        .clicked()
                    {
                        action = Some(FindAction::Filter);
                    }
                });
                ui.separator();
                egui::CollapsingHeader::new("Examples").show(ui, |ui| {
                    for (f, o, v) in [
                        ("Class", "equals", "IfcBeam  (subtypes too: IfcBuildingElement)"),
                        ("Anything", "contains", "HEA200  (every attribute and property)"),
                        ("Changed", "contains", "Phase  (unsaved changes of that property)"),
                        ("Name", "contains", "HEA"),
                        ("Tag", "has no value", ""),
                        ("Pset_WallCommon.FireRating", "equals", "EI60"),
                        ("Qto_BeamBaseQuantities.Length", ">", "6000"),
                        ("Profile  (any property set)", "starts with", "IPE"),
                        ("*.LoadBearing", "equals", "true"),
                    ] {
                        ui.label(format!("{f}  {o}  {v}"));
                    }
                    ui.weak("Tip: right-click a property in the Properties panel to find all elements with the same value.");
                });
            });
        self.find_open = open;
        if let Some(a) = action {
            self.run_find(a);
        }
    }

    /// Applies a box drawn in the 3D view.
    fn box_select(
        &mut self,
        rect: [f32; 4],
        window: bool,
        touched: Vec<u32>,
        add: bool,
        remove: bool,
    ) {
        let Some(v) = &self.viewer else { return };
        let (Some(vp), Some(scene)) = (v.view_proj(), v.scene.as_ref()) else {
            return;
        };
        let state = &self.state_3d;
        let visible = |i: usize| state.get(i).is_some_and(|s| s & viewer::HIDDEN == 0);
        let cut_away = v.cut_away();
        // Fully inside: every corner of the element's box projects inside the rectangle.
        let inside: Vec<u32> = scene
            .product_bounds
            .par_iter()
            .enumerate()
            .filter(|(i, b)| !b[0].is_nan() && visible(*i) && !cut_away(b))
            .filter(|(_, b)| {
                (0..8).all(|c| {
                    let p = glam::Vec4::new(
                        if c & 1 == 0 { b[0] } else { b[3] },
                        if c & 2 == 0 { b[1] } else { b[4] },
                        if c & 4 == 0 { b[2] } else { b[5] },
                        1.0,
                    );
                    let q = vp * p;
                    if q.w <= 1e-6 {
                        return false;
                    }
                    let (x, y) = (q.x / q.w, q.y / q.w);
                    x >= rect[0] && x <= rect[2] && y >= rect[1] && y <= rect[3]
                })
            })
            .map(|(i, _)| i as u32)
            .collect();
        let mut found: HashSet<u32> = inside.into_iter().collect();
        if !window {
            found.extend(touched.into_iter().filter(|&i| visible(i as usize)));
        }
        let n = found.len();
        if remove {
            for i in &found {
                self.selected.remove(i);
            }
        } else if add {
            self.selected.extend(found);
        } else {
            self.selected = found;
        }
        self.reveal_selection();
        self.status = format!(
            "Box ({}): {} element(s). {} selected.",
            if window { "fully inside" } else { "touching" },
            fmt_n(n),
            fmt_n(self.selected.len())
        );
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
                Edit::SetProp { targets, name, .. } => {
                    format!(
                        "Undid setting {name} on {} element(s).",
                        fmt_n(targets.len())
                    )
                }
                Edit::AddProp { targets, name, .. } => {
                    format!(
                        "Undid adding {name} to {} element(s).",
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

    /// Sets the property of the dialog on the selected elements. None makes it empty.
    fn apply_prop(&mut self, d: &PropDialog, value: Option<&str>) -> Result<(), String> {
        let Some(m) = self.model.clone() else {
            return Ok(());
        };
        if let Some(v) = value {
            ifc_core::props::convert(&d.old, None, v)?;
        }
        let mut targets: Vec<u32> = self
            .selected
            .iter()
            .map(|&i| m.products[i as usize].rec)
            .collect();
        targets.sort_unstable();
        if targets.is_empty() {
            return Err("No element is selected.".into());
        }
        let n = targets.len();
        self.edits
            .push(Edit::set_prop(&m, targets, &d.pset, &d.name, value));
        self.status = format!(
            "Set {} on {} selected element(s). Nothing is written until you save.",
            d.name,
            fmt_n(n)
        );
        self.edits_changed();
        Ok(())
    }

    fn prop_window(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.prop_dialog.take() else {
            return;
        };
        let mut open = true;
        let mut value: Option<Option<String>> = None;
        egui::Window::new("Edit property")
            .open(&mut open)
            .default_pos(ctx.content_rect().center() - egui::vec2(200.0, 100.0))
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.set_width(380.0);
                ui.strong(&d.name);
                ui.weak(&d.pset);
                ui.label(if d.shown.is_empty() {
                    "Now: (empty)".to_string()
                } else {
                    format!("Now: {}", d.shown)
                });
                ui.add_space(4.0);
                let kind = match &d.old {
                    Value::Typed(t, v) => Some((t.as_str(), &**v)),
                    _ => None,
                };
                if let Some((ty, Value::Enum(_))) = kind {
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut d.text, "T".into(), "True");
                        ui.selectable_value(&mut d.text, "F".into(), "False");
                        if ty == "IFCLOGICAL" {
                            ui.selectable_value(&mut d.text, "U".into(), "Unknown");
                        }
                    });
                } else if let Some(c) = &d.choices {
                    choice_box(ui, "prop_choice", c.iter().map(String::as_str), &mut d.text);
                } else {
                    let r = ui
                        .add(egui::TextEdit::singleline(&mut d.text).desired_width(f32::INFINITY));
                    if std::mem::take(&mut d.fresh) {
                        r.request_focus();
                    }
                    if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        value = Some(Some(d.text.clone()));
                    }
                }
                if !d.error.is_empty() {
                    ui.colored_label(ui.visuals().error_fg_color, &d.error);
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let n = self.selected.len();
                    if ui
                        .button(format!("Apply to {} selected", fmt_n(n)))
                        .on_hover_text("Selected elements without this property are skipped")
                        .clicked()
                    {
                        value = Some(Some(d.text.clone()));
                    }
                    if ui
                        .button("Make empty")
                        .on_hover_text("Remove the value, keep the property")
                        .clicked()
                    {
                        value = Some(None);
                    }
                });
                ui.weak("Only selected elements change, even if others share this property set.");
            });
        if let Some(v) = value {
            match self.apply_prop(&d, v.as_deref()) {
                Ok(()) => return,
                Err(e) => d.error = e,
            }
        }
        if open && !ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.prop_dialog = Some(d);
        }
    }

    /// Adds the property of the dialog to the selected elements.
    fn apply_add(&mut self, d: &AddDialog) -> Result<String, String> {
        let Some(m) = self.model.clone() else {
            return Err("No model is open.".into());
        };
        let (pset, name) = (d.pset.trim(), d.name.trim());
        if pset.is_empty() || name.is_empty() {
            return Err("Fill in the property set and the name.".into());
        }
        let prop = ifc_core::NewProp::parse(&d.kind, &d.text)?;
        let mut targets: Vec<u32> = self
            .selected
            .iter()
            .map(|&i| m.products[i as usize].rec)
            .collect();
        targets.sort_unstable();
        if targets.is_empty() {
            return Err("No element is selected.".into());
        }
        let n = targets.len();
        self.edits.push(Edit::add_prop(targets, pset, name, prop));
        self.edits_changed();
        let done = format!("Set {name} on {} element(s).", fmt_n(n));
        self.status = format!("{done} Nothing is written until you save.");
        Ok(done)
    }

    fn add_window(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.add_dialog.take() else {
            return;
        };
        self.load_find_names();
        let now = (self.selected.len(), self.focus);
        if let (Some(m), true) = (&self.model, d.fits != Some(now)) {
            let recs: Vec<u32> = self
                .selected
                .iter()
                .map(|&i| m.products[i as usize].rec)
                .collect();
            d.sets = if recs.is_empty() {
                Vec::new()
            } else {
                ifc_core::templates::fitting(m, &recs)
            };
            d.fits = Some(now);
        }
        // Names of the property sets of the shown element, then of the model.
        let mut names: Vec<&str> = Vec::new();
        let shown = self.focus_psets.iter().flat_map(|(_, s)| s.iter());
        let model = self.find_names.iter().flatten();
        for n in shown
            .map(|s| s.name.as_str())
            .chain(model.filter_map(|n| Some(n.split_once('.')?.0)))
        {
            if !n.is_empty() && names.last() != Some(&n) && !names.contains(&n) {
                names.push(n);
            }
        }
        let mut open = true;
        let mut go = false;
        egui::Window::new("Add property")
            .open(&mut open)
            .default_pos(ctx.content_rect().center() - egui::vec2(230.0, 220.0))
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.set_width(440.0);
                let was = d.standard;
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut d.standard, false, "Your own");
                    ui.selectable_value(&mut d.standard, true, "Standard IFC")
                        .on_hover_text(
                            "The properties that buildingSMART defines for these elements",
                        );
                });
                if d.standard != was {
                    d = AddDialog {
                        standard: d.standard,
                        kind: "IfcLabel".into(),
                        sets: std::mem::take(&mut d.sets),
                        fits: d.fits,
                        ..Default::default()
                    };
                }
                ui.separator();
                if d.standard {
                    ui.add(
                        egui::TextEdit::singleline(&mut d.search)
                            .hint_text("Search, e.g. fire, load, Pset_BeamCommon")
                            .desired_width(f32::INFINITY),
                    );
                    let q = d.search.trim().to_lowercase();
                    let has = |s: &str| s.to_lowercase().contains(&q);
                    egui::ScrollArea::vertical()
                        .max_height(240.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if d.sets.is_empty() {
                                ui.weak("No standard property set fits all selected elements.");
                            }
                            for t in &d.sets {
                                let whole = has(t.name);
                                if !whole && !t.props.iter().any(|p| has(p.0)) {
                                    continue;
                                }
                                egui::CollapsingHeader::new(t.name)
                                    .id_salt(("std", t.name))
                                    .open((!q.is_empty()).then_some(true))
                                    .show(ui, |ui| {
                                        for (n, kind) in
                                            t.props.iter().filter(|p| whole || has(p.0))
                                        {
                                            let on = d.pset == t.name && d.name == *n;
                                            if ui.selectable_label(on, *n).clicked() {
                                                d.pset = t.name.to_string();
                                                d.name = n.to_string();
                                                d.kind = kind.to_string();
                                                d.text.clear();
                                                d.error.clear();
                                                d.done.clear();
                                            }
                                        }
                                    });
                            }
                        });
                    ui.separator();
                }
                egui::Grid::new("add_prop").num_columns(2).show(ui, |ui| {
                    ui.label("Property set");
                    ui.horizontal(|ui| {
                        ui.add_enabled(
                            !d.standard,
                            egui::TextEdit::singleline(&mut d.pset)
                                .hint_text("e.g. My properties")
                                .desired_width(280.0),
                        );
                        if !d.standard {
                            ui.menu_button("…", |ui| {
                                egui::ScrollArea::vertical()
                                    .max_height(320.0)
                                    .show(ui, |ui| {
                                        for n in names.iter().take(500) {
                                            if ui.button(*n).clicked() {
                                                d.pset = n.to_string();
                                                ui.close();
                                            }
                                        }
                                    });
                            })
                            .response
                            .on_hover_text("Property sets in this model");
                        }
                    });
                    ui.end_row();
                    ui.label("Name");
                    ui.add_enabled(
                        !d.standard,
                        egui::TextEdit::singleline(&mut d.name)
                            .hint_text("e.g. Status")
                            .desired_width(280.0),
                    );
                    ui.end_row();
                    ui.label("Type");
                    let known = KINDS.iter().find(|k| k.1 == d.kind);
                    if d.standard {
                        ui.weak(match (known, d.kind.chars().next()) {
                            (Some(k), _) => k.0,
                            (_, Some('=')) => "Choice",
                            (_, Some('#')) => &d.kind[1..],
                            _ => &d.kind,
                        });
                    } else {
                        egui::ComboBox::from_id_salt("add_kind")
                            .selected_text(known.map_or("", |k| k.0))
                            .width(160.0)
                            .show_ui(ui, |ui| {
                                for (label, kind) in KINDS {
                                    ui.selectable_value(&mut d.kind, kind.to_string(), *label);
                                }
                            });
                    }
                    ui.end_row();
                    ui.label("Value");
                    if let Some(list) = d.kind.strip_prefix('=') {
                        choice_box(ui, "add_choice", list.split('|'), &mut d.text);
                    } else if matches!(d.kind.as_str(), "IfcBoolean" | "IfcLogical") {
                        ui.horizontal(|ui| {
                            ui.selectable_value(&mut d.text, "T".into(), "True");
                            ui.selectable_value(&mut d.text, "F".into(), "False");
                        });
                    } else {
                        let r =
                            ui.add(egui::TextEdit::singleline(&mut d.text).desired_width(280.0));
                        go |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    }
                    ui.end_row();
                });
                if !d.error.is_empty() {
                    ui.colored_label(ui.visuals().error_fg_color, &d.error);
                } else if !d.done.is_empty() {
                    ui.weak(&d.done);
                }
                ui.add_space(4.0);
                let n = self.selected.len();
                go |= ui
                    .add_enabled(
                        n > 0,
                        egui::Button::new(format!("Add to {} selected", fmt_n(n))),
                    )
                    .clicked();
                ui.weak(
                    "Elements that have this property already get the new value. \
                     Lengths and other measures are in the units of the file.",
                );
            });
        if go {
            d.done.clear();
            d.error.clear();
            match self.apply_add(&d) {
                Ok(s) => d.done = s,
                Err(e) => d.error = e,
            }
        }
        if open && !ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.add_dialog = Some(d);
        }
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
                .add_enabled(has_model && idle, egui::Button::new("Save as…"))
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
            if ui
                .add_enabled(has_model, egui::Button::new("Find by data…"))
                .on_hover_text("Select elements by class, Name, Tag or property values (Ctrl+F)")
                .clicked()
            {
                self.find_open = true;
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
            let mut clear = false;
            if let Some((desc, _)) = &self.data_filter {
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
                self.data_filter = None;
                self.filter_dirty = true;
                self.touch_3d();
            }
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
        if ui
            .button("Add property…")
            .on_hover_text(
                "Give the selected elements a property of your own, or a standard IFC one",
            )
            .clicked()
        {
            self.add_dialog = Some(AddDialog {
                kind: "IfcLabel".into(),
                ..Default::default()
            });
        }

        let mut quick: Option<(String, Op, String, FindAction)> = None;
        let mut edit: Option<PropDialog> = None;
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
                                    let r1 = ui.label(&name);
                                    let r2 = ui.add(
                                        egui::Label::new(&text).wrap().sense(egui::Sense::click()),
                                    );
                                    let searchable = ifc_core::query::ATTRIBUTES
                                        .contains(&name.as_str())
                                        && !matches!(v, Value::Ref(_) | Value::List(_));
                                    if searchable {
                                        let value = text.trim_end_matches("  (edited)").to_string();
                                        let mut chosen = None;
                                        for r in [r1, r2] {
                                            r.context_menu(|ui| {
                                                if let Some(a) = find_menu(ui, &name, &value) {
                                                    chosen = Some(a);
                                                }
                                            });
                                        }
                                        if let Some(a) = chosen {
                                            quick = Some((name.clone(), a.0, value.clone(), a.1));
                                        }
                                    }
                                    ui.end_row();
                                }
                            });
                    });
                if self.focus_psets.as_ref().map(|(r, _)| *r) != Some(rec) {
                    self.focus_psets =
                        Some((rec, ifc_core::pending_property_sets(&m, rec, &self.edits)));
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
                                        for p in &ps.props {
                                            let (n, v) = (&p.name, &p.value);
                                            let old = match &p.new {
                                                Some(n) => Some(n.value.clone()),
                                                None => ifc_core::props::single_value(&m, p.rec),
                                            };
                                            let shown = if p.edited {
                                                format!("{v}  (edited)")
                                            } else {
                                                v.clone()
                                            };
                                            let field = if ps.name.is_empty() {
                                                n.clone()
                                            } else {
                                                format!("{}.{n}", ps.name)
                                            };
                                            let r1 = ui.add(
                                                egui::Label::new(n)
                                                    .selectable(false)
                                                    .sense(egui::Sense::click()),
                                            );
                                            let r2 = ui.add(
                                                egui::Label::new(shown)
                                                    .wrap()
                                                    .sense(egui::Sense::click()),
                                            );
                                            let mut chosen = None;
                                            // (An empty value has nothing to click.)
                                            let mut start =
                                                r1.double_clicked() || r2.double_clicked();
                                            for r in [r1, r2] {
                                                r.context_menu(|ui| {
                                                    if old.is_some()
                                                        && ui.button("Edit value…").clicked()
                                                    {
                                                        start = true;
                                                        ui.close();
                                                    }
                                                    if old.is_some() {
                                                        ui.separator();
                                                    }
                                                    if let Some(a) = find_menu(ui, &field, v) {
                                                        chosen = Some(a);
                                                    }
                                                });
                                            }
                                            if let Some(a) = chosen {
                                                quick = Some((field.clone(), a.0, v.clone(), a.1));
                                            }
                                            if let (true, Some(old)) = (start, old) {
                                                edit = Some(PropDialog {
                                                    pset: ps.name.clone(),
                                                    name: n.clone(),
                                                    old,
                                                    choices: if p.new.is_some() {
                                                        None
                                                    } else {
                                                        ifc_core::props::choices(&m, p.rec)
                                                    },
                                                    shown: v.clone(),
                                                    text: v.clone(),
                                                    error: String::new(),
                                                    fresh: true,
                                                });
                                            }
                                            ui.end_row();
                                        }
                                    });
                            });
                    }
                }
            });
        ui.weak("Double-click a property to edit it; right-click to find the same value.");
        if edit.is_some() {
            self.prop_dialog = edit;
        }
        if let Some((field, op, value, action)) = quick {
            self.quick_find(&field, op, &value, action);
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        self.prop_window(ctx);
        self.add_window(ctx);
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
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::X)) {
            self.sections.on = !self.sections.on && !self.sections.planes.is_empty();
            self.sections.pick_face = false;
            self.section_start();
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::T)) {
            self.fade_others = !self.fade_others;
            self.touch_3d();
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::M)) {
            if let Some(v) = self.viewer.as_mut() {
                v.measuring = !v.measuring;
                v.measure_from = None;
            }
        }
        let (find, boxm) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::COMMAND, Key::F),
                i.consume_key(Modifiers::NONE, Key::B),
            )
        });
        if find && self.model.is_some() {
            self.find_open = true;
        }
        if boxm {
            if let Some(v) = self.viewer.as_mut() {
                v.box_mode = !v.box_mode;
            }
        }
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
        if !esc {
            return;
        }
        // Esc first closes a property window, or cancels a started measurement or face choice.
        let window = self.prop_dialog.take().is_some() | self.add_dialog.take().is_some();
        let mut measure = || self.viewer.as_mut()?.measure_from.take();
        if !window && measure().is_none() && !std::mem::take(&mut self.sections.pick_face) {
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
            egui::Window::new("Error")
                .collapsible(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .open(&mut open)
                .show(&ctx, |ui| {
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
            egui::Window::new("Saved")
                .collapsible(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .open(&mut open)
                .show(&ctx, |ui| {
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
                    ui.add(
                        egui::ProgressBar::new(f)
                            .show_percentage()
                            .desired_width(300.0),
                    );
                });
        }
        if std::mem::take(&mut self.want_save) {
            self.save(frame);
        }
        if std::mem::take(&mut self.want_open) && self.busy.is_none() {
            self.open_dialog(frame);
        }
        self.dialogs(&ctx);
        self.find_window(&ctx);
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

/// Right-click menu on a property or attribute: returns the chosen search, if any.
fn find_menu(ui: &mut egui::Ui, field: &str, value: &str) -> Option<(Op, FindAction)> {
    let short: String = if value.chars().count() > 30 {
        value.chars().take(30).collect::<String>() + "…"
    } else {
        value.to_string()
    };
    ui.weak(format!("{field} = {short}"));
    let mut out = None;
    if ui.button("Select all with this value").clicked() {
        out = Some((Op::Equals, FindAction::Select));
    }
    if ui.button("Add all with this value to selection").clicked() {
        out = Some((Op::Equals, FindAction::Add));
    }
    if ui.button("Show only elements with this value").clicked() {
        out = Some((Op::Equals, FindAction::Filter));
    }
    if ui.button("Select all with a different value").clicked() {
        out = Some((Op::NotEquals, FindAction::Select));
    }
    if ui.button("Select all that have this property").clicked() {
        out = Some((Op::Exists, FindAction::Select));
    }
    if out.is_some() {
        ui.close();
    }
    out
}

/// A list to choose one value from.
fn choice_box<'a>(
    ui: &mut egui::Ui,
    id: &str,
    choices: impl Iterator<Item = &'a str>,
    text: &mut String,
) {
    let label = if text.is_empty() {
        "Choose…".to_string()
    } else {
        text.clone()
    };
    egui::ComboBox::from_id_salt(id)
        .selected_text(label)
        .width(280.0)
        .show_ui(ui, |ui| {
            for c in choices {
                ui.selectable_value(text, c.to_string(), c);
            }
        });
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
