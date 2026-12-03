//! Picture precision on a graphics card (lavapipe in CI: `WGPU_BACKEND=vulkan`,
//! `NEWQ_REQUIRE_GPU=1` makes having none a failure): 8 bits draws exactly
//! the commands it always did; 16 bits keeps the levels of a fade and a
//! lift that 8 bits rounds away; the present pass dithers as `dithered` says.

use super::*;
use crate::fx::VideoFx;
use crate::gpu::{DrawLayer, Geometry, LayerTexture, corner_pin};
use crate::show::{ColorAdjust, Fit, LayerTransform};
use std::sync::Arc;

pub(crate) const W: u32 = 96;
pub(crate) const H: u32 = 64;

pub(crate) fn gpu() -> Option<Gpu> {
    let gpu = Gpu::headless();
    if gpu.is_none() && std::env::var_os("NEWQ_REQUIRE_GPU").is_some() {
        panic!("NEWQ_REQUIRE_GPU is set but there is no GPU adapter");
    }
    gpu
}

/// A dark gradient across, a little green down.
fn dark(w: u32, h: u32) -> Vec<u8> {
    let mut px = Vec::new();
    for y in 0..h {
        for x in 0..w {
            px.extend_from_slice(&[(x * 40 / w) as u8, (y * 20 / h) as u8, 6, 255]);
        }
    }
    px
}

fn bright(w: u32, h: u32) -> Vec<u8> {
    let mut px = Vec::new();
    for y in 0..h {
        for x in 0..w {
            px.extend_from_slice(&[200, (x * 255 / w) as u8, (y * 255 / h) as u8, 255]);
        }
    }
    px
}

/// The scene: a dark gradient, a picture faded 40% in over it, through a
/// corner pin and a mesh, with an edge blend and a black-level lift.
pub(crate) struct Scene {
    pub a: LayerTexture,
    pub b: LayerTexture,
    pub geometry: Geometry,
    pub blend: EdgeBlend,
}

pub(crate) fn scene(gpu: &Gpu) -> Scene {
    let a = LayerTexture::new_rgba(gpu, W, H);
    a.upload_rgba(&gpu.queue, &dark(W, H));
    let b = LayerTexture::new_rgba(gpu, W / 2, H / 2);
    b.upload_rgba(&gpu.queue, &bright(W / 2, H / 2));
    let mut mesh = crate::mesh::Mesh::grid(3, 3);
    mesh.points[4] = [0.55, 0.45];
    let pin = corner_pin(&[[0.02, 0.0], [0.97, 0.03], [1.0, 1.0], [0.0, 0.96]]);
    Scene {
        a,
        b,
        geometry: Geometry {
            canvas: (W, H),
            warp: pin,
            pin,
            mesh: Some(Arc::new(mesh)),
            slice: Geometry::WHOLE,
        },
        blend: EdgeBlend {
            left: 0.2,
            right: 0.15,
            top: 0.0,
            bottom: 0.1,
            gamma: 2.2,
            black: 0.02,
        },
    }
}

fn layer(texture: &LayerTexture, opacity: f32) -> DrawLayer<'_> {
    DrawLayer {
        texture,
        opacity,
        fit: Fit::Stretch,
        transform: LayerTransform::default(),
        color: ColorAdjust::default(),
        fx: VideoFx::default(),
    }
}

pub(crate) fn groups(s: &Scene) -> Vec<DrawGroup<'_>> {
    vec![DrawGroup {
        layers: vec![layer(&s.a, 1.0), layer(&s.b, 0.4)],
        geometry: s.geometry.clone(),
    }]
}

pub(crate) fn target_of(
    gpu: &Gpu,
    format: wgpu::TextureFormat,
    (w, h): (u32, u32),
) -> wgpu::Texture {
    gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("target"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}

/// The bytes of `tex` (tightly packed rows), after `cmds`.
pub(crate) fn read(gpu: &Gpu, tex: &wgpu::Texture, cmds: Vec<wgpu::CommandBuffer>) -> Vec<u8> {
    let (w, h) = (tex.width(), tex.height());
    let bpp = tex.format().block_copy_size(None).expect("a plain format");
    let row = (w * bpp).div_ceil(256) * 256;
    let buf = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size: u64::from(row * h),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    enc.copy_texture_to_buffer(
        tex.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(h),
            },
        },
        tex.size(),
    );
    gpu.submit(cmds.into_iter().chain([enc.finish()]));
    let slice = buf.slice(..);
    slice.map_async(wgpu::MapMode::Read, |r| r.expect("map"));
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    let data = slice.get_mapped_range().expect("mapped");
    let mut out = Vec::with_capacity((w * h * bpp) as usize);
    for y in 0..h {
        let at = (y * row) as usize;
        out.extend_from_slice(&data[at..at + (w * bpp) as usize]);
    }
    out
}

/// A half float's value.
pub(crate) fn half(bits: u16) -> f32 {
    let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
    let e = i32::from((bits >> 10) & 0x1f);
    let m = f32::from(bits & 0x3ff);
    sign * match e {
        0 => m * 2f32.powi(-24),
        31 => f32::INFINITY,
        _ => (1.0 + m / 1024.0) * 2f32.powi(e - 15),
    }
}

/// An `Rgba16Float` picture's channels as numbers.
pub(crate) fn halves(bytes: &[u8]) -> Vec<f32> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| half(u16::from_le_bytes(*b)))
        .collect()
}

/// What an output window drew before picture precision: the compositor
/// and the edge blend for the target's format, straight into it.
fn draw_as_before(gpu: &Gpu, s: &Scene, view: &wgpu::TextureView) -> wgpu::CommandBuffer {
    let format = view.texture().format();
    let pipeline = gpu.compositor.pipeline(&gpu.device, format);
    let fade = BlendPass::new(&gpu.device, format);
    fade.set(&gpu.queue, &s.blend);
    gpu.composite(&pipeline, Slot::Window(0), view, &groups(s), Some(&fade))
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The scene's bytes at 6ad6a4c (before picture precision) on the lavapipe
/// this was written on; another driver rasterises differently, so it is
/// only compared there.
const BEFORE: (&str, u64) = ("llvmpipe (LLVM 20.1.2, 256 bits)", 0x864c_ea53_d9ac_48c4);

#[test]
fn at_8_bits_a_window_draws_exactly_what_it_drew_before() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter here; skipping the 8-bit window test");
        return;
    };
    let s = scene(&gpu);
    for format in [
        wgpu::TextureFormat::Rgba8Unorm,
        wgpu::TextureFormat::Bgra8Unorm,
    ] {
        let before = {
            let t = target_of(&gpu, format, (W, H));
            let cmd = draw_as_before(&gpu, &s, &t.create_view(&Default::default()));
            read(&gpu, &t, vec![cmd])
        };
        let mut kit = WindowKit::new(&gpu, format);
        // Twice: a kept kit draws the same again (and a fade switched off
        // and on is as before).
        for _ in 0..2 {
            let t = target_of(&gpu, format, (W, H));
            let cmds = kit.draw(
                &gpu,
                Slot::Window(0),
                &t.create_view(&Default::default()),
                &groups(&s),
                &s.blend,
                Precision::Eight,
            );
            assert_eq!(cmds.len(), 1, "one composite, as before");
            let now = read(&gpu, &t, cmds);
            assert!(now == before, "{format:?}: not byte for byte");
        }
        // A newer NewQ's precision draws at 8 bits.
        let t = target_of(&gpu, format, (W, H));
        let other = Precision::Other(crate::show::Kept::new(serde_json::json!("ThirtyTwo")));
        let cmds = kit.draw(
            &gpu,
            Slot::Window(0),
            &t.create_view(&Default::default()),
            &groups(&s),
            &s.blend,
            other,
        );
        assert!(read(&gpu, &t, cmds) == before);
        assert!(!kit.made_deep(), "an 8-bit window makes nothing of 16 bits");
        if format == wgpu::TextureFormat::Rgba8Unorm && gpu.adapter.get_info().name == BEFORE.0 {
            assert_eq!(fnv(&before), BEFORE.1, "the scene as 6ad6a4c drew it");
        }
    }
}

/// One row of white, `n` wide, faded at the left over half of it, then
/// lifted: drawn at `precision` into an `Rgba8Unorm` window. Gives the
/// 8-bit window's levels and, at 16 bits, the 16-bit picture's red channel.
fn fade_row(gpu: &Gpu, n: u32, precision: Precision, grey: u8) -> (Vec<f32>, Option<Vec<f32>>) {
    let size = (n, 2);
    let tex = LayerTexture::new_rgba(gpu, n, 2);
    tex.upload_rgba(
        &gpu.queue,
        &[grey, grey, grey, 255].repeat((n * 2) as usize),
    );
    let identity = corner_pin(&[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]);
    let groups = vec![DrawGroup {
        layers: vec![layer(&tex, 1.0)],
        geometry: Geometry {
            canvas: size,
            warp: identity,
            pin: identity,
            mesh: None,
            slice: Geometry::WHOLE,
        },
    }];
    let blend = EdgeBlend {
        left: 0.5,
        gamma: 2.2,
        black: 0.03,
        ..EdgeBlend::default()
    };
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut kit = WindowKit::new(gpu, format);
    let t = target_of(gpu, format, size);
    let cmds = kit.draw(
        gpu,
        Slot::Window(0),
        &t.create_view(&Default::default()),
        &groups,
        &blend,
        precision,
    );
    let shown: Vec<f32> = read(gpu, &t, cmds)
        .chunks(4)
        .take(n as usize)
        .map(|p| f32::from(p[0]) / 255.0)
        .collect();
    let deep = kit.deep_texture().map(|d| {
        halves(&read(gpu, &d, Vec::new()))
            .chunks(4)
            .take(n as usize)
            .map(|p| p[0])
            .collect()
    });
    (shown, deep)
}

/// One step of a 10-bit signal.
const TEN_BIT_STEP: f32 = 1.0 / 1023.0;

fn distinct(v: &[f32]) -> usize {
    let mut bits: Vec<u32> = v.iter().map(|f| f.to_bits()).collect();
    bits.sort_unstable();
    bits.dedup();
    bits.len()
}

/// The edge blend's ramp (and the lift beside it) at 16 bits follows the
/// blend maths within a 10-bit step and has hundreds of levels;
/// at 8 bits it has at most 256 and is off by up to half a level.
#[test]
fn at_16_bits_the_edge_blend_ramp_keeps_its_levels() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter here; skipping the 16-bit blend test");
        return;
    };
    const N: u32 = 2048;
    let blend = EdgeBlend {
        left: 0.5,
        gamma: 2.2,
        black: 0.03,
        ..EdgeBlend::default()
    };
    let (eight, none) = fade_row(&gpu, N, Precision::Eight, 255);
    assert!(none.is_none());
    let (_, deep) = fade_row(&gpu, N, Precision::Sixteen, 255);
    let deep = deep.expect("a 16-bit picture");
    let ramp = (N / 2) as usize;
    assert!(distinct(&eight[..ramp]) <= 256);
    assert!(
        distinct(&deep[..ramp]) > 900,
        "{} levels in the 16-bit ramp",
        distinct(&deep[..ramp])
    );
    let mut worst8 = 0.0f32;
    let mut worst16 = 0.0f32;
    for x in 0..N as usize {
        let u = (x as f32 + 0.5) / N as f32;
        let want = crate::blend::drawn(&blend, u, 0.5, 1.0);
        worst8 = worst8.max((eight[x] - want).abs());
        worst16 = worst16.max((deep[x] - want).abs());
    }
    // Within a 10-bit step (a half float near white is 1/2048, and the
    // conversion may truncate).
    assert!(worst16 < TEN_BIT_STEP, "16-bit off by {worst16}");
    assert!(worst8 > 0.3 / 255.0, "8-bit rounds by {worst8}");
    // Neighbours in the 16-bit ramp step by no more than the maths does
    // (plus the same tolerance), away from the first pixels, where the
    // fade's curve rises steeply from black.
    for x in 8..ramp {
        let u = |x: usize| (x as f32 + 0.5) / N as f32;
        let step = (deep[x] - deep[x - 1]).abs();
        let maths = (crate::blend::drawn(&blend, u(x), 0.5, 1.0)
            - crate::blend::drawn(&blend, u(x - 1), 0.5, 1.0))
        .abs();
        assert!(
            step <= maths + TEN_BIT_STEP,
            "at {x}: {step} against {maths}"
        );
    }
}

#[test]
fn the_bayer_matrix_holds_each_threshold_once_a_tile() {
    let mut seen = [false; 64];
    for y in 0..8 {
        for x in 0..8 {
            let b = bayer(x, y) as usize;
            assert!(!seen[b], "{b} twice");
            seen[b] = true;
            assert_eq!(bayer(x + 8, y + 16), b as u32, "it tiles");
        }
    }
    for y in 0..8 {
        for x in 0..8 {
            let t = threshold(x, y);
            assert!(t > DEAD && t < 1.0 - DEAD, "{t}");
        }
    }
}

#[test]
fn the_dither_keeps_black_white_and_8_bit_levels_and_the_mean() {
    for levels in [255.0f32, 1023.0] {
        for y in 0..8 {
            for x in 0..8 {
                assert_eq!(dithered(0.0, x, y, levels), 0.0);
                assert_eq!(dithered(1.0, x, y, levels), 1.0);
                assert_eq!(dithered(f32::NAN, x, y, levels), 0.0);
                assert_eq!(dithered(2.0, x, y, levels), 1.0);
            }
        }
    }
    // An 8-bit level, as a half float holds it, is itself at every pixel.
    for k in 0..=255u32 {
        let v = k as f32 / 255.0;
        let held = half(f16_bits(v));
        for (x, y) in [(0, 0), (3, 5), (7, 7), (6, 1)] {
            assert_eq!(
                (dithered(held, x, y, 255.0) * 255.0).round() as u32,
                k,
                "{k}"
            );
        }
    }
    // Between levels: the tile's mean within a tenth of a level.
    for f in [0.15f32, 0.3, 0.5, 0.7, 0.85] {
        let v = (100.0 + f) / 255.0;
        let mean: f32 = (0..64)
            .map(|i| dithered(v, i % 8, i / 8, 255.0) * 255.0)
            .sum::<f32>()
            / 64.0;
        assert!((mean - (100.0 + f)).abs() <= DEAD, "{f}: {mean}");
    }
    // No dither: the value as it is.
    assert_eq!(dithered(0.123, 1, 1, 0.0), 0.123);
    assert_eq!(dither_levels(wgpu::TextureFormat::Bgra8Unorm), 255.0);
    assert_eq!(dither_levels(TEN_BIT), 1023.0);
    assert_eq!(dither_levels(wgpu::TextureFormat::Rgba16Float), 0.0);
    assert_eq!(dither_levels(wgpu::TextureFormat::Bgra8UnormSrgb), 0.0);
}

/// The nearest half float's bits (round to nearest even is not needed here).
fn f16_bits(v: f32) -> u16 {
    if v == 0.0 {
        return 0;
    }
    let e = v.log2().floor() as i32;
    let m = ((v / 2f32.powi(e) - 1.0) * 1024.0).round() as u32;
    let (e, m) = if m == 1024 { (e + 1, 0) } else { (e, m) };
    (((e + 15) as u16) << 10) | m as u16
}

#[test]
fn a_10_bit_surface_is_taken_only_at_16_bits_and_only_when_offered() {
    use wgpu::TextureFormat as F;
    let offered = [F::Bgra8Unorm, F::Bgra8UnormSrgb, F::Rgb10a2Unorm];
    assert_eq!(
        surface_format(F::Bgra8Unorm, &offered, false),
        F::Bgra8Unorm
    );
    assert_eq!(
        surface_format(F::Bgra8Unorm, &offered, true),
        F::Rgb10a2Unorm
    );
    assert_eq!(
        surface_format(F::Bgra8Unorm, &offered[..2], true),
        F::Bgra8Unorm
    );
}

/// A dark ramp of a few levels over many pixels presented on an 8-bit
/// surface: at 8 bits what the eye sees (the mean of an 8 × 8 patch) stays
/// the same over a level's band (12 pixels or more); at 16 bits, dithered,
/// it changes within 4 pixels anywhere along the ramp, every pixel is
/// `dithered` of the 16-bit picture, and the mean is kept within half a
/// level.
#[test]
fn a_dark_ramp_presented_from_16_bits_is_dithered_not_banded() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter here; skipping the dither test");
        return;
    };
    // A grey of 24 faded at the left over half the width (gamma 1: the
    // fade's share as it is): 0 to 24 over 512 pixels. (A texture stretched
    // won't do: lavapipe filters 8-bit textures in 8 bits.)
    const N: u32 = 1024;
    const ROWS: u32 = 8;
    let size = (N, ROWS);
    let tex = LayerTexture::new_rgba(&gpu, N, ROWS);
    tex.upload_rgba(&gpu.queue, &[24, 24, 24, 255].repeat((N * ROWS) as usize));
    let identity = corner_pin(&[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]);
    let groups = vec![DrawGroup {
        layers: vec![layer(&tex, 1.0)],
        geometry: Geometry {
            canvas: size,
            warp: identity,
            pin: identity,
            mesh: None,
            slice: Geometry::WHOLE,
        },
    }];
    let blend = EdgeBlend {
        left: 0.5,
        gamma: 1.0,
        ..EdgeBlend::default()
    };
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let draw = |precision| {
        let mut kit = WindowKit::new(&gpu, format);
        let t = target_of(&gpu, format, size);
        let cmds = kit.draw(
            &gpu,
            Slot::Window(0),
            &t.create_view(&Default::default()),
            &groups,
            &blend,
            precision,
        );
        let px = read(&gpu, &t, cmds);
        let deep = kit
            .deep_texture()
            .map(|d| halves(&read(&gpu, &d, Vec::new())));
        (px, deep)
    };
    let red = |px: &[u8], x: u32, y: u32| px[((y * N + x) * 4) as usize];
    let (eight, _) = draw(Precision::Eight);
    let (sixteen, deep) = draw(Precision::Sixteen);
    let deep = deep.expect("a 16-bit picture");
    // What the eye sees at x: the mean of the 8 × 8 pixels from there (the
    // dither's tile). Along the body of the ramp (one level up from black to
    // one below the top), the longest stretch over which it doesn't change.
    let seen = |px: &[u8], x: u32| -> u32 {
        (0..ROWS)
            .flat_map(|y| (x..x + 8).map(move |x| (x, y)))
            .map(|(x, y)| u32::from(red(px, x, y)))
            .sum()
    };
    let body: Vec<u32> = (0..N / 2 - 8)
        .filter(|x| {
            let v = deep[(x * 4) as usize] * 255.0;
            (1.0..=23.0).contains(&v)
        })
        .collect();
    let longest_flat = |px: &[u8]| {
        let (mut best, mut run) = (0, 0);
        for w in body.windows(2) {
            run = if seen(px, w[0]) == seen(px, w[1]) {
                run + 1
            } else {
                0
            };
            best = best.max(run + 1);
        }
        best
    };
    let (flat8, flat16) = (longest_flat(&eight), longest_flat(&sixteen));
    assert!(body.len() > 300, "the ramp's body is {} pixels", body.len());
    // At 8 bits a level's band is ~20 pixels wide; dithered, what is seen
    // moves every few pixels.
    assert!(flat8 >= 12, "8 bits bands: {flat8} pixels unchanged");
    assert!(flat16 <= 4, "16 bits dithered: {flat16} pixels unchanged");
    // The present pass is `dithered`, pixel for pixel, of the 16-bit picture.
    for y in 0..ROWS {
        for x in 0..N {
            let v = deep[((y * N + x) * 4) as usize];
            let want = (dithered(v, x, y, 255.0) * 255.0).round() as u8;
            assert_eq!(red(&sixteen, x, y), want, "({x}, {y}) from {v}");
        }
    }
    // The mean of the ramp: within half a level of the picture's.
    let mean8 = |px: &[u8]| {
        (0..ROWS)
            .flat_map(|y| (0..N).map(move |x| (x, y)))
            .map(|(x, y)| f64::from(red(px, x, y)))
            .sum::<f64>()
            / f64::from(N * ROWS)
    };
    let truth = deep.chunks(4).map(|p| f64::from(p[0]) * 255.0).sum::<f64>() / f64::from(N * ROWS);
    assert!(
        (mean8(&sixteen) - truth).abs() < 0.5,
        "{} against {truth}",
        mean8(&sixteen)
    );
}

/// The present shader goes through naga's HLSL and MSL writers, as wgpu
/// does on Windows and the Mac.
#[test]
fn the_present_shader_is_written_for_direct3d_and_metal() {
    let module = naga::front::wgsl::parse_str(present_shader()).expect("reads");
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::default(),
    )
    .validate(&module)
    .expect("valid");
    for model in [
        naga::back::hlsl::ShaderModel::V5_1,
        naga::back::hlsl::ShaderModel::V6_0,
    ] {
        let options = naga::back::hlsl::Options {
            shader_model: model,
            ..Default::default()
        };
        let mut hlsl = String::new();
        naga::back::hlsl::Writer::new(&mut hlsl, &options, &Default::default())
            .write(&module, &info, None)
            .unwrap_or_else(|e| panic!("HLSL {model:?}: {e}"));
    }
    naga::back::msl::write_string(&module, &info, &Default::default(), &Default::default())
        .expect("MSL");
}
