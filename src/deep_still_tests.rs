//! Deep stills and image sequences on a graphics card (lavapipe in CI) with
//! real FFmpeg: a 16-bit PNG, a 10-bit DPX, decoded for a 16-bit display at
//! 16 bits (`rgba64le`, `Rgba16Unorm`), keep levels an 8-bit decode merges;
//! for an 8-bit display, or from an 8-bit file, the decode is the one it
//! always was, byte for byte. Pictures are made here, in the test.

use super::tests::{gpu, halves, layer, read, reads_deep, target_of};
use super::*;
use crate::gpu::{Geometry, LayerTexture, corner_pin};
use crate::media::ffmpeg::Ffmpeg;
use crate::media::video::{ImageDepth, RgbaImage, load_image, load_linear};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// FFmpeg, or None (the test skips) unless `NEWQ_REQUIRE_MEDIA` is set.
pub(crate) fn ffmpeg() -> Option<Ffmpeg> {
    let ff = Ffmpeg::locate();
    if ff.is_none() && std::env::var_os("NEWQ_REQUIRE_MEDIA").is_some() {
        panic!("NEWQ_REQUIRE_MEDIA is set but FFmpeg wasn't found");
    }
    ff
}

/// A folder of the test's own.
pub(crate) fn folder(name: &str) -> PathBuf {
    let n = format!("{:?}", std::thread::current().id()).replace(['(', ')'], "");
    let d = std::env::temp_dir().join(format!("newq_deep_{name}_{}_{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// The picture a loader sends (it ends with one, or with an error: a
/// condition, no wait for a time but FFmpeg's own).
pub(crate) fn loaded(rx: crossbeam_channel::Receiver<Result<RgbaImage, String>>) -> RgbaImage {
    rx.recv_timeout(Duration::from_secs(60))
        .expect("the loader answers")
        .expect("decoded")
}

/// Red of the 16-bit still's pixel `x`: from 0x0800, 16 a pixel, so 256
/// pixels hold 256 levels that 8 bits makes 16 (0x08..=0x17).
fn fine_red(x: u32) -> u16 {
    0x0800 + 16 * x as u16
}

/// A 16-bit PNG `w` x `h` of `fine_red` across, a grey green, a blue down
/// from 0xC000 by 16 a pixel.
fn fine_png(dir: &Path, w: u32, h: u32) -> PathBuf {
    let path = dir.join("fine.png");
    image::ImageBuffer::<image::Rgb<u16>, Vec<u16>>::from_fn(w, h, |x, _| {
        image::Rgb([fine_red(x), 0x2000, 0xC000 - 16 * x as u16])
    })
    .save(&path)
    .unwrap();
    path
}

/// The bytes FFmpeg gives for a still as NewQ asked before deep stills
/// (0.37's `load_image`, its command line written out here).
fn as_before(ff: &Ffmpeg, path: &Path, (w, h): (u32, u32)) -> Vec<u8> {
    let out = ff
        .command()
        .arg("-i")
        .arg(path)
        .args(["-frames:v", "1", "-vf"])
        .arg(format!("scale={w}:{h}:flags=bicubic"))
        .args(["-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1"])
        .output()
        .expect("ffmpeg runs");
    let mut b = out.stdout;
    b.truncate((w * h * 4) as usize);
    b
}

/// Channel `c` of every pixel of an RGBA picture of `bytes` a sample.
fn channel(data: &[u8], bytes: usize, c: usize) -> Vec<u16> {
    data.chunks_exact(4 * bytes)
        .map(|px| match bytes {
            1 => u16::from(px[c]),
            _ => u16::from_le_bytes([px[2 * c], px[2 * c + 1]]),
        })
        .collect()
}

fn distinct<T: PartialEq + Copy>(v: &[T]) -> usize {
    let mut seen: Vec<T> = Vec::new();
    for &x in v {
        if !seen.contains(&x) {
            seen.push(x);
        }
    }
    seen.len()
}

/// `tex` composited alone, stretched over a canvas of its size, by a
/// window at `precision`: the 16-bit picture's numbers (RGBA floats).
pub(crate) fn composited_16(gpu: &Gpu, tex: &LayerTexture) -> Vec<f32> {
    let size = (tex.width, tex.height);
    let identity = corner_pin(&[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]);
    let groups = vec![DrawGroup {
        layers: vec![layer(tex, 1.0)],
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
        Precision::Sixteen,
    );
    let _ = read(gpu, &t, cmds);
    halves(&read(
        gpu,
        &kit.deep_texture().expect("a 16-bit picture"),
        Vec::new(),
    ))
}

/// A texture of `img`'s depth with it in.
pub(crate) fn texture_of(gpu: &Gpu, img: &RgbaImage) -> LayerTexture {
    let tex = match img.depth {
        ImageDepth::Eight => LayerTexture::new_rgba(gpu, img.width, img.height),
        ImageDepth::Sixteen => LayerTexture::new_rgba_deep(gpu, img.width, img.height),
        ImageDepth::Float => LayerTexture::new_rgba_float(gpu, img.width, img.height),
    };
    tex.upload_rgba(&gpu.queue, &img.data);
    assert!(tex.is_filled());
    tex
}

/// A 16-bit PNG whose neighbouring pixels differ only below 8 bits: for a
/// 16-bit display it is decoded at 16 bits, exactly, and composited at 16
/// with its 256 levels; for an 8-bit display it is decoded as before, byte
/// for byte, and its levels are merged into 16.
#[test]
fn a_16_bit_still_keeps_its_low_bits_on_a_16_bit_display() {
    let Some(ff) = ffmpeg() else { return };
    let (w, h) = (256, 4);
    let png = fine_png(&folder("still16"), w, h);
    let info = ff.probe(&png).expect("probe");
    assert!(info.is_still && info.video.as_ref().expect("a picture").bits == 16);

    let deep = loaded(load_image(&ff, &png, (w, h), true));
    assert_eq!(deep.depth, ImageDepth::Sixteen);
    assert_eq!(deep.data.len(), (w * h * 8) as usize);
    let red = channel(&deep.data, 2, 0);
    for (i, r) in red.iter().enumerate() {
        assert_eq!(*r, fine_red(i as u32 % w), "pixel {i}: decoded exactly");
    }
    assert_eq!(channel(&deep.data, 2, 3), vec![0xffff; (w * h) as usize]);

    let eight = loaded(load_image(&ff, &png, (w, h), false));
    assert_eq!(eight.depth, ImageDepth::Eight);
    assert_eq!(
        eight.data,
        as_before(&ff, &png, (w, h)),
        "as before, byte for byte"
    );
    let red8 = channel(&eight.data, 1, 0);
    assert!(distinct(&red8[..w as usize]) <= 17, "8 bits merges them");

    let Some(gpu) = gpu() else { return };
    if !reads_deep(&gpu) {
        return;
    }
    let row = |pic: &[f32]| -> Vec<f32> { (0..w as usize).map(|x| pic[4 * x]).collect() };
    let sixteen = row(&composited_16(&gpu, &texture_of(&gpu, &deep)));
    let levels = distinct(&sixteen.iter().map(|v| v.to_bits()).collect::<Vec<_>>());
    assert!(levels >= 250, "{levels} levels at 16 bits");
    for (x, v) in sixteen.iter().enumerate() {
        let want = f32::from(fine_red(x as u32)) / 65535.0;
        assert!((v - want).abs() < 1.5e-4, "pixel {x}: {v} against {want}");
    }
    let from_eight = row(&composited_16(&gpu, &texture_of(&gpu, &eight)));
    let levels = distinct(&from_eight.iter().map(|v| v.to_bits()).collect::<Vec<_>>());
    assert!(levels <= 17, "{levels} levels from the 8-bit decode");
}

/// A 10-bit DPX (`gbrp10le`) for a 16-bit display: its 10-bit codes come
/// through as FFmpeg widens them (`code << 6 | code >> 4`), 256 levels
/// where 8 bits keeps 64.
#[test]
fn a_10_bit_dpx_still_is_decoded_at_16_bits_for_a_16_bit_display() {
    let Some(ff) = ffmpeg() else { return };
    let dir = folder("dpx10");
    let (w, h) = (256u32, 2u32);
    let code = |x: u32| 256 + x as u16;
    let mut raw = Vec::new();
    // Planar G, B, R.
    for plane in 0..3 {
        for _ in 0..h {
            for x in 0..w {
                let v = if plane == 0 { code(x) } else { 512 };
                raw.extend_from_slice(&v.to_le_bytes());
            }
        }
    }
    std::fs::write(dir.join("frame.raw"), raw).unwrap();
    let dpx = dir.join("frame.dpx");
    let out = ff
        .command()
        .args(["-y", "-hide_banner", "-loglevel", "error"])
        .args(["-f", "rawvideo", "-pix_fmt", "gbrp10le", "-s"])
        .arg(format!("{w}x{h}"))
        .arg("-i")
        .arg(dir.join("frame.raw"))
        .args(["-c:v", "dpx", "-pix_fmt", "gbrp10le"])
        .arg(&dpx)
        .output()
        .expect("ffmpeg runs");
    if !out.status.success() {
        assert!(
            std::env::var_os("NEWQ_REQUIRE_MEDIA").is_none(),
            "ffmpeg could not make the DPX: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    }
    let info = ff.probe(&dpx).expect("probe");
    assert!(info.is_still);
    assert_eq!(info.video.as_ref().expect("a picture").bits, 10);
    let img = loaded(load_image(&ff, &dpx, (w, h), true));
    assert_eq!(img.depth, ImageDepth::Sixteen);
    let green = channel(&img.data, 2, 1);
    for x in 0..w {
        let c = code(x);
        // Its 10 bits on top (how FFmpeg fills the bits below them is its
        // own: `c << 6 | c >> 4` in 6.1 and 9).
        assert_eq!(green[x as usize] >> 6, c, "pixel {x}");
    }
    assert_eq!(distinct(&green[..w as usize]), 256);
    let eight = loaded(load_image(&ff, &dpx, (w, h), false));
    assert_eq!(eight.data, as_before(&ff, &dpx, (w, h)));
    assert!(distinct(&channel(&eight.data, 1, 1)[..w as usize]) <= 65);
}

/// An image cue: decoded at 16 bits only when a 16-bit display shows it
/// (`Engine::deep_outputs`) and its file has more than 8 bits.
#[test]
fn a_still_is_decoded_at_16_bits_only_for_a_16_bit_display_and_a_deep_file() {
    use crate::engine::{Engine, LayerSource};
    use crate::show::{CueType, Show};
    let Some(ff) = ffmpeg() else { return };
    let dir = folder("cue16");
    let (w, h) = (64, 36);
    let deep_png = fine_png(&dir, w, h);
    let plain_png = dir.join("plain.png");
    image::RgbImage::from_pixel(w, h, image::Rgb([10, 20, 30]))
        .save(&plain_png)
        .unwrap();
    let depth = |file: &Path, deep: bool| -> ImageDepth {
        let mut show = Show::default();
        let mut c = show.make_cue(CueType::Image, Some(file.to_path_buf()), 0);
        let m = c.kind.media_mut().unwrap();
        m.transition = crate::show::Transition::Cut;
        m.fade_in = 0.0;
        let id = c.id;
        show.cues.push(c);
        let mut e = Engine::for_tests();
        e.ff = Some(ff.clone());
        let out = show.outputs[0].id;
        e.output_sizes.insert(out, (w, h));
        if deep {
            e.deep_outputs.insert(out);
        }
        e.tick_shared(&show, 5.0);
        e.playhead = Some(id);
        e.go(&show);
        let t0 = std::time::Instant::now();
        loop {
            e.tick_shared(&show, 5.01);
            if let Some(LayerSource::Image(img, _)) = e.layers(out).first().map(|l| &l.source) {
                return img.depth;
            }
            assert!(
                t0.elapsed() < Duration::from_secs(60),
                "no picture: {:?}",
                e.messages
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    assert_eq!(depth(&deep_png, true), ImageDepth::Sixteen);
    assert_eq!(depth(&deep_png, false), ImageDepth::Eight);
    assert_eq!(depth(&plain_png, true), ImageDepth::Eight);
}

/// An EXR of grey light `EXR_LIGHT` across, made by FFmpeg here (its
/// `gbrpf32le` written raw by the test): None (the test skips) where this
/// FFmpeg has no EXR encoder, unless `NEWQ_REQUIRE_MEDIA` is set.
pub(crate) fn exr(ff: &Ffmpeg, dir: &Path, name: &str, light: &[f32], h: u32) -> Option<PathBuf> {
    let px: Vec<[f32; 4]> = light.iter().map(|v| [*v, *v, *v, 1.0]).collect();
    exr_of(ff, dir, name, &px, h, false, false)
}

/// An EXR of `px` across (straight RGBA light), `h` rows: with `alpha` its
/// alpha stored (and the colour premultiplied, as EXR keeps it), with
/// `half` in half floats (which FFmpeg 9 decodes as `gbr(a)pf16le`).
pub(crate) fn exr_of(
    ff: &Ffmpeg,
    dir: &Path,
    name: &str,
    px: &[[f32; 4]],
    h: u32,
    alpha: bool,
    half: bool,
) -> Option<PathBuf> {
    let w = px.len() as u32;
    let path = dir.join(name);
    // FFmpeg 6.1's EXR encoder stores the colour it is given; 9's takes it
    // as straight and premultiplies it. Made premultiplied first, read
    // back, and made again from straight colour if it was premultiplied
    // twice: the file holds `px` premultiplied either way.
    let make = |premultiplied: bool| -> bool {
        let mut raw = Vec::new();
        let planes: &[usize] = if alpha { &[1, 2, 0, 3] } else { &[1, 2, 0] };
        for &c in planes {
            for _ in 0..h {
                for p in px {
                    let v = if c == 3 || !alpha || !premultiplied {
                        p[c]
                    } else {
                        p[c] * p[3]
                    };
                    raw.extend_from_slice(&v.to_le_bytes());
                }
            }
        }
        let raw_path = dir.join(format!("{name}.raw"));
        std::fs::write(&raw_path, raw).unwrap();
        let out = ff
            .command()
            .args(["-y", "-hide_banner", "-loglevel", "error"])
            .args(["-f", "rawvideo", "-pix_fmt"])
            .arg(if alpha { "gbrapf32le" } else { "gbrpf32le" })
            .arg("-s")
            .arg(format!("{w}x{h}"))
            .arg("-i")
            .arg(&raw_path)
            .args(["-frames:v", "1", "-c:v", "exr", "-format"])
            .arg(if half { "half" } else { "float" })
            .arg(&path)
            .output()
            .expect("ffmpeg runs");
        if !out.status.success() {
            assert!(
                std::env::var_os("NEWQ_REQUIRE_MEDIA").is_none(),
                "ffmpeg could not make the EXR: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        out.status.success()
    };
    if !make(true) {
        return None;
    }
    // A pixel part clear with colour: is its colour, read back straight, px's?
    if let Some((x, p)) = px
        .iter()
        .enumerate()
        .find(|(_, p)| alpha && p[3] > 0.0 && p[3] < 1.0 && p[0] > 0.0)
    {
        let info = ff.probe(&path).expect("probe");
        let vi = info.video.expect("a picture");
        let back = loaded(load_linear(ff, &path, &vi, vi.coded, true));
        let red = crate::media::linear::half_to_f32(u16::from_le_bytes([
            back.data[8 * x],
            back.data[8 * x + 1],
        ]));
        let want = crate::media::linear::srgb_encode(p[0]);
        if (red - want).abs() > want * 0.01 && !make(false) {
            return None;
        }
    }
    Some(path)
}

/// Grey light across the test EXR: black, a dark grey, mid grey, SDR
/// white, and 2, 4 and 16 times it.
pub(crate) const EXR_LIGHT: [f32; 8] = [0.0, 0.01, 0.18, 0.5, 1.0, 2.0, 4.0, 16.0];

/// `tex` drawn alone by a window at 16 bits onto a surface of `format`
/// encoding `encode`: the surface's bytes and the 16-bit picture's values.
fn drawn_on(
    gpu: &Gpu,
    tex: &LayerTexture,
    format: wgpu::TextureFormat,
    encode: Encode,
) -> (Vec<u8>, Vec<f32>) {
    faded_on(gpu, tex, format, encode, 1.0)
}

/// `drawn_on` with the layer at `opacity`.
fn faded_on(
    gpu: &Gpu,
    tex: &LayerTexture,
    format: wgpu::TextureFormat,
    encode: Encode,
    opacity: f32,
) -> (Vec<u8>, Vec<f32>) {
    let size = (tex.width, tex.height);
    let identity = corner_pin(&[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]);
    let groups = vec![DrawGroup {
        layers: vec![layer(tex, opacity)],
        geometry: Geometry {
            canvas: size,
            warp: identity,
            pin: identity,
            mesh: None,
            slice: Geometry::WHOLE,
        },
    }];
    let mut kit = WindowKit::new(gpu, format);
    kit.set_encode(encode);
    let t = target_of(gpu, format, size);
    let cmds = kit.draw(
        gpu,
        Slot::Window(0),
        &t.create_view(&Default::default()),
        &groups,
        &EdgeBlend::default(),
        Precision::Sixteen,
    );
    let out = read(gpu, &t, cmds);
    let deep = halves(&read(
        gpu,
        &kit.deep_texture().expect("a 16-bit picture"),
        Vec::new(),
    ));
    (out, deep)
}

/// An EXR's light past SDR white (linear 1.0): for a 16-bit display it is
/// decoded as half floats, sRGB-encoded and kept past 1 (`media::linear`),
/// through the compositor, and sent above SDR white in PQ and HLG (each
/// light its own level, as the CPU reference `encoded` says, rising with
/// the light); on an SDR surface, and decoded for an 8-bit display, it is
/// clipped at white, never wrapped.
#[test]
fn an_exr_still_goes_above_sdr_white_in_hdr_and_is_clipped_in_sdr() {
    let Some(ff) = ffmpeg() else { return };
    let dir = folder("exr");
    let Some(path) = exr(&ff, &dir, "light.exr", &EXR_LIGHT, 2) else {
        return;
    };
    let info = ff.probe(&path).expect("probe");
    let vi = info.video.as_ref().expect("a picture");
    assert!(info.is_still && vi.codec == "exr", "{vi:?}");
    assert!(
        crate::media::linear::is_linear(&vi.codec, &vi.pix_fmt),
        "{}",
        vi.pix_fmt
    );
    assert!(vi.bits > 8, "a float counts as deep");
    let (w, h) = (EXR_LIGHT.len() as u32, 2);
    let deep = loaded(load_linear(&ff, &path, vi, (w, h), true));
    assert_eq!(
        (deep.depth, deep.width, deep.height),
        (ImageDepth::Float, w, h)
    );
    let got = halves(&deep.data);
    for (x, v) in EXR_LIGHT.iter().enumerate() {
        let want = crate::media::linear::srgb_encode(*v);
        assert!(
            (got[4 * x] - want).abs() <= want * 1e-3 + 1e-4,
            "pixel {x}: {} for {want}",
            got[4 * x]
        );
        assert_eq!(got[4 * x + 3], 1.0);
    }
    assert!(got[4 * 6] > 1.7, "4.0 stays past white");
    let eight = loaded(load_linear(&ff, &path, vi, (w, h), false));
    assert_eq!(eight.depth, ImageDepth::Eight);
    let red: Vec<u8> = eight
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .take(w as usize)
        .map(|p| p[0])
        .collect();
    assert_eq!(
        red,
        [0, 25, 118, 188, 255, 255, 255, 255],
        "clipped at white"
    );

    let Some(gpu) = gpu() else { return };
    if !reads_deep(&gpu) {
        return;
    }
    let tex = texture_of(&gpu, &deep);
    assert!(tex.is_float());
    // SDR at 16 bits, an 8-bit surface: the layer clipped at white in the
    // compositor (before any fade), and white and past it all 255.
    let (out, picture) = drawn_on(&gpu, &tex, wgpu::TextureFormat::Rgba8Unorm, Encode::Sdr);
    for x in 0..w as usize {
        let want = crate::media::linear::srgb_encode(EXR_LIGHT[x]).min(1.0);
        assert!(
            (picture[4 * x] - want).abs() <= want * 2e-3 + 2e-3,
            "SDR: pixel {x} is {} for {want}",
            picture[4 * x]
        );
    }
    let sdr: Vec<u8> = (0..w as usize).map(|x| out[4 * x]).collect();
    assert_eq!(&sdr[4..], &[255; 4], "past white is white on SDR: {sdr:?}");
    assert!(sdr[3] > 180 && sdr[3] < 195, "{sdr:?}");
    // HDR: each level the reference's, white at SDR white's, past it above.
    for encode in [Encode::Pq { white: 203.0 }, Encode::Hlg { white: 203.0 }] {
        let (out, picture) = drawn_on(&gpu, &tex, TEN_BIT, encode);
        let ten = |x: usize| {
            u32::from_le_bytes([out[4 * x], out[4 * x + 1], out[4 * x + 2], out[4 * x + 3]]) & 0x3ff
        };
        let mut last = 0;
        for x in 0..w as usize {
            let want = encoded(
                [picture[4 * x], picture[4 * x + 1], picture[4 * x + 2]],
                encode,
            )[0] * 1023.0;
            let got = f64::from(ten(x));
            assert!(
                (got - want).abs() <= 1.0,
                "{encode:?} pixel {x}: {got} for {want:.2}"
            );
            if x > 0 {
                assert!(ten(x) > last, "{encode:?}: rising at {x}");
            }
            last = ten(x);
        }
        let white = encoded([1.0; 3], encode)[0] * 1023.0;
        assert!(
            (f64::from(ten(4)) - white).abs() <= 1.0,
            "{encode:?}: SDR white"
        );
        assert!(
            f64::from(ten(6)) > white + 50.0,
            "{encode:?}: 4x white is well above it"
        );
    }
    // PQ's levels are absolute: 4 x 203 nits is 812 nits.
    let (out, _) = drawn_on(&gpu, &tex, TEN_BIT, Encode::Pq { white: 203.0 });
    let code = u32::from_le_bytes([out[24], out[25], out[26], out[27]]) & 0x3ff;
    let want = pq_encode(4.0 * 203.0) * 1023.0;
    assert!(
        (f64::from(code) - want).abs() <= 1.5,
        "{code} for {want:.1}"
    );
}

/// An EXR faded to half: on an SDR display its light is clipped at white
/// before the fade, as its 8-bit decode is (every pixel from white up is
/// half white, never white); on an HDR one light past white is faded as
/// light (4x white at half is still above white).
#[test]
fn an_exr_faded_is_clipped_before_the_fade_on_sdr_and_kept_on_hdr() {
    let Some(ff) = ffmpeg() else { return };
    let dir = folder("exr_fade");
    let Some(path) = exr(&ff, &dir, "light.exr", &EXR_LIGHT, 2) else {
        return;
    };
    let info = ff.probe(&path).expect("probe");
    let vi = info.video.as_ref().expect("a picture");
    let (w, h) = (EXR_LIGHT.len() as u32, 2);
    let deep = loaded(load_linear(&ff, &path, vi, (w, h), true));
    let Some(gpu) = gpu() else { return };
    if !reads_deep(&gpu) {
        return;
    }
    let tex = texture_of(&gpu, &deep);
    let (_, sdr) = faded_on(
        &gpu,
        &tex,
        wgpu::TextureFormat::Rgba8Unorm,
        Encode::Sdr,
        0.5,
    );
    for x in 4..w as usize {
        assert!(
            (sdr[4 * x] - 0.5).abs() < 2e-3,
            "SDR, pixel {x} at half: {} (white at half is 0.5)",
            sdr[4 * x]
        );
    }
    let (_, hdr) = faded_on(&gpu, &tex, TEN_BIT, Encode::Pq { white: 203.0 }, 0.5);
    assert!(
        (hdr[4 * 4] - 0.5).abs() < 2e-3,
        "white at half: {}",
        hdr[16]
    );
    assert!(
        hdr[4 * 6] > 0.85,
        "4x white at half is past white: {}",
        hdr[24]
    );
}

/// A real EXR with alpha (premultiplied as EXR keeps it), in floats and in
/// half floats, end to end: probed as having alpha, its colour divided back
/// out, its alpha kept, light past white kept at 16 bits and clipped at 8;
/// through the compositor at 16 bits, a half-clear pixel is half its light.
#[test]
fn an_exr_with_alpha_in_floats_and_halves_is_read_end_to_end() {
    let Some(ff) = ffmpeg() else { return };
    let dir = folder("exr_alpha");
    let px = [
        [0.5, 0.5, 0.5, 1.0],
        [4.0, 2.0, 0.18, 0.5],
        [1.0, 1.0, 1.0, 0.25],
        [0.3, 0.3, 0.3, 0.0],
    ];
    for half in [false, true] {
        let name = if half { "half.exr" } else { "float.exr" };
        let Some(path) = exr_of(&ff, &dir, name, &px, 2, true, half) else {
            return;
        };
        let info = ff.probe(&path).expect("probe");
        let vi = info.video.as_ref().expect("a picture");
        eprintln!("{name}: FFmpeg decodes it as {}", vi.pix_fmt);
        assert!(vi.has_alpha, "{}", vi.pix_fmt);
        assert!(
            crate::media::linear::is_linear(&vi.codec, &vi.pix_fmt),
            "{name}: {} is read",
            vi.pix_fmt
        );
        let deep = loaded(load_linear(&ff, &path, vi, (4, 2), true));
        let got = halves(&deep.data);
        let tol = if half { 4e-3 } else { 1e-3 };
        for (x, p) in px.iter().enumerate().take(3) {
            for c in 0..3 {
                let want = crate::media::linear::srgb_encode(p[c]);
                assert!(
                    (got[4 * x + c] - want).abs() <= want * tol + 1e-3,
                    "{name} pixel {x}.{c}: {} for {want}",
                    got[4 * x + c]
                );
            }
            assert!((got[4 * x + 3] - p[3]).abs() < 1e-3, "{name} alpha {x}");
        }
        assert_eq!(got[4 * 3 + 3], 0.0, "{name}: clear stays clear");
        assert!(got[4] > 1.7, "{name}: 4.0 past white under half alpha");
        let eight = loaded(load_linear(&ff, &path, vi, (4, 2), false));
        assert_eq!(&eight.data[4..8], &[255, 255, 118, 128], "{name} at 8 bits");
        let Some(gpu) = gpu() else { return };
        if !reads_deep(&gpu) {
            return;
        }
        // Over black at 16 bits, SDR: pixel 2 (white at a quarter) is a
        // quarter white; pixel 1 (past white at half) half white, clipped
        // before its alpha.
        let (_, pic) = drawn_on(
            &gpu,
            &texture_of(&gpu, &deep),
            wgpu::TextureFormat::Rgba8Unorm,
            Encode::Sdr,
        );
        assert!((pic[8] - 0.25).abs() < 3e-3, "{name}: {}", pic[8]);
        assert!((pic[4] - 0.5).abs() < 3e-3, "{name}: {}", pic[4]);
    }
}

/// An EXR larger than `linear::MAX_PIXELS` is refused in words before
/// FFmpeg reads it into memory (its probe's size is taken: the file here is
/// small, its probe said otherwise).
#[test]
fn an_exr_too_big_is_refused_in_words() {
    let Some(ff) = ffmpeg() else { return };
    let dir = folder("exr_big");
    let Some(path) = exr(&ff, &dir, "big.exr", &EXR_LIGHT, 2) else {
        return;
    };
    let info = ff.probe(&path).expect("probe");
    let mut vi = info.video.clone().expect("a picture");
    vi.coded = (16384, 16384);
    let err = load_linear(&ff, &path, &vi, (1920, 1080), true)
        .recv_timeout(Duration::from_secs(60))
        .expect("the loader answers")
        .err()
        .expect("refused");
    assert!(err.contains("16384 x 16384") && err.contains("8K"), "{err}");
}
