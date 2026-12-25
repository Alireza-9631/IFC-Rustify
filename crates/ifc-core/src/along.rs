//! Places along a line (the axis of a road or railway) and on the axes of a grid.

use crate::geometry::Ctx;
use crate::step::Value;
use glam::{DMat4, DVec2, DVec3};
use std::sync::Arc;

/// Sides of a full circle where distances along it count: exact to a millimetre for the curves of
/// roads.
const FINE: usize = 20_000;
/// The same for the axes of a grid, which are tried against each other.
const GRID: usize = 2_000;

/// Points of a line with their distance from its start.
pub(crate) type Line = Vec<(f64, DVec3)>;

/// A place from its x axis, more or less its z axis, and its origin.
pub(crate) fn frame(x: DVec3, z: DVec3, at: DVec3) -> DMat4 {
    let x = x.normalize_or(DVec3::X);
    let z = z - x * z.dot(x);
    let z = z.try_normalize().unwrap_or(x.any_orthonormal_vector());
    let y = z.cross(x);
    DMat4::from_cols(x.extend(0.0), y.extend(0.0), z.extend(0.0), at.extend(1.0))
}

/// Where a line is at a distance from its start, and which way it goes there. Before its start and
/// after its end it goes on straight. At a bend, the way before it counts.
pub(crate) fn at(line: &Line, d: f64) -> Option<(DVec3, DVec3)> {
    let last = line.len().checked_sub(1).filter(|&l| l > 0)?;
    let i = line.partition_point(|p| p.0 < d).clamp(1, last);
    let ((d0, a), (d1, b)) = (line[i - 1], line[i]);
    let way = (b - a).try_normalize()?;
    Some((a + (b - a) * ((d - d0) / (d1 - d0)), way))
}

/// The distances along a line. Steps shorter than `near` are left out: where two pieces of a road
/// don't quite meet, the way from the one to the other means nothing.
fn measured(points: &[DVec3], near: f64) -> Line {
    let mut line: Line = Vec::with_capacity(points.len());
    for &p in points {
        match line.last() {
            Some(&(_, q)) if q.distance(p) < near => {}
            Some(&(d, q)) => line.push((d + q.distance(p), p)),
            None => line.push((0.0, p)),
        }
    }
    line
}

/// Height at a distance, on a line of distances (x) and heights (y).
fn height(line: &[DVec3], d: f64) -> f64 {
    let Some(last) = line.len().checked_sub(1).filter(|&l| l > 0) else {
        return line.first().map_or(0.0, |p| p.y);
    };
    let i = line.partition_point(|p| p.x < d).clamp(1, last);
    let (a, b) = (line[i - 1], line[i]);
    match b.x - a.x {
        w if w.abs() < 1e-12 => b.y,
        w => a.y + (b.y - a.y) * (d - a.x) / w,
    }
}

impl Ctx<'_> {
    pub(crate) fn named(&self, idx: u32, name: &str) -> Option<u32> {
        self.attr(idx, name).and_then(|v| self.r(&v))
    }

    fn number(&self, idx: u32, name: &str) -> Option<f64> {
        self.attr(idx, name)?.as_f64()
    }

    fn millimetre(&self) -> f64 {
        1e-3 / self.unit.max(1e-12)
    }

    /// A place along a line: relative to what it is relative to. None if the line is not known.
    pub(crate) fn linear_place(&self, idx: u32, uns: &mut Vec<u16>) -> Option<DMat4> {
        // The file can say where that is.
        if let Some(p) = self.named(idx, "CartesianPosition") {
            return Some(self.axis2(p));
        }
        self.linear_axes(self.named(idx, "RelativePlacement")?, uns)
    }

    /// Axes at a distance along a line.
    pub(crate) fn linear_axes(&self, axes: u32, uns: &mut Vec<u16>) -> Option<DMat4> {
        let point = self.named(axes, "Location")?;
        let basis = self.named(point, "BasisCurve")?;
        let line = self.line(basis, uns);
        let offset = |n: &str| self.number(point, n).unwrap_or(0.0);
        let (p, way) = at(&line, offset("DistanceAlong"))?;
        let own = frame(way, DVec3::Z, p);
        let to = DVec3::new(
            offset("OffsetLongitudinal"),
            offset("OffsetLateral"),
            offset("OffsetVertical"),
        );
        let p = own.transform_point3(to);
        let axis = self.opt_dir(self.attr(axes, "Axis").as_ref());
        let x = self.opt_dir(self.attr(axes, "RefDirection").as_ref());
        let x = x.unwrap_or(way);
        Some(match axis {
            // The z axis is exact, the x axis is turned to fit.
            Some(z) => {
                let x = x - z * x.dot(z);
                frame(
                    x.try_normalize().unwrap_or(z.any_orthonormal_vector()),
                    z,
                    p,
                )
            }
            None => frame(x, own.z_axis.truncate(), p),
        })
    }

    /// The points of a line in small steps. (Kept: many things are placed along the same one.)
    pub(crate) fn line(&self, basis: u32, uns: &mut Vec<u16>) -> Arc<Line> {
        let mut lines = self.lines.lock().unwrap();
        let (line, unknown) = lines.entry(basis).or_insert_with(|| {
            let mut uns = Vec::new();
            let fine = self.finer(FINE);
            // The distance along a road is measured on the map, without its height.
            let mut curve = basis;
            while fine.tn(curve) == "IFCSEGMENTEDREFERENCECURVE" {
                uns.push(fine.m.recs[curve as usize].ty);
                match fine.named(curve, "BaseCurve") {
                    Some(c) => curve = c,
                    None => break,
                }
            }
            let line = match fine.tn(curve) {
                "IFCGRADIENTCURVE" => fine.gradient(curve, &mut uns, 0),
                _ => measured(&fine.chain(curve, &mut uns), fine.millimetre()),
            };
            (Arc::new(line), uns)
        });
        uns.extend(unknown.iter());
        line.clone()
    }

    /// The axis of a road: a line on the map, with a height for each distance along it.
    pub(crate) fn gradient(&self, idx: u32, uns: &mut Vec<u16>, depth: u32) -> Line {
        let Some(base) = self.named(idx, "BaseCurve") else {
            return Vec::new();
        };
        let flat = measured(&self.curve(base, uns, depth + 1), self.millimetre());
        let mut up: Vec<DVec3> = Vec::new();
        for s in self.refs(self.attr(idx, "Segments").as_ref()) {
            up.extend(self.curve_segment(s, uns));
        }
        up.sort_by(|a, b| a.x.total_cmp(&b.x));
        let end = flat.last().map_or(0.0, |p| p.0);
        let mut steps: Vec<f64> = flat.iter().map(|p| p.0).collect();
        steps.extend(up.iter().map(|p| p.x).filter(|d| (0.0..=end).contains(d)));
        steps.sort_by(f64::total_cmp);
        steps.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
        let place = |d: f64| Some((d, at(&flat, d)?.0 + DVec3::Z * height(&up, d)));
        steps.into_iter().filter_map(place).collect()
    }

    /// The points of a piece of a line, moved to where it belongs.
    pub(crate) fn curve_segment(&self, idx: u32, uns: &mut Vec<u16>) -> Vec<DVec3> {
        let Some(place) = self.named(idx, "Placement").map(|p| self.axis2(p)) else {
            return Vec::new();
        };
        let start = place.w_axis.truncate();
        let length = self.number(idx, "SegmentLength").unwrap_or(0.0);
        if length.abs() < 1e-12 {
            return vec![start];
        }
        let Some(parent) = self.named(idx, "ParentCurve") else {
            return Vec::new();
        };
        let first = self.number(idx, "SegmentStart").unwrap_or(0.0);
        let r = self.number(parent, "Radius").unwrap_or(0.0).abs();
        let a = self.number(parent, "ClothoidConstant").unwrap_or(0.0);
        let list = |n: &str| Self::numbers(self.attr(parent, n).as_ref());
        let (px, py) = (list("CoefficientsX"), list("CoefficientsY"));
        let typed =
            |n: &str, t: &str| matches!(self.attr(idx, n), Some(Value::Typed(x, _)) if x == t);
        let parameter = typed("SegmentLength", "IFCPARAMETERVALUE");
        // The direction at a distance along the parent.
        let kind = self.tn(parent).to_string();
        let fine = self.sides.max(2_000);
        let (count, turn): (usize, Box<dyn Fn(f64) -> f64>) = match kind.as_str() {
            _ if parameter => (0, Box::new(|_| 0.0)),
            "IFCLINE" => (1, Box::new(|_| 0.0)),
            "IFCCIRCLE" if r > 0.0 => {
                let part = (length / r).abs() / std::f64::consts::TAU;
                (
                    (part * fine as f64).ceil() as usize,
                    Box::new(move |s| s / r),
                )
            }
            "IFCCLOTHOID" if a != 0.0 => {
                let k = a / (2.0 * a.abs().powi(3));
                (fine / 10, Box::new(move |s| k * s * s))
            }
            "IFCPOLYNOMIALCURVE" if px.len() > 1 && py.len() > 1 => {
                return self.polynomial(place, &px, &py, first, length, fine / 10);
            }
            _ => (0, Box::new(|_| 0.0)),
        };
        if count == 0 {
            uns.push(match parameter {
                true => self.m.recs[idx as usize].ty,
                false => self.m.recs[parent as usize].ty,
            });
            return Vec::new();
        }
        // Along the parent, so that the segment leaves in the x direction of its place.
        let step = length / count as f64;
        let from = turn(first);
        let mut p = DVec2::ZERO;
        let mut out = vec![start];
        for i in 0..count {
            // (Halfway a step, with the length of its chord: exact for a circle.)
            let s = first + step * i as f64;
            let half = (turn(s + step) - turn(s)) / 2.0;
            let chord = if half.abs() < 1e-9 {
                1.0
            } else {
                half.sin() / half
            };
            p += DVec2::from_angle(turn(s + step / 2.0) - from) * step.abs() * chord;
            out.push(place.transform_point3(p.extend(0.0)));
        }
        out
    }

    /// A piece of a curve given by powers of a number.
    fn polynomial(
        &self,
        place: DMat4,
        px: &[f64],
        py: &[f64],
        first: f64,
        length: f64,
        count: usize,
    ) -> Vec<DVec3> {
        let sum = |c: &[f64], u: f64| c.iter().rev().fold(0.0, |s, k| s * u + k);
        let grow = |c: &[f64], u: f64| {
            let c: Vec<f64> = (1..c.len()).map(|i| c[i] * i as f64).collect();
            sum(&c, u)
        };
        let p = |u: f64| DVec2::new(sum(px, u), sum(py, u));
        let speed = |u: f64| DVec2::new(grow(px, u), grow(py, u));
        // From a distance along the curve to its number.
        let walk = |mut u: f64, length: f64, each: &mut dyn FnMut(f64)| {
            let step = length / count as f64;
            for _ in 0..count {
                let half = u + step / 2.0 / speed(u).length().max(1e-12);
                u += step / speed(half).length().max(1e-12);
                each(u);
            }
            u
        };
        let u = match first == 0.0 {
            true => 0.0,
            false => walk(0.0, first, &mut |_| {}),
        };
        let origin = p(u);
        let way = (speed(u) * length.signum()).normalize_or(DVec2::X);
        let mut out = vec![place.w_axis.truncate()];
        walk(u, length, &mut |u| {
            let q = p(u) - origin;
            let q = DVec2::new(q.dot(way), way.perp_dot(q));
            out.push(place.transform_point3(q.extend(0.0)));
        });
        out
    }

    /// A place on the axes of a grid, in the world.
    pub(crate) fn grid_place(&self, idx: u32, uns: &mut Vec<u16>, depth: u32) -> Option<DMat4> {
        let place = self.named(idx, "PlacementLocation")?;
        let (p, way) = self.crossing(place, uns)?;
        let x = match self.named(idx, "PlacementRefDirection") {
            Some(r) if self.tn(r) == "IFCDIRECTION" => self.dir(r),
            Some(r) => self.crossing(r, uns).map(|(q, _)| q - p),
            None => None,
        };
        let x = x.unwrap_or(way).with_z(0.0).try_normalize().unwrap_or(way);
        let own = frame(x, DVec3::Z, p);
        // The axes are in the coordinates of their grid.
        let axes = self.refs(self.attr(place, "IntersectingAxes").as_ref());
        let users = self.m.referrers(*axes.first()?).iter().copied();
        let mut grids = users.filter(|&g| self.tn(g) == "IFCGRID");
        let of_grid = grids.find_map(|g| self.named(g, "ObjectPlacement"));
        let from = of_grid.or_else(|| self.named(idx, "PlacementRelTo"));
        Some(from.map_or(own, |g| self.place(g, uns, depth + 1) * own))
    }

    /// Where two axes of a grid cross, and which way the first one goes there.
    fn crossing(&self, idx: u32, uns: &mut Vec<u16>) -> Option<(DVec3, DVec3)> {
        let axes = self.refs(self.attr(idx, "IntersectingAxes").as_ref());
        let offsets = Self::numbers(self.attr(idx, "OffsetDistances").as_ref());
        let offset = |i: usize| offsets.get(i).copied().unwrap_or(0.0);
        let cx = self.finer(GRID);
        let mut side = |i: usize| -> Option<Vec<DVec2>> {
            let axis = *axes.get(i)?;
            let curve = cx.named(axis, "AxisCurve")?;
            let points = cx.chain(curve, uns);
            let mut points: Vec<DVec2> = points.iter().map(|p| p.truncate()).collect();
            points.dedup_by(|a, b| a.distance(*b) < 1e-9);
            if cx.attr(axis, "SameSense") == Some(Value::Enum("F".into())) {
                points.reverse();
            }
            (points.len() > 1).then(|| beside(&points, offset(i)))
        };
        let (a, b) = (side(0)?, side(1)?);
        // Axes may have to be made longer to cross: the least is best.
        let mut best: Option<(f64, DVec2, DVec2)> = None;
        for p in a.windows(2) {
            let u = p[1] - p[0];
            for q in b.windows(2) {
                let v = q[1] - q[0];
                let det = u.perp_dot(v);
                if det.abs() < 1e-9 * u.length() * v.length() {
                    continue;
                }
                let d = q[0] - p[0];
                let (s, t) = (d.perp_dot(v) / det, d.perp_dot(u) / det);
                let past = |x: f64, l: f64| (x - x.clamp(0.0, 1.0)).abs() * l;
                let past = past(s, u.length()) + past(t, v.length());
                if best.is_none_or(|b| past < b.0) {
                    best = Some((past, p[0] + u * s, u));
                }
            }
        }
        let (_, p, way) = best?;
        Some((p.extend(offset(2)), way.normalize().extend(0.0)))
    }
}

/// A line next to another one: to its left, seen from where `up` points to. One that ends where it
/// starts still does so.
pub(crate) fn offset(line: &[DVec3], by: f64, up: DVec3) -> Vec<DVec3> {
    if line.len() < 2 {
        return Vec::new();
    }
    let last = line.len() - 1;
    let closed =
        last > 2 && line[0].distance(line[last]) < 1e-9 * line[0].distance(line[1]).max(1.0);
    let side = |i: usize| up.cross(line[i + 1] - line[i]).normalize_or_zero();
    (0..=last)
        .map(|i| {
            let (a, b) = match closed && (i == 0 || i == last) {
                true => (side(last - 1), side(0)),
                false => (side(i.max(1) - 1), side(i.min(last - 1))),
            };
            let way = (a + b).normalize_or(a);
            line[i] + way * (by / way.dot(a).max(0.25))
        })
        .collect()
}

/// The same on a flat plan.
fn beside(line: &[DVec2], by: f64) -> Vec<DVec2> {
    if by == 0.0 {
        return line.to_vec();
    }
    let last = line.len() - 1;
    let way = |i: usize| (line[i + 1] - line[i]).normalize_or_zero();
    (0..=last)
        .map(|i| {
            let (a, b) = (way(i.max(1) - 1), way(i.min(last - 1)));
            let side = (a + b).normalize_or(a).perp();
            line[i] + side * (by / side.dot(a.perp()).max(0.25))
        })
        .collect()
}
