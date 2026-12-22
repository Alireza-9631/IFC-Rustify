//! Leaves out what cannot be seen, so that drawing a huge model takes little time.
//!
//! Elements that are near each other and of about the same size form a group. A group is left out
//! if it is outside the picture, cut away, hidden, or if its elements are too small to see.
//! Neighbouring groups are drawn together.

use glam::{Mat4, Vec3, Vec4};
use rayon::prelude::*;

/// The mesh number of groups that are not copies of a shared mesh.
pub const INLINE: u32 = u32::MAX;

/// A group gets no more elements when it has this many triangles.
const GROUP_TRIANGLES: usize = 2048;
const GROUP_MEMBERS: usize = 1024;

/// Bounds that contain nothing.
pub const EMPTY: [f32; 6] = [
    f32::INFINITY,
    f32::INFINITY,
    f32::INFINITY,
    f32::NEG_INFINITY,
    f32::NEG_INFINITY,
    f32::NEG_INFINITY,
];

pub fn join(a: [f32; 6], b: [f32; 6]) -> [f32; 6] {
    std::array::from_fn(|k| {
        if k < 3 {
            a[k].min(b[k])
        } else {
            a[k].max(b[k])
        }
    })
}

pub fn bounds_of(points: impl Iterator<Item = [f32; 3]>) -> [f32; 6] {
    points.fold(EMPTY, |b, p| join(b, [p[0], p[1], p[2], p[0], p[1], p[2]]))
}

fn diagonal(b: &[f32; 6]) -> f32 {
    Vec3::new(b[3] - b[0], b[4] - b[1], b[5] - b[2]).length()
}

/// The order that brings elements together that have about the same size and are near each other.
pub fn order(bounds: &[[f32; 6]], all: [f32; 6]) -> Vec<u32> {
    let size = (0..3).map(|k| all[k + 3] - all[k]).fold(1e-9, f32::max);
    // Puts two zeros between the bits of a number.
    let spread = |mut x: u64| {
        x = (x | x << 32) & 0x1f00000000ffff;
        x = (x | x << 16) & 0x1f0000ff0000ff;
        x = (x | x << 8) & 0x100f00f00f00f00f;
        x = (x | x << 4) & 0x10c30c30c30c30c3;
        (x | x << 2) & 0x1249249249249249
    };
    let mut keys: Vec<(u64, u32)> = bounds
        .par_iter()
        .enumerate()
        .map(|(i, b)| {
            // Doubling sizes, the largest first.
            let class = (diagonal(b) / size)
                .max(1e-9)
                .log2()
                .floor()
                .clamp(-30.0, 1.0);
            let near = (0..3).fold(0, |key, k| {
                let at = ((b[k] + b[k + 3]) * 0.5 - all[k]) / size;
                key | spread((at.clamp(0.0, 1.0) * 65535.0) as u64) << k
            });
            (((1.0 - class) as u64) << 48 | near, i as u32)
        })
        .collect();
    keys.par_sort_unstable();
    keys.into_iter().map(|k| k.1).collect()
}

/// Elements that are drawn or left out together.
pub struct Group {
    bounds: [f32; 6],
    /// Diagonal of the largest element.
    size: f32,
    /// Its part of [`Groups::members`].
    members: std::ops::Range<u32>,
    pub draw: Draw,
}

/// A part of a buffer: indices, or copies of a shared mesh.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Draw {
    pub buffer: u32,
    pub mesh: u32,
    pub first: u32,
    pub count: u32,
}

#[derive(Default)]
pub struct Groups {
    pub list: Vec<Group>,
    /// Products of the elements, group by group.
    members: Vec<u32>,
    open_triangles: usize,
}

impl Groups {
    /// Adds an element drawn right after the one before it.
    pub fn add(&mut self, product: u32, bounds: [f32; 6], triangles: usize, d: Draw) {
        let n = self.members.len() as u32;
        self.members.push(product);
        let size = diagonal(&bounds);
        if let Some(g) = self.list.last_mut() {
            if g.draw.buffer == d.buffer
                && g.draw.mesh == d.mesh
                && g.draw.first + g.draw.count == d.first
                && self.open_triangles + triangles <= GROUP_TRIANGLES
                && g.members.len() < GROUP_MEMBERS
                // Small ones must not keep a far larger one company.
                && size.max(g.size) <= 4.0 * size.min(g.size).max(1e-9)
            {
                g.bounds = join(g.bounds, bounds);
                g.size = g.size.max(size);
                g.members.end = n + 1;
                g.draw.count += d.count;
                self.open_triangles += triangles;
                return;
            }
        }
        self.open_triangles = triangles;
        self.list.push(Group {
            bounds,
            size,
            members: n..n + 1,
            draw: d,
        });
    }

    /// What each group has to show, given the state of each product.
    pub fn kinds(&self, state: &[u32], hidden: u32, clear_from: u32) -> Vec<u8> {
        self.list
            .par_iter()
            .map(|g| {
                let of = &self.members[g.members.start as usize..g.members.end as usize];
                let mut kinds = 0;
                for &p in of {
                    let s = state.get(p as usize).copied().unwrap_or(0);
                    if s & hidden == 0 {
                        kinds |= if s >= clear_from { CLEAR } else { SOLID };
                    }
                    if kinds == SOLID | CLEAR {
                        break;
                    }
                }
                kinds
            })
            .collect()
    }

    /// The parts of the buffers to draw: groups that show one of `kinds` and can be seen.
    pub fn seen(&self, eye: &Eye, kinds: &[u8], wanted: u8) -> Vec<Draw> {
        let mut out: Vec<Draw> = Vec::new();
        for (i, g) in self.list.iter().enumerate() {
            if kinds.get(i).is_some_and(|k| k & wanted == 0) || !eye.sees(&g.bounds, g.size) {
                continue;
            }
            let d = g.draw;
            match out.last_mut() {
                Some(l)
                    if l.buffer == d.buffer && l.mesh == d.mesh && l.first + l.count == d.first =>
                {
                    l.count += d.count
                }
                _ => out.push(d),
            }
        }
        out
    }
}

/// Kinds of elements: solid, and faded or transparent.
pub const SOLID: u8 = 1;
pub const CLEAR: u8 = 2;

/// What a picture shows, in the coordinates of a file.
pub struct Eye {
    /// Points with `xyz · p + w < 0` for one of them are not in the picture.
    sides: Vec<Vec4>,
    /// Depth of a point (1 in a parallel view).
    depth: Vec4,
    /// Pixels per unit of length at depth 1, divided by the smallest number of pixels to draw.
    scale: f32,
}

impl Eye {
    /// `m`: from the file to the picture; `cuts`: what is above `xyz · p = w` is cut away;
    /// `pixels`: height of the picture per unit of length at depth 1. Elements smaller than
    /// `detail` pixels are left out. A negative `detail` draws everything.
    pub fn new(m: Mat4, cuts: impl Iterator<Item = Vec4>, pixels: f32, detail: f32) -> Eye {
        let (x, y, z, w) = (m.row(0), m.row(1), m.row(2), m.row(3));
        // Not the nearest depth: the shader moves elements a little towards the viewer.
        let mut sides = vec![w + x, w - x, w + y, w - y];
        // Behind the viewer, or beyond the end of a parallel view.
        sides.push(if w.truncate() == Vec3::ZERO { z } else { w });
        sides.extend(cuts.map(|c| (-c.truncate()).extend(c.w)));
        if detail < 0.0 {
            sides.clear();
        }
        Eye {
            sides,
            depth: w,
            scale: if detail > 0.0 {
                pixels / detail
            } else {
                f32::INFINITY
            },
        }
    }

    fn sees(&self, b: &[f32; 6], size: f32) -> bool {
        let (lo, hi) = (Vec3::from_slice(&b[..3]), Vec3::from_slice(&b[3..]));
        let (mid, half) = ((lo + hi) * 0.5, (hi - lo) * 0.5);
        // The largest value in the box, with room for rounding.
        let most = |s: &Vec4, sign: f32| {
            let n = s.truncate();
            let (at, reach) = (n.dot(mid) + s.w, n.abs().dot(half));
            let room = 1e-5 * (n.abs().dot(mid.abs()) + reach + s.w.abs());
            at + sign * (reach + room)
        };
        if self.sides.iter().any(|s| most(s, 1.0) < 0.0) {
            return false;
        }
        self.scale == f32::INFINITY || size * self.scale >= most(&self.depth, -1.0)
    }
}

/// Leaves out more of the small elements while the view moves, if drawing takes too long.
pub struct Pace {
    detail: f32,
}

/// Elements smaller than this many pixels are never drawn.
pub const FULL_DETAIL: f32 = 0.7;
const LEAST_DETAIL: f32 = 12.0;
/// With fewer triangles than this, leaving some out does not help.
const MANY_TRIANGLES: usize = 1 << 20;

impl Default for Pace {
    fn default() -> Self {
        Pace {
            detail: FULL_DETAIL,
        }
    }
}

impl Pace {
    pub fn detail(&self) -> f32 {
        self.detail
    }

    /// After drawing with [`Pace::detail`].
    pub fn took(&mut self, seconds: f32, triangles: usize) {
        if seconds > 0.040 && triangles > MANY_TRIANGLES {
            self.detail = (self.detail * 1.6).min(LEAST_DETAIL);
        } else if seconds < 0.016 {
            self.detail = (self.detail / 1.25).max(FULL_DETAIL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cube(at: [f32; 3], r: f32) -> [f32; 6] {
        std::array::from_fn(|k| if k < 3 { at[k] - r } else { at[k - 3] + r })
    }

    #[test]
    fn neighbours_come_together() {
        // Two heaps, listed alternately, with a large element among them.
        let b: Vec<_> = (0..200)
            .map(|i| cube([(i % 2) as f32 * 1000.0, i as f32 * 0.1, 0.0], 0.1))
            .chain([cube([500.0, 0.0, 0.0], 400.0)])
            .collect();
        let all = b.iter().fold(EMPTY, |a, b| join(a, *b));
        let o = order(&b, all);
        assert_eq!(o[0], 200, "the largest first");
        assert!(o[1..101].iter().all(|i| i % 2 == o[1] % 2));
        let mut sorted = o.clone();
        sorted.sort();
        assert!(sorted.iter().copied().eq(0..201));
    }

    #[test]
    fn groups_left_out() {
        let mut g = Groups::default();
        let one = |i: u32| Draw {
            buffer: 0,
            mesh: INLINE,
            first: i * 3,
            count: 3,
        };
        // Along the direction of view, one group each.
        for i in 0..10u32 {
            g.add(
                i,
                cube([i as f32 * 10.0, 0.0, 0.0], 0.5),
                GROUP_TRIANGLES,
                one(i),
            );
        }
        assert_eq!(g.list.len(), 10);
        // The viewer is at x = 35, looking along x.
        let m = Mat4::from_cols(
            Vec4::new(0.0, 0.0, 0.0, 1.0),
            Vec4::new(1.0, 0.0, 0.0, 0.0),
            Vec4::new(0.0, 1.0, 0.0, 0.0),
            Vec4::new(0.0, 0.0, 0.1, -35.0),
        );
        let state = [0u32; 10];
        let kinds = g.kinds(&state, 1, 4);
        let seen = |cut: Option<Vec4>, detail, kinds: &[u8]| {
            g.seen(&Eye::new(m, cut.into_iter(), 100.0, detail), kinds, SOLID)
                .iter()
                .map(|d| (d.first / 3, d.count / 3))
                .collect::<Vec<_>>()
        };
        assert_eq!(seen(None, 0.0, &kinds), [(4, 6)]);
        assert_eq!(seen(None, -1.0, &kinds), [(0, 10)]);
        // 1.7 long, 100 pixels at distance 1: 4 pixels at distance 43.
        assert_eq!(seen(None, 4.0, &kinds), [(4, 4)]);
        let cut = Vec4::new(1.0, 0.0, 0.0, 65.0);
        assert_eq!(seen(Some(cut), 0.0, &kinds), [(4, 3)]);
        let mut state = state;
        state[5] = 1;
        state[8] = 4;
        assert_eq!(
            seen(None, 0.0, &g.kinds(&state, 1, 4)),
            [(4, 1), (6, 2), (9, 1)]
        );
    }
}
