//! Moving, turning and copying the selected elements.

use crate::*;
use glam::DVec3;
use ifc_core::place;
use std::hash::{BuildHasher, Hasher, RandomState};

/// The window.
#[derive(Clone, Copy)]
pub struct Dialog {
    /// In metres, along the axes of the 3D view.
    by: [f64; 3],
    copies: usize,
    turn: bool,
    degrees: f64,
    /// Around the last measured point instead of the middle.
    measured: bool,
    /// X, Y or Z.
    axis: usize,
}

/// What to do with the selected elements.
enum Go {
    Move,
    Copy,
    Turn,
}

impl Default for Dialog {
    fn default() -> Self {
        Dialog {
            by: [0.0; 3],
            copies: 1,
            turn: false,
            degrees: 90.0,
            measured: false,
            axis: 2,
        }
    }
}

/// How many are changed, as in "6 element(s) with 12 parts".
fn with_parts(targets: &[u32], chosen: &[u32]) -> String {
    let chosen: HashSet<u32> = chosen.iter().copied().collect();
    let picked = targets.iter().filter(|r| chosen.contains(r)).count();
    let mut what = format!("{} element(s)", fmt_n(picked));
    if targets.len() > picked {
        what += &format!(" with {} parts", fmt_n(targets.len() - picked));
    }
    what
}

/// The window for turning. True: do it.
fn turn_part(ui: &mut egui::Ui, d: &mut Dialog, start: bool, ready: bool, n: usize) -> bool {
    ui.horizontal(|ui| {
        ui.label("Angle:");
        ui.add(
            egui::DragValue::new(&mut d.degrees)
                .speed(1.0)
                .max_decimals(4)
                .suffix("°"),
        );
        for x in [90.0, -90.0, 180.0] {
            if ui.button(format!("{x}°")).clicked() {
                d.degrees = x;
            }
        }
    });
    ui.weak(match d.axis {
        2 => "Seen from above: more than 0 turns to the left, less than 0 to the right.",
        _ => "More than 0 turns to the left, seen against the direction of the axis.",
    });
    ui.add_space(4.0);
    ui.label("Around:");
    ui.radio_value(&mut d.measured, false, "The middle of what is selected");
    let hint = "First click Measure above the 3D view, and click the point to turn around";
    let r = egui::RadioButton::new(
        d.measured && start,
        "The first point of the last measurement",
    );
    let r = ui.add_enabled(start, r);
    if r.on_hover_text(hint).on_disabled_hover_text(hint).clicked() {
        d.measured = true;
    }
    ui.horizontal(|ui| {
        ui.label("Axis:");
        for (k, text) in [(2, "Upright (Z)"), (0, "X"), (1, "Y")] {
            ui.radio_value(&mut d.axis, k, text);
        }
    });
    ui.separator();
    let can = ready && n > 0 && d.degrees % 360.0 != 0.0;
    let text = format!("Turn {} selected", fmt_n(n));
    let go = ui.add_enabled(can, egui::Button::new(text)).clicked();
    ui.weak(match (n, ready) {
        (0, _) => "Select what to turn first.",
        (_, false) => "The 3D view is not ready yet.",
        _ => "Parts, openings, and the doors and windows in them go along.",
    });
    go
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
        let start = v.and_then(|v| Some(v.measures.last()?.start()));
        let (mut open, mut go) = (true, None);
        egui::Window::new("Move, turn or copy")
            .open(&mut open)
            .resizable(false)
            .default_pos([320.0, 200.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut d.turn, false, "Move or copy");
                    ui.selectable_value(&mut d.turn, true, "Turn");
                });
                ui.separator();
                if d.turn {
                    if turn_part(ui, &mut d, start.is_some(), ready, n) {
                        go = Some(Go::Turn);
                    }
                    return;
                }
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
                        go = Some(Go::Move);
                    }
                    ui.separator();
                    let text = match d.copies {
                        1 => "Make a copy".to_string(),
                        k => format!("Make {k} copies"),
                    };
                    if ui.add_enabled(can, egui::Button::new(text)).clicked() {
                        go = Some(Go::Copy);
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
        match go {
            Some(Go::Move) => self.place_selected(d.by, 0),
            Some(Go::Copy) => self.place_selected(d.by, d.copies),
            Some(Go::Turn) => self.turn_selected(d, start.filter(|_| d.measured)),
            None => {}
        }
    }

    /// Turns the selected elements around a point of the view (none: their middle).
    fn turn_selected(&mut self, d: Dialog, at: Option<[f64; 3]>) {
        let Some(m) = self.doc.model.clone() else {
            return;
        };
        let middle = |b: [f32; 6]| [0, 1, 2].map(|k| (b[k] as f64 + b[k + 3] as f64) * 0.5);
        let at = at.or_else(|| self.selection_bounds().map(middle));
        let layer = self.viewer.as_ref().and_then(|v| v.layer(self.doc.key));
        let (Some(at), Some(l)) = (at, layer) else {
            self.status = "The selected elements have no shape to turn around its middle.".into();
            return;
        };
        let axis = [DVec3::X, DVec3::Y, DVec3::Z][d.axis];
        let axis = l.place().inverse().transform_vector3(axis).normalize();
        let at = l.in_file(at.into()).to_array();
        let chosen = self.doc.selected.iter();
        let chosen: Vec<u32> = chosen.map(|&p| m.products[p as usize].rec).collect();
        let mut targets = place::family(&m, &chosen);
        targets.retain(|&r| !self.is_hidden(r));
        if targets.is_empty() {
            self.status = "The selected elements have no place of their own to change.".into();
            return;
        }
        self.status = format!(
            "Turned {} by {}°. Nothing is written until you save. Ctrl+Z to undo.",
            with_parts(&targets, &chosen),
            d.degrees
        );
        self.doc.edits.push(Edit::Turn {
            targets,
            at,
            axis: axis.to_array(),
            degrees: d.degrees,
        });
        self.edits_changed();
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
        let what = with_parts(&targets, &chosen);
        let undo = "Nothing is written until you save. Ctrl+Z to undo.";
        if copies == 0 {
            self.status = format!("Moved {what}. {undo}");
            self.doc.edits.push(Edit::Move { targets, by });
            self.edits_changed();
        } else {
            let times = match copies {
                1 => String::new(),
                n => format!(" {n} times"),
            };
            let start = self.doc.edits.len();
            let first = m.products.len() as u32;
            let mut all = self.doc.edits.clone();
            all.extend((1..=copies).map(|k| Edit::Copy {
                targets: targets.clone(),
                by: by.map(|x| x * k as f64),
                seed: RandomState::new().build_hasher().finish(),
            }));
            let chosen = self.doc.selected.clone();
            self.regrow("Copying", m, all, Some(start), move |app, all| {
                let Some(all) = app.grown(all) else { return };
                let count = all.len() - start;
                app.doc.edits = all;
                let text = format!("copying {what}{times}");
                app.doc.batches.push((start, count, text));
                // Go on with the new ones.
                if let Some(m) = &app.doc.model {
                    let new = first..m.products.len() as u32;
                    let of = |p: &u32| m.origin(*p).is_some_and(|o| chosen.contains(&o.from));
                    app.doc.selected = new.filter(of).collect();
                    app.doc.focus = app.doc.selected.iter().min().copied();
                    app.doc.part = None;
                }
                app.status = format!("Copied {what}{times}. The copies are selected now. {undo}");
                app.edits_changed();
            });
        }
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
        let new = regrow::shown(&m, &d.edits);
        if new == d.placed {
            return;
        }
        d.placed = new.clone();
        d.places += 1;
        let turn = d.places;
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let scene = regrow::scene(&device, source, &m, &new.0);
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
