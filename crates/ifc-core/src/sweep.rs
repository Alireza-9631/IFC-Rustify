//! Solids made by moving a profile along a line, with the same or a changing section.

use crate::along::{at, frame, Line};
use crate::geometry::{matched, rings, triangulate, Ctx, Mesh, Polygon};
use crate::step::Value;
use glam::{DMat4, DVec2, DVec3};

/// A profile and where it is: x and y of the matrix are those of the profile.
type Station = (DMat4, Polygon);

/// A place for a profile across a line that goes this way, with its x axis towards `x`.
fn across(way: DVec3, x: DVec3, at: DVec3) -> DMat4 {
    let x = (x - way * x.dot(way)).try_normalize();
    let x = x.unwrap_or(way.any_orthonormal_vector());
    let y = way.cross(x);
    DMat4::from_cols(
        x.extend(0.0),
        y.extend(0.0),
        way.extend(0.0),
        at.extend(1.0),
    )
}

/// In a corner the profile is cut at half the angle, and so wider.
fn mitred(place: DMat4, before: DVec3, after: DVec3) -> DMat4 {
    let Some(bend) = (after - before).try_normalize() else {
        return place;
    };
    let way = (before + after).normalize_or(before);
    let wider = 1.0 / way.dot(before).clamp(0.25, 1.0) - 1.0;
    let wide = |a: DVec3| (a + bend * (a.dot(bend) * wider)).extend(0.0);
    let [x, y, z] = [place.x_axis, place.y_axis, place.z_axis].map(|a| wide(a.truncate()));
    DMat4::from_cols(x, y, z, place.w_axis)
}

/// The strips between chains of points that follow each other. They have as many points each.
fn strips(stations: &[Station], xf: &DMat4, mesh: &mut Mesh) {
    let n = stations.first().map_or(0, |s| s.1.outer.len()) as u32;
    let base = mesh.positions.len() as u32;
    for (place, line) in stations {
        let to = *xf * *place;
        let points = line.outer.iter();
        let points = points.map(|q| to.transform_point3(q.extend(0.0)));
        mesh.positions.extend(points);
    }
    for s in 1..stations.len() as u32 {
        for i in 1..n {
            let c = base + s * n + i;
            mesh.indices
                .extend([c - n - 1, c - n, c, c - n - 1, c, c - 1]);
        }
    }
}

/// The surface around profiles that follow each other. They have as many points each.
fn skin(stations: &[Station], closed: bool, xf: &DMat4, mesh: &mut Mesh) {
    let mut own = Mesh::default();
    let Some((_, first)) = stations.first().filter(|_| stations.len() > 1) else {
        return;
    };
    for (place, profile) in stations {
        let to = *xf * *place;
        let points = rings(profile).into_iter().flatten();
        let points = points.map(|q| to.transform_point3(q.extend(0.0)));
        own.positions.extend(points);
    }
    let n: u32 = rings(first).iter().map(|r| r.len() as u32).sum();
    let last = (stations.len() as u32 - 1) * n;
    let mut start = 0;
    for r in rings(first) {
        let len = r.len() as u32;
        for s in (0..last).step_by(n as usize) {
            for i in 0..len {
                let (a, c) = (s + start + i, s + start + (i + 1) % len);
                own.indices.extend([a, c, c + n, a, c + n, a + n]);
            }
        }
        start += len;
    }
    if !closed {
        for t in triangulate(first).chunks_exact(3) {
            let [i, j, k] = [t[0] as u32, t[1] as u32, t[2] as u32];
            own.indices.extend([i, k, j]);
        }
        for t in triangulate(&stations[stations.len() - 1].1).chunks_exact(3) {
            let [i, j, k] = [t[0] as u32, t[1] as u32, t[2] as u32];
            own.indices.extend([last + i, last + j, last + k]);
        }
    }
    own.orient_outward();
    mesh.append(&own);
}

/// A profile part of the way from one to another. (They have as many points.)
fn mixed(a: &Polygon, b: &Polygon, part: f64) -> Polygon {
    let mix = |a: &[DVec2], b: &[DVec2]| a.iter().zip(b).map(|(p, q)| p.lerp(*q, part)).collect();
    Polygon {
        outer: mix(&a.outer, &b.outer),
        holes: a
            .holes
            .iter()
            .zip(&b.holes)
            .map(|(p, q)| mix(p, q))
            .collect(),
    }
}

/// From one section to the next one. `bases` are places along the line between them, with how far
/// each is (0 to 1); the sections keep their own turn and distance from the line.
fn between(bases: &[(f64, DMat4)], from: &Station, to: &Station) -> Vec<Station> {
    let (Some(first), Some(last)) = (bases.first(), bases.last()) else {
        return Vec::new();
    };
    let (a, b) = (first.1.inverse() * from.0, last.1.inverse() * to.0);
    let place = |&(part, base): &(f64, DMat4)| {
        let own = a * (1.0 - part) + b * part;
        let (x, y) = (own.x_axis.truncate(), own.y_axis.truncate());
        let x = x.normalize_or(DVec3::X);
        let y = (y - x * y.dot(x)).normalize_or(x.any_orthonormal_vector());
        let z = x.cross(y);
        let own = DMat4::from_cols(x.extend(0.0), y.extend(0.0), z.extend(0.0), own.w_axis);
        (base * own, mixed(&from.1, &to.1, part))
    };
    bases.iter().map(place).collect()
}

/// The places along a line between two distances that are needed to follow its bends: x that way,
/// z up.
fn followed(line: &Line, from: f64, to: f64, near: f64) -> Vec<(f64, DMat4)> {
    let point = |d: f64| at(line, d).map(|(p, way)| (d, p, way, way));
    let mut out: Vec<_> = point(from).into_iter().collect();
    for w in line.windows(2) {
        let d = w[0].0;
        if d <= from || d >= to {
            continue;
        }
        let (Some(&(d0, _, _, way)), Some(new)) = (out.last(), point(d)) else {
            continue;
        };
        // (The way after this point.)
        let next = (w[1].1 - w[0].1).normalize_or(new.2);
        let turn = way.angle_between(next);
        if turn > 0.035 || turn * (d - d0) / 8.0 > near {
            out.push((d, new.1, new.2, next));
        }
    }
    out.extend(point(to));
    let place = |(d, p, before, after): (f64, DVec3, DVec3, DVec3)| {
        let way = (before + after).normalize_or(before);
        (d, mitred(frame(way, DVec3::Z, p), before, after))
    };
    out.into_iter().map(place).collect()
}

impl Ctx<'_> {
    fn unknown(&self, idx: u32, uns: &mut Vec<u16>) {
        uns.push(self.m.recs[idx as usize].ty);
    }

    /// A profile along a line, held by a direction or by the surface that the line is on.
    pub(crate) fn swept(&self, idx: u32, xf: &DMat4, mesh: &mut Mesh, uns: &mut Vec<u16>) {
        let (Some(area), Some(line)) = (self.named(idx, "SweptArea"), self.named(idx, "Directrix"))
        else {
            return;
        };
        let mut points = self.swept_line(idx, line, uns);
        points.dedup_by(|a, b| a.distance_squared(*b) < 1e-18);
        if points.len() < 2 {
            return;
        }
        let last = points.len() - 1;
        let size = points.windows(2).map(|w| w[0].distance(w[1])).sum::<f64>();
        let closed = last > 2 && points[0].distance(points[last]) < 1e-6 * size;
        let step = |i: usize| (points[i + 1] - points[i]).normalize_or(DVec3::Z);
        let fixed = self.opt_dir(self.attr(idx, "FixedReference").as_ref());
        let surface = self.named(idx, "ReferenceSurface");
        let mut places = Vec::with_capacity(points.len());
        for (i, &p) in points.iter().enumerate() {
            let (before, after) = match (i, closed) {
                (0, true) => (step(last - 1), step(0)),
                (0, false) => (step(0), step(0)),
                (i, true) if i == last => (step(last - 1), step(0)),
                (i, false) if i == last => (step(last - 1), step(last - 1)),
                _ => (step(i - 1), step(i)),
            };
            let way = (before + after).normalize_or(before);
            let x = match (fixed, surface) {
                (Some(d), _) => Some(d),
                (None, Some(s)) => self.normal(s, p, way, uns),
                _ => None,
            };
            let Some(x) = x else {
                return self.unknown(surface.unwrap_or(idx), uns);
            };
            places.push(mitred(across(way, x, p), before, after));
        }
        let position = self.named(idx, "Position");
        let to = *xf * position.map_or(DMat4::IDENTITY, |p| self.axis2(p));
        for profile in self.profile(area, uns, 0) {
            let stations: Vec<Station> = places.iter().map(|&p| (p, profile.clone())).collect();
            skin(&stations, closed, &to, mesh);
        }
    }

    /// Which way a surface faces at a point, for a line on it that goes `way`.
    fn normal(&self, surface: u32, p: DVec3, way: DVec3, uns: &mut Vec<u16>) -> Option<DVec3> {
        let place = self.named(surface, "Position");
        let place = place.map_or(DMat4::IDENTITY, |i| self.axis2(i));
        let own = place.inverse().transform_point3(p);
        let turned = |d: DVec3| place.transform_vector3(d).try_normalize();
        match self.tn(surface) {
            "IFCPLANE" => turned(DVec3::Z),
            "IFCCYLINDRICALSURFACE" => turned(own.with_z(0.0)),
            "IFCSPHERICALSURFACE" => turned(own),
            "IFCTOROIDALSURFACE" => {
                let ring = own.with_z(0.0).normalize_or_zero();
                turned(own - ring * self.attr(surface, "MajorRadius")?.as_f64()?)
            }
            "IFCCURVEBOUNDEDPLANE" | "IFCRECTANGULARTRIMMEDSURFACE" | "IFCCURVEBOUNDEDSURFACE" => {
                self.normal(self.named(surface, "BasisSurface")?, p, way, uns)
            }
            "IFCSURFACEOFLINEAREXTRUSION" => {
                let up = self.dir(self.named(surface, "ExtrudedDirection")?)?;
                let curve = self.named(self.named(surface, "SweptCurve")?, "Curve")?;
                let way = place.inverse().transform_vector3(way);
                // The surface faces to the side that follows from the way of its own curve.
                let flat = |q: DVec3| q - up * q.dot(up);
                let points = self.chain(curve, uns);
                let near = |w: &&[DVec3]| {
                    let (a, b) = (flat(w[0]), flat(w[1]));
                    let part = (flat(own) - a).dot(b - a) / (b - a).length_squared().max(1e-300);
                    (a.lerp(b, part.clamp(0.0, 1.0))).distance(flat(own))
                };
                let piece = points
                    .windows(2)
                    .min_by(|a, b| near(a).total_cmp(&near(b)))?;
                let along = piece[1] - piece[0];
                let side = if flat(way).length() < 1e-6 {
                    along
                } else {
                    way * way.dot(along).signum()
                };
                turned(side.cross(up))
            }
            _ => None,
        }
    }

    /// The profiles of sections, with as many points in each. One list for each part.
    fn sections(&self, idx: u32, uns: &mut Vec<u16>) -> Option<Vec<Vec<Polygon>>> {
        let list = self.refs(self.attr(idx, "CrossSections").as_ref());
        let all: Vec<_> = list.into_iter().map(|p| self.profile(p, uns, 0)).collect();
        let parts = all.first()?.len();
        if all.len() < 2 || parts == 0 || all.iter().any(|s| s.len() != parts) {
            return None;
        }
        let list = |k: usize| all.iter().map(|s| s[k].clone()).collect();
        Some((0..parts).map(list).collect())
    }

    /// Sections that follow each other, with the places along the line from each to the next.
    fn lofted(
        &self,
        idx: u32,
        places: &[DMat4],
        ways: &[Vec<(f64, DMat4)>],
        xf: &DMat4,
        mesh: &mut Mesh,
        uns: &mut Vec<u16>,
    ) {
        let sections = self.sections(idx, uns);
        let Some(parts) = sections.filter(|s| s[0].len() == places.len()) else {
            return self.unknown(idx, uns);
        };
        for part in parts {
            let points = |p: &Polygon| -> Vec<usize> { rings(p).iter().map(|r| r.len()).collect() };
            let mut run: Vec<Station> = Vec::new();
            for (i, way) in ways.iter().enumerate() {
                let Some((a, b)) = matched(&part[i], &part[i + 1]) else {
                    self.unknown(idx, uns);
                    continue;
                };
                let next = between(way, &(places[i], a), &(places[i + 1], b));
                // Pieces that have the same points where they meet are one body.
                match (run.last(), next.first()) {
                    (Some(p), Some(q)) if points(&p.1) == points(&q.1) => {
                        run.extend(next.into_iter().skip(1))
                    }
                    _ => {
                        skin(&run, false, xf, mesh);
                        run = next;
                    }
                }
            }
            skin(&run, false, xf, mesh);
        }
    }

    /// The points of an open profile, such as the top of a road.
    fn open_profile(&self, idx: u32, uns: &mut Vec<u16>) -> Option<Vec<DVec2>> {
        if self.tn(idx) == "IFCARBITRARYOPENPROFILEDEF" {
            let c = self.chain(self.named(idx, "Curve")?, uns);
            return Some(c.iter().map(|p| p.truncate()).collect());
        }
        if self.tn(idx) != "IFCOPENCROSSPROFILEDEF" {
            return None;
        }
        let list = |n: &str| Self::numbers(self.attr(idx, n).as_ref());
        let flat = self.attr(idx, "HorizontalWidths") != Some(Value::Enum("F".into()));
        let start = self.named(idx, "OffsetPoint").and_then(|p| self.point(p));
        let mut at = start.unwrap_or_default().truncate();
        let mut out = vec![at];
        for (w, slope) in list("Widths").into_iter().zip(list("Slopes")) {
            let way = DVec2::from_angle(slope * self.angle_scale);
            at += way * if flat { w / way.x } else { w };
            out.push(at);
        }
        Some(out)
    }

    /// The top of a road or another surface, with sections at distances along its axis. (Always
    /// `true`: what is not known is reported.)
    pub(crate) fn sectioned_surface(
        &self,
        idx: u32,
        xf: &DMat4,
        mesh: &mut Mesh,
        uns: &mut Vec<u16>,
    ) -> bool {
        let list = self.refs(self.attr(idx, "CrossSections").as_ref());
        let lines = list.into_iter().map(|p| self.open_profile(p, uns));
        let lines: Option<Vec<Vec<DVec2>>> = lines.collect();
        let good = |l: &Vec<Vec<DVec2>>| {
            l.len() > 1 && l[0].len() > 1 && l.iter().all(|x| x.len() == l[0].len())
        };
        let places = self.section_places(idx, uns);
        let (Some(lines), Some((places, ways))) = (lines.filter(good), places) else {
            self.unknown(idx, uns);
            return true;
        };
        if lines.len() != places.len() {
            self.unknown(idx, uns);
            return true;
        }
        let station = |i: usize| {
            let line = Polygon {
                outer: lines[i].clone(),
                holes: Vec::new(),
            };
            (places[i], line)
        };
        for (i, way) in ways.iter().enumerate() {
            strips(&between(way, &station(i), &station(i + 1)), xf, mesh);
        }
        true
    }

    /// A solid along the axis of a road or a bridge, with sections at distances along it.
    pub(crate) fn sectioned(&self, idx: u32, xf: &DMat4, mesh: &mut Mesh, uns: &mut Vec<u16>) {
        match self.section_places(idx, uns) {
            Some((places, ways)) => self.lofted(idx, &places, &ways, xf, mesh, uns),
            None => self.unknown(idx, uns),
        }
    }

    /// Where sections are, and the places along the line from each to the next.
    #[allow(clippy::type_complexity)]
    fn section_places(
        &self,
        idx: u32,
        uns: &mut Vec<u16>,
    ) -> Option<(Vec<DMat4>, Vec<Vec<(f64, DMat4)>>)> {
        let directrix = self.named(idx, "Directrix")?;
        let line = self.line(directrix, uns);
        let mut places = Vec::new();
        let mut far = Vec::new();
        for axes in self.refs(self.attr(idx, "CrossSectionPositions").as_ref()) {
            let point = self.named(axes, "Location");
            let d = point.and_then(|p| self.attr(p, "DistanceAlong"));
            let place = self.linear_axes(axes, uns);
            let (d, place) = (d.and_then(|v| v.as_f64())?, place?);
            let (_, way) = at(&line, d)?;
            let [x, y, z] = [place.x_axis, place.y_axis, place.z_axis];
            // The profile has its x axis to the left and its y axis up. Some files say with
            // RefDirection which way the line goes, others where the x axis of the profile is.
            let (x, y, z) = if x.truncate().dot(way).abs() > 0.7 {
                (y, z, x)
            } else {
                (x, z, -y)
            };
            places.push(DMat4::from_cols(x, y, z, place.w_axis));
            far.push(d);
        }
        let near = 0.005 / self.unit.max(1e-12);
        let ways: Vec<Vec<(f64, DMat4)>> = far
            .windows(2)
            .map(|d| {
                let points = followed(&line, d[0], d[1], near);
                let part = |x: f64| (x - d[0]) / (d[1] - d[0]);
                points
                    .into_iter()
                    .map(|(x, place)| (part(x), place))
                    .collect()
            })
            .collect();
        let forwards = far.windows(2).all(|d| d[1] > d[0]);
        forwards.then_some((places, ways))
    }

    /// Sections with places of their own, joined along a line that has a piece for each step.
    pub(crate) fn spine(&self, idx: u32, xf: &DMat4, mesh: &mut Mesh, uns: &mut Vec<u16>) {
        let places = self.refs(self.attr(idx, "CrossSectionPositions").as_ref());
        let places: Vec<DMat4> = places.into_iter().map(|p| self.axis2(p)).collect();
        let curve = self.named(idx, "SpineCurve");
        let pieces = curve.and_then(|c| self.attr(c, "Segments"));
        let pieces = self.refs(pieces.as_ref());
        let ways: Vec<Vec<(f64, DMat4)>> = (1..places.len())
            .map(|i| {
                let (a, b) = (places[i - 1], places[i]);
                let ends = [a, b].map(|p| p.w_axis.truncate());
                // The line between them, if it has a piece that is bent.
                let piece = pieces
                    .get(i - 1)
                    .filter(|_| pieces.len() + 1 == places.len());
                let parent = piece.and_then(|&s| self.named(s, "ParentCurve"));
                let mut points = parent.map_or(Vec::new(), |c| self.chain(c, uns));
                if let Some(&s) = piece {
                    if self.attr(s, "SameSense") == Some(Value::Enum("F".into())) {
                        points.reverse();
                    }
                }
                points.dedup_by(|a, b| a.distance_squared(*b) < 1e-18);
                if points.len() < 3 {
                    points = ends.to_vec();
                }
                carried(&points)
            })
            .collect();
        self.lofted(idx, &places, &ways, xf, mesh, uns);
    }
}

/// Places along a line that turn no more than its bends make them.
fn carried(points: &[DVec3]) -> Vec<(f64, DMat4)> {
    let last = points.len() - 1;
    let step = |i: usize| (points[i + 1] - points[i]).normalize_or(DVec3::Z);
    let size: f64 = points.windows(2).map(|w| w[0].distance(w[1])).sum();
    let mut x = step(0).any_orthonormal_vector();
    let mut d = 0.0;
    (0..=last)
        .map(|i| {
            let (before, after) = (step(i.max(1) - 1), step(i.min(last - 1)));
            // (The ends of an arc: the line that touches it, not its first straight piece.)
            let way = match i {
                0 if last > 1 => before * 1.5 - step(1) * 0.5,
                i if i == last && last > 1 => before * 1.5 - step(last - 2) * 0.5,
                _ => before + after,
            };
            let way = way.normalize_or(before);
            let place = across(way, x, points[i]);
            x = place.x_axis.truncate();
            if i > 0 {
                d += points[i].distance(points[i - 1]);
            }
            (d / size.max(1e-300), place)
        })
        .collect()
}
