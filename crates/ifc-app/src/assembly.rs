//! Selecting whole assemblies.

use super::*;

/// What to select of an assembly (`with`: the outermost one first, then all that is in it).
///
/// What cannot be seen is left out, so that nobody deletes it by accident. The assemblies
/// themselves have no shape: they are taken if nothing is missing.
fn choose(
    with: &[u32],
    clicked: u32,
    is_whole: impl Fn(u32) -> bool,
    deleted: impl Fn(u32) -> bool,
    shown: impl Fn(u32) -> bool,
) -> (Vec<u32>, usize) {
    let there = |p: &&u32| !deleted(**p);
    let taken = |p: u32| p == clicked || shown(p);
    let parts = with.iter().filter(there).filter(|&&p| !is_whole(p));
    let missing = parts.filter(|&&p| !taken(p)).count();
    let all = with.iter().filter(there).copied();
    let chosen = all.filter(|&p| match is_whole(p) {
        true => missing == 0 || p == clicked,
        false => taken(p),
    });
    (chosen.collect(), missing)
}

impl App {
    pub fn set_whole(&mut self, on: bool) {
        self.whole = on;
        let Some(m) = &self.doc.model else { return };
        self.status = match (on, m.assemblies().count()) {
            (false, _) => "A click selects one element.".into(),
            (_, 0) => "This file has no assemblies.".into(),
            _ => "A click selects the whole assembly.".into(),
        };
    }

    /// The elements to select for `p`, and how many of its assembly cannot be seen.
    fn whole_of(&self, p: u32) -> (Vec<u32>, usize) {
        let Some(m) = &self.doc.model else {
            return (vec![p], 0);
        };
        let a = m.assemblies();
        let with = a.with(p);
        if with.is_empty() {
            return (vec![p], 0);
        }
        let state = &self.doc.state_3d;
        choose(
            with,
            p,
            |q| a.is_whole(q),
            |q| self.is_hidden(m.products[q as usize].rec),
            |q| {
                state
                    .get(q as usize)
                    .is_none_or(|s| s & viewer::HIDDEN == 0)
            },
        )
    }

    /// Selects an element, or its assembly. `add`: more of them, or takes it away again.
    pub fn pick(&mut self, p: u32, add: bool) {
        self.doc.part = Some(p);
        if self.whole {
            self.pick_whole(p, add);
            return;
        }
        if !add {
            self.doc.selected.clear();
        }
        if add && self.doc.selected.remove(&p) {
            return;
        }
        self.doc.selected.insert(p);
        self.doc.focus = Some(p);
    }

    fn pick_whole(&mut self, p: u32, add: bool) {
        let (list, missing) = self.whole_of(p);
        let selected = &mut self.doc.selected;
        if add && selected.contains(&p) {
            for q in &list {
                selected.remove(q);
            }
            return;
        }
        if !add {
            selected.clear();
        }
        selected.extend(&list);
        // The data of the assembly, if there is one.
        let first = list.first().copied().filter(|_| missing == 0);
        self.doc.focus = first.or(Some(p));
        let Some(m) = &self.doc.model else { return };
        let a = m.assemblies();
        if list.len() > 1 || missing > 0 {
            let n = list.iter().filter(|&&q| !a.is_whole(q)).count();
            self.status = format!("Assembly: {} part(s) selected.", fmt_n(n));
            if missing > 0 {
                let missing = fmt_n(missing);
                self.status += &format!(" {missing} more are not shown, and not selected.");
            }
        }
    }

    /// Before the menu of an element opens: it is about the element, or the selection it is in.
    pub fn pick_for_menu(&mut self, p: u32) {
        if self.doc.selected.contains(&p) {
            self.doc.part = Some(p);
            // (The assembly stays in view while all of it is selected.)
            if !(self.whole && self.is_one_assembly()) {
                self.doc.focus = Some(p);
            }
        } else {
            self.pick(p, false);
        }
    }

    /// What the menu offers for the clicked element.
    pub fn whole_item(&self) -> Option<Act> {
        let a = self.doc.model.as_ref()?.assemblies();
        let p = self.doc.part?;
        if a.with(p).is_empty() || !self.doc.selected.contains(&p) {
            return None;
        }
        if !self.is_one_assembly() {
            return Some(Act::Whole);
        }
        (!a.is_whole(p)).then_some(Act::Part)
    }

    pub fn select_whole(&mut self) {
        if let Some(p) = self.doc.part.or(self.doc.focus) {
            self.pick_whole(p, false);
        }
    }

    pub fn select_part(&mut self) {
        if let Some(p) = self.doc.part {
            self.select_one(p);
        }
    }

    fn select_one(&mut self, p: u32) {
        self.doc.selected = [p].into();
        self.doc.focus = Some(p);
        self.doc.part = Some(p);
        self.scroll_to(p);
    }

    /// The assemblies of the elements a box found. Those with a part that `needs` finding and was
    /// not found are left out.
    pub fn whole_found(&self, found: HashSet<u32>, needs: impl Fn(u32) -> bool) -> HashSet<u32> {
        let Some(m) = &self.doc.model else {
            return found;
        };
        let a = m.assemblies();
        let mut done = HashSet::new();
        let mut out = HashSet::new();
        for &p in &found {
            match a.top(p) {
                None => {
                    out.insert(p);
                }
                Some(top) if done.insert(top) => {
                    if !a.with(p).iter().any(|q| needs(*q) && !found.contains(q)) {
                        out.extend(self.whole_of(p).0);
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// Is exactly one assembly selected, and its data shown?
    pub fn is_one_assembly(&self) -> bool {
        let (Some(m), Some(f)) = (&self.doc.model, self.doc.focus) else {
            return false;
        };
        let selected = &self.doc.selected;
        let with = m.assemblies().with(f);
        if with.first() != Some(&f) || selected.len() > with.len() || selected.len() < 2 {
            return false;
        }
        let gone = |p: u32| self.is_hidden(m.products[p as usize].rec);
        with.iter().all(|&p| selected.contains(&p) || gone(p))
    }

    /// Is the shown element an assembly of which parts are selected too?
    pub fn has_whole_and_parts(&self) -> bool {
        let (Some(m), Some(f)) = (&self.doc.model, self.doc.focus) else {
            return false;
        };
        let (a, selected) = (m.assemblies(), &self.doc.selected);
        (self.whole || self.is_one_assembly())
            && a.top(f) == Some(f)
            && selected.contains(&f)
            && a.with(f)[1..].iter().any(|p| selected.contains(p))
    }

    /// The elements that an edit changes: the selected ones, but of whole assemblies only the
    /// assembly itself unless its parts are asked for.
    pub fn edit_targets(&self) -> Vec<u32> {
        let selected = &self.doc.selected;
        let skip = !self.with_parts && self.has_whole_and_parts();
        let a = self.doc.model.as_ref().map(|m| m.assemblies());
        let a = a.filter(|_| skip);
        let part = |p: u32| {
            let top = a.and_then(|a| a.top(p));
            top.is_some_and(|t| t != p && selected.contains(&t))
        };
        selected.iter().copied().filter(|&p| !part(p)).collect()
    }

    pub fn edit_count(&mut self) -> usize {
        let selected = self.doc.selected.len();
        if self.with_parts || !self.has_whole_and_parts() {
            return selected;
        }
        let state = (self.doc.state_sig.0, selected, self.whole, self.doc.focus);
        match self.doc.edit_count {
            Some((s, n)) if s == state => n,
            _ => {
                let n = self.edit_targets().len();
                self.doc.edit_count = Some((state, n));
                n
            }
        }
    }

    /// The parts of the shown assembly, or the assembly of the shown part.
    pub fn parts_list(&mut self, ui: &mut egui::Ui, m: &Arc<Model>, p: u32) {
        let a = m.assemblies();
        let with = a.with(p);
        let Some(&top) = with.first() else { return };
        if top != p {
            let name = self.display_attr(m, top, "Name");
            let text = format!("In assembly {name}: select it");
            if ui.link(text).clicked() {
                self.pick_whole(p, false);
            }
            return;
        }
        let parts: Vec<u32> = with[1..]
            .iter()
            .copied()
            .filter(|&q| !a.is_whole(q) && !self.is_hidden(m.products[q as usize].rec))
            .collect();
        let mut clicked = None;
        egui::CollapsingHeader::new(format!("Parts ({})", fmt_n(parts.len())))
            .id_salt("parts")
            .default_open(true)
            .show(ui, |ui| {
                let row = ui.spacing().interact_size.y;
                egui::ScrollArea::vertical()
                    .id_salt("parts_list")
                    .max_height(130.0)
                    .auto_shrink([false, true])
                    .show_rows(ui, row, parts.len(), |ui, range| {
                        for &q in &parts[range] {
                            let class = m.class_name(m.products[q as usize].class);
                            let mut text = explore::plain_class(class);
                            for attr in ["Name", "Description", "Tag"] {
                                let v = self.display_attr(m, q, attr);
                                if !v.is_empty() {
                                    text += &format!("  ·  {v}");
                                }
                            }
                            let b = egui::Button::new(text).frame(false).truncate();
                            if ui.add(b).on_hover_text("Select only this part").clicked() {
                                clicked = Some(q);
                            }
                        }
                    });
            });
        if let Some(q) = clicked {
            self.select_one(q);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::choose;

    #[test]
    fn what_is_not_seen_is_not_selected() {
        // 0 is made of 1, 2 and the assembly 3, which is made of 4 and 5.
        let with = [0, 1, 2, 3, 4, 5];
        let whole = |p: u32| p == 0 || p == 3;
        let none = |_: u32| false;
        let (l, n) = choose(&with, 1, whole, none, |_| true);
        assert_eq!((l.as_slice(), n), (&with[..], 0));
        // The assemblies stay out when a part is hidden, or it would be deleted with them.
        let (l, n) = choose(&with, 1, whole, none, |p| p != 5);
        assert_eq!((l, n), (vec![1, 2, 4], 1));
        // Assemblies are not in the table when a class is filtered. That is no reason.
        let (l, n) = choose(&with, 1, whole, none, |p| !whole(p));
        assert_eq!((l.as_slice(), n), (&with[..], 0));
        // Deleted parts don't count.
        let (l, n) = choose(&with, 1, whole, |p| p == 5, |p| p != 5);
        assert_eq!((l, n), (vec![0, 1, 2, 3, 4], 0));
        // What is clicked in the table is taken in any case.
        let (l, n) = choose(&with, 5, whole, none, |p| p != 5);
        assert_eq!((l.as_slice(), n), (&with[..], 0));
    }
}
