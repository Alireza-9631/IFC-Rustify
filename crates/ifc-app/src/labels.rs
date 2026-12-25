//! Labels in the 3D view: data of the elements, written on them.

use super::*;
use glam::{DVec3, Vec3};
use ifc_core::query::{self, Values};
use viewer::Elem;

/// A text on an element.
pub struct Label {
    pub elem: Elem,
    /// In the coordinates of the view.
    pub at: Vec3,
    pub text: String,
    /// Selected ones come first when there is no room for all.
    pub selected: bool,
}

/// What the labels say, and which there are.
#[derive(Clone, PartialEq, Debug)]
pub struct Labels {
    pub on: bool,
    /// One line for each; empty: no second line.
    pub fields: [String; 2],
    pub only_selected: bool,
    /// The same text only once in an assembly.
    pub once: bool,
    pub size: f32,
}

/// As it is written in a session.
#[derive(serde::Serialize, serde::Deserialize, Clone, PartialEq, Debug)]
pub struct Saved(bool, [String; 2], bool, bool, f32);

impl Labels {
    pub fn save(&self) -> Saved {
        let f = self.fields.clone();
        Saved(self.on, f, self.only_selected, self.once, self.size)
    }

    pub fn restore(&mut self, s: &Saved) {
        *self = Labels {
            on: s.0,
            fields: s.1.clone(),
            only_selected: s.2,
            once: s.3,
            size: s.4.clamp(8.0, 28.0),
        };
    }
}

impl Default for Labels {
    fn default() -> Self {
        Labels {
            on: false,
            fields: ["Name".into(), String::new()],
            only_selected: false,
            once: true,
            size: 12.0,
        }
    }
}

/// The texts for the elements of a file, for a state of its edits.
pub struct Texts {
    generation: u64,
    fields: [String; 2],
    /// None: still being read.
    values: Option<Arc<Vec<Values>>>,
}

/// More would only be a mess.
const MOST: usize = 1200;

/// What the label of an element says.
pub fn text_of(values: &[Values], p: u32) -> Option<String> {
    let mut out = String::new();
    for v in values {
        let Some(t) = v.texts.get(*v.of.get(p as usize)? as usize) else {
            continue;
        };
        if !t.is_empty() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.extend(t.chars().take(60));
        }
    }
    (!out.is_empty()).then_some(out)
}

impl Doc {
    pub fn texts(&self) -> Option<Arc<Vec<Values>>> {
        self.labels.as_ref()?.values.clone()
    }
}

/// Where a text goes that must not cover others; None: no room.
pub fn place(
    taken: &mut Vec<egui::Rect>,
    grid: &mut HashMap<(i32, i32), Vec<u32>>,
    r: egui::Rect,
) -> bool {
    const CELL: f32 = 80.0;
    let cells = |r: egui::Rect| {
        let at = |v: f32| (v / CELL).floor() as i32;
        let (x0, x1, y0, y1) = (at(r.min.x), at(r.max.x), at(r.min.y), at(r.max.y));
        (x0..=x1).flat_map(move |x| (y0..=y1).map(move |y| (x, y)))
    };
    let hit = |k: &u32| taken[*k as usize].intersects(r);
    if cells(r).any(|c| grid.get(&c).is_some_and(|l| l.iter().any(hit))) {
        return false;
    }
    for c in cells(r) {
        grid.entry(c).or_default().push(taken.len() as u32);
    }
    taken.push(r);
    true
}

impl App {
    /// Reads the texts of all open files, if they are missing.
    pub fn load_labels(&mut self) {
        let fields = self.labels.fields.clone();
        for d in std::iter::once(&mut self.doc).chain(&mut self.others) {
            let Some(m) = d.model.clone() else { continue };
            let known = d.labels.as_ref();
            if known.is_some_and(|t| t.generation == d.generation && t.fields == fields) {
                continue;
            }
            // The old texts stay until the new ones are there.
            let old = d.labels.take().filter(|t| t.fields == fields);
            d.labels = Some(Texts {
                generation: d.generation,
                fields: fields.clone(),
                values: old.and_then(|t| t.values),
            });
            let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
            let (key, generation, edits) = (d.key, d.generation, d.edits.clone());
            let fields = fields.clone();
            std::thread::spawn(move || {
                let used = fields.iter().filter(|f| !f.is_empty());
                let v = used.map(|f| query::values(&m, &Field::parse(f), &edits));
                let v = v.collect();
                tx.send(Msg::Labels(key, generation, fields, v)).ok();
                ctx.request_repaint();
            });
        }
    }

    pub fn labels_ready(&mut self, key: u64, generation: u64, fields: [String; 2], v: Vec<Values>) {
        if let Some(t) = self.doc_mut(key).and_then(|d| d.labels.as_mut()) {
            if t.generation == generation && t.fields == fields {
                t.values = Some(Arc::new(v));
                self.labels_seen = None;
            }
        }
    }

    /// Puts labels on what is visible, as soon as the view rests.
    pub fn update_labels(&mut self) {
        if !self.labels.on {
            if let Some(v) = &mut self.viewer {
                v.labels.clear();
            }
            self.labels_seen = None;
            return;
        }
        self.load_labels();
        let Some(v) = &self.viewer else { return };
        let now = (v.drawings(), self.labels.clone());
        if self.labels_seen.as_ref() == Some(&now) {
            return;
        }
        if !v.resting(&self.ctx) {
            return;
        }
        let mut best: HashMap<(u64, u32, String), usize> = HashMap::new();
        let mut list: Vec<(usize, Label)> = Vec::new();
        // What is seen has a size of a few pixels at least.
        let mut hint = "Everything is too small here: zoom in to see labels.";
        for (elem, at, size) in v.visible_places() {
            let (key, p) = elem;
            let d = if key == self.doc.key {
                &self.doc
            } else {
                let Some(d) = self.others.iter().find(|d| d.key == key) else {
                    continue;
                };
                d
            };
            let selected = d.selected.contains(&p);
            if self.labels.only_selected && !selected {
                if hint.starts_with('E') {
                    hint = "No selected element can be seen.";
                }
                continue;
            }
            let Some(texts) = d.texts() else {
                hint = "Reading…";
                continue;
            };
            let Some(text) = text_of(&texts, p) else {
                hint = "Nothing to show: choose another property.";
                continue;
            };
            let label = Label {
                elem,
                at,
                text,
                selected,
            };
            let top = d.model.as_ref().and_then(|m| m.assemblies().top(p));
            if let Some(top) = top.filter(|_| self.labels.once) {
                // The largest part has it.
                let id = (key, top, label.text.clone());
                if let Some(&k) = best.get(&id) {
                    let old: &(usize, Label) = &list[k];
                    if (selected, size) > (old.1.selected, old.0) {
                        list[k] = (size, label);
                    }
                    continue;
                }
                best.insert(id, list.len());
            }
            list.push((size, label));
        }
        list.sort_by_key(|(size, l)| (!l.selected, std::cmp::Reverse(*size), l.elem));
        list.truncate(MOST);
        if let Some(v) = &mut self.viewer {
            v.labels = list.into_iter().map(|l| l.1).collect();
            v.label_size = self.labels.size;
        }
        self.labels_hint = hint;
        self.labels_seen = Some(now);
        self.ctx.request_repaint();
    }

    pub fn labels_bar(&mut self, ui: &mut egui::Ui) {
        if !self.labels.on {
            return;
        }
        self.load_find_names();
        let names = self.doc.find_names.clone().unwrap_or_default();
        let phase = self.phase_field();
        let l = &mut self.labels;
        ui.horizontal_wrapped(|ui| {
            if tool_title(ui, icons::LABEL, "Labels") {
                l.on = false;
            }
            for (k, title) in ["Label:", "2nd line:"].into_iter().enumerate() {
                ui.label(title);
                let f = &mut l.fields[k];
                let now = match f.as_str() {
                    "" => "nothing".to_string(),
                    f => explore::short(explore::field_title(f)),
                };
                egui::ComboBox::from_id_salt(title)
                    .selected_text(now)
                    .show_ui(ui, |ui| {
                        if k == 1 {
                            ui.selectable_value(f, String::new(), "nothing");
                        }
                        let usual = [
                            "Name",
                            "Tag",
                            "Description",
                            "ObjectType",
                            "Class",
                            "Material",
                        ];
                        for c in usual
                            .into_iter()
                            .chain(phase.as_deref())
                            .chain([groups::GROUP, ifc_core::groups::STATUS_FIELD])
                        {
                            ui.selectable_value(f, c.to_string(), explore::field_title(c));
                        }
                    });
                ui.push_id(k, |ui| {
                    if let Some(c) = lists::field_menu(ui, "More…", &names, false) {
                        *f = c;
                    }
                });
            }
            ui.separator();
            ui.checkbox(&mut l.only_selected, "Only selected");
            ui.checkbox(&mut l.once, "Once per assembly")
                .on_hover_text("The same text only on the largest part of an assembly");
            ui.separator();
            if ui.button("A−").on_hover_text("Smaller").clicked() {
                l.size = (l.size - 1.0).max(8.0);
            }
            if ui.button("A+").on_hover_text("Larger").clicked() {
                l.size = (l.size + 1.0).min(28.0);
            }
            let n = self.viewer.as_ref().map_or(0, |v| v.labels.len());
            if n == MOST {
                ui.weak("Zoom in to see more labels.");
            } else if n == 0 {
                ui.weak(self.labels_hint);
            }
        });
    }
}

/// The point on the ray through a place in the picture that is as deep as `p`.
pub fn on_ray(from: DVec3, dir: DVec3, forward: DVec3, p: DVec3) -> DVec3 {
    from + dir * ((p - from).dot(forward) / dir.dot(forward))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_do_not_overlap() {
        let (mut taken, mut grid) = (Vec::new(), HashMap::new());
        let r =
            |x: f32, y: f32| egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(100.0, 20.0));
        assert!(place(&mut taken, &mut grid, r(0.0, 0.0)));
        assert!(!place(&mut taken, &mut grid, r(90.0, 10.0)));
        assert!(place(&mut taken, &mut grid, r(110.0, 0.0)));
        assert!(place(&mut taken, &mut grid, r(0.0, 25.0)));
        assert!(!place(&mut taken, &mut grid, r(-50.0, 30.0)));
    }

    #[test]
    fn a_point_as_deep_as_another() {
        let p = on_ray(
            DVec3::ZERO,
            DVec3::new(1.0, 0.0, 1.0),
            DVec3::Z,
            DVec3::new(9.0, 9.0, 5.0),
        );
        assert_eq!(p, DVec3::new(5.0, 0.0, 5.0));
    }
}
