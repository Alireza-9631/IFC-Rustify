//! Surfaces that are no part of a solid: whole ones, pieces of them, and those of roads.

use crate::curved::{self, Surface};
use crate::geometry::{Ctx, Mesh, CIRCLE_TOLERANCE_M};
use crate::step::Value;
use glam::{DMat4, DVec2, DVec3};
use std::f64::consts::TAU;

/// A surface that pieces are taken from.
struct Base {
    /// None: a plane.
    surface: Option<Surface>,
    /// Of a plane.
    place: DMat4,
    /// From the parameters of the file to those of the surface; None: not known.
    ways: [Option<(f64, f64)>; 2],
}

impl Base {
    /// The parameters of the surface for those in the file.
    fn number(&self, k: usize, x: f64) -> Option<f64> {
        self.ways[k].map(|(from, by)| (x - from) * by)
    }

    fn at(&self, p: DVec2) -> Option<DVec3> {
        let t = DVec2::new(self.number(0, p.x)?, self.number(1, p.y)?);
        Some(match &self.surface {
            Some(s) => s.point(t),
            None => self.place.transform_point3(t.extend(0.0)),
        })
    }
}

/// Twice the area inside of a border, as a direction.
fn area(l: &[DVec3]) -> DVec3 {
    let Some(&o) = l.first() else {
        return DVec3::ZERO;
    };
    l.windows(2).map(|w| (w[0] - o).cross(w[1] - o)).sum()
}

/// Without the first point again.
pub(crate) fn open(mut l: Vec<DVec3>) -> Vec<DVec3> {
    l.dedup_by(|a, b| a.distance_squared(*b) < 1e-18);
    while l.len() > 1 && l[0].distance_squared(l[l.len() - 1]) < 1e-18 {
        l.pop();
    }
    l
}

impl Ctx<'_> {
    fn tolerance(&self) -> f64 {
        CIRCLE_TOLERANCE_M / self.unit.max(1e-12)
    }

    fn is_true(&self, idx: u32, name: &str) -> bool {
        self.attr(idx, name) == Some(Value::Enum("T".into()))
    }

    /// Adds the triangles of a surface. `false`: this is none.
    pub(crate) fn loose(&self, idx: u32, xf: &DMat4, mesh: &mut Mesh, uns: &mut Vec<u16>) -> bool {
        let known = match self.tn(idx) {
            "IFCSURFACEOFLINEAREXTRUSION"
            | "IFCSURFACEOFREVOLUTION"
            | "IFCBSPLINESURFACEWITHKNOTS"
            | "IFCRATIONALBSPLINESURFACEWITHKNOTS"
            | "IFCSPHERICALSURFACE"
            | "IFCTOROIDALSURFACE" => self.whole(idx, xf, mesh, uns),
            "IFCRECTANGULARTRIMMEDSURFACE" => self.trimmed_surface(idx, xf, mesh, uns),
            "IFCCURVEBOUNDEDPLANE" | "IFCCURVEBOUNDEDSURFACE" => self.bounded(idx, xf, mesh, uns),
            "IFCSECTIONEDSURFACE" => return self.sectioned_surface(idx, xf, mesh, uns),
            _ => return false,
        };
        if known.is_none() {
            uns.push(self.m.recs[idx as usize].ty);
        }
        true
    }

    fn patch(&self, s: &Surface, lo: DVec2, hi: DVec2, mesh: &mut Mesh) {
        let (points, indices) = s.patch(lo, hi, self.tolerance());
        let base = mesh.positions.len() as u32;
        mesh.positions.extend(points);
        mesh.indices.extend(indices.iter().map(|i| i + base));
    }

    /// How far an extruded surface goes.
    fn depth_of(&self, idx: u32) -> f64 {
        let depth = self.attr(idx, "Depth").and_then(|v| v.as_f64());
        depth.unwrap_or(1.0)
    }

    fn whole(&self, idx: u32, xf: &DMat4, mesh: &mut Mesh, uns: &mut Vec<u16>) -> Option<()> {
        let s = self.surface(idx, xf, &[], uns)?;
        let [lo, hi] = s.range(self.depth_of(idx))?;
        self.patch(&s, lo, hi, mesh);
        Some(())
    }

    fn base(&self, idx: u32, xf: &DMat4, uns: &mut Vec<u16>) -> Option<Base> {
        if self.tn(idx) == "IFCPLANE" {
            let own = self.named(idx, "Position").map(|p| self.axis2(p));
            return Some(Base {
                surface: None,
                place: *xf * own.unwrap_or_default(),
                ways: [Some((0.0, 1.0)); 2],
            });
        }
        let surface = self.surface(idx, xf, &[], uns)?;
        let (same, angle) = (Some((0.0, 1.0)), Some((0.0, self.angle_scale)));
        let curve = || {
            let c = self.named(self.named(idx, "SweptCurve")?, "Curve")?;
            self.numbering(c, surface.chain_len()?)
        };
        let ways = match self.tn(idx) {
            "IFCCYLINDRICALSURFACE" => [angle, same],
            "IFCSPHERICALSURFACE" | "IFCTOROIDALSURFACE" => [angle, angle],
            "IFCSURFACEOFLINEAREXTRUSION" => [curve(), Some((0.0, self.depth_of(idx)))],
            "IFCSURFACEOFREVOLUTION" => [angle, curve()],
            _ => [same, same],
        };
        Some(Base {
            surface: Some(surface),
            place: *xf,
            ways,
        })
    }

    /// From the parameter of a curve to the number of its point in a chain of `n` points: what to
    /// take away, and then times what.
    fn numbering(&self, c: u32, n: usize) -> Option<(f64, f64)> {
        let last = n as f64 - 1.0;
        match self.tn(c) {
            "IFCPOLYLINE" => Some((0.0, 1.0)),
            "IFCCIRCLE" | "IFCELLIPSE" => Some((0.0, self.angle_scale / TAU * last)),
            "IFCLINE" => {
                let size = self.attr(self.named(c, "Dir")?, "Magnitude");
                Some((0.0, size.and_then(|v| v.as_f64()).unwrap_or(1.0)))
            }
            "IFCTRIMMEDCURVE" => {
                let basis = self.named(c, "BasisCurve")?;
                let trim = |n: &str| match self.attr(c, n) {
                    Some(Value::List(l)) => l.iter().find_map(|v| match v {
                        Value::Typed(_, x) => x.as_f64(),
                        _ => None,
                    }),
                    _ => None,
                };
                let straight = matches!(self.tn(basis), "IFCLINE" | "IFCCIRCLE");
                let (a, mut b) = (trim("Trim1")?, trim("Trim2")?);
                if !straight || self.attr(c, "SenseAgreement") == Some(Value::Enum("F".into())) {
                    return None;
                }
                if self.tn(basis) == "IFCCIRCLE" && b <= a {
                    b += TAU / self.angle_scale;
                }
                (b != a).then(|| (a, last / (b - a)))
            }
            _ => None,
        }
    }

    /// A piece between two values of each parameter.
    fn trimmed_surface(
        &self,
        idx: u32,
        xf: &DMat4,
        mesh: &mut Mesh,
        uns: &mut Vec<u16>,
    ) -> Option<()> {
        let basis = self.named(idx, "BasisSurface")?;
        let base = self.base(basis, xf, uns)?;
        let value = |n: &str| self.attr(idx, n).and_then(|v| v.as_f64());
        let periods = base.surface.as_ref().map_or([None; 2], |s| s.periods());
        let all = base.surface.as_ref();
        let all = all.and_then(|s| s.range(self.depth_of(basis)));
        let (mut lo, mut hi) = (DVec2::ZERO, DVec2::ZERO);
        for (k, [from, to, sense]) in [["U1", "U2", "Usense"], ["V1", "V2", "Vsense"]]
            .into_iter()
            .enumerate()
        {
            let ends = (value(from)?, value(to)?);
            let ends = base.number(k, ends.0).zip(base.number(k, ends.1));
            let (mut a, mut b) = match ends {
                Some(e) => e,
                None => {
                    // All of it, and it is reported.
                    uns.push(self.m.recs[idx as usize].ty);
                    let [lo, hi] = all?;
                    (lo[k], hi[k])
                }
            };
            match periods[k] {
                Some(p) => {
                    if !self.is_true(idx, sense) {
                        std::mem::swap(&mut a, &mut b);
                    }
                    if b <= a {
                        b += ((a - b) / p).floor() * p + p;
                    }
                }
                None => (a, b) = (a.min(b), a.max(b)),
            }
            (lo[k], hi[k]) = (a, b);
        }
        if !lo.is_finite() || !hi.is_finite() || lo.cmpge(hi).any() {
            return None;
        }
        match &base.surface {
            Some(s) => self.patch(s, lo, hi, mesh),
            None => {
                let ring = [lo, DVec2::new(hi.x, lo.y), hi, DVec2::new(lo.x, hi.y)];
                let ring = ring.map(|p| base.place.transform_point3(p.extend(0.0)));
                mesh.add_face(&[ring.to_vec()]);
            }
        }
        Some(())
    }

    /// The points of a border on a surface. (On a plane, flat curves are in its coordinates.)
    fn border(
        &self,
        c: u32,
        base: &Base,
        xf: &DMat4,
        uns: &mut Vec<u16>,
        depth: u32,
    ) -> Option<Vec<DVec3>> {
        if depth > 8 {
            return None;
        }
        if self.tn(c) == "IFCPCURVE" {
            let flat = self.chain(self.named(c, "ReferenceCurve")?, uns);
            let mut out = Vec::new();
            let steps = if base.surface.is_some() { 24 } else { 1 };
            for w in flat.windows(2) {
                let some = (0..steps).map(|i| w[0].lerp(w[1], i as f64 / steps as f64));
                out.extend(some);
            }
            out.extend(flat.last());
            return out.iter().map(|p| base.at(p.truncate())).collect();
        }
        let composite = matches!(
            self.tn(c),
            "IFCCOMPOSITECURVEONSURFACE" | "IFCBOUNDARYCURVE" | "IFCOUTERBOUNDARYCURVE"
        );
        if composite {
            let mut out: Vec<DVec3> = Vec::new();
            for s in self.refs(self.attr(c, "Segments").as_ref()) {
                let parent = self.named(s, "ParentCurve")?;
                let mut part = self.border(parent, base, xf, uns, depth + 1)?;
                if self.attr(s, "SameSense") == Some(Value::Enum("F".into())) {
                    part.reverse();
                }
                out.extend(part);
            }
            return Some(out);
        }
        let points = self.chain(c, uns);
        Some(points.iter().map(|p| xf.transform_point3(*p)).collect())
    }

    /// A surface with a border and holes.
    fn bounded(&self, idx: u32, xf: &DMat4, mesh: &mut Mesh, uns: &mut Vec<u16>) -> Option<()> {
        let basis = self.named(idx, "BasisSurface")?;
        let base = self.base(basis, xf, uns)?;
        let flat = self.tn(idx) == "IFCCURVEBOUNDEDPLANE";
        let list = match flat {
            true => {
                let inner = self.refs(self.attr(idx, "InnerBoundaries").as_ref());
                let outer = self.named(idx, "OuterBoundary")?;
                std::iter::once(outer).chain(inner).collect()
            }
            false => self.refs(self.attr(idx, "Boundaries").as_ref()),
        };
        // Those of a bounded plane are drawn on it.
        let from = if flat { &base.place } else { xf };
        let mut loops = Vec::new();
        for c in list {
            let l = open(self.border(c, &base, from, uns, 0)?);
            if l.len() < 3 {
                return None;
            }
            loops.push(l);
        }
        if self.is_true(idx, "ImplicitOuter") {
            // The end of the surface itself is the outer border.
            let s = base.surface.as_ref()?;
            let [lo, hi] = s.range(self.depth_of(basis))?;
            if s.periods() != [None; 2] {
                return None;
            }
            loops.insert(0, open(s.rim(lo, hi, self.tolerance())));
        }
        let Some(s) = &base.surface else {
            // The largest one is the outer one.
            loops.sort_by(|a, b| area(b).length().total_cmp(&area(a).length()));
            mesh.add_face(&loops);
            return Some(());
        };
        let made = curved::face(s, &loops, true, self.tolerance())?;
        let first = mesh.positions.len() as u32;
        mesh.positions.extend(made.points);
        mesh.indices.extend(made.indices.iter().map(|i| i + first));
        made.complete.then_some(())
    }
}
