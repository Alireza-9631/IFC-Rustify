//! Elements that run into each other.
//!
//! Boxes around the elements give the pairs to look at. For each pair, the places where triangles
//! of one cross those of the other give the region to look at, and the directions that matter
//! (across the surfaces). Rays through the region tell how far the two are inside each other.
//! Things that only touch have a depth of (nearly) nothing.

use crate::geometry::Geometry;
use crate::measure::Index;
use glam::{DMat4, DVec2, DVec3};
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// A file, and where it is: from the coordinates of its geometry to metres.
pub struct File<'a> {
    pub geometry: &'a Geometry,
    pub index: &'a Index,
    pub place: DMat4,
}

/// Number of the file, and product in it.
pub type Elem = (u32, u32);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Clash {
    pub a: Elem,
    pub b: Elem,
    /// How far one is inside the other, in metres: the shortest way through what they share.
    /// NaN: their surfaces cross, but at least one is not a closed body.
    pub depth: f64,
    /// Middle of what they share, in metres.
    pub at: [f64; 3],
}

type Tri = [DVec3; 3];

#[derive(Clone, Copy, Debug)]
struct Aabb {
    lo: DVec3,
    hi: DVec3,
}

impl Aabb {
    const EMPTY: Aabb = Aabb {
        lo: DVec3::INFINITY,
        hi: DVec3::NEG_INFINITY,
    };

    fn of(points: impl IntoIterator<Item = DVec3>) -> Aabb {
        points.into_iter().fold(Aabb::EMPTY, |b, p| Aabb {
            lo: b.lo.min(p),
            hi: b.hi.max(p),
        })
    }

    fn join(self, o: Aabb) -> Aabb {
        Aabb {
            lo: self.lo.min(o.lo),
            hi: self.hi.max(o.hi),
        }
    }

    fn shared(self, o: Aabb) -> Aabb {
        Aabb {
            lo: self.lo.max(o.lo),
            hi: self.hi.min(o.hi),
        }
    }

    fn meets(&self, o: &Aabb) -> bool {
        self.lo.cmple(o.hi).all() && o.lo.cmple(self.hi).all()
    }

    fn size(&self) -> DVec3 {
        self.hi - self.lo
    }

    fn corners(&self) -> [DVec3; 8] {
        std::array::from_fn(|k| {
            let at = |i: usize| {
                if k >> i & 1 == 0 {
                    self.lo[i]
                } else {
                    self.hi[i]
                }
            };
            DVec3::new(at(0), at(1), at(2))
        })
    }
}

/// Boxes sorted into a tree.
struct Tree {
    boxes: Vec<(Aabb, u32)>,
    /// Box around each range that is halved again and again, in the order they are visited.
    nodes: Vec<Aabb>,
}

const LEAF: usize = 8;

impl Tree {
    fn new(mut boxes: Vec<(Aabb, u32)>) -> Tree {
        fn build(l: &mut [(Aabb, u32)], nodes: &mut Vec<Aabb>) {
            let all = l.iter().fold(Aabb::EMPTY, |b, x| b.join(x.0));
            nodes.push(all);
            if l.len() <= LEAF {
                return;
            }
            let mid = |b: &Aabb| b.lo + b.hi;
            let spread = Aabb::of(l.iter().map(|x| mid(&x.0))).size();
            let axis = (0..3)
                .max_by(|&i, &j| spread[i].total_cmp(&spread[j]))
                .unwrap();
            let half = l.len() / 2;
            l.select_nth_unstable_by(half, |x, y| mid(&x.0)[axis].total_cmp(&mid(&y.0)[axis]));
            let (left, right) = l.split_at_mut(half);
            build(left, nodes);
            build(right, nodes);
        }
        let mut nodes = Vec::new();
        build(&mut boxes, &mut nodes);
        Tree { boxes, nodes }
    }

    /// Ranges in a tree over `n` boxes.
    fn nodes_for(n: usize) -> usize {
        if n <= LEAF {
            1
        } else {
            1 + Tree::nodes_for(n / 2) + Tree::nodes_for(n - n / 2)
        }
    }

    fn query(&self, b: &Aabb, out: &mut Vec<u32>) {
        let mut stack = vec![(0usize, 0usize, self.boxes.len())];
        while let Some((node, from, to)) = stack.pop() {
            if !self.nodes[node].meets(b) {
                continue;
            }
            let n = to - from;
            if n <= LEAF {
                let hits = self.boxes[from..to].iter().filter(|x| x.0.meets(b));
                out.extend(hits.map(|x| x.1));
            } else {
                let half = from + n / 2;
                stack.push((node + 1, from, half));
                stack.push((node + 1 + Tree::nodes_for(n / 2), half, to));
            }
        }
    }
}

/// Where two sets of triangles cross.
#[derive(Default)]
struct Crossing {
    points: Vec<DVec3>,
    /// Directions across the crossing triangles, the most frequent first.
    normals: Vec<DVec3>,
}

/// Points kept of a crossing.
const POINTS: usize = 4000;
/// Directions tried besides X, Y and Z.
const NORMALS: usize = 6;

fn crossing(a: &[&Tri], b: &[&Tri]) -> Crossing {
    let axis = {
        let s = Aabb::of(a.iter().chain(b).flat_map(|t| t.iter().copied())).size();
        (0..3).max_by(|&i, &j| s[i].total_cmp(&s[j])).unwrap()
    };
    let range = |t: &Tri| {
        let v = t.map(|p| p[axis]);
        (v[0].min(v[1]).min(v[2]), v[0].max(v[1]).max(v[2]))
    };
    let mut sorted: Vec<(f64, f64, &Tri, Aabb)> = b
        .iter()
        .map(|t| {
            let r = range(t);
            (r.0, r.1, *t, Aabb::of(t.iter().copied()))
        })
        .collect();
    sorted.sort_by(|x, y| x.0.total_cmp(&y.0));
    let longest = sorted.iter().fold(0.0, |m: f64, x| m.max(x.1 - x.0));
    let mut points = Vec::new();
    let mut normals = Directions::default();
    for t in a {
        let (lo, hi) = range(t);
        let around = Aabb::of(t.iter().copied());
        let from = sorted.partition_point(|x| x.0 < lo - longest);
        for (_, _, u, box_u) in sorted[from..].iter().take_while(|x| x.0 <= hi) {
            if !around.meets(box_u) {
                continue;
            }
            let before = points.len();
            for (x, y) in [(*t, *u), (*u, *t)] {
                for k in 0..3 {
                    points.extend(pierce(x[k], x[(k + 1) % 3], y));
                }
            }
            if points.len() > before {
                normals.add(t, 1.0);
                normals.add(u, 1.0);
                if points.len() > POINTS {
                    // Every second one, so that the whole region stays covered.
                    let mut k = 0;
                    points.retain(|_| {
                        k += 1;
                        k % 2 == 0
                    });
                }
            }
        }
    }
    Crossing {
        points,
        normals: normals.best(),
    }
}

/// Counts the directions across triangles.
#[derive(Default)]
struct Directions(FxHashMap<[i32; 3], (f64, DVec3)>);

impl Directions {
    fn add(&mut self, t: &Tri, weight: f64) {
        let n = (t[1] - t[0]).cross(t[2] - t[0]).normalize_or_zero();
        // The same for both sides.
        let side = n.x + n.y * 1e-3 + n.z * 1e-6;
        let n = if side < 0.0 { -n } else { n };
        let key = (n * 200.0).round().as_ivec3().to_array();
        self.0.entry(key).or_insert((0.0, n)).0 += weight;
    }

    /// The most important ones besides X, Y and Z.
    fn best(self) -> Vec<DVec3> {
        let mut all: Vec<([i32; 3], (f64, DVec3))> = self.0.into_iter().collect();
        all.sort_by(|x, y| y.1 .0.total_cmp(&x.1 .0).then(x.0.cmp(&y.0)));
        let other = |n: &DVec3| n.length_squared() > 0.5 && n.abs().max_element() < 0.99999;
        all.into_iter()
            .map(|x| x.1 .1)
            .filter(other)
            .take(NORMALS)
            .collect()
    }
}

/// Where the line from `p` to `q` goes through a triangle.
fn pierce(p: DVec3, q: DVec3, t: &Tri) -> Option<DVec3> {
    let d = q - p;
    let (e1, e2) = (t[1] - t[0], t[2] - t[0]);
    let h = d.cross(e2);
    let det = e1.dot(h);
    if det.abs() <= 1e-12 * d.length() * e1.length() * e2.length() {
        return None;
    }
    let s = p - t[0];
    let u = s.dot(h) / det;
    let r = s.cross(e1);
    let v = d.dot(r) / det;
    let w = e2.dot(r) / det;
    let near = -1e-9..=1.0 + 1e-9;
    let hit = near.contains(&u) && v >= -1e-9 && u + v <= 1.0 + 1e-9 && near.contains(&w);
    hit.then(|| p + d * w)
}

/// What rays in one direction found.
#[derive(Default)]
struct Sample {
    /// The longest way through both.
    longest: f64,
    /// Ends of the ways through both.
    ends: Vec<DVec3>,
    /// Middle of the longest one.
    at: DVec3,
    /// Rays that went into a body and did not come out.
    open: usize,
    closed: usize,
}

/// Rays per side of the grid.
const GRID: usize = 14;

/// Sends rays along `dir` through the region of `points`.
fn sample(a: &[Tri], b: &[Tri], dir: DVec3, points: &[DVec3]) -> Sample {
    let (u, v) = dir.any_orthonormal_pair();
    let flat = |p: DVec3| DVec2::new(u.dot(p), v.dot(p));
    let (mut lo, mut hi) = (DVec2::INFINITY, DVec2::NEG_INFINITY);
    for &p in points {
        lo = lo.min(flat(p));
        hi = hi.max(flat(p));
    }
    // Triangles over the region, with the height of each corner along the ray.
    let over = |l: &[Tri]| -> Vec<([DVec2; 3], [f64; 3])> {
        l.iter()
            .map(|t| (t.map(flat), t.map(|p| dir.dot(p))))
            .filter(|(q, _)| {
                let a = q[0].min(q[1]).min(q[2]);
                let b = q[0].max(q[1]).max(q[2]);
                a.cmple(hi).all() && lo.cmple(b).all()
            })
            .collect()
    };
    let mut out = Sample::default();
    let (a, b) = (over(a), over(b));
    if a.is_empty() || b.is_empty() {
        return out;
    }
    // The ways of a ray through a body.
    let mut hits: Vec<(f64, i32)> = Vec::new();
    let mut ways = |l: &[([DVec2; 3], [f64; 3])], p: DVec2, open: &mut bool| {
        hits.clear();
        for (q, h) in l {
            let side = |i: usize, j: usize| (q[j] - q[i]).perp_dot(p - q[i]);
            let (x, y, z) = (side(1, 2), side(2, 0), side(0, 1));
            let up = x > 0.0 && y > 0.0 && z > 0.0;
            if up || (x < 0.0 && y < 0.0 && z < 0.0) {
                let height = (x * h[0] + y * h[1] + z * h[2]) / (x + y + z);
                hits.push((height, if up { 1 } else { -1 }));
            }
        }
        hits.sort_by(|x, y| x.0.total_cmp(&y.0));
        let mut found: Vec<(f64, f64)> = Vec::new();
        let (mut depth, mut from) = (0, 0.0);
        for &(h, s) in &hits {
            if depth == 0 {
                from = h;
            }
            depth += s;
            if depth == 0 {
                match found.last_mut() {
                    Some(f) if from - f.1 <= 0.0 => f.1 = h,
                    _ => found.push((from, h)),
                }
            }
        }
        if depth != 0 {
            *open = true;
            found.clear();
        }
        found
    };
    for i in 0..GRID {
        for j in 0..GRID {
            // (Not quite in the middle: many edges are exactly there.)
            let at = DVec2::new(i as f64 + 0.5123, j as f64 + 0.4871) / GRID as f64;
            let p = lo + (hi - lo) * at;
            let mut open = false;
            let wa = ways(&a, p, &mut open);
            let wb = ways(&b, p, &mut open);
            if open {
                out.open += 1;
                continue;
            }
            out.closed += !wa.is_empty() as usize + !wb.is_empty() as usize;
            for x in &wa {
                for y in &wb {
                    let (from, to) = (x.0.max(y.0), x.1.min(y.1));
                    if to <= from {
                        continue;
                    }
                    let point = |h: f64| u * p.x + v * p.y + dir * h;
                    out.ends.extend([point(from), point(to)]);
                    if to - from > out.longest {
                        out.longest = to - from;
                        out.at = point((from + to) * 0.5);
                    }
                }
            }
        }
    }
    out
}

/// How far two bodies are inside each other, and where. None: less than `tolerance`.
fn depth(a: &[Tri], b: &[Tri], shared: Aabb, tolerance: f64) -> Option<(f64, DVec3)> {
    // Slightly larger: faces on the edge of the box count.
    let room = DVec3::splat(1e-6 + shared.size().max_element().max(0.0) * 1e-6);
    let near = Aabb {
        lo: shared.lo - room,
        hi: shared.hi + room,
    };
    fn few(l: &[Tri], near: Aabb) -> Vec<&Tri> {
        l.iter()
            .filter(|t| Aabb::of(t.iter().copied()).meets(&near))
            .collect()
    }
    let (ta, tb) = (few(a, near), few(b, near));
    let c = if ta.is_empty() || tb.is_empty() {
        Crossing::default()
    } else {
        crossing(&ta, &tb)
    };
    let axes = [DVec3::X, DVec3::Y, DVec3::Z];
    let dirs: Vec<DVec3> = axes.into_iter().chain(c.normals).collect();
    let mut dirs = dirs;
    let run = |dirs: &[DVec3], points: &[DVec3]| -> Vec<Sample> {
        dirs.iter().map(|&d| sample(a, b, d, points)).collect()
    };
    let found = |s: &[Sample]| s.iter().any(|s| s.longest > tolerance);

    let mut first = Vec::new();
    let mut open = false;
    if !c.points.is_empty() {
        first = run(&dirs, &c.points);
        let rays = |f: fn(&Sample) -> usize| first.iter().map(f).sum::<usize>();
        open = rays(|s| s.open) > rays(|s| s.closed);
    }
    // Nothing crosses, or only along an edge: one may be inside the other, or the same.
    if !found(&first) && shared.size().min_element() > tolerance {
        let whole = run(&axes, &shared.corners());
        if found(&whole) {
            // Across the large faces of the simpler one.
            let mut faces = Directions::default();
            for t in if a.len() < b.len() { a } else { b } {
                faces.add(t, (t[1] - t[0]).cross(t[2] - t[0]).length());
            }
            dirs = axes.into_iter().chain(faces.best()).collect();
            first = run(&dirs, &shared.corners());
        }
    }
    if !found(&first) {
        let around = Aabb::of(c.points.iter().copied());
        let s = around.size();
        let mut sides = s.to_array();
        sides.sort_by(f64::total_cmp);
        return (open && sides[1] > tolerance).then(|| (f64::NAN, (around.lo + around.hi) * 0.5));
    }
    // Once more, only through what they share.
    let ends: Vec<DVec3> = first.iter().flat_map(|s| s.ends.iter().copied()).collect();
    let second = run(&dirs, &ends);
    first
        .iter()
        .zip(&second)
        .map(|(x, y)| if x.longest > y.longest { x } else { y })
        .min_by(|x, y| x.longest.total_cmp(&y.longest))
        .filter(|s| s.longest > tolerance)
        .map(|s| (s.longest, s.at))
}

/// Finds the elements of `a` that are more than `tolerance` (metres) inside elements of `b`,
/// deepest first. `skip`: pairs that don't count. None: `stop` was set.
pub fn find(
    files: &[File],
    a: &[Elem],
    b: &[Elem],
    skip: &(dyn Fn(Elem, Elem) -> bool + Sync),
    tolerance: f64,
    progress: &(dyn Fn(f32) + Sync),
    stop: &AtomicBool,
) -> Option<Vec<Clash>> {
    let tolerance = tolerance.max(1e-5);
    let around = |e: &Elem| -> Option<Aabb> {
        let f = &files[e.0 as usize];
        let b = f.geometry.product_bounds[e.1 as usize];
        if !b.iter().all(|x| x.is_finite()) {
            return None;
        }
        let v = |k: usize| DVec3::new(b[k] as f64, b[k + 1] as f64, b[k + 2] as f64);
        let own = Aabb { lo: v(0), hi: v(3) };
        let corners = own.corners().map(|p| f.place.transform_point3(p));
        Some(Aabb::of(corners))
    };
    let boxes = |l: &[Elem]| -> Vec<(Aabb, u32)> {
        (0..l.len() as u32)
            .into_par_iter()
            .filter_map(|k| Some((around(&l[k as usize])?, k)))
            .collect()
    };
    let (mut firsts, seconds) = (boxes(a), boxes(b));
    if firsts.is_empty() || seconds.is_empty() {
        return Some(Vec::new());
    }
    let both = {
        let in_a: rustc_hash::FxHashSet<Elem> = a.iter().copied().collect();
        let in_b: rustc_hash::FxHashSet<Elem> = b.iter().copied().collect();
        move |x: Elem, y: Elem| in_a.contains(&y) && in_b.contains(&x)
    };
    let box_of: FxHashMap<u32, Aabb> = seconds.iter().map(|x| (x.1, x.0)).collect();
    let tree = Tree::new(seconds);
    // The large ones, with the most partners, first.
    firsts.par_sort_by(|x, y| {
        let size = |b: &Aabb| b.size().max_element();
        size(&y.0).total_cmp(&size(&x.0))
    });
    let triangles = |e: Elem| -> Vec<Tri> {
        let f = &files[e.0 as usize];
        let mut out = Vec::new();
        f.index.triangles(f.geometry, e.1, &mut |t| {
            out.push(t.map(|p| f.place.transform_point3(p)))
        });
        // (Turned inside out by a mirrored file: both kinds of bodies work.)
        out
    };
    let done = AtomicUsize::new(0);
    let step = (firsts.len() / 100).max(1);
    let mut out: Vec<Clash> = firsts
        .par_iter()
        .with_max_len(1)
        .flat_map_iter(|(box_a, k)| {
            let mut found = Vec::new();
            if stop.load(Ordering::Relaxed) {
                return found;
            }
            let x = a[*k as usize];
            let mut near = Vec::new();
            tree.query(box_a, &mut near);
            near.retain(|&j| {
                let y = b[j as usize];
                let deep = box_a.shared(box_of[&j]).size().min_element() > tolerance;
                deep && x != y && !(both(x, y) && y < x) && !skip(x, y)
            });
            if !near.is_empty() {
                let ta = triangles(x);
                let check = |&j: &u32| {
                    if stop.load(Ordering::Relaxed) {
                        return None;
                    }
                    let y = b[j as usize];
                    let shared = box_a.shared(box_of[&j]);
                    let (depth, at) = depth(&ta, &triangles(y), shared, tolerance)?;
                    Some(Clash {
                        a: x,
                        b: y,
                        depth,
                        at: at.to_array(),
                    })
                };
                found = near.par_iter().filter_map(check).collect();
            }
            let n = done.fetch_add(1, Ordering::Relaxed);
            if n.is_multiple_of(step) {
                progress(n as f32 / firsts.len() as f32);
            }
            found
        })
        .collect();
    if stop.load(Ordering::Relaxed) {
        return None;
    }
    // (Unknown depths come last.)
    let order = |d: f64| if d.is_nan() { -1.0 } else { d };
    out.par_sort_by(|x, y| {
        let key = |c: &Clash| (c.a, c.b);
        order(y.depth)
            .total_cmp(&order(x.depth))
            .then_with(|| key(x).cmp(&key(y)))
    });
    progress(1.0);
    Some(out)
}

/// Saves clashes as a list (.xlsx or .csv). `origin`: added to their places, in metres.
pub fn save(
    clashes: &[Clash],
    models: &[&crate::Model],
    origin: [f64; 3],
    path: &std::path::Path,
) -> Result<(), String> {
    use crate::sheet::Item;
    let titles = [
        "Depth (mm)",
        "Class 1",
        "Name 1",
        "Tag 1",
        "Class 2",
        "Name 2",
        "Tag 2",
        "X (m)",
        "Y (m)",
        "Z (m)",
        "GlobalId 1",
        "GlobalId 2",
        "File 1",
        "File 2",
    ];
    let rows: Vec<Vec<Item>> = clashes
        .iter()
        .map(|c| {
            let of = |e: Elem| (models[e.0 as usize], e.1 as usize);
            let round = |v: f64, k: f64| (v * k).round() / k;
            let mut r = vec![Item::Number(round(c.depth * 1000.0, 100.0))];
            for (m, p) in [of(c.a), of(c.b)] {
                let p = &m.products[p];
                r.extend([m.class_name(p.class), &p.name, &p.tag].map(Item::from));
            }
            r.extend([0, 1, 2].map(|k| Item::Number(round(c.at[k] + origin[k], 10000.0))));
            r.extend([of(c.a), of(c.b)].map(|(m, p)| Item::from(&*m.products[p].guid)));
            r.extend([of(c.a), of(c.b)].map(|(m, _)| {
                let name = m.path.file_name().unwrap_or_default();
                Item::from(name.to_string_lossy().into_owned())
            }));
            r
        })
        .collect();
    crate::sheet::save_list(path, &titles, &rows)
}
