//! Faces on curved surfaces (cylinders, spheres, NURBS, ...) as triangles.
//!
//! The border of a face is a chain of points that its neighbours use too, so that a body stays
//! closed. A face is triangulated in the parameters of its surface, measured in steps that are
//! small enough for the surface to look round; more points are put inside where it bends both ways.

use glam::{DMat4, DVec2, DVec3, DVec4};
use std::f64::consts::{FRAC_PI_2, TAU};

// ----- B-splines -----------------------------------------------------------------------------

/// Knots of a B-spline as they are used: each as often as its multiplicity says.
pub fn knots(knots: &[f64], times: &[usize]) -> Vec<f64> {
    let both = knots.iter().zip(times);
    both.flat_map(|(&k, &n)| std::iter::repeat_n(k, n.min(64)))
        .collect()
}

/// The knots of Bézier curves joined to one.
pub fn bezier_knots(points: usize, degree: usize) -> Vec<f64> {
    let spans = (points.saturating_sub(1) / degree.max(1)).max(1);
    let mut k = vec![0.0; degree + 1];
    for s in 1..=spans {
        let n = if s == spans { degree + 1 } else { degree };
        k.extend(std::iter::repeat_n(s as f64, n));
    }
    k
}

/// One direction of a B-spline.
#[derive(Clone, Debug)]
struct Basis {
    degree: usize,
    knots: Vec<f64>,
    points: usize,
}

impl Basis {
    fn new(degree: usize, knots: Vec<f64>, points: usize) -> Option<Basis> {
        let rising = knots.windows(2).all(|k| k[0] <= k[1]);
        let fits = knots.len() == points + degree + 1;
        let b = Basis {
            degree,
            knots,
            points,
        };
        let good = (1..=16).contains(&degree) && points > degree && fits && rising;
        (good && b.range()[1] > b.range()[0]).then_some(b)
    }

    fn range(&self) -> [f64; 2] {
        [self.knots[self.degree], self.knots[self.points]]
    }

    /// The first point that counts at `t`, and the weights of that and the next ones.
    fn at(&self, t: f64) -> (usize, Vec<f64>) {
        let (p, k) = (self.degree, &self.knots);
        let [lo, hi] = self.range();
        let t = t.clamp(lo, hi);
        let after = k[p..=self.points].partition_point(|&x| x <= t);
        let mut span = p + after.saturating_sub(1).min(self.points - p - 1);
        while span > p && k[span] >= k[span + 1] {
            span -= 1;
        }
        let mut n = vec![0.0; p + 1];
        n[0] = 1.0;
        for j in 1..=p {
            let mut saved = 0.0;
            for r in 0..j {
                let (right, left) = (k[span + r + 1] - t, t - k[span + 1 + r - j]);
                let x = if right + left > 0.0 {
                    n[r] / (right + left)
                } else {
                    0.0
                };
                n[r] = saved + right * x;
                saved = left * x;
            }
            n[j] = saved;
        }
        (span - p, n)
    }

    /// The different knots within the range.
    fn spans(&self) -> Vec<f64> {
        let mut s = self.knots[self.degree..=self.points].to_vec();
        s.dedup();
        s
    }
}

fn plain(p: DVec4) -> DVec3 {
    p.truncate() / if p.w.abs() > 1e-300 { p.w } else { 1.0 }
}

fn weighted(p: DVec3, w: f64) -> DVec4 {
    (p * w).extend(w)
}

/// Steps from one of `spans` to the next in which `at` stays within `tol` of its chords.
fn steps(spans: &[f64], tol: f64, most: usize, at: impl Fn(f64) -> Vec<DVec3>) -> Vec<f64> {
    let mut out = Vec::new();
    for s in spans.windows(2) {
        // How far the curve is from its chord, in pieces.
        const N: usize = 8;
        let p: Vec<Vec<DVec3>> = (0..=N)
            .map(|i| at(s[0] + (s[1] - s[0]) * i as f64 / N as f64))
            .collect();
        let mut bend = 0.0f64;
        for w in p.windows(3) {
            for ((a, b), c) in w[0].iter().zip(&w[1]).zip(&w[2]) {
                bend = bend.max((*a + *c - *b * 2.0).length());
            }
        }
        // Second difference over 1/8: the sagitta of n pieces is bend · 64 / 8 / n².
        let n = (bend * 8.0 / tol.max(1e-12)).sqrt().ceil();
        let n = (n as usize).clamp(1, most);
        out.extend((0..n).map(|i| s[0] + (s[1] - s[0]) * i as f64 / n as f64));
    }
    out.extend(spans.last());
    out
}

/// Points along a B-spline curve. No weights: all 1.
pub fn curve(
    degree: usize,
    knots: Vec<f64>,
    points: &[DVec3],
    weights: Option<&[f64]>,
    tol: f64,
) -> Option<Vec<DVec3>> {
    let basis = Basis::new(degree, knots, points.len())?;
    let w = |i: usize| weights.and_then(|w| w.get(i).copied()).unwrap_or(1.0);
    let at = |t: f64| {
        let (first, n) = basis.at(t);
        let sum = n.iter().enumerate();
        let sum = sum.map(|(k, n)| weighted(points[first + k], w(first + k)) * *n);
        plain(sum.sum())
    };
    let t = steps(&basis.spans(), tol, 200, |t| vec![at(t)]);
    Some(t.into_iter().map(at).collect())
}

// ----- surfaces ------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Spline {
    u: Basis,
    v: Basis,
    /// By u, then v.
    points: Vec<DVec4>,
    /// Points to start searching from, with their parameters.
    seeds: Vec<(DVec2, DVec3)>,
    /// Whether the last points of a direction are the first ones again.
    closed: [bool; 2],
}

impl Spline {
    /// `points` by u, then v.
    pub fn new(
        degrees: [usize; 2],
        knots: [Vec<f64>; 2],
        points: &[Vec<DVec3>],
        weights: &[Vec<f64>],
    ) -> Option<Spline> {
        let across = points.first()?.len();
        if points.iter().any(|l| l.len() != across) {
            return None;
        }
        let [ku, kv] = knots;
        let w = |i: usize, j: usize| weights.get(i).and_then(|l| l.get(j)).copied();
        let mut all = Vec::with_capacity(points.len() * across);
        for (i, l) in points.iter().enumerate() {
            for (j, p) in l.iter().enumerate() {
                all.push(weighted(*p, w(i, j).unwrap_or(1.0)));
            }
        }
        let mut s = Spline {
            u: Basis::new(degrees[0], ku, points.len())?,
            v: Basis::new(degrees[1], kv, across)?,
            points: all,
            seeds: Vec::new(),
            closed: [false; 2],
        };
        let fine = |b: &Basis| -> Vec<f64> {
            let spans = b.spans();
            let n = (b.degree + 2).min(64 / spans.len().min(64) + 2);
            let mut t = Vec::new();
            for w in spans.windows(2) {
                t.extend((0..n).map(|i| w[0] + (w[1] - w[0]) * i as f64 / n as f64));
            }
            t.extend(spans.last());
            t
        };
        let (us, vs) = (fine(&s.u), fine(&s.v));
        let mut seeds = Vec::with_capacity(us.len() * vs.len());
        for &u in &us {
            for &v in &vs {
                seeds.push((DVec2::new(u, v), s.at(u, v)));
            }
        }
        let q = seeds[0].1;
        let size = seeds.iter().map(|x| x.1.distance(q)).fold(0.0, f64::max);
        let same = |a: DVec3, b: DVec3| a.distance(b) < 1e-6 * size;
        let (u, v) = (s.u.range(), s.v.range());
        s.closed = [
            vs.iter().all(|&y| same(s.at(u[0], y), s.at(u[1], y))),
            us.iter().all(|&x| same(s.at(x, v[0]), s.at(x, v[1]))),
        ];
        s.seeds = seeds;
        Some(s)
    }

    fn at(&self, u: f64, v: f64) -> DVec3 {
        let ((i, nu), (j, nv)) = (self.u.at(u), self.v.at(v));
        let mut sum = DVec4::ZERO;
        for (a, x) in nu.iter().enumerate() {
            let row = (i + a) * self.v.points + j;
            for (b, y) in nv.iter().enumerate() {
                sum += self.points[row + b] * (x * y);
            }
        }
        plain(sum)
    }

    /// The parameters of the nearest place on the surface.
    fn find(&self, p: DVec3) -> DVec2 {
        let near = |a: &&(DVec2, DVec3), b: &&(DVec2, DVec3)| {
            let d = |x: &(DVec2, DVec3)| x.1.distance_squared(p);
            d(a).total_cmp(&d(b))
        };
        let Some(&(mut t, mut q)) = self.seeds.iter().min_by(near) else {
            return DVec2::ZERO;
        };
        let (u, v) = (self.u.range(), self.v.range());
        let lo = DVec2::new(u[0], v[0]);
        let hi = DVec2::new(u[1], v[1]);
        let h = (hi - lo) * 1e-6;
        for _ in 0..30 {
            // Differences to the side that is within the surface.
            let step = |k: usize| if t[k] + h[k] > hi[k] { -h[k] } else { h[k] };
            let (hu, hv) = (step(0), step(1));
            let du = (self.at(t.x + hu, t.y) - q) / hu;
            let dv = (self.at(t.x, t.y + hv) - q) / hv;
            let r = p - q;
            let (a, b, c) = (du.dot(du), du.dot(dv), dv.dot(dv));
            let (x, y) = (du.dot(r), dv.dot(r));
            let det = a * c - b * b;
            let mut d = if det > 1e-12 * a * c && det > 0.0 {
                DVec2::new(c * x - b * y, a * y - b * x) / det
            } else if a >= c && a > 0.0 {
                DVec2::new(x / a, 0.0)
            } else if c > 0.0 {
                DVec2::new(0.0, y / c)
            } else {
                break;
            };
            // Not further away than before.
            let mut better = false;
            for _ in 0..12 {
                let mut next = t + d;
                for k in 0..2 {
                    if self.closed[k] {
                        next[k] = lo[k] + (next[k] - lo[k]).rem_euclid(hi[k] - lo[k]);
                    }
                }
                let next = next.clamp(lo, hi);
                let there = self.at(next.x, next.y);
                if there.distance_squared(p) < q.distance_squared(p) {
                    better = (next - t).abs().cmpgt((hi - lo) * 1e-10).any();
                    (t, q) = (next, there);
                    break;
                }
                d *= 0.5;
            }
            if !better {
                break;
            }
        }
        t
    }
}

#[derive(Clone, Debug)]
pub enum Kind {
    /// Around the z axis: angle and height.
    Cylinder(f64),
    /// Angle around the z axis, and latitude.
    Sphere(f64),
    /// Angle around the z axis, and around the tube. Large and small radius.
    Torus(f64, f64),
    /// A chain of points, moved along a direction. The first parameter counts the points.
    Extrusion(Vec<DVec3>, DVec3),
    /// A chain of points, turned around a point and direction: angle, and number of the point.
    Revolution(Vec<DVec3>, DVec3, DVec3),
    Spline(Box<Spline>),
}

#[derive(Clone, Debug)]
pub struct Surface {
    pub kind: Kind,
    /// From the coordinates of the surface to those of the points of the face.
    pub place: DMat4,
}

fn closed(p: &[DVec3]) -> bool {
    let size = p.iter().map(|x| x.distance(p[0])).fold(0.0, f64::max);
    p.len() > 3 && p[0].distance(p[p.len() - 1]) < 1e-6 * size
}

/// The place on a chain of points with number `t`.
fn along(p: &[DVec3], t: f64) -> DVec3 {
    let last = p.len() - 1;
    let t = if closed(p) {
        t.rem_euclid(last as f64)
    } else {
        t
    };
    let i = (t.max(0.0) as usize).min(last - 1);
    p[i].lerp(p[i + 1], t - i as f64)
}

/// The part of a chain from `a` to `b`, forwards or backwards. The same place: all around.
pub fn part(p: &[DVec3], a: DVec3, b: DVec3, forwards: bool) -> Vec<DVec3> {
    if p.len() < 2 {
        return vec![a, b];
    }
    let mut p = p.to_vec();
    if !forwards {
        p.reverse();
    }
    let round = closed(&p);
    let mut from = nearest(&p, a, |q| q);
    let mut to = nearest(&p, b, |q| q);
    let turn = p.len() - 1;
    if round {
        if a.distance(b) < 1e-7 * size(&p) {
            to = from;
        }
        if to <= from + 1e-9 {
            to += turn as f64;
        }
    } else if to < from {
        p.reverse();
        (from, to) = (turn as f64 - from, turn as f64 - to);
    }
    let mut out = vec![a];
    let mut i = (from + 0.02).ceil() as usize;
    while (i as f64) < to - 0.02 {
        out.push(p[if round { i % turn } else { i }]);
        i += 1;
    }
    out.push(b);
    out
}

/// The part of a straight line that a surface needs to reach all these points, when the line is
/// moved along `way`, or turned around an axis (a point and a direction).
pub fn line(
    start: DVec3,
    way: DVec3,
    moved: Option<DVec3>,
    axis: Option<(DVec3, DVec3)>,
    reach: &[DVec3],
) -> Vec<DVec3> {
    let d = way.normalize_or(DVec3::X);
    let number = |q: &DVec3| match (moved, axis) {
        (_, Some((o, n))) => {
            let up = d.dot(n);
            if up.abs() > 1e-9 {
                (*q - start).dot(n) / up
            } else {
                // Straight away from the axis.
                let r = (*q - o).cross(n).length();
                let at = (start - o).dot(d);
                let side = if at < 0.0 { -1.0 } else { 1.0 };
                side * r - at
            }
        }
        (Some(m), None) => {
            let m = m.normalize_or(DVec3::Z);
            let flat = d - m * d.dot(m);
            (*q - start).dot(flat) / flat.length_squared().max(1e-300)
        }
        _ => (*q - start).dot(d),
    };
    let t = reach.iter().map(number);
    let (lo, hi) = t.fold((f64::INFINITY, f64::NEG_INFINITY), |b, t| {
        (b.0.min(t), b.1.max(t))
    });
    if !(hi > lo) {
        return vec![start, start + d];
    }
    vec![start + d * lo, start + d * hi]
}

/// The number of the nearest place on a chain, seen after `flat`.
fn nearest(p: &[DVec3], q: DVec3, flat: impl Fn(DVec3) -> DVec3) -> f64 {
    let q = flat(q);
    let mut best = (f64::INFINITY, 0.0);
    for (i, w) in p.windows(2).enumerate() {
        let (a, b) = (flat(w[0]), flat(w[1]));
        let d = b - a;
        let l = d.length_squared();
        let t = match l > 0.0 {
            true => ((q - a).dot(d) / l).clamp(0.0, 1.0),
            false => 0.0,
        };
        let far = q.distance_squared(a + d * t);
        if far < best.0 {
            best = (far, i as f64 + t);
        }
    }
    best.1
}

/// Two directions square to `axis`.
fn across(axis: DVec3) -> (DVec3, DVec3) {
    let x = axis.any_orthonormal_vector();
    (x, axis.cross(x))
}

impl Surface {
    /// The place with these parameters, outside.
    pub fn point(&self, t: DVec2) -> DVec3 {
        self.place.transform_point3(self.at(t))
    }

    /// How many points the chain has that was moved or turned.
    pub fn chain_len(&self) -> Option<usize> {
        match &self.kind {
            Kind::Extrusion(p, _) | Kind::Revolution(p, ..) => Some(p.len()),
            _ => None,
        }
    }

    /// The parameters at the ends of the whole surface; `depth`: how far an extrusion goes. None: it
    /// has no end.
    pub fn range(&self, depth: f64) -> Option<[DVec2; 2]> {
        let to = |x: f64, y: f64| [DVec2::ZERO, DVec2::new(x, y)];
        Some(match &self.kind {
            Kind::Cylinder(_) => return None,
            Kind::Sphere(_) => [DVec2::new(0.0, -FRAC_PI_2), DVec2::new(TAU, FRAC_PI_2)],
            Kind::Torus(..) => to(TAU, TAU),
            Kind::Extrusion(p, _) => to(p.len() as f64 - 1.0, depth),
            Kind::Revolution(p, ..) => to(TAU, p.len() as f64 - 1.0),
            Kind::Spline(s) => {
                let (u, v) = (s.u.range(), s.v.range());
                [DVec2::new(u[0], v[0]), DVec2::new(u[1], v[1])]
            }
        })
    }

    /// The steps from `lo` to `hi`, both included.
    fn between(&self, lo: DVec2, hi: DVec2, tol: f64) -> [Vec<f64>; 2] {
        let scale = self.place.x_axis.truncate().length().max(1e-300);
        let steps = self.steps(tol / scale, lo, hi);
        let periods = self.periods();
        [0, 1].map(|k| {
            let (a, b) = (lo[k], hi[k]);
            let turns = match periods[k] {
                Some(p) => (a / p).floor() as i64..=(b / p).ceil() as i64,
                None => 0..=0,
            };
            let period = periods[k].unwrap_or(0.0);
            let near = (b - a) * 1e-6;
            let all = turns.flat_map(|n| steps[k].iter().map(move |s| s + period * n as f64));
            let mut list: Vec<f64> = all.filter(|x| *x > a + near && *x < b - near).collect();
            list.extend([a, b]);
            list.sort_by(f64::total_cmp);
            list.dedup_by(|x, y| (*x - *y).abs() < near);
            list
        })
    }

    /// The points around a piece of the surface.
    pub fn rim(&self, lo: DVec2, hi: DVec2, tol: f64) -> Vec<DVec3> {
        let [us, vs] = self.between(lo, hi, tol);
        let mut out: Vec<DVec2> = us.iter().map(|&u| DVec2::new(u, lo.y)).collect();
        out.extend(vs.iter().map(|&v| DVec2::new(hi.x, v)));
        out.extend(us.iter().rev().map(|&u| DVec2::new(u, hi.y)));
        out.extend(vs.iter().rev().map(|&v| DVec2::new(lo.x, v)));
        out.into_iter().map(|t| self.point(t)).collect()
    }

    /// Triangles for the piece between these parameters.
    pub fn patch(&self, lo: DVec2, hi: DVec2, tol: f64) -> (Vec<DVec3>, Vec<u32>) {
        let [us, vs] = self.between(lo, hi, tol);
        let row = |&v: &f64| {
            us.iter()
                .map(move |&u| DVec2::new(u, v))
                .collect::<Vec<_>>()
        };
        let points = vs.iter().flat_map(row).map(|t| self.point(t));
        let points: Vec<DVec3> = points.collect();
        let n = us.len() as u32;
        let mut indices = Vec::new();
        for j in 0..vs.len() as u32 - 1 {
            for i in 0..n - 1 {
                let a = j * n + i;
                for t in [[a, a + 1, a + n + 1], [a, a + n + 1, a + n]] {
                    let [p, q, r] = t.map(|i| points[i as usize]);
                    if (q - p).cross(r - p) != DVec3::ZERO {
                        indices.extend(t);
                    }
                }
            }
        }
        (points, indices)
    }

    /// In the coordinates of the surface.
    fn at(&self, t: DVec2) -> DVec3 {
        let (u, v) = (t.x, t.y);
        match &self.kind {
            Kind::Cylinder(r) => DVec3::new(r * u.cos(), r * u.sin(), v),
            Kind::Sphere(r) => DVec3::new(v.cos() * u.cos(), v.cos() * u.sin(), v.sin()) * *r,
            Kind::Torus(a, b) => {
                let r = a + b * v.cos();
                DVec3::new(r * u.cos(), r * u.sin(), b * v.sin())
            }
            Kind::Extrusion(p, d) => along(p, u) + *d * v,
            Kind::Revolution(p, o, axis) => {
                let q = along(p, v) - *o;
                *o + glam::DQuat::from_axis_angle(*axis, u) * q
            }
            Kind::Spline(s) => {
                let wrap = |x: f64, b: &Basis| {
                    let [lo, hi] = b.range();
                    match x < lo || x > hi {
                        true => lo + (x - lo).rem_euclid(hi - lo),
                        false => x,
                    }
                };
                s.at(wrap(u, &s.u), wrap(v, &s.v))
            }
        }
    }

    fn find(&self, p: DVec3) -> DVec2 {
        match &self.kind {
            Kind::Cylinder(_) => DVec2::new(p.y.atan2(p.x), p.z),
            Kind::Sphere(_) => DVec2::new(p.y.atan2(p.x), p.z.atan2(p.x.hypot(p.y))),
            Kind::Torus(a, _) => DVec2::new(p.y.atan2(p.x), p.z.atan2(p.x.hypot(p.y) - a)),
            Kind::Extrusion(c, d) => {
                let n = d.normalize_or(DVec3::Z);
                let u = nearest(c, p, |q| q - n * q.dot(n));
                let v = (p - along(c, u)).dot(*d) / d.length_squared().max(1e-300);
                DVec2::new(u, v)
            }
            Kind::Revolution(c, o, axis) => {
                let (x, y) = across(*axis);
                let flat = |q: DVec3| {
                    let q = q - *o;
                    let h = q.dot(*axis);
                    DVec3::new((q - *axis * h).length(), h, 0.0)
                };
                let v = nearest(c, p, flat);
                let turn = |q: DVec3| (q - *o).dot(y).atan2((q - *o).dot(x));
                // (On the axis the curve has no direction: that of its middle counts.)
                let mut from = along(c, v);
                if flat(from).x < 1e-6 * size(c) {
                    from = along(c, c.len() as f64 * 0.47);
                }
                DVec2::new(turn(p) - turn(from), v)
            }
            Kind::Spline(s) => s.find(p),
        }
    }

    /// After how much a parameter comes back to the same place.
    pub fn periods(&self) -> [Option<f64>; 2] {
        match &self.kind {
            Kind::Cylinder(_) | Kind::Sphere(_) => [Some(TAU), None],
            Kind::Torus(..) => [Some(TAU); 2],
            Kind::Extrusion(p, _) => [closed(p).then_some(p.len() as f64 - 1.0), None],
            Kind::Revolution(p, ..) => [Some(TAU), closed(p).then_some(p.len() as f64 - 1.0)],
            Kind::Spline(s) => {
                let (u, v) = (s.u.range(), s.v.range());
                let [in_u, in_v] = s.closed;
                [in_u.then_some(u[1] - u[0]), in_v.then_some(v[1] - v[0])]
            }
        }
    }

    fn extent(&self) -> f64 {
        match &self.kind {
            Kind::Cylinder(r) | Kind::Sphere(r) => *r,
            Kind::Torus(a, b) => a + b,
            Kind::Extrusion(p, _) | Kind::Revolution(p, ..) => size(p),
            Kind::Spline(s) => {
                let q = s.seeds[0].1;
                s.seeds.iter().map(|x| x.1.distance(q)).fold(0.0, f64::max)
            }
        }
    }

    /// Second parameters at which the surface shrinks to a point, whatever the first is; and the
    /// other way round.
    fn poles(&self) -> [Vec<f64>; 2] {
        match &self.kind {
            Kind::Sphere(_) => [Vec::new(), vec![-FRAC_PI_2, FRAC_PI_2]],
            Kind::Revolution(p, o, axis) => {
                let on = |q: DVec3| (q - *o).cross(*axis).length() < 1e-6 * size(p);
                let ends = [0, p.len() - 1].into_iter();
                let ends = ends.filter(|&i| on(p[i])).map(|i| i as f64);
                [Vec::new(), ends.collect()]
            }
            Kind::Spline(s) => {
                let (u, v) = (s.u.range(), s.v.range());
                let mix = |r: [f64; 2], f: f64| r[0] + (r[1] - r[0]) * f;
                let point = |at: &dyn Fn(f64) -> DVec3| {
                    let q = at(0.0);
                    (1..=8).all(|i| at(i as f64 / 8.0).distance(q) < 1e-6 * self.extent())
                };
                let us = u.into_iter().filter(|&x| point(&|f| s.at(x, mix(v, f))));
                let vs = v.into_iter().filter(|&y| point(&|f| s.at(mix(u, f), y)));
                [us.collect(), vs.collect()]
            }
            _ => Default::default(),
        }
    }

    /// Steps for each parameter; two values where the surface is straight.
    fn steps(&self, tol: f64, lo: DVec2, hi: DVec2) -> [Vec<f64>; 2] {
        let round = |r: f64| {
            let half = (1.0 - (tol / r.max(tol * 1.01))).clamp(-1.0, 1.0).acos();
            let n = ((TAU / 2.0 / half).ceil() as usize).clamp(16, 180);
            (0..=n)
                .map(|i| TAU * i as f64 / n as f64)
                .collect::<Vec<f64>>()
        };
        let count = |p: &[DVec3]| (0..p.len()).map(|i| i as f64).collect();
        match &self.kind {
            Kind::Cylinder(r) => [round(*r), vec![lo.y, hi.y]],
            Kind::Sphere(r) => {
                let around = round(*r);
                let n = around.len() / 2;
                let up = (0..=n).map(|i| -FRAC_PI_2 + std::f64::consts::PI * i as f64 / n as f64);
                let up = up.collect();
                [around, up]
            }
            Kind::Torus(a, b) => [round(a + b), round(*b)],
            Kind::Extrusion(p, _) => [count(p), vec![lo.y, hi.y]],
            Kind::Revolution(p, o, axis) => {
                let r = p.iter().map(|q| (*q - *o).cross(*axis).length());
                [round(r.fold(0.0, f64::max)), count(p)]
            }
            Kind::Spline(s) => {
                let (us, vs) = (s.u.spans(), s.v.spans());
                let some =
                    |r: [f64; 2]| (0..=12).map(move |i| r[0] + (r[1] - r[0]) * i as f64 / 12.0);
                let most = |n: usize| (120 / n.max(1)).clamp(2, 40);
                let (ru, rv) = (s.u.range(), s.v.range());
                [
                    steps(&us, tol, most(us.len()), |u| {
                        some(rv).map(|v| s.at(u, v)).collect()
                    }),
                    steps(&vs, tol, most(vs.len()), |v| {
                        some(ru).map(|u| s.at(u, v)).collect()
                    }),
                ]
            }
        }
    }
}

fn size(p: &[DVec3]) -> f64 {
    p.iter().map(|x| x.distance(p[0])).fold(0.0, f64::max)
}

/// Turns a parameter into the number of a step, and back.
struct Axis {
    steps: Vec<f64>,
    period: Option<f64>,
}

impl Axis {
    fn count(&self) -> f64 {
        self.steps.len() as f64 - 1.0
    }

    fn turns(&self) -> Option<f64> {
        self.period.map(|_| self.count())
    }

    fn number(&self, t: f64) -> f64 {
        let s = &self.steps;
        let (mut t, mut turns) = (t, 0.0);
        if let Some(p) = self.period {
            turns = ((t - s[0]) / p).floor();
            t -= turns * p;
        }
        let i = s.partition_point(|&x| x <= t).clamp(1, s.len() - 1);
        let width = s[i] - s[i - 1];
        let part = if width > 0.0 {
            (t - s[i - 1]) / width
        } else {
            0.0
        };
        turns * self.count() + i as f64 - 1.0 + part
    }

    fn value(&self, x: f64) -> f64 {
        let s = &self.steps;
        let (mut x, mut turns) = (x, 0.0);
        if self.period.is_some() {
            turns = (x / self.count()).floor();
            x -= turns * self.count();
        }
        let i = (x.max(0.0) as usize).min(s.len() - 2);
        s[i] + (s[i + 1] - s[i]) * (x - i as f64) + turns * self.period.unwrap_or(0.0)
    }
}

// ----- faces ---------------------------------------------------------------------------------

/// A corner: its place in steps, and in space.
type Corner = (DVec2, DVec3);

fn area(l: &[Corner]) -> f64 {
    let next = l.iter().cycle().skip(1);
    l.iter()
        .zip(next)
        .map(|(a, b)| a.0.perp_dot(b.0))
        .sum::<f64>()
        * 0.5
}

pub struct Made {
    pub points: Vec<DVec3>,
    pub indices: Vec<u32>,
    /// Whether every border was used.
    pub complete: bool,
}

/// Triangles for a face with these borders (closed chains, without the first point again). They
/// run counter-clockwise seen from outside, holes clockwise. `same`: outside is where the surface
/// faces. None: this cannot be done.
pub fn face(s: &Surface, borders: &[Vec<DVec3>], same: bool, tol: f64) -> Option<Made> {
    let back = s.place.inverse();
    let scale = s.place.x_axis.truncate().length().max(1e-300);
    let (mut lo, mut hi) = (DVec2::INFINITY, DVec2::NEG_INFINITY);
    let raw: Vec<Vec<(DVec2, DVec3)>> = borders
        .iter()
        .filter(|b| b.len() > 1)
        .map(|b| {
            let one = |p: &DVec3| {
                let t = s.find(back.transform_point3(*p));
                (lo, hi) = (lo.min(t), hi.max(t));
                (t, *p)
            };
            b.iter().map(one).collect()
        })
        .collect();
    if raw.is_empty() {
        (lo, hi) = (DVec2::ZERO, DVec2::ZERO);
    }
    if !lo.is_finite() || !hi.is_finite() {
        return None;
    }
    // Where it bends both ways, there would be very many triangles.
    let both = matches!(s.kind, Kind::Sphere(_) | Kind::Torus(..) | Kind::Spline(_));
    let tol = if both { tol * 2.0 } else { tol };
    let steps = s.steps(tol / scale, lo, hi);
    if steps.iter().any(|l| l.len() < 2) {
        return None;
    }
    let periods = s.periods();
    let poles = s.poles();
    let [x, y] = [0, 1].map(|k| Axis {
        steps: steps[k].clone(),
        period: periods[k],
    });
    let number = |t: DVec2| DVec2::new(x.number(t.x), y.number(t.y));
    let at = |n: DVec2| {
        s.place
            .transform_point3(s.at(DVec2::new(x.value(n.x), y.value(n.y))))
    };
    let turns = [x.turns(), y.turns()];
    let poles = [
        poles[0].iter().map(|&t| x.number(t)).collect::<Vec<f64>>(),
        poles[1].iter().map(|&t| y.number(t)).collect(),
    ];

    let mut loops: Vec<Loop> = raw
        .iter()
        .map(|l| {
            let l: Vec<Corner> = l.iter().map(|c| (number(c.0), c.1)).collect();
            unroll(&l, turns, &poles, same)
        })
        .collect();
    if !same {
        loops.iter_mut().for_each(Loop::reverse);
    }

    let holes = loops.iter().filter(|l| l.turns == [0; 2]).count();
    let holes = holes - usize::from(holes > 0 && holes == loops.len());
    // Counter-clockwise from here on, seen in the parameters.
    let mut rings = if loops.is_empty() {
        vec![whole(turns, &poles, [x.count(), y.count()], &at)?]
    } else {
        let around = |k: usize| loops.iter().any(|l| l.turns[k] != 0);
        if around(1) && !around(0) {
            // The same with the parameters exchanged.
            let swap = |v: DVec2| DVec2::new(v.y, v.x);
            for l in &mut loops {
                l.corners.iter_mut().for_each(|c| c.0 = swap(c.0));
                l.turns.swap(0, 1);
                l.reverse();
            }
            let poles = [poles[1].clone(), poles[0].clone()];
            let other = |n: DVec2| at(swap(n));
            let mut rings = join(loops, [turns[1], turns[0]], &poles, &other)?;
            for r in &mut rings {
                r.iter_mut().for_each(|c| c.0 = swap(c.0));
                r.reverse();
            }
            rings
        } else {
            join(loops, turns, &poles, &at)?
        }
    };
    // Where a border says the opposite of the surface, the border is right: its neighbours
    // have it too.
    let complete = rings.len() > holes;
    let mut flip = !same;
    if area(&rings[0]) < 0.0 {
        rings.iter_mut().for_each(|r| r.reverse());
        flip = !flip;
    }
    let mut net = Net::new(&rings)?;
    net.improve();
    net.fill(&rings, &at);
    let mut indices = Vec::with_capacity(net.triangles.len() * 3);
    for t in &net.triangles {
        let [a, b, c] = t.corners.map(|i| i as u32);
        let [p, q, r] = t.corners.map(|i| net.points[i].1);
        // (At a pole, sides have no length.)
        if (q - p).cross(r - p) == DVec3::ZERO {
            continue;
        }
        indices.extend(if flip { [a, c, b] } else { [a, b, c] });
    }
    Some(Made {
        points: net.points.iter().map(|p| p.1).collect(),
        indices,
        complete,
    })
}

/// A border in steps, without jumps.
struct Loop {
    corners: Vec<Corner>,
    /// How often it goes around, for each parameter.
    turns: [i32; 2],
}

impl Loop {
    fn reverse(&mut self) {
        self.corners.reverse();
        self.turns = self.turns.map(|t| -t);
    }

    /// Begins at the first corner that is good, if there is one.
    fn begin(&mut self, period: f64, good: impl Fn(DVec2) -> bool) {
        if let Some(i) = self.corners.iter().position(|c| good(c.0)) {
            let turn = self.turns[0] as f64 * period;
            self.corners[..i].iter_mut().for_each(|c| c.0.x += turn);
            self.corners.rotate_left(i);
        }
    }
}

/// Whether a cut from `a` to `b` does not go through a hole.
fn clear(a: DVec2, b: DVec2, holes: &[Loop], turns: [Option<f64>; 2]) -> bool {
    let shifts =
        |k: usize| turns[k].map_or(vec![0.0], |t| (-2..=2).map(|i| i as f64 * t).collect());
    let (across, up) = (shifts(0), shifts(1));
    holes.iter().all(|h| {
        let sides = h.corners.iter().zip(h.corners.iter().cycle().skip(1));
        sides.into_iter().all(|(p, q)| {
            across.iter().all(|&x| {
                up.iter().all(|&y| {
                    let (p, q) = (p.0 + DVec2::new(x, y), q.0 + DVec2::new(x, y));
                    turn(a, b, p) * turn(a, b, q) > 1e-9 || turn(p, q, a) * turn(p, q, b) > 1e-9
                })
            })
        })
    })
}

fn unroll(l: &[Corner], turns: [Option<f64>; 2], poles: &[Vec<f64>; 2], same: bool) -> Loop {
    // At a pole one of the parameters may be anything.
    let free = |c: &Corner| {
        let on = |k: usize| poles[k].iter().any(|p| (c.0[k] - p).abs() < 1e-3);
        // (On a pole in the second parameter, the first is free.)
        if on(1) {
            Some(0)
        } else if on(0) {
            Some(1)
        } else {
            None
        }
    };
    let n = l.len();
    let Some(start) = (0..n).find(|&i| free(&l[i]).is_none()) else {
        return Loop {
            corners: l.to_vec(),
            turns: [0; 2],
        };
    };
    let near = |mut c: DVec2, to: DVec2| {
        for k in 0..2 {
            if let Some(p) = turns[k] {
                c[k] -= ((c[k] - to[k]) / p).round() * p;
            }
        }
        c
    };
    // `back`: at a pole, go around the other way.
    let build = |back: bool| {
        let mut out: Vec<Corner> = vec![l[start]];
        let mut jumped = false;
        let mut i = 1;
        while i <= n {
            let c = l[(start + i) % n];
            let last = out[out.len() - 1].0;
            let Some(k) = free(&c) else {
                if i < n {
                    out.push((near(c.0, last), c.1));
                }
                i += 1;
                continue;
            };
            // Arrive with the parameter of the corner before, and leave with that of the next.
            let mut here = near(c.0, last);
            here[k] = last[k];
            out.push((here, c.1));
            while i < n && free(&l[(start + i) % n]).is_some() {
                i += 1;
            }
            let mut next = near(l[(start + i) % n].0, last);
            if let (Some(p), true) = (turns[k], back) {
                next[k] += if next[k] > last[k] { -p } else { p };
            }
            jumped = true;
            let mut leave = here;
            leave[k] = next[k];
            if (leave - here).length() > 1e-9 {
                out.push((leave, c.1));
            }
        }
        let first = out[0].0;
        let end = near(l[start].0, out[out.len() - 1].0);
        let mut around = [0; 2];
        for k in 0..2 {
            if let Some(p) = turns[k] {
                around[k] = ((end[k] - first[k]) / p).round() as i32;
            }
        }
        let l = Loop {
            corners: out,
            turns: around,
        };
        (l, jumped)
    };
    let (one, jumped) = build(false);
    let good = |l: &Loop| l.turns == [0; 2] && (area(&l.corners) > 0.0) == same;
    if jumped && !good(&one) {
        let (other, _) = build(true);
        if good(&other) {
            return other;
        }
    }
    one
}

/// Points between two corners, one for every step of the second parameter.
fn between(a: DVec2, b: DVec2, at: &dyn Fn(DVec2) -> DVec3) -> Vec<Corner> {
    let n = ((b.y - a.y).abs() - 1e-6).ceil().max(1.0) as usize;
    let mid = (1..n).map(|i| a.lerp(b, i as f64 / n as f64));
    mid.map(|p| (p, at(p))).collect()
}

/// The border around a surface that is used as a whole.
fn whole(
    turns: [Option<f64>; 2],
    poles: &[Vec<f64>; 2],
    count: [f64; 2],
    at: &dyn Fn(DVec2) -> DVec3,
) -> Option<Vec<Corner>> {
    let ends = |k: usize| turns[k].is_some() || poles[k].len() == 2;
    if !ends(0) || !ends(1) {
        return None;
    }
    let [w, h] = count.map(|c| c.round() as usize);
    let mut p = Vec::new();
    p.extend((0..w).map(|i| DVec2::new(i as f64, 0.0)));
    p.extend((0..h).map(|i| DVec2::new(w as f64, i as f64)));
    p.extend((0..w).map(|i| DVec2::new((w - i) as f64, h as f64)));
    p.extend((0..h).map(|i| DVec2::new(0.0, (h - i) as f64)));
    Some(p.into_iter().map(|v| (v, at(v))).collect())
}

/// Joins borders to one outer ring and its holes.
fn join(
    loops: Vec<Loop>,
    turns: [Option<f64>; 2],
    poles: &[Vec<f64>; 2],
    at: &dyn Fn(DVec2) -> DVec3,
) -> Option<Vec<Vec<Corner>>> {
    let (mut around, mut flat): (Vec<Loop>, Vec<Loop>) =
        loops.into_iter().partition(|l| l.turns[0] != 0);
    let ring = if let Some(mut a) = around.pop() {
        let period = turns[0]?;
        let level = |l: &Loop| {
            let sum: f64 = l.corners.iter().map(|c| c.0.y).sum();
            sum / l.corners.len() as f64
        };
        let mut other = around.pop();
        if !around.is_empty() {
            return None;
        }
        if let Some(b) = &mut other {
            if a.turns[0].signum() == b.turns[0].signum() {
                b.reverse();
            }
        }
        // First the one that runs forwards.
        if a.turns[0] < 0 {
            match other.take() {
                Some(b) => other = Some(std::mem::replace(&mut a, b)),
                None => {
                    // Down to the pole below.
                    let pole = poles[1].iter().copied().min_by(f64::total_cmp)?;
                    a.begin(period, |c| clear(c, DVec2::new(c.x, pole), &flat, turns));
                    let first = a.corners[0].0;
                    let end = DVec2::new(first.x - period, first.y);
                    let mut ring = a.corners.clone();
                    ring.push((end, a.corners[0].1));
                    let down = |x: f64| DVec2::new(x, pole);
                    ring.extend(between(end, down(end.x), at));
                    ring.extend(pole_row(end.x, first.x, pole, at));
                    let mut up = between(first, down(first.x), at);
                    up.reverse();
                    ring.extend(up);
                    return with_holes(ring, flat, turns);
                }
            }
        }
        let ends = |a: &Loop| {
            let first = a.corners[0].0;
            let end = DVec2::new(first.x + period, first.y);
            let mut ring = a.corners.clone();
            ring.push((end, a.corners[0].1));
            (first, end, ring)
        };
        match other {
            Some(mut b) => {
                if let Some(t) = turns[1] {
                    // Above the first one.
                    let up = level(&b) - level(&a);
                    let dy = -(up / t).floor() * t;
                    b.corners.iter_mut().for_each(|c| c.0.y += dy);
                }
                // It may lie a few turns further, and begins where the first one ends.
                let b = b.corners;
                let nearest = |x: f64| {
                    let shift = |c: &Corner| -((c.0.x - x) / period).round() * period;
                    let far = |c: &Corner| (c.0.x + shift(c) - x).abs();
                    let k = (0..b.len()).min_by(|&i, &j| far(&b[i]).total_cmp(&far(&b[j])));
                    k.map_or((0, 0.0), |k| (k, shift(&b[k])))
                };
                a.begin(period, |c| {
                    let (k, shift) = nearest(c.x);
                    clear(c, b[k].0 + DVec2::new(shift, 0.0), &flat, turns)
                });
                let (_, end, ring) = ends(&a);
                let (k, shift) = nearest(end.x);
                return finish(ring, b, k, shift, period, flat, turns, at);
            }
            None => {
                let pole = poles[1].iter().copied().max_by(f64::total_cmp)?;
                a.begin(period, |c| clear(c, DVec2::new(c.x, pole), &flat, turns));
                let (first, end, mut ring) = ends(&a);
                let up = |x: f64| DVec2::new(x, pole);
                ring.extend(between(end, up(end.x), at));
                ring.extend(pole_row(end.x, first.x, pole, at));
                let mut down = between(first, up(first.x), at);
                down.reverse();
                ring.extend(down);
                ring
            }
        }
    } else {
        // The largest one is the outer one.
        let size = |l: &Loop| area(&l.corners).abs();
        let k = (0..flat.len()).max_by(|&i, &j| size(&flat[i]).total_cmp(&size(&flat[j])))?;
        flat.swap_remove(k).corners
    };
    with_holes(ring, flat, turns)
}

/// Corners along a pole, one per step.
fn pole_row(from: f64, to: f64, pole: f64, at: &dyn Fn(DVec2) -> DVec3) -> Vec<Corner> {
    let n = (to - from).abs().round().max(1.0) as usize;
    (0..=n)
        .map(|i| DVec2::new(from + (to - from) * i as f64 / n as f64, pole))
        .map(|p| (p, at(p)))
        .collect()
}

/// Goes from the end of `ring` to the corner `k` of the other border, along that and back.
#[allow(clippy::too_many_arguments)]
fn finish(
    mut ring: Vec<Corner>,
    b: Vec<Corner>,
    k: usize,
    shift: f64,
    period: f64,
    flat: Vec<Loop>,
    turns: [Option<f64>; 2],
    at: &dyn Fn(DVec2) -> DVec3,
) -> Option<Vec<Vec<Corner>>> {
    let (first, end) = (ring[0].0, ring[ring.len() - 1].0);
    let n = b.len();
    let mut other: Vec<Corner> = Vec::with_capacity(n + 1);
    for i in 0..=n {
        let c = b[(k + i) % n];
        // (Corners before `k` come one turn later in the list.)
        let later = if k + i >= n { -period } else { 0.0 };
        other.push((c.0 + DVec2::new(shift + later, 0.0), c.1));
    }
    let seam = between(end, other[0].0, at);
    let mut back = between(first, other[n].0, at);
    // The same points on both sides.
    for (a, b) in back.iter_mut().zip(&seam) {
        a.1 = b.1;
    }
    back.reverse();
    ring.extend(seam);
    ring.extend(other);
    ring.extend(back);
    with_holes(ring, flat, turns)
}

fn inside(p: DVec2, ring: &[Corner]) -> bool {
    let next = ring.iter().cycle().skip(1);
    let hits = ring.iter().zip(next).filter(|(a, b)| {
        let (a, b) = (a.0, b.0);
        (a.y > p.y) != (b.y > p.y) && p.x < a.x + (p.y - a.y) / (b.y - a.y) * (b.x - a.x)
    });
    hits.count() % 2 == 1
}

fn with_holes(
    ring: Vec<Corner>,
    holes: Vec<Loop>,
    turns: [Option<f64>; 2],
) -> Option<Vec<Vec<Corner>>> {
    let mut rings = vec![ring];
    for h in holes {
        let mut l = h.corners;
        let by = |k: usize| turns[k].map_or(vec![0.0], |t| vec![0.0, t, -t, 2.0 * t, -2.0 * t]);
        let fits = by(0)
            .into_iter()
            .flat_map(|dx| by(1).into_iter().map(move |dy| DVec2::new(dx, dy)))
            .find(|&d| inside(l[0].0 + d, &rings[0]));
        if let Some(d) = fits {
            l.iter_mut().for_each(|c| c.0 += d);
            rings.push(l);
        }
    }
    Some(rings)
}

const NONE: usize = usize::MAX;

struct Triangle {
    corners: [usize; 3],
    /// The triangle behind the side across from each corner.
    next: [usize; 3],
}

/// Triangles that fill a ring with holes, and know their neighbours.
struct Net {
    points: Vec<Corner>,
    triangles: Vec<Triangle>,
}

fn turn(a: DVec2, b: DVec2, c: DVec2) -> f64 {
    (b - a).perp_dot(c - a)
}

impl Net {
    fn new(rings: &[Vec<Corner>]) -> Option<Net> {
        let mut holes = Vec::new();
        let mut points: Vec<Corner> = Vec::new();
        for (k, r) in rings.iter().enumerate() {
            if k > 0 {
                holes.push(points.len());
            }
            points.extend(r);
        }
        if points.len() < 3 {
            return None;
        }
        let flat: Vec<f64> = points.iter().flat_map(|p| [p.0.x, p.0.y]).collect();
        let list = earcutr::earcut(&flat, &holes, 2).ok()?;
        // All run the same way round. (Flat ones cannot say which.)
        let size = |t: &[usize]| turn(points[t[0]].0, points[t[1]].0, points[t[2]].0);
        let backwards = list.chunks_exact(3).map(size).sum::<f64>() < 0.0;
        let mut triangles: Vec<Triangle> = Vec::new();
        for t in list.chunks_exact(3) {
            let mut c = [t[0], t[1], t[2]];
            if backwards {
                c.swap(1, 2);
            }
            triangles.push(Triangle {
                corners: c,
                next: [NONE; 3],
            });
        }
        let mut sides: rustc_hash::FxHashMap<(usize, usize), (usize, usize)> = Default::default();
        for (i, t) in triangles.iter().enumerate() {
            for k in 0..3 {
                sides.insert((t.corners[(k + 1) % 3], t.corners[(k + 2) % 3]), (i, k));
            }
        }
        for (&(a, b), &(i, k)) in &sides {
            if let Some(&(j, _)) = sides.get(&(b, a)) {
                triangles[i].next[k] = j;
            }
        }
        (!triangles.is_empty()).then_some(Net { points, triangles })
    }

    fn at(&self, i: usize) -> DVec2 {
        self.points[i].0
    }

    /// Turns the side across from corner `k` of triangle `i` if that gives better triangles.
    fn better(&mut self, i: usize, k: usize) -> Option<usize> {
        let j = self.triangles[i].next[k];
        if j == NONE {
            return None;
        }
        let t = &self.triangles[i];
        let (p, a, b) = (t.corners[k], t.corners[(k + 1) % 3], t.corners[(k + 2) % 3]);
        let o = &self.triangles[j];
        let m = (0..3).find(|&m| o.next[m] == i && o.corners[m] != a && o.corners[m] != b)?;
        let q = o.corners[m];
        let [pp, pa, pb, pq] = [p, a, b, q].map(|x| self.at(x));
        // Both new triangles must turn the right way.
        let least = 1e-12;
        if turn(pp, pa, pq) <= least || turn(pp, pq, pb) <= least {
            return None;
        }
        let bad = turn(pp, pa, pb) <= least || turn(pq, pb, pa) <= least;
        // Is q within the circle around p, a, b?
        let [x, y, z] = [pp - pq, pa - pq, pb - pq];
        let circle = x.length_squared() * y.perp_dot(z) - y.length_squared() * x.perp_dot(z)
            + z.length_squared() * x.perp_dot(y);
        let far = x.length_squared() + y.length_squared() + z.length_squared();
        if !bad && circle <= 1e-12 * far * far {
            return None;
        }
        // Behind the four sides around.
        let (pb_, pa_) = (t.next[(k + 1) % 3], t.next[(k + 2) % 3]);
        let side = |c: usize| (0..3).find(|&n| o.corners[n] == c).map(|n| o.next[n]);
        let (aq, qb) = (side(b)?, side(a)?);
        self.triangles[i] = Triangle {
            corners: [p, a, q],
            next: [aq, j, pa_],
        };
        self.triangles[j] = Triangle {
            corners: [p, q, b],
            next: [qb, pb_, i],
        };
        self.link(aq, j, i, [a, q]);
        self.link(pb_, i, j, [b, p]);
        Some(j)
    }

    /// Behind this side of triangle `at` is not `from` any more, but `to`.
    fn link(&mut self, at: usize, from: usize, to: usize, side: [usize; 2]) {
        if at == NONE {
            return;
        }
        let t = &mut self.triangles[at];
        for k in 0..3 {
            if t.next[k] == from && !side.contains(&t.corners[k]) {
                t.next[k] = to;
            }
        }
    }

    fn settle(&mut self, mut todo: Vec<usize>) {
        // A long strip can need as many turns as the square of its corners.
        let mut left = (todo.len() + 20).pow(2).saturating_mul(40).min(50_000_000);
        while let Some(i) = todo.pop() {
            for k in 0..3 {
                left = left.saturating_sub(1);
                if left == 0 {
                    return;
                }
                if let Some(j) = self.better(i, k) {
                    let around = [i, j].map(|t| self.triangles[t].next);
                    todo.extend(around.iter().flatten().filter(|&&t| t != NONE));
                    todo.extend([i, j]);
                    break;
                }
            }
        }
    }

    fn improve(&mut self) {
        self.settle((0..self.triangles.len()).collect());
    }

    /// Points at the whole steps, except near a border.
    fn fill(&mut self, rings: &[Vec<Corner>], at: &dyn Fn(DVec2) -> DVec3) {
        let all = self.points.iter().map(|p| p.0);
        let (lo, hi) = all.fold((DVec2::INFINITY, DVec2::NEG_INFINITY), |b, p| {
            (b.0.min(p), b.1.max(p))
        });
        let (from, to) = ((lo + 0.3).ceil(), (hi - 0.3).floor());
        if (to - from).min_element() < 0.0 || (to - from).element_product() > 1e6 {
            return;
        }
        let sides: Vec<[DVec2; 2]> = rings
            .iter()
            .flat_map(|r| r.iter().zip(r.iter().cycle().skip(1)))
            .map(|(a, b)| [a.0, b.0])
            .collect();
        let mut last = 0;
        for y in from.y as i64..=to.y as i64 {
            // The sides that can be near this row.
            let near: Vec<&[DVec2; 2]> = sides
                .iter()
                .filter(|s| {
                    let (a, b) = (s[0].y.min(s[1].y), s[0].y.max(s[1].y));
                    a - 0.4 < y as f64 && b + 0.4 > y as f64
                })
                .collect();
            for x in from.x as i64..=to.x as i64 {
                let p = DVec2::new(x as f64, y as f64);
                let close = |s: &&[DVec2; 2]| {
                    let d = s[1] - s[0];
                    let t = (p - s[0]).dot(d) / d.length_squared().max(1e-300);
                    p.distance_squared(s[0] + d * t.clamp(0.0, 1.0)) < 0.35 * 0.35
                };
                if near.iter().any(|s| close(s)) {
                    continue;
                }
                if let Some(i) = self.around(p, last) {
                    last = i;
                    self.insert(i, (p, at(p)));
                }
            }
        }
    }

    /// The triangle with a point in it.
    fn around(&self, p: DVec2, start: usize) -> Option<usize> {
        let out = |i: usize| {
            let c = self.triangles[i].corners.map(|c| self.at(c));
            (0..3).find(|&k| turn(c[(k + 1) % 3], c[(k + 2) % 3], p) < -1e-12)
        };
        let mut i = start;
        for _ in 0..200 {
            match out(i) {
                None => return Some(i),
                Some(k) => match self.triangles[i].next[k] {
                    NONE => break,
                    j => i = j,
                },
            }
        }
        (0..self.triangles.len()).find(|&i| out(i).is_none())
    }

    fn insert(&mut self, i: usize, c: Corner) {
        let [a, b, d] = self.triangles[i].corners;
        let [na, nb, nd] = self.triangles[i].next;
        let p = self.points.len();
        self.points.push(c);
        let (j, k) = (self.triangles.len(), self.triangles.len() + 1);
        // Across from a, b and d.
        self.triangles[i] = Triangle {
            corners: [p, b, d],
            next: [na, j, k],
        };
        self.triangles.push(Triangle {
            corners: [p, d, a],
            next: [nb, k, i],
        });
        self.triangles.push(Triangle {
            corners: [p, a, b],
            next: [nd, i, j],
        });
        self.link(nb, i, j, [d, a]);
        self.link(nd, i, k, [a, b]);
        self.settle(vec![i, j, k]);
    }
}
