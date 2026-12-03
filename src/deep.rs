//! Picture precision: a display composited at 16 bits a channel
//! (`show::Precision`, `OutputConfig::precision`).
//!
//! At 8 bits (the default) an output window composites straight into its
//! surface with the compositor and edge blend for the surface's format, the
//! commands of every NewQ before this one (`WindowKit::draw`, byte for byte).
//!
//! At 16 bits the layers, fades, crossfades, the edge blend, the black-level
//! lift, the corner pin and the mesh are drawn into a picture of
//! `DEEP` (`Rgba16Float`) at the surface's size, and a last pass
//! (`PRESENT_SHADER`) puts it on the surface: to a 10-bit surface
//! (`Rgb10a2Unorm`, taken where the window offers it, `surface_format`) or
//! an 8-bit one, rounded with an ordered dither (`dithered`) so a smooth dark
//! ramp shows as fine grain rather than steps.
//!
//! Why `Rgba16Float` and not `Rgba16Unorm`: it is a core format of WebGPU,
//! renderable, blendable and filterable on every card and backend (the
//! premultiplied blending of layers needs blendable), where `Rgba16Unorm`
//! needs `TEXTURE_FORMAT_16BIT_NORM` and isn't blendable everywhere. Its
//! precision is finest in the dark (a half float has 11 bits of mantissa at
//! any level: 1/2048 of a level near white, far finer near black), which is
//! where banding shows and where the black-level lift and the edge blend's
//! gamma stretch the picture.
//!
//! Why a static dither (the same pattern every frame) and not a temporal
//! one: projectors with their own temporal processing (DLP's colour wheel and
//! dithering, LCD overdrive) and LED processors that convert the frame rate
//! beat with a pattern that changes each frame, which shows as shimmer or
//! crawling noise on a still picture; a fixed pattern of at most one level
//! is invisible at any viewing distance. It also keeps a still picture's
//! frames identical, so the window's new-picture count (`render::Shot`)
//! stays true. The pattern is an 8 × 8 ordered (Bayer) matrix: its mean over
//! a tile is exact, so a flat area keeps its level on average.
//!
//! The dither's thresholds lie within [`DEAD`, 1 - `DEAD`] of a level, not
//! the whole level: a value within `DEAD` of a level is that level, so an
//! 8-bit picture composited at 16 bits comes out on an 8-bit surface as it
//! went in (a half float's rounding near white is 0.06 of a level), and a
//! flat colour never gains grain.

use crate::gpu::{BlendPass, DrawGroup, Gpu, Slot};
use crate::show::{EdgeBlend, Precision};

/// The format a 16-bit display is composited in.
pub const DEEP: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// The surface format a 16-bit display is sent in where the window offers it.
pub const TEN_BIT: wgpu::TextureFormat = wgpu::TextureFormat::Rgb10a2Unorm;

/// How near a level (in levels) a value is taken as that level, without
/// dither.
pub const DEAD: f32 = 0.1;

/// The surface format a window draws in (pure): its first choice
/// (`Gpu::surface_config`) at 8 bits; at 16 bits a 10-bit format if the
/// window offers one, else the same.
pub fn surface_format(
    base: wgpu::TextureFormat,
    offered: &[wgpu::TextureFormat],
    deep: bool,
) -> wgpu::TextureFormat {
    if deep && offered.contains(&TEN_BIT) {
        TEN_BIT
    } else {
        base
    }
}

/// How many levels above black a surface of `format` has, for the dither:
/// 1023 for 10 bits, 255 for 8; 0 (no dither) for a float surface or one
/// that encodes sRGB itself (rounding after its curve isn't ours to dither).
pub fn dither_levels(format: wgpu::TextureFormat) -> f32 {
    use wgpu::TextureFormat as F;
    match format {
        F::Rgb10a2Unorm => 1023.0,
        F::Rgba8Unorm | F::Bgra8Unorm => 255.0,
        _ => 0.0,
    }
}

/// (Tests: the reference for the present shader.) The 8 × 8 ordered-dither
/// matrix: a number 0..63 for pixel (x, y), each
/// once per tile (the shader's `bayer`, bit for bit).
#[cfg(test)]
pub fn bayer(x: u32, y: u32) -> u32 {
    let (x, y) = (x & 7, y & 7);
    let xy = x ^ y;
    ((xy & 1) << 5)
        | ((y & 1) << 4)
        | ((xy & 2) << 2)
        | ((y & 2) << 1)
        | ((xy & 4) >> 1)
        | ((y & 4) >> 2)
}

/// Where between two levels pixel (x, y) rounds up: within
/// [`DEAD`, 1 - `DEAD`].
#[cfg(test)]
pub fn threshold(x: u32, y: u32) -> f32 {
    DEAD + (1.0 - 2.0 * DEAD) * (bayer(x, y) as f32 + 0.5) / 64.0
}

/// The level a value `v` (0..1) is sent as at pixel (x, y) on a surface of
/// `levels` (the present shader's sums; `levels` 0: no dither).
#[cfg(test)]
pub fn dithered(v: f32, x: u32, y: u32, levels: f32) -> f32 {
    let v = if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if levels <= 0.0 {
        return v;
    }
    ((v * levels + threshold(x, y)).floor() / levels).min(1.0)
}

/// The last pass of a 16-bit window: its picture onto the surface, dithered
/// to the surface's levels.
const PRESENT_SHADER: &str = r#"
struct Present {
    // (levels, dead zone, -, -); levels 0: no dither.
    levels: vec4<f32>,
};
@group(0) @binding(0) var<uniform> u: Present;
@group(0) @binding(1) var picture: texture_2d<f32>;

struct VOut {
    @builtin(position) pos: vec4<f32>,
};

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VOut {
    var p = array<vec2<f32>, 3>(vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0));
    var o: VOut;
    o.pos = vec4<f32>(p[i], 0.0, 1.0);
    return o;
}

// deep.rs `bayer`.
fn bayer(px: vec2<u32>) -> u32 {
    let x = px.x & 7u;
    let y = px.y & 7u;
    let xy = x ^ y;
    return ((xy & 1u) << 5u) | ((y & 1u) << 4u) | ((xy & 2u) << 2u)
        | ((y & 2u) << 1u) | ((xy & 4u) >> 1u) | ((y & 4u) >> 2u);
}

@fragment
fn fs(in: VOut) -> @location(0) vec4<f32> {
    let px = vec2<u32>(floor(in.pos.xy));
    let c = textureLoad(picture, vec2<i32>(px), 0);
    let v = clamp(c.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    let levels = u.levels.x;
    if (levels <= 0.0) {
        return vec4<f32>(v, c.a);
    }
    let dead = u.levels.y;
    let t = dead + (1.0 - 2.0 * dead) * (f32(bayer(px)) + 0.5) / 64.0;
    let q = min(floor(v * levels + vec3<f32>(t)) / levels, vec3<f32>(1.0));
    return vec4<f32>(q, c.a);
}
"#;

/// The 16-bit picture of a window, at the surface's size.
struct Picture {
    size: (u32, u32),
    view: wgpu::TextureView,
    group: wgpu::BindGroup,
}

/// What a 16-bit window draws with, made at its first 16-bit frame (a
/// window that never shows one never makes it), for one surface format.
struct DeepKit {
    surface: wgpu::TextureFormat,
    pipeline: wgpu::RenderPipeline,
    fade: BlendPass,
    present: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    uniform: wgpu::Buffer,
    picture: Option<Picture>,
}

impl DeepKit {
    fn new(gpu: &Gpu, surface: wgpu::TextureFormat) -> DeepKit {
        let device = &gpu.device;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("present"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("present"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("present"),
            source: wgpu::ShaderSource::Wgsl(PRESENT_SHADER.into()),
        });
        let present = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("present"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: surface,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("present"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        gpu.queue.write_buffer(
            &uniform,
            0,
            bytemuck::cast_slice(&[dither_levels(surface), DEAD, 0.0, 0.0]),
        );
        DeepKit {
            surface,
            pipeline: gpu.compositor.pipeline(device, DEEP),
            fade: BlendPass::new(device, DEEP),
            present,
            layout,
            uniform,
            picture: None,
        }
    }

    /// The picture at `size` (kept; made again at a new size).
    fn picture(&mut self, gpu: &Gpu, size: (u32, u32)) -> &Picture {
        if self.picture.as_ref().is_none_or(|p| p.size != size) {
            let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("16-bit picture"),
                size: wgpu::Extent3d {
                    width: size.0.max(1),
                    height: size.1.max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: DEEP,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = texture.create_view(&Default::default());
            let group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("present"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.uniform.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                ],
            });
            self.picture = Some(Picture { size, view, group });
        }
        self.picture.as_ref().expect("made above")
    }
}

/// How an output window composites: at 8 bits straight into the surface
/// (as always), at 16 through its own picture and the present pass.
pub struct WindowKit {
    format: wgpu::TextureFormat,
    pipeline: wgpu::RenderPipeline,
    fade: BlendPass,
    deep: Option<DeepKit>,
}

impl WindowKit {
    /// For a surface of `format`.
    pub fn new(gpu: &Gpu, format: wgpu::TextureFormat) -> WindowKit {
        WindowKit {
            format,
            pipeline: gpu.compositor.pipeline(&gpu.device, format),
            fade: BlendPass::new(&gpu.device, format),
            deep: None,
        }
    }

    /// Whether its 16-bit picture has been made (tests: an 8-bit window
    /// makes nothing of it).
    #[cfg(test)]
    pub fn made_deep(&self) -> bool {
        self.deep.is_some()
    }

    /// The 16-bit picture drawn last (tests read it back).
    #[cfg(test)]
    pub fn deep_texture(&self) -> Option<wgpu::Texture> {
        Some(self.deep.as_ref()?.picture.as_ref()?.view.texture().clone())
    }

    /// Draw `groups` (bottom first) on `target` (a surface texture of this
    /// kit's format), with its edges faded as `blend` says, at `precision`.
    pub fn draw(
        &mut self,
        gpu: &Gpu,
        slot: Slot,
        target: &wgpu::TextureView,
        groups: &[DrawGroup],
        blend: &EdgeBlend,
        precision: Precision,
    ) -> Vec<wgpu::CommandBuffer> {
        if !precision.is_deep() {
            // Exactly the 0.33 window's commands.
            let faded = (!blend.is_off()).then(|| {
                self.fade.set(&gpu.queue, blend);
                &self.fade
            });
            return vec![gpu.composite(&self.pipeline, slot, target, groups, faded)];
        }
        if self.deep.as_ref().is_none_or(|k| k.surface != self.format) {
            self.deep = Some(DeepKit::new(gpu, self.format));
        }
        let kit = self.deep.as_mut().expect("made above");
        let size = target.texture().size();
        kit.picture(gpu, (size.width, size.height));
        let kit = self.deep.as_ref().expect("made above");
        let picture = kit.picture.as_ref().expect("made above");
        let faded = (!blend.is_off()).then(|| {
            kit.fade.set(&gpu.queue, blend);
            &kit.fade
        });
        let composite = gpu.composite(&kit.pipeline, slot, &picture.view, groups, faded);
        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("present"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("present"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&kit.present);
            pass.set_bind_group(0, &picture.group, &[]);
            pass.draw(0..3, 0..1);
        }
        vec![composite, encoder.finish()]
    }
}

/// The present pass's shader, for the tests that check it through naga's
/// other writers.
#[cfg(test)]
pub(crate) fn present_shader() -> &'static str {
    PRESENT_SHADER
}

#[cfg(test)]
#[path = "deep_tests.rs"]
pub(crate) mod tests;
