//! The axes of grids and of roads, as lines with their names.

use crate::geometry::Ctx;
use crate::model::Model;
use crate::step::Value;
use glam::DVec3;

/// Sides of a full circle in a grid.
const ROUND: usize = 360;

pub struct Axis {
    /// The grid or alignment it belongs to.
    pub product: u32,
    /// Of a road or railway, not of a grid.
    pub road: bool,
    pub name: String,
    /// In the coordinates and the unit of the file.
    pub points: Vec<DVec3>,
}

#[derive(Default)]
pub struct Axes {
    pub list: Vec<Axis>,
    /// Axes, or roads, whose line is not in the file or (partly) of a kind that is not known.
    pub missing: usize,
}

/// Reads all grids and road axes of a file.
pub fn read(m: &Model) -> Axes {
    let mut out = Axes::default();
    let mut cx = None;
    for (k, p) in m.products[..m.in_file().1].iter().enumerate() {
        let road = match m.type_name(p.rec) {
            "IFCGRID" => false,
            "IFCALIGNMENT" => true,
            _ => continue,
        };
        // (Most files have none: then nothing else is read.)
        let cx = cx.get_or_insert_with(|| Ctx::new(m).finer(ROUND));
        let mut uns = Vec::new();
        let place = cx.named(p.rec, "ObjectPlacement");
        let place = place.map(|x| cx.place(x, &mut uns, 0)).unwrap_or_default();
        uns.clear();
        let mut add = |name: String, points: Vec<DVec3>| {
            let points = points.iter().map(|&q| place.transform_point3(q));
            let points = thinned(points.collect(), 2e-3 / cx.unit.max(1e-12));
            let good = points.len() > 1;
            if good {
                out.list.push(Axis {
                    product: k as u32,
                    road,
                    name,
                    points,
                });
            }
            good
        };
        if road {
            let lines = road_lines(cx, p.rec);
            let mut all = !lines.is_empty();
            for l in lines {
                let line = cx.line(l, &mut uns);
                all &= add(p.name.to_string(), line.iter().map(|x| x.1).collect());
            }
            // (Rails without their tilt are in the right place.)
            let strange = |t: &u16| m.class_name(*t).to_uppercase() != "IFCSEGMENTEDREFERENCECURVE";
            out.missing += (!all || uns.iter().any(strange)) as usize;
            continue;
        }
        for name in ["UAxes", "VAxes", "WAxes"] {
            for a in cx.refs(cx.attr(p.rec, name).as_ref()) {
                let tag = cx.attr(a, "AxisTag").and_then(|v| v.as_str());
                let curve = cx.named(a, "AxisCurve");
                let mut points = curve.map_or(Vec::new(), |c| cx.chain(c, &mut uns));
                if cx.attr(a, "SameSense") == Some(Value::Enum("F".into())) {
                    points.reverse();
                }
                out.missing += !add(tag.unwrap_or_default(), points) as usize;
            }
        }
    }
    out
}

/// The curves of a road: with heights if there are any, else those on the map.
fn road_lines(cx: &Ctx, rec: u32) -> Vec<u32> {
    // (An attribute of its own in the first versions of roads in the standard.)
    if let Some(c) = cx.named(rec, "Axis") {
        return vec![c];
    }
    let Some(shape) = cx.named(rec, "Representation") else {
        return Vec::new();
    };
    let shapes = cx.refs(cx.attr(shape, "Representations").as_ref());
    let kind = |&r: &u32| {
        let name = cx.attr(r, "RepresentationIdentifier");
        match name.and_then(|v| v.as_str()).as_deref() {
            Some("Axis") => 0,
            Some("FootPrint") => 1,
            _ => 2,
        }
    };
    let best = shapes.into_iter().min_by_key(kind);
    best.map_or(Vec::new(), |r| cx.refs(cx.attr(r, "Items").as_ref()))
}

/// Without the points that make less than `off` difference.
pub(crate) fn thinned(points: Vec<DVec3>, off: f64) -> Vec<DVec3> {
    let Some(last) = points.len().checked_sub(1) else {
        return points;
    };
    let mut keep = vec![false; points.len()];
    (keep[0], keep[last]) = (true, true);
    let mut todo = vec![(0, last)];
    while let Some((a, b)) = todo.pop() {
        let (p, way) = (points[a], points[b] - points[a]);
        let far = |q: DVec3| {
            let t = (q - p).dot(way) / way.length_squared().max(1e-300);
            q.distance(p + way * t.clamp(0.0, 1.0))
        };
        let most = (a + 1..b).map(|i| (far(points[i]), i));
        if let Some((d, i)) = most.max_by(|x, y| x.0.total_cmp(&y.0)) {
            if d > off {
                keep[i] = true;
                todo.extend([(a, i), (i, b)]);
            }
        }
    }
    let kept = points.into_iter().zip(keep).filter(|x| x.1);
    let mut out: Vec<DVec3> = kept.map(|x| x.0).collect();
    out.dedup();
    out
}
