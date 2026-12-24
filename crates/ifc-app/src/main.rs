//! IFC-Rustify desktop app (Phase 1: element table, filters, properties, delete and edit).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use egui_extras::{Column, TableBuilder};
use ifc_core::measure::Way;
use ifc_core::query::{Cond, Field, Op};
use ifc_core::{model::flags, Edit, Model, PropertySet, SavePlan, Value, NONE};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};

mod assembly;
mod checks;
mod clouds;
mod cull;
mod documents;
mod drawing;
mod explore;
mod gltf;
mod groups;
mod labels;
mod lists;
mod notes;
mod place;
mod post;
mod regrow;
mod rescue;
mod scans;
mod sequence;
mod session;
mod similar;
mod smooth;
mod start;
mod tools;
mod viewer;
mod views;
use explore::{Act, Mode};
use viewer::{GpuScene, ViewEvent, Viewer};

/// Diagnostic log in the temp folder (%TEMP%\\IFC-Rustify.log on Windows).
fn log_path() -> PathBuf {
    std::env::temp_dir().join("IFC-Rustify.log")
}

/// A choice that is remembered: a marker file, present when it is not the usual one.
fn setting_path(name: &str) -> Option<PathBuf> {
    let dir = if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA")?)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))?
    };
    Some(dir.join("IFC-Rustify").join(name))
}

fn setting(name: &str) -> bool {
    setting_path(name).is_some_and(|p| p.exists())
}

fn save_setting(name: &str, on: bool) {
    let Some(path) = setting_path(name) else {
        return;
    };
    if on == path.exists() {
        return;
    }
    let res = if on {
        std::fs::create_dir_all(path.parent().unwrap_or(&path))
            .and_then(|_| std::fs::write(&path, ""))
    } else {
        std::fs::remove_file(&path)
    };
    if let Err(e) = res {
        log(&format!("could not save the choice {name}: {e}"));
    }
}

const NO_TABLE: &str = "no-table";
const LIGHT_BACKGROUND: &str = "light-background";
const SIMPLE_SHADING: &str = "simple-shading";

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
    let start_files = std::env::args_os().skip(1).map(PathBuf::from).collect();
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
                v.set_light_background(setting(LIGHT_BACKGROUND));
                v.set_quality(!setting(SIMPLE_SHADING));
            }
            app.waiting = start_files;
            Ok(Box::new(app))
        }),
    )
}

enum Msg {
    Progress(String, f32),
    Loaded(PathBuf, Result<Model, String>),
    Planned(u64, Result<SavePlan, String>),
    Saved(Result<(PathBuf, u64, String), String>),
    Picture(Result<PathBuf, String>),
    /// The file, its size, and what to tell.
    Merged(Result<(PathBuf, u64, Vec<String>), String>),
    GeomProgress(u64, f32),
    Scene(
        u64,
        Box<GpuScene>,
        Vec<u32>,
        Vec<ifc_core::quantity::Quantity>,
    ),
    Found(u64, FindAction, String, Vec<bool>),
    Names(u64, Vec<String>),
    /// File, state of its edits, and what was listed.
    /// (Elements that have more than one value: with the place of each other one.)
    Values(u64, u64, String, ifc_core::query::Values, Vec<(u32, u32)>),
    /// File, state of its edits, and columns of the table.
    Cells(u64, u64, Vec<(String, Arc<ifc_core::table::Cells>)>),
    Exported(Result<String, String>),
    /// A table to import: the open file it is for, its path and contents.
    Sheet(u64, PathBuf, Result<ifc_core::sheet::Sheet, String>),
    /// What it changes: file, state of its edits, whether empty cells count.
    Changes(u64, u64, bool, ifc_core::sheet::Changes),
    /// Elements sorted for splitting: file, state of its edits, and by what.
    Parts(u64, u64, String, Vec<ifc_core::split::Part>),
    Split(Result<Vec<ifc_core::split::Saved>, String>),
    /// Two files, and what is different.
    Versions([u64; 2], Result<ifc_core::compare::Comparison, String>),
    /// The files that were checked. None: stopped.
    Clashes(
        Vec<u64>,
        Result<Option<Vec<ifc_core::clash::Clash>>, String>,
    ),
    /// A file and its build sequences.
    Sequence(
        u64,
        Vec<ifc_core::schedule::Schedule>,
        ifc_core::schedule::Tree,
    ),
    /// Elements for new steps of a file, the first day, and the days for each step.
    Steps(u64, Vec<ifc_core::split::Part>, i64, i64),
    /// File, state of its edits, fields and their values.
    Labels(u64, u64, [String; 2], Vec<ifc_core::query::Values>),
    /// What to do with something that is ready.
    Do(Box<dyn FnOnce(&mut App) + Send>),
    /// Something to tell.
    Note(String),
    /// File, field, and the colours of its values per product.
    Colors(u64, String, Vec<u32>),
}

/// A file to merge: its changes, what they do if that is known, and where it is.
type MergePart = (
    Arc<Model>,
    Vec<Edit>,
    Option<Arc<SavePlan>>,
    viewer::Position,
);

fn merge_files(
    files: &[MergePart],
    join: bool,
    path: &Path,
    tx: &mpsc::Sender<Msg>,
    ctx: &egui::Context,
) -> Result<(PathBuf, u64, Vec<String>), String> {
    use ifc_core::merge;
    let t = std::time::Instant::now();
    let plans: Vec<Arc<SavePlan>> = files
        .iter()
        .map(|(m, edits, plan, _)| match plan {
            Some(p) => Ok(p.clone()),
            None => ifc_core::plan(m, edits).map(Arc::new),
        })
        .collect::<Result<_, String>>()?;
    let parts: Vec<merge::Part> = files
        .iter()
        .zip(&plans)
        .map(|((model, _, _, position), plan)| merge::Part {
            model,
            plan,
            position: *position,
        })
        .collect();
    let r = merge::save(&parts, merge::Options { join }, path, &mut |f| {
        tx.send(Msg::Progress("Merging".into(), f)).ok();
        ctx.request_repaint();
    })?;
    let size = std::fs::metadata(path)
        .map_err(|e| format!("the file was written but cannot be found: {e}"))?
        .len();
    let abs = std::fs::canonicalize(path).unwrap_or(path.to_path_buf());
    let mut notes = vec![format!(
        "Merged {} files in {:.1}s.",
        files.len(),
        t.elapsed().as_secs_f32()
    )];
    if r.joined > 0 {
        let n = fmt_n(r.joined);
        notes.push(format!("Sites, buildings and storeys joined: {n}."));
    }
    if r.renewed > 0 {
        let n = fmt_n(r.renewed);
        notes.push(format!(
            "Elements with a new GlobalId, because another file has theirs too: {n}."
        ));
    }
    notes.extend(r.warnings);
    Ok((abs, size, notes))
}

/// The window for merging files.
struct Merging {
    /// Keys of the files that stay out.
    without: HashSet<u64>,
    join: bool,
    /// The button was clicked.
    save: bool,
}

/// What to do with the elements a search finds.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FindAction {
    Select,
    Add,
    Remove,
    Filter,
    /// List all values of the field instead.
    List,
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
    clip: ClipBox,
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
            clip: ClipBox::default(),
            pick_face: false,
        }
    }

    /// Cuts like these planes of a note, as far as there are planes for them.
    fn cut_like(&mut self, planes: &[viewer::Plane], b: [f32; 6]) {
        *self = Sections::new(b);
        if self.planes.is_empty() || planes.is_empty() {
            return;
        }
        self.on = true;
        self.planes[0].on = false;
        let axis = |p: &viewer::Plane| (0..3).find(|k| p.normal[*k].abs() > 0.99999);
        let along = |k: usize| planes.iter().filter(|p| axis(p) == Some(k)).count();
        // Two on one axis are sides of a box.
        let boxed = (0..3).any(|k| along(k) > 1);
        if boxed {
            self.clip.around(b);
            self.clip.on = true;
        }
        for p in planes {
            let slot = match axis(p) {
                Some(k) if boxed => {
                    let [lo, hi] = &mut self.clip.sides[k];
                    match p.normal[k] > 0.0 {
                        true => *hi = hi.min(p.pos),
                        false => *lo = lo.max(-p.pos),
                    }
                    continue;
                }
                Some(k) => [1, 2, 0][k],
                None => 3,
            };
            let old = &self.planes[slot];
            let down = slot != 3 && p.normal.iter().sum::<f64>() < 0.0;
            let s = if down { -1.0 } else { 1.0 };
            let mut new = SectionPlane::new(old.label, p.normal.map(|x| x * s), b);
            (new.on, new.placed, new.flip, new.pos) = (true, true, down, p.pos * s);
            new.range = [new.range[0].min(new.pos), new.range[1].max(new.pos)];
            self.planes[slot] = new;
        }
    }

    /// Makes room for a file that was added.
    fn extend(&mut self, b: [f32; 6]) {
        if self.planes.is_empty() {
            *self = Sections::new(b);
        } else if b.iter().all(|x| x.is_finite()) {
            for s in &mut self.planes {
                s.range = SectionPlane::new("", s.normal, b).range;
                s.range = [s.range[0].min(s.pos), s.range[1].max(s.pos)];
            }
        }
    }
}

/// The window that saves the 3D view as a picture.
#[derive(Clone, Copy)]
struct PictureDialog {
    /// Width in pixels; None: as on the screen.
    width: Option<u32>,
    white: bool,
    measures: bool,
    labels: bool,
}

/// The part of the model inside a box.
#[derive(Default)]
struct ClipBox {
    on: bool,
    /// Lowest and highest X, Y and Z.
    sides: [[f64; 2]; 3],
    placed: bool,
}

impl ClipBox {
    fn around(&mut self, b: [f32; 6]) {
        // A little room, so faces of the elements are not cut away.
        let room = (0..3).fold(0.0, |a: f64, k| a.max((b[k + 3] - b[k]) as f64)) * 0.02;
        self.sides = [0, 1, 2].map(|k| [b[k] as f64 - room, b[k + 3] as f64 + room]);
        self.placed = true;
    }

    fn planes(&self) -> [viewer::Plane; 6] {
        [0, 1, 2, 3, 4, 5].map(|i| {
            let (k, s) = (i / 2, if i % 2 == 0 { -1.0 } else { 1.0 });
            let mut normal = [0.0; 3];
            normal[k] = s;
            viewer::Plane {
                normal,
                pos: self.sides[k][i % 2] * s,
            }
        })
    }
}

/// A different colour for each value, similar in brightness.
fn value_color(k: usize) -> u32 {
    let hue = (k as f32 * 0.618_034 + 0.58).fract();
    let (s, v) = [(0.62, 0.90), (0.75, 0.72), (0.42, 0.95)][k / 8 % 3];
    let [r, g, b] = egui::ecolor::Hsva::new(hue, s, v, 1.0).to_srgb();
    ifc_core::color::pack([r, g, b], 0.0)
}

/// Colours of the values, per product.
fn value_colors(field: &str, v: &ifc_core::query::Values) -> Vec<u32> {
    let texts = v.texts.iter().enumerate();
    let colors: Vec<u32> = texts.map(|(k, t)| groups::color_of(field, t, k)).collect();
    let color = |&v: &u32| colors.get(v as usize).copied().unwrap_or(NO_VALUE_COLOR);
    v.of.iter().map(color).collect()
}

const NO_VALUE_COLOR: u32 = 0x8c8c8c;

/// The window that colours the selected elements.
#[derive(Clone, Copy)]
struct ColorDialog {
    rgb: [u8; 3],
    /// Transparency in percent.
    clear: f32,
}

/// How the elements of all files are shown.
#[derive(Clone, Copy)]
struct Look {
    /// Everything but the selected elements faintly.
    fade: bool,
    file_colors: bool,
    /// The elements that are not in the table are see-through instead of hidden.
    fade_rest: bool,
    spaces: bool,
}

/// See [`Doc::batches`].
type Batch = (usize, usize, String);

/// One open file, with its pending edits, filters and selection.
#[derive(Default)]
struct Doc {
    /// Tells files apart, also in the 3D view.
    key: u64,
    /// With the copies that the edits make.
    model: Option<Arc<Model>>,
    /// Without them.
    file: Option<Arc<Model>>,

    // Pending edits.
    edits: Vec<Edit>,
    /// Edits that belong together: the first one, how many, and what they are.
    batches: Vec<Batch>,
    /// Edits that were undone, last one at the end.
    redo: Vec<(Vec<Edit>, Option<Batch>)>,
    /// State of the edits that is saved.
    saved_generation: Option<u64>,
    /// Where the unsaved changes are kept.
    rescue: Option<rescue::Rescue>,
    /// Changes from before a crash that can be brought back.
    rescue_offer: Option<rescue::Header>,
    /// Changes with every edit; different in every file.
    generation: u64,
    plan: Option<(u64, Arc<SavePlan>)>,
    user_deleted: HashSet<u32>,
    overrides: HashMap<(u32, String), String>,

    // Filters.
    search: String,
    node_filter: Option<u32>,
    class_counts: Vec<(u16, usize)>,
    /// Elements per spatial node (including descendants), without deleted ones.
    node_counts: Vec<u32>,
    filtered: Vec<u32>,
    filter_dirty: bool,
    /// The left panel, with its filters.
    explore: explore::Explore,
    rows: lists::Rows,
    /// Property names in the model (`Pset.Property`), for suggestions.
    find_names: Option<Vec<String>>,
    /// The groups in the file, without changes.
    groups_base: std::sync::OnceLock<Arc<Vec<ifc_core::groups::Group>>>,
    papers_base: std::sync::OnceLock<Arc<Vec<ifc_core::documents::Document>>>,
    /// Names of the groups, for a state of the edits.
    group_titles: Option<(u64, Arc<Vec<String>>)>,

    // Selection (product indices).
    selected: HashSet<u32>,
    anchor: Option<usize>,
    focus: Option<u32>,
    /// The part that was clicked when its whole assembly was selected.
    part: Option<u32>,
    /// How many elements an edit changes, for a state of the selection.
    edit_count: Option<((u64, usize, bool, Option<u32>), usize)>,
    focus_psets: Option<(u32, Vec<PropertySet>)>,
    scroll_to: Option<usize>,
    edit_for: Option<(u32, String)>,

    // 3D view.
    position: viewer::Position,
    geom_progress: Option<f32>,
    hidden_3d: HashSet<u32>,
    isolate_3d: Option<HashSet<u32>>,
    class_colors: Vec<u32>,
    /// Per product: its colour from the file, or NO_COLOR.
    file_colors: Vec<u32>,
    /// Record: colour that is not saved yet.
    new_colors: HashMap<u32, u32>,
    /// Colours by the values of this field, per product.
    value_colors: Option<(String, Vec<u32>)>,
    labels: Option<labels::Texts>,
    /// Colours of results (a comparison, clashes), per product: NO_COLOR for elements that are
    /// only shown faintly, [`tools::HIDE`] for those that are not shown.
    marks: Option<Arc<Vec<u32>>>,
    /// Elements that are hidden otherwise stay hidden whatever their mark is.
    marks_filtered: bool,
    state_sig: (u64, u64),
    /// Last colours and visibility sent to the viewer, per product.
    state_3d: Vec<u32>,
    /// Where the 3D view shows the elements, and how often that changed.
    placed: regrow::Shown,
    places: u64,
}

impl Doc {
    fn new(key: u64) -> Self {
        Doc {
            key,
            generation: key,
            state_sig: (u64::MAX, 0),
            ..Default::default()
        }
    }

    /// How many changes are pending; those made together count as one.
    fn changes(&self) -> usize {
        let more: usize = self.batches.iter().map(|b| b.1 - 1).sum();
        self.edits.len() - more
    }

    /// Sends the colours and visibility of the elements if anything they depend on changed.
    fn sync_3d(&mut self, v: &mut Viewer, look: Look) {
        let Some(m) = self.model.clone() else { return };
        if v.layer(self.key).is_none() {
            return;
        }
        let mut h: u64 = self.selected.len() as u64 | (look.fade as u64) << 63;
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
        let mut in_filter = vec![false; m.products.len()];
        for &i in &self.filtered {
            in_filter[i as usize] = true;
        }
        let state: Vec<u32> = (0..m.products.len())
            .into_par_iter()
            .map(|i| {
                let p = &m.products[i];
                let by_value = self.value_colors.as_ref().map(|(_, c)| c[i]);
                let file = by_value
                    .or_else(|| self.new_colors.get(&p.rec).copied())
                    .or_else(|| {
                        self.file_colors
                            .get(i)
                            .copied()
                            .filter(|_| look.file_colors)
                    })
                    .filter(|&c| c != ifc_core::geometry::NO_COLOR);
                let file = file.map(|c| c & 0xffffff | viewer::transparency(c >> 24));
                let mut s = file.unwrap_or_else(|| {
                    self.class_colors
                        .get(p.class as usize)
                        .copied()
                        .unwrap_or(0xaaaaaa)
                });
                let space = m.type_name(p.rec).starts_with("IFCSPACE");
                let out = !in_filter[i];
                let hide = (out && !look.fade_rest)
                    || hidden(&self.user_deleted, plan, p.rec)
                    || (space && !look.spaces)
                    || self.hidden_3d.contains(&(i as u32))
                    || self
                        .isolate_3d
                        .as_ref()
                        .is_some_and(|iso| !iso.contains(&(i as u32)));
                let mark = self.marks.as_ref().and_then(|c| c.get(i).copied());
                let mark = mark.filter(|&c| c != tools::KEEP);
                let hide = match mark {
                    Some(tools::HIDE) => true,
                    Some(ifc_core::geometry::NO_COLOR) | None => hide,
                    Some(c) => {
                        s = c;
                        (hide && self.marks_filtered) || hidden(&self.user_deleted, plan, p.rec)
                    }
                };
                if hide {
                    s |= viewer::HIDDEN;
                }
                if self.selected.contains(&(i as u32)) {
                    // A selected element is always solid.
                    s = s & (viewer::FADED - 1) | viewer::SELECTED;
                } else if mark == Some(ifc_core::geometry::NO_COLOR)
                    || (look.fade && mark.is_none())
                    || (out && (mark.is_none() || self.marks_filtered))
                {
                    s = s & (viewer::FADED - 1) | viewer::FADED;
                }
                s
            })
            .collect();
        v.set_state(self.key, &state);
        self.state_3d = state;
    }

    /// Is an element hidden by the user or, if they count, by the filters of the table?
    fn kept_from_view(&self, product: u32, filters: bool) -> bool {
        self.hidden_3d.contains(&product)
            || self
                .isolate_3d
                .as_ref()
                .is_some_and(|l| !l.contains(&product))
            || (filters && self.filtered.binary_search(&product).is_err())
    }

    fn name(&self) -> String {
        let name = self.model.as_ref().and_then(|m| m.path.file_name());
        name.unwrap_or_default().to_string_lossy().into_owned()
    }
}

struct App {
    /// The file that is being edited.
    doc: Doc,
    /// The other open files.
    others: Vec<Doc>,
    /// Last number given to a file or a change.
    counter: u64,
    ctx: egui::Context,
    tx: mpsc::Sender<Msg>,
    rx: mpsc::Receiver<Msg>,

    busy: Option<(String, f32)>,
    status: String,

    // Filters.
    show_types: bool,

    // Editing.
    edit_attr: String,
    edit_value: String,
    prop_dialog: Option<PropDialog>,
    add_dialog: Option<AddDialog>,
    help: bool,
    /// Files opened before.
    recent: Vec<PathBuf>,
    /// Changes that were not saved before a crash.
    rescued: Vec<rescue::Header>,
    /// Waits for an answer: there are unsaved changes.
    leaving: Option<start::Leave>,
    quit: bool,
    /// File and state of its edits that is being written.
    saving: Option<(u64, u64)>,
    /// Dialogs are opened at the end of the frame, attached to the main window.
    want_save: bool,
    want_open: bool,
    /// The file being opened comes next to the open ones, instead of replacing them.
    adding: bool,
    /// Files to add as soon as the one before is open.
    waiting: std::collections::VecDeque<PathBuf>,
    /// The file whose position is being edited.
    position_of: Option<u64>,
    merging: Option<Merging>,
    /// The file to close, waiting for a confirmation.
    closing: Option<u64>,
    picture: Option<PictureDialog>,
    drawing: Option<drawing::Dialog>,
    color_dialog: Option<ColorDialog>,
    place_dialog: Option<place::Dialog>,
    similar_dialog: Option<similar::Dialog>,
    /// What had to be the same the last times.
    similar: Vec<Vec<Field>>,
    /// The colour used last.
    last_color: ColorDialog,
    want_picture: bool,
    error: Option<String>,
    /// Path, size, notes and a title.
    saved: Option<(PathBuf, u64, Vec<String>, &'static str)>,

    tools: tools::Tools,
    views: views::Views,
    notes: notes::Notes,
    checks: checks::Checks,
    papers: documents::Papers,
    gltf: Option<gltf::Dialog>,
    session: session::Sessions,
    sequence: sequence::Sequence,

    // Table.
    layout: lists::Layout,
    import: Option<lists::Import>,

    // Find by data.
    find_open: bool,
    find_rows: Vec<FindRow>,
    find_in_shown: bool,
    /// What a click in the left panel does.
    mode: Mode,
    /// What the filters take out is see-through instead of hidden.
    fade_rest: bool,
    /// The search box gets the keyboard.
    focus_search: bool,

    // 3D view.
    viewer: Option<Viewer>,
    show_3d: bool,
    show_table: bool,
    /// A click selects whole assemblies.
    whole: bool,
    /// Changes to a selected assembly also change its parts.
    with_parts: bool,
    name_dialog: Option<groups::NameDialog>,
    show_spaces: bool,
    labels: labels::Labels,
    /// The picture and choices that the labels are for.
    labels_seen: Option<(u64, labels::Labels)>,
    /// Why there are no labels.
    labels_hint: &'static str,
    /// Show everything but the selection faintly.
    fade_others: bool,
    sections: Sections,
    /// Draw elements in their colours from the file (else by class).
    use_file_colors: bool,
}

impl App {
    fn new(ctx: egui::Context) -> Self {
        let (tx, rx) = mpsc::channel();
        App {
            ctx,
            tx,
            rx,
            doc: Doc::new(0),
            others: Vec::new(),
            counter: 0,
            busy: None,
            status: "Ready.".into(),
            show_types: false,
            edit_attr: "Tag".into(),
            edit_value: String::new(),
            prop_dialog: None,
            add_dialog: None,
            help: false,
            recent: start::recent(),
            rescued: rescue::waiting(),
            leaving: None,
            quit: false,
            saving: None,
            want_save: false,
            want_open: false,
            adding: false,
            waiting: Default::default(),
            position_of: None,
            merging: None,
            closing: None,
            picture: None,
            drawing: None,
            color_dialog: None,
            place_dialog: None,
            similar_dialog: None,
            similar: similar::load(),
            last_color: ColorDialog {
                rgb: [235, 90, 40],
                clear: 0.0,
            },
            want_picture: false,
            error: None,
            saved: None,
            tools: Default::default(),
            views: Default::default(),
            notes: Default::default(),
            checks: Default::default(),
            papers: Default::default(),
            gltf: None,
            session: Default::default(),
            sequence: Default::default(),
            layout: lists::Layout::load(),
            import: None,
            find_open: false,
            find_rows: vec![FindRow {
                field: "Anything".into(),
                op: Op::Contains,
                value: String::new(),
            }],
            find_in_shown: true,
            mode: Mode::Only,
            fade_rest: false,
            focus_search: false,
            viewer: None,
            show_3d: true,
            show_table: !setting(NO_TABLE),
            whole: false,
            with_parts: false,
            name_dialog: None,
            show_spaces: false,
            labels: Default::default(),
            labels_seen: None,
            labels_hint: "",
            fade_others: false,
            sections: Sections::default(),
            use_file_colors: true,
        }
    }

    // ----- background work -------------------------------------------------------------------

    /// Opens a file instead of the open ones.
    fn open_file(&mut self, path: PathBuf) {
        if self.busy.is_some() {
            return;
        }
        self.store_session();
        self.doc.forget_rescue();
        self.others.iter_mut().for_each(Doc::forget_rescue);
        self.others.clear();
        self.doc = Doc::new(self.number());
        if let Some(v) = &mut self.viewer {
            v.clear();
        }
        self.sections = Sections::default();
        self.close_dialogs();
        self.tools = Default::default();
        self.sequence = Default::default();
        self.load(path, false);
    }

    /// Opens a file next to the open ones.
    fn add_file(&mut self, path: PathBuf) {
        if scans::is_cloud(&path) {
            if self.busy.is_none() {
                self.add_cloud(path);
            }
        } else if self.doc.model.is_none() {
            self.open_file(path);
        } else if self.busy.is_none() {
            self.load(path, true);
        }
    }

    fn close_dialogs(&mut self) {
        self.import = None;
        self.prop_dialog = None;
        self.add_dialog = None;
        self.color_dialog = None;
        self.place_dialog = None;
        self.similar_dialog = None;
        self.merging = None;
        self.position_of = None;
        self.closing = None;
        self.drawing = None;
    }

    fn number(&mut self) -> u64 {
        self.counter += 1;
        self.counter
    }

    /// Makes another open file the one that is edited.
    fn activate(&mut self, key: u64) {
        if let Some(k) = self.others.iter().position(|d| d.key == key) {
            self.prop_dialog = None;
            self.add_dialog = None;
            self.import = None;
            // Only the file being edited has a selection.
            self.doc.selected.clear();
            self.doc.focus = None;
            std::mem::swap(&mut self.doc, &mut self.others[k]);
            self.doc.filter_dirty = true;
            self.status = format!("Now editing {}.", self.doc.name());
        }
    }

    fn close_file(&mut self, key: u64) {
        if self.doc.key == key {
            let Some(next) = self.others.first().map(|d| d.key) else {
                return;
            };
            self.activate(next);
        }
        if let Some(d) = self.doc_mut(key) {
            d.forget_rescue();
        }
        self.others.retain(|d| d.key != key);
        self.sequence.forget(key);
        if let Some(v) = &mut self.viewer {
            v.remove_layer(key);
        }
        self.close_dialogs();
    }

    fn doc_mut(&mut self, key: u64) -> Option<&mut Doc> {
        std::iter::once(&mut self.doc)
            .chain(&mut self.others)
            .find(|d| d.key == key)
    }

    fn load(&mut self, path: PathBuf, adding: bool) {
        self.adding = adding;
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
            if let Ok(m) = &res {
                m.assemblies();
            }
            tx.send(Msg::Loaded(path, res)).ok();
            ctx.request_repaint();
        });
    }

    /// Recomputes derived edit state and starts planning the save in the background.
    fn edits_changed(&mut self) {
        self.doc.generation = self.number();
        self.doc.user_deleted.clear();
        self.doc.overrides.clear();
        for e in &self.doc.edits {
            match e {
                Edit::Delete(t) => self.doc.user_deleted.extend(t.iter().copied()),
                Edit::SetAttr {
                    targets,
                    attr,
                    value,
                } => {
                    for &t in targets {
                        self.doc.overrides.insert(
                            (t, attr.to_ascii_lowercase()),
                            value.as_str().unwrap_or_default(),
                        );
                    }
                }
                Edit::SetProp { .. }
                | Edit::AddProp { .. }
                | Edit::SetColor { .. }
                | Edit::Move { .. }
                | Edit::Turn { .. }
                | Edit::Copy { .. }
                | Edit::Quantities(_)
                | Edit::Schedules(_)
                | Edit::Groups(_)
                | Edit::Documents(_) => {}
            }
        }
        self.doc.new_colors = ifc_core::color::new_colors(&self.doc.edits)
            .into_iter()
            .collect();
        self.doc.redo.clear();
        self.doc.filter_dirty = true;
        self.doc.edit_for = None;
        self.doc.focus_psets = None;
        self.show_places(self.doc.key);
        let Some(m) = self.doc.model.clone() else {
            return;
        };
        if self.doc.edits.is_empty() {
            self.doc.plan = None;
            return;
        }
        let edits = self.doc.edits.clone();
        let gen = self.doc.generation;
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
        let gen = self.doc.key;
        self.doc.geom_progress = Some(0.0);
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
            let mut sizes = std::mem::take(&mut g.quantities);
            ifc_core::quantity::add_weights(&m, &mut sizes);
            let scene = GpuScene::upload(&device, g);
            tx.send(Msg::Scene(gen, Box::new(scene), colors, sizes))
                .ok();
            ctx.request_repaint();
        });
    }

    /// Uploads colours and visibility to the viewer when anything they depend on changed.
    fn sync_3d(&mut self) {
        let Some(v) = self.viewer.as_mut() else {
            return;
        };
        let look = Look {
            fade: self.fade_others && !self.doc.selected.is_empty(),
            file_colors: self.use_file_colors,
            fade_rest: self.fade_rest,
            spaces: self.show_spaces,
        };
        for d in std::iter::once(&mut self.doc).chain(&mut self.others) {
            d.sync_3d(v, look);
        }
    }

    /// Forces the 3D colours and visibility to be uploaded again.
    fn touch_3d(&mut self) {
        for d in std::iter::once(&mut self.doc).chain(&mut self.others) {
            d.state_sig = (u64::MAX, 0);
        }
    }

    fn selection_bounds(&self) -> Option<[f32; 6]> {
        let v = self.viewer.as_ref()?;
        let selected = self.doc.selected.iter();
        selected
            .filter_map(|&i| v.bounds_of(self.doc.key, i))
            .reduce(viewer::join)
    }

    fn fit_3d(&mut self) {
        let b = self
            .selection_bounds()
            .or_else(|| Some(self.viewer.as_ref()?.bounds()));
        if let (Some(b), Some(v)) = (b, self.viewer.as_mut()) {
            v.fit(b);
        }
    }

    fn hide_selected(&mut self) {
        self.doc.hidden_3d.extend(self.doc.selected.iter().copied());
        self.doc.selected.clear();
        self.doc.focus = None;
        self.touch_3d();
    }

    fn isolate_selected(&mut self) {
        if !self.doc.selected.is_empty() {
            self.doc.isolate_3d = Some(self.doc.selected.clone());
            self.touch_3d();
        }
    }

    fn show_all_3d(&mut self) {
        self.doc.hidden_3d.clear();
        self.doc.isolate_3d = None;
        self.touch_3d();
    }

    /// The last measurement in detail.
    fn measure_bar(&mut self, ui: &mut egui::Ui) {
        let Some(v) = self.viewer.as_mut().filter(|v| v.measuring) else {
            return;
        };
        let unit = v.space().unit;
        ui.horizontal_wrapped(|ui| {
            ui.label("Find:");
            let before = v.find;
            for (f, name, hint) in [
                (
                    viewer::Find::Any,
                    "Automatic",
                    "The nearest corner, else a line, else the surface",
                ),
                (
                    viewer::Find::Point,
                    "Points",
                    "Corners, middles of lines, and any place you click",
                ),
                (viewer::Find::Line, "Lines", "Only lines and round edges"),
                (viewer::Find::Surface, "Surfaces", "Only whole surfaces"),
                (
                    viewer::Find::Centre,
                    "Centres",
                    "Centres of round edges, and axes of tubes and holes",
                ),
                (
                    viewer::Find::Angle,
                    "Angle",
                    "Three points: the angle at the second one",
                ),
                (
                    viewer::Find::Place,
                    "Coordinates",
                    "X, Y and Z of a point, as in the file",
                ),
            ] {
                let button = egui::Button::selectable(v.find == f, name);
                if ui.add(button).on_hover_text(hint).clicked() {
                    v.set_find(f);
                }
            }
            if v.find != before {
                ui.ctx().request_repaint();
            }
            if matches!(v.find, viewer::Find::Angle | viewer::Find::Place) {
                return;
            }
            ui.separator();
            for (a, name, hint) in [
                (viewer::Along::Straight, "Straight", "The real distance"),
                (
                    viewer::Along::Horizontal,
                    "Horizontal",
                    "Without the difference in height",
                ),
                (
                    viewer::Along::Vertical,
                    "Vertical",
                    "Only the difference in height",
                ),
            ] {
                ui.selectable_value(&mut v.along, a, name)
                    .on_hover_text(hint);
            }
        });
        // Always there: the view must not move under the cursor.
        ui.horizontal(|ui| {
            let Some(m) = v.measures.last() else {
                ui.weak("Nothing measured yet.");
                return;
            };
            let d = &m.distance;
            ui.strong(format!("{}: {}", m.what(), m.result(unit)))
                .on_hover_text(match d.way {
                    Way::Direct => "Straight from the one point to the other",
                    Way::Length => "You chose the same line twice",
                    Way::Perpendicular => "Measured at a right angle",
                    Way::Shortest => "The shortest distance between the two",
                    Way::Diameter | Way::Radius => "You chose the same round thing twice",
                    Way::Area(_) => "You chose the same surface twice",
                    Way::Angle => "At the second of the three points",
                });
            ui.separator();
            if m.is_distance() {
                if let Some(a) = d.angle {
                    ui.label(format!("Angle {}", viewer::angle_text(a)));
                    ui.separator();
                }
                let [x, y, z] = d.delta().map(|x| viewer::length_text(x * unit));
                ui.label(format!("X {x}  ·  Y {y}  ·  Height {z}"));
                ui.separator();
            }
            let places = v.measures.iter().filter_map(|m| m.place);
            let places: Vec<String> = places
                .map(|[x, y, z]| format!("{x:.4}\t{y:.4}\t{z:.4}"))
                .collect();
            if !places.is_empty()
                && ui
                    .button("Copy coordinates")
                    .on_hover_text("X, Y and Z of all points in metres, to paste into Excel")
                    .clicked()
            {
                ui.ctx().copy_text(places.join("\n"));
            }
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
        let space = self.viewer.as_ref().map(|v| (v.space(), v.bounds()));
        let Some((viewer::Space { origin, unit }, bounds)) = space else {
            return;
        };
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
            v.look_from(n);
        }
        let clip = &mut self.sections.clip;
        ui.horizontal_wrapped(|ui| {
            let box_hint = "Show only what is inside a box";
            let switched = ui.checkbox(&mut clip.on, "Box").on_hover_text(box_hint);
            if switched.changed() && clip.on && !clip.placed {
                clip.around(selection.unwrap_or(bounds));
                // The height plane is only a suggestion until it is moved.
                let planes = self.sections.planes.iter_mut().filter(|s| !s.placed);
                planes.for_each(|s| s.on = false);
            }
            if !clip.on {
                return;
            }
            for (k, name) in ["X", "Y", "Height"].into_iter().enumerate() {
                ui.label(name);
                for side in 0..2 {
                    let mut x = clip.sides[k][side] + origin[k];
                    let speed = ((bounds[k + 3] - bounds[k]) as f64 / 1000.0).max(0.001 / unit);
                    let decimals = if unit < 0.01 { 0 } else { 3 };
                    let drag = egui::DragValue::new(&mut x)
                        .speed(speed)
                        .max_decimals(decimals);
                    let hint = ["From (drag, or click and type)", "To"][side];
                    if ui.add(drag).on_hover_text(hint).changed() {
                        clip.sides[k][side] = x - origin[k];
                    }
                }
                let [a, b] = clip.sides[k];
                clip.sides[k] = [a.min(b), b.max(a)];
                ui.separator();
            }
            if ui
                .add_enabled(selection.is_some(), egui::Button::new("Around selection"))
                .clicked()
            {
                clip.around(selection.unwrap());
            }
            if ui.button("Around everything").clicked() {
                clip.around(bounds);
            }
        });
    }

    fn view_3d(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            if ui
                .button("Zoom to fit")
                .on_hover_text("Zoom to the selection, or to everything (F)")
                .clicked()
            {
                self.fit_3d();
            }
            self.view_menu(ui);
            ui.toggle_value(&mut self.views.open, "Saved views")
                .on_hover_text("Keep this view, or go back to one you kept (V)");
            ui.toggle_value(&mut self.notes.open, "Notes")
                .on_hover_text("Notes with drawings on the view, also to and from BCF files (N)");
            if ui
                .button("Picture…")
                .on_hover_text("Save this 3D view as a picture in high resolution (Ctrl+P)")
                .clicked()
            {
                self.open_picture();
            }
            if ui
                .button("Drawing…")
                .on_hover_text("A section or side view with lines, to scale, as PDF or DXF")
                .clicked()
            {
                self.open_drawing();
            }
            if let Some(f) = self.doc.geom_progress {
                ui.add(
                    egui::ProgressBar::new(f)
                        .desired_width(160.0)
                        .text(format!("Building 3D… {:.0}%", f * 100.0)),
                );
            }
            if let Some(v) = self.viewer.as_mut() {
                ui.separator();
                ui.toggle_value(&mut v.box_mode, "Select box")
                    .on_hover_text(
                        "Drag a box to select (B).\n\
                         Left to right: elements fully inside.\n\
                         Right to left: elements the box touches.\n\
                         Ctrl: add to selection · Alt: remove from selection",
                    );
            }
            let mut whole = self.whole;
            if ui
                .toggle_value(&mut whole, "Assemblies")
                .on_hover_text(
                    "On: a click selects the whole assembly (A).\n\
                     Off: only the element.",
                )
                .changed()
            {
                self.set_whole(whole);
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
                    .on_hover_text("Measure between points, lines and surfaces (M)")
                    .changed()
                {
                    v.cancel_measure();
                }
            }
            ui.toggle_value(&mut self.labels.on, "Labels")
                .on_hover_text("Write the name, tag, status or another property on elements (L)");
            if let Some(v) = &mut self.viewer {
                let mut on = v.walk.on;
                if ui
                    .toggle_value(&mut on, "Walk")
                    .on_hover_text("Go through the model like a person (W)")
                    .changed()
                {
                    v.set_walking(on);
                }
            }
            let measuring = self.viewer.as_ref().filter(|v| v.measuring);
            let hint = if self.sections.pick_face {
                "Click a face to cut along it"
            } else if let Some(v) = measuring {
                if v.find == viewer::Find::Place {
                    "Click a point to see its coordinates"
                } else if v.find == viewer::Find::Angle {
                    match (&v.measure_from, &v.measure_via) {
                        (None, _) => "Click the first of three points",
                        (_, None) => "Click the point where the angle is · Esc: cancel",
                        _ => "Click the last point · Esc: cancel",
                    }
                } else if v.measure_from.is_some() {
                    "Click where to measure to · Esc: cancel"
                } else {
                    "Click a point, line or surface to measure from"
                }
            } else if self.viewer.as_ref().is_some_and(|v| v.walk.on) {
                "Drag: look around · Click a floor: go there"
            } else if self.viewer.as_ref().is_some_and(|v| v.box_mode) {
                "Drag right: fully inside · Drag left: touching · Ctrl: add · Alt: remove · Right-drag: pan"
            } else {
                "Drag: turn · Right-drag: move · Wheel: zoom · Click: select · Right-click: menu"
            };
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add(egui::Label::new(egui::RichText::new(hint).weak()).truncate());
            });
        });
        if self.sections.on {
            self.section_bar(ui);
        }
        self.measure_bar(ui);
        self.labels_bar(ui);
        self.walk_bar(ui);
        self.draft_bar(ui);
        self.session_bar(ui);
        self.filter_bar(ui);
        let Some(v) = self.viewer.as_mut() else {
            return;
        };
        let mut planes = [None; viewer::MAX_PLANES];
        if self.sections.on {
            for (p, s) in planes.iter_mut().zip(&self.sections.planes) {
                *p = s.on.then(|| s.plane());
            }
            if self.sections.clip.on {
                let sides = self.sections.clip.planes().map(Some);
                planes[viewer::MAX_PLANES - 6..].copy_from_slice(&sides);
            }
        }
        v.set_planes(planes);
        let event = v.ui(ui);
        let area = v.area.take();
        self.draw_on_view(ui, area.as_ref());
        self.update_labels();
        let Some(v) = self.viewer.as_mut() else {
            return;
        };
        if let (true, Some(ViewEvent::Picked { product, at, .. })) =
            (self.sections.pick_face, &event)
        {
            let hit = product.and_then(|p| v.surface_at(p, *at));
            if let Some(h) = hit {
                let b = v.bounds();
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
        if let (true, Some(ViewEvent::Picked { product, at, .. })) =
            (v.walk.on && !v.measuring, &event)
        {
            // A floor is somewhere to go; anything else is selected.
            let hit = product.and_then(|p| v.surface_at(p, *at));
            if let Some(p) = hit.and_then(|h| v.floor_at(&h)) {
                v.walk_to(p);
                ui.ctx().request_repaint();
                return;
            }
        }
        if let (true, Some(ViewEvent::Picked { at, .. })) = (v.measuring, &event) {
            v.measure_click(*at, viewer::REACH * ui.ctx().pixels_per_point());
            ui.ctx().request_repaint();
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
            let key = self.doc.key;
            let touched = touched.into_iter().filter(|e| e.0 == key).map(|e| e.1);
            let touched = touched.collect();
            self.box_select(rect, window, touched, add, remove);
        } else if let Some(ViewEvent::Picked { product, add, .. }) = event {
            match product {
                // An element of another file: that file is edited from now on.
                Some((key, pi)) => {
                    self.activate(key);
                    self.pick(pi, add);
                    self.scroll_to(pi);
                }
                None if !add => {
                    self.doc.selected.clear();
                    self.doc.focus = None;
                }
                None => {}
            }
        } else if let Some(ViewEvent::Menu { product }) = event {
            // The menu is about the element under the cursor, or the selection it is part of.
            if let Some((key, pi)) = product {
                self.activate(key);
                self.pick_for_menu(pi);
                self.scroll_to(pi);
            }
        }
        let any = !self.doc.selected.is_empty();
        let info = self.menu_info();
        let mut act = None;
        if let Some(r) = area {
            r.context_menu(|ui| act = explore::act_menu(ui, any, &info));
        }
        if let Some(a) = act {
            self.act(a);
        }
    }

    /// How the 3D view looks.
    fn walk_bar(&mut self, ui: &mut egui::Ui) {
        let Some(v) = self.viewer.as_mut().filter(|v| v.walk.on) else {
            return;
        };
        let mut stop = false;
        ui.horizontal_wrapped(|ui| {
            ui.label(
                "Click a floor to stand on it · Arrow keys: walk, turn · A, D: sideways · Shift: \
                 faster · Page up, down: rise, sink",
            );
            ui.checkbox(&mut v.walk.on_floor, "Stay on the floor")
                .on_hover_text("Go up and down stairs and ramps. Off: fly");
            stop = ui.button("Stop (Esc)").clicked();
        });
        if stop {
            v.set_walking(false);
        }
    }

    fn view_menu(&mut self, ui: &mut egui::Ui) {
        use egui::containers::menu::{MenuButton, MenuConfig};
        let stay = MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        MenuButton::new("View").config(stay).ui(ui, |ui| {
            ui.set_min_width(230.0);
            let mut touch = false;
            if let Some(v) = self.viewer.as_mut() {
                let mut light = v.light_background();
                if ui.checkbox(&mut light, "Light background").changed() {
                    v.set_light_background(light);
                    save_setting(LIGHT_BACKGROUND, light);
                }
                let mut best = v.quality();
                if ui
                    .checkbox(&mut best, "Best shading (Q)")
                    .on_hover_text("Soft shadows and edge lines. Turn off for slow graphics cards")
                    .changed()
                {
                    v.set_quality(best);
                    save_setting(SIMPLE_SHADING, !best);
                }
                let mut parallel = v.parallel();
                if ui
                    .checkbox(&mut parallel, "Parallel, as in drawings (P)")
                    .on_hover_text("Things don't get smaller further away")
                    .changed()
                {
                    v.set_parallel(parallel);
                }
            }
            ui.separator();
            touch |= ui
                .checkbox(&mut self.use_file_colors, "Colours from the file")
                .on_hover_text("Off: a colour for each class")
                .changed();
            touch |= ui
                .checkbox(&mut self.fade_others, "Fade all but the selection (T)")
                .changed();
            touch |= ui
                .checkbox(&mut self.show_spaces, "Show rooms (spaces)")
                .changed();
            ui.separator();
            if ui.checkbox(&mut self.show_table, "Table").changed() {
                save_setting(NO_TABLE, !self.show_table);
            }
            if ui
                .checkbox(&mut self.show_types, "Also list type objects")
                .on_hover_text("IFC types, which have no place in the building themselves")
                .changed()
            {
                self.doc.filter_dirty = true;
            }
            if touch {
                self.touch_3d();
            }
        });
    }

    fn save(&mut self, frame: &eframe::Frame) {
        let Some(m) = self.doc.model.clone() else {
            return;
        };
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
        self.saving = Some((self.doc.key, self.doc.generation));
        log(&format!("save: chosen {}", path.display()));
        let plan = self
            .doc
            .plan
            .as_ref()
            .filter(|(g, _)| *g == self.doc.generation)
            .map(|(_, p)| p.clone());
        let edits = self.doc.edits.clone();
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
                            self.opened(&path);
                            let m = Arc::new(m);
                            if self.adding {
                                let new = Doc::new(self.number());
                                self.others.push(std::mem::replace(&mut self.doc, new));
                                let last = self.others.last_mut().unwrap();
                                last.selected.clear();
                                last.focus = None;
                                self.close_dialogs();
                            }
                            if self.others.is_empty() {
                                self.load_views(&path);
                                self.load_notes(&path);
                                self.find_session(&path);
                            }
                            self.doc.class_colors = (0..m.type_names.len())
                                .map(|t| viewer::class_color(m.class_name(t as u16)))
                                .collect();
                            self.doc.model = Some(m.clone());
                            self.doc.file = Some(m.clone());
                            self.doc.filter_dirty = true;
                            self.start_geometry(m);
                            self.find_rescue();
                        }
                        Err(e) => {
                            self.status = format!("Could not open {}.", path.display());
                            self.error = Some(format!("{}\n{e}", self.status));
                        }
                    }
                }
                Msg::Planned(gen, res) => {
                    if let Some(d) = self.others.iter_mut().find(|d| d.generation == gen) {
                        d.plan = res.ok().map(|p| (gen, Arc::new(p)));
                    } else if gen == self.doc.generation {
                        match res {
                            Ok(p) => {
                                if !p.warnings.is_empty() {
                                    self.status = format!("Note: {}", p.warnings.join(" "));
                                }
                                self.doc.plan = Some((gen, Arc::new(p)));
                                self.doc.filter_dirty = true;
                            }
                            Err(e) => self.status = format!("Error: {e}"),
                        }
                    }
                }
                Msg::Found(gen, action, desc, hits) => {
                    self.busy = None;
                    if gen == self.doc.key {
                        self.apply_found(action, desc, hits);
                    }
                }
                Msg::Names(gen, mut names) => {
                    let status = ifc_core::groups::STATUS_FIELD;
                    if !names.iter().any(|n| n == status) {
                        names.insert(0, status.into());
                    }
                    if gen == self.doc.key {
                        self.doc.find_names = Some(names);
                    }
                }
                Msg::Values(key, generation, field, data, more) => {
                    self.values_ready(key, generation, field, data, more)
                }
                Msg::Labels(key, generation, fields, v) => {
                    self.labels_ready(key, generation, fields, v)
                }
                Msg::Do(f) => f(self),
                Msg::Note(text) => {
                    self.busy = None;
                    self.status = text;
                }
                Msg::Cells(key, generation, cells) => self.cells_ready(key, generation, cells),
                Msg::Exported(res) => {
                    self.busy = None;
                    match res {
                        Ok(s) => self.status = s,
                        Err(e) => self.error = Some(format!("The table was not exported:\n{e}")),
                    }
                }
                Msg::Sheet(key, path, res) => self.sheet_ready(key, path, res),
                Msg::Changes(key, generation, clear, c) => {
                    self.changes_ready(key, generation, clear, c)
                }
                Msg::Parts(key, generation, by, parts) => {
                    self.parts_ready(key, generation, by, parts)
                }
                Msg::Sequence(key, all, tree) => self.sequence_ready(key, all, tree),
                Msg::Steps(key, parts, first, length) => {
                    self.steps_ready(key, parts, first, length)
                }
                Msg::Split(res) => self.split_ready(res),
                Msg::Versions(files, res) => self.versions_ready(files, res),
                Msg::Clashes(files, res) => self.clashes_ready(files, res),
                Msg::Colors(key, field, colors) => {
                    if let Some(d) = self.doc_mut(key) {
                        d.value_colors = Some((field, colors));
                        d.state_sig = (u64::MAX, 0);
                    }
                }
                Msg::GeomProgress(gen, f) => {
                    if let Some(d) = self.doc_mut(gen) {
                        d.geom_progress = Some(f);
                    }
                }
                Msg::Scene(gen, scene, colors, sizes) => {
                    if let Some(d) = self.doc_mut(gen) {
                        d.file_colors = colors;
                        d.placed = Default::default();
                        d.rows.quantities = Some(Arc::new(sizes));
                        d.fill_lists();
                        d.geom_progress = None;
                        d.state_sig = (u64::MAX, 0);
                        let position = d.position;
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
                            let first = v.layers.is_empty();
                            v.add_layer(gen, *scene, position);
                            self.sections.extend(v.bounds());
                            if !first && v.far_away(gen) {
                                self.status += " This file lies far away from the others: use \
                                                Position… in the list of files to move it.";
                            }
                        }
                        self.show_places(gen);
                    }
                }
                Msg::Picture(res) => {
                    self.status = match res {
                        Ok(p) => format!("Picture saved: {}", p.display()),
                        Err(e) => format!("The picture could not be saved: {e}"),
                    }
                }
                Msg::Merged(res) => {
                    self.busy = None;
                    self.status = match res {
                        Ok((path, size, notes)) => {
                            let s = format!("{} Saved {}.", notes[0], path.display());
                            self.saved =
                                Some((path, size, notes, "The merged model was saved to:"));
                            s
                        }
                        Err(e) => {
                            self.error = Some(format!("The files could not be merged:\n{e}"));
                            format!("The files could not be merged: {e}")
                        }
                    };
                }
                Msg::Saved(res) => {
                    self.busy = None;
                    self.status = match res {
                        Ok((path, size, s)) => {
                            if let Some((key, generation)) = self.saving.take() {
                                if let Some(d) = self.doc_mut(key) {
                                    d.saved_generation = Some(generation);
                                }
                            }
                            self.copy_views(&path);
                            self.copy_notes(&path);
                            let title = "The edited model was saved to:";
                            self.saved = Some((path, size, Vec::new(), title));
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
        self.doc
            .plan
            .as_ref()
            .filter(|(g, _)| *g == self.doc.generation)
            .map(|(_, p)| p.as_ref())
    }

    fn is_hidden(&self, rec: u32) -> bool {
        hidden(&self.doc.user_deleted, self.current_plan(), rec)
    }

    fn display_attr(&self, m: &Model, pi: u32, attr: &str) -> String {
        display_attr(&self.doc.overrides, m, pi, attr)
    }

    fn refilter(&mut self) {
        self.doc.filter_dirty = false;
        let Some(m) = self.doc.model.clone() else {
            return;
        };
        let q = self.doc.search.trim().to_lowercase();
        let guids = explore::only_guids(&self.doc.search);
        let filters = self.mode != Mode::Select;
        let (deleted, plan, overrides) = (
            &self.doc.user_deleted,
            self.current_plan(),
            &self.doc.overrides,
        );
        let (show_types, node_filter) = (self.show_types, self.doc.node_filter.filter(|_| filters));
        let facets = &self.doc.explore.facets;
        let visible: Vec<u32> = (0..m.products.len() as u32)
            .into_par_iter()
            .filter(|&i| {
                let p = &m.products[i as usize];
                if hidden(deleted, plan, p.rec) {
                    return false;
                }
                if facets.iter().any(|f| !f.hit[i as usize]) {
                    return false;
                }
                let f = m.flags(p.rec);
                if !show_types && f & flags::TYPE_OBJECT != 0 {
                    return false;
                }
                if node_filter.is_some_and(|n| !explore::in_node(&m, i, n)) {
                    return false;
                }
                if let Some(l) = &guids {
                    return l.contains(&*p.guid);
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
        self.doc.node_counts = nc;
        // Class counts follow the other filters, so the list shows what each class would add.
        let mut counts: HashMap<u16, usize> = HashMap::new();
        for &i in &visible {
            *counts.entry(m.products[i as usize].class).or_default() += 1;
        }
        let mut cc: Vec<(u16, usize)> = counts.into_iter().collect();
        cc.sort_by(|a, b| m.class_name(a.0).cmp(m.class_name(b.0)));
        self.doc.class_counts = cc;
        let e = &mut self.doc.explore;
        e.rows_dirty = true;
        self.doc.filtered = visible.clone();
        if let Some(l) = &mut e.list {
            let mut counts = vec![0; l.data.texts.len() + 1];
            for &i in &visible {
                for k in l.places(i) {
                    counts[k] += 1;
                }
            }
            l.counts = counts;
            if filters && !l.ticked.is_empty() {
                self.doc.filtered.retain(|&i| l.passes(i));
            }
        }
        e.pool = visible;
        let still: HashSet<u32> = self
            .doc
            .selected
            .iter()
            .copied()
            .filter(|&i| !self.is_hidden(m.products[i as usize].rec))
            .collect();
        self.doc.selected = still;
        if self
            .doc
            .focus
            .is_some_and(|f| !self.doc.selected.contains(&f))
        {
            self.doc.focus = self.doc.selected.iter().next().copied();
        }
        self.doc.anchor = None;
        self.doc.rows.dirty = true;
        self.doc.state_sig = (u64::MAX, 0);
    }

    /// Runs the conditions of the Find window in the background.
    fn run_find(&mut self, action: FindAction) {
        let Some(m) = self.doc.model.clone() else {
            return;
        };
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
        let (tx, ctx, gen) = (self.tx.clone(), self.ctx.clone(), self.doc.key);
        let edits = self.doc.edits.clone();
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

    /// The window that colours the selection.
    fn color_window(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.color_dialog else {
            return;
        };
        let (mut open, mut apply) = (true, false);
        egui::Window::new("Colour of the selected elements")
            .open(&mut open)
            .resizable(false)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    for rgb in [
                        [220, 50, 47],
                        [235, 120, 30],
                        [245, 200, 40],
                        [80, 170, 70],
                        [40, 160, 160],
                        [50, 110, 210],
                        [130, 80, 190],
                        [225, 225, 225],
                        [130, 130, 130],
                        [50, 50, 50],
                    ] {
                        let (r, resp) =
                            ui.allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::click());
                        let [a, b, c] = rgb;
                        ui.painter()
                            .rect_filled(r, 4.0, egui::Color32::from_rgb(a, b, c));
                        if d.rgb == rgb {
                            let line = egui::Stroke::new(2.0, ui.visuals().strong_text_color());
                            ui.painter()
                                .rect_stroke(r, 4.0, line, egui::StrokeKind::Outside);
                        }
                        if resp.clicked() {
                            d.rgb = rgb;
                        }
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Other colour");
                    ui.color_edit_button_srgb(&mut d.rgb);
                });
                ui.add(
                    egui::Slider::new(&mut d.clear, 0.0..=90.0)
                        .fixed_decimals(0)
                        .suffix(" %")
                        .text("Transparency"),
                );
                ui.weak("The colour is written into the IFC file when you save.");
                let n = self.doc.selected.len();
                let text = format!("Apply to {} selected", fmt_n(n));
                if ui.add_enabled(n > 0, egui::Button::new(text)).clicked() {
                    apply = true;
                }
            });
        self.color_dialog = open.then_some(d);
        if apply {
            self.last_color = d;
            self.apply_color(d);
        }
    }

    fn apply_color(&mut self, d: ColorDialog) {
        let Some(m) = self.doc.model.clone() else {
            return;
        };
        let mut chosen: Vec<u32> = self.doc.selected.iter().copied().collect();
        chosen.sort_unstable();
        let chosen: Vec<u32> = chosen.iter().map(|&i| m.products[i as usize].rec).collect();
        let targets = ifc_core::color::colorable(&m, &chosen);
        if targets.is_empty() {
            self.status = "The selected elements have no shape of their own to colour.".into();
            return;
        }
        self.status = format!("Coloured {} element(s).", fmt_n(targets.len()));
        if targets.len() < chosen.len() {
            let n = fmt_n(chosen.len() - targets.len());
            self.status += &format!(" {n} have no shape of their own.");
        }
        self.status += " Clear the selection (Esc) to see it. Ctrl+Z to undo.";
        let color = ifc_core::color::pack(d.rgb, d.clear as f64 / 100.0);
        self.doc.edits.push(Edit::SetColor { targets, color });
        self.edits_changed();
    }

    /// Searches for one condition right away (from the Properties panel).
    fn quick_find(&mut self, field: &str, op: Op, value: &str, action: FindAction) {
        if action == FindAction::List {
            self.organise(field.to_string());
            return;
        }
        self.find_rows = vec![FindRow {
            field: field.to_string(),
            op,
            value: value.to_string(),
        }];
        self.find_in_shown = false;
        self.run_find(action);
    }

    fn apply_found(&mut self, action: FindAction, desc: String, hits: Vec<bool>) {
        let Some(m) = self.doc.model.clone() else {
            return;
        };
        if action == FindAction::Filter {
            let n = hits.iter().filter(|&&h| h).count();
            if !self.find_in_shown {
                self.doc.clear_filters();
            }
            self.doc
                .explore
                .facets
                .push(explore::Facet::found(desc.clone(), hits));
            self.refilter();
            self.status = format!("{} element(s) where {desc}.", fmt_n(n));
            self.touch_3d();
            return;
        }
        let shown: Option<HashSet<u32>> = self
            .find_in_shown
            .then(|| self.doc.filtered.iter().copied().collect());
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
                self.doc.selected = found.iter().copied().collect();
            }
            FindAction::Add => self.doc.selected.extend(found.iter().copied()),
            FindAction::Remove => {
                for i in &found {
                    self.doc.selected.remove(i);
                }
            }
            FindAction::Filter | FindAction::List => unreachable!(),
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
            fmt_n(self.doc.selected.len())
        );
    }

    /// After selecting by data or in 3D: focus an element and make sure it is listed.
    fn reveal_selection(&mut self) {
        if self
            .doc
            .focus
            .is_none_or(|f| !self.doc.selected.contains(&f))
        {
            self.doc.focus = self.doc.selected.iter().min().copied();
        }
        let Some(pi) = self.doc.focus else { return };
        let listed: HashSet<u32> = self.doc.filtered.iter().copied().collect();
        if self.doc.selected.iter().any(|i| !listed.contains(i)) {
            // Clear the table filters so the whole selection is listed.
            self.doc.clear_filters();
            let keep = self.doc.selected.clone();
            self.refilter();
            self.doc.selected = keep;
            self.doc.focus = Some(pi);
        }
        self.scroll_to(pi);
    }

    /// Loads property names for the Find window's suggestions (once per model).
    fn load_find_names(&mut self) {
        if self.doc.find_names.is_some() {
            return;
        }
        let Some(m) = self.doc.model.clone() else {
            return;
        };
        self.doc.find_names = Some(Vec::new());
        let (tx, ctx, gen) = (self.tx.clone(), self.ctx.clone(), self.doc.key);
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
        let classes: Vec<String> = match &self.doc.model {
            Some(m) => self
                .doc
                .class_counts
                .iter()
                .map(|(c, _)| m.class_name(*c).to_string())
                .collect(),
            None => Vec::new(),
        };
        let focus_names: Vec<String> = self
            .doc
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
        egui::Window::new("Advanced search")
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
                                    match &self.doc.find_names {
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
                            idle && !self.doc.edits.is_empty(),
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
        let key = self.doc.key;
        let (Some(vp), Some(layer)) = (v.view_proj_of(key), v.layer(key)) else {
            return;
        };
        let state = &self.doc.state_3d;
        // (Not what a filter shows faintly.)
        let faded = self.fade_rest && self.doc.filtering(self.mode);
        let listed = |i: usize| !faded || self.doc.filtered.binary_search(&(i as u32)).is_ok();
        let visible = |i: usize| state.get(i).is_some_and(|s| s & viewer::HIDDEN == 0) && listed(i);
        let cut_away = v.cut_away(key);
        // Fully inside: every corner of the element's box projects inside the rectangle.
        let inside: Vec<u32> = layer
            .scene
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
        if self.whole {
            // Fully inside: all that can be seen of the assembly.
            let has_shape = |i: u32| {
                let b = layer.scene.product_bounds.get(i as usize);
                b.is_some_and(|b| !b[0].is_nan()) && visible(i as usize)
            };
            found = self.whole_found(found, |i| window && has_shape(i));
        }
        let n = found.len();
        if remove {
            for i in &found {
                self.doc.selected.remove(i);
            }
        } else if add {
            self.doc.selected.extend(found);
        } else {
            self.doc.selected = found;
        }
        self.reveal_selection();
        self.status = format!(
            "Box ({}): {} element(s). {} selected.",
            if window { "fully inside" } else { "touching" },
            fmt_n(n),
            fmt_n(self.doc.selected.len())
        );
    }

    fn select_all(&mut self) {
        self.doc.selected = self.doc.filtered.iter().copied().collect();
        if self.doc.focus.is_none() {
            self.doc.focus = self.doc.filtered.first().copied();
        }
    }

    fn delete_selected(&mut self) {
        let Some(m) = self.doc.model.clone() else {
            return;
        };
        if self.doc.selected.is_empty() {
            return;
        }
        let mut recs: Vec<u32> = self
            .doc
            .selected
            .iter()
            .map(|&i| m.products[i as usize].rec)
            .collect();
        recs.sort_unstable();
        let n = recs.len();
        self.doc.edits.push(Edit::Delete(recs));
        self.doc.selected.clear();
        self.doc.focus = None;
        self.status = format!(
            "Deleted {} element(s). Nothing is written until you save. Ctrl+Z to undo.",
            fmt_n(n)
        );
        self.edits_changed();
    }

    /// Where the last change begins in the list of edits.
    fn last_edit(&self) -> usize {
        let end = self.doc.edits.len();
        let batch = self.doc.batches.last().filter(|b| b.0 + b.1 == end);
        batch.map_or(end.saturating_sub(1), |b| b.0)
    }

    fn undo(&mut self) {
        let at = self.last_edit();
        let copies = regrow::makes_copies(&self.doc.edits[at..]);
        if let (true, Some(file)) = (copies, self.doc.file.clone()) {
            if self.busy.is_none() {
                let left = self.doc.edits[..at].to_vec();
                self.regrow("Undoing", file, left, None, |app, r| {
                    if app.grown(r).is_some() {
                        app.undo_now();
                    }
                });
            }
            return;
        }
        self.undo_now();
    }

    fn undo_now(&mut self) {
        let end = self.doc.edits.len();
        if end == 0 {
            return;
        }
        let whole = self.doc.batches.last().is_some_and(|b| b.0 + b.1 == end);
        let batch = self.doc.batches.pop_if(|_| whole);
        let undone = self
            .doc
            .edits
            .split_off(batch.as_ref().map_or(end - 1, |b| b.0));
        self.status = format!("Undid {}.", change_text(&undone, &batch));
        let mut redo = std::mem::take(&mut self.doc.redo);
        redo.push((undone, batch));
        self.edits_changed();
        self.doc.redo = redo;
    }

    fn redo(&mut self) {
        let next = self.doc.redo.last().filter(|x| regrow::makes_copies(&x.0));
        if let (Some((more, _)), Some(m)) = (next, self.doc.model.clone()) {
            if self.busy.is_none() {
                let all = self.doc.edits.iter().chain(more).cloned().collect();
                self.regrow("Copying", m, all, None, |app, r| {
                    if app.grown(r).is_some() {
                        app.redo_now();
                    }
                });
            }
            return;
        }
        self.redo_now();
    }

    fn redo_now(&mut self) {
        let mut redo = std::mem::take(&mut self.doc.redo);
        let Some((edits, batch)) = redo.pop() else {
            return;
        };
        self.status = format!("Did {} again.", change_text(&edits, &batch));
        self.doc.edits.extend(edits);
        self.doc.batches.extend(batch);
        self.doc.selected.clear();
        self.doc.focus = None;
        self.edits_changed();
        self.doc.redo = redo;
    }

    /// What Undo would take back.
    fn last_change(&self) -> Option<String> {
        let end = self.doc.edits.len();
        let batch = self.doc.batches.last().filter(|b| b.0 + b.1 == end);
        let last = self.doc.edits.last()?;
        Some(change_text(std::slice::from_ref(last), &batch.cloned()))
    }

    fn apply_attr(&mut self, clear: bool) {
        let Some(m) = self.doc.model.clone() else {
            return;
        };
        let attr = self.edit_attr.clone();
        let targets: Vec<u32> = self
            .edit_targets()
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
        self.doc.edits.push(Edit::SetAttr {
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
        let Some(m) = self.doc.model.clone() else {
            return Ok(());
        };
        if let Some(v) = value {
            ifc_core::props::convert(&d.old, None, v)?;
        }
        let mut targets: Vec<u32> = self
            .edit_targets()
            .iter()
            .map(|&i| m.products[i as usize].rec)
            .collect();
        targets.sort_unstable();
        if targets.is_empty() {
            return Err("No element is selected.".into());
        }
        let n = targets.len();
        self.doc
            .edits
            .push(Edit::set_prop(&m, targets, &d.pset, &d.name, value));
        self.status = format!(
            "Set {} on {} element(s). Nothing is written until you save.",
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
                    let n = self.edit_count();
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
        let Some(m) = self.doc.model.clone() else {
            return Err("No model is open.".into());
        };
        let (pset, name) = (d.pset.trim(), d.name.trim());
        if pset.is_empty() || name.is_empty() {
            return Err("Fill in the property set and the name.".into());
        }
        let prop = ifc_core::NewProp::parse(&d.kind, &d.text)?;
        let mut targets: Vec<u32> = self
            .edit_targets()
            .iter()
            .map(|&i| m.products[i as usize].rec)
            .collect();
        targets.sort_unstable();
        if targets.is_empty() {
            return Err("No element is selected.".into());
        }
        let n = targets.len();
        self.doc
            .edits
            .push(Edit::add_prop(targets, pset, name, prop));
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
        let now = (self.edit_count(), self.doc.focus);
        if let (Some(m), true) = (&self.doc.model, d.fits != Some(now)) {
            let recs: Vec<u32> = self
                .edit_targets()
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
        let shown = self.doc.focus_psets.iter().flat_map(|(_, s)| s.iter());
        let model = self.doc.find_names.iter().flatten();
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
                let n = now.0;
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
        let has_model = self.doc.model.is_some();
        let idle = self.busy.is_none();
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(idle, egui::Button::new("Open…"))
                .on_hover_text("Open an IFC file (Ctrl+O)")
                .clicked()
            {
                self.pick_and_open();
            }
            let any = idle && !self.recent.is_empty();
            ui.add_enabled_ui(any, |ui| {
                ui.menu_button("Recent", |ui| self.recent_menu(ui));
            });
            if ui
                .add_enabled(has_model && idle, egui::Button::new("Add file…"))
                .on_hover_text(
                    "Show another IFC file or a point cloud (LAS, LAZ, E57, PLY, XYZ, PTS) \
                     together with this one",
                )
                .clicked()
            {
                self.want_open = true;
                self.adding = true;
            }
            let mut text = egui::RichText::new("Save as…");
            if self.doc.unsaved() {
                text = text.strong();
            }
            if ui
                .add_enabled(has_model && idle, egui::Button::new(text))
                .on_hover_text(
                    "Save your changes to a new file; the original stays as it is (Ctrl+S)",
                )
                .clicked()
            {
                self.want_save = true;
            }
            ui.separator();
            let last = self.last_change();
            let hint = last.map_or(String::new(), |t| format!("Undo {t} (Ctrl+Z)"));
            if ui
                .add_enabled(!self.doc.edits.is_empty(), egui::Button::new("Undo"))
                .on_hover_text(hint)
                .clicked()
            {
                self.undo();
            }
            let last = self.doc.redo.last().map(|(e, b)| change_text(e, b));
            let hint = last.map_or(String::new(), |t| format!("Do {t} again (Ctrl+Y)"));
            if ui
                .add_enabled(!self.doc.redo.is_empty(), egui::Button::new("Redo"))
                .on_hover_text(hint)
                .clicked()
            {
                self.redo();
            }
            ui.separator();
            ui.add_enabled_ui(has_model, |ui| {
                ui.menu_button("Select", |ui| self.select_menu(ui));
                self.excel_menu(ui);
                self.tools_menu(ui);
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Help").clicked() {
                    self.help = !self.help;
                }
            });
        });
    }

    fn select_menu(&mut self, ui: &mut egui::Ui) {
        ui.set_min_width(230.0);
        let any = !self.doc.selected.is_empty();
        let all = format!("All that is shown ({})", fmt_n(self.doc.filtered.len()));
        if ui
            .add(egui::Button::new(all).shortcut_text("Ctrl+A"))
            .clicked()
        {
            self.select_all();
        }
        if ui
            .add_enabled(any, egui::Button::new("The others instead"))
            .on_hover_text("All shown elements that are not selected now")
            .clicked()
        {
            let old = std::mem::take(&mut self.doc.selected);
            let others = self.doc.filtered.iter().filter(|p| !old.contains(p));
            self.doc.selected = others.copied().collect();
            self.doc.focus = self.doc.selected.iter().min().copied();
        }
        if ui
            .add_enabled(
                !self.doc.edits.is_empty(),
                egui::Button::new("What I changed"),
            )
            .on_hover_text("Elements with a changed attribute or property")
            .clicked()
        {
            self.quick_find("Changed", Op::Exists, "", FindAction::Select);
        }
        if let Some(v) = self.viewer.as_mut() {
            let b = egui::Button::new("With a box in 3D").shortcut_text("B");
            if ui.add(b.selected(v.box_mode)).clicked() {
                v.box_mode = !v.box_mode;
            }
        }
        let b = egui::Button::new("By conditions…").shortcut_text("Ctrl+Shift+F");
        if ui.add(b).clicked() {
            self.find_open = true;
        }
        ui.separator();
        let b = egui::Button::new("Nothing").shortcut_text("Esc");
        if ui.add_enabled(any, b).clicked() {
            self.act(Act::Clear);
        }
    }

    fn excel_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("Excel", |ui| {
            let idle = self.busy.is_none();
            ui.add_enabled_ui(idle, |ui| {
                if explore::big_item(
                    ui,
                    "Export the table…",
                    "Save what the table shows as .xlsx or .csv",
                ) {
                    self.layout.want_export = true;
                }
                if explore::big_item(
                    ui,
                    "Import changes…",
                    "Take over names, tags and properties that you changed in an exported table",
                ) {
                    self.layout.want_import = true;
                }
            });
            if explore::big_item(
                ui,
                "Choose columns and totals…",
                "Lengths, weights, any property; grouped with sums",
            ) {
                self.layout.open = true;
                self.show_table = true;
            }
        });
    }

    fn pick_and_open(&mut self) {
        self.want_open = true;
        self.adding = false;
    }

    fn open_dialog(&mut self, frame: &eframe::Frame) {
        let mut dialog = rfd::FileDialog::new().set_parent(frame);
        if self.adding {
            let mut all = vec!["ifc"];
            all.extend(ifc_core::cloud::ENDINGS);
            dialog = dialog
                .add_filter("IFC models and point clouds", &all)
                .add_filter("Point clouds", ifc_core::cloud::ENDINGS);
        }
        let dialog = dialog.add_filter("IFC", &["ifc", "IFC"]);
        if self.adding {
            self.waiting.extend(dialog.pick_files().unwrap_or_default());
        } else if let Some(p) = dialog.pick_file() {
            self.replace_file(p);
        }
    }

    fn bottom_bar(&mut self, ui: &mut egui::Ui) {
        // Right side first, so a long status message is cut short instead of overlapping it.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if !self.doc.edits.is_empty() {
                let removed = match &self.doc.plan {
                    Some((g, p)) if *g == self.doc.generation => {
                        let n = fmt_n(p.deleted_count());
                        format!("{n} records will be removed from the file")
                    }
                    _ => "Working out what to remove…".into(),
                };
                let n = fmt_n(self.doc.changes());
                if self.doc.unsaved() {
                    let text = format!("{n} change(s) not saved");
                    ui.label(egui::RichText::new(text).strong())
                        .on_hover_text(removed);
                } else {
                    ui.weak(format!("{n} change(s), saved"));
                }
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

    /// The open files, shown together in the 3D view.
    fn file_list(&mut self, ui: &mut egui::Ui) {
        ui.heading("Files");
        let mut files: Vec<(u64, String, usize)> = std::iter::once(&self.doc)
            .chain(&self.others)
            .map(|d| (d.key, d.name(), if d.unsaved() { d.changes() } else { 0 }))
            .collect();
        files.sort_by_key(|f| f.0);
        let (mut activate, mut close) = (None, None);
        for (key, name, edits) in files {
            ui.horizontal(|ui| {
                if let Some(v) = self.viewer.as_mut() {
                    let mut on = v.layer(key).is_none_or(|l| l.visible);
                    if ui
                        .checkbox(&mut on, "")
                        .on_hover_text("Show in 3D")
                        .changed()
                    {
                        v.show_layer(key, on);
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("x").on_hover_text("Close").clicked() {
                        close = Some((key, edits > 0));
                    }
                    if ui
                        .small_button("Position…")
                        .on_hover_text("Move and turn this file")
                        .clicked()
                    {
                        self.position_of = Some(key);
                    }
                    let text = if edits > 0 {
                        format!("{name} •")
                    } else {
                        name.clone()
                    };
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let label = egui::Button::selectable(key == self.doc.key, text);
                        if ui
                            .add(label.truncate())
                            .on_hover_text(format!("{name}\nClick to edit this file"))
                            .clicked()
                        {
                            activate = Some(key);
                        }
                    });
                });
            });
        }
        if ui
            .add_enabled(
                self.busy.is_none(),
                egui::Button::new("Merge into one file…"),
            )
            .on_hover_text("Save the open files as one IFC, each where it is placed")
            .clicked()
        {
            self.merging = Some(Merging {
                without: HashSet::new(),
                join: true,
                save: false,
            });
        }
        if let Some(key) = activate {
            self.activate(key);
        }
        match close {
            // Changes would be lost: ask.
            Some((key, true)) => self.closing = Some(key),
            Some((key, false)) => self.close_file(key),
            None => {}
        }
    }

    /// Where a file is, and the question before closing one with changes.
    fn file_windows(&mut self, ctx: &egui::Context) {
        if let Some(key) = self.closing {
            let name = self.doc_mut(key).map(|d| d.name()).unwrap_or_default();
            let mut close = None;
            egui::Window::new("Close file")
                .collapsible(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(format!("{name} has changes that are not saved."));
                    ui.horizontal(|ui| {
                        if ui.button("Close without saving").clicked() {
                            close = Some(true);
                        }
                        if ui.button("Keep it open").clicked() {
                            close = Some(false);
                        }
                    });
                });
            if let Some(yes) = close {
                self.closing = None;
                if yes {
                    self.close_file(key);
                }
            }
        }
        let Some(key) = self.position_of else { return };
        let Some((name, mut p)) = self.doc_mut(key).map(|d| (d.name(), d.position)) else {
            self.position_of = None;
            return;
        };
        let old = p;
        let mut open = true;
        egui::Window::new(format!("Position of {name}"))
            .id(egui::Id::unique("position"))
            .open(&mut open)
            .resizable(false)
            .show(ctx, |ui| {
                egui::Grid::new("position grid")
                    .num_columns(4)
                    .show(ui, |ui| {
                        ui.label("");
                        for x in ["X", "Y", "Z"] {
                            ui.strong(x);
                        }
                        ui.end_row();
                        ui.label("Origin (m)");
                        for x in &mut p.at {
                            ui.add(egui::DragValue::new(x).speed(0.05).max_decimals(4));
                        }
                        ui.end_row();
                        ui.label("Rotation (°)");
                        for x in &mut p.turn {
                            ui.add(egui::DragValue::new(x).speed(0.5).max_decimals(4));
                        }
                        ui.end_row();
                    });
                ui.weak(
                    "Drag, or click and type. The file turns about its own zero point: first \
                     about X, then Y, then Z.",
                );
                ui.horizontal(|ui| {
                    if ui
                        .button("Bring to the others")
                        .on_hover_text("Put the middle of its base on that of the other files")
                        .clicked()
                    {
                        if let Some(d) = self.viewer.as_ref().and_then(|v| v.way_to_others(key)) {
                            for (x, d) in p.at.iter_mut().zip(d) {
                                *x = ((*x + d) * 1e4).round() / 1e4;
                            }
                        }
                    }
                    if ui.button("Reset").clicked() {
                        p = Default::default();
                    }
                });
                ui.weak("Save as… does not move the file. Merge into one file… does.");
            });
        if p != old {
            if let Some(d) = self.doc_mut(key) {
                d.position = p;
            }
            if let Some(v) = self.viewer.as_mut() {
                v.set_position(key, p);
                self.sections.extend(v.bounds());
            }
        }
        if !open {
            self.position_of = None;
        }
    }

    fn open_picture(&mut self) {
        let Some(v) = &self.viewer else { return };
        if !v.layers.is_empty() && self.show_3d {
            self.picture = Some(PictureDialog {
                width: Some(3840),
                white: v.light_background(),
                measures: v.measuring,
                labels: self.labels.on,
            });
        }
    }

    /// The open files in the order they were opened.
    fn docs(&self) -> Vec<&Doc> {
        let mut docs: Vec<&Doc> = std::iter::once(&self.doc).chain(&self.others).collect();
        docs.retain(|d| d.model.is_some());
        docs.sort_by_key(|d| d.key);
        docs
    }

    fn merge_window(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.merging.take() else {
            return;
        };
        let mut open = true;
        egui::Window::new("Merge into one file")
            .open(&mut open)
            .resizable(false)
            .collapsible(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                let mut chosen = Vec::new();
                for doc in self.docs() {
                    let Some(m) = &doc.model else { continue };
                    let mut on = !d.without.contains(&doc.key);
                    let text = format!("{}  ({})", doc.name(), m.schema_id);
                    if ui.checkbox(&mut on, text).changed() {
                        if on {
                            d.without.remove(&doc.key);
                        } else {
                            d.without.insert(doc.key);
                        }
                    }
                    if on {
                        chosen.push((doc.name(), m.schema.name));
                    }
                }
                ui.separator();
                ui.checkbox(&mut d.join, "Join the same sites, buildings and storeys")
                    .on_hover_text(
                        "Those with the same GlobalId, or the same name and height, become one. \
                         They keep the properties of the first file.",
                    );
                if let Some((name, _)) = chosen.first() {
                    ui.weak(format!(
                        "The project and units of {name} are used. Changes that are not saved \
                         yet, positions and rotations are included. The open files stay as they \
                         are.",
                    ));
                }
                let same = chosen.iter().all(|c| c.1 == chosen[0].1);
                if !same {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        "Only files of the same IFC version can be merged.",
                    );
                }
                ui.add_space(4.0);
                let ready = same && chosen.len() > 1 && self.busy.is_none();
                if ui
                    .add_enabled(ready, egui::Button::new("Merge and save as…"))
                    .clicked()
                {
                    d.save = true;
                }
            });
        if open {
            self.merging = Some(d);
        }
    }

    fn merge(&mut self, frame: &eframe::Frame) {
        let Some(d) = self.merging.take() else { return };
        let mut parts = Vec::new();
        for doc in self.docs() {
            let Some(m) = doc.model.clone().filter(|_| !d.without.contains(&doc.key)) else {
                continue;
            };
            let plan = doc.plan.as_ref().filter(|(g, _)| *g == doc.generation);
            let plan = plan.map(|(_, p)| p.clone());
            parts.push((m, doc.edits.clone(), plan, doc.position));
        }
        let Some((first, ..)) = parts.first() else {
            return;
        };
        let mut dialog = rfd::FileDialog::new()
            .set_parent(frame)
            .set_title("Save merged IFC as")
            .add_filter("IFC", &["ifc"])
            .set_file_name("merged.ifc");
        if let Some(dir) = first.path.parent() {
            dialog = dialog.set_directory(dir);
        }
        let Some(mut path) = dialog.save_file() else {
            self.status = "Merging cancelled.".into();
            return;
        };
        if path.extension().is_none() {
            path.set_extension("ifc");
        }
        self.busy = Some(("Merging".into(), 0.0));
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let run = || merge_files(&parts, d.join, &path, &tx, &ctx);
            let res = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
                Ok(r) => r,
                Err(e) => Err(format!("internal error: {}", panic_text(&e))),
            };
            match &res {
                Ok((_, _, notes)) => log(&format!("merge: ok. {}", notes.join(" "))),
                Err(e) => log(&format!("merge: FAILED: {e}")),
            }
            tx.send(Msg::Merged(res)).ok();
            ctx.request_repaint();
        });
    }

    fn picture_window(&mut self, ctx: &egui::Context) {
        let measured = self.viewer.as_ref().is_some_and(|v| !v.measures.is_empty());
        let Some(d) = &mut self.picture else { return };
        let mut open = true;
        egui::Window::new("Save picture")
            .open(&mut open)
            .resizable(false)
            .collapsible(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label("Size");
                for (text, w) in [
                    ("As on the screen", None),
                    ("Full HD (1920 wide)", Some(1920)),
                    ("4K (3840 wide)", Some(3840)),
                    ("8K (7680 wide)", Some(7680)),
                    ("Poster (12000 wide)", Some(12000)),
                ] {
                    ui.radio_value(&mut d.width, w, text);
                }
                ui.checkbox(&mut d.white, "White background");
                if measured {
                    ui.checkbox(&mut d.measures, "With the measurements");
                }
                ui.add_space(4.0);
                if self.labels.on {
                    ui.checkbox(&mut d.labels, "With the labels");
                }
                if ui.button("Save picture…").clicked() {
                    self.want_picture = true;
                }
            });
        if !open {
            self.picture = None;
        }
    }

    fn save_picture(&mut self, frame: &eframe::Frame) {
        let (Some(d), Some(v), Some(m)) = (self.picture, &self.viewer, &self.doc.model) else {
            return;
        };
        let stem = m.path.file_stem().unwrap_or_default().to_string_lossy();
        let mut dialog = rfd::FileDialog::new()
            .set_parent(frame)
            .set_title("Save picture as")
            .add_filter("PNG picture", &["png"])
            .set_file_name(format!("{stem}.png"));
        if let Some(dir) = m.path.parent() {
            dialog = dialog.set_directory(dir);
        }
        let Some(mut path) = dialog.save_file() else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension("png");
        }
        self.picture = None;
        let size = v.picture_size(d.width);
        let with = viewer::With {
            measures: d.measures && !v.measures.is_empty(),
            labels: d.labels && !v.labels.is_empty(),
            ink: false,
        };
        let pixels = match v.picture(size, d.white, with) {
            Ok(p) => p,
            Err(e) => {
                self.status = format!("The picture could not be made: {e}");
                return;
            }
        };
        self.status = "Writing the picture…".into();
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let res = write_png(&path, size, &pixels).map(|_| path);
            tx.send(Msg::Picture(res)).ok();
            ctx.request_repaint();
        });
    }

    fn properties(&mut self, ui: &mut egui::Ui) {
        let Some(m) = self.doc.model.clone() else {
            return;
        };
        let Some(pi) = self.doc.focus else {
            self.nothing_selected(ui);
            return;
        };
        let p = m.products[pi as usize].clone();
        let rec = p.rec;
        let edits = self.doc.edits.len();
        let class = m.class_name(p.class);
        let n = self.doc.selected.len();
        if self.is_one_assembly() {
            ui.heading("Whole assembly");
        } else if n > 1 {
            ui.heading(format!("{} elements selected", fmt_n(n)));
        } else {
            ui.heading(explore::plain_class(class));
        }
        self.act_buttons(ui);
        if self.doc.focus != Some(pi) || self.doc.edits.len() != edits {
            return;
        }
        ui.separator();
        if n > 1 && !self.is_one_assembly() {
            ui.weak("Data of one of them:");
        }
        ui.strong(self.display_attr(&m, pi, "Name"));
        ui.weak(format!("{class}  ·  #{}  ·  {}", m.id(rec), p.guid));
        self.standing(ui, &m, pi);
        self.parts_list(ui, &m, pi);
        if self.doc.focus != Some(pi) {
            return;
        }
        ui.separator();

        // Edit box for text attributes.
        let mut add = false;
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
            if self.doc.edit_for.as_ref() != Some(&key) {
                self.edit_value = self
                    .doc
                    .overrides
                    .get(&(rec, self.edit_attr.to_ascii_lowercase()))
                    .cloned()
                    .unwrap_or_else(|| {
                        m.attr(rec, &self.edit_attr)
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                    });
                self.doc.edit_for = Some(key);
            }
            let k = self.edit_count();
            ui.horizontal(|ui| {
                ui.strong(match k {
                    0 | 1 => "Change".to_string(),
                    k if k < n => format!("Change {}", fmt_n(k)),
                    k => format!("Change all {}", fmt_n(k)),
                });
                if self.has_whole_and_parts() {
                    ui.checkbox(&mut self.with_parts, "Also the parts")
                        .on_hover_text("Off: only the assembly itself gets the new value");
                }
            });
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
                if ui.button("Apply").clicked() {
                    self.apply_attr(false);
                }
                if ui
                    .button("Make empty")
                    .on_hover_text("Take the value away")
                    .clicked()
                {
                    self.apply_attr(true);
                }
                add = ui
                    .button("Add property…")
                    .on_hover_text("A property of your own, or a standard IFC one")
                    .clicked();
            });
            ui.separator();
        }
        if add {
            self.act(Act::AddProperty);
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
                                    let text = match self
                                        .doc
                                        .overrides
                                        .get(&(rec, name.to_ascii_lowercase()))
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
                                    if r2.double_clicked() && text_attrs.contains(&name) {
                                        self.edit_attr = name.clone();
                                    }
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
                if self.doc.focus_psets.as_ref().map(|(r, _)| *r) != Some(rec) {
                    self.doc.focus_psets = Some((
                        rec,
                        ifc_core::pending_property_sets(&m, rec, &self.doc.edits),
                    ));
                }
                if let Some((_, psets)) = &self.doc.focus_psets {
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
        ui.weak("Double-click a value to change it; right-click to find or show the same.");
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
        self.name_window(ctx);
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        // Dropped files come next to the open ones, if there are any.
        ctx.input(|i| {
            let files = i.raw.dropped_files.iter();
            self.waiting.extend(files.map(|f| f.path().to_path_buf()));
        });
        // One after the other: the first one decides the coordinates of the view.
        if self.busy.is_none() && self.doc.geom_progress.is_none() {
            // (Scans last: they are placed by the model.)
            let model = self.waiting.iter().position(|p| !scans::is_cloud(p));
            if let Some(p) = self.waiting.remove(model.unwrap_or(0)) {
                self.add_file(p);
            }
        }
        // (The question about unsaved changes comes first.)
        let asking = self.leaving.is_some() || self.name_dialog.is_some() || self.rescuing();
        if ctx.egui_wants_keyboard_input() || asking {
            return;
        }
        use egui::{Key, Modifiers};
        // Esc closes an open menu, and nothing else then.
        if egui::Popup::is_any_open(ctx) && ctx.input(|i| i.key_pressed(Key::Escape)) {
            return;
        }
        // With Shift first: a key without it takes both.
        let (show_all, fit, hide, iso) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::SHIFT, Key::H),
                i.consume_key(Modifiers::NONE, Key::F),
                i.consume_key(Modifiers::NONE, Key::H),
                i.consume_key(Modifiers::NONE, Key::I),
            )
        });
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::X)) {
            self.sections.on = !self.sections.on && !self.sections.planes.is_empty();
            self.sections.pick_face = false;
            self.section_start();
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::C))
            && !self.doc.selected.is_empty()
        {
            self.color_dialog = Some(self.last_color);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::G))
            && !self.doc.selected.is_empty()
            && self.place_dialog.is_none()
        {
            self.place_dialog = Some(Default::default());
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::T)) {
            self.fade_others = !self.fade_others;
            self.touch_3d();
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::V)) {
            self.views.open = !self.views.open && self.doc.model.is_some();
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::W)) {
            if let Some(v) = &mut self.viewer {
                v.set_walking(!v.walk.on);
            }
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::N)) {
            self.notes.open = !self.notes.open && self.doc.model.is_some();
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::P)) {
            self.open_picture();
        }
        let (quality, parallel) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::Q),
                i.consume_key(Modifiers::NONE, Key::P),
            )
        });
        if let Some(v) = self.viewer.as_mut() {
            if quality {
                v.set_quality(!v.quality());
                save_setting(SIMPLE_SHADING, !v.quality());
            }
            if parallel {
                v.set_parallel(!v.parallel());
            }
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::L)) && self.doc.model.is_some() {
            self.labels.on = !self.labels.on;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::M)) {
            if let Some(v) = self.viewer.as_mut() {
                v.measuring = !v.measuring;
                v.cancel_measure();
            }
        }
        // (With Shift first: the other one takes both.)
        let more = Modifiers::COMMAND | Modifiers::SHIFT;
        if ctx.input_mut(|i| i.consume_key(more, Key::F)) && self.doc.model.is_some() {
            self.find_open = true;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::A)) && self.doc.model.is_some() {
            self.set_whole(!self.whole);
        }
        let (find, boxm, again, help) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::COMMAND, Key::F),
                i.consume_key(Modifiers::NONE, Key::B),
                i.consume_key(Modifiers::COMMAND, Key::Y) || i.consume_key(more, Key::Z),
                i.consume_key(Modifiers::NONE, Key::F1),
            )
        });
        self.focus_search |= find;
        self.help |= help;
        if again {
            self.redo();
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
            self.show_everything();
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
        if save && self.doc.model.is_some() {
            self.want_save = true;
        }
        if open && self.busy.is_none() {
            self.pick_and_open();
        }
        if !esc {
            return;
        }
        // Esc first closes a property window, or cancels a started measurement or face choice.
        let window = self.prop_dialog.take().is_some()
            | self.add_dialog.take().is_some()
            | std::mem::take(&mut self.help)
            | std::mem::take(&mut self.find_open)
            | self.position_of.take().is_some()
            | self.merging.take().is_some()
            | self.color_dialog.take().is_some()
            | self.place_dialog.take().is_some()
            | self.similar_dialog.take().is_some()
            | self.picture.take().is_some()
            | self.drawing.take().is_some();
        let mut measure = || self.viewer.as_mut().is_some_and(|v| v.cancel_measure());
        if !window
            && !self.notes.stop_tool()
            && !measure()
            && !std::mem::take(&mut self.sections.pick_face)
        {
            self.doc.selected.clear();
            self.doc.focus = None;
        }
    }
}

impl App {
    /// The left and right panel, the 3D view and the table.
    fn panels(&mut self, ui: &mut egui::Ui) {
        egui::Panel::left("left")
            .resizable(true)
            .default_size(290.0)
            .min_size(230.0)
            .show(ui, |ui| self.left_panel(ui));
        egui::Panel::right("right")
            .resizable(true)
            .default_size(360.0)
            .min_size(280.0)
            .show(ui, |ui| self.properties(ui));
        egui::CentralPanel::default().show(ui, |ui| {
            if self.viewer.is_some() && self.doc.model.is_some() && self.show_3d {
                if self.show_table {
                    let h = ui.available_height();
                    egui::Panel::bottom("table_panel")
                        .resizable(true)
                        .default_size(h * 0.34)
                        .min_size(120.0)
                        .show(ui, |ui| self.table(ui));
                }
                self.view_3d(ui);
            } else {
                self.table(ui);
            }
        });
    }
}

impl eframe::App for App {
    fn on_exit(&mut self) {
        self.end_rescue();
        self.store_session();
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll();
        self.shortcuts(&ctx);
        self.watch_close(&ctx);
        self.watch_session();
        self.watch_rescue();
        if self.doc.filter_dirty {
            self.refilter();
        }
        let title = match &self.doc.model {
            Some(m) => format!(
                "IFC-Rustify — {}{}",
                m.path.file_name().unwrap_or_default().to_string_lossy(),
                if self.doc.unsaved() { " •" } else { "" }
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
        if self.doc.model.is_none() {
            egui::CentralPanel::default().show(ui, |ui| self.start_page(ui));
        } else {
            self.panels(ui);
        }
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
        if let Some((path, size, notes, title)) = self.saved.clone() {
            let mut open = true;
            let mut close = false;
            egui::Window::new("Saved")
                .collapsible(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .open(&mut open)
                .show(&ctx, |ui| {
                    ui.label(title);
                    ui.monospace(path.display().to_string());
                    ui.label(format!("Size: {:.1} MB", size as f64 / 1e6));
                    for n in &notes {
                        ui.label(n);
                    }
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
        if let Some((stage, f)) = self
            .busy
            .clone()
            .filter(|(s, _)| s == "Saving" || s == "Merging")
        {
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
        if std::mem::take(&mut self.want_picture) {
            self.save_picture(frame);
        }
        if std::mem::take(&mut self.layout.want_export) && self.busy.is_none() {
            self.export(frame);
        }
        if std::mem::take(&mut self.layout.want_import) && self.busy.is_none() {
            self.pick_import(frame);
        }
        self.tools_dialogs(frame);
        self.tools_windows(&ctx);
        self.sequence_window(&ctx);
        self.views_window(&ctx);
        self.notes_window(&ctx);
        self.notes_dialogs(frame);
        self.checks_window(&ctx);
        self.checks_dialogs(frame);
        self.papers_dialogs(&ctx, frame);
        self.gltf_dialog(&ctx, frame);
        self.dialogs(&ctx);
        self.layout_window(&ctx);
        self.import_window(&ctx);
        self.file_windows(&ctx);
        self.merge_window(&ctx);
        if self.merging.as_ref().is_some_and(|m| m.save) {
            self.merge(frame);
        }
        self.picture_window(&ctx);
        self.drawing_window(&ctx);
        self.color_window(&ctx);
        self.place_window(&ctx);
        self.similar_window(&ctx);
        self.find_window(&ctx);
        self.help_window(&ctx);
        self.leave_window(&ctx);
        self.rescue_window(&ctx);
    }
}

fn write_png(path: &std::path::Path, size: [u32; 2], rgb: &[u8]) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut e = png::Encoder::new(std::io::BufWriter::new(file), size[0], size[1]);
    e.set_color(png::ColorType::Rgb);
    e.set_depth(png::BitDepth::Eight);
    e.set_compression(png::Compression::Fast);
    let mut w = e.write_header().map_err(|e| e.to_string())?;
    w.write_image_data(rgb).map_err(|e| e.to_string())?;
    w.finish().map_err(|e| e.to_string())
}

/// Names of properties: those of the focused element first.
fn hidden(deleted: &HashSet<u32>, plan: Option<&SavePlan>, rec: u32) -> bool {
    // Once planned, the plan decides: it may keep some selected records (the project, and
    // storeys that still hold elements).
    match plan {
        Some(p) => p.deleted.get(rec as usize).copied().unwrap_or_default(),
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

/// What some edits did, as in "Undid …".
fn change_text(edits: &[Edit], batch: &Option<Batch>) -> String {
    if let Some(b) = batch {
        return b.2.clone();
    }
    let n = |t: &Vec<u32>| format!("{} element(s)", fmt_n(t.len()));
    match edits.first() {
        Some(Edit::Delete(t)) => format!("deleting {}", n(t)),
        Some(Edit::SetAttr { targets, attr, .. }) => format!("setting {attr} on {}", n(targets)),
        Some(Edit::SetProp { targets, name, .. }) => format!("setting {name} on {}", n(targets)),
        Some(Edit::AddProp { targets, name, .. }) => format!("adding {name} to {}", n(targets)),
        Some(Edit::SetColor { targets, .. }) => format!("colouring {}", n(targets)),
        Some(Edit::Move { targets, .. }) => format!("moving {}", n(targets)),
        Some(Edit::Turn { targets, .. }) => format!("turning {}", n(targets)),
        Some(Edit::Copy { targets, .. }) => format!("copying {}", n(targets)),
        Some(Edit::Quantities(l)) => {
            format!("adding the quantities of {} element(s)", fmt_n(l.len()))
        }
        Some(Edit::Schedules(_)) => "a change of the build sequence".into(),
        Some(Edit::Groups(_)) => "a change of the groups".into(),
        Some(Edit::Documents(_)) => "a change of the documents".into(),
        None => "nothing".into(),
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
    if ui.button("Organise the left panel by this").clicked() {
        out = Some((Op::Exists, FindAction::List));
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
