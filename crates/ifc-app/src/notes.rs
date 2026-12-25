//! Notes about the model: a view with drawings on it, a text and comments. Kept as a BCF file
//! next to the model, so other software can read them too.

use super::*;
use glam::{DVec3, Vec3};
use ifc_core::bcf::{self, Camera as BcfCamera, Comment, Lens, ModelFile, Topic, Viewpoint};
use viewer::Ink;

const KINDS: [&str; 5] = ["Issue", "Request", "Remark", "Clash", "Error"];
const STATES: [&str; 4] = ["Open", "In Progress", "Resolved", "Closed"];
const AUTHOR: &str = "author";

#[derive(Clone, Copy, PartialEq, Debug)]
enum Tool {
    Pen,
    Line,
    Arrow,
    Box,
    Circle,
    Text,
}

const TOOLS: [(Tool, &str); 6] = [
    (Tool::Arrow, "Arrow"),
    (Tool::Circle, "Circle"),
    (Tool::Box, "Box"),
    (Tool::Line, "Line"),
    (Tool::Pen, "Pen"),
    (Tool::Text, "Text"),
];

/// A note that is being made.
struct Draft {
    /// The note that gets another view; None: a new one.
    of: Option<String>,
    tool: Option<Tool>,
    /// Each one can be more than one line.
    shapes: Vec<Vec<Ink>>,
    /// Where the mouse went since the button is down.
    path: Vec<[f32; 2]>,
    /// A text that is being typed, and where.
    typing: Option<([f32; 2], String)>,
    topic: Topic,
    /// Not shown yet.
    fresh: bool,
}

#[derive(Default)]
pub struct Notes {
    pub open: bool,
    topics: Vec<Topic>,
    /// Where they are kept. None: there is a file that cannot be read.
    path: Option<PathBuf>,
    /// The note that is shown, by its identifier, and which of its views.
    current: Option<(String, usize)>,
    draft: Option<Draft>,
    comment: String,
    /// The picture on the screen, and what it is of.
    texture: Option<(String, Option<egui::TextureHandle>)>,
    /// Asks before it is gone.
    deleting: Option<String>,
    /// Open a file, or save one.
    want: Option<bool>,
    author: Option<String>,
}

/// Lines of a shape between two places. `wide`: width of the view by its height.
fn shape(tool: Tool, a: [f32; 2], b: [f32; 2], wide: f32) -> Vec<Ink> {
    // As high as wide.
    let (pa, pb) = (egui::vec2(a[0] * wide, a[1]), egui::vec2(b[0] * wide, b[1]));
    let back = |p: egui::Vec2| [p.x / wide, p.y];
    match tool {
        Tool::Line => vec![Ink::Line(vec![a, b])],
        Tool::Arrow => {
            let d = pb - pa;
            let head = d.normalized() * (d.length() * 0.35).min(0.09);
            let side = |angle: f32| back(pb - egui::emath::Rot2::from_angle(angle) * head);
            vec![
                Ink::Line(vec![a, b]),
                Ink::Line(vec![side(0.45), b, side(-0.45)]),
            ]
        }
        Tool::Box => vec![Ink::Line(vec![a, [b[0], a[1]], b, [a[0], b[1]], a])],
        Tool::Circle => {
            let (mid, r) = ((pa + pb) * 0.5, (pb - pa) * 0.5);
            let at = |k: usize| {
                let t = k as f32 / 40.0 * std::f32::consts::TAU;
                back(mid + egui::vec2(r.x * t.cos(), r.y * t.sin()))
            };
            vec![Ink::Line((0..=40).map(at).collect())]
        }
        Tool::Pen | Tool::Text => Vec::new(),
    }
}

/// Leaves out points that hardly change a line drawn by hand.
fn simplify(path: &[[f32; 2]]) -> Vec<[f32; 2]> {
    let mut out: Vec<[f32; 2]> = Vec::new();
    for p in path {
        let far = |q: &[f32; 2]| (p[0] - q[0]).hypot(p[1] - q[1]) > 0.006;
        if out.last().is_none_or(far) {
            out.push(*p);
        }
    }
    if let (Some(a), Some(b)) = (out.last().copied(), path.last()) {
        if a != *b {
            out.push(*b);
        }
    }
    out
}

fn png_bytes(size: [u32; 2], rgb: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, size[0], size[1]);
    e.set_color(png::ColorType::Rgb);
    e.set_depth(png::BitDepth::Eight);
    let mut w = e.write_header().map_err(|e| e.to_string())?;
    w.write_image_data(rgb).map_err(|e| e.to_string())?;
    w.finish().map_err(|e| e.to_string())?;
    Ok(out)
}

/// A PNG as an image for the screen.
fn decode(data: &[u8]) -> Option<egui::ColorImage> {
    let mut d = png::Decoder::new(std::io::Cursor::new(data));
    d.set_transformations(png::Transformations::normalize_to_color8());
    let mut r = d.read_info().ok()?;
    let mut buf = vec![0; r.output_buffer_size().filter(|n| *n < 400 << 20)?];
    let info = r.next_frame(&mut buf).ok()?;
    let size = [info.width as usize, info.height as usize];
    let data = &buf[..info.buffer_size()];
    let gray: Vec<u8>;
    Some(match info.color_type {
        png::ColorType::Rgb => egui::ColorImage::from_rgb(size, data),
        png::ColorType::Rgba => egui::ColorImage::from_rgba_unmultiplied(size, data),
        png::ColorType::GrayscaleAlpha => {
            gray = data.chunks_exact(2).map(|c| c[0]).collect();
            egui::ColorImage::from_gray(size, &gray)
        }
        _ => egui::ColorImage::from_gray(size, data),
    })
}

fn day(date: &str) -> &str {
    date.get(..10).unwrap_or(date)
}

fn state_color(status: &str) -> egui::Color32 {
    match status.to_ascii_lowercase().as_str() {
        "open" | "active" | "reopened" | "new" => egui::Color32::from_rgb(235, 80, 70),
        "in progress" | "inprogress" | "assigned" => egui::Color32::from_rgb(240, 190, 60),
        "resolved" | "done" => egui::Color32::from_rgb(80, 150, 240),
        "closed" => egui::Color32::from_rgb(90, 190, 110),
        _ => egui::Color32::GRAY,
    }
}

fn choose(ui: &mut egui::Ui, id: &str, all: &[&str], now: &mut String) -> bool {
    let before = now.clone();
    egui::ComboBox::from_id_salt(id)
        .selected_text(if now.is_empty() { "-" } else { now.as_str() })
        .show_ui(ui, |ui| {
            // One from other software stays possible.
            if !before.is_empty() && !all.contains(&before.as_str()) {
                ui.selectable_value(now, before.clone(), &before);
            }
            for t in all {
                ui.selectable_value(now, t.to_string(), *t);
            }
        });
    *now != before
}

impl Notes {
    fn author(&mut self) -> &mut String {
        self.author.get_or_insert_with(|| {
            let path = setting_path(AUTHOR);
            let text = path.and_then(|p| std::fs::read_to_string(p).ok());
            text.unwrap_or_default().trim().to_string()
        })
    }

    fn store_author(&mut self) {
        let name = self.author().clone();
        let Some(path) = setting_path(AUTHOR) else {
            return;
        };
        let dir = path.parent().unwrap_or(&path);
        std::fs::create_dir_all(dir)
            .and_then(|_| std::fs::write(&path, name))
            .ok();
    }

    /// Stops drawing. False if nobody was drawing.
    pub fn stop_tool(&mut self) -> bool {
        let Some(d) = &mut self.draft else {
            return false;
        };
        d.path.clear();
        d.typing.take().is_some() | d.tool.take().is_some()
    }
}

fn path_for(model: &Path) -> PathBuf {
    model.with_extension("notes.bcf")
}

impl App {
    pub fn load_notes(&mut self, model: &Path) {
        let path = path_for(model);
        self.notes = Notes {
            open: self.notes.open,
            author: self.notes.author.take(),
            ..Default::default()
        };
        if path.exists() {
            match bcf::read(&path) {
                Ok(t) => self.notes.topics = t,
                Err(e) => {
                    self.error = Some(format!(
                        "The notes in {} cannot be read:\n{e}\n\nNew notes are not saved to that \
                         file until it is moved away or repaired.",
                        path.display()
                    ));
                    return;
                }
            }
        }
        self.notes.path = Some(path);
    }

    /// Gives a model that was saved under a new name the notes too.
    pub fn copy_notes(&mut self, model: &Path) {
        let path = path_for(model);
        if !self.notes.topics.is_empty() && !path.exists() {
            let file = self.notes_model();
            if let Err(e) = bcf::write(&path, &self.notes.topics, &file) {
                log(&format!("notes: cannot write {}: {e}", path.display()));
            }
        }
    }

    fn notes_model(&self) -> ModelFile {
        let docs = self.docs();
        let Some(d) = docs.first() else {
            return ModelFile::default();
        };
        let project = d.model.as_ref().and_then(|m| {
            let p = m
                .products
                .iter()
                .find(|p| m.type_name(p.rec) == "IFCPROJECT")?;
            Some(p.guid.to_string())
        });
        ModelFile {
            name: d.name(),
            project: project.unwrap_or_default(),
        }
    }

    fn store_notes(&mut self) {
        let Some(path) = self.notes.path.clone() else {
            self.status = "The notes are not saved: see the message when the file was opened. Use \
                           Save as BCF…."
                .into();
            return;
        };
        let res = if self.notes.topics.is_empty() {
            match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            }
        } else {
            bcf::write(&path, &self.notes.topics, &self.notes_model())
        };
        if let Err(e) = res {
            self.error = Some(format!(
                "The notes could not be saved to {}:\n{e}\n\nThey are kept until you close the \
                 file. Use Save as BCF… to save them elsewhere.",
                path.display()
            ));
        }
    }

    // ----- views -----------------------------------------------------------------------------

    /// What is shown now, with a picture.
    fn take_viewpoint(&self, ink: Vec<Ink>) -> Result<Viewpoint, String> {
        let v = self.viewer.as_ref().ok_or("there is no 3D view")?;
        let (c, space) = (v.camera(), v.space());
        let metres = |p: DVec3| ((p + DVec3::from(space.origin)) * space.unit).to_array();
        let back = DVec3::from(c.towards_eye());
        let eye = c.target.as_dvec3() + back * c.dist as f64;
        let mut hide = Vec::new();
        let mut show = Vec::new();
        for d in self.docs() {
            let Some(m) = &d.model else { continue };
            let off = v.layer(d.key).is_some_and(|l| !l.visible);
            for p in 0..m.products.len() as u32 {
                let space = m
                    .type_name(m.products[p as usize].rec)
                    .starts_with("IFCSPACE");
                if (space && !self.show_spaces) || v.bounds_of(d.key, p).is_none() {
                    continue;
                }
                let list = match off || d.kept_from_view(p, !self.fade_rest) {
                    true => &mut hide,
                    false => &mut show,
                };
                list.push((d.key, p));
            }
        }
        let guid = |(key, p): &(u64, u32)| {
            let docs = self.docs();
            let d = docs.iter().find(|d| d.key == *key)?;
            Some(d.model.as_ref()?.products[*p as usize].guid.to_string())
        };
        let visible = show.len() >= hide.len();
        let except = if visible { &hide } else { &show };
        let except = except.iter().filter_map(guid).collect();
        let mut selected: Vec<u32> = self.doc.selected.iter().copied().collect();
        selected.sort_unstable();
        let selected = selected.iter().map(|p| (self.doc.key, *p));
        let selected = selected.filter_map(|e| guid(&e)).collect();
        let mut planes = Vec::new();
        if self.sections.on {
            let on = self.sections.planes.iter().filter(|p| p.on);
            planes.extend(on.map(|p| p.plane()));
            if self.sections.clip.on {
                planes.extend(self.sections.clip.planes());
            }
        }
        let middle = |p: &viewer::Plane| {
            // The point of the plane next to the middle of the view.
            let n = DVec3::from(p.normal);
            let at = c.target.as_dvec3();
            [metres(at + n * (p.pos - n.dot(at))), p.normal]
        };
        let lines = ink.iter().flat_map(|i| match i {
            Ink::Line(l) => l.windows(2).map(|w| [w[0], w[1]]).collect(),
            Ink::Text(..) => Vec::new(),
        });
        let depth = v.drawing_depth();
        let on_screen = |p: [f32; 2]| v.at_depth(p, depth).map(metres);
        let lines = lines.filter_map(|[a, b]| Some([on_screen(a)?, on_screen(b)?]));
        let lines = lines.collect();
        let size = v.picture_size(Some(1600));
        let with = viewer::With {
            measures: v.measuring && !v.measures.is_empty(),
            labels: self.labels.on && !v.labels.is_empty(),
            ink: !ink.is_empty(),
        };
        let rgb = v.picture(size, v.light_background(), with)?;
        Ok(Viewpoint {
            guid: bcf::new_guid(),
            camera: Some(BcfCamera {
                eye: metres(eye),
                direction: (-back).to_array(),
                up: c.up(),
                lens: match c.parallel {
                    true => Lens::Parallel(
                        2.0 * (c.fov as f64 / 2.0).tan() * c.dist as f64 * space.unit,
                    ),
                    false => Lens::Perspective(c.fov.to_degrees() as f64),
                },
            }),
            selected,
            visible,
            except,
            colors: Vec::new(),
            lines,
            planes: planes.iter().map(middle).collect(),
            picture: Some(png_bytes(size, &rgb)?),
        })
    }

    /// Turns the 3D view to that of a note.
    fn show_viewpoint(&mut self, p: &Viewpoint) {
        let Some(v) = self.viewer.as_mut() else {
            return;
        };
        let space = v.space();
        let zero = DVec3::from(space.origin);
        let back = |p: [f64; 3]| DVec3::from(p) / space.unit - zero;
        let b = v.bounds();
        let middle = Vec3::from_slice(&b[..3]).midpoint(Vec3::from_slice(&b[3..]));
        if let Some(c) = &p.camera {
            let mut now = v.camera();
            let eye = back(c.eye);
            let dir = DVec3::from(c.direction).normalize_or(-DVec3::Z);
            now.fov = viewer::Camera::default().fov;
            if let Lens::Perspective(f) = c.lens {
                now.fov = f.clamp(20.0, 110.0).to_radians() as f32;
            }
            let half = (now.fov as f64 / 2.0).tan();
            now.pitch = (-dir.z).clamp(-1.0, 1.0).asin() as f32;
            // Straight down or up: which way is up tells how it is turned.
            let ahead = match dir.x.hypot(dir.y) > 1e-6 {
                true => -dir,
                false => DVec3::from(c.up) * dir.z.signum(),
            };
            now.yaw = ahead.y.atan2(ahead.x) as f32;
            let far = (middle.as_dvec3() - eye).dot(dir);
            let size = (Vec3::from_slice(&b[3..]) - Vec3::from_slice(&b[..3])).length() as f64;
            now.dist = match c.lens {
                Lens::Parallel(h) => h / space.unit / (2.0 * half),
                // As far as the model, for turning and zooming.
                Lens::Perspective(_) if far > size * 1e-3 => far,
                Lens::Perspective(_) => size * 0.1,
            } as f32;
            now.parallel = matches!(c.lens, Lens::Parallel(_));
            now.target = (eye + dir * now.dist as f64).as_vec3();
            v.set_camera(now);
        }
        v.lines = p
            .lines
            .iter()
            .map(|l| l.map(|p| back(p).as_vec3()))
            .collect();
        let planes: Vec<viewer::Plane> = p
            .planes
            .iter()
            .filter_map(|[at, n]| {
                let n = DVec3::from(*n).try_normalize()?;
                Some(viewer::Plane {
                    normal: n.to_array(),
                    pos: n.dot(back(*at)),
                })
            })
            .collect();
        self.sections.cut_like(&planes, b);
        self.clear_marks();
        let mut missing = 0;
        let mut selected = None;
        for d in std::iter::once(&mut self.doc).chain(&mut self.others) {
            let Some(m) = d.model.clone() else { continue };
            let find = |l: &[String]| -> HashSet<u32> {
                let mut out: HashSet<u32> = l.iter().filter_map(|g| m.product_by_guid(g)).collect();
                // Other software may name an assembly only, without its parts.
                let a = m.assemblies();
                let whole: Vec<u32> = out
                    .iter()
                    .filter(|p| a.top(**p) == Some(**p))
                    .copied()
                    .collect();
                whole.iter().for_each(|p| out.extend(a.with(*p)));
                out
            };
            let except = find(&p.except);
            let known = !except.is_empty() || p.except.is_empty();
            d.hidden_3d.clear();
            d.isolate_3d = None;
            match p.visible {
                true => d.hidden_3d = except,
                // Nothing of another model: show it all rather than an empty view.
                false if known && !p.except.is_empty() => d.isolate_3d = Some(except),
                false => missing += 1,
            }
            d.clear_filters();
            d.value_colors = None;
            d.selected.clear();
            d.focus = None;
            let s: HashSet<u32> = p
                .selected
                .iter()
                .filter_map(|g| m.product_by_guid(g))
                .collect();
            if !s.is_empty() && selected.is_none() {
                selected = Some((d.key, s));
            }
        }
        if let Some((key, s)) = selected {
            self.activate(key);
            self.doc.focus = s.iter().min().copied();
            self.doc.selected = s;
        }
        self.fade_others = false;
        self.touch_3d();
        if missing > 0 && !p.except.is_empty() {
            self.status = "The elements of this note are not in the open files.".into();
        }
    }

    // ----- drawing on the view -------------------------------------------------------------------

    /// The tools above the 3D view while a note is made.
    pub fn draft_bar(&mut self, ui: &mut egui::Ui) {
        let Some(d) = &mut self.notes.draft else {
            return;
        };
        ui.horizontal_wrapped(|ui| {
            ui.strong("Draw on the view:");
            let drawn = !d.shapes.is_empty();
            let r = ui.add_enabled(
                !drawn,
                egui::Button::selectable(d.tool.is_none(), "Turn the view"),
            );
            if r.on_disabled_hover_text("Take the drawings away first")
                .clicked()
            {
                d.tool = None;
            }
            for (t, name) in TOOLS {
                if ui.selectable_label(d.tool == Some(t), name).clicked() {
                    d.tool = Some(t);
                    d.typing = None;
                }
            }
            ui.separator();
            if ui
                .add_enabled(drawn, egui::Button::new("Take back"))
                .clicked()
            {
                d.shapes.pop();
            }
            if ui.add_enabled(drawn, egui::Button::new("Clear")).clicked() {
                d.shapes.clear();
            }
        });
        if let Some(v) = &mut self.viewer {
            v.frozen = d.tool.is_some() || !d.shapes.is_empty();
        }
    }

    /// Follows the mouse over the 3D view.
    pub fn draw_on_view(&mut self, ui: &mut egui::Ui, area: Option<&egui::Response>) {
        let Some(v) = &mut self.viewer else { return };
        let (Some(d), Some(r)) = (&mut self.notes.draft, area) else {
            v.ink.clear();
            v.frozen = false;
            return;
        };
        let rect = r.rect;
        let wide = rect.width() / rect.height();
        let place = |p: egui::Pos2| {
            let p = p.clamp(rect.min, rect.max);
            [
                (p.x - rect.min.x) / rect.width() * 2.0 - 1.0,
                1.0 - (p.y - rect.min.y) / rect.height() * 2.0,
            ]
        };
        let left = egui::PointerButton::Primary;
        let mut now = Vec::new();
        match d.tool {
            Some(Tool::Text) => {
                if r.clicked() {
                    d.typing = r.interact_pointer_pos().map(|p| (place(p), String::new()));
                }
                if let Some((at, text)) = &mut d.typing {
                    let pos = egui::pos2(
                        rect.min.x + (at[0] + 1.0) * 0.5 * rect.width(),
                        rect.min.y + (1.0 - at[1]) * 0.5 * rect.height(),
                    );
                    let mut done = false;
                    egui::Area::new(egui::Id::unique("text on view"))
                        .fixed_pos(pos)
                        .order(egui::Order::Foreground)
                        .show(ui.ctx(), |ui| {
                            egui::Frame::popup(ui.style()).show(ui, |ui| {
                                let edit = egui::TextEdit::singleline(text);
                                let r =
                                    ui.add(edit.hint_text("Type, then Enter").desired_width(180.0));
                                done = r.lost_focus();
                                if !done {
                                    r.request_focus();
                                }
                            });
                        });
                    if done {
                        let (at, text) = d.typing.take().unwrap();
                        if !text.trim().is_empty() {
                            d.shapes.push(vec![Ink::Text(at, text.trim().to_string())]);
                        }
                    }
                }
            }
            Some(tool) => {
                if r.drag_started_by(left) {
                    let from = ui.input(|i| i.pointer.press_origin());
                    d.path = from.map(place).into_iter().collect();
                }
                if r.dragged_by(left) || r.drag_stopped_by(left) {
                    let p = ui.input(|i| i.pointer.interact_pos()).map(place);
                    d.path.extend(p);
                }
                if let (Some(a), Some(b)) = (d.path.first(), d.path.last()) {
                    now = match tool {
                        Tool::Pen => vec![Ink::Line(simplify(&d.path))],
                        t => shape(t, *a, *b, wide),
                    };
                }
                if r.drag_stopped_by(left) {
                    if d.path.len() > 1 {
                        d.shapes.push(std::mem::take(&mut now));
                    }
                    d.path.clear();
                }
            }
            None => {}
        }
        v.ink = d.shapes.iter().flatten().cloned().chain(now).collect();
    }

    // ----- the window --------------------------------------------------------------------------

    fn start_note(&mut self, of: Option<String>) {
        if let Some(v) = &mut self.viewer {
            v.lines.clear();
        }
        self.notes.draft = Some(Draft {
            of,
            fresh: true,
            tool: None,
            shapes: Vec::new(),
            path: Vec::new(),
            typing: None,
            topic: Topic {
                kind: KINDS[0].into(),
                status: STATES[0].into(),
                ..Default::default()
            },
        });
    }

    /// Ends the note that is being made.
    fn finish_note(&mut self) {
        let Some(d) = self.notes.draft.take() else {
            return;
        };
        let ink: Vec<Ink> = d.shapes.into_iter().flatten().collect();
        if let Some(v) = &mut self.viewer {
            v.ink = ink.clone();
        }
        let view = self.take_viewpoint(ink);
        if let Some(v) = &mut self.viewer {
            v.ink.clear();
            v.frozen = false;
        }
        let view = match view {
            Ok(v) => v,
            Err(e) => {
                self.error = Some(format!("The view could not be kept:\n{e}"));
                return;
            }
        };
        let author = self.notes.author().clone();
        self.notes.store_author();
        let id = match d.of {
            Some(id) => {
                let now = self.notes.topics.iter_mut().find(|t| t.guid == id);
                let Some(t) = now else { return };
                t.views.push(view);
                (t.changed, t.changed_by) = (bcf::now(), author);
                (id, t.views.len() - 1)
            }
            None => {
                let mut t = d.topic;
                t.guid = bcf::new_guid();
                t.title = t.title.trim().to_string();
                (t.date, t.author) = (bcf::now(), author);
                t.views = vec![view];
                let id = (t.guid.clone(), 0);
                self.notes.topics.push(t);
                id
            }
        };
        self.notes.current = Some(id);
        self.show_note_lines();
        self.store_notes();
        self.status = "Note kept.".into();
    }

    fn show_note_lines(&mut self) {
        let Some((id, k)) = &self.notes.current else {
            return;
        };
        let t = self.notes.topics.iter().find(|t| t.guid == *id);
        if let (Some(p), Some(v)) = (t.and_then(|t| t.views.get(*k)), &mut self.viewer) {
            let space = v.space();
            let back =
                |p: [f64; 3]| (DVec3::from(p) / space.unit - DVec3::from(space.origin)).as_vec3();
            v.lines = p.lines.iter().map(|l| l.map(back)).collect();
        }
    }

    pub fn notes_window(&mut self, ctx: &egui::Context) {
        if !self.notes.open {
            if self.notes.draft.take().is_some() || self.notes.current.take().is_some() {
                if let Some(v) = &mut self.viewer {
                    v.lines.clear();
                    v.ink.clear();
                    v.frozen = false;
                }
            }
            return;
        }
        let mut open = true;
        egui::Window::new("Notes")
            .open(&mut open)
            .default_width(330.0)
            .default_pos([ctx.content_rect().max.x - 365.0, 160.0])
            .show(ctx, |ui| {
                if self.notes.draft.is_some() {
                    self.draft_form(ui);
                } else if self.notes.current.is_some() {
                    self.one_note(ui);
                } else {
                    self.note_list(ui);
                }
            });
        self.notes.open = open;
    }

    fn draft_form(&mut self, ui: &mut egui::Ui) {
        let mut author = self.notes.author().clone();
        let Some(d) = &mut self.notes.draft else {
            return;
        };
        let new = d.of.is_none();
        ui.strong(if new { "New note" } else { "Another view" });
        ui.weak("1. Turn the view to what it is about; select or hide elements.");
        ui.weak("2. Draw on it with the tools above the 3D view, if you like.");
        if new {
            ui.weak("3. Write what it is about.");
            ui.add_space(4.0);
            egui::Grid::new("draft").num_columns(2).show(ui, |ui| {
                let line = |ui: &mut egui::Ui, name: &str, text: &mut String, hint: &str| {
                    ui.label(name);
                    let edit = egui::TextEdit::singleline(text).hint_text(hint);
                    let r = ui.add(edit.desired_width(220.0));
                    ui.end_row();
                    r
                };
                let title = line(ui, "Title", &mut d.topic.title, "For example: Hole missing");
                if std::mem::take(&mut d.fresh) {
                    // Typing must not be taken for shortcuts.
                    title.request_focus();
                }
                ui.label("Text");
                let edit = egui::TextEdit::multiline(&mut d.topic.text).desired_rows(3);
                ui.add(edit.desired_width(220.0));
                ui.end_row();
                ui.label("Kind");
                choose(ui, "kind", &KINDS, &mut d.topic.kind);
                ui.end_row();
                line(ui, "For", &mut d.topic.assigned, "Who has to do something");
                line(ui, "Your name", &mut author, "Or e-mail address");
            });
        }
        let ready = !new || !d.topic.title.trim().is_empty();
        let (mut keep, mut cancel) = (false, false);
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let b = ui.add_enabled(ready, egui::Button::new("Keep note"));
            keep = b.on_disabled_hover_text("Write a title first").clicked();
            cancel = ui.button("Cancel").clicked();
        });
        self.notes.author = Some(author);
        if keep {
            self.finish_note();
        } else if cancel {
            self.notes.draft = None;
            if let Some(v) = &mut self.viewer {
                v.ink.clear();
                v.frozen = false;
            }
            self.show_note_lines();
        }
    }

    fn note_list(&mut self, ui: &mut egui::Ui) {
        let ready = self.viewer.as_ref().is_some_and(|v| !v.layers.is_empty()) && self.show_3d;
        ui.horizontal(|ui| {
            if ui
                .add_enabled(ready, egui::Button::new("New note…"))
                .clicked()
            {
                self.start_note(None);
            }
            if ui
                .button("Open BCF…")
                .on_hover_text("Add the notes of a BCF file, from Trimble Connect, BIMcollab, …")
                .clicked()
            {
                self.notes.want = Some(true);
            }
            let any = !self.notes.topics.is_empty();
            if ui
                .add_enabled(any, egui::Button::new("Save as BCF…"))
                .on_hover_text("All notes in one file, to send to others")
                .clicked()
            {
                self.notes.want = Some(false);
            }
        });
        ui.separator();
        if self.notes.topics.is_empty() {
            ui.weak("No notes yet. A note keeps a view, your drawings on it, and a text.");
        }
        let mut chosen = None;
        egui::ScrollArea::vertical()
            .max_height(440.0)
            .show(ui, |ui| {
                for t in self.notes.topics.iter().rev() {
                    ui.horizontal(|ui| {
                        let (r, _) =
                            ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                        ui.painter()
                            .circle_filled(r.center(), 5.0, state_color(&t.status));
                        let b = egui::Button::selectable(false, &t.title).truncate();
                        let hint = format!(
                            "{} · {} · {} · {}",
                            t.status,
                            t.kind,
                            t.author,
                            day(&t.date)
                        );
                        if ui.add(b).on_hover_text(hint).clicked() {
                            chosen = Some(t.guid.clone());
                        }
                    });
                }
            });
        if let Some(p) = self
            .notes
            .path
            .as_ref()
            .filter(|_| !self.notes.topics.is_empty())
        {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            ui.weak(format!("Kept in {name}, next to the model."));
        }
        if let Some(id) = chosen {
            self.open_note(id, 0);
        }
    }

    fn open_note(&mut self, id: String, k: usize) {
        let t = self.notes.topics.iter().find(|t| t.guid == id);
        let view = t.and_then(|t| t.views.get(k)).cloned();
        self.notes.current = Some((id, k));
        self.notes.comment.clear();
        self.notes.deleting = None;
        match view {
            Some(p) => self.show_viewpoint(&p),
            None => {
                if let Some(v) = &mut self.viewer {
                    v.lines.clear();
                }
            }
        }
    }

    fn one_note(&mut self, ui: &mut egui::Ui) {
        let Some((id, k)) = self.notes.current.clone() else {
            return;
        };
        let mut author = self.notes.author().clone();
        let n = &mut self.notes;
        let Some(at) = n.topics.iter().position(|t| t.guid == id) else {
            n.current = None;
            return;
        };
        let (mut close, mut store, mut other, mut more) = (false, false, None, false);
        let mut delete = false;
        ui.horizontal(|ui| {
            close = ui.button("< All notes").clicked();
            more = ui
                .button("Add a view")
                .on_hover_text("Keep another view with this note")
                .clicked();
            if ui.button("Delete").clicked() {
                n.deleting = Some(id.clone());
            }
        });
        if n.deleting.as_deref() == Some(&id) {
            ui.horizontal(|ui| {
                ui.label("Delete this note?");
                delete = ui.button("Yes, delete it").clicked();
                if ui.button("No").clicked() {
                    n.deleting = None;
                }
            });
        }
        ui.separator();
        let t = &mut n.topics[at];
        ui.label(egui::RichText::new(&t.title).strong().size(16.0));
        ui.weak(format!("{} · {}", t.author, day(&t.date)));
        ui.horizontal_wrapped(|ui| {
            store |= choose(ui, "status", &STATES, &mut t.status);
            store |= choose(ui, "kind of note", &KINDS, &mut t.kind);
            if !t.assigned.is_empty() {
                ui.label(format!("For {}", t.assigned));
            }
            if !t.due.is_empty() {
                ui.label(format!("Until {}", day(&t.due)));
            }
            if !t.priority.is_empty() {
                ui.label(&t.priority);
            }
            if !t.labels.is_empty() {
                ui.weak(t.labels.join(", "));
            }
        });
        if store {
            (t.changed, t.changed_by) = (bcf::now(), author.clone());
        }
        if let Some(p) = t.views.get(k) {
            let name = &p.guid;
            if n.texture.as_ref().is_none_or(|x| x.0 != *name) {
                let image = p.picture.as_ref().and_then(|d| decode(d));
                let load = |i| {
                    ui.ctx()
                        .load_texture("note", i, egui::TextureOptions::LINEAR)
                };
                n.texture = Some((name.clone(), image.map(load)));
            }
            if let Some((_, Some(image))) = &n.texture {
                let size = image.resolution_vec2();
                let wide = 320.0f32.min(ui.available_width().max(100.0));
                let image = egui::Image::new((image.id(), size * (wide / size.x)));
                let r = ui.add(image.sense(egui::Sense::click()));
                if r.on_hover_text("Click to see this view in 3D again")
                    .clicked()
                {
                    other = Some(k);
                }
            } else if ui.button("Show the view").clicked() {
                other = Some(k);
            }
        }
        if t.views.len() > 1 {
            ui.horizontal_wrapped(|ui| {
                for i in 0..t.views.len() {
                    if ui
                        .selectable_label(i == k, format!("View {}", i + 1))
                        .clicked()
                    {
                        other = Some(i);
                    }
                }
            });
        }
        egui::ScrollArea::vertical()
            .max_height(260.0)
            .show(ui, |ui| {
                if !t.text.is_empty() {
                    ui.label(&t.text);
                }
                for c in &t.comments {
                    ui.separator();
                    ui.weak(format!("{} · {}", c.author, day(&c.date)));
                    ui.label(&c.text);
                }
            });
        ui.separator();
        let edit = egui::TextEdit::multiline(&mut n.comment).desired_rows(2);
        ui.add(
            edit.hint_text("Write a comment")
                .desired_width(f32::INFINITY),
        );
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut author)
                    .hint_text("Your name")
                    .desired_width(140.0),
            );
            let any = !n.comment.trim().is_empty();
            if ui
                .add_enabled(any, egui::Button::new("Add comment"))
                .clicked()
            {
                t.comments.push(Comment {
                    guid: bcf::new_guid(),
                    date: bcf::now(),
                    author: author.trim().to_string(),
                    text: std::mem::take(&mut n.comment).trim().to_string(),
                    view: None,
                });
                (t.changed, t.changed_by) = (bcf::now(), author.clone());
                store = true;
            }
        });
        n.author = Some(author);
        if delete {
            n.topics.remove(at);
            (n.current, n.deleting) = (None, None);
            store = true;
        }
        if close {
            n.current = None;
        }
        if close || delete {
            if let Some(v) = &mut self.viewer {
                v.lines.clear();
            }
        }
        if store {
            self.notes.store_author();
            self.store_notes();
        }
        if let Some(i) = other {
            self.open_note(id.clone(), i);
        }
        if more {
            self.start_note(Some(id));
        }
    }

    pub fn notes_dialogs(&mut self, frame: &eframe::Frame) {
        let Some(open) = self.notes.want.take() else {
            return;
        };
        let Some(m) = self.doc.model.clone() else {
            return;
        };
        let mut dialog = rfd::FileDialog::new().set_parent(frame).add_filter(
            "BCF notes",
            if open { &["bcf", "bcfzip"] } else { &["bcf"] },
        );
        if let Some(dir) = m.path.parent() {
            dialog = dialog.set_directory(dir);
        }
        if !open {
            let name = format!("{}.bcf", tools::stem(&m));
            let dialog = dialog.set_title("Save notes as").set_file_name(name);
            let Some(mut path) = dialog.save_file() else {
                return;
            };
            if path.extension().is_none() {
                path.set_extension("bcf");
            }
            match bcf::write(&path, &self.notes.topics, &self.notes_model()) {
                Ok(()) => self.status = format!("Notes saved: {}", path.display()),
                Err(e) => self.error = Some(format!("The notes were not saved:\n{e}")),
            }
            return;
        }
        let Some(path) = dialog.set_title("Open notes").pick_file() else {
            return;
        };
        match bcf::read(&path) {
            Ok(list) => self.add_notes(list),
            Err(e) => self.error = Some(format!("{}\ncannot be read: {e}", path.display())),
        }
    }

    /// Adds notes from a file; of those that are here already the newer one stays.
    fn add_notes(&mut self, list: Vec<Topic>) {
        let (mut new, mut changed) = (0, 0);
        for t in list {
            match self.notes.topics.iter_mut().find(|x| x.guid == t.guid) {
                None => {
                    self.notes.topics.push(t);
                    new += 1;
                }
                Some(old) => changed += join(old, t) as usize,
            }
        }
        self.notes.topics.sort_by(|a, b| a.date.cmp(&b.date));
        self.notes.current = None;
        self.status = format!("{new} note(s) added, {changed} brought up to date.");
        if new + changed > 0 {
            self.store_notes();
        }
    }
}

/// Brings a note up to date with another copy of it. Comments and views of both stay.
fn join(old: &mut Topic, mut new: Topic) -> bool {
    let before = old.clone();
    let time = |t: &Topic| t.changed.clone().max(t.date.clone());
    if time(&new) > time(old) {
        std::mem::swap(old, &mut new);
    }
    // `new` is the older one from here on.
    for c in new.comments {
        if !old.comments.iter().any(|x| x.guid == c.guid) {
            old.comments.push(c);
        }
    }
    old.comments.sort_by(|a, b| a.date.cmp(&b.date));
    for v in new.views {
        if !old.views.iter().any(|x| x.guid == v.guid) {
            old.views.push(v);
        }
    }
    *old != before
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_of_a_note_come_together() {
        let comment = |guid: &str, date: &str| Comment {
            guid: guid.into(),
            date: date.into(),
            ..Default::default()
        };
        let mut mine = Topic {
            guid: "a".into(),
            status: "Open".into(),
            date: "2026-01-01".into(),
            comments: vec![comment("1", "2026-01-02")],
            ..Default::default()
        };
        let theirs = Topic {
            status: "Closed".into(),
            changed: "2026-01-05".into(),
            comments: vec![comment("2", "2026-01-01")],
            ..mine.clone()
        };
        assert!(join(&mut mine, theirs.clone()));
        assert_eq!(mine.status, "Closed");
        let guids: Vec<&str> = mine.comments.iter().map(|c| c.guid.as_str()).collect();
        assert_eq!(guids, ["2", "1"]);
        assert!(!join(&mut mine, theirs));
    }

    #[test]
    fn pictures_there_and_back() {
        let data = png_bytes([2, 1], &[255, 0, 0, 0, 0, 255]).unwrap();
        let image = decode(&data).unwrap();
        assert_eq!(image.resolution(), [2, 1]);
        assert_eq!(image.pixels()[1], egui::Color32::BLUE);
        assert!(decode(b"no picture").is_none());
    }

    #[test]
    fn arrows_point_to_the_end() {
        let ink = shape(Tool::Arrow, [0.0, 0.0], [0.5, 0.0], 2.0);
        let Ink::Line(head) = &ink[1] else { panic!() };
        assert_eq!(head[1], [0.5, 0.0]);
        assert!(head[0][0] < 0.5 && head[2][0] < 0.5);
        assert!((head[0][1] + head[2][1]).abs() < 1e-6);
    }
}
