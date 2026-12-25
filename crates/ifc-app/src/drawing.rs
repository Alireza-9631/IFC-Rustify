//! The window that makes a drawing of the model: a section or a side view, as PDF or DXF.

use super::*;
use glam::{DVec2, DVec3};
use ifc_core::dims::{self, Dim};
use ifc_core::drawing::{self, Drawing, Options, Paper, Plane, Sheet, Source, PAPERS, SCALES};

/// What the drawing looks at.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum From {
    /// A section plane, by its place in the list.
    Section(usize),
    /// Everything, seen from this side.
    Side(usize),
    /// Everything, as the 3D view is turned.
    View,
}

const SIDES: [(&str, [f64; 3]); 6] = [
    ("From above", [0.0, 0.0, 1.0]),
    ("From the front", [0.0, -1.0, 0.0]),
    ("From the back", [0.0, 1.0, 0.0]),
    ("From the left", [-1.0, 0.0, 0.0]),
    ("From the right", [1.0, 0.0, 0.0]),
    ("From below", [0.0, 0.0, -1.0]),
];

/// All that a drawing depends on.
#[derive(Clone, PartialEq, Debug)]
struct Asked {
    normal: [f64; 3],
    pos: f64,
    others: Vec<viewer::Plane>,
    /// In metres.
    behind: Option<f64>,
    labels: Option<([String; 2], bool)>,
    texts_ready: bool,
    /// Counts the changes of what is shown.
    shown: u64,
}

pub struct Dialog {
    from: From,
    behind: bool,
    /// How far behind the cut, in metres; None: everything.
    depth: Option<f64>,
    labels: bool,
    /// Measurements as dimensions.
    measures: bool,
    /// Those that can be drawn, and how many can not.
    dims: Vec<Dim>,
    beside: usize,
    fill: bool,
    paper: Paper,
    /// None: the best one for the paper.
    scale: Option<u32>,
    letters: f64,
    done: Option<(Asked, Arc<Drawing>)>,
    running: Option<Asked>,
}

impl App {
    /// A cut was taken away: the drawing stays with its own.
    pub fn cut_removed(&mut self, k: usize) {
        if let Some(d) = &mut self.drawing {
            d.from = match d.from {
                From::Section(j) if j == k => From::Side(0),
                From::Section(j) if j > k => From::Section(j - 1),
                same => same,
            };
        }
    }

    pub fn open_drawing(&mut self) {
        if self.drawing.is_some() || self.viewer.as_ref().is_none_or(|v| v.layers.is_empty()) {
            return;
        }
        self.drawing = Some(Dialog {
            from: match self.sections.on && !self.sections.cuts.is_empty() {
                true => From::Section(0),
                false => From::Side(0),
            },
            behind: true,
            depth: None,
            labels: self.labels.on,
            measures: true,
            dims: Vec::new(),
            beside: 0,
            fill: true,
            paper: PAPERS[1],
            scale: None,
            letters: 2.5,
            done: None,
            running: None,
        });
    }

    fn asked(&self, d: &Dialog) -> Option<Asked> {
        let v = self.viewer.as_ref()?;
        // Just outside of everything.
        let outside = |n: [f64; 3]| {
            let b = v.bounds();
            let far = |k: usize| (n[k] * b[k] as f64).max(n[k] * b[k + 3] as f64);
            let size = (0..3).map(|k| (b[k + 3] - b[k]) as f64).fold(0.0, f64::max);
            (n, far(0) + far(1) + far(2) + size * 1e-3)
        };
        let (normal, pos) = match d.from {
            From::Section(k) => {
                let p = self.sections.cuts.get(k)?.plane();
                (p.normal, p.pos)
            }
            From::Side(k) => outside(SIDES[k].1),
            From::View => outside(v.camera().towards_eye()),
        };
        let mut others = Vec::new();
        if self.sections.on {
            let cuts = self.sections.cuts.iter().enumerate();
            let on = cuts.filter(|(k, _)| d.from != From::Section(*k));
            others.extend(on.map(|(_, p)| p.plane()));
            if self.sections.clip.on {
                others.extend(self.sections.clip.planes());
            }
        }
        Some(Asked {
            normal,
            pos,
            others,
            behind: match d.behind || !matches!(d.from, From::Section(_)) {
                true => Some(d.depth.unwrap_or(f64::MAX)),
                false => None,
            },
            labels: d
                .labels
                .then(|| (self.labels.fields.clone(), self.labels.once)),
            texts_ready: d.labels && self.docs().iter().all(|d| d.texts().is_some()),
            shown: v.states(),
        })
    }

    /// Makes the drawing in the background.
    fn start_drawing(&mut self, asked: Asked) {
        let Some(v) = &self.viewer else { return };
        struct File {
            m: Arc<Model>,
            geometry: Arc<ifc_core::geometry::Geometry>,
            place: glam::DMat4,
            show: Vec<bool>,
            texts: Option<Arc<Vec<ifc_core::query::Values>>>,
        }
        let docs = self.docs();
        let files = docs.iter().filter_map(|d| {
            let l = v.layer(d.key).filter(|l| l.visible)?;
            let off = viewer::HIDDEN | viewer::FADED;
            // (A faint element that is selected is solid.)
            let show =
                |s: &u32| s & viewer::HIDDEN == 0 && (s & off == 0 || s & viewer::SELECTED != 0);
            Some(File {
                m: d.model.clone()?,
                geometry: l.scene.geometry.clone(),
                place: l.place(),
                show: d.state_3d.iter().map(show).collect(),
                texts: d.texts().filter(|_| asked.labels.is_some()),
            })
        });
        let files: Vec<File> = files.collect();
        let space = v.space();
        let (tx, ctx, a) = (self.tx.clone(), self.ctx.clone(), asked.clone());
        let once = asked.labels.as_ref().is_some_and(|l| l.1);
        std::thread::spawn(move || {
            let run = || {
                type One<T> = Box<dyn Fn(u32) -> T + Sync>;
                let parts: Vec<(One<bool>, One<String>, One<Option<(String, u64)>>)> = files
                    .iter()
                    .map(|f| {
                        let show = f.show.clone();
                        let (m, n) = (f.m.clone(), f.m.clone());
                        let texts = f.texts.clone();
                        let text = move |p: u32| {
                            let t = labels::text_of(texts.as_ref()?, p)?;
                            let top = n.assemblies().top(p).filter(|_| once);
                            Some((t, top.map_or(p as u64 | 1 << 40, u64::from)))
                        };
                        let kind = move |p: u32| {
                            let c = m.class_name(m.products[p as usize].class);
                            c.strip_prefix("Ifc").unwrap_or(c).to_string()
                        };
                        let show = move |p: u32| show.get(p as usize).copied().unwrap_or(false);
                        (
                            Box::new(show) as _,
                            Box::new(kind) as _,
                            Box::new(text) as _,
                        )
                    })
                    .collect();
                let sources: Vec<Source> = files
                    .iter()
                    .zip(&parts)
                    .map(|(f, p)| Source {
                        geometry: &f.geometry,
                        place: f.place,
                        show: &*p.0,
                        kind: &*p.1,
                        text: &*p.2,
                    })
                    .collect();
                let plane = |p: &viewer::Plane| Plane {
                    normal: p.normal.into(),
                    pos: p.pos,
                };
                let o = Options {
                    plane: Plane {
                        normal: a.normal.into(),
                        pos: a.pos,
                    },
                    behind: a.behind.map(|d| (d / space.unit).min(1e12)),
                    unit: space.unit,
                };
                let others: Vec<Plane> = a.others.iter().map(plane).collect();
                let mut d = drawing::draw(&sources, &o, &others, &|_| {});
                // Real coordinates: heights and axes can be read in the CAD software.
                let (right, up) = drawing::axes(DVec3::from(a.normal).normalize());
                let zero = DVec3::from(space.origin) * space.unit;
                d.shift(DVec2::new(right.dot(zero), up.dot(zero)));
                d
            };
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
            let res = res.map(Arc::new).map_err(|e| panic_text(&e));
            let done = move |app: &mut App| {
                if let Err(e) = &res {
                    log(&format!("drawing: FAILED: {e}"));
                    app.status = format!("The drawing could not be made: {e}");
                }
                if let Some(d) = &mut app.drawing {
                    d.running = None;
                    d.done = Some((a, res.unwrap_or_default()));
                }
            };
            tx.send(Msg::Do(Box::new(done))).ok();
            ctx.request_repaint();
        });
        if let Some(d) = &mut self.drawing {
            d.running = Some(asked);
        }
    }

    pub fn drawing_window(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.drawing.take() else {
            return;
        };
        if d.labels {
            self.load_labels();
        }
        self.update_dims(&mut d);
        let asked = self.asked(&d);
        if let From::Section(k) = d.from {
            // Its plane was switched off.
            if !self.sections.on || k >= self.sections.cuts.len() {
                d.from = From::Side(0);
            }
        }
        let mut open = true;
        let mut save = None;
        window()
            .open(&mut open)
            .show(ctx, |ui| {
                let high = ui.available_height();
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(210.0);
                        self.drawing_choices(ui, &mut d);
                        ui.add_space(8.0);
                        let ready = d.running.is_none() && d.done.is_some();
                        ui.horizontal(|ui| {
                            for (pdf, text, hint) in [
                                (true, "Save PDF…", "To print or send"),
                                (false, "Save DXF…", "For AutoCAD and others: in millimetres at full size, a layer for each class"),
                            ] {
                                let b = ui.add_enabled(ready, egui::Button::new(text));
                                if b.on_hover_text(hint).clicked() {
                                    save = Some(pdf);
                                }
                            }
                        });
                    });
                    ui.separator();
                    ui.vertical(|ui| preview(ui, &d, high));
                });
            });
        if let Some(a) = asked {
            let old = d.done.as_ref().is_none_or(|x| x.0 != a);
            if old && d.running.is_none() {
                self.drawing = Some(d);
                self.start_drawing(a);
                d = self.drawing.take().unwrap();
            }
        }
        if open {
            self.drawing = Some(d);
        }
        if let Some(pdf) = save {
            self.tools.want = Some(tools::Want::SaveDrawing(pdf));
        }
    }

    /// The measurements as dimensions on the drawing that is shown.
    fn update_dims(&self, d: &mut Dialog) {
        d.dims.clear();
        d.beside = 0;
        let (Some(v), Some((a, _)), true) = (&self.viewer, &d.done, d.measures) else {
            return;
        };
        let (right, up) = drawing::axes(DVec3::from(a.normal).normalize());
        for m in &v.measures {
            match m.on_drawing(v.space(), right, up) {
                Some(x) => d.dims.push(x),
                None => d.beside += 1,
            }
        }
    }

    fn drawing_choices(&mut self, ui: &mut egui::Ui, d: &mut Dialog) {
        ui.strong("What");
        let on = self.sections.on;
        let sections = self.sections.cuts.iter().enumerate();
        let sections: Vec<(From, String)> = sections
            .filter(|_| on)
            .map(|(k, c)| (From::Section(k), format!("Cut {}: {}", k + 1, c.name())))
            .collect();
        let sides = SIDES
            .iter()
            .enumerate()
            .map(|(k, s)| (From::Side(k), s.0.to_string()));
        let mut all = sections.clone();
        all.extend(sides);
        all.push((From::View, "As in the 3D view".into()));
        let now = all
            .iter()
            .find(|x| x.0 == d.from)
            .map_or("", |x| x.1.as_str());
        egui::ComboBox::from_id_salt("drawing of")
            .width(190.0)
            .selected_text(now)
            .show_ui(ui, |ui| {
                for (f, text) in &all {
                    ui.selectable_value(&mut d.from, *f, text);
                }
            });
        if sections.is_empty() {
            ui.weak("For a section: click Section in the Home tab, then a face.");
        }
        let cut = matches!(d.from, From::Section(_));
        if cut {
            ui.checkbox(&mut d.behind, "Also what is behind the cut");
            if d.behind {
                ui.indent("depth", |ui| {
                    let mut limit = d.depth.is_some();
                    ui.horizontal(|ui| {
                        if ui.checkbox(&mut limit, "Only up to").changed() {
                            d.depth = limit.then_some(2.0);
                        }
                        if let Some(x) = &mut d.depth {
                            let drag = egui::DragValue::new(x).speed(0.05).range(0.0..=10_000.0);
                            ui.add(drag.suffix(" m"));
                        }
                    });
                });
            }
            ui.checkbox(&mut d.fill, "Fill the cut surfaces");
        }
        ui.checkbox(&mut d.labels, "Write on the elements:");
        ui.indent("labels", |ui| {
            let fields = self.labels.fields.iter().filter(|f| !f.is_empty());
            let fields: Vec<&str> = fields.map(|f| explore::field_title(f)).collect();
            ui.weak(fields.join(", "));
            if ui.link("Change…").clicked() {
                self.labels.on = true;
                d.labels = true;
            }
        });
        let measured = self.viewer.as_ref().map_or(0, |v| v.measures.len());
        if measured == 0 {
            ui.weak("For dimensions: click Measure in the Home tab and measure them.");
        } else {
            ui.checkbox(&mut d.measures, format!("My measurements ({measured})"))
                .on_hover_text("As dimensions, in millimetres");
            if d.beside > 0 {
                let c = ui.visuals().warn_fg_color;
                let text = format!("{} not shown: not straight in this view.", d.beside);
                ui.colored_label(c, text).on_hover_text(
                    "They also go towards you or away from you, so they would look too short. \
                     Measure them again with Horizontal or Vertical, or choose another view.",
                );
            }
        }
        ui.add_space(6.0);
        ui.strong("Paper (PDF)");
        ui.horizontal_wrapped(|ui| {
            for p in PAPERS {
                ui.selectable_value(&mut d.paper, p, p.name);
            }
        });
        let best = d.best_scale();
        let text = |s: u32| format!("1:{s}");
        ui.horizontal(|ui| {
            ui.label("Scale");
            let auto = best.map_or("To fit".into(), |s| format!("To fit ({})", text(s)));
            egui::ComboBox::from_id_salt("scale")
                .selected_text(d.scale.map_or(auto.clone(), text))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut d.scale, None, auto);
                    for s in SCALES {
                        ui.selectable_value(&mut d.scale, Some(s), text(s));
                    }
                });
        });
        if let Some((size, s)) = d.scale.and_then(|s| Some((d.size(s)?, s))) {
            if !d.paper.fits(size, s) {
                let c = ui.visuals().warn_fg_color;
                ui.colored_label(c, "Too large for this paper: the sides are cut off.");
            }
        }
        ui.horizontal(|ui| {
            ui.label("Letters");
            let drag = egui::DragValue::new(&mut d.letters)
                .speed(0.05)
                .range(1.0..=10.0);
            ui.add(drag.suffix(" mm"));
        });
    }

    pub fn save_drawing(&mut self, frame: &eframe::Frame, pdf: bool) {
        let Some(d) = &self.drawing else { return };
        let (Some((_, drawing)), Some(m)) = (&d.done, &self.doc.model) else {
            return;
        };
        let (name, ext) = match pdf {
            true => ("PDF", "pdf"),
            false => ("DXF drawing", "dxf"),
        };
        let what = match d.from {
            From::Section(k) => format!("section {} {}", k + 1, self.sections.cuts[k].name()),
            From::Side(k) => SIDES[k].0.to_lowercase(),
            From::View => "view".into(),
        };
        let mut dialog = rfd::FileDialog::new()
            .set_parent(frame)
            .set_title("Save drawing as")
            .add_filter(name, &[ext])
            .set_file_name(format!("{} - {what}.{ext}", tools::stem(m)));
        if let Some(dir) = m.path.parent() {
            dialog = dialog.set_directory(dir);
        }
        let Some(mut path) = dialog.save_file() else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension(ext);
        }
        let scale = d.used_scale();
        let title = format!("{} - {what}", tools::stem(m));
        let mut note = ifc_core::schedule::date_text(sequence::today());
        if !d.dims.is_empty() {
            note += "  -  Dimensions in millimetres";
        }
        let (drawing, paper, letters) = (drawing.clone(), d.paper, d.letters);
        let dims = d.dims.clone();
        let fill = d.fill;
        self.work(
            "Writing the drawing",
            move |_| {
                let data = match pdf {
                    true => drawing::pdf(
                        &drawing,
                        &dims,
                        &Sheet {
                            paper,
                            scale,
                            title: &title,
                            note: &note,
                            letters,
                            fill,
                        },
                    ),
                    false => drawing::dxf(&drawing, &dims, letters * scale as f64, fill),
                };
                drawing::write(&path, &data).map(|_| format!("Drawing saved: {}", path.display()))
            },
            |res| {
                Msg::Do(Box::new(move |app| {
                    app.busy = None;
                    match res {
                        Ok(s) => app.status = s,
                        Err(e) => app.error = Some(format!("The drawing was not saved:\n{e}")),
                    }
                }))
            },
        );
    }
}

impl Dialog {
    /// Height of the letters in metres of the drawing.
    fn height(&self, scale: u32) -> f64 {
        self.letters / 1000.0 * scale as f64
    }

    fn size(&self, scale: u32) -> Option<DVec2> {
        let drawing = &self.done.as_ref()?.1;
        let [lo, hi] = drawing::extent(drawing, &self.dims, self.height(scale))?;
        Some(hi - lo)
    }

    /// None: there is nothing to draw.
    fn best_scale(&self) -> Option<u32> {
        // (The lines are many: look at them only once.)
        let [lo, hi] = self.done.as_ref()?.1.bounds()?;
        let size = |s: u32| {
            let shapes = dims::place(&self.dims, (lo + hi) * 0.5, self.height(s));
            let [a, b] = shapes.bounds(self.height(s)).unwrap_or([lo, hi]);
            hi.max(b) - lo.min(a)
        };
        Some(self.paper.best_scale(size))
    }

    fn used_scale(&self) -> u32 {
        self.scale.or_else(|| self.best_scale()).unwrap_or(100)
    }
}

fn window() -> egui::Window<'static> {
    egui::Window::new("Drawing")
        .collapsible(false)
        .default_size([760.0, 450.0])
        .default_pos([322.0, 150.0])
}

/// The smallest preview that is still of use.
const SMALLEST: egui::Vec2 = egui::vec2(300.0, 240.0);

/// The sheet of paper on the screen, as large as the window has room for.
fn preview(ui: &mut egui::Ui, d: &Dialog, high: f32) {
    // Takes all the room, whatever the shape of the paper: a window is as large as what is in it,
    // so with less it would spring back when its corner is dragged.
    let room = egui::vec2(ui.available_width(), high).max(SMALLEST);
    let (room, _) = ui.allocate_exact_size(room, egui::Sense::hover());
    let line = ui.text_style_height(&egui::TextStyle::Body) + 4.0;
    let (sheet, foot) = room.split_top_bottom_at_y(room.bottom() - line);
    let paper = egui::vec2(d.paper.size[0] as f32, d.paper.size[1] as f32);
    let k = (sheet.width() / paper.x).min(sheet.height() / paper.y);
    let r = egui::Rect::from_center_size(sheet.center(), paper * k);
    let p = ui.painter().with_clip_rect(r);
    p.rect_filled(r, 0.0, egui::Color32::WHITE);
    let Some((_, drawing)) = &d.done else {
        ui.put(r, egui::Spinner::new());
        return;
    };
    let Some([lo, hi]) = drawing.bounds() else {
        let font = egui::FontId::proportional(15.0);
        let text = "Nothing to draw here";
        p.text(
            r.center(),
            egui::Align2::CENTER_CENTER,
            text,
            font,
            egui::Color32::GRAY,
        );
        return;
    };
    let scale = d.used_scale();
    let height = d.height(scale);
    let shapes = dims::place(&d.dims, (lo + hi) * 0.5, height);
    let [low, high] = shapes.bounds(height).unwrap_or([lo, hi]);
    let (lo, hi) = (lo.min(low), hi.max(high));
    // Points per metre of the model.
    let f = 1000.0 / scale as f64 * k as f64;
    let middle = r.center() - egui::vec2(0.0, 7.0 * k);
    let at = |q: DVec2| {
        let q = (q - (lo + hi) * 0.5) * f;
        middle + egui::vec2(q.x as f32, -q.y as f32)
    };
    let p2 = p.with_clip_rect(r.shrink(10.0 * k));
    if d.fill && matches!(d.from, From::Section(_)) {
        let mut mesh = egui::Mesh::default();
        for t in &drawing.fills {
            let n = mesh.vertices.len() as u32;
            for q in t {
                mesh.colored_vertex(at(*q), egui::Color32::from_rgb(204, 214, 230));
            }
            mesh.add_triangle(n, n + 1, n + 2);
        }
        p2.add(mesh);
    }
    // Enough to see what it will be; all of them would make the app slow.
    let step = drawing.lines.len() / 40_000 + 1;
    for l in drawing.lines.iter().step_by(step) {
        let pen = match l.cut {
            true => egui::Stroke::new(1.2, egui::Color32::BLACK),
            false => egui::Stroke::new(0.6, egui::Color32::from_gray(110)),
        };
        p2.line_segment(l.ends.map(at), pen);
    }
    let pen = egui::Stroke::new(0.8, egui::Color32::BLACK);
    for l in &shapes.lines {
        p2.line_segment(l.map(at), pen);
    }
    let size = d.letters as f32 * k;
    if size > 2.0 {
        // In half points: not new letters for every small change of the window.
        let font = egui::FontId::proportional((size * 2.4).round() / 2.0);
        for t in drawing.placed_texts(height) {
            let c = egui::Align2::CENTER_CENTER;
            p2.text(at(t.at), c, &t.text, font.clone(), egui::Color32::BLACK);
        }
        for t in &shapes.texts {
            let g = p2.layout_no_wrap(t.text.clone(), font.clone(), egui::Color32::BLACK);
            let back = t.corners(height).map(at).to_vec();
            p2.add(egui::Shape::convex_polygon(
                back,
                egui::Color32::WHITE,
                egui::Stroke::NONE,
            ));
            let turn = -t.turn as f32;
            // It turns around its corner.
            let corner = at(t.at) - egui::emath::Rot2::from_angle(turn) * (g.size() * 0.5);
            let shape = egui::epaint::TextShape::new(corner, g, egui::Color32::BLACK);
            p2.add(shape.with_angle(turn));
        }
    }
    let font = egui::FontId::proportional(11.0);
    let corner = r.max - egui::vec2(8.0, 6.0);
    let text = format!("1:{scale}");
    p.text(
        corner,
        egui::Align2::RIGHT_BOTTOM,
        text,
        font,
        egui::Color32::BLACK,
    );
    let mut text = match d.running {
        Some(_) => "Drawing…".to_string(),
        None => format!(
            "{} lines, {} elements cut",
            fmt_n(drawing.lines.len()),
            fmt_n(drawing.cut)
        ),
    };
    if step > 1 {
        text += ". Only some of the lines are shown here, the file has all of them.";
    }
    // On one line: more would make the window grow by itself.
    ui.put(
        foot,
        egui::Label::new(egui::RichText::new(text).weak()).truncate(),
    );
    if d.running.is_some() {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shows the window for some frames, and gives where it is after them.
    fn show(ctx: &egui::Context, d: &Dialog, frames: Vec<Vec<egui::Event>>) -> egui::Rect {
        let mut rect = egui::Rect::NOTHING;
        let screen = egui::vec2(1600.0, 1000.0);
        for events in frames {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, screen)),
                events,
                ..Default::default()
            };
            let _ = ctx.run_ui(input, |ui| {
                let shown = window().show(ui.ctx(), |ui| {
                    let high = ui.available_height();
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.set_width(210.0);
                            ui.label("Choices");
                        });
                        ui.separator();
                        ui.vertical(|ui| preview(ui, d, high));
                    });
                });
                rect = shown.unwrap().response.rect;
            });
        }
        rect
    }

    fn drag(from: egui::Pos2, to: egui::Pos2) -> Vec<Vec<egui::Event>> {
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let moved = egui::Event::PointerMoved;
        let mut all = vec![vec![moved(from)], vec![moved(from)]];
        all.push(vec![button(from, true)]);
        all.extend((1..=10).map(|k| vec![moved(from + (to - from) * (k as f32 / 10.0))]));
        all.push(vec![button(to, false)]);
        all.extend(vec![vec![]; 30]);
        all
    }

    #[test]
    fn the_window_follows_its_corner() {
        let asked = Asked {
            normal: [0.0, 0.0, 1.0],
            pos: 0.0,
            others: Vec::new(),
            behind: None,
            labels: None,
            texts_ready: false,
            shown: 0,
        };
        let line = drawing::Line {
            ends: [DVec2::ZERO, DVec2::new(9.0, 5.0)],
            kind: 0,
            cut: true,
        };
        let drawing = Arc::new(Drawing {
            lines: vec![line; 50_000],
            ..Default::default()
        });
        for paper in PAPERS {
            let d = Dialog {
                from: From::Side(0),
                behind: true,
                depth: None,
                labels: false,
                measures: true,
                dims: vec![Dim::Distance {
                    ends: [DVec2::ZERO, DVec2::new(9.0, 0.0)],
                    text: "9000".into(),
                }],
                beside: 0,
                fill: true,
                paper,
                scale: None,
                letters: 2.5,
                done: Some((asked.clone(), drawing.clone())),
                running: None,
            };
            let ctx = egui::Context::default();
            let first = show(&ctx, &d, vec![vec![]; 10]);
            // It does not grow by itself.
            assert_eq!(first, show(&ctx, &d, vec![vec![]; 30]), "{}", paper.name);
            let to = first.max + egui::vec2(300.0, 200.0);
            let large = show(&ctx, &d, drag(first.max, to));
            assert!((large.max - to).length() < 5.0, "{large:?}, not {to:?}");
            // Smaller again, but not too small.
            let to = large.min + egui::vec2(50.0, 50.0);
            let small = show(&ctx, &d, drag(large.max, to));
            assert!(small.width() < first.width() && small.height() < first.height());
            assert!(small.width() > SMALLEST.x + 210.0 && small.height() > SMALLEST.y);
        }
    }
}
