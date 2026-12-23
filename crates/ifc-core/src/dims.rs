//! Dimensions on a drawing: where their lines and numbers go.

use crate::drawing::width;
use glam::DVec2;

/// Something measured, in metres of the drawing.
#[derive(Clone, Debug, PartialEq)]
pub enum Dim {
    /// A distance; its line is drawn next to it.
    Distance { ends: [DVec2; 2], text: String },
    /// A diameter, or a radius from the first end to the second: the line is drawn in place.
    Round {
        ends: [DVec2; 2],
        radius: bool,
        text: String,
    },
    Angle {
        corner: DVec2,
        ends: [DVec2; 2],
        text: String,
    },
    /// A text at a point.
    Note { at: DVec2, text: String },
}

/// A text around its middle.
#[derive(Clone, Debug, PartialEq)]
pub struct Label {
    pub at: DVec2,
    /// Against the clock, in radians: never upside down.
    pub turn: f64,
    pub text: String,
}

impl Label {
    /// The corners of its background.
    pub fn corners(&self, h: f64) -> [DVec2; 4] {
        let x = DVec2::from_angle(self.turn) * width(&self.text) * h * 0.5;
        let y = DVec2::from_angle(self.turn).perp() * h * 0.6;
        [
            self.at - x - y,
            self.at + x - y,
            self.at + x + y,
            self.at - x + y,
        ]
    }
}

/// What to draw.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shapes {
    pub lines: Vec<[DVec2; 2]>,
    pub texts: Vec<Label>,
}

impl Shapes {
    pub fn bounds(&self, h: f64) -> Option<[DVec2; 2]> {
        let texts = self.texts.iter().flat_map(|t| t.corners(h));
        let points = self.lines.iter().flatten().copied().chain(texts);
        points.fold(None, |b: Option<[DVec2; 2]>, p| {
            let [lo, hi] = b.unwrap_or([p, p]);
            Some([lo.min(p), hi.max(p)])
        })
    }

    /// The oblique stroke at the end of a dimension line.
    fn tick(&mut self, at: DVec2, along: DVec2, h: f64) {
        let d = (along + along.perp()).normalize_or_zero() * h * 0.5;
        self.lines.push([at - d, at + d]);
    }
}

/// The direction in which a text along a line is read.
fn reading(along: DVec2) -> DVec2 {
    // Upright lines are read from the right.
    let back = along.x < -1e-6 || (along.x.abs() <= 1e-6 && along.y < 0.0);
    match back {
        true => -along,
        false => along,
    }
}

/// `centre` of the drawing: the lines go to the side away from it. `h`: height of the letters.
pub fn place(dims: &[Dim], centre: DVec2, h: f64) -> Shapes {
    let mut out = Shapes::default();
    // Dimension lines that are there: direction, place across it, and from where to where.
    let mut taken: Vec<(DVec2, f64, [f64; 2])> = Vec::new();
    // Short ones first, so that long ones go around them.
    let long = |d: &Dim| match d {
        Dim::Distance { ends, .. } => ends[0].distance(ends[1]),
        _ => 0.0,
    };
    let mut dims: Vec<&Dim> = dims.iter().collect();
    dims.sort_by(|a, b| long(a).total_cmp(&long(b)));
    for dim in dims {
        match dim {
            Dim::Distance { ends: [a, b], text } => {
                let long = a.distance(*b);
                let along = reading((*b - *a).normalize_or_zero());
                if long < 1e-9 {
                    continue;
                }
                let up = along.perp();
                let away = ((*a + *b) * 0.5 - centre).dot(up);
                let side = if away < -1e-6 * long { -up } else { up };
                let wide = width(text) * h;
                let mut span = [a.dot(along), b.dot(along)];
                span.sort_by(f64::total_cmp);
                // A number that is longer than its line goes next to it.
                let beside = wide > long * 0.95;
                let room = match beside {
                    true => [span[0], span[1] + wide + h],
                    false => span,
                };
                let mut across = a.dot(side) + 4.0 * h;
                let hits = |across: f64| {
                    taken.iter().any(|(d, at, s)| {
                        let same = d.perp_dot(along).abs() < 0.02;
                        // (Its side may be the other one.)
                        let at = side.dot(d.perp()) * at;
                        same && (at - across).abs() < 2.2 * h
                            && s[0] + 0.1 * h < room[1]
                            && room[0] + 0.1 * h < s[1]
                    })
                };
                while hits(across) {
                    across += 0.5 * h;
                }
                taken.push((along, across * side.dot(up), room));
                let foot = |p: DVec2| p + side * (across - p.dot(side));
                for p in [*a, *b] {
                    let q = foot(p);
                    // From just beside the point to just past the line.
                    out.lines.push([
                        p + side * h.min(across - p.dot(side)) * 0.5,
                        q + side * h * 0.6,
                    ]);
                    out.tick(q, along, h);
                }
                let [from, to] = span.map(|x| along * x + side * across);
                let end = if beside { to + along * (wide + h) } else { to };
                out.lines.push([from, end]);
                let middle = match beside {
                    true => to + along * (h * 0.7 + wide * 0.5),
                    false => (from + to) * 0.5,
                };
                out.texts.push(Label {
                    at: middle + up * h * 0.75,
                    turn: along.to_angle(),
                    text: text.clone(),
                });
            }
            Dim::Round {
                ends: [a, b],
                radius,
                text,
            } => {
                let long = a.distance(*b);
                if long < 1e-9 {
                    continue;
                }
                let along = (*b - *a) / long;
                let read = reading(along);
                let wide = width(text) * h;
                let beside = wide > long * 0.9;
                let end = if beside { *b + along * (wide + h) } else { *b };
                out.lines.push([*a, end]);
                if !radius {
                    out.tick(*a, along, h);
                }
                out.tick(*b, along, h);
                let middle = match beside {
                    true => *b + along * (h * 0.7 + wide * 0.5),
                    false => (*a + *b) * 0.5,
                };
                out.texts.push(Label {
                    at: middle + read.perp() * h * 0.75,
                    turn: read.to_angle(),
                    text: text.clone(),
                });
            }
            Dim::Angle { corner, ends, text } => {
                let legs = ends.map(|e| e - *corner);
                let [p, q] = legs.map(|l| l.length());
                if p.min(q) < 1e-9 {
                    continue;
                }
                let r = (p.min(q) * 0.6).max(4.0 * h);
                for l in legs {
                    let far = l.length().max(r);
                    out.lines.push([*corner, *corner + l.normalize() * far]);
                }
                let from = legs[0].to_angle();
                let turn = legs[0].angle_to(legs[1]);
                let on = |t: f64| *corner + DVec2::from_angle(from + turn * t) * r;
                let n = ((turn.abs() / 0.1).ceil() as usize).max(2);
                for k in 0..n {
                    out.lines.push([k, k + 1].map(|k| on(k as f64 / n as f64)));
                }
                let out_of = DVec2::from_angle(from + turn * 0.5);
                out.texts.push(Label {
                    at: *corner + out_of * (r + h * 0.8 + width(text) * h * 0.5 * out_of.x.abs()),
                    turn: 0.0,
                    text: text.clone(),
                });
            }
            Dim::Note { at, text } => {
                for d in [DVec2::X, DVec2::Y] {
                    out.lines.push([*at - d * h * 0.5, *at + d * h * 0.5]);
                }
                out.texts.push(Label {
                    at: *at + DVec2::new(h + width(text) * h * 0.5, h),
                    turn: 0.0,
                    text: text.clone(),
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn distance(a: [f64; 2], b: [f64; 2]) -> Dim {
        Dim::Distance {
            ends: [a.into(), b.into()],
            text: "4000".into(),
        }
    }

    #[test]
    fn lines_go_outside_and_not_over_each_other() {
        let centre = DVec2::new(2.0, 1.0);
        let low = distance([0.0, 0.0], [4.0, 0.0]);
        let s = place(
            &[low.clone(), low.clone(), distance([4.0, 0.0], [8.0, 0.0])],
            centre,
            0.1,
        );
        // Below the drawing, the second one further out, the next part of the chain in line.
        let at: Vec<f64> = s.texts.iter().map(|t| t.at.y).collect();
        assert!((at[0] + 0.4 - 0.075).abs() < 1e-9, "{at:?}");
        assert!(
            at[1] < at[0] - 0.2 && (at[2] - at[0]).abs() < 1e-9,
            "{at:?}"
        );
        assert!(s.texts.iter().all(|t| t.turn == 0.0));
        // The other way round it is the same.
        assert_eq!(
            place(&[distance([4.0, 0.0], [0.0, 0.0])], centre, 0.1).texts,
            place(&[low], centre, 0.1).texts
        );
        // A long one goes around the parts, whatever was measured first.
        let whole = distance([0.0, 0.0], [8.0, 0.0]);
        let s = place(&[whole, distance([0.0, 0.0], [4.0, 0.0])], centre, 0.1);
        assert!(s.texts[1].at.x == 4.0 && s.texts[1].at.y < s.texts[0].at.y);
        // Left of the drawing, read from the right.
        let s = place(&[distance([0.0, 2.0], [0.0, 0.0])], centre, 0.1);
        assert!(s.texts[0].at.x < -0.4);
        assert!((s.texts[0].turn - std::f64::consts::FRAC_PI_2).abs() < 1e-9);
        let [lo, _] = s.bounds(0.1).unwrap();
        assert!(lo.x < s.texts[0].at.x);
    }

    #[test]
    fn a_long_number_goes_next_to_a_short_line() {
        let s = place(
            &[distance([0.0, 0.0], [0.05, 0.0])],
            DVec2::new(0.0, 5.0),
            0.1,
        );
        assert!(s.texts[0].at.x > 0.15);
    }

    #[test]
    fn angles_take_the_short_way() {
        let d = Dim::Angle {
            corner: DVec2::ZERO,
            ends: [DVec2::new(-1.0, 0.1), DVec2::new(-1.0, -0.1)],
            text: "11°".into(),
        };
        let s = place(&[d], DVec2::ZERO, 0.01);
        assert!(s.texts[0].at.x < -0.5);
        assert!(s.lines.iter().flatten().all(|p| p.x <= 0.0));
        // Nothing to divide by.
        let none = place(&[distance([1.0, 1.0], [1.0, 1.0])], DVec2::ZERO, 0.1);
        assert_eq!(none, Shapes::default());
    }
}
