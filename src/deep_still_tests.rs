//! Deep stills and image sequences on a graphics card (lavapipe in CI) with
//! real FFmpeg: a 16-bit PNG, a 10-bit DPX, decoded for a 16-bit display at
//! 16 bits (`rgba64le`, `Rgba16Unorm`), keep levels an 8-bit decode merges;
//! for an 8-bit display, or from an 8-bit file, the decode is the one it
//! always was, byte for byte. Pictures are made here, in the test.

use super::tests::{gpu, halves, layer, read, reads_deep, target_of};
use super::*;
use crate::gpu::{Geometry, LayerTexture, corner_pin};
use crate::media::ffmpeg::Ffmpeg;
use crate::media::video::{ImageDepth, RgbaImage, load_image};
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
        assert_eq!(green[x as usize], (c << 6) | (c >> 4), "pixel {x}");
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
