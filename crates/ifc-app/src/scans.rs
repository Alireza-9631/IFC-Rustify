//! Point clouds together with the model: opening, placing and showing them.

use super::*;
use clouds::{Look, Paint};
use ifc_core::cloud;

/// More points than this are thinned out: 320 MB on the graphics card.
const MOST: usize = 20_000_000;
/// Places and looks of so many clouds are remembered.
const KEPT: usize = 200;
const LOOKS: &str = "clouds.json";

pub fn is_cloud(path: &Path) -> bool {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase());
    ext.is_some_and(|e| cloud::ENDINGS.contains(&e.as_str()))
}

fn looks() -> Vec<Look> {
    let text = setting_path(LOOKS).and_then(|p| std::fs::read_to_string(p).ok());
    text.and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn remember(look: &Look) {
    let mut all = looks();
    all.retain(|l| l.path != look.path);
    all.insert(0, look.clone());
    all.truncate(KEPT);
    let Some(path) = setting_path(LOOKS) else {
        return;
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).ok();
    }
    let text = serde_json::to_string(&all).unwrap_or_default();
    if let Err(e) = std::fs::write(&path, text) {
        log(&format!("clouds: cannot write {}: {e}", path.display()));
    }
}

impl App {
    pub fn add_cloud(&mut self, path: PathBuf) {
        let shapes = self.viewer.as_ref().is_some_and(|v| !v.layers.is_empty());
        if !shapes {
            self.error = Some(
                "Open the IFC model first, then add the point cloud: it is shown together with \
                 the model."
                    .into(),
            );
            return;
        }
        let path = std::path::absolute(&path).unwrap_or(path);
        let open = self.viewer.iter().flat_map(|v| v.scans());
        if open.map(|s| &s.look.path).any(|p| *p == path) {
            self.status = "This point cloud is open already.".into();
            return;
        }
        let from = path.clone();
        let model = self.doc.model.clone();
        self.work(
            "Reading the point cloud",
            move |f| {
                let c = cloud::read(&from, MOST, f)?;
                Ok((c, model.and_then(|m| m.map_position())))
            },
            |res| {
                Msg::Do(Box::new(move |app: &mut App| {
                    app.busy = None;
                    match res {
                        Ok((c, world)) => app.show_cloud(path, c, world),
                        Err(e) => {
                            app.error = Some(format!("{}\ncannot be opened: {e}", path.display()));
                        }
                    }
                }))
            },
        );
    }

    fn show_cloud(&mut self, path: PathBuf, c: cloud::Cloud, world: Option<viewer::Position>) {
        let key = self.number();
        let (shown, total) = (c.points.len(), c.total);
        let known = looks().into_iter().find(|l| l.path == path);
        let fresh = known.is_none();
        let mut look = known.unwrap_or(Look {
            path,
            ..Default::default()
        });
        let Some(v) = &mut self.viewer else { return };
        v.add_scan(key, c, look.clone());
        if fresh && v.scan_far(key) {
            // Scans are often in the coordinates of the map; some models tell where they are there.
            // (In metres or in the unit of the model: files do not always say which.)
            let old = look.clone();
            for scale in [1.0, v.space().unit] {
                let Some(p) = world else { break };
                (look.at, look.turn) = (p.at.map(|x| x * scale), p.turn);
                v.set_look(key, look.clone());
                if !v.scan_far(key) {
                    break;
                }
                look = old.clone();
                v.set_look(key, old.clone());
            }
        }
        self.status = match shown as u64 == total {
            true => format!("Point cloud with {} points.", fmt_n(shown)),
            false => format!(
                "Point cloud: {} of {} points are shown.",
                fmt_n(shown),
                fmt_n(total as usize)
            ),
        };
        if v.scan_far(key) {
            self.status += " It is far from the model: use Place… in the list on the left.";
        } else if fresh {
            v.fit(v.bounds());
        }
        self.sections.extend(v.bounds());
    }

    pub fn has_clouds(&self) -> bool {
        self.viewer.iter().any(|v| !v.scans().is_empty())
    }

    /// The open point clouds, in the left panel.
    pub fn cloud_list(&mut self, ui: &mut egui::Ui) {
        let Some(v) = &mut self.viewer else { return };
        ui.heading("Point clouds");
        let moved = moving(v);
        let mut close = None;
        let mut used = false;
        let keys: Vec<u64> = v.scans().iter().map(|s| s.key).collect();
        for key in keys {
            let far = v.scan_far(key);
            let Some(s) = v.scans().iter().find(|s| s.key == key) else {
                continue;
            };
            let (mut on, mut look, paint) = (s.visible, s.look.clone(), s.paint());
            let (color, light) = (s.cloud.has_color, s.cloud.has_light);
            let name = s.look.path.file_name().unwrap_or_default();
            let name = name.to_string_lossy().into_owned();
            let points = fmt_n(s.cloud.points.len());
            ui.push_id(key, |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .checkbox(&mut on, "")
                        .on_hover_text("Show in 3D")
                        .changed()
                    {
                        v.show_scan(key, on);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("x").on_hover_text("Close").clicked() {
                            close = Some(key);
                        }
                        stay_menu(ui, "Place…", |ui| {
                            used |= place(ui, v, key, &mut look, moved);
                        });
                        let r = stay_menu(ui, "Look", |ui| {
                            for (p, text, there) in [
                                (Paint::Color, "Colours", color),
                                (Paint::Light, "Brightness (intensity)", light),
                                (Paint::Height, "By height", true),
                                (Paint::Plain, "One colour", true),
                            ] {
                                ui.add_enabled_ui(there, |ui| {
                                    if ui.radio(paint == p, text).clicked() {
                                        look.paint = p;
                                    }
                                });
                            }
                            ui.separator();
                            ui.label("Size of the points");
                            ui.add(egui::Slider::new(&mut look.size, 1.0..=8.0));
                        });
                        r.on_hover_text("Colours and size of the points");
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let l = egui::Label::new(&name).truncate();
                            ui.add(l).on_hover_text(format!("{name}\n{points} points"));
                        });
                    });
                });
                if far {
                    ui.horizontal_wrapped(|ui| {
                        ui.weak("Far from the model.");
                        if ui.button("Put it on the model").clicked() {
                            put(v, key, &mut look);
                        }
                    });
                }
            });
            let old = v.scans().iter().find(|s| s.key == key).map(|s| &s.look);
            if old.is_some_and(|l| *l != look) {
                v.set_look(key, look.clone());
                remember(&look);
                self.sections.extend(v.bounds());
            }
        }
        if used {
            // It is zero now.
            v.measures.pop();
        }
        if let Some(key) = close {
            v.remove_scan(key);
        }
    }
}

/// A menu to try several things in: it closes with a click beside it.
fn stay_menu(ui: &mut egui::Ui, text: &str, f: impl FnOnce(&mut egui::Ui)) -> egui::Response {
    use egui::containers::menu::{MenuButton, MenuConfig};
    let config = MenuConfig::new();
    let config = config.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    MenuButton::new(text).config(config).ui(ui, f).0
}

/// The middle of its base onto that of the model.
fn put(v: &viewer::Viewer, key: u64, look: &mut Look) {
    if let Some(d) = v.scan_way(key) {
        for (x, d) in look.at.iter_mut().zip(d) {
            *x = ((*x + d) * 1e3).round() / 1e3;
        }
    }
}

/// From a point of a scan to one of the model, as measured last (metres).
fn moving(v: &viewer::Viewer) -> Option<[f64; 3]> {
    let m = v.measures.last().filter(|m| m.place.is_none())?;
    let scan = |t: &viewer::Target| t.name == viewer::SCAN_POINT;
    let (a, b) = match (scan(&m.a), scan(&m.b)) {
        (true, false) => (m.a.feature.at, m.b.feature.at),
        (false, true) => (m.b.feature.at, m.a.feature.at),
        _ => return None,
    };
    let point = |t: &viewer::Target| matches!(t.feature.shape, ifc_core::measure::Shape::Point(_));
    let unit = v.space().unit;
    (point(&m.a) && point(&m.b)).then(|| [0, 1, 2].map(|k| (b[k] - a[k]) * unit))
}

/// Where the cloud is. Returns true if it was moved as measured.
fn place(
    ui: &mut egui::Ui,
    v: &viewer::Viewer,
    key: u64,
    look: &mut Look,
    moved: Option<[f64; 3]>,
) -> bool {
    ui.set_min_width(270.0);
    egui::Grid::new("place").num_columns(4).show(ui, |ui| {
        ui.label("");
        for x in ["X", "Y", "Z"] {
            ui.strong(x);
        }
        ui.end_row();
        ui.label("Move (m)");
        for x in &mut look.at {
            ui.add(egui::DragValue::new(x).speed(0.02).max_decimals(4));
        }
        ui.end_row();
        ui.label("Turn (°)");
        for x in &mut look.turn {
            ui.add(egui::DragValue::new(x).speed(0.2).max_decimals(4));
        }
        ui.end_row();
    });
    ui.horizontal(|ui| {
        ui.label("Unit of the file");
        for (text, unit) in [("m", 1.0), ("mm", 0.001), ("ft", 0.3048)] {
            ui.selectable_value(&mut look.unit, unit, text);
        }
    });
    ui.separator();
    if ui
        .button("Put it on the model")
        .on_hover_text("The middle of its base on that of the model")
        .clicked()
    {
        put(v, key, look);
    }
    let r = ui.add_enabled(moved.is_some(), egui::Button::new("Move as measured"));
    let hint =
        "First measure from a point of the scan to the point of the model where it should be";
    let used = r.on_hover_text(hint).on_disabled_hover_text(hint).clicked();
    if used {
        for (x, d) in look.at.iter_mut().zip(moved.unwrap_or_default()) {
            *x += d;
        }
    }
    if ui.button("As in the file").clicked() {
        (look.at, look.turn, look.unit) = ([0.0; 3], [0.0; 3], 1.0);
    }
    used
}
