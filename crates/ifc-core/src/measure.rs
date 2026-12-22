//! Measuring between points, lines and surfaces: finding the whole edge or surface at a place on
//! an element, and the distance between two of them.

use crate::geometry::{Geometry, Instance};
use crate::section::{self, Cut, Edge, Snap};
use glam::{DMat3, DMat4, DVec2, DVec3};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::OnceLock;

type P = [f64; 3];

/// Cosine of the largest bend (25 degrees) between the pieces of a round edge or surface.
const ROUND: f64 = 0.906;
/// The same for a straight or flat one (0.4 degrees).
const EVEN: f64 = 0.999_975;
/// Pieces of a round edge or surface differ less than this in size.
const SIMILAR: f64 = 4.0;

/// What can be measured to.
#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    Point(P),
    Line([P; 2]),
    /// A round edge, as short straight ones.
    Curve(Vec<[P; 2]>),
    Flat {
        normal: P,
        triangles: Vec<[P; 3]>,
    },
    Round(Vec<[P; 3]>),
}

/// A shape with the place on it that was chosen.
#[derive(Clone, Debug, PartialEq)]
pub struct Feature {
    pub shape: Shape,
    pub at: P,
}

impl Feature {
    pub fn point(at: P) -> Feature {
        let shape = Shape::Point(at);
        Feature { shape, at }
    }

    /// Moves it to other coordinates. `m` must scale all directions alike.
    pub fn placed(&self, m: &DMat4) -> Feature {
        let p = |p: &P| m.transform_point3(DVec3::from(*p)).to_array();
        let tris = |t: &[[P; 3]]| t.iter().map(|t| [p(&t[0]), p(&t[1]), p(&t[2])]).collect();
        let edge = |e: &[P; 2]| [p(&e[0]), p(&e[1])];
        Feature {
            at: p(&self.at),
            shape: match &self.shape {
                Shape::Point(x) => Shape::Point(p(x)),
                Shape::Line(e) => Shape::Line(edge(e)),
                Shape::Curve(e) => Shape::Curve(e.iter().map(edge).collect()),
                Shape::Flat { normal, triangles } => Shape::Flat {
                    normal: m
                        .transform_vector3(DVec3::from(*normal))
                        .normalize()
                        .to_array(),
                    triangles: tris(triangles),
                },
                Shape::Round(t) => Shape::Round(tris(t)),
            },
        }
    }

    pub fn name(&self) -> &'static str {
        match self.shape {
            Shape::Point(_) => "Point",
            Shape::Line(_) => "Line",
            Shape::Curve(_) => "Round edge",
            Shape::Flat { .. } => "Surface",
            Shape::Round(_) => "Round surface",
        }
    }

    /// Length of a line or round edge.
    pub fn length(&self) -> Option<f64> {
        let len = |e: &[P; 2]| DVec3::from(e[0]).distance(DVec3::from(e[1]));
        match &self.shape {
            Shape::Line(e) => Some(len(e)),
            Shape::Curve(e) => {
                let more = self.round().map_or(1.0, |r| r.more);
                Some(e.iter().map(len).sum::<f64>() * more)
            }
            _ => None,
        }
    }

    /// Area of a surface.
    pub fn area(&self) -> Option<f64> {
        let area = |t: &[P; 3]| {
            let [a, b, c] = t.map(DVec3::from);
            (b - a).cross(c - a).length() * 0.5
        };
        match &self.shape {
            Shape::Flat { triangles, .. } => Some(triangles.iter().map(area).sum()),
            Shape::Round(triangles) => {
                let more = self.round().map_or(1.0, |r| r.more);
                Some(triangles.iter().map(area).sum::<f64>() * more)
            }
            _ => None,
        }
    }

    /// The circle of a round edge or the cylinder of a round surface, if it is one.
    pub fn round(&self) -> Option<Round> {
        // The axis is at a right angle to everything in `flat`.
        let (points, flat): (Vec<DVec3>, Vec<DVec3>) = match &self.shape {
            Shape::Curve(e) => (
                e.iter().flatten().map(|p| (*p).into()).collect(),
                e.iter()
                    .map(|e| DVec3::from(e[1]) - DVec3::from(e[0]))
                    .collect(),
            ),
            Shape::Round(t) => (
                t.iter().flatten().map(|p| (*p).into()).collect(),
                t.iter()
                    .map(|t| {
                        let [a, b, c] = t.map(DVec3::from);
                        (b - a).cross(c - a)
                    })
                    .collect(),
            ),
            _ => return None,
        };
        let long = |a: &&DVec3, b: &&DVec3| a.length_squared().total_cmp(&b.length_squared());
        let first = flat.iter().max_by(long)?.normalize();
        // Slivers have no exact direction.
        let least = flat.iter().max_by(long)?.length() * 0.05;
        let sure: Vec<DVec3> = flat
            .iter()
            .filter(|d| d.length() > least)
            .map(|d| d.normalize())
            .collect();
        let crosses: Vec<DVec3> = sure.iter().map(|d| first.cross(*d)).collect();
        let axis = crosses.iter().max_by(long)?.try_normalize()?;
        if sure.iter().any(|d| d.dot(axis).abs() > 0.01) {
            return None;
        }

        // The circle through the points, seen along the axis.
        let o = points.iter().sum::<DVec3>() / points.len() as f64;
        let (x, y) = axis.any_orthonormal_pair();
        let seen: Vec<DVec2> = points
            .iter()
            .map(|p| DVec2::new((*p - o).dot(x), (*p - o).dot(y)))
            .collect();
        let size = seen.iter().map(|p| p.length()).fold(0.0, f64::max);
        if size <= 0.0 {
            return None;
        }
        let (mut m, mut v) = (DMat3::ZERO, DVec3::ZERO);
        for p in &seen {
            let row = (*p / size).extend(1.0);
            m += DMat3::from_cols(row * row.x, row * row.y, row);
            v += row * (row.x * row.x + row.y * row.y);
        }
        if m.determinant().abs() < 1e-9 {
            return None;
        }
        let c = m.inverse() * v;
        let middle = DVec2::new(c.x, c.y) * 0.5;
        let radius = (c.z + middle.length_squared()).sqrt() * size;
        let middle = middle * size;
        // Also false for NaN.
        let fits = |p: &DVec2| (p.distance(middle) - radius).abs() < radius * 0.004;
        if !seen.iter().all(fits) {
            return None;
        }

        let mut turns: Vec<f64> = seen.iter().map(|p| (*p - middle).to_angle()).collect();
        turns.sort_by(f64::total_cmp);
        let round = turns.first()? + std::f64::consts::TAU;
        turns.push(round);
        let gaps = || turns.windows(2).map(|t| t[1] - t[0]);
        let whole = gaps().all(|g| g < 1.2);
        let more = if whole {
            let sides: f64 = gaps().map(|g| 2.0 * (g * 0.5).sin()).sum();
            std::f64::consts::TAU / sides
        } else {
            1.0
        };
        let centre = o + x * middle.x + y * middle.y;
        let along = |p: &DVec3| (*p - centre).dot(axis);
        let from = points.iter().map(along).fold(f64::INFINITY, f64::min);
        let to = points.iter().map(along).fold(f64::NEG_INFINITY, f64::max);
        Some(Round {
            axis: [from, to].map(|t| (centre + axis * t).to_array()),
            radius,
            whole,
            more,
        })
    }

    /// The centre of a circle, or the axis of a cylinder.
    pub fn centre(&self) -> Option<Feature> {
        let Round { axis: [a, b], .. } = self.round()?;
        let (a, b) = (DVec3::from(a), DVec3::from(b));
        if let Shape::Curve(_) = self.shape {
            return Some(Feature::point(((a + b) * 0.5).to_array()));
        }
        let d = (b - a).normalize_or_zero();
        Some(Feature {
            at: (a + d * (DVec3::from(self.at) - a).dot(d)).to_array(),
            shape: Shape::Line([a.to_array(), b.to_array()]),
        })
    }

    fn pieces(&self) -> Vec<Piece> {
        match &self.shape {
            Shape::Point(p) => vec![Piece::new(&[*p])],
            Shape::Line(e) => vec![Piece::new(e)],
            Shape::Curve(e) => e.iter().map(|e| Piece::new(e)).collect(),
            Shape::Flat { triangles, .. } | Shape::Round(triangles) => {
                triangles.iter().map(|t| Piece::new(t)).collect()
            }
        }
    }
}

/// A circle or cylinder.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Round {
    /// From one end of a cylinder to the other; for a circle twice its centre.
    pub axis: [P; 2],
    pub radius: f64,
    /// All around, not only a part.
    pub whole: bool,
    /// The true circle is longer than the straight pieces it is drawn with.
    more: f64,
}

/// How a distance was measured.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Way {
    /// Straight from one point to the other.
    Direct,
    /// The length of one line.
    Length,
    /// At a right angle to a line or surface, or between parallel ones.
    Perpendicular,
    /// The shortest one between two shapes.
    Shortest,
    /// Across a whole circle or cylinder.
    Diameter,
    /// From the centre to a part of one.
    Radius,
    /// Not a distance: the area of one surface.
    Area(f64),
    /// Not a distance: `angle` is the one between two points, seen from a third.
    Angle,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Distance {
    pub ends: [P; 2],
    pub way: Way,
    /// Where an end lies beside the line or surface: from there to the nearest place on it.
    pub beside: [Option<P>; 2],
    /// Between two directions that are not parallel, in degrees (0 to 90).
    pub angle: Option<f64>,
}

impl Distance {
    fn new(a: DVec3, b: DVec3, way: Way) -> Distance {
        Distance {
            ends: [a.to_array(), b.to_array()],
            way,
            beside: [None; 2],
            angle: None,
        }
    }

    pub fn delta(&self) -> P {
        [0, 1, 2].map(|k| self.ends[1][k] - self.ends[0][k])
    }

    pub fn length(&self) -> f64 {
        DVec3::from(self.delta()).length()
    }
}

/// The distance between two shapes: the way a person would measure it.
pub fn distance(a: &Feature, b: &Feature) -> Distance {
    use Shape::*;
    let (pa, pb) = (DVec3::from(a.at), DVec3::from(b.at));
    if a.shape == b.shape {
        // Twice the same one: how large it is.
        if let Line(e) = &a.shape {
            return Distance::new(e[0].into(), e[1].into(), Way::Length);
        }
        if let Some(r) = a.round() {
            let [from, to] = r.axis.map(DVec3::from);
            let axis = (to - from).normalize_or_zero();
            let centre = match a.shape {
                Curve(_) => (from + to) * 0.5,
                _ => from + axis * (pb - from).dot(axis),
            };
            let out = (pb - centre).normalize_or_zero() * r.radius;
            return if r.whole {
                Distance::new(centre - out, centre + out, Way::Diameter)
            } else {
                Distance::new(centre, centre + out, Way::Radius)
            };
        }
        let way = a.area().map_or(Way::Direct, Way::Area);
        return Distance::new(pa, pb, way);
    }
    let along = |e: &[P; 2]| (DVec3::from(e[1]) - DVec3::from(e[0])).normalize_or_zero();
    let on_line = |p: DVec3, e: &[P; 2]| {
        let (o, d) = (DVec3::from(e[0]), along(e));
        o + d * (p - o).dot(d)
    };
    let on_plane = |p: DVec3, n: &P, t: &[[P; 3]]| {
        let n = DVec3::from(*n);
        let o = t.first().map_or(p, |t| t[0].into());
        p - n * (p - o).dot(n)
    };
    // From a place on one shape at a right angle to the other one.
    let foot = |p: DVec3, to: &Feature, foot: DVec3| {
        let mut d = Distance::new(p, foot, Way::Perpendicular);
        let near = nearest(&[Piece::new(&[foot.to_array()])], &to.pieces());
        if let Some((_, q)) = near {
            // More than rounding.
            if q.distance(foot) > 1e-6 * (1.0 + q.length()) {
                d.beside[1] = Some(q.to_array());
            }
        }
        d
    };
    let turned = |mut d: Distance| {
        d.ends.swap(0, 1);
        d.beside.swap(0, 1);
        d
    };
    // Parallel, but not the one a continuation of the other.
    let apart = |d: &Distance| d.length() > 1e-6 * (1.0 + pa.length());
    let mut angle = None;
    match (&a.shape, &b.shape) {
        (Point(p), Point(q)) => return Distance::new((*p).into(), (*q).into(), Way::Direct),
        (Point(_), Line(e)) => return foot(pa, b, on_line(pa, e)),
        (Line(e), Point(_)) => return turned(foot(pb, a, on_line(pb, e))),
        (Point(_), Flat { normal, triangles }) => {
            return foot(pa, b, on_plane(pa, normal, triangles))
        }
        (Flat { normal, triangles }, Point(_)) => {
            return turned(foot(pb, a, on_plane(pb, normal, triangles)))
        }
        (Line(e), Line(f)) => {
            let cos = along(e).dot(along(f)).abs();
            if cos > EVEN {
                let d = foot(pa, b, on_line(pa, f));
                if apart(&d) {
                    return d;
                }
            } else {
                angle = Some(cos.min(1.0).acos());
            }
        }
        (Line(e), Flat { normal, triangles }) => {
            let sin = along(e).dot((*normal).into()).abs();
            if sin < 0.007 {
                let d = foot(pa, b, on_plane(pa, normal, triangles));
                if apart(&d) {
                    return d;
                }
            } else {
                angle = Some(sin.min(1.0).asin());
            }
        }
        (Flat { normal, triangles }, Line(e)) => {
            let sin = along(e).dot((*normal).into()).abs();
            if sin < 0.007 {
                let d = foot(pb, a, on_plane(pb, normal, triangles));
                if apart(&d) {
                    return turned(d);
                }
            } else {
                angle = Some(sin.min(1.0).asin());
            }
        }
        (Flat { normal: m, .. }, Flat { normal, triangles }) => {
            let cos = DVec3::from(*m).dot((*normal).into()).abs();
            if cos > EVEN {
                let d = foot(pa, b, on_plane(pa, normal, triangles));
                if apart(&d) {
                    return d;
                }
            } else {
                angle = Some(cos.min(1.0).acos());
            }
        }
        _ => {}
    }
    let (p, q) = nearest(&a.pieces(), &b.pieces()).unwrap_or((pa, pb));
    Distance {
        angle: angle.map(f64::to_degrees),
        ..Distance::new(p, q, Way::Shortest)
    }
}

/// The angle at `at` between the directions to two other points, in degrees (0 to 180).
pub fn angle(from: P, at: P, to: P) -> Distance {
    let [from, at, to] = [from, at, to].map(DVec3::from);
    let (a, b) = (from - at, to - at);
    let turn = a.cross(b).length().atan2(a.dot(b));
    Distance {
        angle: Some(turn.to_degrees()),
        ..Distance::new(from, to, Way::Angle)
    }
}

/// One to three corners, with a ball around them.
struct Piece {
    p: [DVec3; 3],
    n: usize,
    middle: DVec3,
    reach: f64,
}

impl Piece {
    fn new(points: &[P]) -> Piece {
        let mut p = [DVec3::from(points[0]); 3];
        for (a, b) in p.iter_mut().zip(points) {
            *a = (*b).into();
        }
        let n = points.len();
        let middle = p[..n].iter().sum::<DVec3>() / n as f64;
        let reach = p.iter().map(|p| p.distance(middle)).fold(0.0, f64::max);
        Piece {
            p,
            n,
            middle,
            reach,
        }
    }

    fn sides(&self) -> impl Iterator<Item = [DVec3; 2]> + '_ {
        // A point counts as a line of no length.
        let sides: &[(usize, usize)] = match self.n {
            3 => &[(0, 1), (1, 2), (2, 0)],
            2 => &[(0, 1)],
            _ => &[(0, 0)],
        };
        sides.iter().map(|&(i, j)| [self.p[i], self.p[j]])
    }
}

/// The nearest places of two shapes.
fn nearest(a: &[Piece], b: &[Piece]) -> Option<(DVec3, DVec3)> {
    let best = |x: Option<(f64, DVec3, DVec3)>, y: Option<(f64, DVec3, DVec3)>| match (x, y) {
        (Some(x), Some(y)) => Some(if y.0 < x.0 { y } else { x }),
        (x, y) => x.or(y),
    };
    a.par_iter()
        .map(|a| {
            let mut found: Option<(f64, DVec3, DVec3)> = None;
            for b in b {
                let least = a.middle.distance(b.middle) - a.reach - b.reach;
                if found.is_some_and(|f| least > 0.0 && least * least >= f.0) {
                    continue;
                }
                let mut take = |p: DVec3, q: DVec3| {
                    let d = p.distance_squared(q);
                    if found.is_none_or(|f| d < f.0) {
                        found = Some((d, p, q));
                    }
                };
                for s in a.sides() {
                    for t in b.sides() {
                        let (p, q) = between_lines(s, t);
                        take(p, q);
                    }
                }
                if b.n == 3 {
                    a.p[..a.n]
                        .iter()
                        .for_each(|p| take(*p, on_triangle(*p, &b.p)));
                    if let Some(p) = a.sides().find_map(|s| through(s, &b.p)) {
                        take(p, p);
                    }
                }
                if a.n == 3 {
                    b.p[..b.n]
                        .iter()
                        .for_each(|p| take(on_triangle(*p, &a.p), *p));
                    if let Some(p) = b.sides().find_map(|s| through(s, &a.p)) {
                        take(p, p);
                    }
                }
            }
            found
        })
        .reduce(|| None, best)
        .map(|(_, p, q)| (p, q))
}

/// The nearest places of two lines of limited length.
fn between_lines([a, b]: [DVec3; 2], [c, d]: [DVec3; 2]) -> (DVec3, DVec3) {
    let (u, v, r) = (b - a, d - c, a - c);
    let (uu, vv, uv) = (u.length_squared(), v.length_squared(), u.dot(v));
    let (ur, vr) = (u.dot(r), v.dot(r));
    let det = uu * vv - uv * uv;
    let mut s = if det > 1e-14 * uu * vv {
        ((uv * vr - ur * vv) / det).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mut t = if vv > 0.0 { (uv * s + vr) / vv } else { 0.0 };
    if !(0.0..=1.0).contains(&t) || vv == 0.0 {
        t = t.clamp(0.0, 1.0);
        s = if uu > 0.0 {
            ((uv * t - ur) / uu).clamp(0.0, 1.0)
        } else {
            0.0
        };
    }
    (a + u * s, c + v * t)
}

/// The place on a triangle nearest to a point.
fn on_triangle(p: DVec3, t: &[DVec3; 3]) -> DVec3 {
    let n = (t[1] - t[0]).cross(t[2] - t[0]);
    if n.length_squared() > 0.0 {
        let inside = (0..3).all(|k| {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            n.dot((b - a).cross(p - a)) >= 0.0
        });
        if inside {
            return p - n * ((p - t[0]).dot(n) / n.length_squared());
        }
    }
    let on = |k: usize| between_lines([p, p], [t[k], t[(k + 1) % 3]]).1;
    let by = |a: &DVec3, b: &DVec3| a.distance_squared(p).total_cmp(&b.distance_squared(p));
    [on(0), on(1), on(2)].into_iter().min_by(by).unwrap()
}

/// Where a line goes through a triangle.
fn through([a, b]: [DVec3; 2], t: &[DVec3; 3]) -> Option<DVec3> {
    let n = (t[1] - t[0]).cross(t[2] - t[0]);
    let (x, y) = ((a - t[0]).dot(n), (b - t[0]).dot(n));
    if x * y > 0.0 || x == y {
        return None;
    }
    let p = a + (b - a) * (x / (x - y));
    (0..3)
        .all(|k| n.dot((t[(k + 1) % 3] - t[k]).cross(p - t[k])) >= 0.0)
        .then_some(p)
}

/// Where a ray meets an element.
#[derive(Clone, Copy, Debug)]
pub struct Touch {
    pub point: P,
    pub normal: P,
    /// Which plane's cut surface it is on.
    cap: Option<usize>,
}

/// Finds the parts of an element without looking through all of them.
pub struct Index {
    /// Element and part, in order.
    inline: Vec<(u32, u32)>,
    instances: Vec<(u32, u32)>,
}

impl Index {
    pub fn new(g: &Geometry) -> Index {
        let sorted = |mut v: Vec<(u32, u32)>| {
            v.par_sort_unstable();
            v
        };
        let inline = g.inline.iter().zip(0..).map(|(m, i)| (m.0, i));
        let instances = g.instances.iter().zip(0..).map(|(x, i)| (x.product, i));
        Index {
            inline: sorted(inline.collect()),
            instances: sorted(instances.collect()),
        }
    }

    /// Every triangle of an element, in the coordinates of the geometry.
    pub fn triangles(&self, g: &Geometry, product: u32, f: &mut dyn FnMut([DVec3; 3])) {
        let point = |p: [f32; 3]| glam::Vec3::from(p).as_dvec3();
        for i in Index::of(&self.inline, product) {
            let mesh = &g.inline[i].1;
            for t in mesh.indices.chunks_exact(3) {
                f([0, 1, 2].map(|k| point(mesh.positions[t[k] as usize])));
            }
        }
        for i in Index::of(&self.instances, product) {
            let x = &g.instances[i];
            let mesh = &g.shared[x.shared as usize];
            let rows = x.rows.map(|r| r.map(|v| v as f64));
            let place = |p: [f32; 3]| {
                let p = point(p);
                DVec3::from(rows.map(|r| r[0] * p.x + r[1] * p.y + r[2] * p.z + r[3]))
            };
            for t in mesh.indices.chunks_exact(3) {
                f([0, 1, 2].map(|k| place(mesh.positions[t[k] as usize])));
            }
        }
    }

    fn of(all: &[(u32, u32)], product: u32) -> impl Iterator<Item = usize> + '_ {
        let from = all.partition_point(|x| x.0 < product);
        let these = all[from..].iter().take_while(move |x| x.0 == product);
        these.map(|x| x.1 as usize)
    }
}

/// Edges joined where they go on straight.
struct Lines {
    /// Per edge: its line.
    of: Vec<usize>,
    ends: Vec<[P; 2]>,
    /// Per line: those it goes on in with a small bend.
    bends: Vec<Vec<usize>>,
}

/// One element, ready for finding places on it. Kept while the cursor is over the element.
pub struct Body {
    /// Only this element, as product 0.
    geometry: Geometry,
    /// What is above `normal · p = pos` is cut away.
    planes: Vec<(P, f64)>,
    room: f64,
    caps: Vec<(usize, Cut)>,
    edges: OnceLock<Vec<Edge>>,
    /// The edges that end at a place.
    ends: OnceLock<FxHashMap<[i64; 3], Vec<usize>>>,
    lines: OnceLock<Lines>,
    faces: OnceLock<Faces>,
}

/// Which pieces belong to the same round edge or surface, given their sizes and the pairs with a
/// small bend between them. The straight side next to a rounded corner is no part of the rounding:
/// it is far larger. Slivers between pieces of the same size, left where a body was cut, are.
fn links(size: &[f64], mut pairs: Vec<(usize, usize)>) -> Vec<Vec<usize>> {
    pairs.sort_unstable();
    pairs.dedup();
    let alike = |a: usize, b: usize| size[a] < size[b] * SIMILAR && size[b] < size[a] * SIMILAR;
    let mut out = vec![Vec::new(); size.len()];
    let mut larger = vec![Vec::new(); size.len()];
    for &(a, b) in &pairs {
        if alike(a, b) {
            out[a].push(b);
            out[b].push(a);
        } else if size[a] < size[b] {
            larger[a].push(b);
        } else {
            larger[b].push(a);
        }
    }
    for (k, near) in larger.iter().enumerate() {
        for &a in near {
            if near.iter().any(|&b| a != b && alike(a, b)) {
                out[k].push(a);
                out[a].push(k);
            }
        }
    }
    out
}

/// The triangles of an element, and the flat parts they form.
struct Faces {
    triangles: Vec<[DVec3; 3]>,
    normals: Vec<DVec3>,
    corners: Vec<[u32; 3]>,
    /// Per triangle: its flat part.
    part: Vec<u32>,
    area: Vec<f64>,
    /// Flat parts that go on in each other with a small bend.
    bends: Vec<Vec<usize>>,
}

impl Body {
    /// `room`: how far above a plane a point still counts as on it.
    pub fn new(
        g: &Geometry,
        index: &Index,
        product: u32,
        planes: Vec<(P, f64)>,
        room: f64,
    ) -> Body {
        let inline = Index::of(&index.inline, product);
        let inline = inline.map(|i| (0, g.inline[i].1.clone())).collect();
        let used = Index::of(&index.instances, product);
        let used: Vec<&Instance> = used.map(|i| &g.instances[i]).collect();
        let geometry = Geometry {
            unit: g.unit,
            inline,
            shared: used
                .iter()
                .map(|i| g.shared[i.shared as usize].clone())
                .collect(),
            instances: used
                .iter()
                .enumerate()
                .map(|(k, i)| Instance {
                    shared: k as u32,
                    product: 0,
                    rows: i.rows,
                })
                .collect(),
            product_bounds: vec![g.product_bounds[product as usize]],
            bounds: g.bounds,
            ..Default::default()
        };
        let caps = planes
            .iter()
            .enumerate()
            .filter_map(|(k, p)| Some((k, section::cut_one(&geometry, 0, p.0, p.1)?)))
            .collect();
        Body {
            geometry,
            planes,
            room,
            caps,
            edges: OnceLock::new(),
            ends: OnceLock::new(),
            lines: OnceLock::new(),
            faces: OnceLock::new(),
        }
    }

    fn shown(&self, p: P, room: f64) -> bool {
        let above = |(n, pos): &(P, f64)| DVec3::from(*n).dot(p.into()) - pos;
        self.planes.iter().all(|c| above(c) <= room)
    }

    /// The first visible place on a ray, cut surfaces included.
    pub fn hit(&self, from: P, dir: P) -> Option<Touch> {
        let room = self.room * 2.0;
        let depth = |p: P| DVec3::from(dir).dot(DVec3::from(p) - DVec3::from(from));
        let mut hit = section::raycast(&self.geometry, 0, from, dir, |p| self.shown(p, room)).map(
            |(point, normal)| Touch {
                point,
                normal,
                cap: None,
            },
        );
        for (k, (plane, cut)) in self.caps.iter().enumerate() {
            let normal = self.planes[*plane].0;
            let p = section::hit_cut(cut, normal, from, dir).filter(|p| self.shown(*p, room));
            if let Some(point) = p {
                if hit.is_none_or(|h| depth(point) <= depth(h.point) + room) {
                    let cap = Some(k);
                    hit = Some(Touch { point, normal, cap });
                }
            }
        }
        hit
    }

    /// Edges that are not cut away, with the outlines of the cut surfaces.
    pub fn edges(&self) -> &[Edge] {
        self.edges.get_or_init(|| {
            let mut out = section::edges(&self.geometry, 0);
            for (n, pos) in &self.planes {
                // Shorten edges that go through the plane.
                out.retain_mut(|e| {
                    let d = e.map(|p| DVec3::from(*n).dot(p.into()) - pos);
                    let part = d[0] / (d[0] - d[1]);
                    let at = [0, 1, 2].map(|k| e[0][k] + (e[1][k] - e[0][k]) * part);
                    match d.map(|d| d <= self.room) {
                        [false, false] => return false,
                        [true, false] => e[1] = at,
                        [false, true] => e[0] = at,
                        _ => {}
                    }
                    true
                });
            }
            let shown = |p: P| self.shown(p, self.room * 2.0);
            for (_, cut) in &self.caps {
                let new = section::cut_edges(cut);
                out.extend(new.into_iter().filter(|e| shown(e[0]) && shown(e[1])));
            }
            out
        })
    }

    /// See [`section::snaps`].
    pub fn snaps(
        &self,
        cursor: [f64; 2],
        reach: f64,
        project: impl Fn(P) -> Option<([f64; 2], f64)>,
    ) -> Vec<Snap> {
        section::snaps(self.edges(), cursor, reach, project)
    }

    fn key(&self, p: P) -> [i64; 3] {
        let tol = section::tolerance(&self.geometry) * 8.0;
        (DVec3::from(p) / tol).round().as_i64vec3().to_array()
    }

    fn ends(&self) -> &FxHashMap<[i64; 3], Vec<usize>> {
        self.ends.get_or_init(|| {
            let mut ends: FxHashMap<[i64; 3], Vec<usize>> = FxHashMap::default();
            for (k, e) in self.edges().iter().enumerate() {
                for p in e {
                    ends.entry(self.key(*p)).or_default().push(k);
                }
            }
            ends
        })
    }

    /// The edge that goes on most straight where edge `k`, coming from `from`, ends: cosine of
    /// the bend, its number and its other end.
    fn next(&self, k: usize, from: P, end: P) -> Option<(f64, usize, P)> {
        let dir = (DVec3::from(end) - DVec3::from(from)).normalize_or_zero();
        let here = self.key(end);
        let others = self.ends().get(&here)?.iter().filter(|j| **j != k);
        let bend = |j: &usize| {
            let e = self.edges()[*j];
            let far = if self.key(e[0]) == here { e[1] } else { e[0] };
            let on = (DVec3::from(far) - DVec3::from(end)).normalize_or_zero();
            (dir.dot(on), *j, far)
        };
        others.map(bend).max_by(|a, b| a.0.total_cmp(&b.0))
    }

    fn lines(&self) -> &Lines {
        self.lines.get_or_init(|| {
            let edges = self.edges();
            let length = |e: &Edge| DVec3::from(e[0]).distance(DVec3::from(e[1]));
            let tol = section::tolerance(&self.geometry) * 8.0;
            let mut of = vec![usize::MAX; edges.len()];
            let mut ends = Vec::new();
            // Per line, at both ends: the last edge there and where it comes from.
            let mut last = Vec::new();
            for i in 0..edges.len() {
                if of[i] != usize::MAX {
                    continue;
                }
                let line = ends.len();
                of[i] = line;
                let sides = [1, 0].map(|side| {
                    let mut k = (i, edges[i][1 - side], edges[i][side]);
                    while let Some((cos, j, end)) = self.next(k.0, k.1, k.2) {
                        // The direction of a short piece is not exact, but sides of a circle bend more.
                        let short = length(&edges[k.0]).min(length(&edges[j]));
                        let aside = short * (1.0 - cos * cos).max(0.0).sqrt();
                        if cos < 0.9999 || aside > tol || of[j] != usize::MAX {
                            break;
                        }
                        of[j] = line;
                        k = (j, k.2, end);
                    }
                    k
                });
                ends.push(sides.map(|k| k.2));
                last.push(sides);
            }
            let mut pairs = Vec::new();
            for (line, sides) in last.iter().enumerate() {
                for k in sides {
                    let next = self.next(k.0, k.1, k.2).filter(|n| n.0 > ROUND);
                    let next = next.map(|n| of[n.1]).filter(|n| *n != line);
                    pairs.extend(next.map(|n| (line.min(n), line.max(n))));
                }
            }
            let bends = links(&ends.iter().map(length).collect::<Vec<_>>(), pairs);
            Lines { of, ends, bends }
        })
    }

    /// Is a corner only the place where two pieces of a round edge meet?
    pub fn within_curve(&self, corner: &Snap) -> bool {
        let here = self.key(corner.point);
        let Shape::Curve(e) = self.line(corner.edge, corner.point).shape else {
            return false;
        };
        let meets = |e: &&[P; 2]| e.iter().any(|p| self.key(*p) == here);
        e.iter().filter(meets).count() == 2
    }

    /// The whole line or round edge that edge number `i` is a piece of.
    pub fn line(&self, i: usize, at: P) -> Feature {
        let lines = self.lines();
        let first = lines.of[i];
        let mut round: Vec<usize> = Vec::new();
        let (mut open, mut seen) = (vec![first], FxHashSet::default());
        seen.insert(first);
        while let Some(k) = open.pop() {
            round.push(k);
            let next = lines.bends[k].iter().copied();
            open.extend(next.filter(|j| seen.insert(*j)));
        }
        // Two lines with a small bend are still two lines.
        let shape = if round.len() > 2 {
            round.sort_unstable();
            Shape::Curve(round.into_iter().map(|k| lines.ends[k]).collect())
        } else {
            Shape::Line(lines.ends[first])
        };
        Feature { shape, at }
    }

    fn faces(&self) -> &Faces {
        self.faces.get_or_init(|| {
            let tol = section::tolerance(&self.geometry) * 4.0;
            Faces::new(section::all_triangles(&self.geometry), tol)
        })
    }

    /// The whole surface at a place.
    pub fn surface(&self, touch: &Touch) -> Feature {
        let at = DVec3::from(touch.point);
        let (mut found, round, normal) = match touch.cap {
            Some(k) => {
                let c = &self.caps[k].1;
                let p = |i: u32| glam::Vec3::from(c.points[i as usize]).as_dvec3();
                let t = c.triangles.chunks_exact(3);
                let t = t.map(|t| [p(t[0]), p(t[1]), p(t[2])]).collect();
                (t, false, DVec3::from(touch.normal))
            }
            None => {
                let tol = section::tolerance(&self.geometry) * 4.0;
                self.faces().at(at, touch.normal.into(), tol)
            }
        };
        for (k, (n, pos)) in self.planes.iter().enumerate() {
            if touch.cap.is_none_or(|c| self.caps[c].0 != k) {
                let (n, pos) = (DVec3::from(*n), pos + self.room);
                found = found.iter().flat_map(|t| below(t, n, pos)).collect();
            }
        }
        let triangles = found.into_iter().map(|t| t.map(|p| p.to_array())).collect();
        let shape = if round {
            Shape::Round(triangles)
        } else {
            let normal = normal.to_array();
            Shape::Flat { normal, triangles }
        };
        Feature {
            shape,
            at: touch.point,
        }
    }
}

/// The part of a triangle below a plane.
fn below(t: &[DVec3; 3], n: DVec3, pos: f64) -> Vec<[DVec3; 3]> {
    let d = t.map(|p| n.dot(p) - pos);
    if d.iter().all(|d| *d <= 0.0) {
        return vec![*t];
    }
    let mut left = Vec::with_capacity(4);
    for i in 0..3 {
        let j = (i + 1) % 3;
        if d[i] <= 0.0 {
            left.push(t[i]);
        }
        if (d[i] <= 0.0) != (d[j] <= 0.0) {
            left.push(t[i] + (t[j] - t[i]) * (d[i] / (d[i] - d[j])));
        }
    }
    (2..left.len())
        .map(|k| [left[0], left[k - 1], left[k]])
        .collect()
}

impl Faces {
    fn new(all: Vec<[DVec3; 3]>, tol: f64) -> Faces {
        let mut ids: FxHashMap<[i64; 3], u32> = FxHashMap::default();
        let (mut triangles, mut normals, mut corners) = (Vec::new(), Vec::new(), Vec::new());
        for t in all {
            let Some(n) = (t[1] - t[0]).cross(t[2] - t[0]).try_normalize() else {
                continue;
            };
            corners.push(t.map(|p| {
                let new = ids.len() as u32;
                let key = (p / tol).round().as_i64vec3().to_array();
                *ids.entry(key).or_insert(new)
            }));
            triangles.push(t);
            normals.push(n);
        }
        let mut sides: FxHashMap<(u32, u32), Vec<u32>> = FxHashMap::default();
        for (i, c) in corners.iter().enumerate() {
            for (a, b) in [(c[0], c[1]), (c[1], c[2]), (c[2], c[0])] {
                let side = sides.entry((a.min(b), a.max(b))).or_default();
                side.push(i as u32);
            }
        }
        let mut points = vec![DVec3::ZERO; ids.len()];
        for (c, t) in corners.iter().zip(&triangles) {
            let (c, t): (&[u32; 3], &[DVec3; 3]) = (c, t);
            (0..3).for_each(|k| points[c[k] as usize] = t[k]);
        }
        let mut open = Vec::new();
        sides.retain(|e, s| {
            if s.len() == 1 {
                open.push((*e, s[0]));
            }
            s.len() > 1
        });
        for (e, t) in section::split(&points, open, tol * 2.0) {
            sides.entry(e).or_default().push(t);
        }
        let mut part: Vec<u32> = (0..triangles.len() as u32).collect();
        fn root(part: &mut [u32], mut i: u32) -> u32 {
            while part[i as usize] != i {
                part[i as usize] = part[part[i as usize] as usize];
                i = part[i as usize];
            }
            i
        }
        let bend = |s: &[u32]| normals[s[0] as usize].dot(normals[s[1] as usize]);
        for s in sides.values().filter(|s| s.len() == 2) {
            if bend(s) > EVEN {
                let (a, b) = (root(&mut part, s[0]), root(&mut part, s[1]));
                part[a.max(b) as usize] = a.min(b);
            }
        }
        for i in 0..part.len() as u32 {
            part[i as usize] = root(&mut part, i);
        }
        let mut area = vec![0.0; part.len()];
        for (t, p) in triangles.iter().zip(&part) {
            let t: &[DVec3; 3] = t;
            area[*p as usize] += (t[1] - t[0]).cross(t[2] - t[0]).length() * 0.5;
        }
        let pairs = sides.values().filter(|s| s.len() == 2 && bend(s) > ROUND);
        let pairs = pairs.map(|s| [part[s[0] as usize], part[s[1] as usize]]);
        let pairs = pairs.filter(|[a, b]| a != b);
        let pairs = pairs.map(|[a, b]| (a.min(b) as usize, a.max(b) as usize));
        let bends = links(&area, pairs.collect());
        Faces {
            triangles,
            normals,
            corners,
            part,
            area,
            bends,
        }
    }

    /// The triangles of the surface at a place, whether it is round, and its direction.
    fn at(&self, at: DVec3, normal: DVec3, tol: f64) -> (Vec<[DVec3; 3]>, bool, DVec3) {
        let first = (0..self.triangles.len())
            .into_par_iter()
            .filter(|&i| self.normals[i].dot(normal).abs() > EVEN)
            .map(|i| (on_triangle(at, &self.triangles[i]).distance(at), i))
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let Some((_, first)) = first else {
            return (Vec::new(), false, normal);
        };
        let start = self.part[first];
        let mut parts: FxHashSet<u32> = [start].into_iter().collect();
        let mut open = vec![start];
        while let Some(p) = open.pop() {
            let next = self.bends[p as usize].iter().map(|q| *q as u32);
            open.extend(next.filter(|q| parts.insert(*q)));
        }
        // Two flat parts with a small bend are still two surfaces.
        if parts.len() > 2 {
            // Facing the viewer at the place.
            let turn = self.normals[first].dot(normal) < 0.0;
            let t = (0..self.part.len()).filter(|&i| parts.contains(&self.part[i]));
            let t = t.map(|i| self.triangles[i]);
            let t = t.map(|[a, b, c]| if turn { [a, c, b] } else { [a, b, c] });
            return (t.collect(), true, normal);
        }
        // Flat: with the parts in the same plane that touch it, also where a corner of the one
        // lies on a side of the other.
        let n = self.normals[first];
        let o = self.triangles[first][0];
        let flat = |i: &usize| {
            self.normals[*i].dot(n).abs() > EVEN
                && self.triangles[*i]
                    .iter()
                    .all(|p| (*p - o).dot(n).abs() < tol)
        };
        let level: Vec<usize> = (0..self.triangles.len()).filter(flat).collect();
        let touch = |i: usize, j: usize| {
            if self.corners[i].iter().any(|c| self.corners[j].contains(c)) {
                return true;
            }
            let on = |a: usize, b: usize| {
                let b = &self.triangles[b];
                let near = |p: &DVec3| on_triangle(*p, b).distance(*p) < tol;
                self.triangles[a].iter().any(near)
            };
            level.len() <= 600 && (on(i, j) || on(j, i))
        };
        let mut left: Vec<usize> = level.iter().copied().filter(|i| *i != first).collect();
        let mut found = vec![first];
        let mut k = 0;
        while k < found.len() {
            let i = found[k];
            let same = |j: &usize| self.part[*j] == self.part[i] || touch(i, *j);
            let (new, rest) = left.into_iter().partition(same);
            found.extend::<Vec<usize>>(new);
            left = rest;
            k += 1;
        }
        found.sort_unstable();
        // The largest triangle gives the most exact direction.
        let size = |i: &usize| self.area[self.part[*i] as usize];
        let best = found
            .iter()
            .copied()
            .max_by(|a, b| size(a).total_cmp(&size(b)));
        let n = self.normals[best.unwrap_or(first)];
        let n = if n.dot(normal) < 0.0 { -n } else { n };
        (
            found.into_iter().map(|i| self.triangles[i]).collect(),
            false,
            n,
        )
    }
}
