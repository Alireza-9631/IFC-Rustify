//! Selecting elements that have the same data as one element; people choose which data.

use crate::explore::{field_title, short};
use crate::*;
use ifc_core::query::{self, Field};

/// Where the last choices are kept.
const FILE: &str = "similar.json";
/// So many of them are in the menu.
const KEPT: usize = 5;

/// The file, its state and the element that the values belong to.
type Source = (u64, u64, u32);

/// The window.
#[derive(Default)]
pub struct Dialog {
    of: Option<Source>,
    /// None: still being read.
    data: Option<Vec<(Field, String)>>,
    ticked: Vec<Field>,
    search: String,
}

/// The fields by name, as in "Name and Length".
pub fn title(fields: &[Field]) -> String {
    let name = |f: &Field| match f {
        Field::Class | Field::Any | Field::Changed | Field::Attr(_) => f.text().to_lowercase(),
        _ if f.text() == ifc_core::groups::STATUS_FIELD => field_title(&f.text()).to_lowercase(),
        Field::Prop { name, .. } => name.clone(),
    };
    let names: Vec<String> = fields.iter().map(name).collect();
    match names.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, more)) => format!("{} and {last}", more.join(", ")),
        None => String::new(),
    }
}

pub fn load() -> Vec<Vec<Field>> {
    let text = setting_path(FILE).and_then(|p| std::fs::read_to_string(p).ok());
    let all: Option<Vec<Vec<Field>>> = text.and_then(|t| serde_json::from_str(&t).ok());
    let mut all = all.unwrap_or_default();
    all.retain(|c| !c.is_empty());
    all.truncate(KEPT);
    all
}

fn store(all: &[Vec<Field>]) {
    let Some(path) = setting_path(FILE) else {
        return;
    };
    let text = serde_json::to_string(all).unwrap_or_default();
    let res = std::fs::create_dir_all(path.parent().unwrap_or(&path))
        .and_then(|_| std::fs::write(&path, text));
    if let Err(e) = res {
        log(&format!("could not save the choice of similar data: {e}"));
    }
}

/// Puts a choice first. The same one in another order counts as the same.
fn remember(all: &mut Vec<Vec<Field>>, new: &[Field]) {
    let same = |c: &Vec<Field>| c.len() == new.len() && c.iter().all(|f| new.contains(f));
    all.retain(|c| !same(c));
    all.insert(0, new.to_vec());
    all.truncate(KEPT);
}

impl App {
    /// Opens the window, with the last choice ticked.
    pub fn choose_similar(&mut self) {
        self.similar_dialog = Some(Dialog {
            ticked: self.similar.first().cloned().unwrap_or_default(),
            ..Default::default()
        });
    }

    pub fn similar_window(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.similar_dialog.take() else {
            return;
        };
        let Some(m) = self.doc.model.clone() else {
            return;
        };
        let now = self
            .doc
            .focus
            .map(|p| (self.doc.key, self.doc.generation, p));
        if d.of != now {
            // Another element was clicked, or its data changed.
            d.of = now;
            d.data = None;
            if let Some(source) = now {
                self.read_similar(source);
            }
        }
        let (mut open, mut go) = (true, false);
        egui::Window::new("Select similar")
            .open(&mut open)
            .default_pos([320.0, 160.0])
            .default_size([430.0, 460.0])
            .show(ctx, |ui| {
                let Some((.., p)) = now else {
                    ui.label("Click an element first, in 3D or in the table.");
                    return;
                };
                let class = m.class_name(m.products[p as usize].class);
                let name = self.display_attr(&m, p, "Name");
                ui.strong(format!("{}  {}", explore::plain_class(class), short(&name)));
                ui.label("Tick what must be the same:");
                let Some(data) = &d.data else {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Reading its data…");
                    });
                    return;
                };
                ui.add(
                    egui::TextEdit::singleline(&mut d.search)
                        .hint_text("Find a property or value")
                        .desired_width(f32::INFINITY),
                );
                let chosen: Vec<Field> = data
                    .iter()
                    .filter(|(f, _)| d.ticked.contains(f))
                    .map(|(f, _)| f.clone())
                    .collect();
                egui::Panel::bottom("similar_do").show(ui, |ui| {
                    ui.add_space(4.0);
                    let text = match chosen.is_empty() {
                        true => "Nothing ticked yet.".to_string(),
                        false => format!("Same {}", title(&chosen)),
                    };
                    ui.add(egui::Label::new(text).truncate());
                    ui.horizontal(|ui| {
                        let can = !chosen.is_empty() && self.busy.is_none();
                        let button = egui::Button::new("Select all like this");
                        go = ui.add_enabled(can, button).clicked();
                        if !chosen.is_empty() && ui.button("Untick all").clicked() {
                            d.ticked.clear();
                        }
                    });
                    ui.weak("Your last choices stay in the menu Select similar.");
                });
                let words = d.search.trim().to_lowercase();
                let fits = |f: &Field, v: &str| {
                    f.text().to_lowercase().contains(&words) || v.to_lowercase().contains(&words)
                };
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let mut set = None;
                        let mut any = false;
                        for (f, value) in data.iter().filter(|(f, v)| fits(f, v)) {
                            any = true;
                            let (group, name) = match f {
                                Field::Prop { pset, name } => {
                                    (pset.as_deref().unwrap_or("Other properties"), name.clone())
                                }
                                f => ("", f.text()),
                            };
                            if set != Some(group) {
                                if !group.is_empty() {
                                    ui.add_space(6.0);
                                    ui.strong(group);
                                }
                                set = Some(group);
                            }
                            let mut on = d.ticked.contains(f);
                            let line = format!("{name}:  {}", short(value));
                            let r = ui.checkbox(&mut on, line).on_hover_text(value);
                            if r.changed() {
                                match on {
                                    true => d.ticked.push(f.clone()),
                                    false => d.ticked.retain(|t| t != f),
                                }
                            }
                        }
                        if !any {
                            ui.weak("Nothing found.");
                        }
                    });
                if go {
                    d.ticked = chosen;
                }
            });
        if go {
            remember(&mut self.similar, &d.ticked);
            store(&self.similar);
            self.select_similar(d.ticked);
        } else if open {
            self.similar_dialog = Some(d);
        }
    }

    /// Reads the data of the element in the background.
    fn read_similar(&self, source: Source) {
        let Some(m) = self.doc.model.clone() else {
            return;
        };
        let edits = self.doc.edits.clone();
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let mut data = query::data_of(&m, source.2, &edits);
            // (No other element has the same.)
            data.retain(|(f, _)| f.text() != "GlobalId");
            let done = move |app: &mut App| {
                if let Some(d) = app.similar_dialog.as_mut() {
                    if d.of == Some(source) {
                        d.data = Some(data);
                    }
                }
            };
            tx.send(Msg::Do(Box::new(done))).ok();
            ctx.request_repaint();
        });
    }

    /// Selects all elements with the same values as the one shown on the right.
    pub fn select_similar(&mut self, fields: Vec<Field>) {
        let (Some(m), Some(p)) = (self.doc.model.clone(), self.doc.focus) else {
            return;
        };
        if self.busy.is_some() {
            return;
        }
        // Of what is shown now, if the element is.
        self.find_in_shown =
            self.doc.filtering(self.mode) && self.doc.filtered.binary_search(&p).is_ok();
        self.busy = Some(("Searching".into(), 0.5));
        let (tx, ctx, key) = (self.tx.clone(), self.ctx.clone(), self.doc.key);
        let edits = self.doc.edits.clone();
        let whole = self.whole;
        std::thread::spawn(move || {
            let msg = match query::similar(&m, p, &fields, &edits) {
                Ok((mut hits, values)) => {
                    let words = fields.iter().zip(&values);
                    let words = words.map(|(f, v)| format!("{} = {v}", f.text()));
                    let mut text = words.collect::<Vec<_>>().join(" and ");
                    if whole {
                        text += ", with their assemblies";
                        let a = m.assemblies();
                        let found = (0..hits.len() as u32).filter(|&p| hits[p as usize]);
                        for p in found.collect::<Vec<_>>() {
                            // (The first one found takes all.)
                            for &q in a.with(p) {
                                hits[q as usize] = true;
                            }
                        }
                    }
                    Msg::Found(key, FindAction::Select, text, hits)
                }
                Err(f) => Msg::Note(format!("This element has no {}.", f.text())),
            };
            tx.send(msg).ok();
            ctx.request_repaint();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(l: &[&str]) -> Vec<Field> {
        l.iter().map(|f| Field::parse(f)).collect()
    }

    #[test]
    fn titles() {
        assert_eq!(title(&fields(&["Class"])), "class");
        let l = fields(&["Name", "Set.Profile", "Set.Length"]);
        assert_eq!(title(&l), "name, Profile and Length");
    }

    #[test]
    fn last_choices_first() {
        let mut all = Vec::new();
        for k in 0..KEPT + 2 {
            remember(&mut all, &fields(&[&format!("A.{k}"), "Name"]));
        }
        assert_eq!(all.len(), KEPT);
        assert_eq!(all[0], fields(&["A.6", "Name"]));
        // In another order.
        remember(&mut all, &fields(&["Name", "A.4"]));
        assert_eq!(all.len(), KEPT);
        assert_eq!(all[0], fields(&["Name", "A.4"]));
        // Also with a point in the name of the set.
        let f = Field::Prop {
            pset: Some("My.Set".into()),
            name: "A.B".into(),
        };
        let text = serde_json::to_string(&f).unwrap();
        assert_eq!(serde_json::from_str::<Field>(&text).unwrap(), f);
    }
}
