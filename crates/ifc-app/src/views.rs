//! Saved views: camera, sections, colours and what is hidden, to go back to with a click.
//!
//! They are kept in a file next to the model, `name.views.json`, so they can be passed on with it.

use super::*;
use serde::{Deserialize, Serialize};

/// Which elements of a file are shown.
#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
#[serde(default)]
struct FileView {
    /// File name.
    file: String,
    visible: bool,
    /// GlobalIds of the hidden elements, or of the only ones that are shown.
    #[serde(skip_serializing_if = "Option::is_none")]
    hidden: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    shown: Option<Vec<String>>,
}

#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
#[serde(default)]
struct CutPlane {
    on: bool,
    normal: [f64; 3],
    /// In metres from the zero point of the first file.
    at: f64,
    flip: bool,
    placed: bool,
    /// Where the scissors are.
    scissors: Option<[f64; 3]>,
}

/// Lengths are in metres, from the zero point of the first file.
#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct View {
    name: String,
    target: [f64; 3],
    distance: f64,
    yaw: f32,
    pitch: f32,
    parallel: bool,
    section: bool,
    planes: Vec<CutPlane>,
    clip: bool,
    sides: [[f64; 2]; 3],
    files: Vec<FileView>,
    /// Coloured by the values of this.
    #[serde(skip_serializing_if = "Option::is_none")]
    color_by: Option<String>,
    file_colors: bool,
    fade: bool,
    spaces: bool,
    /// Grid lines and road axes. (Not in older files: then they stay as they are.)
    #[serde(skip_serializing_if = "Option::is_none")]
    grids: Option<bool>,
    /// Lines and texts of annotations.
    #[serde(skip_serializing_if = "Option::is_none")]
    texts: Option<bool>,
    /// Selected elements: number of the file in `files`, GlobalIds.
    selected: Option<(usize, Vec<String>)>,
}

#[derive(Default)]
pub struct Views {
    pub open: bool,
    list: Vec<View>,
    /// Where they are kept.
    path: Option<PathBuf>,
    name: String,
    renaming: Option<(usize, String)>,
    /// The view that is shown.
    current: Option<usize>,
}

/// The file with the views of a model.
fn path_for(model: &Path) -> PathBuf {
    model.with_extension("views.json")
}

fn read(path: &Path) -> Result<Vec<View>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

/// Writes all or nothing.
fn write(path: &Path, views: &[View]) -> Result<(), String> {
    let text = serde_json::to_string(views).map_err(|e| e.to_string())?;
    let part = path.with_extension("json.part");
    std::fs::write(&part, text)
        .and_then(|_| std::fs::rename(&part, path))
        .map_err(|e| e.to_string())
}

impl App {
    /// Reads the views that belong to the first file.
    pub fn load_views(&mut self, model: &Path) {
        let path = path_for(model);
        self.views = Views {
            open: self.views.open,
            ..Default::default()
        };
        if path.exists() {
            match read(&path) {
                Ok(list) => self.views.list = list,
                // Keep a file that cannot be read: views go into another one.
                Err(e) => {
                    log(&format!("views: {} cannot be read: {e}", path.display()));
                    self.error = Some(format!(
                        "The saved views in {} cannot be read:\n{e}\n\nNew views are not saved to \
                         that file until it is moved away or repaired.",
                        path.display()
                    ));
                    return;
                }
            }
        }
        self.views.path = Some(path);
    }

    /// Gives a model that was saved under a new name the views too.
    pub fn copy_views(&mut self, model: &Path) {
        let path = path_for(model);
        if !self.views.list.is_empty() && !path.exists() {
            if let Err(e) = write(&path, &self.views.list) {
                log(&format!("views: cannot write {}: {e}", path.display()));
            }
        }
    }

    fn store_views(&mut self) {
        let Some(path) = &self.views.path else {
            self.status =
                "The views are not saved: see the message when the file was opened.".into();
            return;
        };
        let res = if self.views.list.is_empty() {
            // (Only the list itself is in there.)
            std::fs::remove_file(path).or_else(|e| match e.kind() {
                std::io::ErrorKind::NotFound => Ok(()),
                _ => Err(e.to_string()),
            })
        } else {
            write(path, &self.views.list)
        };
        if let Err(e) = res {
            log(&format!("views: cannot write {}: {e}", path.display()));
            self.error = Some(format!(
                "The views could not be saved to {}:\n{e}\n\nThey are kept until you close the file.",
                path.display()
            ));
        }
    }

    /// What is shown now.
    pub fn take_view(&self, name: String) -> Option<View> {
        let v = self.viewer.as_ref()?;
        let (c, space) = (v.camera(), v.space());
        let metres = |p: [f64; 3]| [0, 1, 2].map(|k| (p[k] + space.origin[k]) * space.unit);
        let along = |n: [f64; 3]| (0..3).map(|k| n[k] * space.origin[k]).sum::<f64>();
        let s = &self.sections;
        let docs = self.docs();
        let files = docs.iter().map(|d| {
            let visible = v.layer(d.key).is_none_or(|l| l.visible);
            let mut f = FileView {
                file: d.name(),
                visible,
                ..Default::default()
            };
            let Some(m) = &d.model else { return f };
            let (mut hide, mut show) = (Vec::new(), Vec::new());
            for p in 0..m.products.len() as u32 {
                // Spaces have a switch of their own.
                let space = m
                    .type_name(m.products[p as usize].rec)
                    .starts_with("IFCSPACE");
                if (space && !self.show_spaces) || v.bounds_of(d.key, p).is_none() {
                    continue;
                }
                match d.kept_from_view(p, !self.fade_rest) {
                    true => hide.push(p),
                    false => show.push(p),
                }
            }
            let guids = |l: Vec<u32>| -> Option<Vec<String>> {
                let of = |p: u32| m.products[p as usize].guid.to_string();
                Some(l.into_iter().map(of).collect())
            };
            if hide.len() > show.len() {
                f.shown = guids(show);
            } else if !hide.is_empty() {
                f.hidden = guids(hide);
            }
            f
        });
        let files = files.collect();
        let selected = self.doc.model.as_ref().and_then(|m| {
            let k = docs.iter().position(|d| d.key == self.doc.key)?;
            let mut l: Vec<u32> = self.doc.selected.iter().copied().collect();
            l.sort_unstable();
            let guids: Vec<String> = l
                .into_iter()
                .map(|p| m.products[p as usize].guid.to_string())
                .collect();
            (!guids.is_empty()).then_some((k, guids))
        });
        Some(View {
            name,
            target: metres(c.target.as_dvec3().to_array()),
            distance: c.dist as f64 * space.unit,
            yaw: c.yaw,
            pitch: c.pitch,
            parallel: c.parallel,
            section: s.on,
            planes: s
                .cuts
                .iter()
                .map(|p| CutPlane {
                    on: true,
                    normal: p.normal,
                    at: (p.pos + along(p.normal)) * space.unit,
                    flip: p.flip,
                    placed: true,
                    scissors: Some(metres(p.at)),
                })
                .collect(),
            clip: s.clip.on,
            sides: [0, 1, 2].map(|k| s.clip.sides[k].map(|x| (x + space.origin[k]) * space.unit)),
            files,
            color_by: self.doc.value_colors.as_ref().map(|c| c.0.clone()),
            file_colors: self.use_file_colors,
            fade: self.fade_others,
            spaces: self.show_spaces,
            grids: Some(v.axes_shown()),
            texts: Some(v.drawn_shown()),
            selected,
        })
    }

    pub fn show_view(&mut self, view: &View) {
        let Some(v) = self.viewer.as_mut() else {
            return;
        };
        let space = v.space();
        let back = |p: [f64; 3]| [0, 1, 2].map(|k| p[k] / space.unit - space.origin[k]);
        let mut c = v.camera();
        c.target = glam::DVec3::from(back(view.target)).as_vec3();
        c.dist = (view.distance / space.unit).max(1e-3) as f32;
        c.fov = viewer::Camera::default().fov;
        (c.yaw, c.pitch, c.parallel) = (view.yaw, view.pitch, view.parallel);
        v.set_camera(c);
        if let Some(on) = view.grids {
            v.set_axes_shown(on);
        }
        if let Some(on) = view.texts {
            v.set_drawn_shown(on);
        }
        let b = v.bounds();
        let middle = [0, 1, 2].map(|k| (b[k] as f64 + b[k + 3] as f64) / 2.0);

        self.sections.on = view.section;
        self.sections.pick_face = false;
        // (Older files also have the planes that were not used.)
        let used = |p: &&CutPlane| p.on && (view.section || p.placed);
        let cuts = view.planes.iter().filter(used).map(|p| {
            let along: f64 = (0..3).map(|k| p.normal[k] * space.origin[k]).sum();
            let s = if p.flip { -1.0 } else { 1.0 };
            let plane = viewer::Plane {
                normal: p.normal.map(|x| x * s),
                pos: (p.at / space.unit - along) * s,
            };
            cuts::Cut::new(plane, p.scissors.map_or(middle, back))
        });
        self.sections.cuts = cuts.take(cuts::MAX_CUTS).collect();
        let clip = &mut self.sections.clip;
        clip.on = view.clip;
        if view.clip {
            clip.sides = [0, 1, 2].map(|k| view.sides[k].map(|x| x / space.unit - space.origin[k]));
        }
        self.use_file_colors = view.file_colors;
        self.fade_others = view.fade;
        self.show_spaces = view.spaces;
        self.clear_marks();

        // The files by name; a single one also if it was saved under another name.
        let docs: Vec<(u64, String)> = self.docs().iter().map(|d| (d.key, d.name())).collect();
        let alone = docs.len() == 1 && view.files.len() == 1;
        let of = |name: &str| view.files.iter().position(|f| f.file == name || alone);
        let (mut missing, mut active) = (0, None);
        for (key, name) in &docs {
            let Some(k) = of(name) else { continue };
            let f = &view.files[k];
            if let Some(v) = self.viewer.as_mut() {
                v.show_layer(*key, f.visible);
            }
            if view.selected.as_ref().is_some_and(|s| s.0 == k) {
                active = Some(*key);
            }
            let Some(d) = self.doc_mut(*key) else {
                continue;
            };
            let Some(m) = d.model.clone() else { continue };
            let mut find = |l: &Vec<String>| -> HashSet<u32> {
                let found: HashSet<u32> = l.iter().filter_map(|g| m.product_by_guid(g)).collect();
                missing += l.len() - found.len().min(l.len());
                found
            };
            d.hidden_3d = f.hidden.as_ref().map(&mut find).unwrap_or_default();
            d.isolate_3d = f.shown.as_ref().map(&mut find);
            // Filters of the table would hide more.
            d.clear_filters();
            d.value_colors = None;
            d.selected.clear();
            d.focus = None;
        }
        if let Some(key) = active {
            self.activate(key);
            if let (Some(m), Some((_, l))) = (&self.doc.model, &view.selected) {
                self.doc.selected = l.iter().filter_map(|g| m.product_by_guid(g)).collect();
                self.doc.focus = self.doc.selected.iter().min().copied();
            }
        }
        if let Some(field) = view.color_by.clone() {
            self.color_by(field);
        }
        self.touch_3d();
        self.status = format!("View “{}”.", view.name);
        let absent = view.files.len() > docs.len();
        if absent {
            self.status += " Some files of this view are not open.";
        } else if missing > 0 {
            let n = fmt_n(missing);
            self.status += &format!(" {n} of its elements are not in the model any more.");
        }
    }

    /// Colours the elements by the values of a field, in the background.
    fn color_by(&mut self, field: String) {
        let Some(m) = self.doc.model.clone() else {
            return;
        };
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        let (key, edits) = (self.doc.key, self.doc.edits.clone());
        std::thread::spawn(move || {
            let v = ifc_core::query::values(&m, &Field::parse(&field), &edits);
            tx.send(Msg::Colors(key, field.clone(), value_colors(&field, &v)))
                .ok();
            ctx.request_repaint();
        });
    }

    pub fn views_window(&mut self, ctx: &egui::Context) {
        if !self.views.open {
            return;
        }
        enum Do {
            Show(usize),
            Save,
            Update(usize),
            Rename(usize),
            Named,
            Up(usize),
            Delete(usize),
        }
        let mut action = None;
        let mut open = true;
        let ready = self.viewer.as_ref().is_some_and(|v| !v.layers.is_empty());
        let views = &mut self.views;
        egui::Window::new("Saved views")
            .open(&mut open)
            .default_width(260.0)
            .default_pos([322.0, 160.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let hint = format!("View {}", views.list.len() + 1);
                    let edit = egui::TextEdit::singleline(&mut views.name)
                        .hint_text(hint)
                        .desired_width(150.0);
                    let r = ui.add(edit);
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let save = ui
                        .add_enabled(ready, egui::Button::new("Save view"))
                        .on_hover_text(
                            "Keep the camera, sections, colours, and what is hidden and selected",
                        );
                    if save.clicked() || (enter && ready) {
                        action = Some(Do::Save);
                    }
                });
                ui.separator();
                if views.list.is_empty() {
                    ui.weak("No views yet.");
                }
                let area = egui::ScrollArea::vertical().max_height(420.0);
                area.show(ui, |ui| {
                    for (k, v) in views.list.iter().enumerate() {
                        if let Some((_, text)) = views.renaming.as_mut().filter(|r| r.0 == k) {
                            let r = ui.text_edit_singleline(text);
                            if r.lost_focus() {
                                action = Some(Do::Named);
                            } else {
                                r.request_focus();
                            }
                            continue;
                        }
                        ui.horizontal(|ui| {
                            let layout = egui::Layout::right_to_left(egui::Align::Center);
                            ui.with_layout(layout, |ui| {
                                ui.menu_button("…", |ui| {
                                    if ui.button("Replace by what is shown now").clicked() {
                                        action = Some(Do::Update(k));
                                    }
                                    if ui.button("Rename").clicked() {
                                        action = Some(Do::Rename(k));
                                    }
                                    let up = egui::Button::new("Move up");
                                    if ui.add_enabled(k > 0, up).clicked() {
                                        action = Some(Do::Up(k));
                                    }
                                    if ui.button("Delete").clicked() {
                                        action = Some(Do::Delete(k));
                                    }
                                });
                                let layout = egui::Layout::left_to_right(egui::Align::Center)
                                    .with_main_justify(true);
                                ui.with_layout(layout, |ui| {
                                    let on = views.current == Some(k);
                                    let b = egui::Button::selectable(on, &v.name).truncate();
                                    if ui.add_enabled(ready, b).clicked() {
                                        action = Some(Do::Show(k));
                                    }
                                });
                            });
                        });
                    }
                });
                if let Some(p) = views.path.as_ref().filter(|_| !views.list.is_empty()) {
                    let name = p.file_name().unwrap_or_default().to_string_lossy();
                    ui.weak(format!("Kept in {name}, next to the model."));
                }
            });
        self.views.open = open;
        let store = match action {
            None => false,
            Some(Do::Show(k)) => {
                let view = self.views.list[k].clone();
                self.show_view(&view);
                self.views.current = Some(k);
                false
            }
            Some(Do::Save) => {
                let mut name = self.views.name.trim().to_string();
                if name.is_empty() {
                    name = format!("View {}", self.views.list.len() + 1);
                }
                if let Some(v) = self.take_view(name) {
                    self.views.list.push(v);
                    self.views.current = Some(self.views.list.len() - 1);
                    self.views.name.clear();
                }
                true
            }
            Some(Do::Update(k)) => {
                let name = self.views.list[k].name.clone();
                if let Some(v) = self.take_view(name) {
                    self.views.list[k] = v;
                    self.views.current = Some(k);
                }
                true
            }
            Some(Do::Rename(k)) => {
                self.views.renaming = Some((k, self.views.list[k].name.clone()));
                false
            }
            Some(Do::Named) => match self.views.renaming.take() {
                Some((k, name)) if !name.trim().is_empty() => {
                    self.views.list[k].name = name.trim().to_string();
                    true
                }
                _ => false,
            },
            Some(Do::Up(k)) => {
                self.views.list.swap(k, k - 1);
                self.views.current = None;
                true
            }
            Some(Do::Delete(k)) => {
                self.views.list.remove(k);
                self.views.current = None;
                self.views.renaming = None;
                true
            }
        };
        if store {
            self.store_views();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn views_are_kept() {
        let view = View {
            name: "Été 1".into(),
            target: [123456.789, -5.25, 3.0],
            distance: 12.5,
            section: true,
            planes: vec![CutPlane {
                on: true,
                normal: [0.0, 0.0, 1.0],
                at: 2.75,
                ..Default::default()
            }],
            files: vec![FileView {
                file: "a.ifc".into(),
                visible: true,
                hidden: Some(vec!["3Cnd9seUnAlApJa3Bk_4Tr".into()]),
                shown: None,
            }],
            color_by: Some("Pset.Status".into()),
            selected: Some((0, vec!["x".into()])),
            ..Default::default()
        };
        let model = std::env::temp_dir().join(format!("views-{}.ifc", std::process::id()));
        let path = path_for(&model);
        write(&path, std::slice::from_ref(&view)).unwrap();
        assert_eq!(read(&path).unwrap(), [view]);
        // Files of other versions, with less or more in them.
        std::fs::write(&path, r#"[{"name": "Old", "later": 1}]"#).unwrap();
        assert_eq!(read(&path).unwrap()[0].name, "Old");
        std::fs::write(&path, "no views").unwrap();
        assert!(read(&path).is_err());
        std::fs::remove_file(&path).unwrap();
    }
}
