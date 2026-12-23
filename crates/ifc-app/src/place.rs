//! Moving and copying the selected elements.

use crate::viewer::GpuScene;
use crate::*;
use glam::DVec3;
use ifc_core::place;

/// The window.
#[derive(Clone, Copy)]
pub struct Dialog {
    /// In metres, along the axes of the 3D view.
    by: [f64; 3],
    copies: usize,
}

impl Default for Dialog {
    fn default() -> Self {
        Dialog {
            by: [0.0; 3],
            copies: 1,
        }
    }
}

impl App {
    pub fn place_window(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.place_dialog else {
            return;
        };
        let v = self.viewer.as_ref();
        let measured = v.and_then(|v| v.measures.last()?.way(v.space()));
        let n = self.doc.selected.len();
        let ready = self.way([0.0; 3]).is_some();
        let (mut open, mut go) = (true, None);
        egui::Window::new("Move or copy")
            .open(&mut open)
            .resizable(false)
            .default_pos([320.0, 200.0])
            .show(ctx, |ui| {
                ui.label("How far, in metres:");
                ui.horizontal(|ui| {
                    for (x, axis) in d.by.iter_mut().zip(["X", "Y", "Z (up)"]) {
                        ui.strong(axis);
                        ui.add(egui::DragValue::new(x).speed(0.01).max_decimals(4));
                    }
                });
                let hint = "First click Measure above the 3D view, and measure from a point of \
                            the element to the point where it should go";
                let button = egui::Button::new("As measured");
                let r = ui.add_enabled(measured.is_some(), button);
                if r.on_hover_text(hint).on_disabled_hover_text(hint).clicked() {
                    // (To a hundredth of a millimetre.)
                    let round = |x: f64| (x * 1e5).round() / 1e5;
                    d.by = measured.unwrap_or_default().map(round);
                }
                if measured.is_none() {
                    ui.weak("Or measure from a point of the element to where it should go.");
                }
                ui.separator();
                let can = ready && n > 0 && d.by != [0.0; 3];
                ui.horizontal(|ui| {
                    let text = format!("Move {} selected", fmt_n(n));
                    if ui.add_enabled(can, egui::Button::new(text)).clicked() {
                        go = Some(0);
                    }
                    ui.separator();
                    let text = match d.copies {
                        1 => "Make a copy".to_string(),
                        k => format!("Make {k} copies"),
                    };
                    if ui.add_enabled(can, egui::Button::new(text)).clicked() {
                        go = Some(d.copies);
                    }
                    ui.add(egui::DragValue::new(&mut d.copies).range(1..=100))
                        .on_hover_text("How many copies, each this far from the one before");
                });
                if n == 0 {
                    ui.weak("Select what to move first.");
                } else if !ready {
                    ui.weak("The 3D view is not ready yet.");
                } else {
                    ui.weak("Parts, openings, and the doors and windows in them go along.");
                }
            });
        self.place_dialog = open.then_some(d);
        if let Some(copies) = go {
            self.place_selected(d.by, copies);
        }
    }

    /// Metres along the axes of the view, in the unit and along the axes of the file.
    fn way(&self, by: [f64; 3]) -> Option<[f64; 3]> {
        let v = self.viewer.as_ref()?;
        let back = v.layer(self.doc.key)?.place().inverse();
        let by = back.transform_vector3(DVec3::from(by) / v.space().unit);
        Some(by.to_array())
    }

    /// Moves the selected elements, or makes copies.
    fn place_selected(&mut self, by: [f64; 3], copies: usize) {
        let (Some(m), Some(by)) = (self.doc.model.clone(), self.way(by)) else {
            return;
        };
        let chosen = self.doc.selected.iter();
        let chosen: Vec<u32> = chosen.map(|&p| m.products[p as usize].rec).collect();
        let mut targets = match copies {
            0 => place::family(&m, &chosen),
            _ => place::family_to_copy(&m, &chosen),
        };
        targets.retain(|&r| !self.is_hidden(r));
        if targets.is_empty() {
            self.status = "The selected elements have no place of their own to change.".into();
            return;
        }
        let picked = targets.iter().filter(|r| chosen.contains(r)).count();
        let mut what = format!("{} element(s)", fmt_n(picked));
        if targets.len() > picked {
            what += &format!(" with {} parts", fmt_n(targets.len() - picked));
        }
        let undo = "Nothing is written until you save. Ctrl+Z to undo.";
        if copies == 0 {
            self.status = format!("Moved {what}. {undo}");
            self.doc.edits.push(Edit::Move { targets, by });
        } else {
            let times = match copies {
                1 => String::new(),
                n => format!(" {n} times"),
            };
            self.status = format!(
                "Copied {what}{times}. {undo} Until you save and open the new file, a copy has \
                 the colour and data of the original, and is selected with it."
            );
            let start = self.doc.edits.len();
            self.doc.edits.extend((1..=copies).map(|k| Edit::Copy {
                targets: targets.clone(),
                by: by.map(|x| x * k as f64),
            }));
            let text = format!("copying {what}{times}");
            self.doc.batches.push((start, copies, text));
        }
        self.edits_changed();
    }

    /// Shows the elements of a file where they are after the changes.
    pub fn show_places(&mut self, key: u64) {
        let Some(v) = &self.viewer else { return };
        let device = v.device();
        let Some(source) = v.layer(key).map(|l| l.scene.source()) else {
            return;
        };
        let Some(d) = self.doc_mut(key) else { return };
        let Some(m) = d.model.clone() else { return };
        let new = place::placed(&d.edits);
        if new == d.placed {
            return;
        }
        d.placed = new.clone();
        d.places += 1;
        let turn = d.places;
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let of = |(r, by): (u32, DVec3)| Some((*m.product_of.get(&r)?, by.to_array()));
            let mut moved: Vec<_> = new.moved.into_iter().filter_map(of).collect();
            moved.sort_unstable_by_key(|x| x.0);
            let copies: Vec<_> = new.copies.into_iter().flatten().filter_map(of).collect();
            let scene = GpuScene::placed(&device, source, &moved, &copies);
            let done = move |app: &mut App| {
                let current = app.doc_mut(key).filter(|d| d.places == turn);
                let Some(state) = current.map(|d| d.state_3d.clone()) else {
                    return;
                };
                if let Some(v) = &mut app.viewer {
                    v.replace_scene(key, scene);
                    v.set_state(key, &state);
                }
            };
            tx.send(Msg::Do(Box::new(done))).ok();
            ctx.request_repaint();
        });
    }
}
