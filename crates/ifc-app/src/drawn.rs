//! Lines, areas and texts of annotations in the 3D view.
//!
//! Every letter is made of triangles once; a text is a list of places for letters.

use super::axes::{self, Eye, Globals};
use super::viewer::MAX_PLANES;
use super::*;
use eframe::wgpu;
use glam::{DAffine3, DVec2, DVec3, Vec3};
use ifc_core::annotation::{Annotations, Text};
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::{FontRef, MetadataProvider};
use std::ops::Range;
use std::sync::OnceLock;
use wgpu::util::DeviceExt;

/// For what has no colour in the file; it can be seen on a dark and on a light background.
const PLAIN: u32 = 0xa88a14;
/// From one line of a text to the next, and how much of it is above the foot of the letters.
const ROW: f64 = 1.2;
const ASCENT: f64 = 0.95;
/// The square around the origin of letters, for clicking on texts.
const SQUARE: [[f32; 2]; 6] = [
    [0.0, 0.0],
    [1.0, 0.0],
    [1.0, 1.0],
    [0.0, 0.0],
    [1.0, 1.0],
    [0.0, 1.0],
];

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct Piece {
    a: [f32; 3],
    b: [f32; 3],
    /// Its colour, and how wide it is in 1/32 of a point.
    color: [u8; 4],
    id: u32,
}

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct Corner {
    p: [f32; 3],
    color: [u8; 4],
    id: u32,
}

/// A letter: its zero point, and how far 1 goes to the right and up.
#[repr(C)]
#[derive(Copy, Clone, PartialEq, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct Letter {
    at: [f32; 3],
    right: [f32; 3],
    up: [f32; 3],
    color: [u8; 4],
    id: u32,
}

const SHADER: &str = r#"
// The colour and the state of each element.
@group(0) @binding(1) var<storage, read> state: array<u32>;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) @interpolate(flat) color: vec4<f32>,
    @location(2) @interpolate(linear) depth: f32,
    @location(3) @interpolate(flat) id: u32,
};

struct FOut {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
};

struct IdOut {
    @location(0) id: u32,
    @builtin(frag_depth) depth: f32,
};

fn out(pos: vec4<f32>, world: vec3<f32>, depth: f32, color: vec4<f32>, id: u32) -> VOut {
    var o: VOut;
    let s = state[id];
    // Hidden.
    if ((s & 0x1000000u) != 0u) {
        o.pos = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        return o;
    }
    o.pos = pos;
    o.world = world;
    o.depth = depth;
    o.color = color;
    if ((s & 0x2000000u) != 0u) {
        o.color = vec4<f32>(1.0, 0.55, 0.0, max(color.a, 0.75));
    } else if (((s >> 26u) & 63u) == 1u) {
        // Others are selected.
        o.color.a *= 0.35;
    }
    o.id = id;
    return o;
}

// (The depth is not that of the middle of a pixel: a floor seen from far would hide parts.)
fn flat_out(world: vec3<f32>, color: vec4<f32>, id: u32) -> VOut {
    var p = g.view_proj * vec4<f32>(world, 1.0);
    if (g.near.x > 0.0) {
        p.z *= 1.0 + g.near.y;
    } else {
        p.z = clamp(p.z + g.near.y, 0.0, 1.0);
    }
    return out(p, world, 0.0, color, id);
}

@vertex fn vs_line(@builtin(vertex_index) k: u32, @location(0) a: vec3<f32>,
                   @location(1) b: vec3<f32>, @location(2) c: vec4<f32>,
                   @location(3) id: u32) -> VOut {
    let l = stroke(k, a, b, c.a * 255.0 / 32.0);
    return out(l.pos, l.world, l.depth, vec4<f32>(c.rgb, 1.0), id);
}

@vertex fn vs_area(@location(0) p: vec3<f32>, @location(1) c: vec4<f32>,
                   @location(2) id: u32) -> VOut {
    return flat_out(p, c, id);
}

@vertex fn vs_letter(@location(0) q: vec2<f32>, @location(1) at: vec3<f32>,
                     @location(2) right: vec3<f32>, @location(3) up: vec3<f32>,
                     @location(4) c: vec4<f32>, @location(5) id: u32) -> VOut {
    return flat_out(at + right * q.x + up * q.y, c, id);
}

@fragment fn fs(i: VOut) -> FOut {
    if (cut_away(i.world)) { discard; }
    return FOut(i.color, clamp(i.depth, 0.0, 1.0));
}

@fragment fn fs_flat(i: VOut) -> @location(0) vec4<f32> {
    if (cut_away(i.world)) { discard; }
    return i.color;
}

@fragment fn fs_flat_id(i: VOut) -> @location(0) u32 {
    if (cut_away(i.world)) { discard; }
    return g.more.x + i.id + 1u;
}

@fragment fn fs_id(i: VOut) -> IdOut {
    if (cut_away(i.world)) { discard; }
    return IdOut(g.more.x + i.id + 1u, clamp(i.depth, 0.0, 1.0));
}
"#;

/// Lines, areas and letters.
pub struct Pipe {
    color: [wgpu::RenderPipeline; 3],
    ids: [wgpu::RenderPipeline; 3],
    layout: wgpu::BindGroupLayout,
}

impl Pipe {
    pub fn new(
        device: &wgpu::Device,
        color: wgpu::TextureFormat,
        depth: wgpu::TextureFormat,
        samples: u32,
    ) -> Pipe {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("annotation shader"),
            source: wgpu::ShaderSource::Wgsl([axes::COMMON, SHADER].concat().into()),
        });
        let entry = |binding, visibility, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let states = wgpu::BufferBindingType::Storage { read_only: true };
        let both = wgpu::ShaderStages::VERTEX_FRAGMENT;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("annotation bgl"),
            entries: &[
                entry(0, both, wgpu::BufferBindingType::Uniform),
                entry(1, wgpu::ShaderStages::VERTEX, states),
            ],
        });
        let all = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("annotation layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let line = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Unorm8x4,
                                            3 => Uint32];
        let area = wgpu::vertex_attr_array![0 => Float32x3, 1 => Unorm8x4, 2 => Uint32];
        let shape = wgpu::vertex_attr_array![0 => Float32x2];
        let letter = wgpu::vertex_attr_array![1 => Float32x3, 2 => Float32x3, 3 => Float32x3,
                                              4 => Unorm8x4, 5 => Uint32];
        let buffer = |size: usize, step_mode, attributes| {
            Some(wgpu::VertexBufferLayout {
                array_stride: size as u64,
                step_mode,
                attributes,
            })
        };
        use wgpu::VertexStepMode::{Instance, Vertex};
        let lines = [buffer(std::mem::size_of::<Piece>(), Instance, &line[..])];
        let areas = [buffer(std::mem::size_of::<Corner>(), Vertex, &area[..])];
        let letters = [
            buffer(8, Vertex, &shape[..]),
            buffer(std::mem::size_of::<Letter>(), Instance, &letter[..]),
        ];
        let make = |vs: &str, buffers: &[Option<wgpu::VertexBufferLayout>], ids: bool| {
            // The alpha of the picture stays that of the surface behind.
            let blend = wgpu::BlendState {
                color: wgpu::BlendState::ALPHA_BLENDING.color,
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Zero,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
            };
            let format = match ids {
                true => wgpu::TextureFormat::R32Uint,
                false => color,
            };
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("annotations"),
                layout: Some(&all),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers,
                },
                primitive: wgpu::PrimitiveState {
                    topology: match vs {
                        "vs_line" => wgpu::PrimitiveTopology::TriangleStrip,
                        _ => wgpu::PrimitiveTopology::TriangleList,
                    },
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: depth,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState {
                    count: if ids { 1 } else { samples },
                    ..Default::default()
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(match (vs, ids) {
                        ("vs_line", false) => "fs",
                        ("vs_line", true) => "fs_id",
                        (_, false) => "fs_flat",
                        (_, true) => "fs_flat_id",
                    }),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: (!ids).then_some(blend),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let three = |ids: bool| {
            [
                make("vs_line", &lines, ids),
                make("vs_area", &areas, ids),
                make("vs_letter", &letters, ids),
            ]
        };
        Pipe {
            color: three(false),
            ids: three(true),
            layout,
        }
    }
}

/// The triangles of letters, and how wide they are; all for a height of 1.
#[derive(Default)]
struct Letters {
    /// Triangles, one after the other.
    corners: Vec<[f32; 2]>,
    known: HashMap<char, (Range<u32>, f64)>,
}

fn fonts() -> &'static Vec<Arc<egui::FontData>> {
    static FONTS: OnceLock<Vec<Arc<egui::FontData>>> = OnceLock::new();
    FONTS.get_or_init(|| {
        let f = look::letters();
        let names = f.families.get(&egui::FontFamily::Proportional);
        let names = names.into_iter().flatten();
        names.filter_map(|n| f.font_data.get(n).cloned()).collect()
    })
}

/// The outlines of a letter.
#[derive(Default)]
struct Pen(Vec<Vec<DVec2>>);

impl Pen {
    fn bend(&mut self, steps: usize, at: impl Fn(DVec2, f64) -> DVec2) {
        let Some(l) = self.0.last_mut() else { return };
        let Some(&from) = l.last() else { return };
        l.extend((1..=steps).map(|i| at(from, i as f64 / steps as f64)));
    }
}

impl OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.push(vec![DVec2::new(x as f64, y as f64)]);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.bend(1, |_, _| DVec2::new(x as f64, y as f64));
    }

    fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
        let (c, to) = (glam::vec2(a, b).as_dvec2(), glam::vec2(x, y).as_dvec2());
        self.bend(5, |p, t| p.lerp(c, t).lerp(c.lerp(to, t), t));
    }

    fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
        let [p, q, to] = [[a, b], [c, d], [x, y]].map(|v| glam::Vec2::from(v).as_dvec2());
        self.bend(8, |o, t| {
            let (e, f, g) = (o.lerp(p, t), p.lerp(q, t), q.lerp(to, t));
            e.lerp(f, t).lerp(f.lerp(g, t), t)
        });
    }

    fn close(&mut self) {}
}

impl Letters {
    fn new() -> Letters {
        Letters {
            corners: SQUARE.to_vec(),
            known: HashMap::new(),
        }
    }

    fn get(&mut self, c: char) -> (Range<u32>, f64) {
        if let Some(l) = self.known.get(&c) {
            return l.clone();
        }
        let made = self.outline(c).or_else(|| self.outline('?'));
        let (corners, width) = made.unwrap_or_default();
        let start = self.corners.len() as u32;
        self.corners.extend(corners);
        let l = (start..self.corners.len() as u32, width);
        self.known.insert(c, l.clone());
        l
    }

    /// From the first font that has it.
    fn outline(&self, c: char) -> Option<(Vec<[f32; 2]>, f64)> {
        fonts().iter().find_map(|data| {
            let font = FontRef::from_index((*data.font).as_ref(), data.index).ok()?;
            let id = font.charmap().map(c).filter(|g| g.to_u32() != 0)?;
            let all = LocationRef::default();
            let m = font.metrics(Size::unscaled(), all);
            let em = (m.units_per_em as f64).max(1.0);
            let wide = font.glyph_metrics(Size::unscaled(), all).advance_width(id);
            let mut pen = Pen::default();
            if let Some(g) = font.outline_glyphs().get(id) {
                let settings = DrawSettings::unhinted(Size::unscaled(), all);
                g.draw(settings, &mut pen).ok()?;
            }
            for p in pen.0.iter_mut().flatten() {
                *p /= em;
            }
            let corners = ifc_core::annotation::filled(pen.0);
            let corners = corners.into_iter().map(|p| p.as_vec2().to_array());
            Some((corners.collect(), wide.unwrap_or(0.0) as f64 / em))
        })
    }
}

/// Neither so dark nor so light that it can't be seen on one of the backgrounds.
fn seen(color: Option<u32>, alpha: u8) -> [u8; 4] {
    let c = color.unwrap_or(PLAIN);
    let rgb = [c, c >> 8, c >> 16].map(|x| (x & 255) as f32);
    let light = rgb[0] * 0.3 + rgb[1] * 0.59 + rgb[2] * 0.11;
    let [r, g, b] = rgb.map(|x| {
        let x = match light {
            l if l < 90.0 => x + (255.0 - x) * (90.0 - l) / (255.0 - l),
            l if l > 165.0 => x * 165.0 / l,
            _ => x,
        };
        x.round() as u8
    });
    [r, g, b, alpha]
}

/// What the annotations of a file look like, in the coordinates of its 3D shapes.
pub struct Shapes {
    lines: Vec<Piece>,
    areas: Vec<Corner>,
    /// Which triangles, and where.
    letters: Vec<(Range<u32>, Vec<Letter>)>,
    /// The squares around texts.
    boxes: Vec<Letter>,
    corners: Vec<[f32; 2]>,
    /// Of each annotation.
    bounds: HashMap<u32, [f32; 6]>,
}

impl Shapes {
    /// `places`: the number of an element, whose annotation it shows, and how that was moved.
    /// `given`: colours that are not in the file yet.
    pub fn new(
        all: &Annotations,
        places: &[(u32, u32, DAffine3)],
        origin: DVec3,
        given: impl Fn(u32) -> Option<u32>,
    ) -> Shapes {
        let index = all.list.iter().enumerate();
        let index: HashMap<u32, usize> = index.map(|(i, d)| (d.product, i)).collect();
        let mut font = Letters::new();
        let mut letters: HashMap<u32, (Range<u32>, Vec<Letter>)> = HashMap::new();
        let mut out = Shapes {
            lines: Vec::new(),
            areas: Vec::new(),
            letters: Vec::new(),
            boxes: Vec::new(),
            corners: Vec::new(),
            bounds: HashMap::new(),
        };
        for &(id, of, by) in places {
            let Some(d) = index.get(&of).map(|&i| &all.list[i]) else {
                continue;
            };
            let new = given(id).map(|c| c & 0xffffff);
            let seen = |color: Option<u32>, alpha| seen(new.or(color), alpha);
            let at = |p: DVec3| (by.transform_point3(p) - origin).as_vec3().to_array();
            let mut points: Vec<[f32; 3]> = Vec::new();
            for (color, line) in &d.lines {
                let dot = line.len() == 2 && line[0] == line[1];
                let color = seen(*color, if dot { 224 } else { 52 });
                let line: Vec<[f32; 3]> = line.iter().map(|p| at(*p)).collect();
                out.lines.extend(line.windows(2).map(|w| Piece {
                    a: w[0],
                    b: w[1],
                    color,
                    id,
                }));
                points.extend(line);
            }
            for (color, corners, indices) in &d.areas {
                let color = seen(*color, 130);
                let corners: Vec<[f32; 3]> = corners.iter().map(|p| at(*p)).collect();
                out.areas.extend(indices.iter().map(|&i| Corner {
                    p: corners[i as usize],
                    color,
                    id,
                }));
                points.extend(corners);
            }
            for t in &d.texts {
                let square = set(t, &mut font, |shape, x, y, w, h| {
                    let m = t.place;
                    let o = m.transform_point3(DVec3::new(x, y, 0.0));
                    let way = |v: DVec3| {
                        let v = by.transform_vector3(m.transform_vector3(v));
                        v.as_vec3().to_array()
                    };
                    let l = Letter {
                        at: at(o),
                        right: way(DVec3::X * w),
                        up: way(DVec3::Y * h),
                        color: seen(t.color, 255),
                        id,
                    };
                    if let Some(s) = shape {
                        let list = letters.entry(s.start).or_insert((s, Vec::new()));
                        list.1.push(l);
                    }
                    l
                });
                let [a, r, u] = [square.at, square.right, square.up].map(Vec3::from);
                points.extend([a, a + r, a + u, a + r + u].map(|p| p.to_array()));
                out.boxes.push(square);
            }
            if !points.is_empty() {
                out.bounds.insert(id, cull::bounds_of(points.into_iter()));
            }
        }
        out.letters = letters.into_values().collect();
        out.letters.sort_by_key(|l| l.0.start);
        out.corners = font.corners;
        out
    }

    pub fn is_empty(&self) -> bool {
        self.bounds.is_empty()
    }

    pub fn bounds(&self) -> [f32; 6] {
        self.bounds.values().fold(cull::EMPTY, |a, b| {
            let k = |i: usize| {
                if i < 3 {
                    a[i].min(b[i])
                } else {
                    a[i].max(b[i])
                }
            };
            [0, 1, 2, 3, 4, 5].map(k)
        })
    }

    pub fn bounds_of(&self, product: u32) -> Option<[f32; 6]> {
        self.bounds.get(&product).copied()
    }
}

/// Sets a text: gives each letter its place (shape, x, y, width and height of its unit), and at
/// last the square around all of it, without a shape.
fn set(
    t: &Text,
    font: &mut Letters,
    mut put: impl FnMut(Option<Range<u32>>, f64, f64, f64, f64) -> Letter,
) -> Letter {
    let rows: Vec<Vec<char>> = t.text.split('\n').map(|r| r.chars().collect()).collect();
    let wide = |r: &Vec<char>, font: &mut Letters| r.iter().map(|&c| font.get(c).1).sum::<f64>();
    let widths: Vec<f64> = rows.iter().map(|r| wide(r, font)).collect();
    let width = widths.iter().copied().fold(0.0, f64::max);
    let height = rows.len() as f64 * ROW;
    let top = match t.up {
        Some(up) => height * (1.0 - up),
        None => ASCENT,
    };
    for (i, (row, w)) in rows.iter().zip(&widths).enumerate() {
        let mut x = -w * t.across;
        let y = top - ASCENT - i as f64 * ROW;
        for &c in row {
            let (shape, wide) = font.get(c);
            if !shape.is_empty() {
                put(Some(shape), x, y, 1.0, 1.0);
            }
            x += wide;
        }
    }
    put(None, -width * t.across, top - height, width, height)
}

/// The annotations of a file on the graphics card.
pub struct Drawing {
    pub shapes: Shapes,
    lines: wgpu::Buffer,
    areas: wgpu::Buffer,
    /// The triangles of the letters.
    corners: wgpu::Buffer,
    /// First the squares around texts, then all letters.
    letters: wgpu::Buffer,
    globals: wgpu::Buffer,
    group: Option<(u64, wgpu::BindGroup)>,
}

impl Drawing {
    pub fn new(device: &wgpu::Device, shapes: Shapes) -> Drawing {
        let buffer = |bytes: &[u8]| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("annotations"),
                contents: bytes,
                usage: wgpu::BufferUsages::VERTEX,
            })
        };
        let all = shapes.letters.iter().flat_map(|l| &l.1);
        let all: Vec<Letter> = shapes.boxes.iter().chain(all).copied().collect();
        Drawing {
            lines: buffer(bytemuck::cast_slice(&shapes.lines)),
            areas: buffer(bytemuck::cast_slice(&shapes.areas)),
            corners: buffer(bytemuck::cast_slice(&shapes.corners)),
            letters: buffer(bytemuck::cast_slice(&all)),
            globals: Globals::buffer(device),
            group: None,
            shapes,
        }
    }

    /// Uses this buffer with the states of the elements; `version` changes with the buffer.
    pub fn set_states(
        &mut self,
        device: &wgpu::Device,
        pipe: &Pipe,
        states: &wgpu::Buffer,
        version: u64,
    ) {
        if self.group.as_ref().is_some_and(|g| g.0 == version) {
            return;
        }
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("annotation bg"),
            layout: &pipe.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.globals.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: states.as_entire_binding(),
                },
            ],
        });
        self.group = Some((version, group));
    }

    /// `base`: the number of the first element of the file.
    pub fn prepare(
        &self,
        queue: &wgpu::Queue,
        eye: &Eye,
        planes: [[f32; 4]; MAX_PLANES],
        base: u32,
    ) {
        Globals::new(eye, planes, base).write(queue, &self.globals);
    }

    /// `ids`: the numbers of the elements instead of colours.
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, pipe: &Pipe, ids: bool) {
        let Some((_, group)) = &self.group else {
            return;
        };
        let [lines, areas, letters] = if ids { &pipe.ids } else { &pipe.color };
        let s = &self.shapes;
        pass.set_bind_group(0, group, &[]);
        if !s.areas.is_empty() {
            pass.set_pipeline(areas);
            pass.set_vertex_buffer(0, self.areas.slice(..));
            pass.draw(0..s.areas.len() as u32, 0..1);
        }
        if !s.lines.is_empty() {
            pass.set_pipeline(lines);
            pass.set_vertex_buffer(0, self.lines.slice(..));
            pass.draw(0..4, 0..s.lines.len() as u32);
        }
        if s.boxes.is_empty() {
            return;
        }
        pass.set_pipeline(letters);
        pass.set_vertex_buffer(0, self.corners.slice(..));
        pass.set_vertex_buffer(1, self.letters.slice(..));
        let mut from = s.boxes.len() as u32;
        if ids {
            pass.draw(0..SQUARE.len() as u32, 0..from);
            return;
        }
        for (shape, list) in &s.letters {
            let to = from + list.len() as u32;
            pass.draw(shape.clone(), from..to);
            from = to;
        }
    }
}

impl App {
    /// The annotations of a file were read.
    pub fn drawn_ready(&mut self, key: u64, all: Annotations) {
        let Some(d) = self.doc_mut(key) else { return };
        let missing = all.missing;
        d.drawn = Some(Arc::new(all));
        d.drawn_as = None;
        d.state_sig = (u64::MAX, 0);
        if missing > 0 {
            self.status += &format!(
                " Annotations that are not (completely) shown: {}. They have something of a kind \
                 that is not known.",
                fmt_n(missing)
            );
        }
    }
}

impl Doc {
    /// The annotations as the file is now, if that changed: with moved and copied ones.
    pub fn new_drawn(&mut self, origin: [f64; 3]) -> Option<Shapes> {
        let (m, all) = (self.model.as_ref()?, self.drawn.as_ref()?);
        let now = Some((self.generation, self.places));
        if all.list.is_empty() || self.drawn_as == now {
            return None;
        }
        let of: Vec<u32> = all.list.iter().map(|d| d.product).collect();
        let new = |p: u32| self.new_colors.get(&m.products[p as usize].rec).copied();
        let shapes = Shapes::new(all, &self.places_of(m, &of), DVec3::from(origin), new);
        self.drawn_as = now;
        Some(shapes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_have_their_shape() {
        let mut l = Letters::new();
        let area = |l: &Letters, r: Range<u32>| -> f32 {
            let c = &l.corners[r.start as usize..r.end as usize];
            let one = |t: &[[f32; 2]]| {
                let [a, b, c] = [t[0], t[1], t[2]].map(glam::Vec2::from);
                (b - a).perp_dot(c - a).abs() / 2.0
            };
            c.chunks_exact(3).map(one).sum()
        };
        // An O has a hole: it covers less than half of the box around it.
        let (o, wide) = l.get('O');
        assert!((0.5..1.0).contains(&wide), "{wide}");
        let covers = area(&l, o);
        assert!((0.05..0.3).contains(&covers), "{covers}");
        // Two parts: the dot is not a hole.
        let (i, _) = l.get('i');
        assert!(area(&l, i) > 0.02);
        // A space has a width but no shape; twice the same letter is there once.
        let (space, wide) = l.get(' ');
        assert!(space.is_empty() && wide > 0.1);
        let n = l.corners.len();
        l.get('O');
        assert_eq!(l.corners.len(), n);
    }

    #[test]
    fn texts_are_held_where_the_file_says() {
        let mut font = Letters::new();
        let mut square = |across: f64, up: Option<f64>| {
            let t = Text {
                text: "Two\nlines".into(),
                color: None,
                place: glam::DMat4::IDENTITY,
                across,
                up,
            };
            let l = set(&t, &mut font, |_, x, y, w, h| Letter {
                at: [x as f32, y as f32, 0.0],
                right: [w as f32, 0.0, 0.0],
                up: [0.0, h as f32, 0.0],
                color: [0; 4],
                id: 0,
            });
            (l.at[0], l.at[1], l.right[0], l.up[1])
        };
        let (x, y, w, h) = square(0.0, Some(0.0));
        assert_eq!((x, y, h), (0.0, 0.0, 2.4));
        assert!(w > 1.0);
        let (x, y, ..) = square(1.0, Some(1.0));
        assert_eq!((x, y), (-w, -2.4));
        // On the foot of the first line.
        assert!((square(0.0, None).1 - (0.95 - 2.4)).abs() < 1e-6);
    }

    #[test]
    fn colours_can_be_seen_on_both_backgrounds() {
        let light = |c: [u8; 4]| c[0] as f32 * 0.3 + c[1] as f32 * 0.59 + c[2] as f32 * 0.11;
        for c in [
            None,
            Some(0),
            Some(0xffffff),
            Some(0x00ffff),
            Some(0xff0000),
        ] {
            let l = light(seen(c, 255));
            assert!((85.0..170.0).contains(&l), "{c:?}: {l}");
        }
        // Red stays red.
        let [r, g, b, _] = seen(Some(0x0000ff), 255);
        assert!(r > 200 && g < 80 && b < 80);
    }
}
