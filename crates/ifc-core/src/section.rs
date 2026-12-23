//! Cutting the 3D geometry with a plane: the filled cut surface and outline of every element
//! the plane goes through, and finding the surface point under a ray.

use crate::geometry::{Geometry, MeshF};
use glam::{DVec2, DVec3};
use rayon::prelude::*;
use rustc_hash::FxHashMap;

/// Where the plane cuts one element.
#[derive(Debug, Default, Clone)]
pub struct Cut {
    /// Product index.
    pub product: u32,
    /// Points on the plane, in the coordinates of the geometry.
    pub points: Vec<[f32; 3]>,
    /// Triangles that fill the cut surface. Empty where the element's surface is not closed.
    pub triangles: Vec<u32>,
    /// Outline: pairs of points.
    pub lines: Vec<[u32; 2]>,
    /// Area of the filled surface.
    pub area: f64,
}

/// Two axes (u, v) in the plane, with u × v = n.
fn axes(n: DVec3) -> (DVec3, DVec3) {
    let a = if n.z.abs() < 0.9 { DVec3::Z } else { DVec3::X };
    let u = a.cross(n).normalize();
    (u, n.cross(u))
}

fn vertex(m: &MeshF, i: u32) -> DVec3 {
    glam::Vec3::from(m.positions[i as usize]).as_dvec3()
}

fn place(rows: &[[f32; 4]; 3], p: DVec3) -> DVec3 {
    let r = |k: usize| {
        let r = rows[k].map(|x| x as f64);
        r[0] * p.x + r[1] * p.y + r[2] * p.z + r[3]
    };
    DVec3::new(r(0), r(1), r(2))
}

/// Which side of the plane `normal · p = pos` a box is on: Some(true) entirely above (or
/// touching), Some(false) entirely below, None if the plane goes through it.
pub fn side(b: &[f32; 6], normal: [f64; 3], pos: f64) -> Option<bool> {
    let (mut lo, mut hi) = (0.0, 0.0);
    for k in 0..3 {
        let (a, c) = (normal[k] * b[k] as f64, normal[k] * b[k + 3] as f64);
        lo += a.min(c);
        hi += a.max(c);
    }
    if lo >= pos {
        Some(true)
    } else if hi < pos {
        Some(false)
    } else {
        None
    }
}

/// The parts of `g`, per product, that satisfy `keep`: (product, its own mesh, its instances).
fn by_product(g: &Geometry, keep: impl Fn(u32) -> bool + Sync) -> Vec<(u32, Vec<Part>)> {
    let mut parts: Vec<(u32, Part)> = g
        .inline
        .par_iter()
        .enumerate()
        .filter(|(_, (p, _))| keep(*p))
        .map(|(i, (p, _))| (*p, Part::Inline(i)))
        .collect();
    parts.par_extend(
        g.instances
            .par_iter()
            .enumerate()
            .filter(|(_, x)| keep(x.product))
            .map(|(i, x)| (x.product, Part::Instance(i))),
    );
    parts.par_sort_unstable();
    parts
        .chunk_by(|a, b| a.0 == b.0)
        .map(|c| (c[0].0, c.iter().map(|x| x.1).collect()))
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Inline(usize),
    Instance(usize),
}

/// Calls `f` with the corners of every triangle of a part.
fn triangles(g: &Geometry, part: Part, mut f: impl FnMut([DVec3; 3])) {
    match part {
        Part::Inline(i) => {
            let m = &g.inline[i].1;
            for t in m.indices.chunks_exact(3) {
                f([vertex(m, t[0]), vertex(m, t[1]), vertex(m, t[2])]);
            }
        }
        Part::Instance(i) => {
            let x = &g.instances[i];
            let m = &g.shared[x.shared as usize];
            let placed: Vec<DVec3> = (0..m.positions.len())
                .map(|i| place(&x.rows, vertex(m, i as u32)))
                .collect();
            // A mirrored copy has its triangles the wrong way round.
            let r = &x.rows;
            let row = |k: usize| glam::Vec3::new(r[k][0], r[k][1], r[k][2]);
            let mirrored = row(0).cross(row(1)).dot(row(2)) < 0.0;
            for t in m.indices.chunks_exact(3) {
                let [a, b, c] = [t[0], t[1], t[2]].map(|i| placed[i as usize]);
                f(if mirrored { [a, c, b] } else { [a, b, c] });
            }
        }
    }
}

/// All triangles of a geometry.
pub(crate) fn all_triangles(g: &Geometry) -> Vec<[DVec3; 3]> {
    let mut out = Vec::new();
    for (_, parts) in by_product(g, |_| true) {
        for part in parts {
            triangles(g, part, |t| out.push(t));
        }
    }
    out
}

/// Cuts all elements with the plane `normal · p = pos` (`normal` has length 1).
pub fn cut(g: &Geometry, normal: [f64; 3], pos: f64) -> Vec<Cut> {
    cut_some(g, normal, pos, |_| true)
}

/// Cuts one element.
pub fn cut_one(g: &Geometry, product: u32, normal: [f64; 3], pos: f64) -> Option<Cut> {
    cut_some(g, normal, pos, |p| p == product).pop()
}

fn cut_some(
    g: &Geometry,
    normal: [f64; 3],
    pos: f64,
    wanted: impl Fn(u32) -> bool + Sync,
) -> Vec<Cut> {
    let n = DVec3::from(normal);
    let (u, v) = axes(n);
    // Closer points are the same point: a little above the rounding of the coordinates.
    let tol = tolerance(g);
    // Cut a hair lower, so that a face in the plane is entirely above it whatever its rounding.
    let level = pos - 2.0 * tol;
    let products = by_product(g, |p| {
        let b = &g.product_bounds[p as usize];
        wanted(p) && !b[0].is_nan() && side(b, normal, level).is_none()
    });
    products
        .into_par_iter()
        .filter_map(|(product, parts)| {
            let mut w = Welder::new(tol);
            let mut segs: Vec<[u32; 2]> = Vec::new();
            for part in parts {
                triangles(g, part, |t| {
                    let d = t.map(|p| n.dot(p) - level);
                    let up = d.map(|x| x >= 0.0);
                    if up[0] == up[1] && up[1] == up[2] {
                        return;
                    }
                    let mut ends = [DVec3::ZERO; 2];
                    let mut k = 0;
                    for (i, j) in [(0, 1), (1, 2), (2, 0)] {
                        if up[i] != up[j] {
                            ends[k] = t[i] + (t[j] - t[i]) * (d[i] / (d[i] - d[j]));
                            k += 1;
                        }
                    }
                    // Material on the left, seen from above the plane.
                    let along = n.cross((t[1] - t[0]).cross(t[2] - t[0]));
                    if (ends[1] - ends[0]).dot(along) < 0.0 {
                        ends.swap(0, 1);
                    }
                    let [a, b] = ends.map(|p| w.point(DVec2::new(u.dot(p), v.dot(p))));
                    if a != b {
                        segs.push([a, b]);
                    }
                });
            }
            let lines = cancel(segs);
            if lines.is_empty() {
                return None;
            }
            let (triangles, area) = fill(&w.points, &lines);
            Some(Cut {
                product,
                points: w
                    .points
                    .iter()
                    .map(|q| (n * pos + u * q.x + v * q.y).as_vec3().to_array())
                    .collect(),
                triangles,
                lines,
                area,
            })
        })
        .collect()
}

/// A little more than the rounding of the coordinates.
pub(crate) fn tolerance(g: &Geometry) -> f64 {
    let reach = g.bounds.iter().fold(0f32, |a, b| a.max(b.abs())) as f64;
    (reach * 1e-6).max(1e-9)
}

/// Gives nearby points the same number.
struct Welder {
    tol: f64,
    grid: FxHashMap<(i64, i64), Vec<u32>>,
    points: Vec<DVec2>,
}

impl Welder {
    fn new(tol: f64) -> Self {
        Welder {
            tol,
            grid: Default::default(),
            points: Vec::new(),
        }
    }

    fn point(&mut self, p: DVec2) -> u32 {
        let c = (p / (self.tol * 2.0)).floor();
        let (x, y) = (c.x as i64, c.y as i64);
        for i in x - 1..=x + 1 {
            for j in y - 1..=y + 1 {
                for &k in self.grid.get(&(i, j)).into_iter().flatten() {
                    if self.points[k as usize].distance_squared(p) <= self.tol * self.tol {
                        return k;
                    }
                }
            }
        }
        let k = self.points.len() as u32;
        self.points.push(p);
        self.grid.entry((x, y)).or_default().push(k);
        k
    }
}

/// Removes repeated segments, and pairs that run in opposite directions (two bodies of one
/// element that touch there).
fn cancel(mut segs: Vec<[u32; 2]>) -> Vec<[u32; 2]> {
    segs.sort_unstable();
    segs.dedup();
    let has = |s: [u32; 2]| segs.binary_search(&s).is_ok();
    segs.iter()
        .copied()
        .filter(|&[a, b]| !has([b, a]))
        .collect()
}

/// Closed loops made of the segments. The flag is false if some segment had to be taken
/// against its direction.
fn loops(points: usize, segs: &[[u32; 2]]) -> (Vec<Vec<u32>>, bool) {
    let mut at: Vec<Vec<u32>> = vec![Vec::new(); points];
    for (k, s) in segs.iter().enumerate() {
        at[s[0] as usize].push(k as u32);
        at[s[1] as usize].push(k as u32);
    }
    let mut used = vec![false; segs.len()];
    let mut place = vec![u32::MAX; points];
    let mut directed = true;
    let mut out = Vec::new();
    for first in 0..segs.len() {
        if used[first] {
            continue;
        }
        let mut path = vec![segs[first][0]];
        // Whether each step of the path went against its segment.
        let mut against = vec![false];
        place[path[0] as usize] = 0;
        while let Some(&p) = path.last() {
            let free = |fwd: bool| {
                at[p as usize]
                    .iter()
                    .copied()
                    .find(|&k| !used[k as usize] && (segs[k as usize][0] == p) == fwd)
            };
            let Some((k, back)) = free(true)
                .map(|k| (k, false))
                .or_else(|| free(false).map(|k| (k, true)))
            else {
                // Dead end: the surface is open here.
                place[p as usize] = u32::MAX;
                path.pop();
                against.pop();
                continue;
            };
            used[k as usize] = true;
            let q = segs[k as usize][!back as usize];
            let i = place[q as usize];
            if i == u32::MAX {
                place[q as usize] = path.len() as u32;
                path.push(q);
                against.push(back);
                continue;
            }
            // Back at a point of the path: that part is a loop.
            let i = i as usize;
            let ring = path[i..].to_vec();
            directed &= !back && !against[i + 1..].iter().any(|&x| x);
            for &x in &ring[1..] {
                place[x as usize] = u32::MAX;
            }
            path.truncate(i + 1);
            against.truncate(i + 1);
            if ring.len() > 2 {
                out.push(ring);
            }
        }
    }
    (out, directed)
}

fn ring_area(r: &[DVec2]) -> f64 {
    (0..r.len())
        .map(|i| (r[i] - r[0]).perp_dot(r[(i + 1) % r.len()] - r[0]))
        .sum::<f64>()
        * 0.5
}

fn inside(p: DVec2, r: &[DVec2]) -> bool {
    let mut c = false;
    for i in 0..r.len() {
        let (a, b) = (r[i], r[(i + 1) % r.len()]);
        if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
            c = !c;
        }
    }
    c
}

struct Ring {
    ids: Vec<u32>,
    pts: Vec<DVec2>,
    area: f64,
    lo: DVec2,
    hi: DVec2,
}

impl Ring {
    fn contains(&self, o: &Ring) -> bool {
        self.lo.cmple(o.lo).all()
            && self.hi.cmpge(o.hi).all()
            && inside((o.pts[0] + o.pts[1]) * 0.5, &self.pts)
    }
}

/// Triangles that fill the outline, and their area.
fn fill(points: &[DVec2], segs: &[[u32; 2]]) -> (Vec<u32>, f64) {
    let (found, directed) = loops(points.len(), segs);
    let mut rings: Vec<Ring> = found
        .into_iter()
        .map(|ids| {
            let pts: Vec<DVec2> = ids.iter().map(|&i| points[i as usize]).collect();
            Ring {
                area: ring_area(&pts),
                lo: pts.iter().copied().fold(DVec2::INFINITY, DVec2::min),
                hi: pts.iter().copied().fold(DVec2::NEG_INFINITY, DVec2::max),
                ids,
                pts,
            }
        })
        .filter(|r| r.area != 0.0)
        .collect();
    rings.sort_by(|a, b| b.area.abs().total_cmp(&a.area.abs()));
    let Some(big) = rings.first() else {
        return (Vec::new(), 0.0);
    };
    // Outlines run counter-clockwise and holes clockwise (all reversed if the element is inside
    // out). If the triangles disagree, every second nesting level is a hole.
    let sign = big.area.signum();
    let hole: Vec<bool> = if directed {
        rings.iter().map(|r| r.area * sign < 0.0).collect()
    } else {
        (0..rings.len())
            .map(|i| rings[..i].iter().filter(|o| o.contains(&rings[i])).count() % 2 == 1)
            .collect()
    };
    let mut holes: Vec<Vec<usize>> = vec![Vec::new(); rings.len()];
    for i in (0..rings.len()).filter(|&i| hole[i]) {
        // The smallest outline around it.
        if let Some(o) = (0..i)
            .rev()
            .find(|&o| !hole[o] && rings[o].contains(&rings[i]))
        {
            holes[o].push(i);
        }
    }
    let mut out = Vec::new();
    let mut area = 0.0;
    for i in (0..rings.len()).filter(|&i| !hole[i]) {
        let mut flat = Vec::new();
        let mut ids = Vec::new();
        let mut starts = Vec::new();
        for &k in std::iter::once(&i).chain(&holes[i]) {
            if !ids.is_empty() {
                starts.push(ids.len());
            }
            ids.extend_from_slice(&rings[k].ids);
            flat.extend(rings[k].pts.iter().flat_map(|p| [p.x, p.y]));
            area += if k == i { 1.0 } else { -1.0 } * rings[k].area.abs();
        }
        let tris = earcutr::earcut(&flat, &starts, 2).unwrap_or_default();
        out.extend(tris.into_iter().map(|t| ids[t]));
    }
    (out, area)
}

/// The nearest point of an element on a ray, among those `keep` accepts, with the direction the
/// surface faces there (towards the start of the ray).
pub fn raycast(
    g: &Geometry,
    product: u32,
    from: [f64; 3],
    dir: [f64; 3],
    keep: impl Fn([f64; 3]) -> bool,
) -> Option<([f64; 3], [f64; 3])> {
    let (o, d) = (DVec3::from(from), DVec3::from(dir));
    let mut best: Option<(f64, DVec3)> = None;
    for (_, parts) in by_product(g, |p| p == product) {
        for part in parts {
            triangles(g, part, |[a, b, c]| {
                let (e1, e2) = (b - a, c - a);
                let q = d.cross(e2);
                let det = e1.dot(q);
                if det == 0.0 {
                    return;
                }
                let s = o - a;
                let u = s.dot(q) / det;
                let r = s.cross(e1);
                let v = d.dot(r) / det;
                let t = e2.dot(r) / det;
                if u < 0.0 || v < 0.0 || u + v > 1.0 || t <= 0.0 {
                    return;
                }
                if best.is_none_or(|(x, _)| t < x) && keep((o + d * t).to_array()) {
                    best = Some((t, e1.cross(e2)));
                }
            });
        }
    }
    let (t, n) = best?;
    let n = n.try_normalize()?;
    let n = if n.dot(d) > 0.0 { -n } else { n };
    Some(((o + d * t).to_array(), n.to_array()))
}

/// Where a ray meets the filled surface of a cut.
pub fn hit_cut(c: &Cut, normal: [f64; 3], from: [f64; 3], dir: [f64; 3]) -> Option<[f64; 3]> {
    let (n, o, d) = (DVec3::from(normal), DVec3::from(from), DVec3::from(dir));
    let at = |i: u32| glam::Vec3::from(c.points[i as usize]).as_dvec3();
    let t = n.dot(at(*c.triangles.first()?) - o) / n.dot(d);
    if !t.is_finite() || t <= 0.0 {
        return None;
    }
    let p = o + d * t;
    let (u, v) = axes(n);
    let flat = |q: DVec3| DVec2::new(u.dot(q), v.dot(q));
    c.triangles
        .chunks_exact(3)
        .any(|t| inside(flat(p), &[flat(at(t[0])), flat(at(t[1])), flat(at(t[2]))]))
        .then(|| p.to_array())
}

pub type Edge = [[f64; 3]; 2];

/// Splits sides of triangles where other ones end on them. Where a body was cut, a long side can
/// lie along several short ones; afterwards they have the same ends.
pub(crate) fn split<T: Copy>(
    points: &[DVec3],
    sides: Vec<((u32, u32), T)>,
    tol: f64,
) -> Vec<((u32, u32), T)> {
    let mut ends: Vec<u32> = sides.iter().flat_map(|((a, b), _)| [*a, *b]).collect();
    ends.sort_unstable();
    ends.dedup();
    let at = |i: u32| points[i as usize];
    ends.sort_by(|a, b| at(*a).x.total_cmp(&at(*b).x));
    let mut out = Vec::with_capacity(sides.len());
    for ((a, b), what) in sides {
        let (p, q) = (at(a), at(b));
        let along = q - p;
        let from = ends.partition_point(|i| at(*i).x < p.x.min(q.x) - tol);
        let mut on: Vec<(f64, u32)> = ends[from..]
            .iter()
            .take_while(|i| at(**i).x <= p.x.max(q.x) + tol)
            .filter(|i| **i != a && **i != b)
            .filter_map(|&i| {
                let t = (at(i) - p).dot(along) / along.length_squared();
                let on = (0.0..1.0).contains(&t) && (p + along * t).distance(at(i)) < tol;
                on.then_some((t, i))
            })
            .collect();
        on.sort_by(|x, y| x.0.total_cmp(&y.0));
        let mut last = a;
        for i in on.into_iter().map(|x| x.1).chain([b]) {
            out.push(((last.min(i), last.max(i)), what));
            last = i;
        }
    }
    out
}

/// The visible edges of an element: where its surface bends by more than 25 degrees, or ends.
/// The lines between the facets of a round surface are left out.
pub fn edges(g: &Geometry, product: u32) -> Vec<Edge> {
    let mut all = edges_seen(g, |p| p == product, None);
    all.pop().map_or(Vec::new(), |e| e.1)
}

/// The same for all elements that satisfy `keep`. `view`: also the outlines of round surfaces, as
/// they are seen along this direction.
pub fn edges_seen(
    g: &Geometry,
    keep: impl Fn(u32) -> bool + Sync,
    view: Option<DVec3>,
) -> Vec<(u32, Vec<Edge>)> {
    let tol = tolerance(g) * 4.0;
    by_product(g, keep)
        .into_par_iter()
        .map(|(p, parts)| (p, part_edges(g, &parts, tol, view)))
        .collect()
}

fn part_edges(g: &Geometry, parts: &[Part], tol: f64, view: Option<DVec3>) -> Vec<Edge> {
    let key = |p: DVec3| (p / tol).round().as_i64vec3().to_array();
    // Two surfaces that go on into each other, without one of them turning away from the viewer.
    let smooth = |a: DVec3, b: DVec3| {
        a.dot(b) > 0.906 && view.is_none_or(|v| (a.dot(v) > 1e-5) == (b.dot(v) > 1e-5))
    };
    let mut ids: FxHashMap<[i64; 3], u32> = FxHashMap::default();
    let mut points: Vec<DVec3> = Vec::new();
    // Per edge: the direction the first triangle faces, whether the edge is smooth, and whether
    // it has only one triangle.
    let mut seen: FxHashMap<(u32, u32), (DVec3, bool, bool)> = FxHashMap::default();
    for part in parts {
        triangles(g, *part, |t| {
            let Some(n) = (t[1] - t[0]).cross(t[2] - t[0]).try_normalize() else {
                return;
            };
            let k = t.map(|p| {
                *ids.entry(key(p)).or_insert_with(|| {
                    points.push(p);
                    points.len() as u32 - 1
                })
            });
            for (a, b) in [(k[0], k[1]), (k[1], k[2]), (k[2], k[0])] {
                if a != b {
                    seen.entry((a.min(b), a.max(b)))
                        .and_modify(|e| (e.1, e.2) = (smooth(e.0, n), false))
                        .or_insert((n, false, true));
                }
            }
        });
    }
    let open: Vec<((u32, u32), DVec3)> = seen
        .iter()
        .filter(|(_, e)| e.2)
        .map(|(k, e)| (*k, e.0))
        .collect();
    let mut out: Vec<(u32, u32)> = seen
        .into_iter()
        .filter(|(_, (_, smooth, open))| !smooth && !open)
        .map(|(e, _)| e)
        .collect();
    let mut pieces: FxHashMap<(u32, u32), (DVec3, bool)> = FxHashMap::default();
    for (e, n) in split(&points, open, tol * 2.0) {
        pieces
            .entry(e)
            .and_modify(|p| p.1 = smooth(p.0, n))
            .or_insert((n, false));
    }
    out.extend(pieces.into_iter().filter(|(_, p)| !p.1).map(|(e, _)| e));
    out.sort_unstable();
    out.into_iter()
        .map(|(a, b)| [a, b].map(|i| points[i as usize].to_array()))
        .collect()
}

/// All triangles of the elements that satisfy `keep`, element by element.
pub(crate) fn each_triangle(
    g: &Geometry,
    keep: impl Fn(u32) -> bool + Sync,
    f: impl Fn(u32, [DVec3; 3]) + Sync,
) {
    by_product(g, keep).into_par_iter().for_each(|(p, parts)| {
        for part in parts {
            triangles(g, part, |t| f(p, t));
        }
    });
}

/// The outline of a cut as edges.
pub fn cut_edges(c: &Cut) -> Vec<Edge> {
    c.lines
        .iter()
        .map(|l| l.map(|i| c.points[i as usize].map(|x| x as f64)))
        .collect()
}

/// A place on an edge near the cursor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Snap {
    pub point: [f64; 3],
    pub corner: bool,
    /// Number of the edge (one of them at a corner).
    pub edge: usize,
    /// Distance to the cursor on the screen.
    pub distance: f64,
}

/// Corners within `reach` of `cursor` on the screen, and the nearest places on the edges there.
/// `project` gives the screen position of a point and its depth (None if behind the eye).
pub fn snaps(
    edges: &[Edge],
    cursor: [f64; 2],
    reach: f64,
    project: impl Fn([f64; 3]) -> Option<([f64; 2], f64)>,
) -> Vec<Snap> {
    let c = DVec2::from(cursor);
    let mut out = Vec::new();
    // Ends of edges near the cursor, with the direction the edge leaves in.
    let mut ends: Vec<(DVec3, DVec3, f64, usize)> = Vec::new();
    for (edge, e) in edges.iter().enumerate() {
        let (Some((a, wa)), Some((b, wb))) = (project(e[0]), project(e[1])) else {
            continue;
        };
        let (a, b) = (DVec2::from(a), DVec2::from(b));
        let ab = b - a;
        let s = if ab.length_squared() > 0.0 {
            ((c - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let distance = (a + ab * s).distance(c);
        if distance > reach {
            continue;
        }
        let [p, q] = e.map(DVec3::from);
        let Some(dir) = (q - p).try_normalize() else {
            continue;
        };
        for (end, dir, at) in [(p, dir, a), (q, -dir, b)] {
            if at.distance(c) <= reach {
                ends.push((end, dir, at.distance(c), edge));
            }
        }
        // The halfway point on the screen is not halfway in space.
        let t = (s / wb) / ((1.0 - s) / wa + s / wb);
        out.push(Snap {
            point: (p + (q - p) * t).to_array(),
            corner: false,
            edge,
            distance,
        });
    }
    // An edge can be drawn in pieces: a point where it goes straight on is not a corner.
    ends.sort_by(|a, b| {
        a.0.to_array()
            .partial_cmp(&b.0.to_array())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    for at in ends.chunk_by(|a, b| a.0 == b.0) {
        if at.len() == 1 || at.iter().any(|x| x.1.dot(at[0].1).abs() < 0.9986) {
            out.push(Snap {
                point: at[0].0.to_array(),
                corner: true,
                edge: at[0].3,
                distance: at[0].2,
            });
        }
    }
    out
}
