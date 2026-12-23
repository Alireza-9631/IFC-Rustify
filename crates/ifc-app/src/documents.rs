//! Files and web pages that belong to elements: attach, open, take off.

use super::*;
use ifc_core::documents::{self, Document, Place};

/// What to do with documents.
#[derive(Clone, Copy, PartialEq)]
pub enum Paper {
    /// Choose files for the selected elements.
    Files,
    /// Ask for a web address.
    Web,
    Attach(usize),
    Detach(usize),
}

#[derive(Default)]
pub struct Papers {
    ask_files: bool,
    /// A document whose file is somewhere else now.
    ask_place: Option<usize>,
    web: Option<(String, bool)>,
}

/// The menu to attach documents to elements.
pub fn document_menu(ui: &mut egui::Ui, info: &groups::MenuInfo) -> Option<Act> {
    let mut act = None;
    ui.set_min_width(180.0);
    if ui.button("Attach files…").clicked() {
        act = Some(Paper::Files);
    }
    if ui.button("Attach a web page…").clicked() {
        act = Some(Paper::Web);
    }
    let name = |k: usize| explore::short(&info.papers[k]);
    if !info.papers.is_empty() {
        ui.separator();
        ui.weak("Attach this one too");
        egui::ScrollArea::vertical()
            .max_height(260.0)
            .show(ui, |ui| {
                for k in 0..info.papers.len() {
                    ui.push_id(k, |ui| {
                        if ui.button(name(k)).clicked() {
                            act = Some(Paper::Attach(k));
                        }
                    });
                }
            });
    }
    if !info.own_papers.is_empty() {
        ui.separator();
        ui.weak("Take off");
        for &k in info.own_papers.iter().take(12) {
            ui.push_id(("off", k), |ui| {
                if ui.button(name(k)).clicked() {
                    act = Some(Paper::Detach(k));
                }
            });
        }
    }
    if act.is_some() {
        ui.close();
    }
    act.map(Act::Paper)
}

impl Doc {
    /// The documents with all changes.
    pub fn papers(&self) -> Arc<Vec<Document>> {
        let Some(m) = &self.model else {
            return Default::default();
        };
        documents::edited(&self.edits).unwrap_or_else(|| {
            let base = self
                .papers_base
                .get_or_init(|| Arc::new(documents::read(m)));
            base.clone()
        })
    }

    /// Those that an element has.
    pub fn papers_of(&self, p: u32) -> Vec<usize> {
        let all = self.papers();
        let all = all.iter().enumerate();
        all.filter(|(_, d)| d.has(p)).map(|(k, _)| k).collect()
    }
}

impl App {
    pub fn paper(&mut self, what: Paper) {
        match what {
            Paper::Files => self.papers.ask_files = true,
            Paper::Web => self.papers.web = Some((String::new(), true)),
            Paper::Attach(k) => self.change_paper(k, true),
            Paper::Detach(k) => self.change_paper(k, false),
        }
    }

    fn edit_papers(&mut self, what: String, f: impl FnOnce(&mut Vec<Document>)) {
        let old = self.doc.papers();
        let mut new = (*old).clone();
        f(&mut new);
        if new == *old {
            return;
        }
        let at = self.doc.edits.len();
        self.doc.edits.push(Edit::Documents(Arc::new(new)));
        self.doc.batches.push((at, 1, what));
        self.edits_changed();
    }

    fn change_paper(&mut self, k: usize, add: bool) {
        let Some(m) = self.doc.model.clone() else {
            return;
        };
        let chosen: Vec<u32> = self.doc.selected.iter().copied().collect();
        let Some(name) = self.doc.papers().get(k).map(|d| d.name.clone()) else {
            return;
        };
        let what = match add {
            true => format!("attaching {name}"),
            false => format!("taking off {name}"),
        };
        let mut n = 0;
        self.edit_papers(what, |all| {
            n = all[k].change(&m, &chosen, add);
            // Nothing has it any more.
            if !add && all[k].elements.is_empty() {
                all.remove(k);
            }
        });
        self.status = match add {
            true => format!("{name}: attached to {} element(s).", fmt_n(n)),
            false => format!("{name}: taken off {} element(s).", fmt_n(n)),
        };
    }

    /// Attaches documents to the selected elements. (Name, location)
    fn attach(&mut self, list: Vec<(String, String)>) {
        let Some(m) = self.doc.model.clone() else {
            return;
        };
        let chosen: Vec<u32> = self.doc.selected.iter().copied().collect();
        if chosen.is_empty() || list.is_empty() {
            return;
        }
        let what = match list.as_slice() {
            [(name, _)] => name.clone(),
            l => format!("{} documents", l.len()),
        };
        self.edit_papers(format!("attaching {what}"), |all| {
            for (name, at) in &list {
                // The same one is there once, for all its elements.
                let k = all.iter().position(|d| d.location == *at);
                let k = k.unwrap_or_else(|| {
                    all.push(Document::new(name, at));
                    all.len() - 1
                });
                all[k].change(&m, &chosen, true);
            }
        });
        let n = fmt_n(chosen.len());
        self.status = format!("{what}: attached to {n} element(s). Save as… keeps it in the file.");
    }

    /// The documents of the shown element.
    pub fn papers_list(&mut self, ui: &mut egui::Ui, p: u32) {
        let own = self.doc.papers_of(p);
        if own.is_empty() {
            return;
        }
        let all = self.doc.papers();
        let (mut open, mut off) = (None, None);
        ui.weak("Documents:");
        for k in own.into_iter().take(30) {
            let d = &all[k];
            ui.horizontal(|ui| {
                let r = ui.link(explore::short(&d.name));
                if r.on_hover_text(format!("Open {}", d.location)).clicked() {
                    open = Some(k);
                }
                let x = ui.small_button("x");
                if x.on_hover_text("Take it off the selected elements")
                    .clicked()
                {
                    off = Some(k);
                }
            });
        }
        if let Some(k) = off {
            self.change_paper(k, false);
        } else if let Some(k) = open {
            self.open_paper(k);
        }
    }

    fn open_paper(&mut self, k: usize) {
        let all = self.doc.papers();
        let (Some(m), Some(d)) = (self.doc.model.clone(), all.get(k)) else {
            return;
        };
        match documents::place(&m, &d.location) {
            None if d.location.is_empty() => {
                self.error = Some(format!(
                    "The model does not say where {} is. Only its name is there.",
                    d.name
                ));
            }
            None => self.error = Some(format!("This cannot be opened:\n{}", d.location)),
            Some(Place::Web(url)) => match opener::open(&url) {
                Ok(()) => self.status = format!("Opened {url} in the browser."),
                Err(e) => self.error = Some(format!("{url}\ncannot be opened: {e}")),
            },
            Some(Place::File(path)) if !path.exists() => {
                self.status = format!("Not found: {}. Choose where it is now.", path.display());
                self.papers.ask_place = Some(k);
            }
            // A model from someone else must not be able to start a program.
            Some(Place::File(path)) if path.is_file() && documents::is_program(&path) => {
                self.status = format!("{} may be a program: here is its folder.", d.name);
                show_in_folder(&path);
            }
            Some(Place::File(path)) => match opener::open(&path) {
                Ok(()) => self.status = format!("Opened {}.", path.display()),
                Err(e) => {
                    self.error = Some(format!("{}\ncannot be opened: {e}", path.display()));
                }
            },
        }
    }

    pub fn papers_dialogs(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        let files = std::mem::take(&mut self.papers.ask_files);
        let place = self.papers.ask_place.take();
        if let (true, Some(m)) = (files || place.is_some(), self.doc.model.clone()) {
            let mut dialog = rfd::FileDialog::new().set_parent(frame);
            if let Some(dir) = m.path.parent() {
                dialog = dialog.set_directory(dir);
            }
            let name = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().into();
            if let Some(k) = place {
                let old = self.doc.papers().get(k).map(|d| d.name.clone());
                let title = format!("Where is {}?", old.unwrap_or_default());
                if let Some(path) = dialog.set_title(title).pick_file() {
                    let at = documents::location_of(&m, &path);
                    let name: String = name(&path);
                    self.status = format!("{name} is linked again: click it to open it.");
                    self.edit_papers(format!("the new place of {name}"), |all| {
                        if let Some(d) = all.get_mut(k) {
                            d.location = at;
                        }
                    });
                }
            } else if let Some(l) = dialog.set_title("Attach files").pick_files() {
                let l = l.iter().map(|p| (name(p), documents::location_of(&m, p)));
                self.attach(l.collect());
            }
        }
        let Some((mut url, fresh)) = self.papers.web.take() else {
            return;
        };
        let (mut go, mut stay) = (false, true);
        let shown = egui::Modal::new(egui::Id::unique("web page")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading("Attach a web page");
            let n = self.doc.selected.len();
            ui.weak(format!("To {} selected element(s)", fmt_n(n)));
            ui.add_space(4.0);
            let edit = egui::TextEdit::singleline(&mut url).hint_text("https://…");
            let r = ui.add(edit.desired_width(f32::INFINITY));
            if fresh {
                r.request_focus();
            }
            ui.add_space(6.0);
            let good = url.trim().contains('.') && !url.trim().contains(' ');
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.horizontal(|ui| {
                go = ui.add_enabled(good, egui::Button::new("Attach")).clicked() || enter && good;
                stay = !ui.button("Cancel").clicked();
            });
        });
        if go {
            let url = url.trim();
            let url = match url.contains("://") {
                true => url.to_string(),
                false => format!("https://{url}"),
            };
            let short = url.split_once("://").map_or(url.as_str(), |x| x.1);
            self.attach(vec![(short.trim_end_matches('/').to_string(), url.clone())]);
        } else if stay && !shown.should_close() {
            self.papers.web = Some((url, false));
        }
    }
}
