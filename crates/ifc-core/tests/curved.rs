//! Bodies with curved faces: they must be closed, and have the volume that they have by formula.

use ifc_core::geometry::build;
use ifc_core::Model;
use std::collections::HashMap;
use std::f64::consts::{FRAC_1_SQRT_2, PI};

type P = [f64; 3];

/// Writes records.
#[derive(Default)]
struct File {
    lines: Vec<String>,
    points: HashMap<String, usize>,
    vertices: HashMap<usize, usize>,
}

impl File {
    fn put(&mut self, s: String) -> usize {
        self.lines.push(s);
        self.lines.len()
    }

    fn list(ids: &[usize]) -> String {
        let l: Vec<String> = ids.iter().map(|i| format!("#{i}")).collect();
        format!("({})", l.join(","))
    }

    fn numbers(l: &[f64]) -> String {
        let l: Vec<String> = l.iter().map(|x| format!("{x:?}")).collect();
        format!("({})", l.join(","))
    }

    fn point(&mut self, p: P) -> usize {
        let text = format!("IFCCARTESIANPOINT({})", Self::numbers(&p));
        if let Some(&i) = self.points.get(&text) {
            return i;
        }
        let i = self.put(text.clone());
        self.points.insert(text, i);
        i
    }

    fn dir(&mut self, p: P) -> usize {
        self.put(format!("IFCDIRECTION({})", Self::numbers(&p)))
    }

    fn vertex(&mut self, p: P) -> usize {
        let p = self.point(p);
        if let Some(&v) = self.vertices.get(&p) {
            return v;
        }
        let v = self.put(format!("IFCVERTEXPOINT(#{p})"));
        self.vertices.insert(p, v);
        v
    }

    fn axes(&mut self, at: P, z: P, x: P) -> usize {
        let (at, z, x) = (self.point(at), self.dir(z), self.dir(x));
        self.put(format!("IFCAXIS2PLACEMENT3D(#{at},#{z},#{x})"))
    }

    fn circle(&mut self, at: P, z: P, x: P, r: f64) -> usize {
        let a = self.axes(at, z, x);
        self.put(format!("IFCCIRCLE(#{a},{r:?})"))
    }

    /// An edge along a curve (none: straight).
    fn edge(&mut self, a: P, b: P, curve: Option<usize>, same: bool) -> usize {
        let curve = curve.unwrap_or_else(|| {
            let p = self.point(a);
            let d = self.dir([0, 1, 2].map(|k| b[k] - a[k]));
            let v = self.put(format!("IFCVECTOR(#{d},1.)"));
            self.put(format!("IFCLINE(#{p},#{v})"))
        });
        let (a, b) = (self.vertex(a), self.vertex(b));
        let same = if same { ".T." } else { ".F." };
        self.put(format!("IFCEDGECURVE(#{a},#{b},#{curve},{same})"))
    }

    /// Positive: forwards. Negative: backwards.
    fn ring(&mut self, edges: &[(usize, bool)]) -> usize {
        let l: Vec<usize> = edges
            .iter()
            .map(|&(e, on)| {
                let on = if on { ".T." } else { ".F." };
                self.put(format!("IFCORIENTEDEDGE(*,*,#{e},{on})"))
            })
            .collect();
        self.put(format!("IFCEDGELOOP({})", Self::list(&l)))
    }

    fn face(&mut self, loops: &[usize], surface: usize, same: bool) -> usize {
        let l: Vec<usize> = loops
            .iter()
            .enumerate()
            .map(|(i, l)| {
                let c = ["IFCFACEOUTERBOUND", "IFCFACEBOUND"][i.min(1)];
                self.put(format!("{c}(#{l},.T.)"))
            })
            .collect();
        let same = if same { ".T." } else { ".F." };
        self.put(format!(
            "IFCADVANCEDFACE({},#{surface},{same})",
            Self::list(&l)
        ))
    }

    fn plane(&mut self, at: P, z: P, x: P) -> usize {
        let a = self.axes(at, z, x);
        self.put(format!("IFCPLANE(#{a})"))
    }

    fn model(mut self, faces: &[usize]) -> Model {
        let shell = self.put(format!("IFCCLOSEDSHELL({})", Self::list(faces)));
        let brep = self.put(format!("IFCADVANCEDBREP(#{shell})"));
        let world = self.axes([0.0; 3], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]);
        let c = self.put(format!(
            "IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-5,#{world},$)"
        ));
        let r = self.put(format!(
            "IFCSHAPEREPRESENTATION(#{c},'Body','AdvancedBrep',(#{brep}))"
        ));
        let s = self.put(format!("IFCPRODUCTDEFINITIONSHAPE($,$,(#{r}))"));
        let place = self.put(format!("IFCLOCALPLACEMENT($,#{world})"));
        let unit = self.put("IFCSIUNIT(*,.LENGTHUNIT.,$,.METRE.)".into());
        let unit = self.put(format!("IFCUNITASSIGNMENT((#{unit}))"));
        self.put(format!(
            "IFCPROJECT('0000000000000000000001',$,'P',$,$,$,$,(#{c}),#{unit})"
        ));
        self.put(format!(
            "IFCBUILDINGELEMENTPROXY('0000000000000000000002',$,'Body',$,$,#{place},#{s},$,$)"
        ));
        let mut out = String::from(
            "ISO-10303-21;\nHEADER;\nFILE_DESCRIPTION((''),'2;1');\nFILE_NAME('','',(''),(''),'','','');\nFILE_SCHEMA(('IFC4'));\nENDSEC;\nDATA;\n",
        );
        for (i, l) in self.lines.iter().enumerate() {
            out += &format!("#{}={l};\n", i + 1);
        }
        out += "ENDSEC;\nEND-ISO-10303-21;\n";
        if let Ok(dir) = std::env::var("KEEP") {
            let name = std::thread::current().name().unwrap_or("x").to_string();
            std::fs::write(format!("{dir}/curved-{name}-{}.ifc", out.len()), &out).unwrap();
        }
        Model::from_bytes(out.into_bytes()).unwrap()
    }
}

/// Checks the body, and gives its number of triangles.
fn check(name: &str, m: &Model, volume: f64) -> usize {
    let g = build(m, &|_| {});
    assert!(g.unsupported.is_empty(), "{name}: {:?}", g.unsupported);
    let mesh = &g.inline.first().expect(name).1;
    let p = |i: u32| mesh.positions[i as usize].map(|x| x as f64);
    let key = |i: u32| p(i).map(|x| (x * 2e4).round() as i64);
    let mut sides: HashMap<([i64; 3], [i64; 3]), i32> = HashMap::new();
    let mut sum = 0.0;
    for t in mesh.indices.chunks_exact(3) {
        let [a, b, c] = [p(t[0]), p(t[1]), p(t[2])];
        sum += (a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
            + a[2] * (b[0] * c[1] - b[1] * c[0]))
            / 6.0;
        for k in 0..3 {
            let (a, b) = (key(t[k]), key(t[(k + 1) % 3]));
            if a < b {
                *sides.entry((a, b)).or_default() += 1;
            } else if b < a {
                *sides.entry((b, a)).or_default() -= 1;
            }
        }
    }
    let open = sides.values().filter(|&&n| n != 0).count();
    println!(
        "{name}: {} triangles, {sum:.5} of {volume:.5}, {open} open",
        g.triangles
    );
    assert_eq!(open, 0, "{name}: sides without a neighbour");
    assert!((sum / volume - 1.0).abs() < 5e-3, "{name}: {sum} {volume}");
    g.triangles
}

const X: P = [1.0, 0.0, 0.0];
const Y: P = [0.0, 1.0, 0.0];
const Z: P = [0.0, 0.0, 1.0];
const DOWN: P = [0.0, 0.0, -1.0];

/// Side of a cylinder with radius 0.5 and height 2: surfaces to put between the same circles.
fn cylinder(name: &str, side: impl Fn(&mut File) -> usize, seam: bool, same: bool) {
    let mut f = File::default();
    let (a, b) = ([0.5, 0.0, 0.0], [0.5, 0.0, 2.0]);
    let c0 = f.circle([0.0; 3], Z, X, 0.5);
    let c1 = f.circle([0.0, 0.0, 2.0], Z, X, 0.5);
    let e0 = f.edge(a, a, Some(c0), true);
    let e1 = f.edge(b, b, Some(c1), true);
    let surface = side(&mut f);
    let side = if seam {
        let up = f.edge(a, b, None, true);
        let l = f.ring(&[(e0, true), (up, true), (e1, false), (up, false)]);
        f.face(&[l], surface, same)
    } else {
        let (l0, l1) = (f.ring(&[(e0, true)]), f.ring(&[(e1, false)]));
        f.face(&[l0, l1], surface, same)
    };
    let (l0, l1) = (f.ring(&[(e0, false)]), f.ring(&[(e1, true)]));
    let (p0, p1) = (f.plane([0.0; 3], DOWN, X), f.plane([0.0, 0.0, 2.0], Z, X));
    let (f0, f1) = (f.face(&[l0], p0, true), f.face(&[l1], p1, true));
    check(name, &f.model(&[side, f0, f1]), PI * 0.25 * 2.0);
}

#[test]
fn cylinders() {
    for seam in [true, false] {
        let round = |f: &mut File| {
            let a = f.axes([0.0; 3], Z, X);
            f.put(format!("IFCCYLINDRICALSURFACE(#{a},0.5)"))
        };
        cylinder(&format!("cylinder {seam}"), round, seam, true);
        // Seen from another side, and upside down: its height counts downwards.
        let turned = |f: &mut File| {
            let a = f.axes([0.0, 0.0, 5.0], DOWN, Y);
            f.put(format!("IFCCYLINDRICALSURFACE(#{a},0.5)"))
        };
        cylinder(&format!("turned {seam}"), turned, seam, true);
        let swept = |f: &mut File| {
            let c = f.circle([0.0; 3], Z, X, 0.5);
            let p = f.put(format!("IFCARBITRARYCLOSEDPROFILEDEF(.CURVE.,$,#{c})"));
            let (d, a) = (f.dir(Z), f.axes([0.0; 3], Z, X));
            f.put(format!("IFCSURFACEOFLINEAREXTRUSION(#{p},#{a},#{d},1.)"))
        };
        cylinder(&format!("swept {seam}"), swept, seam, true);
        let revolved = |f: &mut File| {
            let (p, d) = (f.point([0.5, 0.0, 0.7]), f.dir(Z));
            let v = f.put(format!("IFCVECTOR(#{d},3.)"));
            let c = f.put(format!("IFCLINE(#{p},#{v})"));
            let p = f.put(format!("IFCARBITRARYOPENPROFILEDEF(.CURVE.,$,#{c})"));
            let o = f.point([0.0; 3]);
            let a = f.put(format!("IFCAXIS1PLACEMENT(#{o},#{d})"));
            let w = f.axes([0.0; 3], Z, X);
            f.put(format!("IFCSURFACEOFREVOLUTION(#{p},#{w},#{a})"))
        };
        cylinder(&format!("revolved {seam}"), revolved, seam, true);
        // A full circle as four rational pieces; the second time facing inwards.
        for inward in [false, true] {
            let nurbs = |f: &mut File| {
                let (w, r) = (FRAC_1_SQRT_2, 0.5);
                let ring: [(f64, f64); 9] = [
                    (r, 0.0),
                    (r, r),
                    (0.0, r),
                    (-r, r),
                    (-r, 0.0),
                    (-r, -r),
                    (0.0, -r),
                    (r, -r),
                    (r, 0.0),
                ];
                let mut rows = Vec::new();
                for i in 0..9 {
                    let (x, y) = ring[if inward { 8 - i } else { i }];
                    let l = [f.point([x, y, 0.0]), f.point([x, y, 2.0])];
                    rows.push(File::list(&l));
                }
                let weights: Vec<String> = (0..9)
                    .map(|i| File::numbers(&[if i % 2 == 0 { 1.0 } else { w }; 2]))
                    .collect();
                f.put(format!(
                    "IFCRATIONALBSPLINESURFACEWITHKNOTS(2,1,({}),.UNSPECIFIED.,.T.,.F.,.F.,(3,2,2,2,3),(2,2),(0.,1.,2.,3.,4.),(0.,1.),.UNSPECIFIED.,({}))",
                    rows.join(","),
                    weights.join(",")
                ))
            };
            cylinder(&format!("nurbs {seam} {inward}"), nurbs, seam, !inward);
        }
    }
}

#[test]
fn spheres() {
    let r = 0.7;
    let volume = 4.0 / 3.0 * PI * r * r * r;
    let ball = |f: &mut File| {
        let a = f.axes([0.0; 3], Z, X);
        f.put(format!("IFCSPHERICALSURFACE(#{a},{r:?})"))
    };
    // Whole, with only a point as its border.
    let mut f = File::default();
    let s = ball(&mut f);
    let v = f.vertex([0.0, 0.0, r]);
    let l = f.put(format!("IFCVERTEXLOOP(#{v})"));
    let face = f.face(&[l], s, true);
    check("ball", &f.model(&[face]), volume);
    // Two halves, above and below the equator.
    let mut f = File::default();
    let s = ball(&mut f);
    let c = f.circle([0.0; 3], Z, X, r);
    let e = f.edge([r, 0.0, 0.0], [r, 0.0, 0.0], Some(c), true);
    let (up, down) = (f.ring(&[(e, true)]), f.ring(&[(e, false)]));
    let faces = [f.face(&[up], s, true), f.face(&[down], s, true)];
    check("halves", &f.model(&faces), volume);
    // Segments from pole to pole: halves, and a narrow and a wide one.
    for angle in [PI, 1.0, 5.0] {
        let mut f = File::default();
        let s = ball(&mut f);
        let (n, p) = ([0.0, 0.0, r], [0.0, 0.0, -r]);
        // From the south pole to the north pole.
        let line = |f: &mut File, a: f64| {
            let c = f.circle(
                [0.0; 3],
                [a.sin(), -a.cos(), 0.0],
                [a.cos(), a.sin(), 0.0],
                r,
            );
            f.edge(p, n, Some(c), true)
        };
        let (a, b) = (line(&mut f, 0.0), line(&mut f, angle));
        let l0 = f.ring(&[(a, false), (b, true)]);
        let l1 = f.ring(&[(b, false), (a, true)]);
        let faces = [f.face(&[l0], s, true), f.face(&[l1], s, true)];
        check(&format!("segments {angle}"), &f.model(&faces), volume);
    }
}

#[test]
fn cones_and_tori() {
    // A cone: a line that turns, down to a point.
    let mut f = File::default();
    let (r, h) = (0.5, 1.5);
    let c = f.circle([0.0; 3], Z, X, r);
    let e = f.edge([r, 0.0, 0.0], [r, 0.0, 0.0], Some(c), true);
    let tip = f.vertex([0.0, 0.0, h]);
    let tip = f.put(format!("IFCVERTEXLOOP(#{tip})"));
    let (p, d) = (f.point([r, 0.0, 0.0]), f.dir([-r, 0.0, h]));
    let v = f.put(format!("IFCVECTOR(#{d},1.)"));
    let line = f.put(format!("IFCLINE(#{p},#{v})"));
    let p = f.put(format!("IFCARBITRARYOPENPROFILEDEF(.CURVE.,$,#{line})"));
    let (o, z) = (f.point([0.0; 3]), f.dir(Z));
    let a = f.put(format!("IFCAXIS1PLACEMENT(#{o},#{z})"));
    let w = f.axes([0.0; 3], Z, X);
    let s = f.put(format!("IFCSURFACEOFREVOLUTION(#{p},#{w},#{a})"));
    let (up, down) = (f.ring(&[(e, true)]), f.ring(&[(e, false)]));
    let base = f.plane([0.0; 3], DOWN, X);
    let faces = [f.face(&[up, tip], s, true), f.face(&[down], base, true)];
    check("cone", &f.model(&faces), PI * r * r * h / 3.0);

    // A pipe bend, and a whole ring.
    let (a, b) = (1.0, 0.2);
    let torus = |f: &mut File| {
        let w = f.axes([0.0; 3], Z, X);
        f.put(format!("IFCTOROIDALSURFACE(#{w},{a:?},{b:?})"))
    };
    for angle in [PI / 2.0, 4.0] {
        let mut f = File::default();
        let s = torus(&mut f);
        // Around the tube: from outside over the top.
        let end = |f: &mut File, t: f64| {
            let (x, z) = ([t.cos(), t.sin(), 0.0], [t.sin(), -t.cos(), 0.0]);
            let c = f.circle(x.map(|v| v * a), z, x, b);
            let v = x.map(|v| v * (a + b));
            (f.edge(v, v, Some(c), true), x, z)
        };
        let ((e0, x0, z0), (e1, x1, z1)) = (end(&mut f, 0.0), end(&mut f, angle));
        let (l0, l1) = (f.ring(&[(e0, false)]), f.ring(&[(e1, true)]));
        let tube = f.face(&[l0, l1], s, true);
        let (l0, l1) = (f.ring(&[(e0, true)]), f.ring(&[(e1, false)]));
        let p0 = f.plane(x0.map(|v| v * a), z0, x0);
        let p1 = f.plane(x1.map(|v| v * a), z1.map(|v| -v), x1);
        let faces = [tube, f.face(&[l0], p0, true), f.face(&[l1], p1, true)];
        check(
            &format!("bend {angle}"),
            &f.model(&faces),
            PI * b * b * a * angle,
        );
    }
    let mut f = File::default();
    let s = torus(&mut f);
    let v = [a + b, 0.0, 0.0];
    let c = f.circle([0.0; 3], Z, X, a + b);
    let around = f.edge(v, v, Some(c), true);
    let c = f.circle([a, 0.0, 0.0], [0.0, -1.0, 0.0], X, b);
    let tube = f.edge(v, v, Some(c), true);
    let l = f.ring(&[(around, true), (tube, true), (around, false), (tube, false)]);
    let faces = [f.face(&[l], s, true)];
    check("ring", &f.model(&faces), PI * b * b * a * 2.0 * PI);
}

/// A cylinder with a pocket in its side: a hole in a curved face, with a curved floor.
#[test]
fn a_pocket_in_a_cylinder() {
    let (r, s, h) = (0.5, 0.4, 2.0);
    // Across the place where the angles start again, too.
    for (from, to) in [(0.4, 1.7), (-0.5, 0.8), (2.5, 3.9)] {
        let mut f = File::default();
        let at = |t: f64, r: f64, z: f64| [r * t.cos(), r * t.sin(), z];
        let (za, zb) = (0.6, 1.3);
        let w = f.axes([0.0; 3], Z, X);
        let outer = f.put(format!("IFCCYLINDRICALSURFACE(#{w},{r:?})"));
        let floor = f.put(format!("IFCCYLINDRICALSURFACE(#{w},{s:?})"));
        let c0 = f.circle([0.0; 3], Z, X, r);
        let c1 = f.circle([0.0, 0.0, h], Z, X, r);
        let (v0, v1) = ([r, 0.0, 0.0], [r, 0.0, h]);
        let (e0, e1) = (
            f.edge(v0, v0, Some(c0), true),
            f.edge(v1, v1, Some(c1), true),
        );
        let arc = |f: &mut File, r: f64, z: f64| {
            let c = f.circle([0.0, 0.0, z], Z, X, r);
            f.edge(at(from, r, z), at(to, r, z), Some(c), true)
        };
        let [oa, ob, ia, ib] = [(r, za), (r, zb), (s, za), (s, zb)].map(|x| arc(&mut f, x.0, x.1));
        let mut straight = |a: P, b: P| f.edge(a, b, None, true);
        let up = [(from, r), (to, r), (from, s), (to, s)];
        let [of, ot, i_f, it] = up.map(|(t, r)| straight(at(t, r, za), at(t, r, zb)));
        let deep = [(from, za), (to, za), (from, zb), (to, zb)];
        let [dfa, dta, dfb, dtb] = deep.map(|(t, z)| straight(at(t, r, z), at(t, s, z)));
        let l0 = f.ring(&[(e0, true)]);
        let l1 = f.ring(&[(e1, false)]);
        // Holes run clockwise.
        let hole = f.ring(&[(of, true), (ob, true), (ot, false), (oa, false)]);
        let bottom = f.ring(&[(ia, true), (it, true), (ib, false), (i_f, false)]);
        let mut faces = vec![
            f.face(&[l0, l1, hole], outer, true),
            f.face(&[bottom], floor, true),
        ];
        let l = f.ring(&[(e0, false)]);
        let p = f.plane([0.0; 3], DOWN, X);
        faces.push(f.face(&[l], p, true));
        let l = f.ring(&[(e1, true)]);
        let p = f.plane([0.0, 0.0, h], Z, X);
        faces.push(f.face(&[l], p, true));
        // The four walls.
        let below = f.ring(&[(oa, true), (dta, true), (ia, false), (dfa, false)]);
        let p = f.plane([0.0, 0.0, za], Z, X);
        faces.push(f.face(&[below], p, true));
        let above = f.ring(&[(dfb, true), (ib, true), (dtb, false), (ob, false)]);
        let p = f.plane([0.0, 0.0, zb], DOWN, X);
        faces.push(f.face(&[above], p, true));
        let first = f.ring(&[(dfa, true), (i_f, true), (dfb, false), (of, false)]);
        let p = f.plane(at(from, r, za), [-from.sin(), from.cos(), 0.0], Z);
        faces.push(f.face(&[first], p, true));
        let last = f.ring(&[(ot, true), (dtb, true), (it, false), (dta, false)]);
        let p = f.plane(at(to, r, za), [to.sin(), -to.cos(), 0.0], Z);
        faces.push(f.face(&[last], p, true));
        let volume = PI * r * r * h - 0.5 * (r * r - s * s) * (to - from) * (zb - za);
        check(&format!("pocket {from}"), &f.model(&faces), volume);
    }
}

/// A block with a wavy top.
#[test]
fn a_free_surface() {
    let z = [
        [1.0, 1.6, 0.4, 1.0],
        [1.2, 2.4, 0.3, 0.8],
        [0.7, 1.9, 1.2, 1.3],
        [1.0, 0.5, 1.5, 1.1],
    ];
    let mut f = File::default();
    let at = |i: usize, j: usize| [i as f64, j as f64 * 2.0 / 3.0, z[i][j]];
    let rows: Vec<String> = (0..4)
        .map(|i| {
            let l: Vec<usize> = (0..4).map(|j| f.point(at(i, j))).collect();
            File::list(&l)
        })
        .collect();
    let top = f.put(format!(
        "IFCBSPLINESURFACEWITHKNOTS(3,3,({}),.UNSPECIFIED.,.F.,.F.,.F.,(4,4),(4,4),(0.,1.),(0.,1.),.UNSPECIFIED.)",
        rows.join(",")
    ));
    let wave = |f: &mut File, l: [(usize, usize); 4]| {
        let p: Vec<usize> = l.iter().map(|&(i, j)| f.point(at(i, j))).collect();
        let c = f.put(format!(
            "IFCBSPLINECURVEWITHKNOTS(3,{},.UNSPECIFIED.,.F.,.F.,(4,4),(0.,1.),.UNSPECIFIED.)",
            File::list(&p)
        ));
        f.edge(at(l[0].0, l[0].1), at(l[3].0, l[3].1), Some(c), true)
    };
    // Around the top, counter-clockwise from above.
    let round = [(0, 0), (3, 0), (3, 3), (0, 3)];
    let t = [
        wave(&mut f, [(0, 0), (1, 0), (2, 0), (3, 0)]),
        wave(&mut f, [(3, 0), (3, 1), (3, 2), (3, 3)]),
        wave(&mut f, [(3, 3), (2, 3), (1, 3), (0, 3)]),
        wave(&mut f, [(0, 3), (0, 2), (0, 1), (0, 0)]),
    ];
    let low = |c: (usize, usize)| {
        let p = at(c.0, c.1);
        [p[0], p[1], 0.0]
    };
    let b: Vec<usize> = (0..4)
        .map(|k| f.edge(low(round[k]), low(round[(k + 1) % 4]), None, true))
        .collect();
    let u: Vec<usize> = (0..4)
        .map(|k| f.edge(low(round[k]), at(round[k].0, round[k].1), None, true))
        .collect();
    let l = f.ring(&[(t[0], true), (t[1], true), (t[2], true), (t[3], true)]);
    let mut faces = vec![f.face(&[l], top, true)];
    let l = f.ring(&[(b[3], false), (b[2], false), (b[1], false), (b[0], false)]);
    let p = f.plane([0.0; 3], DOWN, X);
    faces.push(f.face(&[l], p, true));
    let out: [P; 4] = [[0.0, -1.0, 0.0], X, Y, [-1.0, 0.0, 0.0]];
    for k in 0..4 {
        let n = (k + 1) % 4;
        let l = f.ring(&[(b[k], true), (u[n], true), (t[k], false), (u[k], false)]);
        let p = f.plane(low(round[k]), out[k], Z);
        faces.push(f.face(&[l], p, true));
    }
    let mean = z.iter().flatten().sum::<f64>() / 16.0;
    let n = check("wave", &f.model(&faces), 3.0 * 2.0 * mean);
    assert!((100..5000).contains(&n), "{n}");
}
