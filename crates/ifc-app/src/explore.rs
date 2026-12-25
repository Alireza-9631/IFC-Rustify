//! Finding elements in one place: the left panel sorts them by structure, class, material or any
//! property; a click shows only a group, fades the others, or selects it. Also what acts on the
//! selection, and which filters are on.

use super::groups::{join_menu, status_menu, MenuInfo, Naming, GROUP};
use super::*;
use ifc_core::groups::STATUS_FIELD;

/// The spatial structure instead of the values of a field.
pub const STRUCTURE: &str = "Structure";

/// What a click on a group does.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Mode {
    #[default]
    Only,
    Fade,
    Select,
}

/// The different values of a field.
pub struct ValueList {
    pub field: String,
    /// State of the edits it was made for.
    pub generation: u64,
    pub data: ifc_core::query::Values,
    /// Elements that have each value and pass the other filters; the last one: that have none.
    pub counts: Vec<usize>,
    pub ticked: HashSet<usize>,
    /// Other values of elements that have several (product, place in `counts`), sorted.
    pub more: Vec<(u32, u32)>,
}

impl ValueList {
    /// The place of a product's value in `counts`.
    pub fn at(&self, product: u32) -> usize {
        let of = self.data.of.get(product as usize);
        of.map_or(usize::MAX, |&k| k as usize)
            .min(self.data.texts.len())
    }

    /// The places of all values of a product.
    pub fn places(&self, product: u32) -> impl Iterator<Item = usize> + '_ {
        let from = self.more.partition_point(|x| x.0 < product);
        let more = self.more[from..].iter();
        let more = more.take_while(move |x| x.0 == product).map(|x| x.1);
        std::iter::once(self.at(product)).chain(more.map(|k| k as usize))
    }

    /// Is one of its values ticked?
    pub fn passes(&self, product: u32) -> bool {
        self.places(product).any(|k| self.ticked.contains(&k))
    }

    pub fn title(&self, k: usize) -> String {
        match self.data.texts.get(k) {
            None if self.field == GROUP => "(in no group)".into(),
            None if self.field == STATUS_FIELD => "(no status)".into(),
            None => "(no value)".into(),
            Some(t) if self.field == "Class" => plain_class(t),
            Some(t) => t.clone(),
        }
    }

    /// The ticked values in a few words.
    fn words(&self) -> String {
        let first = self.ticked.iter().min();
        let first = first.map_or(String::new(), |&k| short(&self.title(k)));
        match self.ticked.len() {
            0 | 1 => format!("{}: {first}", field_title(&self.field)),
            n => format!("{}: {first} + {} more", field_title(&self.field), n - 1),
        }
    }
}

/// A field as people call it.
pub fn field_title(field: &str) -> &str {
    match field {
        STATUS_FIELD => "Status",
        f => f,
    }
}

/// A filter that stays when the list shows something else.
pub struct Facet {
    pub text: String,
    /// The ticked values, to tick them again when their field is listed.
    from: Option<(String, Vec<Option<String>>)>,
    pub hit: Arc<Vec<bool>>,
}

impl Facet {
    /// What a search found.
    pub fn found(text: String, hits: Vec<bool>) -> Facet {
        Facet {
            text,
            from: None,
            hit: Arc::new(hits),
        }
    }
}

#[derive(Clone, Copy)]
enum Row {
    Group(usize),
    Element(u32),
}

/// What the left panel shows of one file.
pub struct Explore {
    pub field: String,
    pub list: Option<ValueList>,
    loading: bool,
    /// Colour by the next list.
    recolor: bool,
    search: String,
    by_count: bool,
    open: HashSet<usize>,
    rows: Vec<Row>,
    pub rows_dirty: bool,
    pub facets: Vec<Facet>,
    /// What passes all filters but the ticks.
    pub pool: Vec<u32>,
    /// Number of elements selected by the last click here.
    chosen: Option<usize>,
}

impl Default for Explore {
    fn default() -> Self {
        Explore {
            field: "Class".into(),
            list: None,
            loading: false,
            recolor: false,
            search: String::new(),
            by_count: false,
            open: HashSet::new(),
            rows: Vec::new(),
            rows_dirty: true,
            facets: Vec::new(),
            pool: Vec::new(),
            chosen: None,
        }
    }
}

impl Explore {
    /// There are `n` elements now.
    pub fn start_again(&mut self, n: u32) {
        self.pool.retain(|p| *p < n);
        self.rows.clear();
        self.rows_dirty = true;
        self.chosen = None;
    }
}

/// A group in the left panel.
#[derive(Clone, Copy)]
enum Group {
    Value(usize),
    Node(u32),
}

enum GroupDo {
    /// Like a click; `true`: together with those chosen before.
    Pick(bool),
    Open,
    Mode(Mode),
    Add,
    Remove,
    Hide,
    Zoom,
    // Only for groups with a name.
    Join,
    Leave,
    Rename,
    Delete,
}

/// What can be done with the selected elements.
#[derive(Clone, PartialEq)]
pub enum Act {
    Paper(documents::Paper),
    Zoom,
    Hide,
    Only,
    Fade,
    Similar(Vec<ifc_core::query::Field>),
    /// Asks what must be the same.
    ChooseSimilar,
    /// The whole assembly of the element.
    Whole,
    /// Only the clicked part of the assembly.
    Part,
    Color,
    Place,
    Status(Option<String>),
    /// Asks for the name of something.
    Name(Naming),
    /// Into a group, or out of it.
    Join(usize),
    Leave(usize),
    AddProperty,
    Delete,
    Clear,
    Everything,
}

/// `IfcElementAssembly` as "Element assembly".
pub fn plain_class(s: &str) -> String {
    let s = s.strip_prefix("Ifc").unwrap_or(s);
    let mut out = String::new();
    for (i, c) in s.char_indices() {
        if i > 0 && c.is_uppercase() {
            out.push(' ');
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

pub fn short(s: &str) -> String {
    match s.chars().count() > 28 {
        true => s.chars().take(27).collect::<String>() + "…",
        false => s.to_string(),
    }
}

/// The GlobalIds in a text that holds nothing else.
pub fn only_guids(text: &str) -> Option<HashSet<&str>> {
    let split = |c: char| c.is_whitespace() || matches!(c, ',' | ';' | '"' | '\'');
    let words: HashSet<&str> = text.split(split).filter(|w| !w.is_empty()).collect();
    let guid = |w: &&str| {
        w.len() == 22
            && w.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$'))
    };
    (!words.is_empty() && words.iter().all(guid)).then_some(words)
}

/// Is a product in a part of the spatial structure?
pub fn in_node(m: &Model, product: u32, n: u32) -> bool {
    let p = &m.products[product as usize];
    let own = m.spatial_of.get(&p.rec).copied();
    (p.container != NONE && m.node_within(p.container, n))
        || own.is_some_and(|o| o != n && m.node_within(o, n))
}

impl Doc {
    /// Shows everything in the table again. (Hidden elements stay hidden.)
    pub fn clear_filters(&mut self) {
        self.search.clear();
        self.node_filter = None;
        self.explore.facets.clear();
        self.explore.chosen = None;
        if let Some(l) = &mut self.explore.list {
            l.ticked.clear();
        }
        self.filter_dirty = true;
    }

    fn picks(&self) -> usize {
        self.explore.list.as_ref().map_or(0, |l| l.ticked.len())
    }

    pub fn filtering(&self, mode: Mode) -> bool {
        !self.search.trim().is_empty()
            || !self.explore.facets.is_empty()
            || (mode != Mode::Select && (self.node_filter.is_some() || self.picks() > 0))
    }
}

/// The actions for selected elements, as a menu.
pub fn act_menu(ui: &mut egui::Ui, any: bool, info: &MenuInfo) -> Option<Act> {
    let (mut act, mut chosen) = (None, None);
    let mut item = |ui: &mut egui::Ui, i: Icon, text: &str, key: &str, a: Act| {
        let b = egui::Button::new((icons::icon(i), text));
        if ui.add(b.shortcut_text(key)).clicked() {
            act = Some(a);
            ui.close();
        }
    };
    ui.set_min_width(190.0);
    if any {
        item(ui, icons::ZOOM, "Zoom to", "F", Act::Zoom);
        item(ui, icons::HIDE, "Hide", "H", Act::Hide);
        item(ui, icons::ONLY, "Show only this", "I", Act::Only);
        item(ui, icons::FADE, "Fade everything else", "T", Act::Fade);
        ui.separator();
        let r = ui.menu_button((icons::icon(icons::SIMILAR), "Select similar"), |ui| {
            similar_menu(ui, info)
        });
        let like = r.inner.flatten();
        match info.whole.clone() {
            Some(Act::Part) => item(ui, icons::CURSOR, "Select only this part", "", Act::Part),
            Some(a) => item(ui, icons::ASSEMBLY, "Select whole assembly", "", a),
            None => {}
        }
        item(ui, icons::PAINT, "Colour…", "C", Act::Color);
        item(ui, icons::MOVE, "Move, turn or copy…", "G", Act::Place);
        item(ui, icons::ADD, "Add property…", "", Act::AddProperty);
        ui.separator();
        let status = ui.menu_button((icons::icon(icons::STATUS), "Status"), |ui| {
            status_menu(ui, &info.statuses)
        });
        let group = ui.menu_button((icons::icon(icons::GROUP), "Group"), |ui| {
            join_menu(ui, info)
        });
        let paper = ui.menu_button((icons::icon(icons::DOCUMENT), "Document"), |ui| {
            documents::document_menu(ui, info)
        });
        chosen = like.or(status.inner.flatten());
        chosen = chosen.or(group.inner.flatten());
        chosen = chosen.or(paper.inner.flatten());
        ui.separator();
        item(ui, icons::DELETE, "Delete", "Del", Act::Delete);
        ui.separator();
    }
    item(
        ui,
        icons::EYE,
        "Show everything",
        "Shift+H",
        Act::Everything,
    );
    act.or(chosen)
}

/// The ways to be similar, those that were chosen before, and one to choose others.
fn similar_menu(ui: &mut egui::Ui, info: &MenuInfo) -> Option<Act> {
    let mut act = None;
    for (text, field) in similar(info.phase.as_deref()) {
        if ui.button(text).clicked() {
            act = Some(Act::Similar(vec![Field::parse(&field)]));
        }
    }
    ui.separator();
    for fields in &info.similar {
        let text = format!("Same {}", similar::title(fields));
        let all: Vec<String> = fields.iter().map(|f| f.text()).collect();
        let r = ui.button(short(&text));
        if r.on_hover_text(all.join("\n")).clicked() {
            act = Some(Act::Similar(fields.clone()));
        }
    }
    let hint = "Tick any data of the element: profile, length, your own properties…";
    let r = ui.button("Choose what must match…");
    if r.on_hover_text(hint).clicked() {
        act = Some(Act::ChooseSimilar);
    }
    if act.is_some() {
        ui.close();
    }
    act
}

/// Text and field of the ways to be similar.
fn similar(phase: Option<&str>) -> Vec<(String, String)> {
    let fields = ["Class", "Name", "Material", "Storey", "Tag"];
    let mut all: Vec<(String, String)> = fields
        .iter()
        .map(|f| (format!("Same {}", f.to_lowercase()), f.to_string()))
        .collect();
    all.extend(phase.map(|p| ("Same phase".into(), p.to_string())));
    all
}

impl App {
    /// The property that holds the phase, if there is one.
    pub fn phase_field(&self) -> Option<String> {
        let names = self.doc.find_names.as_ref()?;
        let end = |n: &&String| {
            let n = n.rsplit('.').next().unwrap_or(n).to_lowercase();
            matches!(n.as_str(), "phase" | "phase number" | "phase name")
        };
        names.iter().find(end).cloned()
    }

    // ----- the lists -------------------------------------------------------------------------

    /// Sorts the elements by another field. What was chosen before goes on filtering.
    pub fn organise(&mut self, field: String) {
        if self.doc.model.is_none() || self.doc.explore.field == field {
            return;
        }
        let select = self.mode == Mode::Select;
        let e = &mut self.doc.explore;
        if let Some(l) = e.list.take().filter(|l| !l.ticked.is_empty() && !select) {
            let names = l.ticked.iter().map(|&k| l.data.texts.get(k).cloned());
            let all = 0..l.data.of.len() as u32;
            e.facets.push(Facet {
                text: l.words(),
                from: Some((l.field.clone(), names.collect())),
                hit: Arc::new(all.map(|p| l.passes(p)).collect()),
            });
        }
        if select {
            self.doc.node_filter = None;
        }
        e.chosen = None;
        // A status is there to be seen. Its colours go when something else is listed.
        let was = e.field == STATUS_FIELD;
        if was {
            self.doc.value_colors = None;
            self.doc.state_sig = (u64::MAX, 0);
        }
        e.recolor = self.doc.value_colors.is_some() || field == STATUS_FIELD;
        e.field = field;
        e.search.clear();
        e.open.clear();
        e.rows_dirty = true;
        self.doc.filter_dirty = true;
    }

    /// Lists the values of the field, unless that is done already.
    fn load_values(&mut self) {
        let (generation, key) = (self.doc.generation, self.doc.key);
        let edits = &self.doc.edits;
        let e = &mut self.doc.explore;
        let ready = |l: &ValueList| l.field == e.field && l.generation == generation;
        if e.loading || e.field == STRUCTURE || e.list.as_ref().is_some_and(ready) {
            return;
        }
        let Some(m) = self.doc.model.clone() else {
            return;
        };
        e.loading = true;
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        let (field, edits) = (e.field.clone(), edits.clone());
        std::thread::spawn(move || {
            let (v, more) = if field == GROUP {
                let all = ifc_core::groups::current(&m, &edits);
                ifc_core::groups::values(&m, &all)
            } else {
                let v = ifc_core::query::values(&m, &Field::parse(&field), &edits);
                (v, Vec::new())
            };
            tx.send(Msg::Values(key, generation, field, v, more)).ok();
            ctx.request_repaint();
        });
    }

    pub fn values_ready(
        &mut self,
        key: u64,
        generation: u64,
        field: String,
        data: ifc_core::query::Values,
        more: Vec<(u32, u32)>,
    ) {
        let Some(d) = self.doc_mut(key) else { return };
        let e = &mut d.explore;
        e.loading = false;
        if e.field != field {
            return;
        }
        // The same field after an edit, or listed before: tick the same values again.
        let mut names: HashSet<Option<String>> = HashSet::new();
        if let Some(old) = e.list.take().filter(|l| l.field == field) {
            let open: HashSet<Option<&String>> =
                e.open.iter().map(|&k| old.data.texts.get(k)).collect();
            let all = 0..=data.texts.len();
            let again = all.filter(|&k| open.contains(&data.texts.get(k)));
            e.open = again.collect();
            let ticked = old.ticked.iter().map(|&k| old.data.texts.get(k).cloned());
            names.extend(ticked);
        }
        e.facets.retain(|f| match &f.from {
            Some((of, l)) if *of == field => {
                names.extend(l.iter().cloned());
                false
            }
            _ => true,
        });
        let all = 0..=data.texts.len();
        let ticked = all.filter(|&k| names.contains(&data.texts.get(k).cloned()));
        let ticked = ticked.collect();
        let same = d.value_colors.as_ref().is_some_and(|c| c.0 == field);
        if same || std::mem::take(&mut e.recolor) {
            d.value_colors = Some((field.clone(), value_colors(&field, &data)));
            d.state_sig = (u64::MAX, 0);
        }
        e.list = Some(ValueList {
            field,
            generation,
            counts: vec![0; data.texts.len() + 1],
            data,
            ticked,
            more,
        });
        d.filter_dirty = true;
    }

    /// Something else was chosen in the left panel.
    fn picked(&mut self) {
        self.doc.filter_dirty = true;
        if self.mode != Mode::Select {
            return;
        }
        self.refilter();
        let Some(m) = self.doc.model.clone() else {
            return;
        };
        let e = &self.doc.explore;
        let node = self.doc.node_filter;
        let list = e.list.as_ref().filter(|l| !l.ticked.is_empty());
        let found: HashSet<u32> = match (node, list) {
            (None, None) => HashSet::new(),
            _ => self
                .doc
                .filtered
                .par_iter()
                .copied()
                .filter(|&p| node.is_none_or(|n| in_node(&m, p, n)))
                .filter(|&p| list.is_none_or(|l| l.passes(p)))
                .collect(),
        };
        self.doc.explore.chosen = Some(found.len());
        self.doc.focus = found.iter().min().copied();
        self.doc.selected = found;
        if let Some(p) = self.doc.focus {
            self.scroll_to(p);
        }
        self.status = format!("{} element(s) selected.", fmt_n(self.doc.selected.len()));
    }

    fn switch(&mut self, mode: Mode) {
        self.mode = mode;
        // Filters from before stay as they are while clicks select.
        if mode != Mode::Select {
            self.fade_rest = mode == Mode::Fade;
        }
    }

    fn set_mode(&mut self, mode: Mode) {
        if self.mode != mode {
            self.switch(mode);
            self.picked();
            self.touch_3d();
        }
    }

    fn members(&self, g: Group) -> Vec<u32> {
        let Some(m) = &self.doc.model else {
            return Vec::new();
        };
        let e = &self.doc.explore;
        let all = e.pool.par_iter().copied();
        match (g, &e.list) {
            (Group::Value(k), Some(l)) => all.filter(|&p| l.places(p).any(|x| x == k)).collect(),
            (Group::Value(_), None) => Vec::new(),
            (Group::Node(n), _) => {
                // (The tree counts everything, whatever is chosen now.)
                let all = 0..m.products.len() as u32;
                let (deleted, plan) = (&self.doc.user_deleted, self.current_plan());
                let live = all.into_par_iter().filter(|&p| {
                    let r = m.products[p as usize].rec;
                    m.flags(r) & flags::TYPE_OBJECT == 0 && !hidden(deleted, plan, r)
                });
                live.filter(|&p| in_node(m, p, n)).collect()
            }
        }
    }

    fn pick_group(&mut self, g: Group, more: bool) {
        match g {
            Group::Value(k) => {
                let Some(l) = &mut self.doc.explore.list else {
                    return;
                };
                let alone = l.ticked.len() == 1 && l.ticked.contains(&k);
                if more {
                    if !l.ticked.remove(&k) {
                        l.ticked.insert(k);
                    }
                } else {
                    l.ticked.clear();
                    if !alone {
                        l.ticked.insert(k);
                    }
                }
            }
            Group::Node(n) => {
                let same = self.doc.node_filter == Some(n);
                self.doc.node_filter = (!same).then_some(n);
            }
        }
        self.picked();
    }

    fn group_do(&mut self, g: Group, what: GroupDo) {
        match what {
            GroupDo::Pick(more) => self.pick_group(g, more),
            GroupDo::Open => {
                let e = &mut self.doc.explore;
                if let Group::Value(k) = g {
                    if !e.open.remove(&k) {
                        e.open.insert(k);
                    }
                    e.rows_dirty = true;
                }
            }
            GroupDo::Mode(mode) => {
                self.switch(mode);
                match g {
                    Group::Value(_) => {
                        if let Some(l) = &mut self.doc.explore.list {
                            l.ticked.clear();
                        }
                    }
                    Group::Node(_) => self.doc.node_filter = None,
                }
                self.pick_group(g, false);
                self.touch_3d();
            }
            GroupDo::Add => {
                let all = self.members(g);
                self.doc.selected.extend(all);
                self.doc.focus = self.doc.focus.or(self.doc.selected.iter().min().copied());
            }
            GroupDo::Remove => {
                for p in self.members(g) {
                    self.doc.selected.remove(&p);
                }
                if self
                    .doc
                    .focus
                    .is_some_and(|f| !self.doc.selected.contains(&f))
                {
                    self.doc.focus = self.doc.selected.iter().min().copied();
                }
            }
            GroupDo::Hide => {
                let all = self.members(g);
                self.doc.hidden_3d.extend(all);
                self.touch_3d();
            }
            GroupDo::Join | GroupDo::Leave | GroupDo::Rename | GroupDo::Delete => {
                let list = self.doc.explore.list.as_ref();
                let title = match (g, list) {
                    (Group::Value(k), Some(l)) => l.data.texts.get(k).cloned(),
                    _ => None,
                };
                let Some(k) = title.and_then(|t| self.doc.group_named(&t)) else {
                    return;
                };
                match what {
                    GroupDo::Rename => self.ask_name(Naming::Rename(k)),
                    GroupDo::Delete => self.delete_group(k),
                    _ => self.change_group(k, matches!(what, GroupDo::Join)),
                }
            }
            GroupDo::Zoom => {
                let all = self.members(g);
                if let Some(v) = &mut self.viewer {
                    let key = self.doc.key;
                    let boxes = all.iter().filter_map(|&p| v.bounds_of(key, p));
                    if let Some(b) = boxes.reduce(viewer::join) {
                        v.fit(b);
                    }
                }
            }
        }
    }

    // ----- the left panel --------------------------------------------------------------------

    pub fn left_panel(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        if !self.others.is_empty() {
            // Can change which file is edited.
            self.file_list(ui);
            ui.separator();
        }
        if self.has_clouds() {
            self.cloud_list(ui);
            ui.separator();
        }
        let Some(m) = self.doc.model.clone() else {
            return;
        };
        self.load_find_names();
        self.load_values();
        let e = &mut self.doc.explore;
        // Selected in another way: nothing is chosen here any more.
        if self.mode == Mode::Select && e.chosen.is_some_and(|n| n != self.doc.selected.len()) {
            e.chosen = None;
            self.doc.node_filter = None;
            if let Some(l) = &mut e.list {
                l.ticked.clear();
            }
        }

        // ----- search -----
        ui.horizontal(|ui| {
            let clear = !self.doc.search.is_empty();
            let width = ui.available_width() - if clear { 30.0 } else { 0.0 };
            let r = ui
                .add_sized(
                    [width, 26.0],
                    egui::TextEdit::singleline(&mut self.doc.search)
                        .align(egui::Align2::LEFT_CENTER)
                        .hint_text("Search name, tag, class, GlobalId"),
                )
                .on_hover_text("You can also paste a list of GlobalIds (Ctrl+F)");
            if std::mem::take(&mut self.focus_search) {
                r.request_focus();
            }
            if r.changed() {
                self.doc.filter_dirty = true;
            }
            if clear && icons::button(ui, icons::CLOSE, "Clear").clicked() {
                self.doc.search.clear();
                self.doc.filter_dirty = true;
            }
        });
        if ui
            .button((icons::icon(icons::CONDITIONS), "Advanced search…"))
            .on_hover_text("Several conditions on any property (Ctrl+Shift+F)")
            .clicked()
        {
            self.find_open = true;
        }
        ui.separator();

        // ----- by what -----
        ui.strong("Organise by");
        let names = self.doc.find_names.clone().unwrap_or_default();
        let phase = self.phase_field();
        let now = self.doc.explore.field.clone();
        let mut to = None;
        ui.horizontal_wrapped(|ui| {
            let mut chips: Vec<(Icon, &str, &str)> = vec![
                (icons::STRUCTURE, STRUCTURE, STRUCTURE),
                (icons::TYPES, "Class", "Class"),
                (icons::MATERIAL, "Material", "Material"),
                (icons::NAME, "Name", "Name"),
            ];
            if let Some(p) = &phase {
                chips.push((icons::SEQUENCE, "Phase", p));
            }
            chips.push((icons::GROUP, "Groups", GROUP));
            chips.push((icons::STATUS, "Status", STATUS_FIELD));
            let other = short(&now);
            if !chips.iter().any(|c| c.2 == now) {
                chips.push((icons::LABEL, &other, &now));
            }
            for (icon, text, field) in chips {
                let r = ui.selectable_label(now == field, (icons::icon(icon), text));
                if r.on_hover_text(field).clicked() {
                    to = Some(field.to_string());
                }
            }
            if let Some(f) = lists::field_menu(ui, "More…", &names, false) {
                to = Some(f);
            }
        });
        if let Some(f) = to {
            self.organise(f);
        }
        ui.add_space(2.0);
        ui.strong("A click on a group");
        let mut mode = self.mode;
        ui.horizontal_wrapped(|ui| {
            for (m, text, hint) in [
                (Mode::Only, "Shows only it", "Everything else is hidden"),
                (Mode::Fade, "Fades others", "The rest stays, see-through"),
                (Mode::Select, "Selects it", "To edit, colour or delete it"),
            ] {
                ui.selectable_value(&mut mode, m, text).on_hover_text(hint);
            }
        });
        self.set_mode(mode);
        ui.separator();

        // ----- what is shown -----
        let filtering = self.doc.filtering(self.mode);
        egui::Panel::bottom("shown")
            .resizable(false)
            .show(ui, |ui| {
                ui.add_space(3.0);
                let n = self.doc.filtered.len();
                if filtering {
                    ui.strong(format!("{} found", fmt_n(n)));
                } else {
                    ui.weak(format!("{} elements", fmt_n(n)));
                }
                ui.horizontal_wrapped(|ui| {
                    let them = egui::Button::new((icons::icon(icons::CURSOR), "Select them"));
                    if ui
                        .add_enabled(filtering && n > 0, them)
                        .on_hover_text("Then edit, colour, hide or delete them (Ctrl+A)")
                        .clicked()
                    {
                        self.select_all();
                    }
                    if ui
                        .add_enabled(
                            self.anything_off(),
                            egui::Button::new((icons::icon(icons::EYE), "Show everything")),
                        )
                        .on_hover_text("Clear all filters, and show what was hidden (Shift+H)")
                        .clicked()
                    {
                        self.show_everything();
                    }
                });
            });
        if self.doc.explore.field == STRUCTURE {
            self.structure(ui, &m);
        } else {
            self.value_list(ui, &m);
        }
    }

    fn structure(&mut self, ui: &mut egui::Ui, m: &Model) {
        let mut todo = None;
        egui::ScrollArea::vertical()
            .id_salt("tree")
            .auto_shrink(false)
            .show(ui, |ui| {
                for r in m.spatial_roots() {
                    self.tree_node(ui, m, r, 0, &mut todo);
                }
            });
        if let Some((n, what)) = todo {
            self.group_do(Group::Node(n), what);
        }
    }

    fn tree_node(
        &self,
        ui: &mut egui::Ui,
        m: &Model,
        n: u32,
        depth: usize,
        todo: &mut Option<(u32, GroupDo)>,
    ) {
        let node = &m.spatial[n as usize];
        let class = m.class_name(node.class);
        let kind = plain_class(class).replace("Building storey", "Storey");
        let title = format!("{kind} {}", node.name);
        let title = title.trim_end();
        let count = self.doc.node_counts.get(n as usize);
        let count = count.map_or(node.count as usize, |&n| n as usize);
        let on = self.doc.node_filter == Some(n);
        let mut label = |ui: &mut egui::Ui| {
            let r = ui.selectable_label(on, format!("{title}  ({})", fmt_n(count)));
            if r.clicked() {
                *todo = Some((n, GroupDo::Pick(false)));
            }
            r.context_menu(|ui| {
                if let Some(a) = group_menu(ui, false) {
                    *todo = Some((n, a));
                }
            });
        };
        if node.children.is_empty() {
            ui.horizontal(|ui| {
                ui.add_space(ui.spacing().indent);
                label(ui);
            });
            return;
        }
        let id = ui.make_persistent_id(("node", n));
        egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, depth < 3)
            .show_header(ui, label)
            .body(|ui| {
                for &c in &node.children {
                    self.tree_node(ui, m, c, depth + 1, todo);
                }
            });
    }

    fn make_rows(&mut self) {
        let e = &mut self.doc.explore;
        let Some(l) = e.list.as_ref().filter(|_| e.rows_dirty) else {
            return;
        };
        e.rows_dirty = false;
        let q = e.search.trim().to_lowercase();
        let fits = |&k: &usize| {
            let named = l.field == GROUP && k < l.data.texts.len();
            (l.counts[k] > 0 || l.ticked.contains(&k) || named)
                && (q.is_empty() || l.title(k).to_lowercase().contains(&q))
        };
        let mut groups: Vec<usize> = (0..l.counts.len()).filter(fits).collect();
        if e.by_count {
            groups.sort_by_key(|&k| std::cmp::Reverse(l.counts[k]));
        } else if l.field == STATUS_FIELD {
            groups.sort_by_key(|&k| super::groups::rank(l.data.texts.get(k)));
        }
        let mut inside: HashMap<usize, Vec<Row>> = HashMap::new();
        if !e.open.is_empty() {
            for &p in &e.pool {
                for k in l.places(p).filter(|k| e.open.contains(k)) {
                    inside.entry(k).or_default().push(Row::Element(p));
                }
            }
        }
        e.rows.clear();
        for k in groups {
            e.rows.push(Row::Group(k));
            e.rows.extend(inside.remove(&k).unwrap_or_default());
        }
    }

    fn value_list(&mut self, ui: &mut egui::Ui, m: &Model) {
        self.make_rows();
        let field = self.doc.explore.field.clone();
        if field == GROUP {
            self.groups_bar(ui);
        }
        let e = &mut self.doc.explore;
        let Some(l) = e.list.as_ref().filter(|l| l.field == field) else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak("Sorting the elements…");
            });
            return;
        };
        let colored = matches!(&self.doc.value_colors, Some((f, _)) if *f == field);
        let mut color = colored;
        ui.horizontal(|ui| {
            ui.checkbox(&mut color, "Colours")
                .on_hover_text("A colour in 3D for each group; the file does not change");
            let text = if e.by_count {
                "Largest first"
            } else {
                "A to Z"
            };
            if ui.button(text).on_hover_text("Change the order").clicked() {
                e.by_count = !e.by_count;
                e.rows_dirty = true;
            }
            let rest = usize::from(field == GROUP);
            let all = &l.counts[..l.counts.len() - rest];
            let groups = all.iter().filter(|&&n| n > 0 || rest > 0).count();
            ui.weak(format!("{} groups", fmt_n(groups)));
        });
        if l.counts.len() > 15 {
            let search = egui::TextEdit::singleline(&mut e.search)
                .hint_text("Search these groups")
                .desired_width(f32::INFINITY);
            e.rows_dirty |= ui.add(search).changed();
        }
        if color != colored {
            self.doc.value_colors = color.then(|| (field.clone(), value_colors(&field, &l.data)));
            self.doc.state_sig = (u64::MAX, 0);
        }
        let none = l.data.texts.len();
        let mut todo = None;
        let mut element = None;
        let (doc, e) = (&self.doc, &self.doc.explore);
        let Some(l) = &e.list else { return };
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.spacing_mut().button_padding.y = 1.0;
        egui::ScrollArea::vertical()
            .id_salt("groups")
            .auto_shrink(false)
            .show_rows(ui, 22.0, e.rows.len(), |ui, range| {
                for i in range {
                    let k = match e.rows[i] {
                        Row::Group(k) => k,
                        Row::Element(p) => {
                            let name = display_attr(&doc.overrides, m, p, "Name");
                            let tag = display_attr(&doc.overrides, m, p, "Tag");
                            let text = match (name.is_empty(), tag.is_empty()) {
                                (true, true) => m.products[p as usize].guid.to_string(),
                                (_, true) => name,
                                (true, false) => tag,
                                _ => format!("{name}  ·  {tag}"),
                            };
                            ui.horizontal(|ui| {
                                ui.set_height(22.0);
                                ui.add_space(42.0);
                                let on = doc.selected.contains(&p);
                                let r = ui.add(egui::Button::selectable(on, text).truncate());
                                if r.double_clicked() {
                                    element = Some((p, false, true));
                                } else if r.clicked() {
                                    let more = ui.input(|i| i.modifiers.command);
                                    element = Some((p, more, false));
                                }
                            });
                            continue;
                        }
                    };
                    ui.horizontal(|ui| {
                        ui.set_height(22.0);
                        ui.spacing_mut().item_spacing.x = 5.0;
                        if arrow(ui, e.open.contains(&k)) {
                            todo = Some((k, GroupDo::Open));
                        }
                        let mut on = l.ticked.contains(&k);
                        if ui.checkbox(&mut on, "").changed() {
                            todo = Some((k, GroupDo::Pick(true)));
                        }
                        if colored {
                            let size = egui::vec2(12.0, 12.0);
                            let (r, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                            let c = match k == none {
                                true => NO_VALUE_COLOR,
                                false => super::groups::color_of(&field, &l.data.texts[k], k),
                            };
                            ui.painter().rect_filled(r, 3.0, tools::color32(c));
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add_space(6.0);
                            ui.weak(fmt_n(l.counts[k]));
                            let side = egui::Layout::left_to_right(egui::Align::Center);
                            ui.with_layout(side, |ui| {
                                let mut text = egui::RichText::new(l.title(k));
                                if k == none {
                                    text = text.italics();
                                }
                                let r = ui.add(egui::Button::selectable(on, text).truncate());
                                if r.clicked() {
                                    let more = ui.input(|i| i.modifiers.command);
                                    todo = Some((k, GroupDo::Pick(more)));
                                }
                                r.context_menu(|ui| {
                                    if let Some(a) = group_menu(ui, field == GROUP && k != none) {
                                        todo = Some((k, a));
                                    }
                                });
                            });
                        });
                    });
                }
            });
        if let Some((k, what)) = todo {
            self.group_do(Group::Value(k), what);
        }
        if let Some((p, more, zoom)) = element {
            if !more {
                self.doc.selected.clear();
            }
            self.doc.selected.insert(p);
            self.doc.focus = Some(p);
            self.scroll_to(p);
            if zoom {
                self.fit_3d();
            }
        }
    }

    // ----- what is filtered ------------------------------------------------------------------

    /// Is something not shown, because of a filter or because it is hidden?
    pub fn anything_off(&self) -> bool {
        self.doc.filtering(self.mode)
            || !self.doc.hidden_3d.is_empty()
            || self.doc.isolate_3d.is_some()
            || self.fade_others
    }

    pub fn show_everything(&mut self) {
        self.doc.clear_filters();
        self.fade_others = false;
        self.show_all_3d();
        self.status = "Everything is shown.".into();
    }

    /// A line with what is filtered or hidden, to take each away.
    pub fn filter_bar(&mut self, ui: &mut egui::Ui) {
        if !self.anything_off() && self.doc.value_colors.is_none() {
            return;
        }
        let blue = ui.visuals().hyperlink_color;
        let chip = |ui: &mut egui::Ui, text: String| {
            let text = egui::RichText::new(format!("{text}   x")).color(blue);
            let r = ui.add(egui::Button::new(text).small());
            r.on_hover_text("Click to take this away").clicked()
        };
        let mut changed = false;
        let filters = self.mode != Mode::Select;
        let (off, fade) = (self.anything_off(), self.fade_rest);
        ui.horizontal_wrapped(|ui| {
            let doc = &mut self.doc;
            let e = &mut doc.explore;
            if off {
                ui.weak(if fade { "Not faded:" } else { "Shown:" });
            }
            let q = doc.search.trim();
            if !q.is_empty() && chip(ui, format!("“{}”", short(q))) {
                doc.search.clear();
                changed = true;
            }
            let node = doc.node_filter.filter(|_| filters);
            if let (Some(n), Some(m)) = (node, &doc.model) {
                let node = &m.spatial[n as usize];
                let name = match node.name.as_str() {
                    "" => plain_class(m.class_name(node.class)),
                    n => short(n),
                };
                if chip(ui, format!("In: {name}")) {
                    doc.node_filter = None;
                    changed = true;
                }
            }
            let mut gone = None;
            for (k, f) in e.facets.iter().enumerate() {
                if chip(ui, f.text.clone()) {
                    gone = Some(k);
                }
            }
            if let Some(k) = gone {
                e.facets.remove(k);
                changed = true;
            }
            if let Some(l) = e.list.as_mut().filter(|l| filters && !l.ticked.is_empty()) {
                if chip(ui, l.words()) {
                    l.ticked.clear();
                    changed = true;
                }
            }
            let hidden = doc.hidden_3d.len();
            if hidden > 0 && chip(ui, format!("{} hidden", fmt_n(hidden))) {
                doc.hidden_3d.clear();
                changed = true;
            }
            if let Some(n) = doc.isolate_3d.as_ref().map(|l| l.len()) {
                if chip(ui, format!("Only {} element(s)", fmt_n(n))) {
                    doc.isolate_3d = None;
                    changed = true;
                }
            }
            if self.fade_others && chip(ui, "Only the selection solid".into()) {
                self.fade_others = false;
                changed = true;
            }
            if let Some(f) = doc.value_colors.as_ref().map(|c| short(field_title(&c.0))) {
                if chip(ui, format!("Colours by {f}")) {
                    doc.value_colors = None;
                    changed = true;
                }
            }
            if self.anything_off() {
                if ui.small_button("Show everything").clicked() {
                    self.show_everything();
                }
                if self.doc.filtered.is_empty() {
                    ui.colored_label(ui.visuals().warn_fg_color, "No element fits all of these.");
                }
            }
        });
        if changed {
            self.doc.filter_dirty = true;
            self.touch_3d();
        }
    }

    // ----- acting on the selection -----------------------------------------------------------

    pub fn act(&mut self, a: Act) {
        match a {
            Act::Zoom => self.fit_3d(),
            Act::Hide => self.hide_selected(),
            Act::Only => self.isolate_selected(),
            Act::Fade => {
                self.fade_others = true;
                self.touch_3d();
            }
            Act::Similar(fields) => self.select_similar(fields),
            Act::ChooseSimilar => self.choose_similar(),
            Act::Whole => self.select_whole(),
            Act::Part => self.select_part(),
            Act::Status(s) => self.set_status(s.as_deref()),
            Act::Name(what) => self.ask_name(what),
            Act::Paper(what) => self.paper(what),
            Act::Join(k) => self.change_group(k, true),
            Act::Leave(k) => self.change_group(k, false),
            Act::Place => self.place_dialog = Some(Default::default()),
            Act::Color => self.color_dialog = Some(self.last_color),
            Act::AddProperty => {
                self.add_dialog = Some(AddDialog {
                    kind: "IfcLabel".into(),
                    ..Default::default()
                })
            }
            Act::Delete => self.delete_selected(),
            Act::Clear => {
                self.doc.selected.clear();
                self.doc.focus = None;
            }
            Act::Everything => self.show_everything(),
        }
    }

    /// What is selected, and the way out.
    pub fn selection_title(&mut self, ui: &mut egui::Ui, text: String) {
        let right = egui::Layout::right_to_left(egui::Align::Center);
        let size = egui::vec2(ui.available_width(), 28.0);
        ui.allocate_ui_with_layout(size, right, |ui| {
            let b = egui::Button::new((icons::icon(icons::CLOSE), "Deselect"));
            if ui.add(b).on_hover_text("Esc").clicked() {
                self.act(Act::Clear);
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add(egui::Label::new(egui::RichText::new(text).heading()).truncate());
            });
        });
    }

    /// The buttons at the top of the right panel: first those that only look, then those that
    /// change the file.
    pub fn act_buttons(&mut self, ui: &mut egui::Ui) {
        let info = self.menu_info();
        let mut act = None;
        let looking = [
            ("Zoom to", icons::ZOOM, "F", Some(Act::Zoom)),
            ("Hide", icons::HIDE, "H", Some(Act::Hide)),
            (
                "Show only",
                icons::ONLY,
                "Hide everything else (I)",
                Some(Act::Only),
            ),
            (
                "Select similar",
                icons::SIMILAR,
                "Everything that has the same data as this one",
                None,
            ),
        ];
        let changing = [
            (
                "Colour…",
                icons::PAINT,
                "Written to the file on saving (C)",
                Some(Act::Color),
            ),
            (
                "Move, turn, copy…",
                icons::MOVE,
                "By a distance, as measured, or by an angle (G)",
                Some(Act::Place),
            ),
            (
                "Status",
                icons::STATUS,
                "Fabricated, delivered, erected…",
                None,
            ),
            (
                "Group",
                icons::GROUP,
                "Put them into a group with a name, or take them out",
                None,
            ),
            (
                "Document",
                icons::DOCUMENT,
                "Attach drawings, photos or web pages",
                None,
            ),
            (
                "Delete",
                icons::DELETE,
                "Nothing is lost: you can undo it, and your original file stays as it is (Del)",
                Some(Act::Delete),
            ),
        ];
        for row in [&looking[..], &changing[..3], &changing[3..]] {
            let width = ui.available_width() / row.len() as f32;
            // (In a narrow panel some names need two lines.)
            let long = row.iter().any(|t| {
                let mark = if t.3.is_none() { 16.0 } else { 6.0 };
                ribbon::text_width(ui, t.0, 12.0) + mark > width
            });
            let high = if long { 62.0 } else { 46.0 };
            let size = egui::vec2(ui.available_width(), high);
            let (all, _) = ui.allocate_exact_size(size, egui::Sense::hover());
            for (k, (text, icon, hint, a)) in row.iter().enumerate() {
                let at = all.min + egui::vec2(k as f32 * width, 0.0);
                let r = egui::Rect::from_min_size(at, egui::vec2(width, size.y));
                let tile = ribbon::Tile {
                    icon,
                    text,
                    on: None,
                    menu: a.is_none(),
                    red: *a == Some(Act::Delete),
                    size: [20.0, 12.0],
                };
                let r = tile.show(ui, r.shrink(1.0), true).on_hover_text(*hint);
                if let Some(a) = a {
                    if r.clicked() {
                        act = Some(a.clone());
                    }
                    continue;
                }
                let menu = egui::Popup::menu(&r).show(|ui| match *text {
                    "Status" => status_menu(ui, &info.statuses),
                    "Group" => join_menu(ui, &info),
                    "Document" => documents::document_menu(ui, &info),
                    _ => similar_menu(ui, &info),
                });
                act = act.or(menu.and_then(|m| m.inner));
            }
        }
        if let Some(a) = act {
            self.act(a);
        }
    }

    /// The right panel while nothing is selected.
    pub fn nothing_selected(&self, ui: &mut egui::Ui) {
        ui.heading("Nothing selected");
        ui.add_space(6.0);
        for (what, how) in [
            ("Select an element", "click it in 3D or in the table"),
            (
                "Select several",
                "Ctrl+click, or Select box in the Home tab",
            ),
            (
                "Select a whole group",
                "choose “Selects it” on the left, then click the group",
            ),
            ("See what you can do", "right-click an element"),
        ] {
            ui.strong(what);
            ui.label(how);
            ui.add_space(6.0);
        }
        if let Some(m) = &self.doc.model {
            ui.separator();
            ui.weak(self.doc.name());
            let n = m.products.len();
            ui.weak(format!("{} · {} objects", m.schema_id, fmt_n(n)));
        }
    }
}

/// The small triangle that opens a group.
fn arrow(ui: &mut egui::Ui, open: bool) -> bool {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(12.0, 18.0), egui::Sense::click());
    let resp = resp.on_hover_text("Show its elements here");
    let c = r.center();
    let p = |x: f32, y: f32| egui::pos2(c.x + x, c.y + y);
    let corners = match open {
        true => vec![p(-4.0, -2.5), p(4.0, -2.5), p(0.0, 3.5)],
        false => vec![p(-2.5, -4.0), p(3.5, 0.0), p(-2.5, 4.0)],
    };
    let color = ui.style().interact(&resp).fg_stroke.color;
    let shape = egui::Shape::convex_polygon(corners, color, egui::Stroke::NONE);
    ui.painter().add(shape);
    resp.clicked()
}

/// `named`: for a group with a name, which can be changed.
fn group_menu(ui: &mut egui::Ui, named: bool) -> Option<GroupDo> {
    let mut out = None;
    ui.set_min_width(180.0);
    let mut item = |ui: &mut egui::Ui, text: &str, a: GroupDo| {
        if ui.button(text).clicked() {
            out = Some(a);
            ui.close();
        }
    };
    item(ui, "Show only this group", GroupDo::Mode(Mode::Only));
    item(ui, "Fade the others", GroupDo::Mode(Mode::Fade));
    item(ui, "Hide this group", GroupDo::Hide);
    item(ui, "Zoom to it", GroupDo::Zoom);
    ui.separator();
    item(ui, "Select it", GroupDo::Mode(Mode::Select));
    item(ui, "Add to the selection", GroupDo::Add);
    item(ui, "Take out of the selection", GroupDo::Remove);
    if named {
        ui.separator();
        item(ui, "Put the selection into this group", GroupDo::Join);
        item(ui, "Take the selection out of this group", GroupDo::Leave);
        item(ui, "Rename…", GroupDo::Rename);
        item(ui, "Delete the group (keeps the elements)", GroupDo::Delete);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_words() {
        assert_eq!(plain_class("IfcElementAssembly"), "Element assembly");
        assert_eq!(plain_class("IfcBeam"), "Beam");
        assert_eq!(plain_class("Other"), "Other");
    }

    #[test]
    fn pasted_guids() {
        let (a, b) = ("0tKac4XvD1$Rk_ZZZZZZZZ", "3VTFqLhXvD1RkAAAAAAAAA");
        let text = format!("{a}, {b}\n\"{a}\"");
        assert_eq!(only_guids(&text), Some([a, b].into()));
        assert_eq!(only_guids("HEA200"), None);
        assert_eq!(only_guids(&format!("{a} beam")), None);
        assert_eq!(only_guids("  "), None);
    }
}
