//! Named groups of elements, and their status.

use super::*;
use ifc_core::groups::{self, Group, STATUS, STATUSES, STATUS_FIELD};

/// The field that sorts by group.
pub const GROUP: &str = "Group";

/// What the small window for a name is for.
#[derive(Clone, Copy, PartialEq)]
pub enum Naming {
    /// A new group of the selected elements.
    New,
    /// Another name for this group.
    Rename(usize),
    /// A status of one's own.
    Status,
}

pub struct NameDialog {
    what: Naming,
    name: String,
    fresh: bool,
}

/// What the menus of elements need to know.
#[derive(Clone, Default)]
pub struct MenuInfo {
    pub phase: Option<String>,
    pub whole: Option<Act>,
    /// All groups.
    pub groups: Arc<Vec<String>>,
    /// Those that the element is in.
    pub own: Vec<usize>,
    /// Names of all documents, and those of the element.
    pub papers: Arc<Vec<String>>,
    pub own_papers: Vec<usize>,
    /// More than the usual ones.
    pub statuses: Vec<String>,
    /// What had to be the same the last times.
    pub similar: Vec<Vec<ifc_core::query::Field>>,
}

/// Colour of a value of a field; `k`: its place in the list.
pub fn color_of(field: &str, text: &str, k: usize) -> u32 {
    let usual = STATUSES.iter().find(|s| s.0.eq_ignore_ascii_case(text));
    match usual.filter(|_| field == STATUS_FIELD) {
        Some((_, rgb)) => ifc_core::color::pack(*rgb, 0.0),
        None => value_color(k),
    }
}

/// Where a status comes in the list: as it happens, then those of one's own.
pub fn rank(text: Option<&String>) -> usize {
    let n = STATUSES.len();
    text.map_or(n + 1, |t| {
        STATUSES
            .iter()
            .position(|s| s.0.eq_ignore_ascii_case(t))
            .unwrap_or(n)
    })
}

/// The menu to give elements a status.
pub fn status_menu(ui: &mut egui::Ui, more: &[String]) -> Option<Act> {
    let mut act = None;
    ui.set_min_width(150.0);
    let usual = STATUSES.iter().map(|s| s.0);
    for (k, t) in usual.chain(more.iter().map(String::as_str)).enumerate() {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
            let c = color_of(STATUS_FIELD, t, k);
            ui.painter().rect_filled(r, 3.0, tools::color32(c));
            if ui.button(t).clicked() {
                act = Some(Act::Status(Some(t.to_string())));
            }
        });
    }
    ui.separator();
    if ui.button("Other…").clicked() {
        act = Some(Act::Name(Naming::Status));
    }
    if ui.button("No status").clicked() {
        act = Some(Act::Status(None));
    }
    if act.is_some() {
        ui.close();
    }
    act
}

/// The menu to put elements into groups.
pub fn join_menu(ui: &mut egui::Ui, info: &MenuInfo) -> Option<Act> {
    let mut act = None;
    ui.set_min_width(180.0);
    if ui.button("New group…").clicked() {
        act = Some(Act::Name(Naming::New));
    }
    if !info.groups.is_empty() {
        ui.separator();
        ui.weak("Add to");
        egui::ScrollArea::vertical()
            .max_height(260.0)
            .show(ui, |ui| {
                for (k, t) in info.groups.iter().enumerate() {
                    if ui.button(explore::short(t)).clicked() {
                        act = Some(Act::Join(k));
                    }
                }
            });
    }
    if !info.own.is_empty() {
        ui.separator();
        ui.weak("Take out of");
        // (A separate scope: the same names are above.)
        ui.push_id("out", |ui| {
            for &k in info.own.iter().take(12) {
                if ui.button(explore::short(&info.groups[k])).clicked() {
                    act = Some(Act::Leave(k));
                }
            }
        });
    }
    if act.is_some() {
        ui.close();
    }
    act
}

impl Doc {
    /// The groups with all changes.
    pub fn groups(&self) -> Arc<Vec<Group>> {
        let Some(m) = &self.model else {
            return Default::default();
        };
        groups::edited(&self.edits).unwrap_or_else(|| {
            let base = self.groups_base.get_or_init(|| Arc::new(groups::read(m)));
            base.clone()
        })
    }

    /// Their names, each one different.
    fn group_titles(&mut self) -> Arc<Vec<String>> {
        match &self.group_titles {
            Some((g, t)) if *g == self.generation => t.clone(),
            _ => {
                let t = Arc::new(groups::titles(&self.groups()));
                self.group_titles = Some((self.generation, t.clone()));
                t
            }
        }
    }

    pub fn group_named(&mut self, title: &str) -> Option<usize> {
        self.group_titles().iter().position(|t| t == title)
    }

    /// The groups that an element is in.
    fn groups_of(&self, p: u32) -> Vec<usize> {
        let all = self.groups();
        let all = all.iter().enumerate();
        all.filter(|(_, g)| g.has(p)).map(|(k, _)| k).collect()
    }

    /// Statuses in this file that are not the usual ones.
    fn own_statuses(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut add = |t: &str| {
            let usual = STATUSES.iter().any(|s| s.0.eq_ignore_ascii_case(t));
            if !usual && !t.is_empty() && !out.iter().any(|o| o == t) && out.len() < 12 {
                out.push(t.to_string());
            }
        };
        for e in &self.edits {
            if let Edit::AddProp {
                pset, name, prop, ..
            } = e
            {
                if (pset.as_str(), name.as_str()) == STATUS {
                    add(prop.text());
                }
            }
        }
        let list = self.explore.list.as_ref();
        for t in list
            .filter(|l| l.field == STATUS_FIELD)
            .iter()
            .flat_map(|l| &l.data.texts)
        {
            add(t);
        }
        out
    }
}

impl App {
    pub fn menu_info(&mut self) -> MenuInfo {
        let focus = self.doc.focus;
        MenuInfo {
            phase: self.phase_field(),
            whole: self.whole_item(),
            groups: self.doc.group_titles(),
            own: focus.map_or(Vec::new(), |f| self.doc.groups_of(f)),
            papers: Arc::new(self.doc.papers().iter().map(|d| d.name.clone()).collect()),
            own_papers: focus.map_or(Vec::new(), |f| self.doc.papers_of(f)),
            statuses: self.doc.own_statuses(),
            similar: self.similar.clone(),
        }
    }

    /// Changes the groups, as one edit that can be undone.
    fn edit_groups(&mut self, what: String, f: impl FnOnce(&mut Vec<Group>)) {
        let old = self.doc.groups();
        let mut new = (*old).clone();
        f(&mut new);
        if new == *old {
            return;
        }
        let at = self.doc.edits.len();
        self.doc.edits.push(Edit::Groups(Arc::new(new)));
        self.doc.batches.push((at, 1, what));
        self.edits_changed();
    }

    /// Puts the selected elements into a group or takes them out.
    pub fn change_group(&mut self, k: usize, add: bool) {
        let Some(m) = self.doc.model.clone() else {
            return;
        };
        let chosen: Vec<u32> = self.doc.selected.iter().copied().collect();
        let Some(name) = self.doc.group_titles().get(k).cloned() else {
            return;
        };
        if chosen.is_empty() {
            self.status = "Select elements first.".into();
            return;
        }
        let what = match add {
            true => format!("adding to {name}"),
            false => format!("taking out of {name}"),
        };
        let mut n = 0;
        self.edit_groups(what, |g| n = g[k].change(&m, &chosen, add));
        self.status = match (n, add) {
            (0, true) => format!("They are in {name} already."),
            (0, false) => format!("None of them is in {name}."),
            (_, true) => format!("{} element(s) added to {name}.", fmt_n(n)),
            (_, false) => format!("{} element(s) taken out of {name}.", fmt_n(n)),
        };
    }

    pub fn delete_group(&mut self, k: usize) {
        let Some(name) = self.doc.group_titles().get(k).cloned() else {
            return;
        };
        self.edit_groups(format!("deleting the group {name}"), |g| {
            g.remove(k);
        });
        self.status = format!("Group {name} deleted. Its elements stay. Ctrl+Z to undo.");
    }

    pub fn select_group(&mut self, k: usize) {
        let Some(m) = self.doc.model.clone() else {
            return;
        };
        let all = self.doc.groups();
        let Some(g) = all.get(k) else { return };
        let there = |p: &&u32| !self.is_hidden(m.products[**p as usize].rec);
        self.doc.selected = g.elements.iter().filter(there).copied().collect();
        self.reveal_selection();
        let n = fmt_n(self.doc.selected.len());
        self.status = format!("{n} element(s) selected.");
    }

    pub fn set_status(&mut self, status: Option<&str>) {
        let Some(m) = self.doc.model.clone() else {
            return;
        };
        let chosen = self.doc.selected.iter().copied();
        let mut recs: Vec<u32> = chosen
            .filter(|&p| groups::can_join(&m, p))
            .map(|p| m.products[p as usize].rec)
            .collect();
        recs.sort_unstable();
        if recs.is_empty() {
            self.status = "Select elements first.".into();
            return;
        }
        let n = fmt_n(recs.len());
        let (edit, what) = match status {
            None => {
                let e = Edit::set_prop(&m, recs, STATUS.0, STATUS.1, None);
                (e, "taking the status away".to_string())
            }
            Some(s) => {
                let Ok(p) = ifc_core::NewProp::parse("IfcLabel", s.trim()) else {
                    return;
                };
                let e = Edit::add_prop(recs, STATUS.0, STATUS.1, p);
                (e, format!("the status {}", s.trim()))
            }
        };
        let at = self.doc.edits.len();
        self.doc.edits.push(edit);
        self.doc.batches.push((at, 1, what));
        self.edits_changed();
        self.status = match status {
            None => format!("{n} element(s) have no status now."),
            Some(s) => format!("{n} element(s): {}.", s.trim()),
        };
        if self.doc.explore.field != STATUS_FIELD {
            self.status += " Organise by Status shows it in colours.";
        }
    }

    pub fn ask_name(&mut self, what: Naming) {
        if what != Naming::Status && self.doc.model.is_none() {
            return;
        }
        let name = match what {
            Naming::Rename(k) => {
                let all = self.doc.groups();
                all.get(k).map_or(String::new(), |g| g.name.clone())
            }
            _ => String::new(),
        };
        self.name_dialog = Some(NameDialog {
            what,
            name,
            fresh: true,
        });
    }

    pub fn name_window(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.name_dialog.take() else {
            return;
        };
        let n = self.doc.selected.len();
        let titles = self.doc.group_titles();
        let (mut go, mut stay) = (false, true);
        let shown = egui::Modal::new(egui::Id::unique("name of a group")).show(ctx, |ui| {
            ui.set_width(300.0);
            let (title, about) = match d.what {
                Naming::New => (
                    "New group",
                    format!("With {} selected element(s)", fmt_n(n)),
                ),
                Naming::Rename(_) => ("Rename the group", String::new()),
                Naming::Status => ("Other status", format!("For {} element(s)", fmt_n(n))),
            };
            ui.heading(title);
            if !about.is_empty() {
                ui.weak(about);
            }
            ui.add_space(4.0);
            let hint = match d.what {
                Naming::Status => "For example: Painted",
                _ => "For example: Lot 1",
            };
            let edit = egui::TextEdit::singleline(&mut d.name).hint_text(hint);
            let r = ui.add(edit.desired_width(f32::INFINITY));
            if std::mem::take(&mut d.fresh) {
                r.request_focus();
            }
            let name = d.name.trim();
            let own = match d.what {
                Naming::Rename(k) => Some(k),
                _ => None,
            };
            let taken = d.what != Naming::Status
                && (0..titles.len()).any(|k| Some(k) != own && titles[k] == name);
            if taken {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "There is a group with this name.",
                );
            }
            ui.add_space(6.0);
            let good = !name.is_empty() && !taken;
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.horizontal(|ui| {
                let text = match d.what {
                    Naming::New => "Create",
                    Naming::Rename(_) => "Rename",
                    Naming::Status => "Set",
                };
                go = ui.add_enabled(good, egui::Button::new(text)).clicked() || (enter && good);
                stay = !ui.button("Cancel").clicked();
            });
        });
        if go {
            self.named(d.what, d.name.trim());
        } else if stay && !shown.should_close() {
            self.name_dialog = Some(d);
        }
    }

    fn named(&mut self, what: Naming, name: &str) {
        match what {
            Naming::Status => self.set_status(Some(name)),
            Naming::Rename(k) => {
                self.edit_groups(format!("renaming to {name}"), |g| {
                    if let Some(g) = g.get_mut(k) {
                        g.name = name.to_string();
                    }
                });
                self.status = format!("The group is called {name} now.");
            }
            Naming::New => {
                let Some(m) = self.doc.model.clone() else {
                    return;
                };
                let chosen: Vec<u32> = self.doc.selected.iter().copied().collect();
                let mut g = Group::new(name);
                let n = g.change(&m, &chosen, true);
                self.edit_groups(format!("the new group {name}"), |all| all.push(g));
                self.status = format!("Group {name} with {} element(s).", fmt_n(n));
                if self.doc.explore.field != GROUP {
                    self.status += " Organise by Groups to find it again.";
                }
            }
        }
    }

    /// Above the list of groups.
    pub fn groups_bar(&mut self, ui: &mut egui::Ui) {
        let any = !self.doc.selected.is_empty();
        let b = ui
            .add_enabled(
                any,
                egui::Button::new((icons::icon(icons::ADD), "New group…")),
            )
            .on_hover_text("A group of the selected elements, saved in the file")
            .on_disabled_hover_text("First select the elements for it");
        if b.clicked() {
            self.ask_name(Naming::New);
        }
        if self.doc.group_titles().is_empty() {
            ui.weak("There are no groups yet. Select elements, then click New group.");
        }
    }

    /// Status and groups of the shown element.
    pub fn standing(&mut self, ui: &mut egui::Ui, m: &Model, p: u32) {
        let rec = m.products[p as usize].rec;
        let sets = self.doc.focus_psets.as_ref().filter(|x| x.0 == rec);
        let status = sets.and_then(|(_, l)| {
            let own = l.iter().filter(|s| s.name.eq_ignore_ascii_case(STATUS.0));
            let mut props = own.flat_map(|s| &s.props);
            let p = props.find(|p| p.name.eq_ignore_ascii_case(STATUS.1))?;
            (!p.value.is_empty()).then(|| p.value.clone())
        });
        if let Some(t) = status {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                let c = tools::color32(color_of(STATUS_FIELD, &t, 0));
                ui.painter().rect_filled(r, 3.0, c);
                ui.label(t);
            });
        }
        self.papers_list(ui, p);
        let own = self.doc.groups_of(p);
        if own.is_empty() {
            return;
        }
        let titles = self.doc.group_titles();
        let mut chosen = None;
        ui.horizontal_wrapped(|ui| {
            ui.weak("In groups:");
            for &k in own.iter().take(12) {
                let r = ui.link(explore::short(&titles[k]));
                if r.on_hover_text("Select all of this group").clicked() {
                    chosen = Some(k);
                }
            }
        });
        if let Some(k) = chosen {
            self.select_group(k);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_in_order() {
        let l = ["Problem", "Painted", "fabricated", "Erected"].map(String::from);
        let mut l: Vec<Option<&String>> = l.iter().map(Some).chain([None]).collect();
        l.sort_by_key(|t| rank(*t));
        let l: Vec<&str> = l.iter().map(|t| t.map_or("-", |t| t)).collect();
        assert_eq!(l, ["fabricated", "Erected", "Problem", "Painted", "-"]);
    }

    #[test]
    fn status_colours() {
        let c = |f: &str, t: &str| color_of(f, t, 3);
        assert_eq!(c(STATUS_FIELD, "erected"), c(STATUS_FIELD, "Erected"));
        assert_ne!(c(STATUS_FIELD, "Erected"), c(STATUS_FIELD, "Problem"));
        assert_eq!(c("Name", "Erected"), value_color(3));
    }
}
