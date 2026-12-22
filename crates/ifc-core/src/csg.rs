//! Boolean operations on closed triangle meshes (difference, intersection, union) with a
//! BSP tree, after the classic csg.js algorithm. Used for IfcBooleanResult and openings.
//!
//! Trees are stored in an arena and walked without recursion, so deep trees can't overflow
//! the stack. Inputs are moved near the origin first for precision.

use glam::{DVec2, DVec3};
use rustc_hash::FxHashMap;

#[derive(Clone, Copy, Debug)]
struct Plane {
    n: DVec3,
    w: f64,
}

impl Plane {
    fn from_points(a: DVec3, b: DVec3, c: DVec3) -> Option<Plane> {
        let n = (b - a).cross(c - a);
        let len = n.length();
        if len.is_nan() || len <= 1e-30 || !len.is_finite() {
            return None;
        }
        let n = n / len;
        Some(Plane { n, w: n.dot(a) })
    }

    fn flip(&mut self) {
        self.n = -self.n;
        self.w = -self.w;
    }
}

#[derive(Clone, Debug)]
struct Poly {
    v: Vec<DVec3>,
    plane: Plane,
}

impl Poly {
    fn flip(&mut self) {
        self.v.reverse();
        self.plane.flip();
    }
}

const COPLANAR: u8 = 0;
const FRONT: u8 = 1;
const BACK: u8 = 2;
const SPANNING: u8 = 3;

/// Splits `p` by `plane` into the four output lists.
fn split(
    plane: &Plane,
    p: Poly,
    eps: f64,
    co_front: &mut Vec<Poly>,
    co_back: &mut Vec<Poly>,
    front: &mut Vec<Poly>,
    back: &mut Vec<Poly>,
) {
    let mut kind = 0u8;
    let mut types_buf = [0u8; 16];
    let mut types_vec = Vec::new();
    let types: &mut [u8] = if p.v.len() <= 16 {
        &mut types_buf[..p.v.len()]
    } else {
        types_vec.resize(p.v.len(), 0);
        &mut types_vec
    };
    for (slot, k) in types.iter_mut().zip(p.v.iter().map(|v| {
        let t = plane.n.dot(*v) - plane.w;
        let k = if t < -eps {
            BACK
        } else if t > eps {
            FRONT
        } else {
            COPLANAR
        };
        kind |= k;
        k
    })) {
        *slot = k;
    }
    match kind {
        COPLANAR => {
            if plane.n.dot(p.plane.n) > 0.0 {
                co_front.push(p)
            } else {
                co_back.push(p)
            }
        }
        FRONT => front.push(p),
        BACK => back.push(p),
        _ => {
            let n = p.v.len();
            let mut f = Vec::with_capacity(n + 1);
            let mut b = Vec::with_capacity(n + 1);
            for i in 0..n {
                let j = (i + 1) % n;
                let (ti, tj) = (types[i], types[j]);
                let (vi, vj) = (p.v[i], p.v[j]);
                if ti != BACK {
                    f.push(vi);
                }
                if ti != FRONT {
                    b.push(vi);
                }
                if (ti | tj) == SPANNING {
                    let t = (plane.w - plane.n.dot(vi)) / plane.n.dot(vj - vi);
                    let v = vi.lerp(vj, t);
                    f.push(v);
                    b.push(v);
                }
            }
            if f.len() >= 3 {
                front.push(Poly {
                    v: f,
                    plane: p.plane,
                });
            }
            if b.len() >= 3 {
                back.push(Poly {
                    v: b,
                    plane: p.plane,
                });
            }
        }
    }
}

#[derive(Default)]
struct Node {
    plane: Option<Plane>,
    front: Option<usize>,
    back: Option<usize>,
    polys: Vec<Poly>,
}

struct Bsp {
    nodes: Vec<Node>,
    eps: f64,
    /// Bounds of the solid (kept when inverted).
    lo: DVec3,
    hi: DVec3,
    /// True when solid and empty space are swapped.
    inverted: bool,
}

impl Bsp {
    fn new(polys: Vec<Poly>, eps: f64) -> Bsp {
        let mut lo = DVec3::splat(f64::INFINITY);
        let mut hi = DVec3::splat(f64::NEG_INFINITY);
        for p in &polys {
            for v in &p.v {
                lo = lo.min(*v);
                hi = hi.max(*v);
            }
        }
        let mut t = Bsp {
            nodes: vec![Node::default()],
            eps,
            lo: lo - DVec3::splat(eps * 10.0),
            hi: hi + DVec3::splat(eps * 10.0),
            inverted: false,
        };
        t.build(polys);
        t
    }

    fn build(&mut self, polys: Vec<Poly>) {
        let mut stack = vec![(0usize, polys)];
        while let Some((ni, ps)) = stack.pop() {
            if ps.is_empty() {
                continue;
            }
            let plane = *self.nodes[ni].plane.get_or_insert(ps[0].plane);
            let (mut cf, mut cb, mut f, mut b) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
            for p in ps {
                split(&plane, p, self.eps, &mut cf, &mut cb, &mut f, &mut b);
            }
            self.nodes[ni].polys.extend(cf);
            self.nodes[ni].polys.extend(cb);
            if !f.is_empty() {
                let c = self.child(ni, true);
                stack.push((c, f));
            }
            if !b.is_empty() {
                let c = self.child(ni, false);
                stack.push((c, b));
            }
        }
    }

    fn child(&mut self, ni: usize, front: bool) -> usize {
        let existing = if front {
            self.nodes[ni].front
        } else {
            self.nodes[ni].back
        };
        if let Some(c) = existing {
            return c;
        }
        let c = self.nodes.len();
        self.nodes.push(Node::default());
        if front {
            self.nodes[ni].front = Some(c);
        } else {
            self.nodes[ni].back = Some(c);
        }
        c
    }

    /// Solid becomes empty space and the other way round.
    fn invert(&mut self) {
        self.inverted = !self.inverted;
        for n in &mut self.nodes {
            for p in &mut n.polys {
                p.flip();
            }
            if let Some(pl) = &mut n.plane {
                pl.flip();
            }
            std::mem::swap(&mut n.front, &mut n.back);
        }
    }

    /// The parts of `polys` outside this solid.
    fn clip_polys(&self, polys: Vec<Poly>) -> Vec<Poly> {
        let mut out = Vec::new();
        let mut stack = vec![(0usize, polys)];
        while let Some((ni, ps)) = stack.pop() {
            let node = &self.nodes[ni];
            let Some(plane) = node.plane else {
                out.extend(ps);
                continue;
            };
            let (mut f, mut b) = (Vec::new(), Vec::new());
            let (mut cf, mut cb) = (Vec::new(), Vec::new());
            for p in ps {
                split(&plane, p, self.eps, &mut cf, &mut cb, &mut f, &mut b);
            }
            f.extend(cf);
            b.extend(cb);
            if !f.is_empty() {
                match node.front {
                    Some(c) => stack.push((c, f)),
                    None => out.extend(f),
                }
            }
            if !b.is_empty() {
                if let Some(c) = node.back {
                    stack.push((c, b));
                }
            }
        }
        out
    }

    /// Removes the parts of this tree's polygons that are inside `other`.
    /// Polygons away from `other`'s bounds are outside it, so they are kept as they are
    /// (or dropped, when `other` is inverted) without being split.
    fn clip_to(&mut self, other: &Bsp) {
        for i in 0..self.nodes.len() {
            let ps = std::mem::take(&mut self.nodes[i].polys);
            let (near, far): (Vec<Poly>, Vec<Poly>) = ps.into_iter().partition(|p| {
                let mut lo = DVec3::splat(f64::INFINITY);
                let mut hi = DVec3::splat(f64::NEG_INFINITY);
                for v in &p.v {
                    lo = lo.min(*v);
                    hi = hi.max(*v);
                }
                lo.cmple(other.hi).all() && other.lo.cmple(hi).all()
            });
            let mut kept = other.clip_polys(near);
            if !other.inverted {
                kept.extend(far);
            }
            self.nodes[i].polys = kept;
        }
    }

    fn all(&self) -> Vec<Poly> {
        self.nodes
            .iter()
            .flat_map(|n| n.polys.iter().cloned())
            .collect()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Op {
    Difference,
    Intersection,
    Union,
}

/// Triangles as (positions, indices).
pub type Tris = (Vec<DVec3>, Vec<u32>);

/// Most triangles per operand; larger inputs are left uncut (`None`).
pub const MAX_TRIANGLES: usize = 20_000;

/// `a op b` for closed meshes. None when an input is too large or empty.
pub fn boolean(a: &Tris, b: &Tris, op: Op) -> Option<Tris> {
    let (na, nb) = (a.1.len() / 3, b.1.len() / 3);
    if na == 0 || na > MAX_TRIANGLES || nb > MAX_TRIANGLES {
        return None;
    }
    if nb == 0 {
        return match op {
            Op::Intersection => Some((Vec::new(), Vec::new())),
            _ => Some(a.clone()),
        };
    }
    // Bounding boxes: nothing to cut when they don't overlap.
    let (alo, ahi) = bbox(&a.0);
    let (blo, bhi) = bbox(&b.0);
    let overlap = alo.cmple(bhi).all() && blo.cmple(ahi).all();
    if !overlap {
        return match op {
            Op::Difference => Some(a.clone()),
            Op::Intersection => Some((Vec::new(), Vec::new())),
            Op::Union => {
                let mut r = a.clone();
                let base = r.0.len() as u32;
                r.0.extend_from_slice(&b.0);
                r.1.extend(b.1.iter().map(|i| i + base));
                Some(r)
            }
        };
    }
    // Work near the origin, with a tolerance relative to the size.
    let center = (alo + ahi) * 0.5;
    let size = (ahi - alo)
        .max_element()
        .max((bhi - blo).max_element())
        .max(1e-9);
    let eps = size * 1e-9;
    let pa = polys(a, center, size);
    let pb = polys(b, center, size);
    let mut ta = Bsp::new(pa, eps);
    let mut tb = Bsp::new(pb, eps);
    match op {
        Op::Union => {
            ta.clip_to(&tb);
            tb.clip_to(&ta);
            tb.invert();
            tb.clip_to(&ta);
            tb.invert();
            ta.build(tb.all());
        }
        Op::Difference => {
            ta.invert();
            ta.clip_to(&tb);
            tb.clip_to(&ta);
            tb.invert();
            tb.clip_to(&ta);
            tb.invert();
            ta.build(tb.all());
            ta.invert();
        }
        Op::Intersection => {
            ta.invert();
            tb.clip_to(&ta);
            tb.invert();
            ta.clip_to(&tb);
            tb.clip_to(&ta);
            ta.build(tb.all());
            ta.invert();
        }
    }
    let (mut pos, idx) = merge_coplanar(ta.all(), size);
    for p in &mut pos {
        *p += center;
    }
    Some((pos, idx))
}

/// Triangulates the result. Cutting splits faces into many slivers, so the pieces lying in
/// one plane are merged back into whole polygons (with holes) and triangulated again.
/// Polygons grouped by plane (rounded).
fn by_plane(polys: Vec<Poly>, size: f64) -> Vec<Vec<Poly>> {
    let mut groups: FxHashMap<[i64; 4], usize> = FxHashMap::default();
    let mut out: Vec<Vec<Poly>> = Vec::new();
    let qn = 1e6;
    let qw = 1.0 / (size * 1e-6);
    for p in polys {
        let n = p.plane.n;
        let key = [
            (n.x * qn).round() as i64,
            (n.y * qn).round() as i64,
            (n.z * qn).round() as i64,
            (p.plane.w * qw).round() as i64,
        ];
        let g = *groups.entry(key).or_insert_with(|| {
            out.push(Vec::new());
            out.len() - 1
        });
        out[g].push(p);
    }
    out
}

fn merge_coplanar(polys: Vec<Poly>, size: f64) -> Tris {
    let groups = by_plane(polys, size);
    let mut pos: Vec<DVec3> = Vec::new();
    let mut idx: Vec<u32> = Vec::new();
    let fan = |p: &Poly, pos: &mut Vec<DVec3>, idx: &mut Vec<u32>| {
        let base = pos.len() as u32;
        pos.extend_from_slice(&p.v);
        for k in 1..p.v.len() as u32 - 1 {
            idx.extend_from_slice(&[base, base + k, base + k + 1]);
        }
    };
    for group in groups {
        if group.len() == 1 {
            fan(&group[0], &mut pos, &mut idx);
            continue;
        }
        let n = group[0].plane.n;
        let w = group[0].plane.w;
        let u = n.any_orthonormal_vector();
        let v = n.cross(u);
        let o = n * w;
        let before = idx.len();
        let pos_before = pos.len();
        if let Some(loops) = outline(&group, u, v, o, size) {
            for (outer, holes) in loops {
                // Convex without holes (most faces): a fan, no ear cutting needed.
                let m = outer.len();
                let convex = holes.is_empty()
                    && (0..m).all(|k| {
                        let (a, b, c) = (outer[k], outer[(k + 1) % m], outer[(k + 2) % m]);
                        (b - a).perp_dot(c - b) >= 0.0
                    });
                if convex {
                    let base = pos.len() as u32;
                    pos.extend(outer.iter().map(|q| o + u * q.x + v * q.y));
                    for k in 1..m as u32 - 1 {
                        idx.extend_from_slice(&[base, base + k, base + k + 1]);
                    }
                    continue;
                }
                let mut flat: Vec<f64> = Vec::new();
                let mut hole_at = Vec::new();
                for q in &outer {
                    flat.extend_from_slice(&[q.x, q.y]);
                }
                for h in &holes {
                    hole_at.push(flat.len() / 2);
                    for q in h {
                        flat.extend_from_slice(&[q.x, q.y]);
                    }
                }
                let Ok(tris) = earcutr::earcut(&flat, &hole_at, 2) else {
                    idx.truncate(before);
                    pos.truncate(pos_before);
                    break;
                };
                let base = pos.len() as u32;
                for q in flat.chunks_exact(2) {
                    pos.push(o + u * q[0] + v * q[1]);
                }
                for t in tris.chunks_exact(3) {
                    let (a, b, c) = (t[0] as u32, t[1] as u32, t[2] as u32);
                    let (pa, pb, pc) = (
                        pos[(base + a) as usize],
                        pos[(base + b) as usize],
                        pos[(base + c) as usize],
                    );
                    if (pb - pa).cross(pc - pa).dot(n) >= 0.0 {
                        idx.extend_from_slice(&[base + a, base + b, base + c]);
                    } else {
                        idx.extend_from_slice(&[base + a, base + c, base + b]);
                    }
                }
            }
            // Check: the merged faces must cover the same area as the pieces.
            let area = |tri: &[u32]| {
                let (a, b, c) = (
                    pos[tri[0] as usize],
                    pos[tri[1] as usize],
                    pos[tri[2] as usize],
                );
                (b - a).cross(c - a).length() * 0.5
            };
            let merged: f64 = idx[before..].chunks_exact(3).map(area).sum();
            let pieces: f64 = group
                .iter()
                .map(|p| {
                    (1..p.v.len() - 1)
                        .map(|k| (p.v[k] - p.v[0]).cross(p.v[k + 1] - p.v[0]).length() * 0.5)
                        .sum::<f64>()
                })
                .sum();
            if (merged - pieces).abs() > pieces * 1e-6 + size * size * 1e-12 {
                idx.truncate(before);
                pos.truncate(pos_before);
            }
        }
        if idx.len() == before {
            // Merging failed: keep the pieces.
            for p in &group {
                fan(p, &mut pos, &mut idx);
            }
        }
    }
    (pos, idx)
}

/// The outline of coplanar convex pieces that tile a region: edges shared by two pieces
/// cancel out (after splitting edges at T-junctions), the rest are chained into loops.
/// Returns outer loops (counter-clockwise in `u`,`v`) with their holes, or None when the
/// pieces don't form clean loops.
#[allow(clippy::type_complexity)]
fn outline(
    group: &[Poly],
    u: DVec3,
    v: DVec3,
    o: DVec3,
    size: f64,
) -> Option<Vec<(Vec<DVec2>, Vec<Vec<DVec2>>)>> {
    let q = size * 1e-7;
    let mut ids: FxHashMap<(i64, i64), u32> = FxHashMap::default();
    let mut pts: Vec<DVec2> = Vec::new();
    let mut edges: Vec<(u32, u32)> = Vec::new();
    for p in group {
        let ring: Vec<u32> =
            p.v.iter()
                .map(|x| {
                    let d = *x - o;
                    let pt = DVec2::new(d.dot(u), d.dot(v));
                    let key = ((pt.x / q).round() as i64, (pt.y / q).round() as i64);
                    *ids.entry(key).or_insert_with(|| {
                        pts.push(pt);
                        pts.len() as u32 - 1
                    })
                })
                .collect();
        for k in 0..ring.len() {
            let (a, b) = (ring[k], ring[(k + 1) % ring.len()]);
            if a != b {
                edges.push((a, b));
            }
        }
    }
    // Edges on the same line: add up their coverage along the line (+1 forwards, -1
    // backwards). Where pieces meet the sum is 0; what is left is the outline. This also
    // handles T-junctions and joins straight runs.
    let tol = q * 10.0;
    // Lines are keyed by their angle (folded to 0..pi, rounded) and offset. Every edge with
    // the same angle key uses the same direction, so signs and offsets agree.
    let aq = 1e-9;
    let turns = (std::f64::consts::PI / aq).round() as i64;
    // (angle key, offset key, position along the line, +1/-1, point).
    let mut ev: Vec<(i64, i64, f64, i32, u32)> = Vec::with_capacity(edges.len() * 2);
    for &(a, b) in &edges {
        let (pa, pb) = (pts[a as usize], pts[b as usize]);
        let d = pb - pa;
        if d.length() <= tol {
            continue;
        }
        let mut angle = d.y.atan2(d.x);
        if angle < 0.0 {
            angle += std::f64::consts::PI;
        }
        let k = ((angle / aq).round() as i64).rem_euclid(turns);
        let ka = k as f64 * aq;
        let dir = DVec2::new(ka.cos(), ka.sin());
        let sign = if d.dot(dir) > 0.0 { 1 } else { -1 };
        let off = ((dir.perp_dot(pa)) / q).round() as i64;
        // The lower end opens the edge's coverage (+1 forwards, -1 backwards).
        let (lo_id, hi_id) = if sign > 0 { (a, b) } else { (b, a) };
        ev.push((k, off, pts[lo_id as usize].dot(dir), sign, lo_id));
        ev.push((k, off, pts[hi_id as usize].dot(dir), -sign, hi_id));
    }
    ev.sort_unstable_by(|x, y| (x.0, x.1).cmp(&(y.0, y.1)).then(x.2.total_cmp(&y.2)));
    // Outline edges (from, to).
    let mut out_edges: Vec<(u32, u32)> = Vec::new();
    let mut k = 0;
    while k < ev.len() {
        let line = (ev[k].0, ev[k].1);
        let mut cover = 0i32;
        let mut seg_start: Option<(u32, i32)> = None;
        while k < ev.len() && (ev[k].0, ev[k].1) == line {
            let t = ev[k].2;
            let id = ev[k].4;
            let mut delta = 0;
            while k < ev.len() && (ev[k].0, ev[k].1) == line && ev[k].2 - t <= tol {
                delta += ev[k].3;
                k += 1;
            }
            let new_cover = cover + delta;
            if new_cover != cover {
                if let Some((s0, c)) = seg_start.take() {
                    if s0 != id {
                        match c {
                            1 => out_edges.push((s0, id)),
                            -1 => out_edges.push((id, s0)),
                            _ => return None,
                        }
                    }
                }
                if new_cover != 0 {
                    seg_start = Some((id, new_cover));
                }
                cover = new_cover;
            }
        }
        if cover != 0 {
            return None;
        }
    }
    // Chain into loops: edges sorted by start point, each used once.
    out_edges.sort_unstable();
    let mut used = vec![false; out_edges.len()];
    let first_from = |p: u32| out_edges.partition_point(|e| e.0 < p);
    let mut loops: Vec<Vec<DVec2>> = Vec::new();
    for e0 in 0..out_edges.len() {
        if used[e0] {
            continue;
        }
        used[e0] = true;
        let start = out_edges[e0].0;
        let mut ring = vec![start];
        let mut cur = out_edges[e0].1;
        while cur != start {
            ring.push(cur);
            if ring.len() > out_edges.len() + 1 {
                return None;
            }
            let mut i = first_from(cur);
            while i < out_edges.len() && out_edges[i].0 == cur && used[i] {
                i += 1;
            }
            if i >= out_edges.len() || out_edges[i].0 != cur {
                return None;
            }
            used[i] = true;
            cur = out_edges[i].1;
        }
        // Drop points in the middle of straight runs.
        let mut r: Vec<DVec2> = ring.iter().map(|&i| pts[i as usize]).collect();
        let mut changed = true;
        while changed && r.len() > 3 {
            changed = false;
            let mut k = 0;
            while k < r.len() && r.len() > 3 {
                let (a, b, c) = (r[(k + r.len() - 1) % r.len()], r[k], r[(k + 1) % r.len()]);
                let cross = (b - a).perp_dot(c - b);
                if cross.abs() <= tol * (c - a).length() && (b - a).dot(c - b) > 0.0 {
                    r.remove(k);
                    changed = true;
                } else {
                    k += 1;
                }
            }
        }
        if r.len() >= 3 {
            loops.push(r);
        }
    }
    let signed = |r: &[DVec2]| -> f64 {
        (0..r.len())
            .map(|i| r[i].perp_dot(r[(i + 1) % r.len()]))
            .sum::<f64>()
            * 0.5
    };
    let inside = |p: DVec2, r: &[DVec2]| -> bool {
        let mut c = false;
        let mut j = r.len() - 1;
        for i in 0..r.len() {
            let (a, b) = (r[i], r[j]);
            if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
                c = !c;
            }
            j = i;
        }
        c
    };
    let (outers, holes): (Vec<Vec<DVec2>>, Vec<Vec<DVec2>>) =
        loops.into_iter().partition(|r| signed(r) > 0.0);
    let mut out: Vec<(Vec<DVec2>, Vec<Vec<DVec2>>)> =
        outers.into_iter().map(|r| (r, Vec::new())).collect();
    for h in holes {
        // The smallest outer loop around the hole.
        let probe = h.iter().fold(DVec2::ZERO, |s, p| s + *p) / h.len() as f64;
        let probe = if out.iter().any(|(r, _)| inside(probe, r)) {
            probe
        } else {
            h[0]
        };
        let best = out
            .iter()
            .enumerate()
            .filter(|(_, (r, _))| inside(probe, r))
            .min_by(|a, b| signed(&a.1 .0).total_cmp(&signed(&b.1 .0)))
            .map(|(i, _)| i)?;
        out[best].1.push(h);
    }
    Some(out)
}

fn bbox(v: &[DVec3]) -> (DVec3, DVec3) {
    let mut lo = DVec3::splat(f64::INFINITY);
    let mut hi = DVec3::splat(f64::NEG_INFINITY);
    for p in v {
        lo = lo.min(*p);
        hi = hi.max(*p);
    }
    (lo, hi)
}

/// The input's triangles, with each flat face merged into one convex polygon where it can
/// be (fewer, larger polygons cut faster and split less).
fn polys(t: &Tris, center: DVec3, size: f64) -> Vec<Poly> {
    let tris = tri_polys(t, center);
    let mut out = Vec::with_capacity(tris.len());
    for group in by_plane(tris, size) {
        if group.len() > 1 {
            let n = group[0].plane.n;
            let u = n.any_orthonormal_vector();
            let v = n.cross(u);
            let o = n * group[0].plane.w;
            if let Some(loops) = outline(&group, u, v, o, size) {
                if let [(outer, holes)] = loops.as_slice() {
                    let m = outer.len();
                    let convex = holes.is_empty()
                        && (0..m).all(|k| {
                            let (a, b, c) = (outer[k], outer[(k + 1) % m], outer[(k + 2) % m]);
                            (b - a).perp_dot(c - b) >= 0.0
                        });
                    if convex {
                        let pts: Vec<DVec3> = outer.iter().map(|q| o + u * q.x + v * q.y).collect();
                        if let Some(plane) = Plane::from_points(pts[0], pts[1], pts[2]) {
                            if plane.n.dot(n) > 0.0 {
                                out.push(Poly {
                                    v: pts,
                                    plane: group[0].plane,
                                });
                                continue;
                            }
                        }
                    }
                }
            }
        }
        out.extend(group);
    }
    out
}

fn tri_polys(t: &Tris, center: DVec3) -> Vec<Poly> {
    t.1.chunks_exact(3)
        .filter_map(|c| {
            let v: Vec<DVec3> = c.iter().map(|&i| t.0[i as usize] - center).collect();
            let plane = Plane::from_points(v[0], v[1], v[2])?;
            Some(Poly { v, plane })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cube(lo: DVec3, hi: DVec3) -> Tris {
        let c = |i: usize| {
            DVec3::new(
                if i & 1 == 0 { lo.x } else { hi.x },
                if i & 2 == 0 { lo.y } else { hi.y },
                if i & 4 == 0 { lo.z } else { hi.z },
            )
        };
        let pos: Vec<DVec3> = (0..8).map(c).collect();
        // Outward-facing (counter-clockwise seen from outside).
        let quads = [
            [0, 2, 3, 1], // -z
            [4, 5, 7, 6], // +z
            [0, 1, 5, 4], // -y
            [2, 6, 7, 3], // +y
            [0, 4, 6, 2], // -x
            [1, 3, 7, 5], // +x
        ];
        let mut idx = Vec::new();
        for q in quads {
            idx.extend_from_slice(&[q[0], q[1], q[2], q[0], q[2], q[3]]);
        }
        (pos, idx)
    }

    /// Signed volume of a closed mesh.
    fn volume(t: &Tris) -> f64 {
        t.1.chunks_exact(3)
            .map(|c| {
                let (a, b, d) = (t.0[c[0] as usize], t.0[c[1] as usize], t.0[c[2] as usize]);
                a.dot(b.cross(d)) / 6.0
            })
            .sum()
    }

    #[test]
    fn cube_volumes() {
        let a = cube(DVec3::ZERO, DVec3::splat(2.0));
        assert!((volume(&a) - 8.0).abs() < 1e-9);
        let b = cube(DVec3::splat(1.0), DVec3::splat(3.0));
        let d = boolean(&a, &b, Op::Difference).unwrap();
        assert!((volume(&d) - 7.0).abs() < 1e-6, "{}", volume(&d));
        let i = boolean(&a, &b, Op::Intersection).unwrap();
        assert!((volume(&i) - 1.0).abs() < 1e-6, "{}", volume(&i));
        let u = boolean(&a, &b, Op::Union).unwrap();
        assert!((volume(&u) - 15.0).abs() < 1e-6, "{}", volume(&u));
        // A hole right through (flush faces).
        let h = cube(DVec3::new(0.5, 0.5, -1.0), DVec3::new(1.5, 1.5, 3.0));
        let d = boolean(&a, &h, Op::Difference).unwrap();
        assert!((volume(&d) - 6.0).abs() < 1e-6, "{}", volume(&d));
        // Far apart: unchanged.
        let far = cube(DVec3::splat(10.0), DVec3::splat(11.0));
        assert_eq!(
            boolean(&a, &far, Op::Difference).unwrap().1.len(),
            a.1.len()
        );
    }

    #[test]
    fn precision_far_from_origin() {
        let o = DVec3::new(6.0e6, 1.2e7, 1.2e5);
        let a = cube(o, o + DVec3::splat(2.0));
        let b = cube(o + DVec3::splat(1.0), o + DVec3::splat(3.0));
        let d = boolean(&a, &b, Op::Difference).unwrap();
        let moved: Tris = (d.0.iter().map(|p| *p - o).collect(), d.1.clone());
        assert!((volume(&moved) - 7.0).abs() < 1e-4, "{}", volume(&moved));
    }
}

#[cfg(test)]
mod plate_tests {
    use super::*;

    /// A plate with a 16-sided hole: right volume, and the pieces the cut leaves are merged
    /// back into whole faces (few triangles).
    #[test]
    fn plate_minus_cylinder() {
        // 200 x 100 x 10 plate.
        let mut a: Tris = (Vec::new(), Vec::new());
        let quad = |pos: &mut Vec<DVec3>, idx: &mut Vec<u32>, q: [DVec3; 4]| {
            let b = pos.len() as u32;
            pos.extend_from_slice(&q);
            idx.extend_from_slice(&[b, b + 1, b + 2, b, b + 2, b + 3]);
        };
        let (x0, x1, y0, y1, z0, z1) = (-100.0, 100.0, -50.0, 50.0, 0.0, 10.0);
        let p = |x, y, z| DVec3::new(x, y, z);
        quad(
            &mut a.0,
            &mut a.1,
            [p(x0, y0, z0), p(x0, y1, z0), p(x1, y1, z0), p(x1, y0, z0)],
        );
        quad(
            &mut a.0,
            &mut a.1,
            [p(x0, y0, z1), p(x1, y0, z1), p(x1, y1, z1), p(x0, y1, z1)],
        );
        quad(
            &mut a.0,
            &mut a.1,
            [p(x0, y0, z0), p(x1, y0, z0), p(x1, y0, z1), p(x0, y0, z1)],
        );
        quad(
            &mut a.0,
            &mut a.1,
            [p(x1, y0, z0), p(x1, y1, z0), p(x1, y1, z1), p(x1, y0, z1)],
        );
        quad(
            &mut a.0,
            &mut a.1,
            [p(x1, y1, z0), p(x0, y1, z0), p(x0, y1, z1), p(x1, y1, z1)],
        );
        quad(
            &mut a.0,
            &mut a.1,
            [p(x0, y1, z0), p(x0, y0, z0), p(x0, y0, z1), p(x0, y1, z1)],
        );
        let mut b: Tris = (Vec::new(), Vec::new());
        let n = 16;
        let ring = |z: f64| -> Vec<DVec3> {
            (0..n)
                .map(|i| {
                    let t = std::f64::consts::TAU * i as f64 / n as f64;
                    DVec3::new(50.0 + 11.0 * t.cos(), 11.0 * t.sin(), z)
                })
                .collect()
        };
        let (lo, hi) = (ring(-5.0), ring(15.0));
        for i in 0..n {
            let j = (i + 1) % n;
            quad(&mut b.0, &mut b.1, [lo[i], lo[j], hi[j], hi[i]]);
        }
        for i in 1..n - 1 {
            let base = b.0.len() as u32;
            b.0.extend_from_slice(&[hi[0], hi[i], hi[i + 1], lo[0], lo[i + 1], lo[i]]);
            b.1.extend_from_slice(&[base, base + 1, base + 2, base + 3, base + 4, base + 5]);
        }
        let r = boolean(&a, &b, Op::Difference).unwrap();
        let hole = 0.5 * n as f64 * 11.0 * 11.0 * (std::f64::consts::TAU / n as f64).sin();
        let want = 200.0 * 100.0 * 10.0 - hole * 10.0;
        let vol: f64 =
            r.1.chunks_exact(3)
                .map(|t| {
                    let (p, q, s) = (r.0[t[0] as usize], r.0[t[1] as usize], r.0[t[2] as usize]);
                    p.dot(q.cross(s)) / 6.0
                })
                .sum();
        assert!((vol - want).abs() < 1e-6 * want, "{vol} vs {want}");
        // 6 box faces + 16 hole walls; top and bottom with the hole are ear cut.
        assert!(r.1.len() / 3 <= 90, "{} triangles", r.1.len() / 3);
    }
}
