//! Point clouds in the 3D view: how they are drawn, and points to measure from.

use super::viewer::{Plane, Position, Space, MAX_PLANES};
use eframe::wgpu;
use glam::{DMat4, DVec3, Mat4, Vec3};
use ifc_core::cloud::{Cloud, Point};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use wgpu::util::DeviceExt;

/// Points in one buffer (64 MB: any graphics card takes that).
const CHUNK: usize = 4 << 20;
/// At least so many are drawn while the view moves.
const FEW: usize = 500_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Paint {
    /// As the camera of the scanner saw it.
    #[default]
    Color,
    /// How much light came back.
    Light,
    Height,
    Plain,
}

/// Where a cloud is and how it looks. Remembered for each file.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    pub path: PathBuf,
    pub at: [f64; 3],
    pub turn: [f64; 3],
    /// Metres per unit of the file.
    pub unit: f64,
    pub paint: Paint,
    /// Of a point, in pixels.
    pub size: f32,
}

impl Default for Look {
    fn default() -> Self {
        Look {
            path: PathBuf::new(),
            at: [0.0; 3],
            turn: [0.0; 3],
            unit: 1.0,
            paint: Paint::Color,
            size: 2.0,
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct Globals {
    view_proj: [[f32; 4]; 4],
    /// Half a point, as a part of the picture; how it is painted.
    size: [f32; 4],
    /// `xyz · p + w` is the height, from 0 to 1.
    height: [f32; 4],
    planes: [[f32; 4]; MAX_PLANES],
}

const SHADER: &str = r#"
struct Globals { view_proj: mat4x4<f32>, size: vec4<f32>, height: vec4<f32>,
                 planes: array<vec4<f32>, 10> };
@group(0) @binding(0) var<uniform> g: Globals;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) @interpolate(flat) rgb: vec3<f32>,
};

@vertex fn vs(@builtin(vertex_index) k: u32, @location(0) p: vec3<f32>,
              @location(1) c: vec4<f32>) -> VOut {
    var o: VOut;
    for (var i = 0u; i < 10u; i++) {
        if (dot(g.planes[i].xyz, p) > g.planes[i].w) {
            o.pos = vec4<f32>(2.0, 2.0, 2.0, 1.0);
            return o;
        }
    }
    o.pos = g.view_proj * vec4<f32>(p, 1.0);
    let corner = vec2<f32>(f32(k & 1u), f32(k >> 1u)) * 2.0 - 1.0;
    o.pos = vec4<f32>(o.pos.xy + corner * g.size.xy * o.pos.w, o.pos.zw);
    if (g.size.z == 0.0) {
        o.rgb = c.rgb;
    } else if (g.size.z == 1.0) {
        o.rgb = vec3<f32>(0.12 + 0.88 * c.a);
    } else if (g.size.z == 2.0) {
        // Blue below, over green, to red above.
        let h = clamp(dot(g.height.xyz, p) + g.height.w, 0.0, 1.0) * 4.0;
        o.rgb = clamp(vec3<f32>(h - 2.0, 2.0 - abs(h - 2.0), 2.0 - h), vec3<f32>(0.0), vec3<f32>(1.0))
                * 0.85 + 0.1;
    } else {
        o.rgb = vec3<f32>(0.95, 0.62, 0.2);
    }
    return o;
}

// Alpha 0: no shadows and edge lines between points.
@fragment fn fs(i: VOut) -> @location(0) vec4<f32> {
    return vec4<f32>(i.rgb, 0.0);
}
"#;

pub struct Pipe {
    pipeline: wgpu::RenderPipeline,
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
            label: Some("cloud shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("cloud bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let all = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("cloud layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let points = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Point>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Unorm8x4],
        };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("cloud"),
            layout: Some(&all),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(points)],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: depth,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Greater),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: samples,
                ..Default::default()
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(color.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        Pipe { pipeline, layout }
    }
}

/// A cloud on the graphics card.
pub struct Scan {
    pub key: u64,
    pub look: Look,
    pub visible: bool,
    pub cloud: Cloud,
    /// From the cloud to the view.
    pub place: DMat4,
    buffers: Vec<(wgpu::Buffer, u32)>,
    globals: wgpu::Buffer,
    group: wgpu::BindGroup,
}

impl Scan {
    pub fn new(device: &wgpu::Device, pipe: &Pipe, key: u64, cloud: Cloud, look: Look) -> Scan {
        let make = |points: &[Point]| {
            let b = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("points"),
                contents: bytemuck::cast_slice(points),
                usage: wgpu::BufferUsages::VERTEX,
            });
            (b, points.len() as u32)
        };
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("cloud globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("cloud bg"),
            layout: &pipe.layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: globals.as_entire_binding(),
            }],
        });
        Scan {
            key,
            look,
            visible: true,
            place: DMat4::IDENTITY,
            buffers: cloud.points.chunks(CHUNK).map(make).collect(),
            cloud,
            globals,
            group,
        }
    }

    pub fn settle(&mut self, space: Space) {
        let p = Position {
            at: self.look.at,
            turn: self.look.turn,
        };
        // (Around the zero point of the file, in its own unit.)
        self.place = p.matrix(space, self.look.unit, self.cloud.origin);
    }

    /// Bounds in the coordinates of the view.
    pub fn bounds(&self) -> [f32; 6] {
        let b = self.cloud.bounds;
        let (mut lo, mut hi) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
        for c in 0..8 {
            let at = |k: usize| b[if c >> k & 1 == 0 { k } else { k + 3 }] as f64;
            let p = self.place.transform_point3(DVec3::new(at(0), at(1), at(2)));
            (lo, hi) = (lo.min(p.as_vec3()), hi.max(p.as_vec3()));
        }
        [lo.x, lo.y, lo.z, hi.x, hi.y, hi.z]
    }

    /// Section planes in the coordinates of the cloud: `xyz · p <= w` stays.
    fn planes(&self, planes: &[Option<Plane>; MAX_PLANES]) -> [[f32; 4]; MAX_PLANES] {
        planes.map(|p| {
            let Some(p) = p else {
                return [0.0, 0.0, 0.0, 1.0];
            };
            let n = self.place.matrix3_transpose_times(p.normal.into());
            let w = p.pos - DVec3::from(p.normal).dot(self.place.w_axis.truncate());
            // (A length of one keeps the numbers small.)
            let l = n.length().max(1e-300);
            [n.x / l, n.y / l, n.z / l, w / l].map(|x| x as f32)
        })
    }

    /// Prepares drawing into a picture (or a part of one) of `size` pixels. `scale`: pixels of the
    /// picture for one on the screen.
    pub fn prepare(
        &self,
        queue: &wgpu::Queue,
        view: Mat4,
        size: [u32; 2],
        scale: f32,
        planes: &[Option<Plane>; MAX_PLANES],
    ) {
        let half = self.look.size.max(1.0) * scale;
        let b = self.bounds();
        let up = self.place.matrix3_transpose_times(DVec3::Z);
        let (low, high) = (b[2] as f64, (b[5] - b[2]).max(1e-6) as f64);
        let above = (self.place.w_axis.z - low) / high;
        let g = Globals {
            view_proj: (view * self.place.as_mat4()).to_cols_array_2d(),
            size: [
                half / size[0] as f32,
                half / size[1] as f32,
                self.paint() as u32 as f32,
                0.0,
            ],
            height: [up.x / high, up.y / high, up.z / high, above].map(|x| x as f32),
            planes: self.planes(planes),
        };
        queue.write_buffer(&self.globals, 0, bytemuck::bytes_of(&g));
    }

    /// How it is painted: files do not always have what was chosen.
    pub fn paint(&self) -> Paint {
        let c = &self.cloud;
        match self.look.paint {
            Paint::Color if !c.has_color && c.has_light => Paint::Light,
            Paint::Color if !c.has_color => Paint::Height,
            Paint::Light if !c.has_light => Paint::Height,
            p => p,
        }
    }

    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, pipe: &Pipe, share: f32) {
        let all = self.cloud.points.len();
        let mut left = ((all as f32 * share) as usize).max(FEW.min(all));
        pass.set_pipeline(&pipe.pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        for (b, n) in &self.buffers {
            let n = (*n as usize).min(left);
            if n == 0 {
                break;
            }
            pass.set_vertex_buffer(0, b.slice(..));
            pass.draw(0..4, 0..n as u32);
            left -= n;
        }
    }

    /// The point in front that is nearest to a place in the picture (both from -1 to 1), at most
    /// `reach` pixels away: its place in the view, how deep it is, and how far from there.
    pub fn nearest(
        &self,
        view: Mat4,
        size: [f32; 2],
        at: [f32; 2],
        reach: f32,
        planes: &[Option<Plane>; MAX_PLANES],
    ) -> Option<(DVec3, f32)> {
        let m = view * self.place.as_mat4();
        let planes = self.planes(planes);
        let kept = |p: &Point| {
            let p = Vec3::from(p.at);
            planes
                .iter()
                .all(|n| Vec3::new(n[0], n[1], n[2]).dot(p) <= n[3])
        };
        // (Depth as on the graphics card: more is nearer.)
        let seen = |p: &Point| {
            let q = m * Vec3::from(p.at).extend(1.0);
            let x = (q.x / q.w - at[0]) * 0.5 * size[0];
            let y = (q.y / q.w - at[1]) * 0.5 * size[1];
            let d = x * x + y * y;
            (q.w > 0.0 && d <= reach * reach && kept(p)).then_some((d, q.z / q.w, q.w))
        };
        let all = self.cloud.points.par_iter();
        let front = all.filter_map(|p| seen(p).map(|s| (s.1, s.2)));
        let front = front.reduce_with(|a, b| if a.0 >= b.0 { a } else { b })?;
        // Of the same surface: hardly deeper than the first one.
        let same = |s: &(f32, f32, f32)| match (front.1 - 1.0).abs() < 1e-6 {
            true => s.1 >= front.0 - 0.002,
            false => s.2 <= front.1 * 1.03,
        };
        let all = self.cloud.points.par_iter();
        let near = all.filter_map(|p| seen(p).filter(same).map(|s| (s.0, p)));
        let (_, p) = near.reduce_with(|a, b| if a.0 <= b.0 { a } else { b })?;
        let p = DVec3::new(p.at[0] as f64, p.at[1] as f64, p.at[2] as f64);
        let p = self.place.transform_point3(p);
        let q = view * p.as_vec3().extend(1.0);
        Some((p, q.z / q.w))
    }
}

trait Turn {
    fn matrix3_transpose_times(&self, v: DVec3) -> DVec3;
}

impl Turn for DMat4 {
    fn matrix3_transpose_times(&self, v: DVec3) -> DVec3 {
        let col = |c: glam::DVec4| c.truncate().dot(v);
        DVec3::new(col(self.x_axis), col(self.y_axis), col(self.z_axis))
    }
}
