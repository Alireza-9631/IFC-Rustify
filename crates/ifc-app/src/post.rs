//! The last step of drawing: soft shadows where surfaces meet (ambient occlusion) and dark lines
//! along edges, both worked out from the depth of the finished picture. Their cost depends on the
//! size of the picture, not on the size of the model.

use eframe::egui_wgpu::wgpu;

pub const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const SHADOW_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;
pub const MSAA: u32 = 4;

/// Radius of the soft shadows, as a part of the height of the picture.
const RADIUS: f32 = 0.05;

/// Pixels around a tile that the effects look at.
pub fn margin(height: u32) -> u32 {
    (height as f32 * RADIUS).ceil() as u32 + 16
}

/// How the depth buffer was made. See the shader.
#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Params {
    /// Size of the whole picture, and where this tile starts in it.
    pub full: [f32; 2],
    pub origin: [f32; 2],
    /// Half the width and height of the view at depth 1.
    pub half: [f32; 2],
    pub near: f32,
    pub far: f32,
    pub dist: f32,
    pub parallel: u32,
    pub effects: u32,
    /// Distance between the pixels compared to find edges.
    pub step: i32,
}

const SHADER: &str = r#"
struct Params {
    full: vec2<f32>, origin: vec2<f32>, half: vec2<f32>, near: f32, far: f32,
    dist: f32, parallel: u32, effects: u32, step: i32,
};
@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var color: texture_2d<f32>;
@group(0) @binding(2) var depth: texture_depth_multisampled_2d;
@group(1) @binding(0) var shadow: texture_2d<f32>;

const RADIUS = 0.05;

@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(f32(i & 1u) * 4.0 - 1.0, f32(i >> 1u) * 4.0 - 1.0, 0.0, 1.0);
}

fn inside(q: vec2<i32>) -> vec2<i32> {
    return clamp(q, vec2<i32>(0), vec2<i32>(textureDimensions(depth)) - 1);
}

fn raw(q: vec2<i32>, s: i32) -> f32 {
    return textureLoad(depth, inside(q), s);
}

fn far_off(z: f32) -> f32 {
    if (p.parallel != 0u) { return p.far - z * (p.far - p.near); }
    return p.near / max(z, 1e-20);
}

// Size of the picture's half height at a depth.
fn half_height(d: f32) -> f32 {
    return p.half.y * select(d, p.dist, p.parallel != 0u);
}

fn place(q: vec2<i32>, d: f32) -> vec3<f32> {
    let at = (vec2<f32>(q) + p.origin + 0.5) / p.full * 2.0 - 1.0;
    let k = select(d, p.dist, p.parallel != 0u);
    return vec3<f32>(at.x * p.half.x * k, -at.y * p.half.y * k, d);
}

fn at(q: vec2<i32>) -> vec3<f32> {
    return place(q, far_off(raw(q, 0)));
}

@fragment fn fs_shadow(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let q = vec2<i32>(pos.xy);
    let z = raw(q, 0);
    if (z <= 0.0) { return vec4<f32>(1.0); }
    let o = place(q, far_off(z));
    // The surface's direction, from the neighbours that are most likely on the same surface.
    let l = o - at(q - vec2<i32>(1, 0));
    let r = at(q + vec2<i32>(1, 0)) - o;
    let t = o - at(q - vec2<i32>(0, 1));
    let b = at(q + vec2<i32>(0, 1)) - o;
    let dx = select(r, l, abs(l.z) < abs(r.z));
    let dy = select(b, t, abs(t.z) < abs(b.z));
    var n = normalize(cross(dx, dy));
    if (dot(n, select(o, vec3<f32>(0.0, 0.0, 1.0), p.parallel != 0u)) > 0.0) { n = -n; }

    let pixels = RADIUS * p.full.y;
    let radius = RADIUS * 2.0 * half_height(o.z);
    // Another set of directions for each pixel, evened out when it is used.
    let g = pos.xy + p.origin;
    let turn = 6.2831853 * fract(52.9829189 * fract(dot(g, vec2<f32>(0.06711056, 0.00583715))));
    var sum = 0.0;
    for (var i = 0; i < 20; i++) {
        let a = (f32(i) + 0.5) / 20.0;
        let angle = turn + f32(i) * 2.3999632;
        let away = vec2<f32>(cos(angle), sin(angle)) * (1.5 + pixels * a * a);
        let m = q + vec2<i32>(round(away));
        let y = raw(m, 0);
        if (y <= 0.0 || any(m != inside(m))) { continue; }
        let v = place(m, far_off(y)) - o;
        let len = length(v);
        let part = max(1.0 - len / radius, 0.0);
        sum += max(dot(v, n) / max(len, 1e-20) - 0.06, 0.0) * sqrt(part);
    }
    return vec4<f32>(clamp(1.0 - sum / 20.0 * 1.9, 0.0, 1.0));
}

// Depth changes evenly over a flat surface; edges are where it does not.
fn edge(q: vec2<i32>, s: i32) -> f32 {
    let z = raw(q, s);
    if (z <= 0.0) { return 0.0; }
    let e = p.step;
    let x = raw(q - vec2<i32>(e, 0), s) + raw(q + vec2<i32>(e, 0), s) - 2.0 * z;
    let y = raw(q - vec2<i32>(0, e), s) + raw(q + vec2<i32>(0, e), s) - 2.0 * z;
    var scale = p.full.y / (2.0 * p.half.y * f32(e));
    if (p.parallel != 0u) {
        scale *= (p.far - p.near) / p.dist;
    } else {
        scale /= z;
    }
    let bend = vec2<f32>(x, y) * scale;
    // In front of something, or an outer corner. An inner corner, but not what lies behind an
    // outline: that would draw it twice.
    let front = max(-bend.x, -bend.y);
    let back = max(bend.x, bend.y);
    return max(smoothstep(0.4, 1.3, front), smoothstep(0.4, 1.3, back) * (1.0 - smoothstep(6.0, 12.0, back)));
}

@fragment fn fs_final(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let q = vec2<i32>(pos.xy);
    let c = textureLoad(color, q, 0);
    if (p.effects == 0u) { return vec4<f32>(c.rgb, 1.0); }
    let line = (edge(q, 0) + edge(q, 1) + edge(q, 2) + edge(q, 3)) * 0.25;
    var light = 1.0;
    let z = raw(q, 0);
    if (z > 0.0) {
        let d = far_off(z);
        let room = RADIUS * half_height(d) * 0.5;
        var sum = 0.0;
        var weight = 0.0;
        for (var i = -3; i <= 3; i++) {
            for (var j = -3; j <= 3; j++) {
                let m = inside(q + vec2<i32>(i, j) * max(p.step, 1));
                let y = raw(m, 0);
                if (y <= 0.0) { continue; }
                let w = max(1.0 - abs(far_off(y) - d) / room, 0.0) + 1e-4;
                sum += textureLoad(shadow, m, 0).r * w;
                weight += w;
            }
        }
        light = sum / max(weight, 1e-6);
    }
    // Alpha: how much of what is seen is a solid surface.
    let rgb = c.rgb * mix(1.0, light, c.a) * (1.0 - 0.55 * line * c.a);
    return vec4<f32>(rgb, 1.0);
}
"#;

/// The textures one picture (or tile) is drawn into.
pub struct Frame {
    pub size: [u32; 2],
    /// Colour and depth with several samples per pixel.
    pub msaa: wgpu::TextureView,
    pub depth: wgpu::TextureView,
    pub resolve: wgpu::TextureView,
    pub result: wgpu::Texture,
    pub result_view: wgpu::TextureView,
    shadow: wgpu::TextureView,
    params: wgpu::Buffer,
    input: wgpu::BindGroup,
    shadow_input: wgpu::BindGroup,
}

pub struct Post {
    input: wgpu::BindGroupLayout,
    shadow_input: wgpu::BindGroupLayout,
    shadow: wgpu::RenderPipeline,
    last: wgpu::RenderPipeline,
}

impl Post {
    pub fn new(device: &wgpu::Device) -> Post {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("post shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty,
            count: None,
        };
        let texture = |sample_type, multisampled| wgpu::BindingType::Texture {
            sample_type,
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled,
        };
        let float = wgpu::TextureSampleType::Float { filterable: false };
        let input = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("post input"),
            entries: &[
                entry(
                    0,
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
                entry(1, texture(float, false)),
                entry(2, texture(wgpu::TextureSampleType::Depth, true)),
            ],
        });
        let shadow_input = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("post shadow"),
            entries: &[entry(0, texture(float, false))],
        });
        let make = |fs: &str, format, groups: &[Option<&wgpu::BindGroupLayout>]| {
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(fs),
                bind_group_layouts: groups,
                immediate_size: 0,
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fs),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::TextureFormat::into(format))],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        Post {
            shadow: make("fs_shadow", SHADOW_FORMAT, &[Some(&input)]),
            last: make(
                "fs_final",
                COLOR_FORMAT,
                &[Some(&input), Some(&shadow_input)],
            ),
            input,
            shadow_input,
        }
    }

    pub fn frame(&self, device: &wgpu::Device, size: [u32; 2]) -> Frame {
        let tex = |label: &str, format, sample_count, extra| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | extra,
                view_formats: &[],
            })
        };
        let view = |t: &wgpu::Texture| t.create_view(&Default::default());
        let read = wgpu::TextureUsages::TEXTURE_BINDING;
        let msaa = view(&tex(
            "msaa",
            COLOR_FORMAT,
            MSAA,
            wgpu::TextureUsages::empty(),
        ));
        let depth = view(&tex("depth", DEPTH_FORMAT, MSAA, read));
        let resolve = view(&tex("resolve", COLOR_FORMAT, 1, read));
        let shadow = view(&tex("shadow", SHADOW_FORMAT, 1, read));
        let result = tex(
            "result",
            COLOR_FORMAT,
            1,
            read | wgpu::TextureUsages::COPY_SRC,
        );
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("post params"),
            size: std::mem::size_of::<Params>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let input = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("post input"),
            layout: &self.input,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&resolve),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&depth),
                },
            ],
        });
        let shadow_input = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("post shadow"),
            layout: &self.shadow_input,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&shadow),
            }],
        });
        Frame {
            size,
            msaa,
            depth,
            resolve,
            result_view: view(&result),
            result,
            shadow,
            params,
            input,
            shadow_input,
        }
    }

    /// Makes `result` out of the drawn colours and depth.
    pub fn run(
        &self,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        f: &Frame,
        params: Params,
    ) {
        queue.write_buffer(&f.params, 0, bytemuck::bytes_of(&params));
        let mut draw = |pipeline: &wgpu::RenderPipeline, to: &wgpu::TextureView, last: bool| {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("post"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: to,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &f.input, &[]);
            if last {
                pass.set_bind_group(1, &f.shadow_input, &[]);
            }
            pass.draw(0..3, 0..1);
        };
        if params.effects != 0 {
            draw(&self.shadow, &f.shadow, false);
        }
        draw(&self.last, &f.result_view, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shader_is_valid() {
        use wgpu::naga;
        let m = naga::front::wgsl::parse_str(SHADER).unwrap_or_else(|e| panic!("{e:?}"));
        naga::valid::Validator::new(Default::default(), Default::default())
            .validate(&m)
            .unwrap();
        assert_eq!(std::mem::size_of::<Params>(), 48);
        assert!(SHADER.contains(&format!("const RADIUS = {RADIUS};")));
    }
}
