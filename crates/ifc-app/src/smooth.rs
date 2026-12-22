//! Shading round surfaces as round, although they are made of flat triangles.
//!
//! Where triangles meet at a small angle, their corners get the average direction of the surface
//! there. Flat surfaces are marked [`FLAT`] and keep sharing vertices, which saves memory.

use ifc_core::geometry::MeshF;
use std::collections::HashMap;

/// No direction: the shader uses that of the triangle itself.
pub const FLAT: u32 = 0x8000_8000;

/// Triangles that meet at less than about 32 degrees belong to one round surface.
const ROUND: f32 = 0.85;
/// Less than about 0.4 degrees: one flat surface.
const EVEN: f32 = 0.99998;

type V = glam::Vec3;

/// Vertices (position, packed direction) and indices for drawing a mesh. `grid`: points closer
/// than this are the same.
pub fn smooth(mesh: &MeshF, grid: f32) -> (Vec<([f32; 3], u32)>, Vec<u32>) {
    let at = |i: u32| V::from(mesh.positions[i as usize]);
    let tris: Vec<[u32; 3]> = mesh
        .indices
        .chunks_exact(3)
        .map(|t| [t[0], t[1], t[2]])
        .collect();
    // Twice the area times the direction.
    let faces: Vec<V> = tris
        .iter()
        .map(|t| (at(t[1]) - at(t[0])).cross(at(t[2]) - at(t[0])))
        .collect();
    let units: Vec<V> = faces.iter().map(|n| n.normalize_or_zero()).collect();
    let mut ids: HashMap<[i64; 3], u32> = HashMap::new();
    let place: Vec<u32> = mesh
        .positions
        .iter()
        .map(|p| {
            let n = ids.len() as u32;
            *ids.entry(p.map(|x| (x / grid).round() as i64)).or_insert(n)
        })
        .collect();
    // The corners at each place, as triangle * 3 + corner.
    let mut start = vec![0u32; ids.len() + 1];
    for i in mesh.indices.iter().take(tris.len() * 3) {
        start[place[*i as usize] as usize + 1] += 1;
    }
    for k in 1..start.len() {
        start[k] += start[k - 1];
    }
    let mut next = start.clone();
    let mut corners = vec![0u32; tris.len() * 3];
    for (c, i) in mesh.indices.iter().take(tris.len() * 3).enumerate() {
        let n = &mut next[place[*i as usize] as usize];
        corners[*n as usize] = c as u32;
        *n += 1;
    }
    let angle = |c: u32| {
        let (t, k) = (tris[c as usize / 3], c as usize % 3);
        let p = at(t[k]);
        (at(t[(k + 1) % 3]) - p).angle_between(at(t[(k + 2) % 3]) - p)
    };

    let mut verts: Vec<([f32; 3], u32)> = Vec::with_capacity(mesh.positions.len());
    let mut idx = Vec::with_capacity(tris.len() * 3);
    let mut made: HashMap<(u32, u32), u32> = HashMap::new();
    for (t, tri) in tris.iter().enumerate() {
        let n = units[t];
        let mut dirs = [n; 3];
        let mut round = false;
        for (dir, &i) in dirs.iter_mut().zip(tri) {
            let p = place[i as usize] as usize;
            let around = &corners[start[p] as usize..start[p + 1] as usize];
            // (Hundreds of triangles in one point: the middle of a disc.)
            if n == V::ZERO || around.len() > 400 {
                continue;
            }
            let mut sum = V::ZERO;
            let mut bent = false;
            for &c in around {
                let o = c as usize / 3;
                let d = units[o].dot(n);
                if d.abs() > ROUND {
                    bent |= d.abs() < EVEN;
                    let a = angle(c);
                    if a.is_finite() {
                        // Large faces count more, so a flat side next to a rounding stays flat.
                        // Triangles of one mesh do not always face the same way.
                        sum += faces[o] * a * d.signum();
                    }
                }
            }
            if bent {
                *dir = sum.normalize_or(n);
                round = true;
            }
        }
        for (dir, &i) in dirs.iter().zip(tri) {
            let packed = if round { pack(*dir) } else { FLAT };
            idx.push(*made.entry((i, packed)).or_insert_with(|| {
                verts.push((mesh.positions[i as usize], packed));
                verts.len() as u32 - 1
            }));
        }
    }
    (verts, idx)
}

/// A direction in 2 x 16 bits (folded onto an octahedron).
fn pack(n: V) -> u32 {
    let n = n / (n.x.abs() + n.y.abs() + n.z.abs());
    let sign = |x: f32| if x >= 0.0 { 1.0 } else { -1.0 };
    let (x, y) = if n.z >= 0.0 {
        (n.x, n.y)
    } else {
        ((1.0 - n.y.abs()) * sign(n.x), (1.0 - n.x.abs()) * sign(n.y))
    };
    let q = |v: f32| (v.clamp(-1.0, 1.0) * 32767.0).round() as i16 as u16 as u32;
    q(x) | q(y) << 16
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same as in the shader.
    fn unpack(p: u32) -> V {
        let q = |v: u32| (v as u16 as i16) as f32 / 32767.0;
        let (x, y) = (q(p), q(p >> 16));
        let z = 1.0 - x.abs() - y.abs();
        let t = (-z).max(0.0);
        V::new(x - t * x.signum(), y - t * y.signum(), z).normalize()
    }

    #[test]
    fn packing() {
        for (x, y, z) in [(1., 0., 0.), (0., 0., -1.), (-1., 2., -3.), (0.3, -1., 0.2)] {
            let n = V::new(x, y, z).normalize();
            assert!(unpack(pack(n)).distance(n) < 1e-3, "{n}");
        }
    }

    #[test]
    fn tubes_are_round_and_boxes_flat() {
        // A closed cylinder with 24 sides; the ends share the points of the side.
        let n = 24u32;
        let mut m = MeshF::default();
        for z in [0.0, 5.0] {
            for k in 0..n {
                let a = k as f32 / n as f32 * std::f32::consts::TAU;
                m.positions.push([a.cos(), a.sin(), z]);
            }
        }
        for k in 0..n {
            let l = (k + 1) % n;
            m.indices.extend([k, l, l + n, k, l + n, k + n]);
            if k > 1 {
                m.indices.extend([0, k, k - 1, n, n + k - 1, n + k]);
            }
        }
        let (v, i) = smooth(&m, 1e-4);
        assert_eq!(i.len(), m.indices.len());
        // Each point once for the side and once, flat, for the end.
        assert_eq!(v.len(), 4 * n as usize);
        assert_eq!(v.iter().filter(|x| x.1 == FLAT).count(), 2 * n as usize);
        for (p, d) in v.iter().filter(|x| x.1 != FLAT) {
            let out = V::new(p[0], p[1], 0.0);
            assert!(unpack(*d).distance(out) < 2e-3, "{p:?} {}", unpack(*d));
        }
        // With 6 sides it is a hexagon, not a tube.
        let quad = [0, 1, 3, 0, 3, 2];
        let a = 60f32.to_radians();
        let m = MeshF {
            positions: vec![
                [1.0, 0.0, 0.0],
                [a.cos(), a.sin(), 0.0],
                [1.0, 0.0, 1.0],
                [a.cos(), a.sin(), 1.0],
                [-a.cos(), a.sin(), 0.0],
                [-a.cos(), a.sin(), 1.0],
            ],
            indices: quad.into_iter().chain([1, 4, 5, 1, 5, 3]).collect(),
        };
        let (v, _) = smooth(&m, 1e-4);
        assert!(v.len() == 6 && v.iter().all(|x| x.1 == FLAT));
    }
}
