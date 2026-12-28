//! Drawings of the model as seen straight on: the cut surfaces of a section and the visible lines
//! behind it, written to scale as PDF or DXF.

use crate::dims::{self, Dim};
use crate::geometry::Geometry;
use crate::section;
use glam::{DMat3, DMat4, DVec2, DVec3};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// Everything above `normal · p = pos` is not shown.
#[derive(Clone, Copy, Debug)]
pub struct Plane {
    pub normal: DVec3,
    pub pos: f64,
}

/// One file to draw.
pub struct Source<'a> {
    pub geometry: &'a Geometry,
    /// From its coordinates to those of the drawing's planes.
    pub place: DMat4,
    pub show: &'a (dyn Fn(u32) -> bool + Sync),
    /// The kind of an element, for the layers.
    pub kind: &'a (dyn Fn(u32) -> String + Sync),
    /// The text for an element. The same text is written once for all with the same number.
    pub text: &'a (dyn Fn(u32) -> Option<(String, u64)> + Sync),
}

#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// Where to cut; the drawing looks against its normal.
    pub plane: Plane,
    /// Also the lines that can be seen behind the cut, up to this far.
    pub behind: Option<f64>,
    /// Metres per unit of the coordinates.
    pub unit: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Line {
    pub ends: [DVec2; 2],
    /// Number of the kind of element.
    pub kind: u16,
    /// Part of the outline of a cut surface.
    pub cut: bool,
}

#[derive(Clone, Debug)]
pub struct Text {
    pub at: DVec2,
    pub text: String,
    /// Size of what it belongs to, in square metres of the drawing.
    pub area: f64,
}

/// In metres, X to the right and Y up.
#[derive(Default, Debug)]
pub struct Drawing {
    pub kinds: Vec<String>,
    pub lines: Vec<Line>,
    /// Cut surfaces.
    pub fills: Vec<[DVec2; 3]>,
    pub texts: Vec<Text>,
    /// How many elements the plane cuts.
    pub cut: usize,
}

/// Right and up of a drawing that looks against this normal.
pub fn axes(n: DVec3) -> (DVec3, DVec3) {
    let right = if n.x.hypot(n.y) < 1e-6 {
        DVec3::X
    } else {
        DVec3::new(-n.y, n.x, 0.0).normalize()
    };
    (right, right.cross(-n))
}

/// Pixels of the picture that tells what is in front. More: finer, but slower.
const PIXELS: f64 = 14e6;
const FAR: u64 = u64::MAX;

/// What is in front at each place, seen against the normal.
struct Front {
    lo: DVec2,
    /// Size of a pixel.
    px: f64,
    size: [usize; 2],
    /// Depth (as the bits of an f32) and element.
    at: Vec<AtomicU64>,
}

impl Front {
    fn new(lo: DVec2, hi: DVec2) -> Front {
        let d = (hi - lo).max(DVec2::splat(1e-6));
        let px = (d.x * d.y / PIXELS).sqrt().max(d.max_element() / 12_000.0);
        let size = [d.x, d.y].map(|x| (x / px).ceil() as usize + 3);
        let lo = lo - DVec2::splat(px * 1.5);
        let at = (0..size[0] * size[1]).into_par_iter();
        let at = at.map(|_| AtomicU64::new(FAR)).collect();
        Front { lo, px, size, at }
    }

    fn pixel(&self, p: DVec2) -> DVec2 {
        (p - self.lo) / self.px
    }

    /// A triangle: two axes of the drawing, and the depth.
    fn fill(&self, t: [DVec3; 3], id: u32, keep: &impl Fn(DVec3) -> bool) {
        let q = t.map(|p| self.pixel(p.truncate()));
        let (lo, hi) = (q[0].min(q[1]).min(q[2]), q[0].max(q[1]).max(q[2]));
        let area = (q[1] - q[0]).perp_dot(q[2] - q[0]);
        if area.abs() < 1e-9 {
            return;
        }
        let range = |a: f64, b: f64, n: usize| {
            let from = (a - 0.5).ceil().max(0.0) as usize;
            from..((b - 0.5).floor() + 1.0).clamp(0.0, n as f64) as usize
        };
        for y in range(lo.y, hi.y, self.size[1]) {
            // The part of the row inside the triangle.
            let cy = y as f64 + 0.5;
            let (mut x0, mut x1) = (f64::MAX, f64::MIN);
            for i in 0..3 {
                let (a, b) = (q[i], q[(i + 1) % 3]);
                if (a.y <= cy) != (b.y <= cy) {
                    let x = a.x + (b.x - a.x) * (cy - a.y) / (b.y - a.y);
                    (x0, x1) = (x0.min(x), x1.max(x));
                }
            }
            if x0 > x1 {
                continue;
            }
            for x in range(x0, x1, self.size[0]) {
                let c = DVec2::new(x as f64 + 0.5, cy);
                let w1 = (c - q[0]).perp_dot(q[2] - q[0]) / area;
                let w2 = (q[1] - q[0]).perp_dot(c - q[0]) / area;
                let p = t[0] + (t[1] - t[0]) * w1 + (t[2] - t[0]) * w2;
                if keep(p) {
                    let depth = (p.z.max(0.0) as f32).to_bits() as u64;
                    self.at[y * self.size[0] + x]
                        .fetch_min(depth << 32 | id as u64, Ordering::Relaxed);
                }
            }
        }
    }

    /// Can a point be seen? Its surroundings count too: a line is where a surface ends.
    fn seen(&self, p: DVec3) -> bool {
        let q = self.pixel(p.truncate());
        let (x, y) = (q.x as usize, q.y as usize);
        let mut deepest = 0f32;
        for y in y.saturating_sub(1)..(y + 2).min(self.size[1]) {
            for x in x.saturating_sub(1)..(x + 2).min(self.size[0]) {
                let v = self.at[y * self.size[0] + x].load(Ordering::Relaxed);
                if v == FAR {
                    return true;
                }
                deepest = deepest.max(f32::from_bits((v >> 32) as u32));
            }
        }
        p.z <= deepest as f64 + self.px * 1.5
    }
}

/// The part of a line where all of `sides` are not negative.
fn clip(a: DVec3, b: DVec3, sides: &[&dyn Fn(DVec3) -> f64]) -> Option<[DVec3; 2]> {
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    for side in sides {
        let (da, db) = (side(a), side(b));
        if da < 0.0 && db < 0.0 {
            return None;
        }
        if da < 0.0 {
            t0 = t0.max(da / (da - db));
        } else if db < 0.0 {
            t1 = t1.min(da / (da - db));
        }
    }
    (t0 < t1).then(|| [a + (b - a) * t0, a + (b - a) * t1])
}

/// The part of a triangle where all of `sides` are not negative, as triangles.
fn clip_triangle(t: [DVec3; 3], sides: &[&dyn Fn(DVec3) -> f64]) -> Vec<[DVec3; 3]> {
    let mut shape = t.to_vec();
    for side in sides {
        let mut next = Vec::with_capacity(shape.len() + 1);
        for i in 0..shape.len() {
            let (a, b) = (shape[i], shape[(i + 1) % shape.len()]);
            let (da, db) = (side(a), side(b));
            if da >= 0.0 {
                next.push(a);
            }
            if (da >= 0.0) != (db >= 0.0) {
                next.push(a + (b - a) * (da / (da - db)));
            }
        }
        shape = next;
    }
    let fan = 2..shape.len().max(2);
    fan.map(|k| [shape[0], shape[k - 1], shape[k]]).collect()
}

/// Draws what is left when everything above the plane, and above `others`, is taken away.
pub fn draw(
    sources: &[Source],
    o: &Options,
    others: &[Plane],
    progress: &(dyn Fn(f32) + Sync),
) -> Drawing {
    let n = o.plane.normal.normalize();
    let (right, up) = axes(n);
    // To the drawing: right, up, and the depth behind the plane.
    let turn = DMat3::from_cols(right, up, -n).transpose();
    let flat = |s: &Source| {
        let shift = DMat4::from_translation(DVec3::new(0.0, 0.0, o.plane.pos));
        shift * DMat4::from_mat3(turn) * s.place
    };
    let others: Vec<Plane> = others
        .iter()
        .map(|p| {
            // In the drawing's axes: normal · q <= pos.
            let normal = turn * p.normal;
            Plane {
                normal,
                pos: p.pos + normal.z * o.plane.pos,
            }
        })
        .collect();
    let depth = o.behind.map(|d| d.max(0.0));
    let behind = move |p: DVec3| p.z;
    let within = move |p: DVec3| depth.unwrap_or(0.0) - p.z;
    let rest: Vec<Box<dyn Fn(DVec3) -> f64 + Sync>> = others
        .iter()
        .map(|p| {
            let p = *p;
            Box::new(move |q: DVec3| p.pos - p.normal.dot(q)) as Box<dyn Fn(DVec3) -> f64 + Sync>
        })
        .collect();
    let mut sides: Vec<&dyn Fn(DVec3) -> f64> = rest.iter().map(|b| &**b as _).collect();
    let mut out = Drawing::default();
    let mut kinds: FxHashMap<String, u16> = FxHashMap::default();
    let mut kind = |s: &Source, p: u32, names: &mut Vec<String>| -> u16 {
        *kinds.entry((s.kind)(p)).or_insert_with_key(|k| {
            names.push(k.clone());
            names.len() as u16 - 1
        })
    };

    // ----- the cut surfaces -----
    let mut first_id = Vec::new();
    let mut count = 0;
    for s in sources {
        first_id.push(count);
        count += s.geometry.product_bounds.len() as u32;
    }
    let mut surfaces: Vec<(u32, [DVec3; 3])> = Vec::new();
    for (k, s) in sources.iter().enumerate() {
        // The plane in the coordinates of the file.
        let m = DMat3::from_mat4(s.place);
        let turned = m.transpose() * n;
        let scale = turned.length();
        let normal = (turned / scale).to_array();
        let pos = (o.plane.pos - n.dot(s.place.w_axis.truncate())) / scale;
        let to = flat(s);
        for c in section::cut(s.geometry, normal, pos) {
            if !(s.show)(c.product) {
                continue;
            }
            let at = |i: u32| {
                let p = glam::Vec3::from(c.points[i as usize]).as_dvec3();
                let q = to.transform_point3(p);
                DVec3::new(q.x, q.y, 0.0)
            };
            let kind = kind(s, c.product, &mut out.kinds);
            let before = (out.lines.len(), surfaces.len());
            for l in &c.lines {
                if let Some([a, b]) = clip(at(l[0]), at(l[1]), &sides) {
                    out.lines.push(Line {
                        ends: [a.truncate(), b.truncate()],
                        kind,
                        cut: true,
                    });
                }
            }
            for t in c.triangles.chunks_exact(3) {
                let t = [at(t[0]), at(t[1]), at(t[2])];
                let parts = clip_triangle(t, &sides).into_iter();
                surfaces.extend(parts.map(|t| (first_id[k] + c.product, t)));
            }
            out.cut += (before != (out.lines.len(), surfaces.len())) as usize;
        }
    }
    progress(0.1);

    // ----- what is behind them -----
    let (mut lo, mut hi) = (DVec2::MAX, DVec2::MIN);
    let mut grow = |p: DVec2| (lo, hi) = (lo.min(p), hi.max(p));
    out.lines
        .iter()
        .for_each(|l| l.ends.into_iter().for_each(&mut grow));
    let mut found: Vec<(usize, u32, Vec<[DVec3; 2]>)> = Vec::new();
    if depth.is_some() {
        sides.push(&behind);
        sides.push(&within);
        for (k, s) in sources.iter().enumerate() {
            let to = flat(s);
            // Seen from above the plane, in the coordinates of the file.
            let view = (DMat3::from_mat4(s.place).transpose() * n).normalize();
            let near = |p: u32| {
                let b = s.geometry.product_bounds[p as usize];
                if b[0].is_nan() || !(s.show)(p) {
                    return false;
                }
                let corners = (0..8).map(|c| {
                    let at = |k: usize| b[if c >> k & 1 == 0 { k } else { k + 3 }] as f64;
                    to.transform_point3(DVec3::new(at(0), at(1), at(2)))
                });
                let corners: Vec<DVec3> = corners.collect();
                corners.iter().any(|p| p.z >= 0.0)
                    && corners.iter().any(|p| p.z <= depth.unwrap_or(0.0))
            };
            let found_here = section::edges_seen(s.geometry, near, Some(view));
            let rest = &rest;
            found.par_extend(found_here.into_par_iter().map(|(p, edges)| {
                let mut sides: Vec<&dyn Fn(DVec3) -> f64> =
                    rest.iter().map(|b| &**b as &dyn Fn(DVec3) -> f64).collect();
                sides.push(&behind);
                sides.push(&within);
                let edges = edges.into_iter().filter_map(|e| {
                    let [a, b] = e.map(|p| to.transform_point3(p.into()));
                    clip(a, b, &sides)
                });
                (k, p, edges.collect())
            }));
        }
        found.iter().for_each(|(_, _, e)| {
            for [a, b] in e {
                (lo, hi) = (
                    lo.min(a.truncate()).min(b.truncate()),
                    hi.max(a.truncate()).max(b.truncate()),
                );
            }
        });
    }
    progress(0.4);
    if lo.x > hi.x {
        return out;
    }
    let front = Front::new(lo, hi);
    surfaces
        .par_iter()
        .for_each(|(id, t)| front.fill(*t, *id, &|_| true));
    if let Some(depth) = depth {
        for (k, s) in sources.iter().enumerate() {
            let to = flat(s);
            let keep = |p: DVec3| p.z >= 0.0 && p.z <= depth && rest.iter().all(|f| f(p) >= 0.0);
            section::each_triangle(s.geometry, s.show, |p, t| {
                let t = t.map(|p| to.transform_point3(p));
                if t.iter().any(|p| p.z >= 0.0) {
                    front.fill(t, first_id[k] + p, &keep);
                }
            });
        }
    }
    progress(0.7);
    let kinds: Vec<u16> = found
        .iter()
        .map(|(k, p, _)| kind(&sources[*k], *p, &mut out.kinds))
        .collect();
    let seen: Vec<Vec<Line>> = found
        .par_iter()
        .zip(&kinds)
        .map(|((_, _, edges), &kind)| {
            let mut out = Vec::new();
            for &[a, b] in edges {
                let length = (b - a).truncate().length();
                // Seen from its end, a line is a point.
                if length < front.px * 0.2 {
                    continue;
                }
                let n = (length / front.px).ceil().max(2.0) as usize;
                let at = |i: usize| a + (b - a) * (i as f64 / n as f64);
                let mut from = None;
                for i in 0..=n + 1 {
                    let ok = i <= n && front.seen(at(i));
                    match (from, ok) {
                        (None, true) => from = Some(i),
                        (Some(f), false) => {
                            // Shorter ones only look past a corner.
                            if i - 1 - f >= 3 || i - 1 - f == n {
                                out.push(Line {
                                    ends: [at(f).truncate(), at(i - 1).truncate()],
                                    kind,
                                    cut: false,
                                });
                            }
                            from = None;
                        }
                        _ => {}
                    }
                }
            }
            out
        })
        .collect();
    out.lines.extend(seen.into_iter().flatten());

    // ----- texts, in the middle of what can be seen -----
    #[derive(Default, Clone, Copy)]
    struct Place {
        n: usize,
        sum: DVec2,
        best: f64,
        at: DVec2,
    }
    let mut places: FxHashMap<u32, Place> = FxHashMap::default();
    let pixels = || {
        front.at.iter().enumerate().filter_map(|(i, v)| {
            let v = v.load(Ordering::Relaxed);
            let p = DVec2::new((i % front.size[0]) as f64, (i / front.size[0]) as f64);
            (v != FAR).then_some((v as u32, p))
        })
    };
    for (id, p) in pixels() {
        let e = places.entry(id).or_default();
        (e.n, e.sum, e.best) = (e.n + 1, e.sum + p, f64::MAX);
    }
    for (id, p) in pixels() {
        if let Some(e) = places.get_mut(&id) {
            let d = p.distance_squared(e.sum / e.n as f64);
            if d < e.best {
                (e.best, e.at) = (d, p);
            }
        }
    }
    let mut texts: FxHashMap<(usize, String, u64), Text> = FxHashMap::default();
    for (id, e) in places {
        let k = first_id.partition_point(|f| *f <= id) - 1;
        let Some((text, once)) = (sources[k].text)(id - first_id[k]) else {
            continue;
        };
        let area = e.n as f64 * (front.px * o.unit).powi(2);
        let at = (front.lo + (e.at + DVec2::splat(0.5)) * front.px) * o.unit;
        let new = Text { at, text, area };
        let old = texts.entry((k, new.text.clone(), once));
        let old = old.or_insert_with(|| new.clone());
        if new.area > old.area {
            *old = new;
        }
    }
    out.texts = texts.into_values().collect();
    out.texts
        .sort_by(|a, b| b.area.total_cmp(&a.area).then(a.text.cmp(&b.text)));

    // ----- metres, and every line once -----
    let mut had: FxHashSet<([i64; 4], bool)> = FxHashSet::default();
    out.lines.sort_by_key(|l| !l.cut);
    out.lines.retain_mut(|l| {
        l.ends = l.ends.map(|p| p * o.unit);
        let [a, b] = l.ends.map(|p| (p * 1e4).round().as_i64vec2().to_array());
        let [a, b] = if a <= b { [a, b] } else { [b, a] };
        let key = [a[0], a[1], b[0], b[1]];
        a != b && !had.contains(&(key, true)) && had.insert((key, l.cut))
    });
    out.fills = surfaces
        .into_iter()
        .map(|(_, t)| t.map(|p| p.truncate() * o.unit))
        .collect();
    progress(1.0);
    out
}

impl Drawing {
    /// Moves everything (metres).
    pub fn shift(&mut self, by: DVec2) {
        let lines = self.lines.iter_mut().flat_map(|l| &mut l.ends);
        let fills = self.fills.iter_mut().flatten();
        let texts = self.texts.iter_mut().map(|t| &mut t.at);
        lines.chain(fills).chain(texts).for_each(|p| *p += by);
    }

    pub fn bounds(&self) -> Option<[DVec2; 2]> {
        let points = self.lines.iter().flat_map(|l| l.ends);
        points.fold(None, |b, p| {
            let [lo, hi] = b.unwrap_or([p, p]);
            Some([lo.min(p), hi.max(p)])
        })
    }

    /// The texts that fit without covering another, for letters of this height (metres).
    pub fn placed_texts(&self, height: f64) -> Vec<&Text> {
        let mut taken: Vec<[DVec2; 2]> = Vec::new();
        let mut grid: FxHashMap<[i64; 2], Vec<usize>> = FxHashMap::default();
        let cell = height * 12.0;
        self.texts
            .iter()
            .filter(|t| {
                let size = DVec2::new(
                    t.text
                        .lines()
                        .map(|l| width(l) * height)
                        .fold(0.0, f64::max),
                    t.text.lines().count() as f64 * height * 1.3,
                );
                let r = [t.at - size * 0.55, t.at + size * 0.55];
                let [a, b] = r.map(|p| (p / cell).floor().as_i64vec2());
                let cells = (a.x..=b.x).flat_map(|x| (a.y..=b.y).map(move |y| [x, y]));
                let hit = |k: &usize| {
                    let o = taken[*k];
                    r[0].x < o[1].x && o[0].x < r[1].x && r[0].y < o[1].y && o[0].y < r[1].y
                };
                if cells
                    .clone()
                    .any(|c| grid.get(&c).is_some_and(|l| l.iter().any(hit)))
                {
                    return false;
                }
                cells.for_each(|c| grid.entry(c).or_default().push(taken.len()));
                taken.push(r);
                true
            })
            .collect()
    }
}

/// The room for a drawing with its dimensions, for letters of this height (metres).
pub fn extent(d: &Drawing, dims: &[Dim], height: f64) -> Option<[DVec2; 2]> {
    let [lo, hi] = d.bounds()?;
    let more = dims::place(dims, (lo + hi) * 0.5, height).bounds(height);
    let [a, b] = more.unwrap_or([lo, hi]);
    Some([lo.min(a), hi.max(b)])
}

/// Width of a text in Helvetica, for letters of size 1.
pub(crate) fn width(s: &str) -> f64 {
    let one = |c: char| match c {
        'i' | 'j' | 'l' | '\'' | '|' => 0.24,
        ' ' | 'f' | 't' | 'I' | '.' | ',' | ':' | ';' | '/' | '!' => 0.28,
        'r' | '-' | '(' | ')' | '*' => 0.34,
        'm' | 'M' => 0.83,
        'w' | 'W' => 0.85,
        '0'..='9' | 'a'..='z' | '_' | '+' | '=' | '#' => 0.556,
        _ => 0.69,
    };
    s.chars().map(one).sum()
}

/// A sheet of paper, lying.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Paper {
    pub name: &'static str,
    /// Millimetres.
    pub size: [f64; 2],
}

pub const PAPERS: [Paper; 5] = [
    Paper {
        name: "A4",
        size: [297.0, 210.0],
    },
    Paper {
        name: "A3",
        size: [420.0, 297.0],
    },
    Paper {
        name: "A2",
        size: [594.0, 420.0],
    },
    Paper {
        name: "A1",
        size: [841.0, 594.0],
    },
    Paper {
        name: "A0",
        size: [1189.0, 841.0],
    },
];

pub const SCALES: [u32; 12] = [1, 2, 5, 10, 20, 25, 50, 100, 200, 250, 500, 1000];

/// Around the drawing, and below it for the title.
const MARGIN: f64 = 10.0;
const TITLE: f64 = 14.0;

impl Paper {
    /// Is there room for a drawing of this size (metres)?
    pub fn fits(&self, size: DVec2, scale: u32) -> bool {
        let mm = size * 1000.0 / scale as f64;
        mm.x <= self.size[0] - 2.0 * MARGIN && mm.y <= self.size[1] - 2.0 * MARGIN - TITLE
    }

    /// The largest usual scale that fits. `size` for a scale: numbers on the drawing are as high on
    /// every paper, so they need more metres on a small scale.
    pub fn best_scale(&self, size: impl Fn(u32) -> DVec2) -> u32 {
        let usual = SCALES.iter().copied();
        let more = (2..100_000).map(|k| k * 1000);
        let mut all = usual.chain(more);
        all.find(|s| self.fits(size(*s), *s)).unwrap_or(1)
    }
}

pub struct Sheet<'a> {
    pub paper: Paper,
    pub scale: u32,
    pub title: &'a str,
    /// More about it, e.g. the date.
    pub note: &'a str,
    /// Height of the letters on the elements, in millimetres on the paper.
    pub letters: f64,
    pub fill: bool,
}

/// Bytes for the standard fonts and code page 1252.
fn latin(s: &str, other: impl Fn(char) -> Vec<u8>) -> Vec<u8> {
    let mut out = Vec::new();
    for c in s.chars() {
        match c {
            '\u{20}'..='\u{7e}' | '\u{a0}'..='\u{ff}' => out.push(c as u32 as u8),
            '€' => out.push(0x80),
            '…' => out.push(0x85),
            '‘' => out.push(0x91),
            '’' => out.push(0x92),
            '“' => out.push(0x93),
            '”' => out.push(0x94),
            '–' => out.push(0x96),
            '—' => out.push(0x97),
            'œ' => out.push(0x9c),
            'Œ' => out.push(0x8c),
            c => out.extend(other(c)),
        }
    }
    out
}

/// A drawing to scale on one page.
pub fn pdf(d: &Drawing, dims: &[Dim], s: &Sheet) -> Vec<u8> {
    const PT: f64 = 72.0 / 25.4;
    let k = 1000.0 / s.scale as f64 * PT;
    let height = s.letters / 1000.0 * s.scale as f64;
    let [lo, hi] = extent(d, dims, height).unwrap_or_default();
    let page = DVec2::from(s.paper.size) * PT;
    let middle = DVec2::new(
        page.x / 2.0,
        (page.y + (TITLE + MARGIN - MARGIN) * PT) / 2.0,
    );
    let at = |p: DVec2| (p - (lo + hi) * 0.5) * k + middle;
    let mut c: Vec<u8> = Vec::new();
    let turned = |c: &mut Vec<u8>, at: DVec2, turn: f64, size: f64, s: &str| {
        let (y, x) = turn.sin_cos();
        let (px, py, back) = (at.x, at.y, -y);
        write!(
            c,
            "BT /F {size:.2} Tf {x:.5} {y:.5} {back:.5} {x:.5} {px:.2} {py:.2} Tm ("
        )
        .ok();
        for b in latin(s, |_| b"?".to_vec()) {
            if b"()\\".contains(&b) {
                c.push(b'\\');
            }
            c.push(b);
        }
        c.extend(b") Tj ET\n");
    };
    let text = |c: &mut Vec<u8>, at: DVec2, size: f64, s: &str| turned(c, at, 0.0, size, s);
    // Nothing goes over the margin.
    write!(
        c,
        "q {:.2} {:.2} {:.2} {:.2} re W n 1 J 1 j\n",
        MARGIN * PT,
        (MARGIN + TITLE) * PT,
        page.x - 2.0 * MARGIN * PT,
        page.y - (2.0 * MARGIN + TITLE) * PT
    )
    .ok();
    if s.fill && !d.fills.is_empty() {
        c.extend(b"0.80 0.84 0.90 rg\n");
        for t in &d.fills {
            let [a, b, e] = t.map(at);
            // (A hair of overlap: else thin white lines show between the triangles.)
            writeln!(
                c,
                "{:.3} {:.3} m {:.3} {:.3} l {:.3} {:.3} l h f",
                a.x, a.y, b.x, b.y, e.x, e.y
            )
            .ok();
        }
    }
    for (cut, pen) in [(false, "0.13 w 0.35 G"), (true, "0.35 w 0 G")] {
        let (mm, gray) = pen.split_once(" w ").unwrap();
        let w = mm.parse::<f64>().unwrap() * PT;
        writeln!(c, "{w:.3} w {gray}").ok();
        for l in d.lines.iter().filter(|l| l.cut == cut) {
            let [a, b] = l.ends.map(at);
            writeln!(c, "{:.3} {:.3} m {:.3} {:.3} l S", a.x, a.y, b.x, b.y).ok();
        }
    }
    let size = s.letters * PT;
    for t in d.placed_texts(height) {
        let lines: Vec<&str> = t.text.lines().collect();
        let p = at(t.at);
        let wide = lines.iter().map(|l| width(l)).fold(0.0, f64::max) * size;
        let high = lines.len() as f64 * size * 1.2;
        writeln!(
            c,
            "1 1 1 rg {:.2} {:.2} {:.2} {:.2} re f 0 g",
            p.x - wide / 2.0 - 1.0,
            p.y - high / 2.0,
            wide + 2.0,
            high
        )
        .ok();
        for (i, l) in lines.iter().enumerate() {
            let y = p.y + high / 2.0 - size * (0.95 + 1.2 * i as f64);
            text(&mut c, DVec2::new(p.x - width(l) * size / 2.0, y), size, l);
        }
    }
    let middle_of = d.bounds().map_or(DVec2::ZERO, |[lo, hi]| (lo + hi) * 0.5);
    let shapes = dims::place(dims, middle_of, height);
    writeln!(c, "{:.3} w 0 G 0 g", 0.18 * PT).ok();
    for l in &shapes.lines {
        let [a, b] = l.map(at);
        writeln!(c, "{:.3} {:.3} m {:.3} {:.3} l S", a.x, a.y, b.x, b.y).ok();
    }
    for t in &shapes.texts {
        let [p, q, r, s] = t.corners(height).map(at);
        writeln!(
            c,
            "1 g {:.2} {:.2} m {:.2} {:.2} l {:.2} {:.2} l {:.2} {:.2} l h f 0 g",
            p.x, p.y, q.x, q.y, r.x, r.y, s.x, s.y
        )
        .ok();
        let along = DVec2::from_angle(t.turn);
        let from = at(t.at) - along * width(&t.text) * size * 0.5 - along.perp() * size * 0.36;
        turned(&mut c, from, t.turn, size, &t.text);
    }
    c.extend(b"Q\n");
    // The title, and a bar to check the scale of a print.
    let (x, y) = (MARGIN * PT, MARGIN * PT);
    writeln!(
        c,
        "0 G 0 g 0.7 w {x:.2} {:.2} m {:.2} {:.2} l S",
        y + TITLE * PT * 0.8,
        page.x - x,
        y + TITLE * PT * 0.8
    )
    .ok();
    text(&mut c, DVec2::new(x, y + 5.5 * PT), 11.0, s.title);
    text(&mut c, DVec2::new(x, y + 1.0 * PT), 8.0, s.note);
    let label = format!("1:{}", s.scale);
    let right = page.x - x;
    text(
        &mut c,
        DVec2::new(right - width(&label) * 14.0, y + 4.0 * PT),
        14.0,
        &label,
    );
    let round = |m: f64| {
        let ten = 10f64.powf(m.log10().floor());
        [5.0, 2.0, 1.0]
            .into_iter()
            .map(|f| f * ten)
            .find(|x| *x <= m)
            .unwrap_or(ten)
    };
    let metres = round(0.05 * s.scale as f64 * 1.01);
    let (bar, from) = (metres * k, right - 110.0 * PT * 0.8);
    writeln!(
        c,
        "1 w {from:.2} {:.2} m {from:.2} {:.2} l {:.2} {:.2} l {:.2} {:.2} l S",
        y + 6.0 * PT,
        y + 4.0 * PT,
        from + bar,
        y + 4.0 * PT,
        from + bar,
        y + 6.0 * PT
    )
    .ok();
    let label = if metres < 1.0 {
        format!("{:.0} mm", metres * 1000.0)
    } else {
        format!("{metres} m")
    };
    text(&mut c, DVec2::new(from, y + 1.0 * PT), 7.0, &label);

    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    z.write_all(&c).ok();
    let c = z.finish().unwrap_or_default();
    let mut out = b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let mut places = Vec::new();
    let mut object = |body: &[u8]| {
        places.push(out.len());
        write!(out, "{} 0 obj\n", places.len()).ok();
        out.extend(body);
        out.extend(b"\nendobj\n");
    };
    object(b"<< /Type /Catalog /Pages 2 0 R >>");
    object(b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    object(
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {:.2} {:.2}] /Contents 5 0 R \
             /Resources << /Font << /F 4 0 R >> >> >>",
            page.x, page.y
        )
        .as_bytes(),
    );
    object(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>");
    let head = format!("<< /Length {} /Filter /FlateDecode >>\nstream\n", c.len());
    object(&[head.as_bytes(), &c, b"\nendstream"].concat());
    let start = out.len();
    write!(out, "xref\n0 {}\n0000000000 65535 f \n", places.len() + 1).ok();
    for p in &places {
        write!(out, "{p:010} 00000 n \n").ok();
    }
    write!(
        out,
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n",
        places.len() + 1
    )
    .ok();
    out
}

/// A drawing at full size in millimetres, for CAD software. Each kind of element has its layers.
/// `letters`: height of the texts in millimetres.
pub fn dxf(d: &Drawing, dims: &[Dim], letters: f64, fill: bool) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let mut put = |code: i32, value: &str| {
        write!(out, "{code}\r\n").ok();
        out.extend(latin(value, |c| {
            format!("\\U+{:04X}", c as u32).into_bytes()
        }));
        out.extend(b"\r\n");
    };
    let clean = |k: &str| -> String {
        let ok = |c: char| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        };
        k.chars().take(24).map(ok).collect()
    };
    let kinds: Vec<[String; 2]> = d
        .kinds
        .iter()
        .map(|k| ["CUT_", "VIEW_"].map(|s| format!("{s}{}", clean(k))))
        .collect();
    let mm = |x: f64| format!("{:.4}", x * 1000.0);
    // Two percent signs start a special character; three are one percent sign.
    let plain = |s: &str| s.replace("%%", "%%%%%%");
    let [lo, hi] = extent(d, dims, letters / 1000.0).unwrap_or_default();
    put(0, "SECTION");
    put(2, "HEADER");
    for (name, code, value) in [
        ("$ACADVER", 1, "AC1009"),
        ("$DWGCODEPAGE", 3, "ansi_1252"),
        // Millimetres.
        ("$INSUNITS", 70, "4"),
        ("$MEASUREMENT", 70, "1"),
    ] {
        put(9, name);
        put(code, value);
    }
    for (name, p) in [("$EXTMIN", lo), ("$EXTMAX", hi)] {
        put(9, name);
        put(10, &mm(p.x));
        put(20, &mm(p.y));
        put(30, "0.0");
    }
    put(0, "ENDSEC");
    put(0, "SECTION");
    put(2, "TABLES");
    put(0, "TABLE");
    put(2, "LTYPE");
    put(70, "1");
    put(0, "LTYPE");
    put(2, "CONTINUOUS");
    put(70, "0");
    put(3, "Solid line");
    put(72, "65");
    put(73, "0");
    put(40, "0.0");
    put(0, "ENDTAB");
    put(0, "TABLE");
    put(2, "LAYER");
    let names: std::collections::BTreeMap<&str, &str> = kinds
        .iter()
        .flat_map(|k| [(k[0].as_str(), "7"), (k[1].as_str(), "8")])
        .chain([
            ("0", "7"),
            ("TEXT", "3"),
            ("DIMENSIONS", "1"),
            ("CUT_FILL", "9"),
        ])
        .collect();
    put(70, &names.len().to_string());
    for (name, color) in names {
        put(0, "LAYER");
        put(2, name);
        put(70, "0");
        put(62, color);
        put(6, "CONTINUOUS");
    }
    put(0, "ENDTAB");
    // The usual font of CAD software has no letters such as ² or Ω.
    put(0, "TABLE");
    put(2, "STYLE");
    put(70, "1");
    put(0, "STYLE");
    put(2, "IFC_TEXT");
    put(70, "0");
    put(40, "0.0");
    put(41, "1.0");
    put(50, "0.0");
    put(71, "0");
    put(42, "2.5");
    put(3, "arial.ttf");
    put(4, "");
    put(0, "ENDTAB");
    put(0, "ENDSEC");
    put(0, "SECTION");
    put(2, "ENTITIES");
    if fill {
        for t in &d.fills {
            put(0, "SOLID");
            put(8, "CUT_FILL");
            for (k, p) in [t[0], t[1], t[2], t[2]].into_iter().enumerate() {
                put(10 + k as i32, &mm(p.x));
                put(20 + k as i32, &mm(p.y));
                put(30 + k as i32, "0.0");
            }
        }
    }
    for l in &d.lines {
        put(0, "LINE");
        put(8, &kinds[l.kind as usize][!l.cut as usize]);
        for (k, p) in l.ends.into_iter().enumerate() {
            put(10 + k as i32, &mm(p.x));
            put(20 + k as i32, &mm(p.y));
            put(30 + k as i32, "0.0");
        }
    }
    for t in d.placed_texts(letters / 1000.0) {
        let n = t.text.lines().count() as f64;
        for (i, line) in t.text.lines().enumerate() {
            let y = t.at.y * 1000.0 + ((n - 1.0) / 2.0 - i as f64) * letters * 1.3;
            put(0, "TEXT");
            put(8, "TEXT");
            for code in [10, 11] {
                put(code, &mm(t.at.x));
                put(code + 10, &format!("{y:.4}"));
                put(code + 20, "0.0");
            }
            put(40, &format!("{letters:.3}"));
            put(1, &plain(line));
            put(7, "IFC_TEXT");
            put(72, "1");
            put(73, "2");
        }
    }
    let middle = d.bounds().map_or(DVec2::ZERO, |[lo, hi]| (lo + hi) * 0.5);
    let shapes = dims::place(dims, middle, letters / 1000.0);
    for l in &shapes.lines {
        put(0, "LINE");
        put(8, "DIMENSIONS");
        for (k, p) in l.iter().enumerate() {
            put(10 + k as i32, &mm(p.x));
            put(20 + k as i32, &mm(p.y));
            put(30 + k as i32, "0.0");
        }
    }
    for t in &shapes.texts {
        put(0, "TEXT");
        put(8, "DIMENSIONS");
        for code in [10, 11] {
            put(code, &mm(t.at.x));
            put(code + 10, &mm(t.at.y));
            put(code + 20, "0.0");
        }
        put(40, &format!("{letters:.3}"));
        put(1, &plain(&t.text));
        put(7, "IFC_TEXT");
        put(50, &format!("{:.4}", t.turn.to_degrees()));
        put(72, "1");
        put(73, "2");
    }
    put(0, "ENDSEC");
    put(0, "EOF");
    out
}

/// Writes all or nothing.
pub fn write(path: &Path, data: &[u8]) -> Result<(), String> {
    let mut part = path.as_os_str().to_owned();
    part.push(".part");
    std::fs::write(&part, data)
        .and_then(|_| std::fs::rename(&part, path))
        .map_err(|e| {
            std::fs::remove_file(&part).ok();
            e.to_string()
        })
}
