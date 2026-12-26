//! The buttons at the top: files and undo, and all other commands in a few tabs with named groups.

use super::*;
use egui::{pos2, vec2, Rect};

/// What a button at the top does.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Cmd {
    // Always there.
    Open,
    AddFile,
    Save,
    Undo,
    Redo,
    // Home.
    SelectBox,
    Assemblies,
    Conditions,
    MoreSelect,
    Fit,
    Section,
    Measure,
    Walk,
    Views,
    Notes,
    // View.
    Labels,
    FileColours,
    FadeOthers,
    Rooms,
    Grids,
    Texts,
    Shading,
    Parallel,
    LightView,
    Table,
    Types,
    LightWindow,
    // Check.
    Rules,
    Clash,
    Versions,
    Sequence,
    // Export.
    ExportTable,
    ImportTable,
    Columns,
    Picture,
    Drawing,
    Gltf,
    Split,
    Merge,
    Quantities,
    // On the right, for the selected elements.
    Hide,
    Only,
    Colour,
    Place,
    AddProperty,
    Delete,
    Everything,
}

pub struct Item {
    pub cmd: Cmd,
    pub icon: Icon,
    pub text: &'static str,
    pub hint: &'static str,
    pub key: &'static str,
    /// Other words to find it by.
    words: &'static str,
}

const fn item(
    cmd: Cmd,
    icon: Icon,
    text: &'static str,
    key: &'static str,
    hint: &'static str,
    words: &'static str,
) -> Item {
    Item {
        cmd,
        icon,
        text,
        hint,
        key,
        words,
    }
}

type Group = (&'static str, &'static [Item]);

const TABS: &[(&str, &[Group])] = &[
    (
        "Home",
        &[
            (
                "Select",
                &[
                    item(
                        Cmd::SelectBox,
                        icons::BOX,
                        "Select box",
                        "B",
                        "Drag a box to select.\n\
                         Left to right: elements fully inside.\n\
                         Right to left: elements the box touches.\n\
                         Ctrl: add to selection · Alt: remove from selection",
                        "window rectangle several",
                    ),
                    item(
                        Cmd::Assemblies,
                        icons::ASSEMBLY,
                        "Assemblies",
                        "A",
                        "On: a click selects the whole assembly. Off: only the element.",
                        "parts whole",
                    ),
                    item(
                        Cmd::Conditions,
                        icons::CONDITIONS,
                        "By conditions…",
                        "Ctrl+Shift+F",
                        "Several conditions on any property, for example Length > 6000",
                        "advanced search filter find query",
                    ),
                    item(
                        Cmd::MoreSelect,
                        icons::CURSOR,
                        "More",
                        "",
                        "Select everything, the others, or what you changed",
                        "all none invert deselect",
                    ),
                ],
            ),
            (
                "Look closer",
                &[
                    item(
                        Cmd::Fit,
                        icons::FIT,
                        "Zoom to fit",
                        "F",
                        "Zoom to the selection, or to everything",
                        "center whole",
                    ),
                    item(
                        Cmd::Section,
                        icons::SECTION,
                        "Section",
                        "X",
                        "Cut the model open: click a face, then drag the scissors",
                        "cut clip plane box scissors",
                    ),
                    item(
                        Cmd::Measure,
                        icons::MEASURE,
                        "Measure",
                        "M",
                        "Measure between points, lines and surfaces",
                        "distance length angle area dimension coordinates ruler",
                    ),
                    item(
                        Cmd::Walk,
                        icons::WALK,
                        "Walk",
                        "W",
                        "Go through the model like a person",
                        "fly inside",
                    ),
                ],
            ),
            (
                "Remember",
                &[
                    item(
                        Cmd::Views,
                        icons::VIEWS,
                        "Saved views",
                        "V",
                        "Keep this view, or go back to one you kept",
                        "camera viewpoint bookmark",
                    ),
                    item(
                        Cmd::Notes,
                        icons::NOTES,
                        "Notes",
                        "N",
                        "Notes with drawings on the view, also to and from BCF files",
                        "bcf issue comment problem",
                    ),
                ],
            ),
        ],
    ),
    (
        "View",
        &[
            (
                "In the model",
                &[
                    item(
                        Cmd::Labels,
                        icons::LABEL,
                        "Labels",
                        "L",
                        "Write the name, tag, status or another property on elements",
                        "text tag names",
                    ),
                    item(
                        Cmd::FileColours,
                        icons::COLOURS,
                        "File colours",
                        "",
                        "On: the colours from the file. Off: a colour for each class",
                        "color",
                    ),
                    item(
                        Cmd::FadeOthers,
                        icons::FADE,
                        "Fade others",
                        "T",
                        "Everything but the selection is see-through",
                        "transparent ghost x-ray",
                    ),
                    item(
                        Cmd::Rooms,
                        icons::ROOMS,
                        "Rooms",
                        "",
                        "Show rooms (spaces)",
                        "space ifcspace",
                    ),
                    item(
                        Cmd::Grids,
                        icons::GRIDS,
                        "Grids and axes",
                        "",
                        "Show the grid lines and road axes of the file with their names. Grey: the \
                         file has none",
                        "grid lines axis alignment road railway gridline ifcgrid",
                    ),
                    item(
                        Cmd::Texts,
                        icons::TEXTS,
                        "Lines and texts",
                        "",
                        "Show the lines, coloured areas and texts that were drawn in the model \
                         (annotations). Click one to select it. Grey: the file has none",
                        "annotation annotations text dimension note drawing 2d symbol ifcannotation",
                    ),
                ],
            ),
            (
                "3D picture",
                &[
                    item(
                        Cmd::Shading,
                        icons::SHADING,
                        "Best shading",
                        "Q",
                        "Soft shadows and edge lines. Turn off for slow graphics cards",
                        "quality shadow slow fast",
                    ),
                    item(
                        Cmd::Parallel,
                        icons::PARALLEL,
                        "Parallel",
                        "P",
                        "As in drawings: things don't get smaller further away",
                        "orthographic perspective",
                    ),
                    item(
                        Cmd::LightView,
                        icons::SUN,
                        "Light background",
                        "",
                        "A light background behind the model",
                        "white bright",
                    ),
                ],
            ),
            (
                "Window",
                &[
                    item(
                        Cmd::Table,
                        icons::TABLE,
                        "Table",
                        "",
                        "The table of elements under the 3D view",
                        "list",
                    ),
                    item(
                        Cmd::Types,
                        icons::TYPES,
                        "Type objects",
                        "",
                        "Also list IFC types, which have no place in the building themselves",
                        "ifctype",
                    ),
                    item(
                        Cmd::LightWindow,
                        icons::WINDOW,
                        "Light window",
                        "",
                        "Light or dark colours for the window",
                        "theme dark mode appearance white",
                    ),
                ],
            ),
        ],
    ),
    (
        "Check",
        &[
            (
                "Find problems",
                &[
                    item(
                        Cmd::Rules,
                        icons::RULES,
                        "Check rules…",
                        "",
                        "Find elements without a name, material or property; also IDS files",
                        "missing validate quality",
                    ),
                    item(
                        Cmd::Clash,
                        icons::CLASH,
                        "Clash check…",
                        "",
                        "Find elements that run into each other",
                        "collision conflict",
                    ),
                    item(
                        Cmd::Versions,
                        icons::COMPARE,
                        "Compare versions…",
                        "",
                        "See what was added, removed and changed between two files",
                        "difference two revision",
                    ),
                ],
            ),
            (
                "Plan",
                &[item(
                    Cmd::Sequence,
                    icons::SEQUENCE,
                    "Build sequence…",
                    "",
                    "Phases with dates; play them on a time slider",
                    "4d schedule time construction order",
                )],
            ),
        ],
    ),
    (
        "Export",
        &[
            (
                "Excel",
                &[
                    item(
                        Cmd::ExportTable,
                        icons::TABLE_OUT,
                        "Export table…",
                        "",
                        "Save what the table shows as .xlsx or .csv",
                        "excel csv spreadsheet",
                    ),
                    item(
                        Cmd::ImportTable,
                        icons::TABLE_IN,
                        "Import changes…",
                        "",
                        "Take over names, tags and properties that you changed in an exported table",
                        "excel csv spreadsheet",
                    ),
                    item(
                        Cmd::Columns,
                        icons::COLUMNS,
                        "Columns, totals…",
                        "",
                        "Choose what the table shows: lengths, weights, any property; with sums",
                        "excel quantity takeoff sum",
                    ),
                ],
            ),
            (
                "Pictures and 3D",
                &[
                    item(
                        Cmd::Picture,
                        icons::PICTURE,
                        "Picture…",
                        "Ctrl+P",
                        "Save this 3D view as a picture in high resolution",
                        "png image screenshot print",
                    ),
                    item(
                        Cmd::Drawing,
                        icons::DRAWING,
                        "Drawing…",
                        "",
                        "A section or side view with lines, to scale, as PDF or DXF",
                        "pdf dxf autocad plan paper print",
                    ),
                    item(
                        Cmd::Gltf,
                        icons::CUBE,
                        "3D file…",
                        "",
                        "glTF: for PowerPoint, Blender, web pages, games and VR",
                        "gltf glb blender powerpoint",
                    ),
                ],
            ),
            (
                "IFC file",
                &[
                    item(
                        Cmd::Split,
                        icons::SPLIT,
                        "Split into files…",
                        "",
                        "Save the selection, or each storey, phase, …, as its own file",
                        "part extract",
                    ),
                    item(
                        Cmd::Merge,
                        icons::MERGE,
                        "Merge files…",
                        "",
                        "Save the open files as one IFC, each where it is placed.\n\
                         First open the others with Add file…",
                        "join combine one",
                    ),
                    item(
                        Cmd::Quantities,
                        icons::QUANTITIES,
                        "Write quantities…",
                        "",
                        "Length, surface, volume and weight into the file, for programs that only \
                         read them",
                        "takeoff mass weight area volume",
                    ),
                ],
            ),
        ],
    ),
];

/// Those with their own place, to be found by the search too.
const ELSEWHERE: &[Group] = &[
    (
        "Top row",
        &[
            item(
                Cmd::Open,
                icons::OPEN,
                "Open…",
                "Ctrl+O",
                "Open an IFC file",
                "load",
            ),
            item(
                Cmd::AddFile,
                icons::ADD_FILE,
                "Add file…",
                "",
                "Show another IFC file or a point cloud (LAS, LAZ, E57, PLY, XYZ, PTS) together \
                 with this one",
                "scan laser link second",
            ),
            item(
                Cmd::Save,
                icons::SAVE,
                "Save as…",
                "Ctrl+S",
                "Save your changes to a new file; the original stays as it is",
                "write export ifc",
            ),
            item(Cmd::Undo, icons::UNDO, "Undo", "Ctrl+Z", "", "back mistake"),
            item(Cmd::Redo, icons::REDO, "Redo", "Ctrl+Y", "", "again"),
        ],
    ),
    (
        "Selected elements",
        &[
            item(
                Cmd::Hide,
                icons::HIDE,
                "Hide",
                "H",
                "Hide the selected elements",
                "invisible",
            ),
            item(
                Cmd::Only,
                icons::ONLY,
                "Show only",
                "I",
                "Hide everything but the selected elements",
                "isolate",
            ),
            item(
                Cmd::Colour,
                icons::PAINT,
                "Colour…",
                "C",
                "Give the selected elements a colour in the file",
                "color paint",
            ),
            item(
                Cmd::Place,
                icons::MOVE,
                "Move, turn, copy…",
                "G",
                "By a distance, as measured, or by an angle",
                "rotate duplicate shift place",
            ),
            item(
                Cmd::AddProperty,
                icons::ADD,
                "Add property…",
                "",
                "A property of your own, or a standard IFC one",
                "attribute data pset",
            ),
            item(
                Cmd::Delete,
                icons::DELETE,
                "Delete",
                "Del",
                "Nothing is lost: you can undo it, and your original file stays as it is",
                "remove erase",
            ),
        ],
    ),
    (
        "Left panel",
        &[item(
            Cmd::Everything,
            icons::EYE,
            "Show everything",
            "Shift+H",
            "Clear all filters, and show what was hidden",
            "reset unhide all visible",
        )],
    ),
];

/// Every command, with the tab and the group it is in.
fn places() -> impl Iterator<Item = (Option<&'static str>, &'static str, &'static Item)> {
    let tabs = TABS
        .iter()
        .flat_map(|(tab, groups)| groups.iter().map(move |g| (Some(*tab), g)));
    let rest = ELSEWHERE.iter().map(|g| (None, g));
    tabs.chain(rest)
        .flat_map(|(tab, (group, items))| items.iter().map(move |i| (tab, *group, i)))
}

pub fn items() -> impl Iterator<Item = &'static Item> {
    places().map(|p| p.2)
}

fn of(cmd: Cmd) -> &'static Item {
    items()
        .find(|i| i.cmd == cmd)
        .expect("every command is listed")
}

/// What fits the typed words, the best first.
fn find(text: &str) -> Vec<(Option<&'static str>, &'static str, &'static Item)> {
    let text = text.to_lowercase();
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<_> = places()
        .filter_map(|p| {
            let i = p.2;
            let name = i.text.to_lowercase();
            let all = format!("{name} {} {} {}", i.words, i.hint, p.1).to_lowercase();
            let fits = words.iter().all(|w| all.contains(w));
            let whole = |c: char| !c.is_alphanumeric();
            let rank = if name.split(whole).next() == Some(words[0]) {
                0
            } else if name.starts_with(words[0]) {
                1
            } else if words.iter().all(|w| name.contains(w)) {
                2
            } else if words.iter().all(|w| i.words.contains(w)) {
                3
            } else {
                4
            };
            fits.then_some((rank, p))
        })
        .collect();
    out.sort_by_key(|p| p.0);
    out.into_iter().map(|p| p.1).take(8).collect()
}

/// The tab that is open, and what is typed in the search for commands.
#[derive(Default)]
pub struct Ribbon {
    tab: usize,
    search: String,
}

/// How a button with an icon above its text looks.
pub struct Tile {
    pub icon: Icon,
    pub text: &'static str,
    pub on: Option<bool>,
    pub menu: bool,
    pub red: bool,
    /// Size of the icon and of the letters.
    pub size: [f32; 2],
}

impl Tile {
    pub fn show(self, ui: &mut egui::Ui, r: Rect, enabled: bool) -> egui::Response {
        let id = ui.scope_id().with(("tile", self.text));
        // (Not switched off for egui, so that it can still tell what it is for.)
        let sense = match enabled {
            true => egui::Sense::click(),
            false => egui::Sense::hover(),
        };
        let resp = ui.interact(r, id, sense);
        resp.widget_info(|| match self.on {
            Some(on) => egui::WidgetInfo::selected(egui::Role::Button, enabled, on, self.text),
            None => egui::WidgetInfo::labeled(egui::Role::Button, enabled, self.text),
        });
        let on = self.on == Some(true);
        let look = *ui.style().interact(&resp);
        let v = ui.visuals();
        let mut color = look.text_color();
        if on {
            color = v.selection.stroke.color;
        } else if self.red {
            color = look::red(ui);
        }
        if !enabled {
            color = color.gamma_multiply(0.45);
        }
        let radius = egui::CornerRadius::same(6);
        if on {
            ui.painter().rect_filled(r, radius, v.selection.bg_fill);
        } else if enabled && (resp.hovered() || resp.has_focus()) {
            ui.painter().rect_filled(r, radius, look.weak_bg_fill);
        }
        let [icon, letters] = self.size;
        let place = Rect::from_center_size(
            pos2(r.center().x, r.top() + 5.0 + icon / 2.0),
            vec2(icon, icon),
        );
        let second = match (enabled, on) {
            (true, false) if !self.red => look::accent(v.dark_mode),
            _ => color,
        };
        icons::draw(ui.painter(), place, self.icon, color, second);
        let mut job = egui::text::LayoutJob::simple(
            self.text.into(),
            egui::FontId::proportional(letters),
            color,
            r.width() - if self.menu { 14.0 } else { 4.0 },
        );
        job.halign = egui::Align::Center;
        let g = ui.painter().layout_job(job);
        let shift = if self.menu { -4.0 } else { 0.0 };
        let top = pos2(r.center().x + shift, place.bottom() + 2.0);
        let right = top.x + g.rect.right();
        let middle = top.y + letters * 0.72;
        ui.painter().galley(top, g, color);
        if self.menu {
            let p = |x: f32, y: f32| pos2(right + 7.0 + x, middle + y);
            let l = vec![p(-3.0, -1.5), p(0.0, 1.5), p(3.0, -1.5)];
            let line = egui::Stroke::new(1.3, color);
            ui.painter().add(egui::Shape::line(l, line));
        }
        resp
    }
}

pub fn text_width(ui: &egui::Ui, text: &str, size: f32) -> f32 {
    let font = egui::FontId::proportional(size);
    let g = ui
        .painter()
        .layout_no_wrap(text.into(), font, egui::Color32::WHITE);
    g.rect.width()
}

/// The text to show when the mouse rests on a button.
fn hover(i: &Item) -> String {
    match (i.hint, i.key) {
        (h, "") => h.into(),
        ("", k) => k.into(),
        (h, k) => format!("{h} ({k})"),
    }
}

const TILE: [f32; 2] = [24.0, 12.0];

impl App {
    /// Is it switched on? `None`: it is not a switch.
    fn is_on(&self, c: Cmd) -> Option<bool> {
        let v = self.viewer.as_ref();
        Some(match c {
            Cmd::SelectBox => v.is_some_and(|v| v.box_mode),
            Cmd::Assemblies => self.whole,
            Cmd::Section => self.sections.on,
            Cmd::Measure => v.is_some_and(|v| v.measuring),
            Cmd::Walk => v.is_some_and(|v| v.walk.on),
            Cmd::Views => self.views.open,
            Cmd::Notes => self.notes.open,
            Cmd::Labels => self.labels.on,
            Cmd::FileColours => self.use_file_colors,
            Cmd::FadeOthers => self.fade_others,
            Cmd::Rooms => self.show_spaces,
            Cmd::Grids => v.is_some_and(|v| v.axes_shown() && v.has_axes()),
            Cmd::Texts => v.is_some_and(|v| v.drawn_shown() && v.has_drawn()),
            Cmd::Shading => v.is_some_and(|v| v.quality()),
            Cmd::Parallel => v.is_some_and(|v| v.parallel()),
            Cmd::LightView => v.is_some_and(|v| v.light_background()),
            Cmd::Table => self.show_table,
            Cmd::Types => self.show_types,
            Cmd::LightWindow => self.ctx.theme() == egui::Theme::Light,
            _ => return None,
        })
    }

    /// Can it be used now?
    fn can(&self, c: Cmd) -> bool {
        let idle = self.busy.is_none();
        let model = self.doc.model.is_some();
        match c {
            Cmd::Open => idle,
            Cmd::LightWindow => true,
            Cmd::Undo => !self.doc.edits.is_empty(),
            Cmd::Redo => !self.doc.redo.is_empty(),
            Cmd::Section => {
                model
                    && self
                        .viewer
                        .as_ref()
                        .is_some_and(|v| v.bounds()[0].is_finite())
            }
            Cmd::AddFile | Cmd::Save | Cmd::ExportTable | Cmd::ImportTable => model && idle,
            Cmd::Merge => model && idle && !self.others.is_empty(),
            Cmd::Hide | Cmd::Only | Cmd::Colour | Cmd::Place | Cmd::AddProperty | Cmd::Delete => {
                !self.doc.selected.is_empty()
            }
            Cmd::Everything => self.anything_off(),
            Cmd::Grids => self.viewer.as_ref().is_some_and(|v| v.has_axes()),
            Cmd::Texts => self.viewer.as_ref().is_some_and(|v| v.has_drawn()),
            _ => model,
        }
    }

    /// Does what a button or key stands for.
    pub fn run(&mut self, c: Cmd) {
        if !self.can(c) {
            return;
        }
        match c {
            Cmd::Open => self.pick_and_open(),
            Cmd::AddFile => {
                self.want_open = true;
                self.adding = true;
            }
            Cmd::Save => self.want_save = true,
            Cmd::Undo => self.undo(),
            Cmd::Redo => self.redo(),
            Cmd::Assemblies => self.set_whole(!self.whole),
            Cmd::Conditions => self.find_open = true,
            // (Opens a menu; found by the search, it shows where it is.)
            Cmd::MoreSelect => self.ribbon.tab = 0,
            Cmd::Fit => self.fit_3d(),
            Cmd::Section => {
                self.sections.switch();
                self.sections.on &= self.viewer.is_some();
            }
            Cmd::Views => self.views.open = !self.views.open,
            Cmd::Notes => self.notes.open = !self.notes.open,
            Cmd::Labels => self.labels.on = !self.labels.on,
            Cmd::FileColours => {
                self.use_file_colors = !self.use_file_colors;
                self.touch_3d();
            }
            Cmd::FadeOthers => {
                self.fade_others = !self.fade_others;
                self.touch_3d();
            }
            Cmd::Rooms => {
                self.show_spaces = !self.show_spaces;
                self.touch_3d();
            }
            Cmd::Table => {
                self.show_table = !self.show_table;
                save_setting(NO_TABLE, !self.show_table);
            }
            Cmd::Types => {
                self.show_types = !self.show_types;
                self.doc.filter_dirty = true;
            }
            Cmd::LightWindow => {
                let light = self.ctx.theme() == egui::Theme::Light;
                look::set_light(&self.ctx, !light);
            }
            Cmd::Rules => {
                self.close_sequence();
                self.open_checks();
            }
            Cmd::Clash => self.open_clashes(),
            Cmd::Versions => self.open_versions(),
            Cmd::Sequence => {
                self.open_sequence();
                self.load_find_names();
            }
            Cmd::ExportTable => self.layout.want_export = true,
            Cmd::ImportTable => self.layout.want_import = true,
            Cmd::Columns => {
                self.layout.open = true;
                self.show_table = true;
            }
            Cmd::Picture => self.open_picture(),
            Cmd::Drawing => self.open_drawing(),
            Cmd::Gltf => self.open_gltf(),
            Cmd::Split => self.open_split(),
            Cmd::Merge => self.open_merge(),
            Cmd::Quantities => self.open_takeoff(),
            Cmd::Hide => self.act(Act::Hide),
            Cmd::Only => self.act(Act::Only),
            Cmd::Colour => self.act(Act::Color),
            Cmd::Place => self.act(Act::Place),
            Cmd::AddProperty => self.act(Act::AddProperty),
            Cmd::Delete => self.act(Act::Delete),
            Cmd::Everything => self.act(Act::Everything),
            Cmd::SelectBox
            | Cmd::Measure
            | Cmd::Walk
            | Cmd::Shading
            | Cmd::Parallel
            | Cmd::Grids
            | Cmd::Texts
            | Cmd::LightView => {
                let Some(v) = self.viewer.as_mut() else {
                    return;
                };
                match c {
                    Cmd::SelectBox => v.box_mode = !v.box_mode,
                    Cmd::Measure => {
                        v.measuring = !v.measuring;
                        v.cancel_measure();
                    }
                    Cmd::Walk => v.set_walking(!v.walk.on),
                    Cmd::Shading => {
                        v.set_quality(!v.quality());
                        save_setting(SIMPLE_SHADING, !v.quality());
                    }
                    Cmd::Parallel => v.set_parallel(!v.parallel()),
                    Cmd::Grids => {
                        v.set_axes_shown(!v.axes_shown());
                        save_setting(GRIDS, v.axes_shown());
                    }
                    Cmd::Texts => {
                        v.set_drawn_shown(!v.drawn_shown());
                        save_setting(TEXTS, v.drawn_shown());
                    }
                    _ => {
                        v.set_light_background(!v.light_background());
                        save_setting(LIGHT_BACKGROUND, v.light_background());
                    }
                }
            }
        }
    }

    /// Files, undo, the tabs, the search for commands, and help.
    pub fn top_bar(&mut self, ui: &mut egui::Ui) {
        let model = self.doc.model.is_some();
        // In a narrow window some buttons have only their icon.
        let tight = ui.available_width() < 1080.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.spacing_mut().interact_size.y = 28.0;
            self.top_button(ui, Cmd::Open, false);
            ui.add_enabled_ui(self.busy.is_none() && !self.recent.is_empty(), |ui| {
                let b = match tight {
                    true => egui::Button::new(icons::icon(icons::RECENT)),
                    false => egui::Button::new((icons::icon(icons::RECENT), "Recent")),
                };
                let b = b.frame_when_inactive(false);
                let b = egui::containers::menu::MenuButton::from_button(b);
                let r = b.ui(ui, |ui| self.recent_menu(ui)).0;
                let on = ui.is_enabled();
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, on, "Recent"));
                r.on_hover_text("Recent: files you opened before");
            });
            if model {
                self.top_button(ui, Cmd::AddFile, false);
                self.top_button(ui, Cmd::Save, false);
                ui.separator();
                self.top_button(ui, Cmd::Undo, tight);
                self.top_button(ui, Cmd::Redo, tight);
                ui.separator();
                for (k, (name, _)) in TABS.iter().enumerate() {
                    if tab(ui, name, self.ribbon.tab == k).clicked() {
                        self.ribbon.tab = k;
                    }
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let r = if tight {
                    icons::button(ui, icons::HELP, "Help")
                } else {
                    let b = egui::Button::new((icons::icon(icons::HELP), "Help"));
                    ui.add(b.selected(self.help).frame_when_inactive(self.help))
                };
                if r.on_hover_text("How do I…? And all keys (F1)").clicked() {
                    self.help = !self.help;
                }
                if model {
                    self.command_search(ui);
                }
            });
        });
    }

    fn top_button(&mut self, ui: &mut egui::Ui, c: Cmd, small: bool) {
        let i = of(c);
        let hint = match c {
            Cmd::Undo => self.last_change().map(|t| format!("Undo {t} (Ctrl+Z)")),
            Cmd::Redo => {
                let last = self.doc.redo.last();
                last.map(|(e, b)| format!("Do {} again (Ctrl+Y)", change_text(e, b)))
            }
            _ => None,
        };
        // Changes that are not saved yet: the button stands out.
        let wanted = c == Cmd::Save && self.doc.unsaved();
        let can = self.can(c);
        let r = ui.add_enabled_ui(can, |ui| {
            if small {
                icons::button(ui, i.icon, i.text)
            } else {
                let b = egui::Button::new((icons::icon(i.icon), i.text));
                ui.add(b.selected(wanted).frame_when_inactive(wanted))
            }
        });
        let hint = hint.unwrap_or_else(|| hover(i));
        if r.inner
            .on_hover_text(&hint)
            .on_disabled_hover_text(&hint)
            .clicked()
        {
            self.run(c);
        }
    }

    /// Type what you want to do.
    fn command_search(&mut self, ui: &mut egui::Ui) {
        let width = (ui.available_width() - 34.0).clamp(60.0, 210.0);
        let field = egui::TextEdit::singleline(&mut self.ribbon.search)
            .hint_text("Find a command…")
            .desired_width(width);
        let r = ui.add(field);
        let r = r.on_hover_text("Type what you want to do, for example pdf, weight or cut");
        let (rect, _) = ui.allocate_exact_size(vec2(16.0, 16.0), egui::Sense::hover());
        let c = ui.visuals().weak_text_color();
        icons::draw(ui.painter(), rect, icons::SEARCH, c, c);
        if self.ribbon.search.trim().is_empty() {
            return;
        }
        let found = find(&self.ribbon.search);
        let mut run = None;
        let (enter, esc) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::Enter),
                i.key_pressed(egui::Key::Escape),
            )
        });
        if r.lost_focus() && enter {
            run = found.iter().map(|f| f.2).find(|i| self.can(i.cmd));
        }
        let mut open = true;
        egui::Popup::from_response(&r)
            .open_bool(&mut open)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .layout(egui::Layout::top_down_justified(egui::Align::Min))
            .width(330.0)
            .show(|ui| {
                if found.is_empty() {
                    ui.weak("Nothing found. Try another word, or see Help.");
                }
                for &(tab, group, i) in &found {
                    let place = tab.map_or(group.into(), |t| format!("{t} > {group}"));
                    let b = egui::Button::new((icons::icon(i.icon), i.text))
                        .shortcut_text(egui::RichText::new(place).small().weak());
                    let hint = hover(i);
                    let b = ui.add_enabled(self.can(i.cmd), b.frame_when_inactive(false));
                    if b.on_hover_text(&hint)
                        .on_disabled_hover_text(&hint)
                        .clicked()
                    {
                        run = Some(i);
                    }
                }
            });
        // (A click into the field itself is outside of the list.)
        if run.is_some() || (r.lost_focus() && esc) || (!open && !r.has_focus()) {
            self.ribbon.search.clear();
        }
        if let Some(i) = run {
            self.run(i.cmd);
        }
    }

    /// The commands of the open tab, in named groups.
    pub fn ribbon(&mut self, ui: &mut egui::Ui) {
        let (mut run, mut rects) = (None, Vec::new());
        let height = TILE[0] + 40.0;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(9.0, 3.0);
            for (name, items) in TABS[self.ribbon.tab].1 {
                let wide = |i: &Item| {
                    let more = if i.cmd == Cmd::MoreSelect { 26.0 } else { 14.0 };
                    (text_width(ui, i.text, TILE[1]) + more).max(58.0)
                };
                let widths: Vec<f32> = items.iter().map(wide).collect();
                let size = vec2(widths.iter().sum(), height);
                let (r, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                let mut x = r.left();
                for (i, w) in items.iter().zip(widths) {
                    let tile = Rect::from_min_size(pos2(x, r.top()), vec2(w, height - 16.0));
                    rects.push((i, tile.shrink2(vec2(1.0, 0.0))));
                    x += w;
                }
                let c = ui.visuals().weak_text_color();
                let font = egui::FontId::proportional(11.0);
                let at = r.center_bottom();
                ui.painter()
                    .text(at, egui::Align2::CENTER_BOTTOM, *name, font, c);
                let line = ui.visuals().widgets.noninteractive.bg_stroke;
                let y = r.top() + 4.0..=r.bottom() - 2.0;
                ui.painter().vline(r.right() + 4.5, y, line);
            }
        });
        for (i, r) in rects {
            let tile = Tile {
                icon: i.icon,
                text: i.text,
                on: self.is_on(i.cmd),
                menu: i.cmd == Cmd::MoreSelect,
                red: false,
                size: TILE,
            };
            let hint = hover(i);
            let resp = tile.show(ui, r, self.can(i.cmd));
            let resp = resp.on_hover_text(&hint);
            if i.cmd == Cmd::MoreSelect {
                egui::Popup::menu(&resp).show(|ui| self.select_menu(ui));
            } else if resp.clicked() {
                run = Some(i.cmd);
            }
        }
        if let Some(c) = run {
            self.run(c);
        }
    }

    fn select_menu(&mut self, ui: &mut egui::Ui) {
        ui.set_min_width(260.0);
        let any = !self.doc.selected.is_empty();
        let all = format!("All that is shown ({})", fmt_n(self.doc.filtered.len()));
        let b = egui::Button::new((icons::icon(icons::ALL), all));
        if ui.add(b.shortcut_text("Ctrl+A")).clicked() {
            self.select_all();
        }
        let b = egui::Button::new((icons::icon(icons::OTHERS), "The others instead"));
        if ui
            .add_enabled(any, b)
            .on_hover_text("All shown elements that are not selected now")
            .clicked()
        {
            let old = std::mem::take(&mut self.doc.selected);
            let others = self.doc.filtered.iter().filter(|p| !old.contains(p));
            self.doc.selected = others.copied().collect();
            self.doc.focus = self.doc.selected.iter().min().copied();
        }
        let b = egui::Button::new((icons::icon(icons::PENCIL), "What I changed"));
        if ui
            .add_enabled(!self.doc.edits.is_empty(), b)
            .on_hover_text("Elements with a changed attribute or property")
            .clicked()
        {
            self.quick_find("Changed", Op::Exists, "", FindAction::Select);
        }
        ui.separator();
        let b = egui::Button::new((icons::icon(icons::NOTHING), "Nothing"));
        if ui.add_enabled(any, b.shortcut_text("Esc")).clicked() {
            self.act(Act::Clear);
        }
    }
}

/// The name of a tab, with a line under the open one.
fn tab(ui: &mut egui::Ui, name: &str, on: bool) -> egui::Response {
    let size = vec2(text_width(ui, name, 15.0) + 22.0, 28.0);
    let (r, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, name));
    let v = ui.visuals();
    let accent = look::accent(v.dark_mode);
    if resp.hovered() || resp.has_focus() {
        let fill = v.widgets.hovered.weak_bg_fill;
        ui.painter()
            .rect_filled(r, egui::CornerRadius::same(5), fill);
    }
    let (font, color) = match on {
        true => (look::bold(15.0), v.strong_text_color()),
        false => (egui::FontId::proportional(15.0), v.text_color()),
    };
    ui.painter()
        .text(r.center(), egui::Align2::CENTER_CENTER, name, font, color);
    if on {
        let line = Rect::from_min_max(
            pos2(r.left() + 9.0, r.bottom() - 2.5),
            pos2(r.right() - 9.0, r.bottom()),
        );
        ui.painter().rect_filled(line, 1.0, accent);
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_once() {
        let all: Vec<Cmd> = items().map(|i| i.cmd).collect();
        let different: HashSet<Cmd> = all.iter().copied().collect();
        assert_eq!(all.len(), different.len());
        // Names are what screen readers say and what the search finds.
        let names: HashSet<&str> = items().map(|i| i.text).collect();
        assert_eq!(names.len(), all.len());
    }

    /// A window with a small model, without a 3D view.
    fn window() -> App {
        let ctx = egui::Context::default();
        look::set_up(&ctx);
        let mut app = App::new(ctx);
        let file = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../ifc-core/tests/data/small_ifc4.ifc"
        );
        let m = Arc::new(Model::open(Path::new(file), &|_, _| {}).unwrap());
        app.doc.file = Some(m.clone());
        app.doc.model = Some(m);
        app
    }

    fn frame(app: &mut App, width: f32, events: Vec<egui::Event>) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 700.0))),
            events,
            ..Default::default()
        };
        let ctx = app.ctx.clone();
        let _ = ctx.run_ui(input, |ui| {
            egui::Panel::top("top").show(ui, |ui| {
                app.top_bar(ui);
                app.ribbon(ui);
            });
        });
    }

    fn key(key: egui::Key) -> Vec<egui::Event> {
        let event = |pressed| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Default::default(),
        };
        vec![event(true), event(false)]
    }

    fn click(at: egui::Pos2) -> Vec<egui::Event> {
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        vec![egui::Event::PointerMoved(at), button(true), button(false)]
    }

    #[test]
    fn a_typed_command_is_done_with_enter() {
        let mut app = window();
        frame(&mut app, 1400.0, Vec::new());
        // Into the search field, right of the tabs.
        let field = pos2(1220.0, 16.0);
        frame(&mut app, 1400.0, click(field));
        let text = |t: &str| vec![egui::Event::Text(t.into())];
        frame(&mut app, 1400.0, text("saved views"));
        assert_eq!(app.ribbon.search, "saved views");
        frame(&mut app, 1400.0, Vec::new());
        assert!(!app.views.open);
        frame(&mut app, 1400.0, key(egui::Key::Enter));
        assert!(app.views.open);
        assert!(app.ribbon.search.is_empty());
        // Esc only leaves the search.
        frame(&mut app, 1400.0, click(field));
        frame(&mut app, 1400.0, text("notes"));
        frame(&mut app, 1400.0, key(egui::Key::Escape));
        assert!(app.ribbon.search.is_empty() && !app.notes.open);
    }

    #[test]
    fn what_cannot_be_done_is_off() {
        let mut app = window();
        for c in [Cmd::Undo, Cmd::Redo, Cmd::Merge, Cmd::Hide, Cmd::Delete] {
            assert!(!app.can(c), "{c:?}");
        }
        app.run(Cmd::Delete);
        assert!(app.doc.edits.is_empty());
        app.doc.selected.insert(5);
        assert!(app.can(Cmd::Delete));
        app.doc.model = None;
        for i in items() {
            let always = [Cmd::Open, Cmd::LightWindow, Cmd::Delete];
            let selected = [
                Cmd::Hide,
                Cmd::Only,
                Cmd::Colour,
                Cmd::Place,
                Cmd::AddProperty,
            ];
            if !always.contains(&i.cmd) && !selected.contains(&i.cmd) {
                assert!(!app.can(i.cmd), "{:?}", i.cmd);
            }
        }
    }

    #[test]
    fn commands_are_found() {
        let first = |t: &str| find(t).first().map(|f| f.2.cmd);
        assert_eq!(first("pdf"), Some(Cmd::Drawing));
        assert_eq!(first("cut"), Some(Cmd::Section));
        assert_eq!(first("Save"), Some(Cmd::Save));
        assert_eq!(first("weight"), Some(Cmd::Quantities));
        assert_eq!(first("clash check"), Some(Cmd::Clash));
        assert_eq!(first("rotate"), Some(Cmd::Place));
        assert_eq!(first("dark"), Some(Cmd::LightWindow));
        assert!(find("  ").is_empty());
        assert!(find("no such thing").is_empty());
    }
}
