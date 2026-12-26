//! Grid lines and road axes in the 3D view, with their names.

use super::viewer::{Plane, MAX_PLANES};
use super::*;
use eframe::wgpu;
use glam::{Mat4, Vec3};
use wgpu::util::DeviceExt;

/// Colours that can be seen on a dark and on a light background.
const GRID: [u8; 3] = [222, 112, 38];
const ROAD: [u8; 3] = [205, 52, 150];

/// A line, in the coordinates of its file.
#[derive(Clone, PartialEq, Debug)]
pub struct Line {
    pub road: bool,
    pub name: String,
    pub points: Vec<Vec3>,
}

impl Line {
    fn color(&self) -> [u8; 3] {
        if self.road {
            ROAD
        } else {
            GRID
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct Piece {
    a: [f32; 3],
    b: [f32; 3],
    /// Its colour, and how wide it is in 1/32 of a point.
    color: [u8; 4],
}

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Globals {
    view_proj: [[f32; 4]; 4],
    /// Of the picture in pixels; pixels for a point.
    size: [f32; 4],
    /// The nearest distance that is seen (0: a parallel view), and how far lines are moved to the
    /// viewer: they are often exactly on a floor.
    near: [f32; 4],
    planes: [[f32; 4]; MAX_PLANES],
    /// The number of the first element of the file.
    more: [u32; 4],
}

impl Globals {
    pub fn new(eye: &Eye, planes: [[f32; 4]; MAX_PLANES], base: u32) -> Globals {
        Globals {
            view_proj: eye.view.to_cols_array_2d(),
            size: [eye.size[0] as f32, eye.size[1] as f32, eye.scale, 0.0],
            near: [eye.near, eye.shift, 0.0, 0.0],
            planes,
            more: [base, 0, 0, 0],
        }
    }

    pub fn buffer(device: &wgpu::Device) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("line globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    pub fn write(&self, queue: &wgpu::Queue, to: &wgpu::Buffer) {
        queue.write_buffer(to, 0, bytemuck::bytes_of(self));
    }
}

/// Lines as wide strips, for the shader here and that in `drawn.rs`.
pub const COMMON: &str = r#"
struct Globals { view_proj: mat4x4<f32>, size: vec4<f32>, near: vec4<f32>,
                 planes: array<vec4<f32>, 12>, more: vec4<u32> };
@group(0) @binding(0) var<uniform> g: Globals;

struct Stroke {
    pos: vec4<f32>,
    world: vec3<f32>,
    // Of a long line, the ends can be nearer or further away than the picture reaches. So the
    // depth is limited for each pixel.
    depth: f32,
};

// What is often exactly on a floor is moved a little to the viewer.
fn nearer(depth: f32) -> f32 {
    if (g.near.x > 0.0) { return depth * (1.0 + g.near.y); }
    return depth + g.near.y;
}

fn cut_away(world: vec3<f32>) -> bool {
    for (var k = 0u; k < 12u; k++) {
        if (dot(g.planes[k].xyz, world) > g.planes[k].w) { return true; }
    }
    return false;
}

// Corner k of a strip along a line, as wide as this many points.
fn stroke(k: u32, a: vec3<f32>, b: vec3<f32>, width: f32) -> Stroke {
    var o: Stroke;
    var p = g.view_proj * vec4<f32>(a, 1.0);
    var q = g.view_proj * vec4<f32>(b, 1.0);
    var wp = a;
    var wq = b;
    if (g.near.x > 0.0) {
        // Only what is in front of the eye.
        if (max(p.w, q.w) <= g.near.x) {
            o.pos = vec4<f32>(2.0, 2.0, 2.0, 1.0);
            return o;
        }
        if (p.w < g.near.x) {
            let t = (g.near.x - p.w) / (q.w - p.w);
            p = mix(p, q, t);
            wp = mix(wp, wq, t);
        } else if (q.w < g.near.x) {
            let t = (g.near.x - q.w) / (p.w - q.w);
            q = mix(q, p, t);
            wq = mix(wq, wp, t);
        }
    }
    let way = (q.xy / q.w - p.xy / p.w) * g.size.xy;
    let l = length(way);
    var side = vec2<f32>(0.0, 1.0);
    if (l > 1e-6) { side = vec2<f32>(-way.y, way.x) / l; }
    let half = max(width * g.size.z, 1.0) * 0.5;
    let up = f32(k >> 1u) * 2.0 - 1.0;
    // (A little longer: no gaps in a bend.)
    let on = (f32(k & 1u) * 2.0 - 1.0) * vec2<f32>(side.y, -side.x) * 0.5;
    let first = (k & 1u) == 0u;
    var e = select(q, p, first);
    o.world = select(wq, wp, first);
    e = vec4<f32>(e.xy + (side * up + on) * half * 2.0 / g.size.xy * e.w, e.zw);
    o.depth = nearer(e.z / e.w);
    o.pos = vec4<f32>(e.xy, 0.5 * e.w, e.w);
    return o;
}
"#;

const SHADER: &str = r#"
struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) @interpolate(flat) rgb: vec3<f32>,
    @location(2) @interpolate(linear) depth: f32,
};

struct FOut {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
};

@vertex fn vs(@builtin(vertex_index) k: u32, @location(0) a: vec3<f32>, @location(1) b: vec3<f32>,
              @location(2) c: vec4<f32>) -> VOut {
    let s = stroke(k, a, b, c.a * 255.0 / 32.0);
    return VOut(s.pos, s.world, c.rgb, s.depth);
}

fn color(i: VOut, solid: f32) -> FOut {
    if (cut_away(i.world)) { discard; }
    return FOut(vec4<f32>(i.rgb, solid), clamp(i.depth, 0.0, 1.0));
}

@fragment fn fs(i: VOut) -> FOut { return color(i, 1.0); }

// Behind something else.
@fragment fn fs_behind(i: VOut) -> FOut { return color(i, 0.25); }
"#;

pub struct Pipe {
    front: wgpu::RenderPipeline,
    behind: wgpu::RenderPipeline,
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
            label: Some("axes shader"),
            source: wgpu::ShaderSource::Wgsl([COMMON, SHADER].concat().into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("axes bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let all = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("axes layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let attributes = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Unorm8x4];
        let make = |fs: &str, compare: wgpu::CompareFunction| {
            let pieces = wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<Piece>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &attributes,
            };
            // The alpha of the picture stays that of the surface behind the line.
            let blend = wgpu::BlendState {
                color: wgpu::BlendState::ALPHA_BLENDING.color,
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Zero,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
            };
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("axes"),
                layout: Some(&all),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[Some(pieces)],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleStrip,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: depth,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(compare),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState {
                    count: samples,
                    ..Default::default()
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: color,
                        blend: Some(blend),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        Pipe {
            front: make("fs", wgpu::CompareFunction::GreaterEqual),
            behind: make("fs_behind", wgpu::CompareFunction::Less),
            layout,
        }
    }
}

/// How the lines of a file are seen.
pub struct Eye {
    pub view: Mat4,
    pub size: [u32; 2],
    /// Pixels of the picture for a point on the screen.
    pub scale: f32,
    /// 0: a parallel view.
    pub near: f32,
    pub shift: f32,
}

/// The lines of a file on the graphics card.
pub struct Lines {
    pub list: Vec<Line>,
    pieces: wgpu::Buffer,
    count: u32,
    globals: wgpu::Buffer,
    group: wgpu::BindGroup,
}

impl Lines {
    pub fn new(device: &wgpu::Device, pipe: &Pipe, list: Vec<Line>) -> Lines {
        let mut pieces = Vec::new();
        for l in &list {
            let [r, g, b] = l.color();
            let color = [r, g, b, if l.road { 80 } else { 52 }];
            pieces.extend(l.points.windows(2).map(|w| Piece {
                a: w[0].to_array(),
                b: w[1].to_array(),
                color,
            }));
        }
        let globals = Globals::buffer(device);
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("axes bg"),
            layout: &pipe.layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: globals.as_entire_binding(),
            }],
        });
        Lines {
            pieces: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("axes"),
                contents: bytemuck::cast_slice(&pieces),
                usage: wgpu::BufferUsages::VERTEX,
            }),
            count: pieces.len() as u32,
            list,
            globals,
            group,
        }
    }

    pub fn bounds(&self) -> [f32; 6] {
        let points = self.list.iter().flat_map(|l| &l.points);
        cull::bounds_of(points.map(|p| p.to_array()))
    }

    pub fn prepare(&self, queue: &wgpu::Queue, eye: &Eye, planes: [[f32; 4]; MAX_PLANES]) {
        Globals::new(eye, planes, 0).write(queue, &self.globals);
    }

    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, pipe: &Pipe) {
        if self.count == 0 {
            return;
        }
        pass.set_bind_group(0, &self.group, &[]);
        pass.set_vertex_buffer(0, self.pieces.slice(..));
        for p in [&pipe.behind, &pipe.front] {
            pass.set_pipeline(p);
            pass.draw(0..4, 0..self.count);
        }
    }
}

/// A name at the end of a line, on the picture.
#[derive(Clone, PartialEq, Debug)]
pub struct Tag {
    pub text: String,
    pub color: [u8; 3],
    /// Where the line ends or leaves the picture, and which way it goes there.
    pub at: egui::Pos2,
    pub way: egui::Vec2,
    /// The line really ends here.
    pub end: bool,
}

/// The part of a piece from `a` to `b` where all these numbers are not negative; they are given
/// for its start and its end.
fn part(limits: impl Iterator<Item = (f64, f64)>) -> Option<(f64, f64)> {
    let (mut t0, mut t1) = (0f64, 1f64);
    for (a, b) in limits {
        if a < 0.0 && b < 0.0 {
            return None;
        }
        if a < 0.0 {
            t0 = t0.max(a / (a - b));
        } else if b < 0.0 {
            t1 = t1.min(a / (a - b));
        }
    }
    (t0 <= t1).then_some((t0, t1))
}

/// The two ends of a line as far as it can be seen in `rect`.
fn tags(l: &Line, view: Mat4, near: f32, planes: &[Option<Plane>], rect: egui::Rect) -> Vec<Tag> {
    let seen = |a: Vec3, b: Vec3| {
        let (p, q) = (view * a.extend(1.0), view * b.extend(1.0));
        let front = (near > 0.0).then_some((p.w - near, q.w - near));
        let front = front.map(|x| (x.0 as f64, x.1 as f64));
        let cut = planes.iter().flatten().map(|n| {
            let up = |p: Vec3| n.pos - glam::DVec3::from(n.normal).dot(p.as_dvec3());
            (up(a), up(b))
        });
        // (Exactly in the plane is not cut away, also with small errors.)
        let slack = (a.length().max(b.length()) as f64 * 1e-6).max(1e-9);
        let cut = cut.map(|x| (x.0 + slack, x.1 + slack));
        // The sides of the picture, before dividing by the depth: right also behind the eye.
        let sides = [(p.x, p.w, q.x, q.w), (p.y, p.w, q.y, q.w)].into_iter();
        let sides = sides.flat_map(|(x, w, y, v)| [(w - x, v - y), (w + x, v + y)]);
        let sides = sides.map(|x| (x.0 as f64, x.1 as f64));
        let (t0, t1) = part(front.into_iter().chain(cut).chain(sides))?;
        let at = |t: f64| {
            let r = p + (q - p) * t as f32;
            egui::pos2(
                rect.min.x + (r.x / r.w + 1.0) * 0.5 * rect.width(),
                rect.min.y + (1.0 - r.y / r.w) * 0.5 * rect.height(),
            )
        };
        Some((at(t0), at(t1), t0 == 0.0, t1 == 1.0))
    };
    let pieces = l.points.windows(2);
    let pieces: Vec<_> = pieces.map(|w| seen(w[0], w[1])).collect();
    let Some(a) = pieces.iter().position(|p| p.is_some()) else {
        return Vec::new();
    };
    let b = pieces.iter().rposition(|p| p.is_some()).unwrap_or(a);
    let (Some(first), Some(last)) = (pieces[a], pieces[b]) else {
        return Vec::new();
    };
    let make = |at: egui::Pos2, from: egui::Pos2, end: bool| Tag {
        text: l.name.clone(),
        color: l.color(),
        at,
        way: (at - from).normalized(),
        end,
    };
    // (A round one that is closed needs its name only once.)
    let closed = l.points.len() > 3 && l.points.first() == l.points.last();
    let start = make(first.0, first.1, a == 0 && first.2);
    let end = make(last.1, last.0, b + 1 == pieces.len() && last.3);
    match (closed && start.end && end.end) || start.at.distance(end.at) < 30.0 {
        true => vec![start],
        false => vec![start, end],
    }
}

/// Writes the names of the lines at their ends, or where they leave the picture; those that would
/// cover others are left out.
pub fn draw_names<'a>(
    painter: &egui::Painter,
    rect: egui::Rect,
    near: f32,
    files: impl Iterator<Item = (&'a Lines, Mat4, Vec<Option<Plane>>)>,
) {
    let mut all: Vec<Tag> = Vec::new();
    for (lines, view, planes) in files {
        let named = lines.list.iter().filter(|l| !l.name.is_empty());
        all.extend(named.flat_map(|l| tags(l, view, near, &planes, rect)));
    }
    // Real ends first.
    all.sort_by_key(|t| !t.end);
    let (mut taken, mut grid) = (Vec::new(), HashMap::new());
    let font = egui::FontId::proportional(13.0);
    let black = egui::Color32::BLACK;
    for t in all {
        let short: String = t.text.chars().take(40).collect();
        let text = painter.layout_no_wrap(short, font.clone(), black);
        let h = text.size().y + 7.0;
        let size = egui::vec2((text.size().x + 11.0).max(h), h);
        // Past the end of the line, but inside the picture.
        let way = match t.way.is_finite() {
            true => t.way,
            false => egui::Vec2::ZERO,
        };
        let reach = (size.x / 2.0 / way.x.abs().max(1e-6)).min(h / 2.0 / way.y.abs().max(1e-6));
        let reach = reach.min(size.x / 2.0);
        let room = rect.shrink2(size / 2.0 + egui::vec2(3.0, 3.0));
        if !room.is_positive() {
            return;
        }
        let r = egui::Rect::from_center_size(room.clamp(t.at + way * reach), size);
        if !super::labels::place(&mut taken, &mut grid, r) {
            continue;
        }
        let [cr, cg, cb] = t.color;
        let line = egui::Stroke::new(1.6, egui::Color32::from_rgb(cr, cg, cb));
        let round = egui::CornerRadius::same((h / 2.0) as u8);
        let white = egui::Color32::from_white_alpha(240);
        painter.rect(r, round, white, line, egui::StrokeKind::Inside);
        painter.galley(r.center() - text.size() / 2.0, text, black);
    }
}

impl App {
    /// The lines of a file were read.
    pub fn axes_ready(&mut self, key: u64, axes: ifc_core::axes::Axes) {
        let Some(d) = self.doc_mut(key) else { return };
        let missing = axes.missing;
        d.axes = Some(Arc::new(axes));
        d.state_sig = (u64::MAX, 0);
        if missing > 0 {
            self.status += &format!(
                " Grid lines or road axes that are not (completely) shown: {}. Their line is \
                 missing in the file, or of a kind that is not known.",
                fmt_n(missing)
            );
        }
    }
}

impl Doc {
    /// The lines as the file is now: with moved and copied grids, without those that are deleted
    /// or hidden.
    pub fn axis_lines(&self, origin: [f64; 3]) -> Vec<Line> {
        let (Some(m), Some(axes)) = (&self.model, &self.axes) else {
            return Vec::new();
        };
        let plan = self.plan.as_ref().filter(|p| p.0 == self.generation);
        let plan = plan.map(|p| p.1.as_ref());
        let shown = |p: u32| {
            let rec = m.products[p as usize].rec;
            !self.hidden_3d.contains(&p) && !hidden(&self.user_deleted, plan, rec)
        };
        let mut own: Vec<u32> = axes.list.iter().map(|a| a.product).collect();
        own.dedup();
        let mut out = Vec::new();
        for (_, of, by) in self.places_of(m, &own).into_iter().filter(|p| shown(p.0)) {
            for a in axes.list.iter().filter(|a| a.product == of) {
                let at = |p: &glam::DVec3| {
                    let p = by.transform_point3(*p) - glam::DVec3::from(origin);
                    p.as_vec3()
                };
                out.push(Line {
                    road: a.road,
                    name: a.name.clone(),
                    points: a.points.iter().map(at).collect(),
                });
            }
        }
        out
    }

    /// These elements of the file and their copies: the number, which one it shows, and how that
    /// was moved.
    pub fn places_of(&self, m: &Model, own: &[u32]) -> Vec<(u32, u32, glam::DAffine3)> {
        if own.is_empty() {
            return Vec::new();
        }
        let way = |p: u32| {
            let moved = self.placed.0.get(&m.products[p as usize].rec).copied();
            moved.unwrap_or_default()
        };
        let mut out: Vec<_> = own.iter().map(|&p| (p, p, way(p))).collect();
        let own: HashSet<u32> = own.iter().copied().collect();
        for p in m.in_file().1 as u32..m.products.len() as u32 {
            if let Some(o) = m.origin(p).filter(|o| own.contains(&o.root)) {
                out.push((p, o.root, way(p) * o.way));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_where_a_line_leaves_the_picture() {
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(200.0, 100.0));
        let line = |a: [f32; 3], b: [f32; 3]| Line {
            road: false,
            name: "A".into(),
            points: vec![Vec3::from(a), Vec3::from(b)],
        };
        let see = |l: &Line, planes: &[Option<Plane>]| {
            let t = tags(l, Mat4::IDENTITY, 0.0, planes, rect);
            let t = t.iter().map(|t| (t.at.x.round(), t.at.y.round(), t.end));
            t.collect::<Vec<_>>()
        };
        // Ends inside on the left, goes on to the right.
        let l = line([-0.5, 0.0, 0.0], [3.0, 0.0, 0.0]);
        assert_eq!(see(&l, &[]), [(50.0, 50.0, true), (200.0, 50.0, false)]);
        // Cut by a section.
        let cut = Plane {
            normal: [1.0, 0.0, 0.0],
            pos: 0.5,
        };
        assert_eq!(see(&l, &[Some(cut)]).last(), Some(&(150.0, 50.0, false)));
        // Seen along the line: only one name. And not in the picture at all.
        assert_eq!(see(&line([0.0; 3], [0.0, 0.0, 9.0]), &[]).len(), 1);
        assert!(see(&line([2.0, 0.0, 0.0], [3.0, 5.0, 0.0]), &[]).is_empty());
    }
}
