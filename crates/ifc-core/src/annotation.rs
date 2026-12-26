//! What annotations draw: lines, points, filled areas and texts.

use crate::axes::thinned;
use crate::geometry::{clean_ring, rings, triangulate, Ctx, Mesh, Polygon};
use crate::loose::open;
use crate::model::Model;
use crate::step::Value;
use glam::{DMat4, DVec2, DVec3};
use rayon::prelude::*;
use rustc_hash::FxHashMap;

/// Sides of a full circle.
const ROUND: usize = 90;

/// In the coordinates and the unit of the file. Colours are 0xBBGGRR; None: the file gives none.
#[derive(Default)]
pub struct Drawn {
    /// The annotation it belongs to.
    pub product: u32,
    /// Lines; a point is one with the same place twice.
    pub lines: Vec<(Option<u32>, Vec<DVec3>)>,
    /// Points and triangles.
    pub areas: Vec<(Option<u32>, Vec<DVec3>, Vec<u32>)>,
    pub texts: Vec<Text>,
}

pub struct Text {
    pub text: String,
    pub color: Option<u32>,
    /// Letters stand on the x axis of this and are 1 high.
    pub place: DMat4,
    /// Which point of the text is at the zero point: 0 left, 1 right.
    pub across: f64,
    /// 0 below, 1 above. None: the foot of the first line of letters.
    pub up: Option<f64>,
}

#[derive(Default)]
pub struct Annotations {
    pub list: Vec<Drawn>,
    /// Annotations that are not in the list, or not completely.
    pub missing: usize,
}

impl Annotations {
    /// A place where something is.
    pub fn first_place(&self) -> Option<DVec3> {
        let d = self.list.first()?;
        let line = d.lines.first().map(|l| l.1[0]);
        let area = || d.areas.first().map(|a| a.1[0]);
        let text = || d.texts.first().map(|t| t.place.w_axis.truncate());
        line.or_else(area).or_else(text)
    }
}

/// How something is drawn.
#[derive(Clone, Copy, Default)]
struct Style {
    line: Option<u32>,
    letters: Option<u32>,
    area: Option<u32>,
    /// Of letters, in the unit of the file.
    height: Option<f64>,
    /// That of a mapped item: it counts more than those of the items in it.
    fixed: bool,
}

impl Style {
    /// This one, and what it does not say from the other.
    fn or(self, o: Style) -> Style {
        Style {
            line: self.line.or(o.line),
            letters: self.letters.or(o.letters),
            area: self.area.or(o.area),
            height: self.height.or(o.height),
            fixed: self.fixed || o.fixed,
        }
    }

    /// For an item that has this style of its own, in something with the style `o`.
    fn within(self, o: Style) -> Style {
        match o.fixed {
            true => o.or(self),
            false => self.or(o),
        }
    }
}

/// Reads all annotations of a file.
pub fn read(m: &Model) -> Annotations {
    let products = m.products[..m.in_file().1].iter().enumerate();
    let products = products.filter(|(_, p)| m.type_name(p.rec) == "IFCANNOTATION");
    let products: Vec<(u32, u32)> = products.map(|(k, p)| (k as u32, p.rec)).collect();
    // (Most files have none: then nothing else is read.)
    if products.is_empty() {
        return Annotations::default();
    }
    let cx = Ctx::new(m).finer(ROUND);
    let mut styled: FxHashMap<u32, u32> = FxHashMap::default();
    for i in 0..m.len() as u32 {
        if m.type_name(i) == "IFCSTYLEDITEM" {
            if let Some(item) = cx.named(i, "Item") {
                styled.entry(item).or_insert(i);
            }
        }
    }
    let read = Read { cx, styled };
    let all: Vec<(Drawn, bool)> = products
        .into_par_iter()
        .map(|(k, rec)| read.product(k, rec))
        .collect();
    let mut out = Annotations::default();
    for (d, whole) in all {
        out.missing += !whole as usize;
        if !(d.lines.is_empty() && d.areas.is_empty() && d.texts.is_empty()) {
            out.list.push(d);
        }
    }
    out
}

struct Read<'m> {
    cx: Ctx<'m>,
    /// The style of an item.
    styled: FxHashMap<u32, u32>,
}

impl Read<'_> {
    /// And whether all of it is known.
    fn product(&self, k: u32, rec: u32) -> (Drawn, bool) {
        let cx = &self.cx;
        let mut out = Drawn {
            product: k,
            ..Default::default()
        };
        let mut uns = Vec::new();
        let place = cx.named(rec, "ObjectPlacement");
        let place = place.map(|x| cx.place(x, &mut uns, 0)).unwrap_or_default();
        uns.clear();
        let shape = cx.named(rec, "Representation");
        let shapes = shape.map(|s| cx.refs(cx.attr(s, "Representations").as_ref()));
        // The same for another scale of a drawing is not drawn twice.
        let mut done: Vec<String> = Vec::new();
        for r in shapes.unwrap_or_default() {
            let kind = cx.attr(r, "RepresentationIdentifier");
            let kind = kind.and_then(|v| v.as_str()).unwrap_or_default();
            if kind == "Box" || done.contains(&kind) {
                continue;
            }
            done.push(kind);
            let scale = cx.named(r, "ContextOfItems");
            let scale = scale.and_then(|c| cx.attr(c, "TargetScale")?.as_f64());
            let mut one = One {
                read: self,
                out: &mut out,
                uns: &mut uns,
                scale: scale.filter(|x| *x > 0.0 && *x < 1.0),
            };
            for i in cx.refs(cx.attr(r, "Items").as_ref()) {
                one.item(i, &place, Style::default(), 0);
            }
        }
        (out, uns.is_empty())
    }

    fn color(&self, idx: u32) -> Option<u32> {
        let cx = &self.cx;
        match cx.tn(idx) {
            "IFCCOLOURRGB" => {
                let part = |n: &str| {
                    let v = cx.attr(idx, n).and_then(|v| v.as_f64()).unwrap_or(0.0);
                    (v.clamp(0.0, 1.0) * 255.0).round() as u32
                };
                Some(part("Red") | part("Green") << 8 | part("Blue") << 16)
            }
            "IFCDRAUGHTINGPREDEFINEDCOLOUR" => {
                let name = cx.attr(idx, "Name")?.as_str()?.to_lowercase();
                Some(match name.as_str() {
                    "black" => 0,
                    "red" => 0x0000ff,
                    "green" => 0x00ff00,
                    "blue" => 0xff0000,
                    "yellow" => 0x00ffff,
                    "magenta" => 0xff00ff,
                    "cyan" => 0xffff00,
                    "white" => 0xffffff,
                    _ => return None,
                })
            }
            _ => None,
        }
    }

    /// What a list of styles says; the first one counts.
    fn style(&self, styles: Vec<u32>, depth: u32) -> Style {
        let cx = &self.cx;
        let mut out = Style::default();
        for s in styles {
            let color = |idx: u32, n: &str| cx.named(idx, n).and_then(|c| self.color(c));
            out = out.or(match cx.tn(s) {
                "IFCPRESENTATIONSTYLEASSIGNMENT" if depth < 4 => {
                    self.style(cx.refs(cx.attr(s, "Styles").as_ref()), depth + 1)
                }
                "IFCCURVESTYLE" => Style {
                    line: color(s, "CurveColour"),
                    ..Default::default()
                },
                "IFCTEXTSTYLE" => {
                    let look = cx.named(s, "TextCharacterAppearance");
                    let font = cx.named(s, "TextFontStyle");
                    let size = font.and_then(|f| cx.attr(f, "FontSize"));
                    let size = size.filter(|v| match v {
                        Value::Typed(t, _) => t.ends_with("LENGTHMEASURE"),
                        _ => true,
                    });
                    let boxed = cx.named(s, "TextStyle");
                    let boxed = boxed.and_then(|b| cx.attr(b, "BoxHeight"));
                    let size = size.or(boxed).and_then(|v| v.as_f64());
                    Style {
                        letters: look.and_then(|l| color(l, "Colour")),
                        height: size.filter(|x| *x > 0.0),
                        ..Default::default()
                    }
                }
                "IFCFILLAREASTYLE" => {
                    let fill = cx.refs(cx.attr(s, "FillStyles").as_ref()).into_iter();
                    let hatch = |f: u32| {
                        let line = cx.named(f, "HatchLineAppearance")?;
                        color(line, "CurveColour")
                    };
                    Style {
                        area: fill.clone().find_map(|f| self.color(f)).or_else(|| {
                            let mut fill = fill;
                            fill.find_map(hatch)
                        }),
                        ..Default::default()
                    }
                }
                "IFCSURFACESTYLE" => Style {
                    area: cx.style_color(s, 0).map(|c| c & 0xffffff),
                    ..Default::default()
                },
                _ => Style::default(),
            });
        }
        out
    }
}

/// One representation of an annotation.
struct One<'a, 'm> {
    read: &'a Read<'m>,
    out: &'a mut Drawn,
    uns: &'a mut Vec<u16>,
    /// Of the drawing it was made for.
    scale: Option<f64>,
}

impl One<'_, '_> {
    fn item(&mut self, idx: u32, xf: &DMat4, style: Style, depth: u32) {
        let cx = &self.read.cx;
        if depth > 16 {
            return;
        }
        let own = self.read.styled.get(&idx);
        let own = own.map(|&s| cx.refs(cx.attr(s, "Styles").as_ref()));
        let has_own = own.is_some();
        let style = own.map_or(style, |s| self.read.style(s, 0).within(style));
        let list = |n: &str| cx.refs(cx.attr(idx, n).as_ref());
        match cx.tn(idx) {
            "IFCGEOMETRICSET" | "IFCGEOMETRICCURVESET" => {
                for e in list("Elements") {
                    self.item(e, xf, style, depth + 1);
                }
            }
            "IFCDRAUGHTINGCALLOUT"
            | "IFCDIMENSIONCURVEDIRECTEDCALLOUT"
            | "IFCLINEARDIMENSION"
            | "IFCANGULARDIMENSION"
            | "IFCDIAMETERDIMENSION"
            | "IFCRADIUSDIMENSION"
            | "IFCSTRUCTUREDDIMENSIONCALLOUT" => {
                for e in list("Contents") {
                    self.item(e, xf, style, depth + 1);
                }
            }
            // An item with its style, up to IFC2X3.
            "IFCSTYLEDITEM"
            | "IFCANNOTATIONCURVEOCCURRENCE"
            | "IFCDIMENSIONCURVE"
            | "IFCPROJECTIONCURVE"
            | "IFCANNOTATIONTEXTOCCURRENCE"
            | "IFCANNOTATIONFILLAREAOCCURRENCE"
            | "IFCANNOTATIONSURFACEOCCURRENCE"
            | "IFCANNOTATIONSURFACE" => {
                let own = self.read.style(list("Styles"), 0);
                if let Some(i) = cx.named(idx, "Item") {
                    self.item(i, xf, own.within(style), depth + 1);
                }
            }
            "IFCMAPPEDITEM" => {
                let Some((map, way)) = cx.mapped(idx) else {
                    return;
                };
                let style = Style {
                    fixed: style.fixed || has_own,
                    ..style
                };
                if let Some(r) = cx.named(map, "MappedRepresentation") {
                    for i in cx.refs(cx.attr(r, "Items").as_ref()) {
                        self.item(i, &(*xf * way), style, depth + 1);
                    }
                }
            }
            "IFCCARTESIANPOINT" => {
                if let Some(p) = cx.point(idx) {
                    let p = xf.transform_point3(p);
                    self.out.lines.push((style.line, vec![p, p]));
                }
            }
            "IFCANNOTATIONFILLAREA" => {
                let outer = cx.named(idx, "OuterBoundary");
                let inner = list("InnerBoundaries");
                let loops = outer.into_iter().chain(inner);
                let ring = |c| {
                    let l = cx.chain(c, self.uns).into_iter();
                    open(l.map(|p| xf.transform_point3(p)).collect())
                };
                let loops: Vec<Vec<DVec3>> = loops.map(ring).collect();
                let mut mesh = Mesh::default();
                mesh.add_face(&loops);
                self.area(idx, style.area, mesh);
            }
            "IFCTEXTLITERAL" | "IFCTEXTLITERALWITHEXTENT" => self.text(idx, xf, style),
            t if is_curve(t) => {
                let before = self.uns.len();
                let points = cx.chain(idx, self.uns).into_iter();
                let points = points.map(|p| xf.transform_point3(p)).collect();
                let points = thinned(points, 1e-3 / cx.unit.max(1e-12));
                if points.len() > 1 {
                    self.out.lines.push((style.line, points));
                } else if self.uns.len() == before {
                    self.unknown(idx);
                }
            }
            // Surfaces and solids.
            _ => {
                let mut mesh = Mesh::default();
                cx.item(idx, xf, &mut mesh, self.uns, 0);
                self.area(idx, style.area, mesh);
            }
        }
    }

    fn unknown(&mut self, idx: u32) {
        self.uns.push(self.read.cx.m.recs[idx as usize].ty);
    }

    fn area(&mut self, idx: u32, color: Option<u32>, mesh: Mesh) {
        if mesh.indices.is_empty() {
            return self.unknown(idx);
        }
        self.out.areas.push((color, mesh.positions, mesh.indices));
    }

    fn text(&mut self, idx: u32, xf: &DMat4, style: Style) {
        let cx = &self.read.cx;
        let words = |n: &str| cx.attr(idx, n).and_then(|v| v.as_str());
        let mut text = words("Literal").unwrap_or_default();
        text = text.replace("\r\n", "\n").replace('\r', "\n");
        if text.trim().is_empty() {
            return;
        }
        let path = match cx.attr(idx, "Path") {
            Some(Value::Enum(p)) => p.to_string(),
            _ => String::new(),
        };
        let letters = |s: &str| s.chars().map(String::from).collect::<Vec<_>>();
        match path.as_str() {
            "DOWN" => text = letters(&text).join("\n"),
            "UP" => {
                let mut l = letters(&text);
                l.reverse();
                text = l.join("\n");
            }
            _ => {}
        }
        let rows = text.split('\n').count() as f64;
        let longest = text.split('\n').map(|l| l.chars().count()).max();
        let metre = 1.0 / cx.unit.max(1e-12);
        let extent = cx.named(idx, "Extent").and_then(|e| {
            let size = |n: &str| cx.attr(e, n).and_then(|v| v.as_f64());
            size("SizeInX").zip(size("SizeInY"))
        });
        // The box around it: lines are 1.2 times as high as letters, these about half as wide.
        let fits = extent.map(|(x, y)| {
            let wide = longest.unwrap_or(1).max(1) as f64 * 0.55;
            (y / rows / 1.2).min(x / wide)
        });
        let fits = fits.filter(|x| *x > 0.0);
        let height = match (style.height, self.scale) {
            // As large as on paper.
            (Some(h), Some(s)) if h < 0.01 * metre => h / s,
            (Some(h), None) if h < 0.01 * metre => fits.unwrap_or(h),
            (Some(h), _) => h,
            // As 2.5 mm on a drawing 1:100.
            (None, _) => fits.unwrap_or(0.25 * metre),
        };
        let place = cx.named(idx, "Placement").map(|p| cx.axis2(p));
        let place = *xf * place.unwrap_or_default() * DMat4::from_scale(DVec3::splat(height));
        let align = words("BoxAlignment").map(|a| a.to_lowercase());
        let side = |low: &str, high: &str| match &align {
            Some(a) if a.contains(low) => 0.0,
            Some(a) if a.contains(high) => 1.0,
            _ => 0.5,
        };
        let (across, up) = match align {
            Some(_) => (side("left", "right"), Some(side("bottom", "top"))),
            None => ((path == "LEFT") as u8 as f64, None),
        };
        self.out.texts.push(Text {
            text,
            color: style.letters,
            place,
            across,
            up,
        });
    }
}

pub(crate) fn is_curve(t: &str) -> bool {
    let known = [
        "IFCPOLYLINE",
        "IFCLINE",
        "IFCCIRCLE",
        "IFCELLIPSE",
        "IFCCLOTHOID",
        "IFCPCURVE",
        "IFCSURFACECURVE",
        "IFCINTERSECTIONCURVE",
        "IFCSEAMCURVE",
        "IFCCOMPOSITECURVEONSURFACE",
    ];
    known.contains(&t)
        || (t.ends_with("CURVE") || t.ends_with("CURVE2D") || t.ends_with("CURVE3D"))
        || t.starts_with("IFCBSPLINECURVE")
        || t.starts_with("IFCRATIONALBSPLINECURVE")
        || t.starts_with("IFCBEZIERCURVE")
}

/// Triangles, corner by corner, for the inside of outlines. Outlines within others are holes, and
/// those within holes are filled again.
pub fn filled(outlines: Vec<Vec<DVec2>>) -> Vec<DVec2> {
    let all = outlines.into_iter().map(clean_ring);
    let all: Vec<Vec<DVec2>> = all.filter(|l| l.len() > 2).collect();
    let within = |p: DVec2, l: &[DVec2]| {
        let mut sides = (0..l.len()).map(|i| (l[i], l[(i + 1) % l.len()]));
        let right = |(a, b): (DVec2, DVec2)| {
            (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x
        };
        sides.by_ref().filter(|s| right(*s)).count() % 2 == 1
    };
    let around: Vec<Vec<usize>> = (0..all.len())
        .map(|i| {
            let others = (0..all.len()).filter(|&k| k != i);
            others.filter(|&k| within(all[i][0], &all[k])).collect()
        })
        .collect();
    let mut out = Vec::new();
    for i in (0..all.len()).filter(|&i| around[i].len() % 2 == 0) {
        let hole = |&k: &usize| around[k].len() == around[i].len() + 1 && around[k].contains(&i);
        let holes = (0..all.len()).filter(hole).map(|k| all[k].clone());
        let p = Polygon {
            outer: all[i].clone(),
            holes: holes.collect(),
        };
        let corners: Vec<DVec2> = rings(&p).into_iter().flatten().copied().collect();
        out.extend(triangulate(&p).into_iter().map(|k| corners[k]));
    }
    out
}
