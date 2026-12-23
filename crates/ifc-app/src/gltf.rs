//! The 3D view as a glTF file for other programs.

use super::*;
use ifc_core::gltf::{self, Part};

#[derive(Clone, Copy, PartialEq)]
enum What {
    Shown,
    Selected,
    All,
}

pub struct Dialog {
    what: What,
    go: bool,
}

impl App {
    pub fn open_gltf(&mut self) {
        let selected = self.docs().iter().any(|d| !d.selected.is_empty());
        self.gltf = Some(Dialog {
            what: if selected {
                What::Selected
            } else {
                What::Shown
            },
            go: false,
        });
    }

    pub fn gltf_dialog(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        let Some(mut d) = self.gltf.take() else {
            return;
        };
        if d.go {
            self.write_gltf(frame, d.what);
            return;
        }
        let n: usize = self.docs().iter().map(|d| d.selected.len()).sum();
        let mut stay = true;
        let shown = egui::Modal::new(egui::Id::unique("gltf")).show(ctx, |ui| {
            ui.set_width(360.0);
            ui.heading("3D file for other programs");
            ui.label(
                "A glTF file (.glb) opens in PowerPoint, Blender, game engines, web pages and VR \
                 headsets. It has the shapes, colours, names and tags, but no properties.",
            );
            ui.add_space(6.0);
            ui.radio_value(&mut d.what, What::Shown, "What is shown now");
            ui.add_enabled_ui(n > 0, |ui| {
                let text = format!("Only the {} selected", fmt_n(n));
                ui.radio_value(&mut d.what, What::Selected, text);
            });
            ui.radio_value(&mut d.what, What::All, "Everything");
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                d.go = ui.button("Save as…").clicked();
                stay = !ui.button("Cancel").clicked();
            });
        });
        if d.go || stay && !shown.should_close() {
            self.gltf = Some(d);
        }
    }

    fn write_gltf(&mut self, frame: &eframe::Frame, what: What) {
        let (Some(v), Some(m)) = (&self.viewer, self.doc.model.clone()) else {
            return;
        };
        let mut parts = Vec::new();
        for d in self.docs() {
            let (Some(m), Some(l)) = (d.model.clone(), v.layer(d.key)) else {
                continue;
            };
            if what == What::Shown && !l.visible {
                continue;
            }
            let state = d.state_3d.iter().enumerate();
            let colors: Vec<Option<u32>> = state
                .map(|(i, s)| {
                    let there = match what {
                        What::Shown => s & viewer::HIDDEN == 0,
                        What::Selected => d.selected.contains(&(i as u32)),
                        What::All => !hidden(&d.user_deleted, None, m.products[i].rec),
                    };
                    let clear = match s >> 26 {
                        0 => 0,
                        // Faded.
                        1 => 215,
                        t => t * 4,
                    };
                    there.then_some(s & 0xffffff | clear << 24)
                })
                .collect();
            parts.push((m, l.scene.geometry.clone(), l.place(), colors));
        }
        let space = v.space();
        let mut dialog = rfd::FileDialog::new()
            .set_parent(frame)
            .set_title("Save 3D file as")
            .add_filter("glTF 3D file", &["glb"])
            .set_file_name(format!("{}.glb", tools::stem(&m)));
        if let Some(dir) = m.path.parent() {
            dialog = dialog.set_directory(dir);
        }
        let Some(mut path) = dialog.save_file() else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension("glb");
        }
        self.work(
            "Writing the 3D file",
            move |f| {
                let parts = parts.iter().map(|(m, g, place, colors)| Part {
                    model: m,
                    geometry: g,
                    place: *place,
                    colors: colors.clone(),
                });
                let parts: Vec<Part> = parts.collect();
                let n = gltf::write(&path, &parts, space.unit, space.origin, f)?;
                Ok(format!(
                    "Saved {} elements, {:.1} MB: {}",
                    fmt_n(n.elements),
                    n.bytes as f64 / 1e6,
                    path.display()
                ))
            },
            |res| {
                Msg::Do(Box::new(move |app: &mut App| {
                    app.busy = None;
                    match res {
                        Ok(s) => app.status = s,
                        Err(e) => app.error = Some(format!("The 3D file was not saved:\n{e}")),
                    }
                }))
            },
        );
    }
}
