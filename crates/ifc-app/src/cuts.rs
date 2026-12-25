//! Section: cuts through the model. Click a face to cut there, then drag the scissors.

use super::*;
use egui::{pos2, vec2, Color32, Pos2, Rect, Stroke, Vec2};
use glam::DVec3;

/// Cuts there can be at the same time, next to the six sides of the box.
pub const MAX_CUTS: usize = viewer::MAX_PLANES - 6;

/// The cuts of the 3D view and their controls.
#[derive(Default)]
pub struct Sections {
    pub on: bool,
    pub cuts: Vec<Cut>,
    /// The cut whose controls are shown.
    chosen: usize,
    pub clip: ClipBox,
    /// The next click in the 3D view chooses the face to cut at.
    pub pick_face: bool,
    drag: Option<Drag>,
}

/// One cut: what is above it, along the normal, is taken away.
pub struct Cut {
    /// Along X, Y or Z always the positive way, so that `pos` is a coordinate.
    pub normal: [f64; 3],
    pub pos: f64,
    /// Take away what is below instead of above.
    pub flip: bool,
    /// Where the scissors are.
    pub at: [f64; 3],
}

/// The scissors are being dragged.
struct Drag {
    from: f64,
    /// Where the cut would be if it could leave the model.
    pos: f64,
    /// The view is straight at the cut: moving up is moving away.
    straight: bool,
}

impl Cut {
    /// Takes away what is above this plane; the scissors are near `at`.
    pub fn new(p: viewer::Plane, at: [f64; 3]) -> Cut {
        let axis = (0..3).find(|k| p.normal[*k].abs() > 0.99999);
        let flip = axis.is_some_and(|k| p.normal[k] < 0.0);
        let mut normal = p.normal;
        if let Some(k) = axis {
            normal = [0.0; 3];
            normal[k] = 1.0;
        }
        let mut c = Cut {
            normal,
            pos: 0.0,
            flip,
            at,
        };
        c.move_to(if flip { -p.pos } else { p.pos });
        c
    }

    /// A cut across an axis, through the middle of a box.
    fn across(axis: usize, b: [f32; 6]) -> Cut {
        let mut normal = [0.0; 3];
        normal[axis] = 1.0;
        let at = middle(b);
        let pos = at[axis];
        Cut::new(viewer::Plane { normal, pos }, at)
    }

    pub fn move_to(&mut self, pos: f64) {
        let n = DVec3::from(self.normal);
        let at = DVec3::from(self.at);
        self.pos = pos;
        self.at = (at + n * (pos - n.dot(at))).to_array();
    }

    pub fn plane(&self) -> viewer::Plane {
        let s = if self.flip { -1.0 } else { 1.0 };
        viewer::Plane {
            normal: self.normal.map(|x| x * s),
            pos: self.pos * s,
        }
    }

    /// Lowest and highest position in the model.
    fn range(&self, b: [f32; 6]) -> [f64; 2] {
        let (mut lo, mut hi) = (0.0, 0.0);
        for k in 0..3 {
            let (x, y) = (
                self.normal[k] * b[k] as f64,
                self.normal[k] * b[k + 3] as f64,
            );
            lo += x.min(y);
            hi += x.max(y);
        }
        [lo.min(self.pos), hi.max(self.pos)]
    }

    pub fn name(&self) -> &'static str {
        match self.normal {
            [x, _, _] if x == 1.0 => "X",
            [_, y, _] if y == 1.0 => "Y",
            [_, _, z] if z == 1.0 => "Height",
            _ => "At a face",
        }
    }
}

fn middle(b: [f32; 6]) -> [f64; 3] {
    [0, 1, 2].map(|k| (b[k] as f64 + b[k + 3] as f64) / 2.0)
}

impl Sections {
    /// Adds a cut and shows its controls. False if there are too many.
    fn add(&mut self, c: Cut) -> bool {
        if self.cuts.len() >= MAX_CUTS {
            return false;
        }
        self.chosen = self.cuts.len();
        self.cuts.push(c);
        true
    }

    /// The planes of all cuts and of the box, as the viewer takes them.
    pub fn planes(&self) -> [Option<viewer::Plane>; viewer::MAX_PLANES] {
        let mut planes = [None; viewer::MAX_PLANES];
        if self.on {
            for (p, c) in planes.iter_mut().zip(self.cuts.iter().take(MAX_CUTS)) {
                *p = Some(c.plane());
            }
            if self.clip.on {
                planes[MAX_CUTS..].copy_from_slice(&self.clip.planes().map(Some));
            }
        }
        planes
    }

    /// Switches the cuts on or off. Without any yet, it asks for a face.
    pub fn switch(&mut self) {
        self.on = !self.on;
        self.pick_face = self.on && self.cuts.is_empty() && !self.clip.on;
        self.drag = None;
    }

    /// Cuts like these planes of a note, as far as there is room for them.
    pub fn cut_like(&mut self, planes: &[viewer::Plane], b: [f32; 6]) {
        *self = Sections::default();
        if planes.is_empty() || !b.iter().all(|x| x.is_finite()) {
            return;
        }
        self.on = true;
        let axis = |p: &viewer::Plane| (0..3).find(|k| p.normal[*k].abs() > 0.99999);
        // Both sides of all axes: a box.
        let side = |k: usize, up: bool| {
            let mut all = planes.iter().filter(|p| axis(p) == Some(k));
            all.any(|p| (p.normal[k] > 0.0) == up)
        };
        let boxed = (0..3).all(|k| side(k, true) && side(k, false));
        if boxed {
            self.clip.around(b);
            self.clip.on = true;
        }
        for p in planes {
            match axis(p) {
                Some(k) if boxed => {
                    let [lo, hi] = &mut self.clip.sides[k];
                    match p.normal[k] > 0.0 {
                        true => *hi = hi.min(p.pos),
                        false => *lo = lo.max(-p.pos),
                    }
                }
                _ => {
                    self.add(Cut::new(*p, middle(b)));
                }
            }
        }
        self.chosen = 0;
    }
}

/// The part of the model inside a box.
#[derive(Default)]
pub struct ClipBox {
    pub on: bool,
    /// Lowest and highest X, Y and Z.
    pub sides: [[f64; 2]; 3],
}

impl ClipBox {
    fn around(&mut self, b: [f32; 6]) {
        // A little room, so faces of the elements are not cut away.
        let room = (0..3).fold(0.0, |a: f64, k| a.max((b[k + 3] - b[k]) as f64)) * 0.02;
        self.sides = [0, 1, 2].map(|k| [b[k] as f64 - room, b[k + 3] as f64 + room]);
    }

    pub fn planes(&self) -> [viewer::Plane; 6] {
        [0, 1, 2, 3, 4, 5].map(|i| {
            let (k, s) = (i / 2, if i % 2 == 0 { -1.0 } else { 1.0 });
            let mut normal = [0.0; 3];
            normal[k] = s;
            viewer::Plane {
                normal,
                pos: self.sides[k][i % 2] * s,
            }
        })
    }
}

/// How far a cut moves for a move of the mouse. `way`: what moving the cut by 1 does on the screen;
/// `full`: the same seen from the side; `facing`: the cut faces the eye.
fn drag_by(mouse: Vec2, way: Vec2, full: f32, straight: bool, facing: bool) -> f64 {
    let way = if straight {
        vec2(0.0, if facing { full } else { -full })
    } else {
        way
    };
    // Almost straight at it a small move of the mouse must not throw the cut far away.
    let least = full * 0.1;
    (mouse.dot(way) / way.length_sq().max(least * least).max(1e-30)) as f64
}

impl App {
    /// A click while a face to cut at is asked for.
    pub fn cut_at(&mut self, element: Option<viewer::Elem>, at: [f32; 2]) {
        let Some(v) = self.viewer.as_ref() else {
            return;
        };
        let Some((hit, room)) = element.and_then(|e| v.face_at(e, at)) else {
            self.status = "There is no face here. Click a face of an element.".into();
            return;
        };
        // (A little outside of the face, or rounding would show holes in it.)
        let n = DVec3::from(hit.normal);
        let pos = n.dot(DVec3::from(hit.point)) + room;
        let normal = hit.normal;
        self.sections.pick_face = false;
        if self
            .sections
            .add(Cut::new(viewer::Plane { normal, pos }, hit.point))
        {
            self.status = "Cut made. Drag the scissors to move it.".into();
        }
    }

    /// Takes a cut away.
    fn remove_cut(&mut self, k: usize) {
        self.sections.cuts.remove(k);
        if self.sections.chosen > k || self.sections.chosen == self.sections.cuts.len() {
            self.sections.chosen = self.sections.chosen.saturating_sub(1);
        }
        self.sections.drag = None;
        self.cut_removed(k);
    }

    /// The controls of the cuts, above the 3D view.
    pub fn section_bar(&mut self, ui: &mut egui::Ui) {
        let space = self.viewer.as_ref().map(|v| (v.space(), v.bounds()));
        let Some((viewer::Space { origin, unit }, bounds)) = space else {
            return;
        };
        let selection = self.selection_bounds();
        let (mut look, mut remove, mut stop) = (None, None, false);
        ui.horizontal_wrapped(|ui| {
            stop = tool_title(ui, icons::SECTION, "Section");
            let s = &mut self.sections;
            let room = s.cuts.len() < MAX_CUTS;
            let text = match s.cuts.is_empty() {
                true => "Cut at a face",
                false => "Add a cut",
            };
            let b = egui::Button::selectable(s.pick_face, (icons::icon(icons::SCISSORS), text))
                .frame_when_inactive(true);
            let hint = "Click this, then click a face in the 3D view: the model is cut there";
            let r = ui.add_enabled(room, b).on_hover_text(hint);
            let r = r.on_disabled_hover_text("There are as many cuts as possible. Remove one.");
            if r.clicked() {
                s.pick_face = !s.pick_face;
            }
            ui.menu_button((icons::icon(icons::SECTION), "Other cuts…"), |ui| {
                let from = selection.unwrap_or(bounds);
                for (axis, text, hint) in [
                    (2, "At a height", "Level, like a floor plan"),
                    (0, "Across X", "Upright, across the X direction"),
                    (1, "Across Y", "Upright, across the Y direction"),
                ] {
                    let r = ui.add_enabled(room, egui::Button::new(text));
                    if r.on_hover_text(hint).clicked() {
                        s.add(Cut::across(axis, from));
                        s.pick_face = false;
                    }
                }
                let text = match selection.is_some() {
                    true => "Box around the selected elements",
                    false => "Box around the model",
                };
                let r = ui.button(text);
                if r.on_hover_text("Show only what is inside a box").clicked() {
                    s.clip.around(from);
                    s.clip.on = true;
                    s.pick_face = false;
                }
            })
            .response
            .on_hover_text("A cut at a height or across X or Y, or a box");
            if s.cuts.is_empty() {
                if !s.pick_face && !s.clip.on {
                    ui.weak("Nothing is cut yet.");
                }
                return;
            }
            ui.separator();
            s.chosen = s.chosen.min(s.cuts.len() - 1);
            if s.cuts.len() > 1 {
                for k in 0..s.cuts.len() {
                    ui.selectable_value(&mut s.chosen, k, format!("Cut {}", k + 1))
                        .on_hover_text("Show what you can do with this cut");
                }
                ui.separator();
            }
            let k = s.chosen;
            let c = &mut s.cuts[k];
            // Shown in the coordinates of the file.
            let offset: f64 = c.normal.iter().zip(origin).map(|(a, b)| a * b).sum();
            let [lo, hi] = c.range(bounds);
            let mut pos = c.pos + offset;
            ui.label(match c.name() {
                "At a face" => "Place",
                axis => axis,
            });
            let field = egui::DragValue::new(&mut pos)
                .range(lo + offset..=hi + offset)
                .speed((hi - lo).max(1e-9) / 2000.0)
                .max_decimals(if unit < 0.01 { 0 } else { 3 });
            let field = ui.add(field);
            if field
                .on_hover_text("Where the cut is, in the coordinates of the file.\nClick and type")
                .changed()
            {
                c.move_to(pos - offset);
            }
            if ui
                .button((icons::icon(icons::FLIP), "Flip"))
                .on_hover_text("Show the other side")
                .clicked()
            {
                c.flip = !c.flip;
            }
            if ui
                .button((icons::icon(icons::EYE), "Look"))
                .on_hover_text("Turn the view straight at the cut")
                .clicked()
            {
                look = Some(c.plane().normal);
            }
            if ui
                .button((icons::icon(icons::DELETE), "Remove"))
                .on_hover_text("Take this cut away. The model itself was never changed")
                .clicked()
            {
                remove = Some(k);
            }
        });
        self.box_bar(ui, bounds, selection);
        if let (Some(n), Some(v)) = (look, self.viewer.as_mut()) {
            v.look_from(n);
        }
        if let Some(k) = remove {
            self.remove_cut(k);
        }
        if stop {
            self.sections.on = false;
            self.sections.pick_face = false;
        }
    }

    fn box_bar(&mut self, ui: &mut egui::Ui, bounds: [f32; 6], selection: Option<[f32; 6]>) {
        let clip = &mut self.sections.clip;
        let Some(viewer::Space { origin, unit }) = self.viewer.as_ref().map(|v| v.space()) else {
            return;
        };
        if !clip.on {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.strong("Box");
            for (k, name) in ["X", "Y", "Height"].into_iter().enumerate() {
                ui.label(name);
                for side in 0..2 {
                    let mut x = clip.sides[k][side] + origin[k];
                    let speed = ((bounds[k + 3] - bounds[k]) as f64 / 1000.0).max(0.001 / unit);
                    let decimals = if unit < 0.01 { 0 } else { 3 };
                    let drag = egui::DragValue::new(&mut x)
                        .speed(speed)
                        .max_decimals(decimals);
                    let hint = ["From (drag, or click and type)", "To"][side];
                    if ui.add(drag).on_hover_text(hint).changed() {
                        clip.sides[k][side] = x - origin[k];
                    }
                }
                let [a, b] = clip.sides[k];
                clip.sides[k] = [a.min(b), b.max(a)];
                ui.separator();
            }
            if ui
                .add_enabled(selection.is_some(), egui::Button::new("Around selection"))
                .clicked()
            {
                clip.around(selection.unwrap());
            }
            if ui.button("Around everything").clicked() {
                clip.around(bounds);
            }
            if ui
                .button((icons::icon(icons::DELETE), "Remove box"))
                .clicked()
            {
                clip.on = false;
            }
        });
    }

    /// The scissors on the cuts, in the 3D view: drag them to move the cut.
    pub fn scissors(&mut self, ui: &mut egui::Ui, view: Rect) {
        let Some(v) = self.viewer.as_mut() else {
            return;
        };
        if !self.sections.on || self.sections.pick_face || v.frozen {
            self.sections.drag = None;
            return;
        }
        let (bounds, unit) = (v.bounds(), v.space().unit);
        let accent = look::accent(false);
        let (mut remove, mut look) = (None, None);
        let s = &mut self.sections;
        let one = s.cuts.len() == 1;
        let inside = view.shrink(24.0);
        for (k, c) in s.cuts.iter_mut().enumerate() {
            let id = ui.scope_id().with(("scissors", k));
            let busy = ui.ctx().is_being_dragged(id);
            let seen = |p: [f64; 3]| v.on_screen(view, p).filter(|q| inside.contains(*q));
            if !busy && seen(c.at).is_none() {
                // Out of sight: they come to the middle of the view.
                let (old, pos) = (c.at, c.pos);
                c.at = v.camera().target.as_dvec3().to_array();
                c.move_to(pos);
                if seen(c.at).is_none() {
                    c.at = old;
                    continue;
                }
            }
            let Some(at) = v.on_screen(view, c.at) else {
                continue;
            };
            let (way, full) = v.way_on_screen(view, c.at, c.normal);
            let r = ui.interact(
                Rect::from_center_size(at, Vec2::splat(36.0)),
                id,
                egui::Sense::click_and_drag(),
            );
            let name = format!("Scissors of cut {}", k + 1);
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
            if r.drag_started_by(egui::PointerButton::Primary) {
                s.drag = Some(Drag {
                    from: c.pos,
                    pos: c.pos,
                    straight: way.length() < full * 0.25,
                });
            }
            if r.clicked() || r.drag_started() || r.secondary_clicked() {
                s.chosen = k;
            }
            let straight = way.length() < full * 0.25;
            let mut moved = None;
            if let Some(d) = s
                .drag
                .as_mut()
                .filter(|_| r.dragged_by(egui::PointerButton::Primary))
            {
                let facing = DVec3::from(c.normal).dot(v.camera().towards_eye().into()) > 0.0;
                d.pos += drag_by(r.drag_delta(), way, full, d.straight, facing);
                let [lo, hi] = c.range(bounds);
                c.move_to(d.pos.clamp(lo, hi));
                moved = Some((c.pos - d.from).abs() * unit);
                ui.ctx().request_repaint();
            }
            r.context_menu(|ui| {
                if ui.button((icons::icon(icons::FLIP), "Flip")).clicked() {
                    c.flip = !c.flip;
                }
                if ui.button((icons::icon(icons::EYE), "Look")).clicked() {
                    look = Some(c.plane().normal);
                }
                if ui.button((icons::icon(icons::DELETE), "Remove")).clicked() {
                    remove = Some(k);
                }
            });

            let hot = r.hovered() || moved.is_some();
            let p = ui.painter().with_clip_rect(view);
            if hot {
                let side: Option<Vec<Pos2>> = outline(c, bounds)
                    .into_iter()
                    .map(|q| v.on_screen(view, q))
                    .collect();
                if let Some(l) = side.filter(|l| l.len() > 2) {
                    p.add(egui::Shape::closed_line(
                        l.clone(),
                        Stroke::new(4.0, Color32::from_white_alpha(170)),
                    ));
                    p.add(egui::Shape::closed_line(l, Stroke::new(2.0, accent)));
                }
            }
            // Where they can be dragged to.
            let along = match straight {
                true => vec2(0.0, 1.0),
                false => way.normalized(),
            };
            for a in [along, -along] {
                let (from, to) = (at + a * 17.0, at + a * 35.0);
                let side = a.rot90() * 5.0;
                for (w, c) in [(5.0, Color32::from_white_alpha(200)), (2.2, accent)] {
                    let line = Stroke::new(w, c);
                    p.line_segment([from, to], line);
                    p.add(egui::Shape::line(
                        vec![to - a * 6.0 + side, to, to - a * 6.0 - side],
                        line,
                    ));
                }
            }
            let main = hot || (!one && s.chosen == k);
            let (fill, ink) = match main {
                true => (accent, Color32::WHITE),
                false => (Color32::WHITE, accent),
            };
            p.circle(at, 16.0, fill, Stroke::new(2.0, accent));
            let icon = Rect::from_center_size(at, Vec2::splat(20.0));
            icons::draw(&p, icon, icons::SCISSORS, ink, ink);
            if let Some(m) = moved {
                let font = egui::FontId::proportional(14.0);
                let g = p.layout_no_wrap(viewer::length_text(m), font, Color32::BLACK);
                let place = Rect::from_min_size(pos2(at.x + 26.0, at.y - 34.0), g.size());
                p.rect_filled(place.expand(4.0), 3.0, Color32::from_white_alpha(235));
                p.galley(place.min, g, Color32::BLACK);
            }
            if hot {
                ui.ctx().set_cursor_icon(match moved {
                    Some(_) => egui::CursorIcon::Grabbing,
                    None => egui::CursorIcon::Grab,
                });
            }
            if moved.is_none() {
                r.on_hover_text("Drag to move the cut. Right-click for more");
            }
        }
        if let Some(n) = look {
            v.look_from(n);
        }
        if let Some(k) = remove {
            self.remove_cut(k);
            ui.ctx().request_repaint();
        }
    }
}

/// The corners of the cut through the box around the model, in order.
fn outline(c: &Cut, b: [f32; 6]) -> Vec<[f64; 3]> {
    let n = DVec3::from(c.normal);
    let corner = |i: usize| {
        let k = |a: usize| b[a + 3 * (i >> a & 1)] as f64;
        DVec3::new(k(0), k(1), k(2))
    };
    let mut points = Vec::new();
    for i in 0..8 {
        for a in (0..3).filter(|a| i >> a & 1 == 0) {
            let (p, q) = (corner(i), corner(i | 1 << a));
            let (x, y) = (n.dot(p) - c.pos, n.dot(q) - c.pos);
            if (x <= 0.0) != (y <= 0.0) {
                points.push(p + (q - p) * (x / (x - y)));
            }
        }
    }
    let all = points.len().max(1) as f64;
    let mid = points.iter().sum::<DVec3>() / all;
    let u = n.any_orthonormal_vector();
    let w = n.cross(u);
    let angle = |p: &DVec3| (*p - mid).dot(w).atan2((*p - mid).dot(u));
    points.sort_by(|p, q| angle(p).total_cmp(&angle(q)));
    points.into_iter().map(|p| p.to_array()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOX: [f32; 6] = [0.0, 0.0, 0.0, 10.0, 20.0, 30.0];

    fn plane(normal: [f64; 3], pos: f64) -> viewer::Plane {
        viewer::Plane { normal, pos }
    }

    #[test]
    fn a_cut_keeps_its_side_and_its_scissors() {
        // The face of a wall that looks to -Y, at y = 4.
        let p = plane([0.0, -1.0, 0.0], -4.0);
        let mut c = Cut::new(p, [3.0, 4.0, 5.0]);
        assert_eq!((c.name(), c.pos, c.flip), ("Y", 4.0, true));
        assert_eq!(c.plane().pos, -4.0);
        assert_eq!(c.plane().normal[1], -1.0);
        c.move_to(7.0);
        assert_eq!(c.at, [3.0, 7.0, 5.0]);
        assert_eq!(c.range(BOX), [0.0, 20.0]);
        // A slope.
        let c = Cut::new(plane([0.6, 0.0, 0.8], 5.0), [0.0; 3]);
        assert!((c.at[0] - 3.0).abs() < 1e-9 && (c.at[2] - 4.0).abs() < 1e-9);
        assert_eq!((c.name(), c.flip), ("At a face", false));
    }

    #[test]
    fn the_cut_follows_the_mouse() {
        // Seen from the side: 10 points on the screen are 1.
        let go = |m, way, straight, facing| drag_by(m, way, 10.0, straight, facing);
        assert_eq!(go(vec2(30.0, 5.0), vec2(10.0, 0.0), false, true), 3.0);
        assert_eq!(go(vec2(-30.0, 0.0), vec2(10.0, 0.0), false, true), -3.0);
        // Seen at an angle, it needs a longer way.
        assert_eq!(go(vec2(30.0, 0.0), vec2(5.0, 0.0), false, true), 6.0);
        // Straight at it: up is away from the eye, whichever way the cut faces.
        assert_eq!(go(vec2(0.0, -20.0), vec2(0.0, 0.0), true, true), -2.0);
        assert_eq!(go(vec2(0.0, -20.0), vec2(0.0, 0.0), true, false), 2.0);
        // Never far away in one go.
        assert!(go(vec2(1.0, 0.0), vec2(1e-6, 0.0), false, true).abs() < 1.0);
    }

    #[test]
    fn cuts_of_a_note() {
        let mut s = Sections::default();
        let two = [plane([0.0, 0.0, 1.0], 9.0), plane([0.0, 0.0, -1.0], -3.0)];
        s.cut_like(&two, BOX);
        assert!(s.on && !s.clip.on && s.cuts.len() == 2);
        assert_eq!(s.planes()[..3], [Some(two[0]), Some(two[1]), None]);

        let mut b = ClipBox::default();
        b.sides = [[1.0, 2.0], [3.0, 4.0], [5.0, 6.0]];
        let mut all = b.planes().to_vec();
        all.push(plane([0.6, 0.0, 0.8], 5.0));
        s.cut_like(&all, BOX);
        assert!(s.clip.on && s.cuts.len() == 1);
        assert_eq!(s.clip.sides, b.sides);

        let many = vec![plane([0.6, 0.0, 0.8], 5.0); MAX_CUTS + 3];
        s.cut_like(&many, BOX);
        assert_eq!(s.cuts.len(), MAX_CUTS);
    }

    #[test]
    fn switching_on_asks_for_a_face() {
        let mut s = Sections::default();
        s.switch();
        assert!(s.on && s.pick_face);
        s.add(Cut::across(2, BOX));
        s.switch();
        assert!(!s.on && s.planes().iter().all(|p| p.is_none()));
        s.switch();
        assert!(!s.pick_face && s.planes()[0].is_some());
    }

    #[test]
    fn outline_of_a_cut() {
        let l = outline(&Cut::across(2, BOX), BOX);
        assert_eq!(l.len(), 4);
        assert!(l.iter().all(|p| p[2] == 15.0));
        let c = Cut::new(plane([0.0, 0.0, 1.0], 99.0), [0.0; 3]);
        assert!(outline(&c, BOX).is_empty());
    }
}
