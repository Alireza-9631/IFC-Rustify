//! The 3D shapes as a glTF file (`.glb`), for web pages, office programs, games and headsets.
//!
//! Every element is a node with its name, class, tag and GlobalId. Shapes that are used many
//! times are written once.

use crate::geometry::{Geometry, MeshF, NO_COLOR};
use crate::model::Model;
use glam::DMat4;
use rustc_hash::FxHashMap;
use std::fmt::Write as _;
use std::io::{BufWriter, Write};
use std::path::Path;

/// One model.
pub struct Part<'a> {
    pub model: &'a Model,
    pub geometry: &'a Geometry,
    /// From the coordinates of the geometry to the common ones.
    pub place: DMat4,
    /// Per product: its colour as in [`Geometry::product_colors`]; None leaves it out.
    pub colors: Vec<Option<u32>>,
}

/// The colour of elements that have none.
const PLAIN: u32 = 0xb4b4b4;

#[derive(Debug, Default, PartialEq)]
pub struct Written {
    pub elements: usize,
    pub triangles: usize,
    pub bytes: u64,
}

fn quoted(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            c if c < ' ' => write!(out, "\\u{:04x}", c as u32).unwrap(),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Colours in the file are linear.
fn linear(c: u32) -> f64 {
    let c = (c & 0xff) as f64 / 255.0;
    match c <= 0.04045 {
        true => c / 12.92,
        false => ((c + 0.055) / 1.055).powf(2.4),
    }
}

fn material(out: &mut String, c: u32) {
    let solid = 1.0 - (c >> 24) as f64 / 255.0;
    write!(
        out,
        "{{\"pbrMetallicRoughness\":{{\"baseColorFactor\":[{:.4},{:.4},{:.4},{:.3}],\
         \"metallicFactor\":0,\"roughnessFactor\":0.8}},\"doubleSided\":true",
        linear(c),
        linear(c >> 8),
        linear(c >> 16),
        solid
    )
    .unwrap();
    if solid < 0.999 {
        out.push_str(",\"alphaMode\":\"BLEND\"");
    }
    out.push('}');
}

/// Column by column, as glTF wants it.
fn matrix(out: &mut String, m: DMat4) {
    out.push_str("\"matrix\":[");
    for (k, x) in m.to_cols_array().into_iter().enumerate() {
        if k > 0 {
            out.push(',');
        }
        write!(out, "{}", x as f32).unwrap();
    }
    out.push(']');
}

/// Indices in two bytes where that is enough.
fn short(m: &MeshF) -> bool {
    m.positions.len() < 0xffff
}

/// Lists in the file, separated by commas.
#[derive(Default)]
struct List {
    json: String,
    n: usize,
}

impl List {
    /// Starts another item; its number.
    fn next(&mut self) -> usize {
        if self.n > 0 {
            self.json.push(',');
        }
        self.n += 1;
        self.n - 1
    }
}

#[derive(Default)]
struct Builder<'a> {
    /// In the order in which they are written.
    meshes: Vec<&'a MeshF>,
    accessors: List,
    parts: List,
    materials: List,
    of_color: FxHashMap<u32, usize>,
    nodes: List,
    /// Bytes of the corners, of short indices and of long ones.
    sizes: [u64; 3],
}

impl<'a> Builder<'a> {
    /// The number of the first of the two accessors.
    fn shape(&mut self, m: &'a MeshF) -> usize {
        let (mut lo, mut hi) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
        for p in &m.positions {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        let at = self.accessors.next();
        write!(
            self.accessors.json,
            "{{\"bufferView\":0,\"byteOffset\":{},\"componentType\":5126,\"count\":{},\
             \"type\":\"VEC3\",\"min\":[{},{},{}],\"max\":[{},{},{}]}}",
            self.sizes[0],
            m.positions.len(),
            lo[0],
            lo[1],
            lo[2],
            hi[0],
            hi[1],
            hi[2]
        )
        .unwrap();
        self.sizes[0] += m.positions.len() as u64 * 12;
        let (view, kind, size) = match short(m) {
            true => (1, 5123, 2),
            false => (2, 5125, 4),
        };
        self.accessors.next();
        write!(
            self.accessors.json,
            "{{\"bufferView\":{view},\"byteOffset\":{},\"componentType\":{kind},\"count\":{},\
             \"type\":\"SCALAR\"}}",
            self.sizes[view],
            m.indices.len()
        )
        .unwrap();
        self.sizes[view] += m.indices.len() as u64 * size;
        self.meshes.push(m);
        at
    }

    fn mesh(&mut self, shape: usize, color: u32) -> usize {
        let all = &mut self.materials;
        let mat = *self.of_color.entry(color).or_insert_with(|| {
            let k = all.next();
            material(&mut all.json, color);
            k
        });
        let k = self.parts.next();
        write!(
            self.parts.json,
            "{{\"primitives\":[{{\"attributes\":{{\"POSITION\":{shape}}},\"indices\":{},\
             \"material\":{mat}}}]}}",
            shape + 1
        )
        .unwrap();
        k
    }

    fn node(&mut self, inside: &str) -> usize {
        let k = self.nodes.next();
        self.nodes.json.push('{');
        self.nodes.json.push_str(inside);
        self.nodes.json.push('}');
        k
    }

    fn parent(&mut self, children: &[usize], more: &str) -> usize {
        let list: Vec<String> = children.iter().map(|c| c.to_string()).collect();
        self.node(&format!("\"children\":[{}]{more}", list.join(",")))
    }
}

/// Writes the elements of some models. `unit`: metres per unit of the common coordinates;
/// `origin`: where their zero is in the world, in the same unit.
pub fn write(
    path: &Path,
    parts: &[Part],
    unit: f64,
    origin: [f64; 3],
    progress: &dyn Fn(f32),
) -> Result<Written, String> {
    let mut b = Builder::default();
    let mut done = Written::default();
    let mut models = Vec::new();
    for (n, part) in parts.iter().enumerate() {
        progress(n as f32 / parts.len() as f32 * 0.4);
        let (m, g) = (part.model, part.geometry);
        let color = |p: u32| {
            let c = part.colors.get(p as usize).copied().flatten()?;
            Some(if c == NO_COLOR { PLAIN } else { c })
        };
        let good = |s: &MeshF| {
            !s.indices.is_empty() && s.positions.iter().flatten().all(|x| x.is_finite())
        };
        // Nodes without a name yet, by product.
        let mut of: Vec<(u32, String)> = Vec::new();
        for (p, s) in g.inline.iter().filter(|x| good(&x.1)) {
            if let Some(c) = color(*p) {
                let shape = b.shape(s);
                of.push((*p, format!("\"mesh\":{}", b.mesh(shape, c))));
                done.triangles += s.triangles();
            }
        }
        let fine: Vec<bool> = g.shared.iter().map(|s| good(s)).collect();
        let mut shapes: FxHashMap<u32, usize> = FxHashMap::default();
        let mut meshes: FxHashMap<(u32, u32), usize> = FxHashMap::default();
        for i in &g.instances {
            let Some(c) = color(i.product).filter(|_| fine[i.shared as usize]) else {
                continue;
            };
            let s = &g.shared[i.shared as usize];
            let shape = *shapes.entry(i.shared).or_insert_with(|| b.shape(s));
            let mesh = meshes.entry((i.shared, c));
            let mesh = *mesh.or_insert_with(|| b.mesh(shape, c));
            let mut rows = [0.0; 16];
            for (k, x) in i.rows.iter().flatten().enumerate() {
                rows[k] = *x as f64;
            }
            rows[15] = 1.0;
            let mut text = format!("\"mesh\":{mesh},");
            matrix(&mut text, DMat4::from_cols_array(&rows).transpose());
            of.push((i.product, text));
            done.triangles += s.triangles();
        }
        of.sort_by_key(|x| x.0);
        let mut children = Vec::new();
        for all in of.chunk_by(|a, b| a.0 == b.0) {
            let p = &m.products[all[0].0 as usize];
            let mut more = String::from(",\"name\":");
            let name = p.name.trim();
            quoted(
                &mut more,
                if name.is_empty() {
                    m.class_name(p.class)
                } else {
                    name
                },
            );
            more.push_str(",\"extras\":{\"class\":");
            quoted(&mut more, m.class_name(p.class));
            for (key, t) in [("GlobalId", &p.guid), ("tag", &p.tag)] {
                if !t.is_empty() {
                    write!(more, ",\"{key}\":").unwrap();
                    quoted(&mut more, t);
                }
            }
            more.push('}');
            children.push(match all {
                [(_, one)] => b.node(&format!("{one}{more}")),
                _ => {
                    let parts: Vec<usize> = all.iter().map(|x| b.node(&x.1)).collect();
                    b.parent(&parts, &more)
                }
            });
            done.elements += 1;
        }
        if children.is_empty() {
            continue;
        }
        let mut more = String::from(",\"name\":");
        let name = m.path.file_name().unwrap_or_default().to_string_lossy();
        quoted(&mut more, &name);
        if part.place != DMat4::IDENTITY {
            more.push(',');
            matrix(&mut more, part.place);
        }
        models.push(b.parent(&children, &more));
    }
    if models.is_empty() {
        return Err("There is nothing to write: no element with a shape is chosen.".into());
    }
    // Metres, and Y is up.
    let mut more = String::from(",");
    let turn = DMat4::from_cols_array(&[
        unit, 0.0, 0.0, 0.0, 0.0, 0.0, -unit, 0.0, 0.0, unit, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ]);
    matrix(&mut more, turn);
    let [x, y, z] = origin.map(|x| x * unit);
    write!(more, ",\"extras\":{{\"originInMetres\":[{x},{y},{z}]}}").unwrap();
    let root = b.parent(&models, &more);

    // Everything starts at a multiple of 4.
    let padded = b.sizes.map(|s| s.next_multiple_of(4));
    let total: u64 = padded.iter().sum();
    let mut json =
        String::from("{\"asset\":{\"version\":\"2.0\",\"generator\":\"IFC-Rustify\"},\"scene\":0,");
    write!(
        json,
        "\"scenes\":[{{\"nodes\":[{root}]}}],\"nodes\":[{}],",
        b.nodes.json
    )
    .unwrap();
    write!(
        json,
        "\"meshes\":[{}],\"materials\":[{}],\"accessors\":[{}],\"bufferViews\":[",
        b.parts.json, b.materials.json, b.accessors.json
    )
    .unwrap();
    let (mut at, mut views) = (0, 0);
    for (k, size) in b.sizes.iter().enumerate() {
        // (An empty one is not allowed; the last one can be left out.)
        if *size == 0 && k == 2 {
            continue;
        }
        views += 1;
        if views > 1 {
            json.push(',');
        }
        let (target, stride) = match k {
            0 => (34962, ",\"byteStride\":12"),
            _ => (34963, ""),
        };
        // (Four bytes that nothing uses.)
        let (from, size) = if *size == 0 { (0, 4) } else { (at, *size) };
        write!(
            json,
            "{{\"buffer\":0,\"byteOffset\":{from},\"byteLength\":{size},\"target\":{target}{stride}}}"
        )
        .unwrap();
        at += padded[k];
    }
    write!(json, "],\"buffers\":[{{\"byteLength\":{total}}}]}}").unwrap();
    while json.len() % 4 != 0 {
        json.push(' ');
    }
    let all = 12 + 8 + json.len() as u64 + 8 + total;
    let Ok(length) = u32::try_from(all) else {
        return Err(format!(
            "It would be {:.1} GB, and glTF files end at 4 GB. Choose fewer elements.",
            all as f64 / 1e9
        ));
    };
    let body = |f: &mut dyn Write| -> std::io::Result<()> {
        let mut f = BufWriter::with_capacity(1 << 20, f);
        f.write_all(b"glTF")?;
        for x in [2, length, json.len() as u32] {
            f.write_all(&x.to_le_bytes())?;
        }
        f.write_all(b"JSON")?;
        f.write_all(json.as_bytes())?;
        f.write_all(&(total as u32).to_le_bytes())?;
        f.write_all(b"BIN\0")?;
        for (n, m) in b.meshes.iter().enumerate() {
            if n % 4096 == 0 {
                progress(0.4 + 0.4 * n as f32 / b.meshes.len() as f32);
            }
            for x in m.positions.iter().flatten() {
                f.write_all(&x.to_le_bytes())?;
            }
        }
        for m in b.meshes.iter().filter(|m| short(m)) {
            for x in &m.indices {
                f.write_all(&(*x as u16).to_le_bytes())?;
            }
        }
        f.write_all(&[0; 4][..(padded[1] - b.sizes[1]) as usize])?;
        for m in b.meshes.iter().filter(|m| !short(m)) {
            for x in &m.indices {
                f.write_all(&x.to_le_bytes())?;
            }
        }
        f.flush()
    };
    // A file that is there stays until the new one is complete.
    let temp = path.with_extension("glb.part");
    let written = std::fs::File::create(&temp).and_then(|mut f| {
        body(&mut f)?;
        f.sync_all()?;
        std::fs::rename(&temp, path)
    });
    if let Err(e) = written {
        std::fs::remove_file(&temp).ok();
        return Err(e.to_string());
    }
    done.bytes = all;
    Ok(done)
}
