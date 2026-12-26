//! The icons of the buttons: simple line drawings on a grid of 24 x 24, painted by the app itself.

use super::*;
use egui::{pos2, Color32, Pos2, Rect, Shape, Stroke};

/// How an icon is drawn. `M x y`: go there. `L x y …`: lines. `Q`, `C`: curves. `Z`: back to the
/// start. `O x y r`: circle. `D x y r`: dot. `A x y r from to`: part of a circle, in degrees
/// clockwise from the right. What comes after `|` has the second colour.
pub type Icon = &'static str;

pub const OPEN: Icon = "M 3 19 L 3 5 9 5 11 8 19 8 19 11 M 3 19 L 6.5 11 22 11 18.5 19 Z";
pub const RECENT: Icon = "O 12 12 9 | M 12 7 L 12 12 15.5 14";
pub const ADD_FILE: Icon =
    "M 11 21 L 5 21 5 3 13 3 19 9 19 11 M 13 3 L 13 9 19 9 | M 17.5 14 L 17.5 22 M 13.5 18 L 21.5 18";
pub const SAVE: Icon =
    "M 4 4 L 16 4 20 8 20 20 4 20 Z M 8 4 L 8 9 15 9 15 4 | M 7 20 L 7 13 17 13 17 20";
pub const UNDO: Icon = "M 8 4 L 3.5 8.5 8 13 M 4 8.5 L 14 8.5 A 14 14 5.5 -90 90 L 8 19.5";
pub const REDO: Icon =
    "M 16 4 L 20.5 8.5 16 13 M 20 8.5 L 10 8.5 M 16 19.5 L 10 19.5 A 10 14 5.5 90 270";
pub const HELP: Icon =
    "O 12 12 9.5 | A 12 9.7 2.9 180 395 M 14.3 11.4 Q 12 12.6 12 14.4 D 12 17.4 1.2";
pub const SEARCH: Icon = "O 10.5 10.5 6.5 M 15.3 15.3 L 21 21";
pub const CLOSE: Icon = "M 6 6 L 18 18 M 18 6 L 6 18";
pub const FILE: Icon = "M 5 3 L 14 3 19 8 19 21 5 21 Z M 14 3 L 14 8 19 8";
pub const MODEL: Icon = "M 12 2.5 L 20.5 7 20.5 17 12 21.5 3.5 17 3.5 7 Z | M 3.5 7 L 12 11.5 20.5 7 M 12 11.5 L 12 21.5";

pub const BOX: Icon =
    "M 3 7 L 3 3 7 3 M 10.5 3 L 13.5 3 M 17 3 L 21 3 21 7 M 3 10.5 L 3 13.5 M 3 17 L 3 21 7 21 | M 11 11 L 20.5 14.5 16.3 16.3 14.5 20.5 Z";
pub const ASSEMBLY: Icon =
    "M 8.5 3 L 15.5 3 15.5 9 8.5 9 Z M 2.5 15 L 9.5 15 9.5 21 2.5 21 Z M 14.5 15 L 21.5 15 21.5 21 14.5 21 Z | M 12 9 L 12 12 M 6 15 L 6 12 18 12 18 15";
pub const CONDITIONS: Icon = "M 3 4 L 21 4 14 12.5 14 17 10 20.5 10 12.5 Z";
pub const CURSOR: Icon = "M 5 3 L 19.5 11.5 13 13 9.8 19.5 Z | M 14 14.5 L 18.5 20.5";
pub const ALL: Icon = "M 3 3 L 21 3 21 21 3 21 Z | M 7.5 12.5 L 10.8 15.8 16.8 8.5";
pub const OTHERS: Icon = "M 3 3 L 14 3 14 14 3 14 Z | M 17.5 10 L 21 10 21 21 10 21 10 17.5";
pub const PENCIL: Icon = "M 4 20 L 5 15.5 16.5 4 20 7.5 8.5 19 Z | M 14 6.5 L 17.5 10";
pub const NOTHING: Icon = "O 12 12 9 M 5.7 5.7 L 18.3 18.3";
pub const SIMILAR: Icon =
    "O 7 7 4 O 17 17 4 | M 13.5 7 L 20 7 M 17 4 L 20.5 7 17 10 M 4 17 L 10.5 17";

pub const FIT: Icon =
    "M 3 8 L 3 3 8 3 M 16 3 L 21 3 21 8 M 21 16 L 21 21 16 21 M 8 21 L 3 21 3 16 | M 8 8 L 16 8 16 16 8 16 Z";
pub const ZOOM: Icon =
    "O 10.5 10.5 7 M 15.7 15.7 L 21 21 | M 10.5 7.5 L 10.5 13.5 M 7.5 10.5 L 13.5 10.5";
pub const SECTION: Icon =
    "M 12 3 L 20 7 20 17 12 21 4 17 4 7 Z | M 1.5 14.5 L 7.5 9.5 22.5 9.5 16.5 14.5 Z";
pub const SCISSORS: Icon = "O 5.5 6.5 3 O 5.5 17.5 3 M 8.1 8 L 21 16.5 M 8.1 16 L 21 7.5";
pub const FLIP: Icon =
    "M 9 5 L 9 19 2.5 19 Z | M 15 5 L 15 19 21.5 19 Z M 12 3 L 12 6 M 12 10 L 12 14 M 12 18 L 12 21";
pub const MEASURE: Icon =
    "M 2.5 16 L 16 2.5 21.5 8 8 21.5 Z | M 6 12.5 L 8.2 14.7 M 9 9.5 L 12.2 12.7 M 12 6.5 L 14.2 8.7";
pub const WALK: Icon =
    "D 13 4 2 M 12.5 8 L 11.5 14 M 11.5 14 L 15 17 16 21.5 M 11.5 14 L 9.5 18 6.5 21.5 | M 7 13 L 8.5 9.5 12.5 8 15 11 18 12";
pub const VIEWS: Icon = "M 2.5 7 L 7 7 8.5 4 15.5 4 17 7 21.5 7 21.5 20 2.5 20 Z | O 12 13 4";
pub const NOTES: Icon =
    "M 3 4 L 21 4 21 17 12 17 7.5 21 7.5 17 3 17 Z | M 7 8.5 L 17 8.5 M 7 12.5 L 13.5 12.5";

pub const LABEL: Icon = "M 3 3 L 12 3 21.5 12.5 12.5 21.5 3 12 Z | O 7.8 7.8 1.6";
pub const COLOURS: Icon =
    "M 12 21 C 6 21 3 17 3 12 C 3 7 7 3 12.5 3 C 18 3 21 6.5 21 10.5 C 21 14 18.5 14.5 16 14.5 C 13 14.5 13 16.5 14 18 C 15 19.5 14 21 12 21 | D 7.5 11.5 1.4 D 10.5 7.3 1.4 D 15.8 7.8 1.4";
pub const FADE: Icon = "O 12 12 9 | M 12 3 L 12 21 M 15 5 L 15 19 M 18 7 L 18 17";
pub const ROOMS: Icon =
    "M 13 21 L 21 21 21 3 3 3 3 21 8 21 M 3 11 L 9 11 | M 13 21 L 13 15.5 A 13 21 5.5 -90 -180";
pub const GRIDS: Icon =
    "M 8 8 L 8 21 M 17 8 L 17 21 M 3 12.5 L 21 12.5 M 3 18 L 21 18 | O 8 5 2.7 O 17 5 2.7";
pub const TEXTS: Icon =
    "M 4 8 L 4 4 16 4 16 8 M 10 4 L 10 15 M 7.5 15 L 12.5 15 | M 3 20 L 21 20 M 3 18 L 3 22 M 21 18 L 21 22";
pub const SHADING: Icon = "O 12 10.5 7.5 | A 12 10.5 4.2 180 270 M 6 21 L 18 21";
pub const PARALLEL: Icon =
    "M 3 8 L 14 8 14 21 3 21 Z | M 3 8 L 10 3 21 3 14 8 M 21 3 L 21 16 14 21";
pub const SUN: Icon =
    "O 12 12 4 | M 12 2.5 L 12 5 M 12 19 L 12 21.5 M 2.5 12 L 5 12 M 19 12 L 21.5 12 M 5.3 5.3 L 7 7 M 17 17 L 18.7 18.7 M 5.3 18.7 L 7 17 M 17 7 L 18.7 5.3";
pub const WINDOW: Icon = "M 2.5 4 L 21.5 4 21.5 20 2.5 20 Z M 2.5 8.5 L 21.5 8.5 | O 12 14.2 2.6";
pub const TABLE: Icon =
    "M 3 4 L 21 4 21 20 3 20 Z | M 3 9.5 L 21 9.5 M 3 14.7 L 21 14.7 M 9.5 4 L 9.5 20";
pub const TYPES: Icon =
    "M 12 3 L 16.5 10.5 7.5 10.5 Z | M 3.5 14 L 10 14 10 20.5 3.5 20.5 Z O 17 17.2 3.4";

pub const RULES: Icon =
    "M 8 4.5 L 5 4.5 5 21 19 21 19 4.5 16 4.5 M 8 3 L 16 3 16 6.5 8 6.5 Z | M 8.5 13.5 L 11 16 15.8 10.8";
pub const CLASH: Icon = "M 3 3 L 15 3 15 15 3 15 Z M 9 9 L 21 9 21 21 9 21 Z | M 10.5 10.5 L 13.5 13.5 M 13.5 10.5 L 10.5 13.5";
pub const COMPARE: Icon =
    "M 3 3 L 10 3 10 21 3 21 Z M 14 3 L 21 3 21 21 14 21 Z | M 5 9 L 8 9 M 16 9 L 19 9 M 17.5 7.5 L 17.5 10.5 M 5 14 L 8 14 M 16 14 L 19 14";
pub const SEQUENCE: Icon =
    "M 3 5 L 21 5 21 21 3 21 Z M 3 9.5 L 21 9.5 M 8 2.5 L 8 5 M 16 2.5 L 16 5 | M 6 13 L 12 13 M 10 17 L 18 17";

pub const TABLE_OUT: Icon = "M 12 20 L 3 20 3 4 21 4 21 11 M 3 9.5 L 21 9.5 M 9.5 4 L 9.5 20 | M 13.5 17 L 21.5 17 M 18.3 13.8 L 21.5 17 18.3 20.2";
pub const TABLE_IN: Icon = "M 12 20 L 3 20 3 4 21 4 21 11 M 3 9.5 L 21 9.5 M 9.5 4 L 9.5 20 | M 13.5 17 L 21.5 17 M 16.7 13.8 L 13.5 17 16.7 20.2";
pub const COLUMNS: Icon =
    "M 3 4 L 21 4 21 20 3 20 Z M 9 4 L 9 20 | M 15 4 L 15 20 M 17 9 L 19 9 M 17 13 L 19 13";
pub const PICTURE: Icon =
    "M 3 4 L 21 4 21 20 3 20 Z | O 8.3 9 1.8 M 3 17.5 L 9 13 12.5 16 16.5 11.5 21 15.5";
pub const DRAWING: Icon =
    "M 3 3 L 21 3 21 21 3 21 Z M 13 21 L 13 17 21 17 | M 6.5 13.5 L 6.5 9.5 11.5 6 16.5 9.5 16.5 13.5 Z";
pub const CUBE: Icon = MODEL;
pub const SPLIT: Icon = "M 9 3 L 3 3 3 21 9 21 M 15 3 L 21 3 21 21 15 21 | M 12 3 L 12 21 M 10 12 L 6 12 M 14 12 L 18 12";
pub const MERGE: Icon =
    "M 4 3 L 4 7 12 13 12 21 M 20 3 L 20 7 12 13 | M 8.5 17.5 L 12 21 15.5 17.5";
pub const QUANTITIES: Icon =
    "M 5 9 L 19 9 21.5 21 2.5 21 Z O 12 6 3 | M 8.5 17.5 L 8.5 13 M 8.5 15.3 L 11 13 M 8.5 15.3 L 11 17.5 M 15.5 13.8 L 13.2 13.8 13.2 17.5 15.7 17.5 15.7 15.8";

pub const EYE: Icon = "M 2 12 Q 12 1.5 22 12 Q 12 22.5 2 12 | O 12 12 3";
pub const HIDE: Icon = "M 2 12 Q 12 1.5 22 12 Q 12 22.5 2 12 | M 4 20.5 L 20 3.5";
pub const ONLY: Icon =
    "M 9 9 L 15 9 15 15 9 15 Z | M 3 7 L 3 3 7 3 M 17 3 L 21 3 21 7 M 21 17 L 21 21 17 21 M 7 21 L 3 21 3 17";
pub const PAINT: Icon = "M 12 3 Q 19 11 19 15 A 12 15 7 0 180 Q 5 11 12 3 | A 12 15 3.8 80 175";
pub const MOVE: Icon =
    "M 12 2.5 L 12 21.5 M 2.5 12 L 21.5 12 | M 9 5.5 L 12 2.5 15 5.5 M 9 18.5 L 12 21.5 15 18.5 M 5.5 9 L 2.5 12 5.5 15 M 18.5 9 L 21.5 12 18.5 15";
pub const ADD: Icon = "O 12 12 9 | M 12 7.5 L 12 16.5 M 7.5 12 L 16.5 12";
pub const STATUS: Icon = "M 5 21.5 L 5 3 | M 5 4 L 19.5 4 16 8.7 19.5 13.5 5 13.5";
pub const GROUP: Icon =
    "M 3 3 L 10 3 10 10 3 10 Z M 14 14 L 21 14 21 21 14 21 Z | M 14 3 L 21 3 21 10 14 10 Z M 3 14 L 10 14 10 21 3 21 Z";
pub const DOCUMENT: Icon =
    "M 19.5 11 L 11.5 19 Q 8 22 5 19 Q 2 16 5 12.8 L 13.5 4.3 Q 16 2.3 18.2 4.3 Q 20.3 6.6 18.2 9 L 10 17 Q 8.5 18 7.3 17 Q 6.2 15.6 7.3 14.3 L 14.5 7.2";
pub const DELETE: Icon = "M 5.5 7 L 6.7 21 17.3 21 18.5 7 M 3.5 7 L 20.5 7 M 9 7 L 9 3.5 15 3.5 15 7 | M 10 11 L 10 17 M 14 11 L 14 17";
pub const STRUCTURE: Icon =
    "M 3 3 L 11 3 11 8 3 8 Z | M 6 8 L 6 18.5 13 18.5 M 6 13 L 13 13 M 13 11 L 21 11 21 15 13 15 Z M 13 17 L 21 17 21 21 13 21 Z";
pub const MATERIAL: Icon = "M 12 3 L 21 8 12 13 3 8 Z | M 3 12 L 12 17 21 12 M 3 16 L 12 21 21 16";
pub const NAME: Icon = "M 4 19 L 10 4.5 16 19 M 6.2 14 L 13.8 14 | M 18.5 19 L 21.5 19";

enum Part {
    Line(Vec<[f32; 2]>, bool),
    Circle([f32; 2], f32),
    Dot([f32; 2], f32),
}

/// The lines of an icon, and whether each has the second colour.
fn parts(icon: Icon) -> Vec<(Part, bool)> {
    fn push(out: &mut Vec<(Part, bool)>, line: &mut Vec<[f32; 2]>, second: bool) {
        let l = std::mem::take(line);
        if l.len() > 1 {
            out.push((Part::Line(l, false), second));
        }
    }
    let mut words = icon.split_whitespace().peekable();
    let (mut out, mut line, mut second) = (Vec::new(), Vec::<[f32; 2]>::new(), false);
    while let Some(w) = words.next() {
        let mut n = Vec::new();
        while let Some(x) = words.peek().and_then(|w| w.parse::<f32>().ok()) {
            n.push(x);
            words.next();
        }
        match w {
            "M" => {
                push(&mut out, &mut line, second);
                line.push([n[0], n[1]]);
            }
            "L" => line.extend(n.chunks_exact(2).map(|p| [p[0], p[1]])),
            "Q" | "C" => {
                let from = *line.last().expect("a curve needs a start");
                for k in 1..=10 {
                    let t = k as f32 / 10.0;
                    let s = 1.0 - t;
                    line.push(std::array::from_fn(|i| match w {
                        "Q" => s * s * from[i] + 2.0 * s * t * n[i] + t * t * n[2 + i],
                        _ => {
                            s * s * s * from[i]
                                + 3.0 * s * s * t * n[i]
                                + 3.0 * s * t * t * n[2 + i]
                                + t * t * t * n[4 + i]
                        }
                    }));
                }
            }
            "A" => line.extend((0..=14).map(|k| {
                let a = (n[3] + (n[4] - n[3]) * k as f32 / 14.0).to_radians();
                [n[0] + n[2] * a.cos(), n[1] + n[2] * a.sin()]
            })),
            "Z" => {
                let l = std::mem::take(&mut line);
                out.push((Part::Line(l, true), second));
            }
            "O" | "D" => {
                push(&mut out, &mut line, second);
                let c = [n[0], n[1]];
                out.push(match w {
                    "O" => (Part::Circle(c, n[2]), second),
                    _ => (Part::Dot(c, n[2]), second),
                });
            }
            "|" => {
                push(&mut out, &mut line, second);
                second = true;
            }
            _ => unreachable!("icons only have the letters above"),
        }
    }
    push(&mut out, &mut line, second);
    out
}

/// Draws an icon into a square.
pub fn draw(p: &egui::Painter, r: Rect, icon: Icon, first: Color32, second: Color32) {
    let k = r.width().min(r.height()) / 24.0;
    let corner = r.center() - egui::vec2(12.0, 12.0) * k;
    let at = |[x, y]: [f32; 2]| -> Pos2 { pos2(corner.x + x * k, corner.y + y * k) };
    let width = (1.7 * k).max(1.15);
    for (part, other) in parts(icon) {
        let c = if other { second } else { first };
        p.add(match part {
            Part::Line(l, closed) => {
                let l: Vec<Pos2> = l.into_iter().map(at).collect();
                match closed {
                    true => Shape::closed_line(l, Stroke::new(width, c)),
                    false => Shape::line(l, Stroke::new(width, c)),
                }
            }
            Part::Circle(m, r) => Shape::circle_stroke(at(m), r * k, Stroke::new(width, c)),
            Part::Dot(m, r) => Shape::circle_filled(at(m), r * k, c),
        });
    }
}

/// The second colour, for icons whose first one is `first`.
pub fn second(ui: &egui::Ui, first: Color32) -> Color32 {
    // What is switched off, or red, has one colour.
    let gray = first.r().abs_diff(first.b()) < 60;
    match gray && ui.is_enabled() {
        true => look::accent(ui.visuals().dark_mode),
        false => first,
    }
}

/// An icon as a part of a button or menu item, to put before its text.
pub fn icon(icon: Icon) -> egui::Atom<'static> {
    egui::Atom::paint(egui::vec2(16.0, 16.0), move |ui, args| {
        let c = args.fallback_text_color;
        draw(ui.painter(), args.rect, icon, c, second(ui, c));
    })
}

/// A small button with only an icon; `name` is read out by screen readers.
pub fn button(ui: &mut egui::Ui, i: Icon, name: &str) -> egui::Response {
    let r = ui.add(egui::Button::new(icon(i)).frame_when_inactive(false));
    let on = ui.is_enabled();
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, on, name));
    r.on_hover_text(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_fit_their_square() {
        let all = ribbon::items().map(|i| i.icon);
        let more = [
            OPEN, RECENT, HELP, SEARCH, CLOSE, FILE, CURSOR, ALL, OTHERS, PENCIL, NOTHING, SIMILAR,
            EYE, STATUS, GROUP, DOCUMENT, STRUCTURE, MATERIAL, NAME, ZOOM,
        ];
        let mut n = 0;
        for i in all.chain(more) {
            let parts = parts(i);
            assert!(!parts.is_empty());
            for (p, _) in parts {
                let l = match p {
                    Part::Line(l, _) => l,
                    Part::Circle([x, y], r) | Part::Dot([x, y], r) => {
                        vec![[x - r, y - r], [x + r, y + r]]
                    }
                };
                let inside = |p: &[f32; 2]| p.iter().all(|x| (0.5..=23.5).contains(x));
                assert!(l.iter().all(inside), "{i}");
            }
            n += 1;
        }
        assert!(n > 50);
    }
}
