//! The first page, help, and the question before unsaved changes are lost.

use super::*;

/// What waits for an answer about unsaved changes.
pub enum Leave {
    Quit,
    Open(PathBuf),
}

const RECENT: &str = "recent.txt";

/// The files opened last, newest first.
pub fn recent() -> Vec<PathBuf> {
    let text = setting_path(RECENT).and_then(|p| std::fs::read_to_string(p).ok());
    let text = text.unwrap_or_default();
    text.lines().map(PathBuf::from).collect()
}

fn remember(list: &[PathBuf]) {
    let Some(to) = setting_path(RECENT) else {
        return;
    };
    let lines: Vec<String> = list.iter().map(|p| p.display().to_string()).collect();
    let res = std::fs::create_dir_all(to.parent().unwrap_or(&to))
        .and_then(|_| std::fs::write(&to, lines.join("\n")));
    if let Err(e) = res {
        log(&format!("could not save the list of recent files: {e}"));
    }
}

fn file_name(p: &std::path::Path) -> String {
    p.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

const TASKS: &[(&str, &str)] = &[
    (
        "Find a button",
        "The tabs at the top hold everything: Home to select and look closer, View for how the \
         model looks, Check to find problems and plan, Export for Excel, pictures, drawings and \
         files. Or type what you want in Find a command, for example pdf or weight. What you can \
         do with the selected elements is on the right.",
    ),
    (
        "Make the window light or dark",
        "View, then Light window. Light background there is for the 3D view.",
    ),
    (
        "Delete a kind of element (for example furniture)",
        "On the left choose Organise by Class and “Selects it”. Click the class, then Delete on \
         the right. Save as… writes a new file; your original never changes.",
    ),
    (
        "See only one material, storey or phase",
        "Choose Material, Structure or Phase on the left (More… has every property), and “Shows \
         only it” or “Fades others”. Click a group; tick several to see them together. Then \
         choose another property to narrow it down further.",
    ),
    (
        "Get everything back",
        "Click Show everything (left, or in the line above the 3D view). The line above the 3D view tells \
         what is filtered or hidden.",
    ),
    (
        "Colour the model by a property",
        "Organise by it and tick Colours. This is only for viewing. To change the colour in the \
         file, select elements and click Colour….",
    ),
    (
        "Move or copy elements",
        "Select them and click Move, turn, copy… on the right. Type how far, or first use Measure \
         from a point of the element to where it should go and click As measured. Parts, \
         openings and the doors in them go along. Copies are selected at once, to go on with them.",
    ),
    (
        "Turn elements",
        "Select them, click Move, turn, copy… on the right, and then Turn. Type the angle. They \
         turn around their middle, or around the first point of your last measurement.",
    ),
    (
        "Give the file its lengths, areas, volumes and weights",
        "Export, then Write quantities…. They are calculated from the 3D shapes, and are \
         there for other programs after saving.",
    ),
    (
        "Find something",
        "Type a name, tag or GlobalId in the search box on the left. Advanced search combines \
         conditions, for example Length > 6000.",
    ),
    (
        "Select everything like this element",
        "Click it, then Select similar on the right (or right-click). Choose what must match… lets \
         you tick any of its data, for example Profile and Length. Your last choices stay in the \
         menu.",
    ),
    (
        "Select whole assemblies",
        "Turn on Assemblies in the Home tab (A). A click then selects the assembly with all its \
         parts. Turn it off to select single elements. The list of parts is on the right.",
    ),
    (
        "Keep a group of elements",
        "Select them, then Group > New group… on the right (or right-click). Organise by Groups \
         on the left finds it again. Right-click a group there to change, rename or delete it.",
    ),
    (
        "Follow the work: fabricated, delivered, erected",
        "Select elements, then Status on the right. Organise by Status on the left shows the \
         model in these colours, and how many there are of each.",
    ),
    (
        "Walk through the model",
        "Home, then Walk (W), and click a floor to stand on it. Drag to look around, walk with the arrow \
         keys. Stairs are followed; walls do not stop you. Esc ends it.",
    ),
    (
        "Attach drawings, photos or web pages",
        "Select elements, then Document on the right. The links are saved in the IFC file; keep \
         the documents in the folder of the model, so that others find them too.",
    ),
    (
        "Find what is missing or wrong",
        "Check, then Check rules…: choose which elements, and what they must have. Those that fail \
         turn red, and Select them lets you change them all at once. Rules of a client come as IDS \
         files: Open IDS….",
    ),
    (
        "Tell others about a problem",
        "Home, then Notes (N) and New note: turn the view, draw arrows and texts on it, write what is wrong. \
         Notes are kept next to the model. Save as BCF… makes a file that Trimble Connect, \
         BIMcollab and others can open; Open BCF… shows theirs.",
    ),
    (
        "Go on where I stopped",
        "Open the same model: a line above the 3D view offers the view, sections, measurements, \
         labels, other files, and what was hidden. Changes to the model itself are only kept by \
         Save as….",
    ),
    (
        "Make a drawing for paper or AutoCAD",
        "Export, then Drawing…. With Section switched on you can choose a cut, else a \
         side of the model. Save it as PDF (to scale) or DXF (full size in millimetres). What you \
         measured with Measure is drawn as dimensions.",
    ),
    (
        "Write the name, tag or status on the elements",
        "View, then Labels (L) and choose what they say. They also go into a \
         picture. Only elements that can be seen get one; zoom in for more.",
    ),
    (
        "See the grid lines (A, B, 1, 2) or the axis of a road",
        "View, then Grids and axes. The names stay in the picture when you zoom in, so you always \
         know where you are. The button is grey if the file has none.",
    ),
    (
        "See the lines and texts that were drawn in the model",
        "View, then Lines and texts. Click one to select it, for example to colour, hide or delete it. The \
         button is grey if the file has none.",
    ),
    (
        "Change a name, tag or property",
        "Select one or more elements. On the right, type the new value and click Apply, or \
         double-click a property.",
    ),
    (
        "Change many values in Excel",
        "Export, then Export table…. Change it in Excel, then click Import changes… next to it.",
    ),
    (
        "Cut the model open",
        "Home, then Section (X). Click a face: the model is cut there. Drag the scissors to move the \
         cut; right-click them to flip or remove it. Add a cut makes one more, and Other cuts has a \
         cut at a height (like a floor plan) and a box. The file does not change.",
    ),
    (
        "Measure the model",
        "Home, then Measure (M). Its choices appear above the 3D view; the cross there, or the \
         button again, stops.",
    ),
    (
        "Compare the model with a laser scan",
        "Add file… opens point clouds (LAS, LAZ, E57, PLY, XYZ, PTS). Place… on the left moves the \
         scan to the model, and Measure (M) finds its points.",
    ),
    (
        "Plan the build order",
        "Check, then Build sequence…. Select elements, click New step, and move the time slider.",
    ),
    (
        "Undo a mistake",
        "Ctrl+Z, as often as you need; Ctrl+Y does it again.",
    ),
    (
        "Get changes back after the app or the computer stopped",
        "Open the same file again and click Bring them back. The app keeps your unsaved changes \
         by itself while you work.",
    ),
];

const KEYS: &[(&str, &str)] = &[
    ("Drag", "Turn the view"),
    ("Right-drag, or Shift+drag", "Move the view"),
    ("Wheel", "Zoom"),
    ("Click / Ctrl+click", "Select / select more"),
    ("Right-click", "What you can do with an element"),
    ("F", "Zoom to the selection, or to everything"),
    ("H", "Hide the selected elements"),
    ("I", "Show only the selected elements"),
    ("T", "Fade everything but the selection"),
    ("Shift+H", "Show everything"),
    ("C", "Colour the selected elements"),
    ("G", "Move, turn or copy the selected elements"),
    ("Del", "Delete the selected elements"),
    ("Esc", "Deselect, or cancel"),
    ("B", "Select with a box"),
    ("A", "Select whole assemblies on/off"),
    ("M", "Measure"),
    ("X", "Section: click a face, then drag the scissors"),
    ("L", "Labels"),
    ("V", "Saved views"),
    ("N", "Notes"),
    ("W", "Walk through the model"),
    ("P", "Parallel view"),
    ("Q", "Best shading"),
    ("Ctrl+F", "Search"),
    ("Ctrl+Shift+F", "Advanced search"),
    ("Ctrl+A", "Select everything that is shown"),
    ("Ctrl+Z / Ctrl+Y", "Undo / redo"),
    ("Ctrl+O / Ctrl+S", "Open / save as"),
    ("Ctrl+P", "Save a picture"),
];

impl Doc {
    /// Are there changes that were not saved?
    pub fn unsaved(&self) -> bool {
        !self.edits.is_empty() && self.saved_generation != Some(self.generation)
    }
}

impl App {
    pub fn opened(&mut self, path: &std::path::Path) {
        let path = std::path::absolute(path).unwrap_or(path.to_path_buf());
        self.recent.retain(|p| *p != path);
        self.recent.insert(0, path);
        self.recent.truncate(8);
        remember(&self.recent);
    }

    /// Opens a file instead of the open ones; asks first if changes would be lost.
    pub fn replace_file(&mut self, path: PathBuf) {
        if self.docs().iter().any(|d| d.unsaved()) {
            self.leaving = Some(Leave::Open(path));
        } else {
            self.open_file(path);
        }
    }

    /// Keeps the window open while there is something to lose.
    pub fn watch_close(&mut self, ctx: &egui::Context) {
        if !ctx.input(|i| i.viewport().close_requested()) || self.quit {
            return;
        }
        let writing = |b: &(String, f32)| b.0 == "Saving" || b.0 == "Merging";
        if self.busy.as_ref().is_some_and(writing) {
            self.status = "Still saving: please wait a moment.".into();
        } else if self.docs().iter().any(|d| d.unsaved()) {
            self.leaving = Some(Leave::Quit);
        } else {
            return;
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
    }

    pub fn leave_window(&mut self, ctx: &egui::Context) {
        if self.leaving.is_none() {
            return;
        }
        let docs = self.docs();
        let files = docs.iter().filter(|d| d.unsaved());
        let files: Vec<String> = files
            .map(|d| format!("{}: {} change(s)", d.name(), fmt_n(d.changes())))
            .collect();
        let (mut save, mut go, mut stay) = (false, false, false);
        let shown = egui::Modal::new(egui::Id::unique("unsaved")).show(ctx, |ui| {
            ui.heading("Changes are not saved");
            ui.add_space(4.0);
            for f in &files {
                ui.label(f);
            }
            ui.label("They are lost if you go on without saving.");
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                save = ui.button("Save as…").clicked();
                go = ui.button("Go on without saving").clicked();
                stay = ui.button("Cancel").clicked();
            });
        });
        stay |= shown.should_close();
        if save {
            // The file with changes, if it is another one.
            let key = self.docs().iter().find(|d| d.unsaved()).map(|d| d.key);
            if let Some(k) = key.filter(|&k| k != self.doc.key) {
                self.activate(k);
            }
            self.want_save = true;
        }
        if save || stay {
            self.leaving = None;
        } else if go {
            match self.leaving.take() {
                Some(Leave::Quit) => {
                    self.quit = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                Some(Leave::Open(p)) => self.open_file(p),
                None => {}
            }
        }
    }

    pub fn recent_menu(&mut self, ui: &mut egui::Ui) {
        let mut open = None;
        for p in &self.recent {
            if ui
                .button(file_name(p))
                .on_hover_text(p.display().to_string())
                .clicked()
            {
                open = Some(p.clone());
            }
        }
        if let Some(p) = open {
            self.replace_file(p);
        }
    }

    /// The page without a file.
    pub fn start_page(&mut self, ui: &mut egui::Ui) {
        let mut open = None;
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space((ui.available_height() * 0.10).max(10.0));
                    let size = egui::vec2(64.0, 64.0);
                    let (r, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                    let c = ui.visuals().strong_text_color();
                    let blue = look::accent(ui.visuals().dark_mode);
                    icons::draw(ui.painter(), r, icons::MODEL, c, blue);
                    let title = egui::RichText::new("IFC-Rustify").font(look::bold(30.0));
                    ui.label(title.strong());
                    ui.label("View and edit large IFC models");
                    ui.add_space(20.0);
                    if let Some((stage, f)) = &self.busy {
                        let bar = egui::ProgressBar::new(*f).desired_width(360.0);
                        ui.add(bar.text(format!("{stage}… {:.0}%", f * 100.0)));
                        return;
                    }
                    let text = egui::RichText::new("Open an IFC file…").font(look::bold(18.0));
                    let b = egui::Button::new(text.color(egui::Color32::WHITE))
                        .fill(egui::Color32::from_rgb(0, 98, 190))
                        .min_size(egui::vec2(260.0, 46.0));
                    if ui.add(b).clicked() {
                        self.pick_and_open();
                    }
                    ui.add_space(4.0);
                    ui.weak("or drop a file on this window");
                    if !self.rescued.is_empty() {
                        ui.add_space(20.0);
                        ui.strong("Not saved the last time");
                        for h in &self.rescued {
                            let text = format!(
                                "{}: bring back {} change(s) of {}",
                                file_name(&h.path),
                                fmt_n(h.changes),
                                h.date
                            );
                            let r = ui.link(text);
                            if r.on_hover_text(h.path.display().to_string()).clicked() {
                                open = Some(h.path.clone());
                            }
                        }
                    }
                    if !self.recent.is_empty() {
                        ui.add_space(20.0);
                        ui.strong("Opened before");
                        ui.add_space(4.0);
                        for p in &self.recent {
                            let dir = file_name(p.parent().unwrap_or(p));
                            let dir = egui::RichText::new(dir).small().weak();
                            let b = egui::Button::new((icons::icon(icons::FILE), file_name(p)))
                                .shortcut_text(dir)
                                .truncate()
                                .frame_when_inactive(false);
                            let r = ui.add_sized([520.0, 26.0], b);
                            if r.on_hover_text(p.display().to_string()).clicked() {
                                open = Some(p.clone());
                            }
                        }
                    }
                    ui.add_space(24.0);
                    for t in [
                        "Top: everything you can do, in four tabs; or type it in Find a command",
                        "Left: find elements and choose what is shown",
                        "Middle: the model; right-click an element to see what you can do",
                        "Right: data of the selected elements, to change or delete them",
                        "Save as… writes a new file. Your original never changes.",
                    ] {
                        ui.weak(t);
                    }
                    ui.add_space(10.0);
                    let b = egui::Button::new((icons::icon(icons::HELP), "How do I…?"));
                    if ui.add(b).clicked() {
                        self.help = true;
                    }
                });
            });
        if let Some(p) = open {
            self.open_file(p);
        }
    }

    pub fn help_window(&mut self, ctx: &egui::Context) {
        let height = ctx.content_rect().height() - 230.0;
        egui::Window::new("Help")
            .open(&mut self.help)
            .default_pos([322.0, 160.0])
            .default_size([560.0, height.min(620.0)])
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.heading("How do I…");
                    for (k, (task, how)) in TASKS.iter().enumerate() {
                        egui::CollapsingHeader::new(*task)
                            .default_open(k < 3)
                            .show(ui, |ui| ui.label(*how));
                    }
                    ui.add_space(8.0);
                    ui.heading("Mouse and keys");
                    egui::Grid::new("keys").striped(true).show(ui, |ui| {
                        for (key, what) in KEYS {
                            ui.strong(*key);
                            ui.label(*what);
                            ui.end_row();
                        }
                    });
                    ui.add_space(8.0);
                    ui.weak(format!("IFC-Rustify {}", env!("CARGO_PKG_VERSION")));
                    ui.hyperlink("https://github.com/Alireza-9631/IFC-Rustify");
                });
            });
    }
}
