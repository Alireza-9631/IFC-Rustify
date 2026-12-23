//! Point clouds of laser scanners: LAS, LAZ, E57, PLY and text files (XYZ, PTS, CSV).
//!
//! Scans have more points than a screen can show. Of large ones only a part is read, chosen
//! evenly over the whole file.

use memmap2::Mmap;
use rayon::prelude::*;
use std::fs::File;
use std::io::{BufReader, Cursor};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// Endings of the files that can be read.
pub const ENDINGS: &[&str] = &[
    "las", "laz", "e57", "ply", "xyz", "pts", "txt", "csv", "asc",
];

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Point {
    /// In the unit of the file, from [`Cloud::origin`].
    pub at: [f32; 3],
    pub rgb: [u8; 3],
    pub light: u8,
}

#[derive(Default)]
pub struct Cloud {
    pub origin: [f64; 3],
    /// In no order: the first ones are spread over the whole cloud.
    pub points: Vec<Point>,
    /// How many there are in the file.
    pub total: u64,
    pub has_color: bool,
    pub has_light: bool,
    pub bounds: [f32; 6],
}

/// What a file says about a point.
#[derive(Clone, Copy)]
struct Raw {
    at: [f64; 3],
    /// 0 to 1.
    rgb: Option<[f32; 3]>,
    light: Option<f32>,
}

/// Points of a part of a file.
#[derive(Default)]
struct Part {
    points: Vec<Point>,
    color: bool,
    light: bool,
}

/// Even over the file, but in no pattern.
fn mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// Chooses which points to keep.
#[derive(Clone, Copy)]
struct Choice(u64);

impl Choice {
    fn new(total: u64, most: usize) -> Choice {
        match total <= most as u64 {
            true => Choice(u64::MAX),
            false => Choice((most as f64 / total as f64 * u64::MAX as f64) as u64),
        }
    }

    fn takes(self, k: u64) -> bool {
        self.0 == u64::MAX || mix(k) < self.0
    }
}

fn byte(x: f32) -> u8 {
    (x.clamp(0.0, 1.0) * 255.0).round() as u8
}

impl Part {
    fn add(&mut self, r: Raw, origin: [f64; 3]) {
        if !r.at.iter().all(|x| x.is_finite()) {
            return;
        }
        self.color |= r.rgb.is_some();
        self.light |= r.light.is_some();
        self.points.push(Point {
            at: [0, 1, 2].map(|k| (r.at[k] - origin[k]) as f32),
            rgb: r.rgb.map_or([200; 3], |c| c.map(byte)),
            light: r.light.map_or(128, byte),
        });
    }
}

fn whole(at: [f64; 3]) -> [f64; 3] {
    at.map(|x| if x.is_finite() { x.round() } else { 0.0 })
}

/// Reads at most about `most` points.
pub fn read(path: &Path, most: usize, progress: &(dyn Fn(f32) + Sync)) -> Result<Cloud, String> {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase());
    let file = File::open(path).map_err(|e| e.to_string())?;
    let ext = ext.unwrap_or_default();
    if ext == "e57" {
        return e57(file, most, progress);
    }
    // SAFETY: as for models, a file that changes meanwhile gives wrong points at worst.
    let data = unsafe { Mmap::map(&file) }.map_err(|e| e.to_string())?;
    match () {
        _ if data.starts_with(b"LASF") => las(&data, most, progress),
        _ if data.starts_with(b"ply") => ply(&data, most, progress),
        _ if ext == "las" || ext == "laz" || ext == "ply" => {
            Err(format!("This is not a {} file.", ext.to_uppercase()))
        }
        _ => lines(&data, 0, None, ext == "pts", most, progress),
    }
}

/// Puts the parts together.
fn cloud(parts: Vec<Part>, origin: [f64; 3], total: u64, most: usize) -> Result<Cloud, String> {
    let mut c = Cloud {
        origin,
        total,
        has_color: parts.iter().any(|p| p.color),
        has_light: parts.iter().any(|p| p.light),
        ..Default::default()
    };
    c.points
        .reserve_exact(parts.iter().map(|p| p.points.len()).sum());
    for p in parts {
        c.points.extend(p.points);
    }
    if c.points.is_empty() {
        return Err("There are no points in this file.".into());
    }
    // Any part from the start is then spread over the whole.
    for k in (1..c.points.len()).rev() {
        let to = (mix(k as u64) as u128 * (k as u128 + 1) >> 64) as usize;
        c.points.swap(k, to);
    }
    c.points.truncate(most);
    c.points.shrink_to_fit();
    let none = || {
        [
            f32::INFINITY,
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        ]
    };
    let join = |mut a: [f32; 6], b: [f32; 6]| {
        for k in 0..3 {
            a[k] = a[k].min(b[k]);
            a[k + 3] = a[k + 3].max(b[k + 3]);
        }
        a
    };
    let one = |p: &Point| [p.at[0], p.at[1], p.at[2], p.at[0], p.at[1], p.at[2]];
    let all = c.points.par_iter();
    c.bounds = all.fold(none, |a, p| join(a, one(p))).reduce(none, join);
    Ok(c)
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn f64_at(b: &[u8], at: usize) -> f64 {
    f64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

/// How the points of a LAS file are written.
struct Las {
    scale: [f64; 3],
    offset: [f64; 3],
    size: usize,
    rgb: Option<usize>,
    /// Where the kind of point is, and its bits.
    class: (usize, u8),
    /// Highest values, found in some of the points.
    top_color: f32,
    top_light: f32,
}

impl Las {
    fn at(&self, r: &[u8]) -> [f64; 3] {
        [0, 1, 2].map(|k| u32_at(r, k * 4) as i32 as f64 * self.scale[k] + self.offset[k])
    }

    fn rgb(&self, r: &[u8]) -> Option<[u16; 3]> {
        self.rgb.map(|at| [0, 2, 4].map(|k| u16_at(r, at + k)))
    }

    /// Learns from some points how bright the brightest are.
    fn learn<'a>(&mut self, some: impl Iterator<Item = &'a [u8]>) {
        let (mut color, mut light) = (0, Vec::new());
        for r in some {
            color = self.rgb(r).iter().flatten().copied().fold(color, u16::max);
            light.push(u16_at(r, 12));
        }
        // Some programs write 8 bits only. All black: there are no colours.
        self.top_color = match color {
            0 => 0.0,
            1..=255 => 255.0,
            _ => 65535.0,
        };
        light.sort_unstable();
        let top = light.get(light.len().saturating_sub(1) * 98 / 100);
        self.top_light = top.copied().unwrap_or(0) as f32;
    }

    fn add(&self, part: &mut Part, r: &[u8], origin: [f64; 3]) {
        // Noise.
        if matches!(r[self.class.0] & self.class.1, 7 | 18) {
            return;
        }
        let rgb = self.rgb(r).filter(|_| self.top_color > 0.0);
        let light = (self.top_light > 0.0).then(|| u16_at(r, 12) as f32 / self.top_light);
        let at = self.at(r);
        let rgb = rgb.map(|c| c.map(|x| x as f32 / self.top_color));
        part.add(Raw { at, rgb, light }, origin);
    }
}

fn las(data: &[u8], most: usize, progress: &(dyn Fn(f32) + Sync)) -> Result<Cloud, String> {
    let short = || "The file is cut off.".to_string();
    if data.len() < 227 {
        return Err(short());
    }
    let format = data[104] & 0x3f;
    let packed = data[104] & 0xc0 != 0;
    let size = u16_at(data, 105) as usize;
    let least = [20, 28, 26, 34, 57, 63, 30, 36, 38, 59, 67];
    let Some(&least) = least.get(format as usize) else {
        return Err(format!("LAS point format {format} is not known."));
    };
    if size < least {
        return Err("The points in this file have a wrong size.".into());
    }
    let (minor, head) = (data[25], u16_at(data, 94) as usize);
    let mut total = u32_at(data, 107) as u64;
    if minor >= 4 && head >= 375 && data.len() >= 375 {
        total = u64::from_le_bytes(data[247..255].try_into().unwrap()).max(total);
    }
    let start = u32_at(data, 96) as usize;
    let mut las = Las {
        scale: [0, 1, 2].map(|k| f64_at(data, 131 + k * 8)),
        offset: [0, 1, 2].map(|k| f64_at(data, 155 + k * 8)),
        size,
        rgb: match format {
            2 => Some(20),
            3 | 5 => Some(28),
            7 | 8 | 10 => Some(30),
            _ => None,
        },
        class: if format < 6 { (15, 0x1f) } else { (16, 0xff) },
        top_color: 0.0,
        top_light: 0.0,
    };
    if packed {
        return laz(data, head, start, las, total, most, progress);
    }
    let body = data.get(start..).ok_or_else(short)?;
    let total = total.min((body.len() / size) as u64);
    let body = &body[..total as usize * size];
    let step = (total as usize / 20_000).max(1);
    las.learn(body.chunks_exact(size).step_by(step));
    let origin = body.chunks_exact(size).next().map(|r| whole(las.at(r)));
    let origin = origin.unwrap_or_default();
    let choice = Choice::new(total, most);
    let done = AtomicU64::new(0);
    const BLOCK: usize = 1 << 18;
    let parts = body.par_chunks(BLOCK * size).enumerate().map(|(n, block)| {
        let mut part = Part::default();
        for (k, r) in block.chunks_exact(size).enumerate() {
            if choice.takes((n * BLOCK + k) as u64) {
                las.add(&mut part, r, origin);
            }
        }
        let k = done.fetch_add(block.len() as u64, Ordering::Relaxed);
        progress(k as f32 / body.len() as f32);
        part
    });
    cloud(parts.collect(), origin, total, most)
}

fn laz(
    data: &[u8],
    head: usize,
    start: usize,
    mut las: Las,
    total: u64,
    most: usize,
    progress: &(dyn Fn(f32) + Sync),
) -> Result<Cloud, String> {
    // The description of the packing is among the records after the head.
    let (mut at, mut how) = (head, None);
    for _ in 0..u32_at(data, 100) {
        let Some(r) = data.get(at..at + 54) else {
            break;
        };
        let n = u16_at(r, 20) as usize;
        if r[2..].starts_with(b"laszip encoded") && u16_at(r, 18) == 22204 {
            how = data.get(at + 54..at + 54 + n);
        }
        at += 54 + n;
    }
    let how = how.ok_or("The file does not say how it is packed.")?;
    let bad = |e: laz::LasZipError| format!("The file cannot be unpacked: {e}");
    let vlr = laz::LazVlr::from_buffer(how).map_err(bad)?;
    if vlr.items_size() != las.size as u64 {
        return Err("The file does not say how it is packed.".into());
    }
    let mut from = Cursor::new(data);
    from.set_position(start as u64);
    let mut unpack = laz::ParLasZipDecompressor::new(from, vlr).map_err(bad)?;
    let choice = Choice::new(total, most);
    let block = 1 << 21;
    let mut buffer = vec![0; block.min(total as usize) * las.size];
    let (mut parts, mut n, mut origin) = (Vec::new(), 0u64, [0.0; 3]);
    while n < total {
        let count = (total - n).min(block as u64) as usize;
        let b = &mut buffer[..count * las.size];
        if let Err(e) = unpack.decompress_many(b) {
            // What was read before is good.
            match parts.is_empty() {
                true => return Err(bad(e)),
                false => break,
            }
        }
        let b = &buffer[..count * las.size];
        if n == 0 {
            origin = whole(las.at(b));
            las.learn(b.chunks_exact(las.size).step_by((count / 20_000).max(1)));
        }
        const PIECE: usize = 1 << 16;
        let more = b.par_chunks(PIECE * las.size).enumerate().map(|(p, b)| {
            let mut part = Part::default();
            for (k, r) in b.chunks_exact(las.size).enumerate() {
                if choice.takes(n + (p * PIECE + k) as u64) {
                    las.add(&mut part, r, origin);
                }
            }
            part
        });
        parts.par_extend(more);
        n += count as u64;
        progress(n as f32 / total as f32);
    }
    cloud(parts, origin, total, most)
}

fn e57(file: File, most: usize, progress: &(dyn Fn(f32) + Sync)) -> Result<Cloud, String> {
    let bad = |e: e57::Error| format!("The E57 file cannot be read: {e}");
    let file = BufReader::with_capacity(1 << 20, file);
    let mut r = e57::E57Reader::new(file).map_err(bad)?;
    let scans = r.pointclouds();
    let total: u64 = scans.iter().map(|s| s.records).sum();
    let choice = Choice::new(total, most);
    let (mut part, mut n, mut origin) = (Part::default(), 0u64, None);
    'all: for s in &scans {
        let mut points = r.pointcloud_simple(s).map_err(bad)?;
        points.intensity_to_color(false);
        for p in points {
            let p = match p {
                Ok(p) => p,
                // What was read before is good.
                Err(e) if part.points.is_empty() => return Err(bad(e)),
                Err(_) => break 'all,
            };
            n += 1;
            if n % (1 << 18) == 0 {
                progress(n as f32 / total as f32);
            }
            let e57::CartesianCoordinate::Valid { x, y, z } = p.cartesian else {
                continue;
            };
            if choice.takes(n) {
                let at = [x, y, z];
                let origin = *origin.get_or_insert(whole(at));
                let rgb = p.color.map(|c| [c.red, c.green, c.blue]);
                let light = p.intensity;
                part.add(Raw { at, rgb, light }, origin);
            }
        }
    }
    cloud(vec![part], origin.unwrap_or_default(), total, most)
}

/// What a column (or property) of a point is.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Is {
    /// X, Y or Z.
    At(usize),
    Color(usize),
    Light,
    Other,
}

fn named(name: &str) -> Is {
    let n = name.trim().trim_matches('"').to_lowercase();
    match n.trim_start_matches("//").trim_start_matches('#') {
        "x" | "east" | "easting" => Is::At(0),
        "y" | "north" | "northing" => Is::At(1),
        "z" | "height" | "elevation" => Is::At(2),
        "r" | "red" | "diffuse_red" => Is::Color(0),
        "g" | "green" | "diffuse_green" => Is::Color(1),
        "b" | "blue" | "diffuse_blue" => Is::Color(2),
        "i" | "intensity" | "scalar_intensity" | "reflectance" | "scalar_reflectance" => Is::Light,
        _ => Is::Other,
    }
}

/// Columns of a point, and what their values go up to.
#[derive(Clone, Debug)]
struct Columns {
    is: Vec<Is>,
    color: f64,
    /// Lowest and highest.
    light: (f64, f64),
}

impl Columns {
    fn new(is: Vec<Is>, some: &[Vec<f64>]) -> Columns {
        let of = |want: fn(Is) -> bool| {
            let mut all: Vec<f64> = Vec::new();
            for row in some {
                let hit = row.iter().zip(&is).filter(|x| want(*x.1));
                all.extend(hit.map(|x| *x.0).filter(|x| x.is_finite()));
            }
            all.sort_by(f64::total_cmp);
            all
        };
        let color = of(|i| matches!(i, Is::Color(_))).last().copied();
        let light = of(|i| i == Is::Light);
        let part = |x: usize| light.get(light.len().saturating_sub(1) * x / 100).copied();
        let (lo, hi) = (part(1).unwrap_or(0.0), part(99).unwrap_or(1.0));
        let lo = lo.min(0.0);
        Columns {
            is,
            color: match color.unwrap_or(255.0) {
                x if x <= 1.0 => 1.0,
                x if x <= 255.0 => 255.0,
                _ => 65535.0,
            },
            light: (lo, if hi > lo { hi } else { lo + 1.0 }),
        }
    }

    fn point(&self, row: &[f64]) -> Option<Raw> {
        let (mut at, mut rgb, mut light) = ([f64::NAN; 3], [f32::NAN; 3], None);
        for (x, is) in row.iter().zip(&self.is) {
            match *is {
                Is::At(k) => at[k] = *x,
                Is::Color(k) => rgb[k] = (x / self.color) as f32,
                Is::Light => {
                    light = Some(((x - self.light.0) / (self.light.1 - self.light.0)) as f32)
                }
                Is::Other => {}
            }
        }
        let rgb = rgb.iter().all(|x| x.is_finite()).then_some(rgb);
        at.iter()
            .all(|x| x.is_finite())
            .then_some(Raw { at, rgb, light })
    }

    /// Columns without names.
    fn guess(rows: &[Vec<f64>], light_first: bool) -> Vec<Is> {
        let n = rows.iter().map(Vec::len).min().unwrap_or(0);
        let mut is = vec![Is::Other; n];
        for (k, x) in is.iter_mut().take(3).enumerate() {
            *x = Is::At(k);
        }
        // Three columns of colours: whole numbers up to 255, or parts of one, and not directions.
        let colors = |from: usize| {
            let all = rows.iter().flat_map(|r| r.get(from..from + 3)).flatten();
            let whole = all
                .clone()
                .all(|x| (0.0..=255.0).contains(x) && x.fract() == 0.0);
            let part = all.clone().all(|x| (0.0..=1.0).contains(x));
            n >= from + 3 && (whole || part)
        };
        let from = match (colors(3), n >= 7 && colors(4)) {
            (true, true) if light_first => Some(4),
            (true, _) => Some(3),
            (false, true) => Some(4),
            _ => None,
        };
        if let Some(from) = from {
            for k in 0..3 {
                is[from + k] = Is::Color(k);
            }
        }
        match (from, n) {
            (Some(4), _) | (None, 4) => is[3] = Is::Light,
            (Some(3), 7) => is[6] = Is::Light,
            _ => {}
        }
        is
    }
}

/// How the numbers of a line are kept apart.
#[derive(Clone, Copy)]
struct Marks {
    /// A comma in numbers, as in French.
    comma: bool,
}

impl Marks {
    fn apart(self, c: u8) -> bool {
        matches!(c, b' ' | b'\t' | b';' | b'\r') || c == b',' && !self.comma
    }

    fn numbers(self, line: &[u8], out: &mut Vec<f64>) -> bool {
        out.clear();
        for word in line.split(|c| self.apart(*c)).filter(|w| !w.is_empty()) {
            let Ok(w) = std::str::from_utf8(word) else {
                return false;
            };
            let x = match self.comma {
                true => w.replace(',', ".").parse(),
                false => w.parse(),
            };
            match x {
                Ok(x) => out.push(x),
                Err(_) => return false,
            }
        }
        !out.is_empty()
    }
}

/// Points as lines of text, from `start` on.
fn lines(
    data: &[u8],
    start: usize,
    known: Option<(Vec<Is>, u64)>,
    light_first: bool,
    most: usize,
    progress: &(dyn Fn(f32) + Sync),
) -> Result<Cloud, String> {
    let body = &data[start..];
    let head = &body[..body.len().min(1 << 18)];
    if head.contains(&0) {
        return Err("This is not a point cloud that can be read.".into());
    }
    let first: Vec<&[u8]> = head.split(|c| *c == b'\n').collect();
    let first = &first[..first.len() - (first.len() > 1 && head.len() < body.len()) as usize];
    let marks = Marks {
        comma: first.iter().take(50).any(|l| l.contains(&b';'))
            && !first.iter().take(50).any(|l| l.contains(&b'.')),
    };
    let mut names: Option<Vec<Is>> = None;
    let (mut rows, mut row, mut bytes) = (Vec::new(), Vec::new(), 0);
    for l in first {
        if marks.numbers(l, &mut row) {
            if row.len() >= 3 {
                bytes += l.len() + 1;
                rows.push(row.clone());
            }
        } else if rows.is_empty() {
            let text = String::from_utf8_lossy(l);
            let words = text.split(|c: char| c.is_ascii() && marks.apart(c as u8));
            let words = words.filter(|w| !matches!(w.trim(), "" | "//" | "#"));
            let is: Vec<Is> = words.map(named).collect();
            if (0..3).all(|k| is.contains(&Is::At(k))) {
                names = Some(is);
            }
        }
    }
    if rows.is_empty() {
        return Err("There are no lines with X, Y and Z in this file.".into());
    }
    let is = match &known {
        Some(k) => k.0.clone(),
        None => names.unwrap_or_else(|| Columns::guess(&rows, light_first)),
    };
    let columns = Columns::new(is, &rows);
    let origin = rows.iter().find_map(|r| columns.point(r));
    let origin = whole(origin.ok_or("There are no points in this file.")?.at);
    let about = body.len() as u64 * rows.len() as u64 / bytes.max(1) as u64;
    let last = known.map_or(u64::MAX, |k| k.1);
    let choice = Choice::new(about.min(last), most);

    // Blocks that end at the end of a line.
    let mut blocks = Vec::new();
    let mut at = 0;
    while at < body.len() {
        let end = (at + (4 << 20)).min(body.len());
        let end = memchr::memchr(b'\n', &body[end..]).map_or(body.len(), |k| end + k + 1);
        blocks.push(at..end);
        at = end;
    }
    let done = AtomicU64::new(0);
    let parts = blocks.par_iter().map(|r| {
        let (mut part, mut row, mut n) = (Part::default(), Vec::new(), 0u64);
        for (k, l) in body[r.clone()].split(|c| *c == b'\n').enumerate() {
            // (Counting costs little, reading numbers a lot.)
            if l.len() < 5 {
                continue;
            }
            n += 1;
            if choice.takes(r.start as u64 + k as u64) && marks.numbers(l, &mut row) {
                if let Some(p) = columns.point(&row) {
                    part.add(p, origin);
                }
            }
        }
        let k = done.fetch_add(r.len() as u64, Ordering::Relaxed);
        progress(k as f32 / body.len() as f32);
        (part, n)
    });
    let (parts, n): (Vec<Part>, Vec<u64>) = parts.unzip();
    // (Lines that are no points, such as titles, were counted too.)
    let total = match choice.0 {
        u64::MAX => parts.iter().map(|p| p.points.len() as u64).sum(),
        _ => n.iter().sum::<u64>().min(last),
    };
    cloud(parts, origin, total, most)
}

#[derive(Clone, Copy)]
enum Kind {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    F32,
    F64,
}

impl Kind {
    fn named(s: &str) -> Option<Kind> {
        Some(match s {
            "char" | "int8" => Kind::I8,
            "uchar" | "uint8" => Kind::U8,
            "short" | "int16" => Kind::I16,
            "ushort" | "uint16" => Kind::U16,
            "int" | "int32" => Kind::I32,
            "uint" | "uint32" => Kind::U32,
            "float" | "float32" => Kind::F32,
            "double" | "float64" => Kind::F64,
            _ => return None,
        })
    }

    fn size(self) -> usize {
        match self {
            Kind::I8 | Kind::U8 => 1,
            Kind::I16 | Kind::U16 => 2,
            Kind::I32 | Kind::U32 | Kind::F32 => 4,
            Kind::F64 => 8,
        }
    }

    fn read(self, b: &[u8], big: bool) -> f64 {
        let mut x = [0; 8];
        let n = self.size();
        x[..n].copy_from_slice(&b[..n]);
        if big {
            x[..n].reverse();
        }
        let four = [x[0], x[1], x[2], x[3]];
        match self {
            Kind::I8 => x[0] as i8 as f64,
            Kind::U8 => x[0] as f64,
            Kind::I16 => i16::from_le_bytes([x[0], x[1]]) as f64,
            Kind::U16 => u16::from_le_bytes([x[0], x[1]]) as f64,
            Kind::I32 => i32::from_le_bytes(four) as f64,
            Kind::U32 => u32::from_le_bytes(four) as f64,
            Kind::F32 => f32::from_le_bytes(four) as f64,
            Kind::F64 => f64::from_le_bytes(x),
        }
    }
}

fn ply(data: &[u8], most: usize, progress: &(dyn Fn(f32) + Sync)) -> Result<Cloud, String> {
    let end = memchr::memmem::find(&data[..data.len().min(1 << 16)], b"end_header");
    let end = end.ok_or("The PLY file has no end of its head.")?;
    let start = memchr::memchr(b'\n', &data[end..]).map_or(data.len(), |k| end + k + 1);
    let (mut format, mut count, mut inside, mut before) = ("", 0u64, false, false);
    let mut kinds: Vec<(Kind, Is)> = Vec::new();
    let head = String::from_utf8_lossy(&data[..end]);
    for l in head.lines() {
        let w: Vec<&str> = l.split_whitespace().collect();
        match w.as_slice() {
            ["format", f, ..] => format = f,
            ["element", "vertex", n] => {
                count = n.parse().unwrap_or(0);
                inside = true;
            }
            ["element", ..] => {
                before |= count == 0;
                inside = false;
            }
            ["property", "list", ..] if inside => {
                return Err("The points in this PLY file have lists, which cannot be read.".into())
            }
            ["property", kind, name] if inside => {
                let k = Kind::named(kind).ok_or(format!("PLY type {kind} is not known."))?;
                kinds.push((k, named(name)));
            }
            _ => {}
        }
    }
    let is: Vec<Is> = kinds.iter().map(|k| k.1).collect();
    if count == 0 || before || !(0..3).all(|k| is.contains(&Is::At(k))) {
        return Err("There are no points at the start of this PLY file.".into());
    }
    let big = match format {
        "ascii" => {
            let ends = memchr::memchr_iter(b'\n', &data[start..]);
            let end = ends.skip(count.saturating_sub(1) as usize).next();
            let data = &data[..end.map_or(data.len(), |k| start + k + 1)];
            return lines(data, start, Some((is, count)), false, most, progress);
        }
        "binary_little_endian" => false,
        "binary_big_endian" => true,
        f => return Err(format!("PLY format {f} is not known.")),
    };
    let size: usize = kinds.iter().map(|k| k.0.size()).sum();
    let body = &data[start..];
    let count = count.min((body.len() / size) as u64);
    let body = &body[..count as usize * size];
    let read = |r: &[u8], out: &mut Vec<f64>| {
        out.clear();
        let mut at = 0;
        for (k, _) in &kinds {
            out.push(k.read(&r[at..], big));
            at += k.size();
        }
    };
    let step = (count as usize / 5000).max(1);
    let some = body.chunks_exact(size).step_by(step).map(|r| {
        let mut row = Vec::new();
        read(r, &mut row);
        row
    });
    let some: Vec<Vec<f64>> = some.collect();
    let columns = Columns::new(is, &some);
    let origin = some.iter().find_map(|r| columns.point(r));
    let origin = whole(origin.ok_or("There are no points in this file.")?.at);
    let choice = Choice::new(count, most);
    let done = AtomicU64::new(0);
    const BLOCK: usize = 1 << 17;
    let parts = body.par_chunks(BLOCK * size).enumerate().map(|(n, b)| {
        let (mut part, mut row) = (Part::default(), Vec::new());
        for (k, r) in b.chunks_exact(size).enumerate() {
            if choice.takes((n * BLOCK + k) as u64) {
                read(r, &mut row);
                if let Some(p) = columns.point(&row) {
                    part.add(p, origin);
                }
            }
        }
        let k = done.fetch_add(b.len() as u64, Ordering::Relaxed);
        progress(k as f32 / body.len() as f32);
        part
    });
    cloud(parts.collect(), origin, count, most)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(t: &str, pts: bool) -> Cloud {
        lines(t.as_bytes(), 0, None, pts, 1000, &|_| {}).unwrap()
    }

    /// The points in a fixed order, in the coordinates of the file.
    fn say(c: &Cloud) -> Vec<([f64; 3], [u8; 3], u8)> {
        let at = |p: &Point| [0, 1, 2].map(|k| p.at[k] as f64 + c.origin[k]);
        let mut l: Vec<_> = c.points.iter().map(|p| (at(p), p.rgb, p.light)).collect();
        l.sort_by(|a, b| a.0[0].total_cmp(&b.0[0]));
        l
    }

    #[test]
    fn columns_of_text() {
        let c = text("1 2 3\n4.5 5 6\r\n\n", false);
        assert_eq!(
            (c.points.len(), c.has_color, c.has_light),
            (2, false, false)
        );
        assert_eq!(say(&c)[1].0, [4.5, 5.0, 6.0]);
        assert_eq!(c.total, 2);
        // Semicolons, and commas in numbers.
        let c = text("X;Y;Z;R;G;B\n650000,5;6860000,25;35,75;255;0;10\n", false);
        assert_eq!(
            say(&c),
            [([650000.5, 6860000.25, 35.75], [255, 0, 10], 128)]
        );
        let c = text("1.5,2,3,0,128,255\n2,2,3,10,20,30\n", false);
        assert_eq!(say(&c)[0].1, [0, 128, 255]);
        // With the number of points before, and the intensity first.
        let c = text("2\n1 1 1 -100 255 0 0\n2 1 1 900 0 255 0\n", true);
        assert_eq!(c.points.len(), 2);
        assert_eq!((say(&c)[0].1, say(&c)[1].1), ([255, 0, 0], [0, 255, 0]));
        assert!(c.has_light && say(&c)[0].2 < say(&c)[1].2);
        // Directions are not colours.
        let c = text("0 0 0 0.5 -0.5 0.7\n1 0 0 0.1 0.2 0.97\n", false);
        assert!(!c.has_color);
        let c = text("y x z\n2 1 3\n", false);
        assert_eq!(say(&c)[0].0, [1.0, 2.0, 3.0]);
        assert!(lines(b"hello\nworld\n", 0, None, false, 10, &|_| {}).is_err());
    }

    #[test]
    fn a_part_of_many() {
        let mut t = String::new();
        for k in 0..20000 {
            t += &format!("{} {} 1.0\n", k % 200, k / 200);
        }
        let c = lines(t.as_bytes(), 0, None, false, 2000, &|_| {}).unwrap();
        assert_eq!(c.total, 20000);
        assert!(
            (1700..=2000).contains(&c.points.len()),
            "{}",
            c.points.len()
        );
        // The first ones are everywhere.
        let left = c.points[..400].iter().filter(|p| p.at[1] < 50.0).count();
        assert!((140..260).contains(&left), "{left}");
    }

    fn binary(big: bool) -> Vec<u8> {
        let f = if big { "big" } else { "little" };
        let mut b = format!(
            "ply\nformat binary_{f}_endian 1.0\ncomment x\nelement vertex 2\nproperty double x\n\
             property double y\nproperty float z\nproperty uchar red\nproperty uchar green\n\
             property uchar blue\nelement face 0\nproperty list uchar int vertex_indices\n\
             end_header\n"
        )
        .into_bytes();
        for (x, c) in [(100.5f64, 7u8), (101.25, 9)] {
            let turn = |mut v: Vec<u8>| {
                if big {
                    v.reverse();
                }
                v
            };
            b.extend(turn(x.to_le_bytes().to_vec()));
            b.extend(turn((-x).to_le_bytes().to_vec()));
            b.extend(turn(2.5f32.to_le_bytes().to_vec()));
            b.extend([c, 0, 255]);
        }
        b
    }

    #[test]
    fn ply_files() {
        for b in [binary(false), binary(true)] {
            let c = ply(&b, 100, &|_| {}).unwrap();
            let want = [
                ([100.5, -100.5, 2.5], [7, 0, 255], 128),
                ([101.25, -101.25, 2.5], [9, 0, 255], 128),
            ];
            assert_eq!(say(&c), want);
        }
        let t = "ply\nformat ascii 1.0\nelement vertex 1\nproperty float x\nproperty float y\n\
                 property float z\nelement face 1\nproperty list uchar int i\nend_header\n\
                 1 2 3\n3 0 0 0\n";
        let c = ply(t.as_bytes(), 100, &|_| {}).unwrap();
        assert_eq!((c.total, c.points.len()), (1, 1));
        assert!(ply(b"ply\nformat x 1.0\n", 100, &|_| {}).is_err());
    }
}
