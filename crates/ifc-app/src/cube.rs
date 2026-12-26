//! The view cube in the corner of the 3D view: how it is drawn, and what is under the mouse.

use eframe::egui;
use egui::epaint::Vertex;
use egui::{pos2, vec2, Color32, Mesh, Pos2, Rect, Shape, Stroke, Vec2};
use glam::Vec3;

/// The square it is in, with room for its shadow.
pub const SIZE: f32 = 124.0;
/// How round the edges are, and the corners of the sides on it. Half a side of the cube is 1.
const EDGE: f32 = 0.15;
const CORNER: f32 = 0.17;
/// Half a side without the round edges, and where the middle of a side ends.
const FLAT: f32 = 1.0 - EDGE * 0.8;
const MIDDLE: f32 = 0.6;

/// The name of a side, where it looks, and what is to the right on it.
const SIDES: [(&str, Vec3, Vec3); 6] = [
    ("Top", Vec3::Z, Vec3::X),
    ("Bottom", Vec3::NEG_Z, Vec3::X),
    ("Front", Vec3::NEG_Y, Vec3::X),
    ("Back", Vec3::Y, Vec3::NEG_X),
    ("Right", Vec3::X, Vec3::Y),
    ("Left", Vec3::NEG_X, Vec3::NEG_Y),
];

/// The names as pictures, so that they can lie flat on the sides.
#[derive(Default)]
pub struct Names {
    /// For this many pixels per point.
    sharp: f32,
    /// With their size in points.
    all: Vec<(egui::TextureHandle, Vec2)>,
}

impl Names {
    fn ready(&mut self, ctx: &egui::Context) {
        let sharp = ctx.pixels_per_point();
        if self.sharp == sharp && !self.all.is_empty() {
            return;
        }
        self.sharp = sharp;
        let font = super::look::bold(17.0);
        let new = |name: &str| {
            ctx.fonts_mut(|f| f.layout_no_wrap(name.into(), font.clone(), Color32::WHITE))
        };
        let texts: Vec<_> = SIDES.iter().map(|s| new(s.0)).collect();
        let letters = ctx.fonts(|f| f.image());
        let picture = |(side, text): (&(&str, Vec3, Vec3), std::sync::Arc<egui::Galley>)| {
            // One empty pixel around it.
            let [w, h] = [text.size().x, text.size().y].map(|x| (x * sharp).ceil() as usize + 2);
            let mut pixels = vec![Color32::TRANSPARENT; w * h];
            for row in &text.rows {
                // Four corners per letter.
                for v in row.visuals.mesh.vertices.chunks_exact(4) {
                    let min = |f: fn(&Vertex) -> f32| v.iter().map(f).fold(f32::MAX, f32::min);
                    let max = |f: fn(&Vertex) -> f32| v.iter().map(f).fold(0.0, f32::max);
                    let to = [
                        ((row.pos.x + min(|v| v.pos.x)) * sharp).round() as i32 + 1,
                        ((row.pos.y + min(|v| v.pos.y)) * sharp).round() as i32 + 1,
                    ];
                    let from = [min(|v| v.uv.x) as i32, min(|v| v.uv.y) as i32];
                    let size = [max(|v| v.uv.x) as i32, max(|v| v.uv.y) as i32];
                    for y in from[1]..size[1] {
                        for x in from[0]..size[0] {
                            let (i, j) = (to[0] + x - from[0], to[1] + y - from[1]);
                            let inside = (0..w as i32).contains(&i) && (0..h as i32).contains(&j);
                            let k = y as usize * letters.resolution()[0] + x as usize;
                            if let (true, Some(c)) = (inside, letters.pixels().get(k)) {
                                let p = &mut pixels[j as usize * w + i as usize];
                                if c.a() > p.a() {
                                    *p = *c;
                                }
                            }
                        }
                    }
                }
            }
            let image = egui::ColorImage::new([w, h], pixels);
            let size = vec2(w as f32, h as f32) / sharp;
            let name = format!("view cube {}", side.0);
            (
                ctx.load_texture(name, image, egui::TextureOptions::LINEAR),
                size,
            )
        };
        self.all = SIDES.iter().zip(texts).map(picture).collect();
    }
}

/// How the view is turned: right, up and forward.
pub type Turned = (Vec3, Vec3, Vec3);

struct Side {
    k: usize,
    n: Vec3,
    x: Vec3,
    y: Vec3,
}

/// The sides that can be seen.
fn seen((_, _, fwd): Turned) -> impl Iterator<Item = Side> {
    let all = SIDES.iter().enumerate();
    all.filter(move |(_, s)| -s.1.dot(fwd) > 0.02)
        .map(|(k, &(_, n, x))| Side {
            k,
            n,
            x,
            y: n.cross(x),
        })
}

/// Its square in a 3D view.
pub fn place(view: Rect) -> Rect {
    Rect::from_min_size(view.right_top() + vec2(-SIZE - 8.0, 8.0), Vec2::splat(SIZE))
}

/// Where a point of the cube is on the screen.
pub fn flat(rect: Rect, (right, up, _): Turned, p: Vec3) -> Pos2 {
    rect.center() + vec2(p.dot(right), -p.dot(up)) * (SIZE * 0.43 / 3f32.sqrt())
}

/// The side, edge or corner under the mouse, as the direction to look from.
pub fn under(rect: Rect, turned: Turned, mouse: Pos2) -> Option<Vec3> {
    for s in seen(turned) {
        let o = flat(rect, turned, s.n);
        let u = flat(rect, turned, s.n + s.x) - o;
        let v = flat(rect, turned, s.n + s.y) - o;
        let d = mouse - o;
        let area = u.x * v.y - u.y * v.x;
        if area.abs() < 1e-3 {
            continue;
        }
        let i = (d.x * v.y - d.y * v.x) / area;
        let j = (u.x * d.y - u.y * d.x) / area;
        if i.abs() <= 1.0 && j.abs() <= 1.0 {
            let part = |t: f32| match t.abs() > MIDDLE {
                true => t.signum(),
                false => 0.0,
            };
            return Some(s.n + s.x * part(i) + s.y * part(j));
        }
    }
    None
}

/// A square with round corners, from the middle of a side.
fn round_square() -> Vec<[f32; 2]> {
    let mut out = Vec::new();
    for (k, [a, b]) in [[1.0, 1.0], [-1.0, 1.0], [-1.0, -1.0], [1.0, -1.0]]
        .into_iter()
        .enumerate()
    {
        for i in 0..=6 {
            let t = (k as f32 + i as f32 / 6.0) * std::f32::consts::FRAC_PI_2;
            let m = FLAT - CORNER;
            out.push([a * m + t.cos() * CORNER, b * m + t.sin() * CORNER]);
        }
    }
    out
}

/// What of a shape lies between two values of its first or second number.
fn between(shape: &[[f32; 2]], axis: usize, from: f32, to: f32) -> Vec<[f32; 2]> {
    let cut = |shape: &[[f32; 2]], keep: &dyn Fn(f32) -> f32| {
        let mut out = Vec::new();
        for (i, a) in shape.iter().enumerate() {
            let b = shape[(i + 1) % shape.len()];
            let (p, q) = (keep(a[axis]), keep(b[axis]));
            if p >= 0.0 {
                out.push(*a);
            }
            if (p >= 0.0) != (q >= 0.0) {
                let t = p / (p - q);
                out.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
            }
        }
        out
    };
    cut(&cut(shape, &|v| v - from), &|v| to - v)
}

/// The outline around points, in order.
fn hull(mut p: Vec<Pos2>) -> Vec<Pos2> {
    p.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    let half = |points: &mut dyn Iterator<Item = &Pos2>| {
        let mut out: Vec<Pos2> = Vec::new();
        for &c in points {
            while let [.., a, b] = out[..] {
                if (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x) > 0.0 {
                    break;
                }
                out.pop();
            }
            out.push(c);
        }
        out.pop();
        out
    };
    let mut out = half(&mut p.iter());
    out.extend(half(&mut p.iter().rev()));
    out
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    a.lerp_to_gamma(b, t.clamp(0.0, 1.0))
}

/// `chosen`: what is under the mouse. `light`: on a light background.
pub fn draw(
    ctx: &egui::Context,
    names: &mut Names,
    rect: Rect,
    turned: Turned,
    chosen: Option<Vec3>,
    light: bool,
) -> Vec<Shape> {
    names.ready(ctx);
    let (right, up, fwd) = turned;
    let at = |p: Vec3| flat(rect, turned, p);
    let rgb = Color32::from_rgb;
    let (lit, dim, edge, ink) = match light {
        true => (
            rgb(255, 255, 255),
            rgb(202, 210, 222),
            rgb(166, 177, 193),
            rgb(44, 54, 70),
        ),
        false => (
            rgb(94, 104, 121),
            rgb(50, 56, 67),
            rgb(128, 140, 160),
            rgb(240, 244, 250),
        ),
    };
    let accent = super::look::accent(!light);
    let mut out = Vec::new();

    // The whole cube with its round edges: what is around eight balls.
    let ball = SIZE * 0.43 / 3f32.sqrt() * EDGE;
    let mut around = Vec::new();
    for k in 0..8 {
        let sign = |bit: i32| if k & bit == 0 { -1.0 } else { 1.0 };
        let c = at(Vec3::new(sign(1), sign(2), sign(4)) * (1.0 - EDGE));
        around.extend(
            (0..32).map(|i| c + Vec2::angled(i as f32 / 32.0 * std::f32::consts::TAU) * ball),
        );
    }
    let around = hull(around);

    // Its shadow, softer to the outside.
    let mut shadow = Mesh::default();
    let below = vec2(0.0, 3.0);
    let dark = Color32::from_black_alpha(if light { 60 } else { 110 });
    let n = around.len() as u32;
    for p in &around {
        let away = (*p - rect.center()).normalized();
        shadow.colored_vertex(*p + below, dark);
        shadow.colored_vertex(*p + below + away * 4.0, dark.gamma_multiply(0.35));
        shadow.colored_vertex(*p + below + away * 10.0, Color32::TRANSPARENT);
    }
    for i in 0..n {
        let j = (i + 1) % n;
        for ring in 0..2 {
            let [a, b, c, d] = [
                3 * i + ring,
                3 * j + ring,
                3 * j + ring + 1,
                3 * i + ring + 1,
            ];
            shadow.add_triangle(a, b, c);
            shadow.add_triangle(a, c, d);
        }
    }
    for i in 2..n {
        shadow.add_triangle(0, 3 * (i - 1), 3 * i);
    }
    out.push(Shape::mesh(shadow));
    out.push(Shape::convex_polygon(around, edge, Stroke::NONE));

    // The light comes from above on the left, a little from the eye.
    let lamp = (up * 1.0 - right * 0.45 - fwd * 0.9).normalize();
    let square = round_square();
    // The names, and what is under the mouse on all sides that it is on.
    let (mut texts, mut marked) = (Vec::new(), Vec::new());
    let mut brightest = 0f32;
    for s in seen(turned) {
        let on = |[i, j]: [f32; 2]| s.n + s.x * i + s.y * j;
        let shape = |list: &[[f32; 2]]| list.iter().map(|&p| at(on(p))).collect::<Vec<_>>();
        let bright = s.n.dot(lamp).max(0.0);
        let base = mix(dim, lit, bright);
        out.push(Shape::convex_polygon(shape(&square), base, Stroke::NONE));
        // Lighter to the top of the screen, darker to the bottom.
        let mut shine = Mesh::default();
        for &p in &square {
            let high = (s.x * p[0] + s.y * p[1]).dot(up);
            let c = match high > 0.0 {
                true => Color32::from_white_alpha((high * if light { 60.0 } else { 26.0 }) as u8),
                false => Color32::from_black_alpha((-high * if light { 14.0 } else { 34.0 }) as u8),
            };
            shine.colored_vertex(at(on(p)), c);
        }
        for i in 2..square.len() as u32 {
            shine.add_triangle(0, i - 1, i);
        }
        out.push(Shape::mesh(shine));

        let mut whole = false;
        if let Some(c) = chosen.filter(|c| c.dot(s.n) > 0.5) {
            let part = |v: f32| match v.round() as i32 {
                0 => (-MIDDLE, MIDDLE),
                1 => (MIDDLE, 1.0),
                _ => (-1.0, -MIDDLE),
            };
            let (i, j) = (c.dot(s.x), c.dot(s.y));
            whole = i.abs() < 0.5 && j.abs() < 0.5;
            let piece = match whole {
                true => square.clone(),
                false => {
                    let (a, b) = part(i);
                    let (c, d) = part(j);
                    between(&between(&square, 0, a, b), 1, c, d)
                }
            };
            marked.extend(shape(&piece));
            brightest = brightest.max(bright);
        }

        // The name lies on the side, turned so that it can be read.
        let (mut x, mut y) = (s.x, s.y);
        if s.n.z != 0.0 {
            for _ in 0..3 {
                let turn = (-y, x);
                if turn.1.dot(up) > y.dot(up) + 1e-3 {
                    (x, y) = turn;
                } else if (-turn.1).dot(up) > y.dot(up) + 1e-3 {
                    (x, y) = (y, -x);
                }
            }
        }
        let clear = ((-s.n.dot(fwd) - 0.12) / 0.25).clamp(0.0, 1.0);
        let Some((texture, size)) = names.all.get(s.k).filter(|_| clear > 0.0) else {
            continue;
        };
        // All names have letters of the same height.
        let half = *size * (0.5 * 1.42 / names.all[1].1.x);
        let color = match whole {
            true if light => Color32::WHITE,
            true => rgb(10, 20, 34),
            false => ink,
        };
        let mut text = Mesh::with_texture(texture.id());
        for [i, j] in [[-1.0, 1.0], [1.0, 1.0], [1.0, -1.0], [-1.0, -1.0]] {
            text.vertices.push(Vertex {
                pos: at(s.n + x * (i * half.x) + y * (j * half.y)),
                uv: pos2((i + 1.0) / 2.0, (1.0 - j) / 2.0),
                color: color.gamma_multiply(clear),
            });
        }
        text.add_triangle(0, 1, 2);
        text.add_triangle(0, 2, 3);
        texts.push(Shape::mesh(text));
    }
    if marked.len() > 2 {
        // (Around all of it: also over the round edge between two sides.)
        let color = mix(accent, Color32::BLACK, 0.25 * (1.0 - brightest));
        out.push(Shape::convex_polygon(hull(marked), color, Stroke::NONE));
    }
    out.extend(texts);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The view from a direction.
    fn from(d: Vec3) -> Turned {
        let fwd = -d.normalize();
        let right = fwd.cross(Vec3::Z).normalize();
        (right, right.cross(fwd), fwd)
    }

    #[test]
    fn sides_edges_and_corners_are_found() {
        let rect = Rect::from_min_size(pos2(50.0, 20.0), Vec2::splat(SIZE));
        let t = from(Vec3::new(0.8, -1.0, 0.7));
        for (p, want) in [
            (Vec3::new(0.0, -1.0, 0.0), Vec3::new(0.0, -1.0, 0.0)),
            (Vec3::new(1.0, 0.2, 0.1), Vec3::new(1.0, 0.0, 0.0)),
            (Vec3::new(0.0, 0.3, 1.0), Vec3::new(0.0, 0.0, 1.0)),
            (Vec3::new(0.8, -1.0, 0.0), Vec3::new(1.0, -1.0, 0.0)),
            (Vec3::new(0.8, -1.0, 0.9), Vec3::new(1.0, -1.0, 1.0)),
        ] {
            assert_eq!(under(rect, t, flat(rect, t, p)), Some(want), "{p}");
        }
        assert_eq!(under(rect, t, rect.min), None);
    }

    /// Every place on the cube belongs to something, from wherever it is looked at, and the whole
    /// cube stays in its square.
    #[test]
    fn it_has_no_gaps() {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), Vec2::splat(SIZE));
        for k in 0..40 {
            let a = k as f32 * 0.7;
            let t = from(Vec3::new(a.cos(), a.sin(), (k as f32 * 0.37).sin() * 2.0));
            for s in seen(t) {
                for (i, j) in (0..100).map(|q| (q % 10, q / 10)) {
                    let [i, j] = [i, j].map(|v| v as f32 / 4.6 - 0.98);
                    let p = flat(rect, t, s.n + s.x * i + s.y * j);
                    assert!(rect.contains(p) && under(rect, t, p).is_some());
                }
            }
        }
    }

    #[test]
    fn parts_of_a_round_square() {
        let area = |p: &[[f32; 2]]| {
            let next = p.iter().cycle().skip(1);
            let twice: f32 = p
                .iter()
                .zip(next)
                .map(|(a, b)| a[0] * b[1] - a[1] * b[0])
                .sum();
            twice / 2.0
        };
        let all = round_square();
        let cuts = [-1.0, -MIDDLE, MIDDLE, 1.0];
        let mut sum = 0.0;
        for (i, j) in (0..9).map(|k| (k % 3, k / 3)) {
            let part = between(&all, 0, cuts[i], cuts[i + 1]);
            sum += area(&between(&part, 1, cuts[j], cuts[j + 1]));
        }
        assert!((sum - area(&all)).abs() < 1e-4);
    }
}
