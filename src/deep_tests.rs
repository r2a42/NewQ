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

/// The scene: a dark gradient, a picture faded 40% in over it and a film's
/// YUV frame over a part 70% in, through a corner pin and a mesh, with an
/// edge blend and a black-level lift.
pub(crate) struct Scene {
    pub a: LayerTexture,
    pub b: LayerTexture,
    pub yuv: LayerTexture,
    pub geometry: Geometry,
    pub blend: EdgeBlend,
}

pub(crate) fn scene(gpu: &Gpu) -> Scene {
    let a = LayerTexture::new_rgba(gpu, W, H);
    a.upload_rgba(&gpu.queue, &dark(W, H));
    let b = LayerTexture::new_rgba(gpu, W / 2, H / 2);
    b.upload_rgba(&gpu.queue, &bright(W / 2, H / 2));
    // yuv420p: luma across, chroma down.
    let (yw, yh) = (W / 2, H / 2);
    let mut frame: Vec<u8> = (0..yh)
        .flat_map(|_| (0..yw).map(|x| (16 + x * 200 / yw) as u8))
        .collect();
    for base in [90u32, 170] {
        frame.extend((0..yh / 2).flat_map(|y| (0..yw / 2).map(move |_| (base + y * 2) as u8)));
    }
    let yuv = LayerTexture::new_yuv(gpu, yw, yh, crate::media::ffmpeg::ColorMatrix::Bt709);
    yuv.upload_yuv(&gpu.queue, &frame);
    let mut mesh = crate::mesh::Mesh::grid(3, 3);
    mesh.points[4] = [0.55, 0.45];
    let pin = corner_pin(&[[0.02, 0.0], [0.97, 0.03], [1.0, 1.0], [0.0, 0.96]]);
    Scene {
        a,
        b,
        yuv,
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
            map: None,
            light: None,
        },
    }
}

pub(crate) fn layer(texture: &LayerTexture, opacity: f32) -> DrawLayer<'_> {
    DrawLayer {
        texture,
        opacity,
        fit: Fit::Stretch,
        transform: LayerTransform::default(),
        color: ColorAdjust::default(),
        fx: VideoFx::default(),
        mix: &crate::layer_mix::PLAIN,
    }
}

pub(crate) fn groups(s: &Scene) -> Vec<DrawGroup<'_>> {
    vec![DrawGroup {
        layers: vec![
            layer(&s.a, 1.0),
            layer(&s.b, 0.4),
            DrawLayer {
                fit: Fit::Contain,
                transform: LayerTransform {
                    x: 0.2,
                    scale_x: 0.5,
                    scale_y: 0.5,
                    ..Default::default()
                },
                ..layer(&s.yuv, 0.7)
            },
        ],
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

/// (The scene's bytes are printed as a hash, for comparing by hand with a
/// build from before picture precision: the scene without its YUV layer
/// hashed 864cea53d9ac48c4 at 6ad6a4c and after, on the lavapipe this was
/// written on. Not asserted: another driver, or another Mesa, rasterises
/// differently.)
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
        eprintln!(
            "{format:?} on {}: the scene's bytes hash to {:016x}",
            gpu.adapter.get_info().name,
            fnv(&before)
        );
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
            let t = threshold(x, y, DEAD);
            assert!(t > DEAD && t < 1.0 - DEAD, "{t}");
        }
    }
}

#[test]
fn the_dither_keeps_black_white_and_8_bit_levels_and_the_mean() {
    for (levels, dead) in [(255.0f32, DEAD), (1023.0, 0.0)] {
        for y in 0..8 {
            for x in 0..8 {
                assert_eq!(dithered(0.0, x, y, levels, dead), 0.0);
                assert_eq!(dithered(1.0, x, y, levels, dead), 1.0);
                assert_eq!(dithered(f32::NAN, x, y, levels, dead), 0.0);
                assert_eq!(dithered(2.0, x, y, levels, dead), 1.0);
            }
        }
    }
    // Between levels: a tile's mean within the dead zone and the matrix's
    // step (1/128: 64 thresholds, each at its middle) of the value, at every
    // hundredth of a level; at 10 bits (no dead zone) within 1/128.
    for (levels, dead) in [(255.0f32, DEAD), (1023.0, 0.0)] {
        let mut worst = 0.0f32;
        for i in 0..100 {
            let f = i as f32 / 100.0;
            let v = (100.0 + f) / levels;
            let mean: f32 = (0..64)
                .map(|i| dithered(v, i % 8, i / 8, levels, dead) * levels)
                .sum::<f32>()
                / 64.0;
            worst = worst.max((mean - (100.0 + f)).abs());
        }
        let most = dead + 1.0 / 128.0 + 1e-3;
        assert!(
            worst <= most,
            "{levels} levels: a tile's mean off by {worst} (most {most})"
        );
    }
    // No dither: the value as it is.
    assert_eq!(dithered(0.123, 1, 1, 0.0, DEAD), 0.123);
    assert_eq!(dither_levels(wgpu::TextureFormat::Bgra8Unorm), 255.0);
    assert_eq!(dither_levels(TEN_BIT), 1023.0);
    assert_eq!(dither_levels(wgpu::TextureFormat::Rgba16Float), 0.0);
    assert_eq!(dither_levels(wgpu::TextureFormat::Bgra8UnormSrgb), 0.0);
    assert_eq!(dither_dead(TEN_BIT), 0.0);
    assert_eq!(dither_dead(wgpu::TextureFormat::Bgra8Unorm), DEAD);
}

/// `DEAD` is what a half float needs and no more: every 8-bit code, held
/// in a half float rounded to nearest or toward zero (Vulkan allows either;
/// lavapipe truncates), is within `DEAD` of its level (the worst, near
/// white, a whole step: 2^-11 × 255 = 0.1245), so it presents as itself at
/// every pixel of the tile.
#[test]
fn the_dead_zone_holds_every_8_bit_code_through_a_half_float() {
    let mut worst = 0.0f32;
    for k in 0..=255u32 {
        let near = half(f16_bits(k as f32 / 255.0));
        let toward_zero = half(f16_truncated(k as f32 / 255.0));
        for held in [near, toward_zero] {
            worst = worst.max((held * 255.0 - k as f32).abs());
            for y in 0..8 {
                for x in 0..8 {
                    assert_eq!(
                        (dithered(held, x, y, 255.0, DEAD) * 255.0).round() as u32,
                        k,
                        "{k} held as {held} at ({x}, {y})"
                    );
                }
            }
        }
    }
    assert!(
        worst < DEAD && worst > 0.12,
        "a half float holds 8-bit codes off by up to {worst}"
    );
}

/// The half float toward zero's bits (as a card may convert).
fn f16_truncated(v: f32) -> u16 {
    if v == 0.0 {
        return 0;
    }
    let e = v.log2().floor() as i32;
    let m = ((v / 2f32.powi(e) - 1.0) * 1024.0).floor() as u32;
    (((e + 15) as u16) << 10) | m as u16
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
fn a_10_bit_surface_is_taken_only_for_a_10_bit_monitor_and_only_when_offered() {
    use wgpu::TextureFormat as F;
    let offered = [F::Bgra8Unorm, F::Bgra8UnormSrgb, F::Rgb10a2Unorm];
    let at = |p, offered: &[F]| surface_format(F::Bgra8Unorm, offered, p);
    assert_eq!(at(Precision::Eight, &offered), F::Bgra8Unorm);
    // 16-bit dithers to 8 bits, whatever the surface offers.
    assert_eq!(at(Precision::Sixteen, &offered), F::Bgra8Unorm);
    assert_eq!(at(Precision::SixteenTo10, &offered), F::Rgb10a2Unorm);
    assert_eq!(at(Precision::SixteenTo10, &offered[..2]), F::Bgra8Unorm);
    let other = Precision::Other(crate::show::Kept::new(serde_json::json!("Twelve")));
    assert_eq!(at(other, &offered), F::Bgra8Unorm);
}

/// A 10-bit surface that won't configure: back to the first format at
/// once, asked for again once (after `RETRY_CONFIGURE`), then given up for
/// the window's life. The first format's own failures are `Ready`'s, as
/// always; a 10-bit one that takes is kept.
#[test]
fn a_refused_10_bit_surface_is_tried_once_more_then_given_up() {
    use wgpu::TextureFormat as F;
    let first = F::Bgra8Unorm;
    let offered = vec![F::Bgra8Unorm, F::Rgb10a2Unorm];
    // Taken at once.
    let c = after_configure(TEN_BIT, first, true, 0, &offered);
    assert_eq!(
        c,
        Configured {
            format: TEN_BIT,
            offered: offered.clone(),
            failures: 0,
            fall_back: false
        }
    );
    // Refused: the first format now, 10 bits still on the list.
    let once = after_configure(TEN_BIT, first, false, 0, &offered);
    assert_eq!(
        once,
        Configured {
            format: first,
            offered: offered.clone(),
            failures: 1,
            fall_back: true
        }
    );
    assert_eq!(
        surface_format(first, &once.offered, Precision::SixteenTo10),
        TEN_BIT
    );
    // Refused again: given up; 16-bit to a 10-bit monitor is dithered to 8.
    let twice = after_configure(TEN_BIT, first, false, once.failures, &once.offered);
    assert_eq!(twice.format, first);
    assert!(twice.fall_back && twice.failures == 2);
    assert_eq!(twice.offered, vec![F::Bgra8Unorm]);
    assert_eq!(
        surface_format(first, &twice.offered, Precision::SixteenTo10),
        first
    );
    // Refused, then taken on the retry: kept.
    let retry = after_configure(TEN_BIT, first, true, once.failures, &once.offered);
    assert_eq!(retry.format, TEN_BIT);
    assert!(!retry.fall_back && retry.offered == offered);
    // The first format refused: nothing changes here (`Ready` retries it).
    let own = after_configure(first, first, false, 0, &offered);
    assert_eq!(own.format, first);
    assert!(!own.fall_back && own.failures == 0 && own.offered == offered);
}

/// Every 8-bit code composited at 16 bits (a half-float picture) comes out
/// of the present pass on an 8-bit surface as itself, at every pixel of the
/// dither's tile: the card's rounding to half floats stays inside `DEAD`.
#[test]
fn every_8_bit_code_survives_16_bits() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter here; skipping the 8-bit codes test");
        return;
    };
    // 256 codes across, 8 rows (a whole tile down).
    let (w, h) = (256u32, 8u32);
    let px: Vec<u8> = (0..h)
        .flat_map(|_| (0..w).flat_map(|k| [k as u8, (255 - k) as u8, k as u8, 255]))
        .collect();
    let tex = LayerTexture::new_rgba(&gpu, w, h);
    tex.upload_rgba(&gpu.queue, &px);
    let identity = corner_pin(&[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]);
    let groups = vec![DrawGroup {
        layers: vec![layer(&tex, 1.0)],
        geometry: Geometry {
            canvas: (w, h),
            warp: identity,
            pin: identity,
            mesh: None,
            slice: Geometry::WHOLE,
        },
    }];
    for format in [
        wgpu::TextureFormat::Rgba8Unorm,
        wgpu::TextureFormat::Bgra8Unorm,
    ] {
        let mut kit = WindowKit::new(&gpu, format);
        let t = target_of(&gpu, format, (w, h));
        let cmds = kit.draw(
            &gpu,
            Slot::Window(0),
            &t.create_view(&Default::default()),
            &groups,
            &EdgeBlend::default(),
            Precision::Sixteen,
        );
        let out = read(&gpu, &t, cmds);
        let swap = format == wgpu::TextureFormat::Bgra8Unorm;
        for (i, (got, want)) in out.chunks(4).zip(px.chunks(4)).enumerate() {
            let got = if swap {
                [got[2], got[1], got[0], got[3]]
            } else {
                [got[0], got[1], got[2], got[3]]
            };
            assert_eq!(got[..3], want[..3], "{format:?}: pixel {i}");
        }
    }
}

/// On a 10-bit surface (`Rgb10a2Unorm`, drawn into as a texture: no
/// window here offers one) the present pass dithers with no dead zone:
/// every pixel is `dithered(v, x, y, 1023, 0)` of the 16-bit picture
/// (either neighbour within a rounding of a whole level), and a ramp's mean
/// is the picture's within 1/128 of a 10-bit level and the rounding.
#[test]
fn a_10_bit_surface_is_dithered_with_no_dead_zone() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter here; skipping the 10-bit present test");
        return;
    };
    const N: u32 = 512;
    const ROWS: u32 = 8;
    let tex = LayerTexture::new_rgba(&gpu, N, ROWS);
    tex.upload_rgba(&gpu.queue, &[60, 60, 60, 255].repeat((N * ROWS) as usize));
    let identity = corner_pin(&[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]);
    let groups = vec![DrawGroup {
        layers: vec![layer(&tex, 1.0)],
        geometry: Geometry {
            canvas: (N, ROWS),
            warp: identity,
            pin: identity,
            mesh: None,
            slice: Geometry::WHOLE,
        },
    }];
    // A fade over the left half: fractions of a 10-bit level everywhere.
    let blend = EdgeBlend {
        left: 0.5,
        gamma: 1.0,
        ..EdgeBlend::default()
    };
    let mut kit = WindowKit::new(&gpu, TEN_BIT);
    let t = target_of(&gpu, TEN_BIT, (N, ROWS));
    let cmds = kit.draw(
        &gpu,
        Slot::Window(0),
        &t.create_view(&Default::default()),
        &groups,
        &blend,
        Precision::SixteenTo10,
    );
    let out = read(&gpu, &t, cmds);
    let deep = halves(&read(&gpu, &kit.deep_texture().unwrap(), Vec::new()));
    let red = |i: usize| {
        u32::from_le_bytes([out[4 * i], out[4 * i + 1], out[4 * i + 2], out[4 * i + 3]]) & 0x3ff
    };
    let (mut sum, mut truth) = (0.0f64, 0.0f64);
    for y in 0..ROWS {
        for x in 0..N {
            let i = (y * N + x) as usize;
            let v = deep[4 * i];
            let want = (dithered(v, x, y, 1023.0, 0.0) * 1023.0).round() as u32;
            let got = red(i);
            let s = v.clamp(0.0, 1.0) * 1023.0 + threshold(x, y, 0.0);
            let edge = (s - s.round()).abs() < 1e-3;
            assert!(
                got == want || (edge && got.abs_diff(want) == 1),
                "({x}, {y}) from {v}: {got}, not {want}"
            );
            sum += f64::from(got);
            truth += f64::from(v) * 1023.0;
        }
    }
    let n = f64::from(N * ROWS);
    assert!(
        ((sum - truth) / n).abs() < 1.0 / 128.0 + 0.01,
        "mean {} against {}",
        sum / n,
        truth / n
    );
}

/// A window drawn at 16 bits and then at 8 lets its 16-bit picture go
/// (66 MB at 4K), and draws at 8 as a window that never drew at 16.
#[test]
fn back_at_8_bits_a_window_lets_its_16_bit_picture_go() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter here; skipping the let-go test");
        return;
    };
    let s = scene(&gpu);
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut kit = WindowKit::new(&gpu, format);
    let draw = |kit: &mut WindowKit, p| {
        let t = target_of(&gpu, format, (W, H));
        let cmds = kit.draw(
            &gpu,
            Slot::Window(0),
            &t.create_view(&Default::default()),
            &groups(&s),
            &s.blend,
            p,
        );
        read(&gpu, &t, cmds)
    };
    let fresh = draw(&mut WindowKit::new(&gpu, format), Precision::Eight);
    let _ = draw(&mut kit, Precision::Sixteen);
    assert!(kit.made_deep());
    assert!(draw(&mut kit, Precision::Eight) == fresh);
    assert!(!kit.made_deep(), "its 16-bit picture is let go");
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
    // The present pass is `dithered`, pixel for pixel, of the 16-bit
    // picture (either neighbour where the sum is within a rounding of a
    // whole level: a card may fuse the multiply and add).
    for y in 0..ROWS {
        for x in 0..N {
            let v = deep[((y * N + x) * 4) as usize];
            let want = (dithered(v, x, y, 255.0, DEAD) * 255.0).round() as u8;
            let got = red(&sixteen, x, y);
            let sum = v.clamp(0.0, 1.0) * 255.0 + threshold(x, y, DEAD);
            let edge = (sum - sum.round()).abs() < 1e-3;
            assert!(
                got == want || (edge && got.abs_diff(want) == 1),
                "({x}, {y}) from {v}: {got}, not {want}"
            );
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

/// A 10-bit film made for a test: its luma code at each column (`luma`),
/// one chroma (`u`, `v` codes), written here as raw `yuv420p10le` and made
/// lossless (FFV1, in every FFmpeg build) by FFmpeg, in a folder of the
/// test's own. None (the test skips) if FFmpeg can't, unless
/// `NEWQ_REQUIRE_MEDIA` is set.
fn ten_bit_film(
    ff: &crate::media::ffmpeg::Ffmpeg,
    (w, h): (u32, u32),
    luma: impl Fn(u32) -> u16,
    (u, v): (u16, u16),
    what: &str,
) -> Option<std::path::PathBuf> {
    let dir = std::env::temp_dir().join(format!("newq_test_tenbit_{}_{what}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut frame = Vec::new();
    for _ in 0..h {
        for x in 0..w {
            frame.extend_from_slice(&luma(x).to_le_bytes());
        }
    }
    for code in [u, v] {
        for _ in 0..(w / 2) * (h / 2) {
            frame.extend_from_slice(&code.to_le_bytes());
        }
    }
    let raw = dir.join("frames.yuv");
    std::fs::write(&raw, frame.repeat(3)).unwrap();
    let clip = dir.join("film.mkv");
    let out = ff
        .command()
        .args(["-y", "-hide_banner", "-loglevel", "error"])
        .args(["-f", "rawvideo", "-pix_fmt", "yuv420p10le", "-r", "25"])
        .arg("-s")
        .arg(format!("{w}x{h}"))
        .arg("-i")
        .arg(&raw)
        .args(["-c:v", "ffv1", "-pix_fmt", "yuv420p10le"])
        .arg(&clip)
        .output()
        .expect("ffmpeg runs");
    if !out.status.success() {
        assert!(
            std::env::var_os("NEWQ_REQUIRE_MEDIA").is_none(),
            "ffmpeg could not make the 10-bit film: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        return None;
    }
    Some(clip)
}

/// Whether the card reads 16-bit textures, which 10-bit video needs (the
/// app decodes at 8 without; the test skips, or fails under
/// `NEWQ_REQUIRE_GPU`, where lavapipe has them).
pub(crate) fn reads_deep(gpu: &Gpu) -> bool {
    let yes = gpu.reads_deep();
    if !yes {
        assert!(
            std::env::var_os("NEWQ_REQUIRE_GPU").is_none(),
            "this card reads no 16-bit textures"
        );
        eprintln!("this card reads no 16-bit textures; skipping");
    }
    yes
}

/// Wait for `p`'s first frame (a condition: the reader ending with none,
/// or an error, fails at once).
pub(crate) fn first_frame(p: &mut crate::media::video::VideoPlayer) {
    let done = p.reader_done();
    while !p.ready() {
        assert!(p.error().is_none(), "{:?}", p.error());
        if done.load(std::sync::atomic::Ordering::Acquire) {
            assert!(p.ready(), "FFmpeg ended with no frame: {:?}", p.error());
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    p.update(0.0);
}

/// The first frame of `clip` decoded for a display that is (`deep`) or
/// isn't 16-bit, in a texture of its kind, composited at `precision` into
/// an `Rgba8Unorm` window: the window's bytes and, at 16 bits, the 16-bit
/// picture's numbers.
fn film_drawn(
    gpu: &Gpu,
    ff: &crate::media::ffmpeg::Ffmpeg,
    clip: &std::path::Path,
    size: (u32, u32),
    deep: bool,
    precision: Precision,
) -> (Vec<u8>, Option<Vec<f32>>) {
    let info = ff.probe(clip).expect("probe");
    let vi = info.video.as_ref().expect("a picture");
    let mut p = crate::media::video::VideoPlayer::spawn_decoding(
        ff,
        clip,
        vi,
        0.0,
        crate::media::playback::Playback::Once { duration: None },
        size,
        1.0,
        None,
        false,
        deep,
    )
    .expect("spawn");
    first_frame(&mut p);
    assert_eq!(p.deep, deep, "decoded deep only when asked");
    let f = p.current().expect("a frame");
    let (w, h) = size;
    let samples = (w * h + 2 * (w / 2) * (h / 2)) as usize;
    assert_eq!(f.data.len(), samples * if deep { 2 } else { 1 });
    let tex = if deep {
        LayerTexture::new_yuv_deep(gpu, w, h, p.matrix)
    } else {
        LayerTexture::new_yuv(gpu, w, h, p.matrix)
    };
    tex.upload_yuv(&gpu.queue, &f.data);
    assert!(tex.is_filled() && tex.is_wide() == deep);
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
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut kit = WindowKit::new(gpu, format);
    let t = target_of(gpu, format, size);
    let cmds = kit.draw(
        gpu,
        Slot::Window(0),
        &t.create_view(&Default::default()),
        &groups,
        &EdgeBlend::default(),
        precision,
    );
    let shown = read(gpu, &t, cmds);
    let picture = kit
        .deep_texture()
        .map(|d| halves(&read(gpu, &d, Vec::new())));
    (shown, picture)
}

/// A 10-bit film shown on a 16-bit display keeps its levels: decoded at 10,
/// uploaded as 16-bit planes and composited at 16, the picture has many
/// more than 256 levels across a black-to-white ramp and follows the film
/// within a 10-bit step and a half. Decoded at 8 (an 8-bit display, or a
/// 16-bit one fed by an 8-bit decode) it has no more than 256.
#[test]
fn a_10_bit_film_keeps_more_than_256_levels_at_16_bits() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter here; skipping the 10-bit film test");
        return;
    };
    let Some((ff, _)) = crate::media::test_media("testsrc_10s.mp4") else {
        return;
    };
    if !reads_deep(&gpu) {
        return;
    }
    const N: u32 = 1024;
    const H: u32 = 8;
    let code = |x: u32| (64 + x * 876 / (N - 1)) as u16;
    let Some(clip) = ten_bit_film(&ff, (N, H), code, (512, 512), "levels") else {
        return;
    };
    let info = ff.probe(&clip).expect("probe");
    assert_eq!(info.video.as_ref().unwrap().bits, 10);
    let row = |px: &[f32]| -> Vec<f32> {
        px.chunks(4)
            .skip((N * (H / 2)) as usize)
            .take(N as usize)
            .map(|p| p[0])
            .collect()
    };
    let row8 = |px: &[u8]| -> Vec<f32> {
        px.chunks(4)
            .skip((N * (H / 2)) as usize)
            .take(N as usize)
            .map(|p| f32::from(p[0]) / 255.0)
            .collect()
    };
    let (_, deep) = film_drawn(&gpu, &ff, &clip, (N, H), true, Precision::Sixteen);
    let deep = row(&deep.expect("a 16-bit picture"));
    let levels = distinct(&deep);
    assert!(
        levels > 600,
        "{levels} levels from a 10-bit film at 16 bits"
    );
    for (x, v) in deep.iter().enumerate() {
        // The film's code here, as full-range RGB (neutral chroma: R = Y').
        let code = f32::from(code(x as u32));
        let want = (code - 64.0) / 876.0;
        assert!(
            (v - want).abs() <= 1.5 * TEN_BIT_STEP,
            "at {x}: {v} against {want} (code {code})"
        );
    }
    // The same film decoded at 8 bits, composited at 16: its 8-bit levels.
    let (_, eight_decode) = film_drawn(&gpu, &ff, &clip, (N, H), false, Precision::Sixteen);
    let eight_decode = row(&eight_decode.expect("a 16-bit picture"));
    assert!(
        distinct(&eight_decode) <= 256,
        "{}",
        distinct(&eight_decode)
    );
    // At 8 bits, as always: at most 256 (219 for limited range).
    let (eight, none) = film_drawn(&gpu, &ff, &clip, (N, H), false, Precision::Eight);
    assert!(none.is_none());
    assert!(distinct(&row8(&eight)) <= 256);
}

/// The dark end of a 10-bit film (codes 64 to 128: 16 8-bit levels over
/// 1024 pixels) presented from 16 bits on an 8-bit monitor: dithered, what
/// the eye sees (an 8 × 8 patch's mean) moves within 16 pixels anywhere
/// along it, a 10-bit code's width (the film holds still over one), where
/// an 8-bit level is 64; and its mean
/// is the film's within half a level.
#[test]
fn a_dark_10_bit_film_is_dithered_on_an_8_bit_monitor() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter here; skipping the dark 10-bit test");
        return;
    };
    let Some((ff, _)) = crate::media::test_media("testsrc_10s.mp4") else {
        return;
    };
    if !reads_deep(&gpu) {
        return;
    }
    const N: u32 = 1024;
    const H: u32 = 8;
    let Some(clip) = ten_bit_film(
        &ff,
        (N, H),
        |x| (64 + x * 64 / N) as u16,
        (512, 512),
        "dark",
    ) else {
        return;
    };
    let red = |px: &[u8], x: u32, y: u32| u32::from(px[((y * N + x) * 4) as usize]);
    let seen = |px: &[u8], x: u32| -> u32 {
        (0..H)
            .flat_map(|y| (x..x + 8).map(move |x| (x, y)))
            .map(|(x, y)| red(px, x, y))
            .sum()
    };
    let longest_flat = |px: &[u8]| {
        let (mut best, mut run) = (0, 0);
        for x in 16..N - 24 {
            run = if seen(px, x) == seen(px, x + 1) {
                run + 1
            } else {
                0
            };
            best = best.max(run + 1);
        }
        best
    };
    // (Decoded at 8 bits the film is dithered by FFmpeg's own scaler as it
    // drops the bits, so an 8-bit display's still film doesn't band; what
    // bands there is what the compositor does to it, the fades, blend and
    // lift: `at_16_bits_the_edge_blend_ramp_keeps_its_levels`.)
    let (sixteen, _) = film_drawn(&gpu, &ff, &clip, (N, H), true, Precision::Sixteen);
    let flat16 = longest_flat(&sixteen);
    assert!(flat16 <= 16, "16 bits dithered: {flat16} pixels unchanged");
    let mean = |px: &[u8]| {
        (0..H)
            .flat_map(|y| (0..N).map(move |x| (x, y)))
            .map(|(x, y)| f64::from(red(px, x, y)))
            .sum::<f64>()
            / f64::from(N * H)
    };
    let film = (0..N)
        .map(|x| {
            let code = 64.0 + (f64::from(x) * 64.0 / f64::from(N)).floor();
            (code - 64.0) / 876.0 * 255.0
        })
        .sum::<f64>()
        / f64::from(N);
    assert!(
        (mean(&sixteen) - film).abs() < 0.5,
        "{} against the film's {film}",
        mean(&sixteen)
    );
}

/// A 10-bit film with transparency (ProRes 4444) for a 16-bit display:
/// decoded as RGBA of 16 bits a channel (`rgba64le`), uploaded as
/// `Rgba16Unorm`, and composited at 16 over black as half its red.
#[test]
fn a_10_bit_film_with_transparency_is_decoded_as_16_bit_rgba() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter here; skipping the 10-bit alpha test");
        return;
    };
    let Some((ff, _)) = crate::media::test_media("testsrc_10s.mp4") else {
        return;
    };
    if !reads_deep(&gpu) {
        return;
    }
    let dir = std::env::temp_dir().join(format!("newq_test_tenbit_{}_alpha", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let clip = dir.join("alpha.mov");
    let out = ff
        .command()
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
        ])
        .arg("color=c=red@0.5:s=64x64:d=0.2:r=25,format=yuva444p10le")
        .args([
            "-c:v",
            "prores_ks",
            "-profile:v",
            "4444",
            "-pix_fmt",
            "yuva444p10le",
        ])
        .arg(&clip)
        .output()
        .expect("ffmpeg runs");
    if !out.status.success() {
        // A build of FFmpeg without the ProRes encoder can't make the clip.
        assert!(
            std::env::var_os("NEWQ_REQUIRE_MEDIA").is_none(),
            "ffmpeg could not make the ProRes 4444 clip: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    }
    let info = ff.probe(&clip).expect("probe");
    let vi = info.video.as_ref().expect("a picture");
    assert!(vi.has_alpha && vi.bits > 8, "{} bits", vi.bits);
    let mut p = crate::media::video::VideoPlayer::spawn_decoding(
        &ff,
        &clip,
        vi,
        0.0,
        crate::media::playback::Playback::Once { duration: None },
        (64, 64),
        1.0,
        None,
        false,
        true,
    )
    .expect("spawn");
    first_frame(&mut p);
    assert!(p.rgba && p.deep);
    let f = p.current().expect("a frame");
    assert_eq!(f.data.len(), 64 * 64 * 8);
    let channel = |i: usize| u16::from_le_bytes([f.data[2 * i], f.data[2 * i + 1]]);
    assert!(channel(0) > 60_000, "red {}", channel(0));
    assert!(
        (i32::from(channel(3)) - 32_768).abs() < 700,
        "half transparent: {}",
        channel(3)
    );
    let tex = LayerTexture::new_rgba_deep(&gpu, 64, 64);
    tex.upload_rgba(&gpu.queue, &f.data);
    assert!(tex.is_filled() && tex.is_wide() && tex.is_rgba());
    let identity = corner_pin(&[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]);
    let groups = vec![DrawGroup {
        layers: vec![layer(&tex, 1.0)],
        geometry: Geometry {
            canvas: (64, 64),
            warp: identity,
            pin: identity,
            mesh: None,
            slice: Geometry::WHOLE,
        },
    }];
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut kit = WindowKit::new(&gpu, format);
    let t = target_of(&gpu, format, (64, 64));
    let cmds = kit.draw(
        &gpu,
        Slot::Window(0),
        &t.create_view(&Default::default()),
        &groups,
        &EdgeBlend::default(),
        Precision::Sixteen,
    );
    let _ = read(&gpu, &t, cmds);
    let deep = halves(&read(&gpu, &kit.deep_texture().unwrap(), Vec::new()));
    assert!((deep[0] - 0.5).abs() < 0.02, "red over black: {}", deep[0]);
    assert!(deep[1].abs() < 0.02 && deep[2].abs() < 0.02);
}

/// A 16-bit display's stream stays 8-bit: the stream's thread composites
/// the display's layers itself into its `Rgba8Unorm` picture (as
/// `render::capture_loop` does, no blend), and the 16-bit layers a 16-bit
/// display has (10-bit video's `R16Unorm` planes, a 16-bit target) come out
/// as the 8-bit levels they stand for.
#[test]
fn a_16_bit_displays_layers_stream_at_8_bits() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter here; skipping the 16-bit stream test");
        return;
    };
    if !reads_deep(&gpu) {
        return;
    }
    const S: u32 = 64;
    // 10-bit video: luma code 502 (mid grey, (502 - 64) / 876 = 0.5),
    // neutral chroma, little-endian in 16 bits.
    let mut yuv = Vec::new();
    for (n, code) in [((S * S) as usize, 502u16), ((S * S / 2) as usize, 512)] {
        for _ in 0..n {
            yuv.extend_from_slice(&code.to_le_bytes());
        }
    }
    let video = LayerTexture::new_yuv_deep(&gpu, S, S, crate::media::ffmpeg::ColorMatrix::Bt709);
    video.upload_yuv(&gpu.queue, &yuv);
    assert!(video.is_filled());
    // A 16-bit target (a mapped or MPCDI picture, a 3D view) holding a dark
    // grey of 20.5 levels, drawn by a 16-bit window's compositor.
    let grey = LayerTexture::new_rgba(&gpu, S, S);
    grey.upload_rgba(&gpu.queue, &[41, 41, 41, 255].repeat((S * S) as usize));
    let target = LayerTexture::new_target_deep(&gpu, S, S);
    let identity = corner_pin(&[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]);
    let plain = Geometry {
        canvas: (S, S),
        warp: identity,
        pin: identity,
        mesh: None,
        slice: Geometry::WHOLE,
    };
    let half = DrawGroup {
        layers: vec![layer(&grey, 0.5)],
        geometry: plain.clone(),
    };
    let deep_pipeline = gpu.compositor.pipeline(&gpu.device, DEEP);
    let fill = gpu.composite(
        &deep_pipeline,
        Slot::Window(1),
        &target.render_view().expect("a target"),
        &[half],
        None,
    );
    target.mark_drawn();
    // The stream: its own 8-bit composite of each.
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let pipeline = gpu.compositor.pipeline(&gpu.device, format);
    let stream = |texture: &LayerTexture, first: Vec<wgpu::CommandBuffer>| -> Vec<u8> {
        let t = target_of(&gpu, format, (S, S));
        let group = DrawGroup {
            layers: vec![layer(texture, 1.0)],
            geometry: plain.clone(),
        };
        let mut cmds = first;
        cmds.push(gpu.composite(
            &pipeline,
            Slot::Capture(0),
            &t.create_view(&Default::default()),
            &[group],
            None,
        ));
        read(&gpu, &t, cmds)
    };
    let px = stream(&video, Vec::new());
    for p in px.chunks(4) {
        for c in &p[..3] {
            assert!(
                (i32::from(*c) - 128).abs() <= 1,
                "10-bit mid grey streamed as {p:?}"
            );
        }
        assert_eq!(p[3], 255);
    }
    let px = stream(&target, vec![fill]);
    for p in px.chunks(4) {
        for c in &p[..3] {
            assert!(
                (i32::from(*c) - 20).abs() <= 1,
                "a 16-bit 20.5 streamed as {p:?}"
            );
        }
    }
}

/// A saturated 10-bit colour (not grey: the chroma rows count) decoded at
/// 10 and composited at 16 is the colour the film's codes say (BT.601 or
/// 709, limited range, as its matrix is) within 1.5 10-bit steps, and the
/// same colour decoded at 8 comes out within a level and a half of it.
#[test]
fn a_10_bit_colour_comes_out_as_its_codes_say() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter here; skipping the 10-bit colour test");
        return;
    };
    let Some((ff, _)) = crate::media::test_media("testsrc_10s.mp4") else {
        return;
    };
    if !reads_deep(&gpu) {
        return;
    }
    const N: u32 = 64;
    let (y, u, v) = (400u16, 300u16, 750u16);
    let Some(clip) = ten_bit_film(&ff, (N, N), |_| y, (u, v), "colour") else {
        return;
    };
    let matrix = {
        let info = ff.probe(&clip).expect("probe");
        info.video.as_ref().unwrap().matrix
    };
    let (kr, kb) = match matrix {
        crate::media::ffmpeg::ColorMatrix::Bt709 => (0.2126, 0.0722),
        crate::media::ffmpeg::ColorMatrix::Bt2020 => (0.2627, 0.0593),
        crate::media::ffmpeg::ColorMatrix::Bt601 => (0.299, 0.114),
    };
    let kg = 1.0 - kr - kb;
    let yy = (f64::from(y) - 64.0) / 876.0;
    let cb = (f64::from(u) - 512.0) / 896.0;
    let cr = (f64::from(v) - 512.0) / 896.0;
    let r = yy + 2.0 * (1.0 - kr) * cr;
    let b = yy + 2.0 * (1.0 - kb) * cb;
    let g = (yy - kr * r - kb * b) / kg;
    let want = [r, g, b].map(|c| c.clamp(0.0, 1.0));
    assert!(
        want[2] < 0.2 && want[0] > 0.6,
        "a saturated colour: {want:?}"
    );
    let mean = |px: &[f32], c: usize| -> f64 {
        px.chunks(4).map(|p| f64::from(p[c])).sum::<f64>() / f64::from(N * N)
    };
    let (_, deep) = film_drawn(&gpu, &ff, &clip, (N, N), true, Precision::Sixteen);
    let deep = deep.expect("a 16-bit picture");
    let (_, eight) = film_drawn(&gpu, &ff, &clip, (N, N), false, Precision::Sixteen);
    let eight = eight.expect("a 16-bit picture");
    for c in 0..3 {
        for p in deep.chunks(4) {
            assert!(
                (f64::from(p[c]) - want[c]).abs() <= 1.5 * f64::from(TEN_BIT_STEP),
                "channel {c}: {} against {}",
                p[c],
                want[c]
            );
        }
        assert!(
            (mean(&deep, c) - mean(&eight, c)).abs() * 255.0 <= 1.5,
            "channel {c}: {} at 10 bits, {} at 8",
            mean(&deep, c),
            mean(&eight, c)
        );
    }
}

/// A real output window (`render::OutputThread`, as `app.rs` opens one)
/// presents at 8 bits, at 16, at 16 "to a 10-bit monitor" and at 8 again,
/// each a new picture, with an edge blend and a black-level lift, and its thread lives on. Needs an X
/// display (`xvfb-run -a cargo test ... -- --ignored`); Xvfb's surface
/// offers no 10-bit format, so every 16-bit frame is dithered to 8 (the
/// switch to a 10-bit surface never runs here). Then HDR (PQ, HLG) is asked
/// for at 16 bits: Xvfb offers neither, so the window says so
/// (`render::output_hdr`: not offered), sends SDR, and lives on; asked for
/// SDR again, it says nothing.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs a display: xvfb-run -a cargo test deep:: -- --ignored"]
fn an_output_window_presents_at_8_and_16_bits() {
    use winit::platform::x11::EventLoopBuilderExtX11;
    let event_loop = winit::event_loop::EventLoop::builder()
        .with_any_thread(true)
        .build()
        .expect("an X display");
    #[allow(deprecated)]
    let window = Arc::new(
        event_loop
            .create_window(
                winit::window::Window::default_attributes()
                    .with_inner_size(winit::dpi::PhysicalSize::new(320u32, 180u32)),
            )
            .expect("a window"),
    );
    let instance = crate::gpu::instance_for(Some(event_loop.owned_display_handle()));
    let (gpu, surface) = Gpu::new(instance, window.clone(), true).expect("a GPU");
    let config = gpu.surface_config(&surface, (320, 180)).expect("a surface");
    gpu.configure(&surface, &config);
    const SLOT: u8 = 7;
    let thread = crate::render::OutputThread::spawn(
        gpu.clone(),
        window.clone(),
        surface,
        config,
        Slot::Window(SLOT),
    )
    .expect("a thread");
    let grey = Arc::new(LayerTexture::new_rgba(&gpu, 4, 4));
    grey.upload_rgba(&gpu.queue, &[30, 30, 30, 255].repeat(16));
    let groups = vec![crate::render::OutputGroup {
        layers: vec![crate::render::OutputLayer {
            texture: grey,
            opacity: 0.7,
            fit: Fit::Stretch,
            transform: LayerTransform::default(),
            color: ColorAdjust::default(),
            fx: VideoFx::default(),
            mix: Default::default(),
        }],
        geometry: Geometry {
            canvas: (320, 180),
            warp: crate::gpu::IDENTITY,
            pin: crate::gpu::IDENTITY,
            mesh: None,
            slice: Geometry::WHOLE,
        },
    }];
    let blend = EdgeBlend {
        right: 0.2,
        gamma: 2.2,
        black: 0.02,
        ..EdgeBlend::default()
    };
    let pictures = || crate::render::shown_totals()[usize::from(SLOT)].pictures;
    for (n, precision) in [
        Precision::Eight,
        Precision::Sixteen,
        Precision::SixteenTo10,
        Precision::Eight,
    ]
    .into_iter()
    .enumerate()
    {
        let before = pictures();
        thread.submit_mapped(
            (320, 180),
            groups.clone(),
            blend.clone(),
            precision,
            Hdr::default(),
            Vec::new(),
        );
        // (A condition: a thread that ended fails at once; a window that
        // never presents fails after a generous limit, not hanging.)
        let asked = std::time::Instant::now();
        while pictures() == before {
            assert!(
                !thread.is_finished(),
                "frame {n} ({precision:?}): the thread ended"
            );
            assert!(
                asked.elapsed() < std::time::Duration::from_secs(60),
                "frame {n} ({precision:?}): not presented in a minute"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    let hdr = || crate::render::output_hdr(usize::from(SLOT));
    let white = crate::show::SDR_WHITE;
    // What this window's monitor says of HDR, read as the app reads it (on
    // this thread: X11 has no main-thread rule); Xvfb says nothing.
    let monitor = thread.monitor_hdr(&gpu);
    assert_eq!(monitor, MonitorHdr::Unknown);
    for (range, monitor, want) in [
        (DynamicRange::HdrPq, monitor, HdrShown::NotOffered),
        (DynamicRange::Sdr, monitor, HdrShown::Sdr),
        (DynamicRange::HdrHlg, monitor, HdrShown::NotOffered),
        (DynamicRange::HdrPq, MonitorHdr::Off, HdrShown::MonitorSdr),
        (DynamicRange::Sdr, monitor, HdrShown::Sdr),
    ] {
        thread.submit_mapped(
            (320, 180),
            groups.clone(),
            blend.clone(),
            Precision::Sixteen,
            Hdr {
                range,
                white,
                monitor,
            },
            Vec::new(),
        );
        let asked = std::time::Instant::now();
        while hdr() != want {
            assert!(!thread.is_finished(), "{range:?}: the thread ended");
            assert!(
                asked.elapsed() < std::time::Duration::from_secs(60),
                "{range:?}: told {:?}, not {want:?}, after a minute",
                hdr()
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    assert_eq!(thread.presented_size(), Some((320, 180)));
    assert!(!thread.is_finished());
    let _ = thread.quit().join();
}

/// A real window (Xvfb): what camera alignment's "shown" reads
/// (`render::presented_top`) is the stamp of the top layer of the picture
/// the window last presented: a pattern's texture once it is on the
/// monitor, and 0 once a black (empty) picture is.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs a display: xvfb-run -a cargo test presented_top -- --ignored"]
fn a_window_says_which_top_layer_it_presented() {
    use winit::platform::x11::EventLoopBuilderExtX11;
    let event_loop = winit::event_loop::EventLoop::builder()
        .with_any_thread(true)
        .build()
        .expect("an X display");
    #[allow(deprecated)]
    let window = Arc::new(
        event_loop
            .create_window(
                winit::window::Window::default_attributes()
                    .with_inner_size(winit::dpi::PhysicalSize::new(320u32, 180u32)),
            )
            .expect("a window"),
    );
    let instance = crate::gpu::instance_for(Some(event_loop.owned_display_handle()));
    let (gpu, surface) = Gpu::new(instance, window.clone(), true).expect("a GPU");
    let config = gpu.surface_config(&surface, (320, 180)).expect("a surface");
    gpu.configure(&surface, &config);
    const SLOT: u8 = 6;
    let thread = crate::render::OutputThread::spawn(
        gpu.clone(),
        window.clone(),
        surface,
        config,
        Slot::Window(SLOT),
    )
    .expect("a thread");
    let strip = Arc::new(LayerTexture::new_rgba(&gpu, 320, 1));
    strip.upload_rgba(&gpu.queue, &[255, 255, 255, 255, 0, 0, 0, 255].repeat(160));
    gpu.flush_uploads();
    let pattern = vec![crate::render::OutputGroup {
        layers: vec![crate::render::OutputLayer {
            texture: strip.clone(),
            opacity: 1.0,
            fit: Fit::Stretch,
            transform: LayerTransform::default(),
            color: ColorAdjust::default(),
            fx: VideoFx::default(),
            mix: Default::default(),
        }],
        geometry: Geometry {
            canvas: (320, 180),
            warp: crate::gpu::IDENTITY,
            pin: crate::gpu::IDENTITY,
            mesh: None,
            slice: Geometry::WHOLE,
        },
    }];
    let wait_for = |want: u64, what: &str| {
        let asked = std::time::Instant::now();
        while crate::render::presented_top(SLOT).0 != want {
            assert!(!thread.is_finished(), "{what}: the thread ended");
            assert!(
                asked.elapsed() < std::time::Duration::from_secs(60),
                "{what}: not presented in a minute"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    assert_ne!(strip.stamp(), 0);
    for (groups, want, what) in [
        (pattern.clone(), strip.stamp(), "the pattern"),
        (Vec::new(), 0, "black"),
        (pattern, strip.stamp(), "the pattern again"),
    ] {
        let presented = crate::render::presented_top(SLOT).1;
        thread.submit_mapped(
            (320, 180),
            groups,
            EdgeBlend::default(),
            Precision::Eight,
            Hdr::default(),
            Vec::new(),
        );
        wait_for(want, what);
        assert!(
            crate::render::presented_top(SLOT).1 > presented,
            "{what}: counted"
        );
    }
    let _ = thread.quit().join();
}

/// A brightness and colour match at 16 bits (camera alignment): its gains
/// and its matrix's pass work on the 16-bit picture (the same shaders), each
/// pixel of a many-coloured picture within 2e-3 of `blend::drawn_rgb`
/// (the half float's step is under 1e-3), with the window presenting SDR,
/// PQ or HLG; and an 8-bit window with one draws it within a step or two.
#[test]
fn a_light_match_is_drawn_at_16_bits() {
    use crate::blend::{BlendMap, LightMatch};
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter here; skipping the 16-bit light match test");
        return;
    };
    let size = (64u32, 16u32);
    let signal = |x: u32, y: u32| -> [u8; 3] {
        [
            (x * 4) as u8,
            (255 - y * 12) as u8,
            ((x * 9 + y * 5) % 256) as u8,
        ]
    };
    let mut pixels = Vec::new();
    for y in 0..size.1 {
        for x in 0..size.0 {
            pixels.extend_from_slice(&signal(x, y));
            pixels.push(255);
        }
    }
    let tex = LayerTexture::new_rgba(&gpu, size.0, size.1);
    tex.upload_rgba(&gpu.queue, &pixels);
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
    let gains = BlendMap::new(3, 2, &[1.0, 0.7, 0.9, 0.6, 0.8, 0.95]).unwrap();
    let blend = EdgeBlend {
        right: 0.25,
        gamma: 2.2,
        light: Some(Arc::new(LightMatch::new(
            Some(gains),
            [0.95, 1.0, 0.8],
            Some([0.9, 0.08, 0.0, 0.02, 0.93, 0.03, -0.02, 0.04, 0.95]),
        ))),
        ..EdgeBlend::default()
    };
    // 16 bits for SDR, then for PQ and HLG (the composite is the same; the
    // half-float layer's light past white is kept there, none here), then 8.
    for (precision, encode) in [
        (Precision::Sixteen, Encode::Sdr),
        (Precision::Sixteen, Encode::Pq { white: 203.0 }),
        (Precision::Sixteen, Encode::Hlg { white: 203.0 }),
        (Precision::Eight, Encode::Sdr),
    ] {
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut kit = WindowKit::new(&gpu, format);
        kit.set_encode(encode);
        let t = target_of(&gpu, format, size);
        let cmds = kit.draw(
            &gpu,
            Slot::Window(0),
            &t.create_view(&Default::default()),
            &groups,
            &blend,
            precision,
        );
        let shown = read(&gpu, &t, cmds);
        let deep = kit
            .deep_texture()
            .map(|d| halves(&read(&gpu, &d, Vec::new())));
        let mut worst = 0.0f32;
        for y in 0..size.1 {
            for x in 0..size.0 {
                let s = signal(x, y).map(|v| f32::from(v) / 255.0);
                let want = crate::blend::drawn_rgb(
                    &blend,
                    (x as f32 + 0.5) / size.0 as f32,
                    (y as f32 + 0.5) / size.1 as f32,
                    s,
                );
                let k = ((y * size.0 + x) * 4) as usize;
                for c in 0..3 {
                    let got = match &deep {
                        Some(d) => d[k + c],
                        None => f32::from(shown[k + c]) / 255.0,
                    };
                    // At 8 bits, near black the light counts (see gpu.rs's
                    // test): within 0.002 of white's.
                    let light = |v: f32| v.max(0.0).powf(2.2);
                    if deep.is_some() || (light(got) - light(want[c])).abs() > 0.002 {
                        worst = worst.max((got - want[c]).abs());
                    }
                }
            }
        }
        match precision {
            Precision::Sixteen => {
                assert!(deep.is_some());
                assert!(
                    worst <= 2e-3,
                    "16-bit, {encode:?}: a pixel is {worst} from the reference"
                );
            }
            _ => {
                assert!(deep.is_none());
                assert!(
                    worst <= 2.0 / 255.0,
                    "8-bit: a pixel is {} steps from the reference",
                    worst * 255.0
                );
            }
        }
    }
}
