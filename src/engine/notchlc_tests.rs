//! A NotchLC film (written by `media::notchlc_test_encoder`: FFmpeg can't
//! write NotchLC, and no file from Notch was tried) played by a video cue
//! through the engine, its frame composited on a graphics card (lavapipe in
//! CI) as a display of 8 bits and of 16 shows it: at 16 its 12-bit luma's
//! low bits are kept, at 8 they aren't, and its transparency is kept at both.

use super::*;
use crate::deep::WindowKit;
use crate::deep::tests::{gpu, halves, read, target_of};
use crate::fx::VideoFx;
use crate::gpu::{DrawGroup, DrawLayer, Geometry, Gpu, LayerTexture, Slot, corner_pin};
use crate::media::ffmpeg::Ffmpeg;
use crate::media::notchlc_test_encoder::{Packing, Picture, film};
use crate::show::{
    ColorAdjust, CueType, EdgeBlend, Fit, LayerTransform, Precision, Show, Transition,
};
use std::collections::BTreeSet;
use std::path::Path;
use std::time::{Duration, Instant};

/// FFmpeg with a NotchLC decoder, or None (skips; fails under
/// `NEWQ_REQUIRE_MEDIA`).
fn ffmpeg() -> Option<Ffmpeg> {
    crate::media::notchlc_tests::ffmpeg_with_notchlc()
}

/// The frame a NotchLC video cue shows on a display of `size`, played by the
/// engine (`deep`: the display is 16-bit): (is RGBA, is 16-bit, its bytes).
fn played(ff: &Ffmpeg, file: &Path, size: (u32, u32), deep: bool) -> (bool, bool, Vec<u8>) {
    let mut show = Show::default();
    let mut c = show.make_cue(CueType::Video, Some(file.to_path_buf()), 0);
    let m = c.kind.media_mut().unwrap();
    m.transition = Transition::Cut;
    m.fade_in = 0.0;
    m.fade_out = 0.0;
    let id = c.id;
    show.cues.push(c);
    let mut e = Engine::for_tests();
    e.ff = Some(ff.clone());
    let out = show.outputs[0].id;
    e.output_sizes.insert(out, size);
    if deep {
        e.deep_outputs.insert(out);
    }
    e.tick_shared(&show, 5.0);
    e.playhead = Some(id);
    e.go(&show);
    let t0 = Instant::now();
    loop {
        e.tick_shared(&show, 5.01);
        if let Some(LayerSource::Video(p)) = e.layers(out).first().map(|l| &l.source)
            && let Some(f) = p.current()
        {
            assert_eq!((p.width, p.height), size);
            return (p.rgba, p.deep, f.data.clone());
        }
        let errors: Vec<String> = e
            .active
            .iter()
            .filter_map(|a| match &a.kind {
                ActiveKind::Video(v) => v.player.error(),
                _ => None,
            })
            .collect();
        assert!(errors.is_empty(), "FFmpeg: {errors:?}");
        assert!(
            t0.elapsed() < Duration::from_secs(60),
            "no picture; messages {:?}",
            e.messages
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// `frame` (RGBA, of 8 or 16 bits) composited over black on a window of
/// `size` at `precision`: the 16-bit picture's numbers at 16 bits, the
/// window's 8-bit levels (as numbers of 1) at 8.
fn composited(
    gpu: &Gpu,
    frame: &[u8],
    deep: bool,
    size: (u32, u32),
    precision: Precision,
) -> Vec<f32> {
    let (w, h) = size;
    let tex = if deep {
        LayerTexture::new_rgba_deep(gpu, w, h)
    } else {
        LayerTexture::new_rgba(gpu, w, h)
    };
    tex.upload_rgba(&gpu.queue, frame);
    assert!(tex.is_filled() && tex.is_rgba() && tex.is_wide() == deep);
    let identity = corner_pin(&[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]);
    let groups = vec![DrawGroup {
        layers: vec![DrawLayer {
            texture: &tex,
            opacity: 1.0,
            fit: Fit::Stretch,
            transform: LayerTransform::default(),
            color: ColorAdjust::default(),
            fx: VideoFx::default(),
        }],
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
    match kit.deep_texture() {
        Some(d) => halves(&read(gpu, &d, Vec::new())),
        None => shown.iter().map(|b| f32::from(*b) / 255.0).collect(),
    }
}

/// FFmpeg's own RGBA of a film's first frame at 16 bits, as numbers of 1.
fn ffmpegs_own(ff: &Ffmpeg, file: &Path) -> Vec<f32> {
    let out = ff
        .command()
        .args(["-hide_banner", "-loglevel", "error", "-i"])
        .arg(file)
        .args([
            "-frames:v",
            "1",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba64le",
            "pipe:1",
        ])
        .output()
        .expect("ffmpeg runs");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| f32::from(u16::from_le_bytes([b[0], b[1]])) / 65535.0)
        .collect()
}

/// The step of a half float at `v` (the 16-bit picture's numbers; lavapipe
/// rounds toward zero, so a value may be a step under).
fn half_step(v: f32) -> f32 {
    2f32.powi(v.abs().max(1.0 / 16384.0).log2().floor() as i32 - 10)
}

fn gpu_that_reads_deep() -> Option<Gpu> {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter here; skipping");
        return None;
    };
    if !gpu.reads_deep() {
        assert!(
            std::env::var_os("NEWQ_REQUIRE_GPU").is_none(),
            "this card reads no 16-bit textures"
        );
        return None;
    }
    Some(gpu)
}

/// A luma ramp of one 12-bit code a pixel (codes 400 to 1423, kept below
/// half white so that the 16-bit picture's half floats hold every 12-bit
/// step) played on a 16-bit display: decoded as 16-bit RGBA, composited at
/// 16 bits, more than 900 levels across 1024 pixels, each within a 12-bit
/// code (and the half float's step) of FFmpeg's own picture. On an 8-bit
/// display: 8-bit RGBA, at most 256 levels, each within a level of FFmpeg's.
#[test]
fn a_notchlc_film_keeps_its_12_bits_on_a_16_bit_display() {
    let Some(ff) = ffmpeg() else { return };
    let Some(gpu) = gpu_that_reads_deep() else {
        return;
    };
    const N: u32 = 1024;
    const H: u32 = 16;
    let dir = crate::media::notchlc_tests::folder("engine_ramp");
    let file = dir.join("ramp.mov");
    let p = Picture::new((N, H), |x, _| 400 + x as u16, |_, _| (0x88, 0x88), None);
    film(&file, &p, Packing::Lz4, 25, 5);
    let theirs = ffmpegs_own(&ff, &file);
    let row = |px: &[f32], ch: usize| -> Vec<f32> {
        px.chunks(4)
            .skip((N * (H / 2)) as usize)
            .take(N as usize)
            .map(|p| p[ch])
            .collect()
    };
    let distinct = |v: &[f32]| v.iter().map(|x| x.to_bits()).collect::<BTreeSet<_>>().len();
    let code = 1.0 / 4095.0;

    let (rgba, deep, frame) = played(&ff, &file, (N, H), true);
    assert!(rgba && deep, "16-bit RGBA for a 16-bit display");
    assert_eq!(frame.len(), (N * H * 8) as usize);
    let sixteen = composited(&gpu, &frame, true, (N, H), Precision::Sixteen);
    for ch in 0..3 {
        let (ours, want) = (row(&sixteen, ch), row(&theirs, ch));
        assert!(ours.iter().all(|v| *v < 0.5), "kept below half white");
        let levels = distinct(&ours);
        assert!(levels > 900, "channel {ch}: {levels} levels at 16 bits");
        for (x, (o, t)) in ours.iter().zip(&want).enumerate() {
            assert!(
                (o - t).abs() <= code + half_step(*t),
                "channel {ch} at {x}: {o} against FFmpeg's {t}"
            );
        }
    }

    let (rgba, deep, frame) = played(&ff, &file, (N, H), false);
    assert!(rgba && !deep, "8-bit RGBA for an 8-bit display");
    assert_eq!(frame.len(), (N * H * 4) as usize);
    let eight = composited(&gpu, &frame, false, (N, H), Precision::Eight);
    for ch in 0..3 {
        let (ours, want) = (row(&eight, ch), row(&theirs, ch));
        assert!(distinct(&ours) <= 256);
        for (x, (o, t)) in ours.iter().zip(&want).enumerate() {
            assert!(
                (o - t).abs() <= 1.0 / 255.0 + 1e-4,
                "8-bit channel {ch} at {x}: {o} against FFmpeg's {t}"
            );
        }
    }
}

/// A NotchLC film's transparency on 16- and 8-bit displays: over black, a
/// clear block is black, an opaque one its colour, and one of alpha 0x88
/// its colour times FFmpeg's alpha (about 0.53), within a 12-bit code and
/// a half float's step at 16 bits and a level and a half at 8.
#[test]
fn a_notchlc_films_transparency_is_kept() {
    let Some(ff) = ffmpeg() else { return };
    let Some(gpu) = gpu_that_reads_deep() else {
        return;
    };
    let (w, h) = (64u32, 32u32);
    let dir = crate::media::notchlc_tests::folder("engine_alpha");
    let file = dir.join("alpha.mov");
    let alpha = |bx: u32, _by: u32| -> u8 {
        match bx / 4 {
            0 | 1 => 255,
            2 => 0,
            _ => 0x88,
        }
    };
    let p = Picture::new(
        (w, h),
        |x, y| (1500 + (x + y) % 4) as u16,
        |bx, _| [(0xCC, 0x44), (0x44, 0xCC), (0x88, 0xEE), (0x22, 0x88)][bx as usize],
        Some(&alpha),
    );
    film(&file, &p, Packing::Stored, 25, 5);
    let theirs = ffmpegs_own(&ff, &file);
    for (deep, precision, tolerance) in [
        (true, Precision::Sixteen, 1.0 / 4095.0),
        (false, Precision::Eight, 1.5 / 255.0),
    ] {
        let (rgba, decoded_deep, frame) = played(&ff, &file, (w, h), deep);
        assert!(rgba && decoded_deep == deep);
        let shown = composited(&gpu, &frame, deep, (w, h), precision);
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                let a = theirs[i + 3];
                match alpha(x / 4, y / 4) {
                    0 => assert!(a == 0.0),
                    255 => assert!(a > 0.999, "{a}"),
                    _ => assert!((a - 0x88 as f32 / 255.0).abs() < 0.01, "{a}"),
                }
                for ch in 0..3 {
                    let want = theirs[i + ch] * a;
                    let got = shown[i + ch];
                    assert!(
                        (got - want).abs() <= tolerance + if deep { half_step(want) } else { 0.0 },
                        "{precision:?} at ({x}, {y}) channel {ch}: {got} against {want}"
                    );
                }
            }
        }
    }
}
