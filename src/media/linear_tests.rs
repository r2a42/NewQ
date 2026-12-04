//! Scene-linear floats by sums: the half floats, the curve, the layouts,
//! the rule above white, alpha, and the whole steps down.

use super::*;

#[test]
fn half_floats_round_trip_and_round_to_even() {
    for (v, h) in [
        (0.0f32, 0x0000u16),
        (-0.0, 0x8000),
        (1.0, 0x3c00),
        (-2.0, 0xc000),
        (0.5, 0x3800),
        (65504.0, 0x7bff),
        (1.0 / 1024.0, 0x1400),
        (2.0f32.powi(-14), 0x0400),
        (2.0f32.powi(-24), 0x0001),
        (3.0 * 2.0f32.powi(-24), 0x0003),
    ] {
        assert_eq!(f32_to_half(v), h, "{v}");
        assert_eq!(half_to_f32(h), v, "{h:#x}");
    }
    // 1 + 2^-11 is halfway between 1 and the next half: to even (1).
    assert_eq!(f32_to_half(1.0 + 2.0f32.powi(-11)), 0x3c00);
    // 1 + 3 * 2^-11 is halfway between 0x3c01 and 0x3c02: to even.
    assert_eq!(f32_to_half(1.0 + 3.0 * 2.0f32.powi(-11)), 0x3c02);
    assert_eq!(f32_to_half(1.0 + 1.1 * 2.0f32.powi(-11)), 0x3c01);
    // Past the largest: infinity; NaN a NaN.
    assert_eq!(f32_to_half(1e6), 0x7c00);
    assert_eq!(f32_to_half(f32::INFINITY), 0x7c00);
    assert!(half_to_f32(f32_to_half(f32::NAN)).is_nan());
    assert_eq!(half_to_f32(0x7c00), f32::INFINITY);
    // Every finite half comes back as itself.
    for h in 0..=u16::MAX {
        let v = half_to_f32(h);
        if v.is_finite() && h != 0x8000 {
            assert_eq!(f32_to_half(v), h, "{h:#x} {v}");
        }
    }
}

#[test]
fn the_curve_is_srgbs_and_keeps_rising_past_white() {
    assert_eq!(srgb_encode(0.0), 0.0);
    assert_eq!(srgb_encode(-1.0), 0.0);
    assert_eq!(srgb_encode(f32::NAN), 0.0);
    assert!((srgb_encode(1.0) - 1.0).abs() < 1e-6);
    assert!((srgb_encode(0.002) - 0.02584).abs() < 1e-6);
    // Mid grey (18%) is about 46% encoded.
    assert!((srgb_encode(0.18) - 0.461_356).abs() < 1e-5);
    // Above white it goes on: 4.0 → 1.055 * 4^(1/2.4) - 0.055.
    let four = 1.055 * 4f64.powf(1.0 / 2.4) - 0.055;
    assert!((f64::from(srgb_encode(4.0)) - four).abs() < 1e-5);
    assert!(srgb_encode(4.0) > 1.7);
    let mut last = 0.0;
    for i in 1..2000 {
        let e = srgb_encode(i as f32 * 0.01);
        assert!(e > last, "rising at {i}");
        last = e;
    }
    // And the present pass's `srgb_linear` (deep.rs) undoes it past 1.
    for v in [0.5f64, 1.0, 2.0, 4.0, 16.0] {
        let e = f64::from(srgb_encode(v as f32));
        let back = ((e + 0.055) / 1.055).powf(2.4);
        assert!((back - v).abs() / v < 1e-5, "{v} -> {e} -> {back}");
    }
}

#[test]
fn the_float_formats_are_read_and_others_are_not() {
    let g = layout("gbrpf32le").unwrap();
    assert_eq!((g.bytes, g.planar, g.channels), (4, true, 3));
    assert_eq!(g.order, [Some(2), Some(0), Some(1), None]);
    let ga = layout("gbrapf16le").unwrap();
    assert_eq!((ga.bytes, ga.channels), (2, 4));
    assert_eq!(ga.order[3], Some(3));
    assert_eq!(
        layout("grayf32le").unwrap().order,
        [Some(0), Some(0), Some(0), None]
    );
    assert!(!layout("rgbaf16le").unwrap().planar);
    assert_eq!(layout("yaf16le").unwrap().channels, 2);
    for f in ["gbrpf32be", "rgba64le", "gbrp16le", "rgba", "", "gbrpf64le"] {
        assert!(layout(f).is_none(), "{f}");
    }
    assert!(is_linear("exr", "gbrapf32le"));
    assert!(!is_linear("tiff", "gbrpf32le"));
    assert!(!is_linear("exr", "rgb48le"));
}

/// Planar G, B, R(, A) floats of `px` (straight RGBA), as FFmpeg gives
/// them, alpha premultiplied as EXR stores it.
fn gbrap(px: &[[f32; 4]], alpha: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let planes: &[usize] = if alpha { &[1, 2, 0, 3] } else { &[1, 2, 0] };
    for &c in planes {
        for p in px {
            let v = if c == 3 || !alpha { p[c] } else { p[c] * p[3] };
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
    out
}

fn halves(out: &[u8]) -> Vec<f32> {
    out.as_chunks::<2>()
        .0
        .iter()
        .map(|b| half_to_f32(u16::from_le_bytes(*b)))
        .collect()
}

#[test]
fn above_white_is_kept_at_16_bits_and_clipped_at_8() {
    let px = [
        [0.0, 0.18, 1.0, 1.0],
        [4.0, 2.0, 0.5, 1.0],
        [-1.0, f32::NAN, f32::INFINITY, 1.0],
        [100.0, 1.0, 0.0, 1.0],
    ];
    let raw = gbrap(&px, false);
    let l = layout("gbrpf32le").unwrap();
    let mut out = Vec::new();
    convert(&raw, &l, (4, 1), (4, 1), ImageDepth::Float, &mut out);
    assert_eq!(out.len(), 4 * 8);
    let f = halves(&out);
    let near = |a: f32, b: f32| (a - b).abs() <= b.abs() * 1e-3 + 1e-4;
    for (i, p) in px.iter().enumerate() {
        for c in 0..3 {
            let want = srgb_encode(sane(p[c]).max(0.0));
            assert!(near(f[4 * i + c], want), "{i}.{c}: {} {want}", f[4 * i + c]);
        }
        assert_eq!(f[4 * i + 3], 1.0);
    }
    assert!(f[4] > 1.7, "4.0 stays above white: {}", f[4]);
    assert!(f[12] > 1.0 && f[12].is_finite());
    assert!(f[10].is_finite() && f[10] > 50.0, "infinity: the largest");
    convert(&raw, &l, (4, 1), (4, 1), ImageDepth::Eight, &mut out);
    assert_eq!(out.len(), 16);
    assert_eq!(&out[0..4], &[0, 118, 255, 255]);
    // Above white: white (clipped, not wrapped); negative and NaN black.
    assert_eq!(&out[4..8], &[255, 255, 188, 255]);
    assert_eq!(&out[8..12], &[0, 0, 255, 255]);
    assert_eq!(&out[12..16], &[255, 255, 0, 255]);
}

#[test]
fn premultiplied_alpha_is_divided_out() {
    let px = [
        [0.5, 4.0, 0.0, 0.5],
        [1.0, 1.0, 1.0, 0.25],
        [0.3, 0.3, 0.3, 0.0],
        [0.2, 0.2, 0.2, 1.0],
    ];
    let raw = gbrap(&px, true);
    let l = layout("gbrapf32le").unwrap();
    let mut out = Vec::new();
    convert(&raw, &l, (4, 1), (4, 1), ImageDepth::Float, &mut out);
    let f = halves(&out);
    assert!((f[0] - srgb_encode(0.5)).abs() < 1e-3);
    assert!((f[1] - srgb_encode(4.0)).abs() < 2e-3);
    assert!((f[3] - 0.5).abs() < 1e-3);
    assert!((f[4] - 1.0).abs() < 1e-3 && (f[7] - 0.25).abs() < 1e-3);
    assert_eq!(f[11], 0.0, "clear");
    convert(&raw, &l, (4, 1), (4, 1), ImageDepth::Eight, &mut out);
    assert_eq!(out[3], 128);
    assert_eq!(&out[4..8], &[255, 255, 255, 64]);
}

#[test]
fn a_picture_is_made_smaller_averaging_light() {
    // Never larger than the display wants, never larger than it is.
    assert_eq!(out_size((3840, 2160), (1920, 1080)), (1920, 1080));
    assert_eq!(out_size((3839, 2159), (1920, 1080)), (1920, 1080));
    assert_eq!(out_size((1000, 1000), (1920, 1080)), (1000, 1000));
    assert_eq!(out_size((100, 100), (0, 0)), (1, 1));
    // 2 x 2 of 0 and 4.0 light: 2.0 (light averaged, not its code).
    let px = [
        [0.0, 0.0, 0.0, 1.0],
        [4.0, 4.0, 4.0, 1.0],
        [4.0, 4.0, 4.0, 1.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let raw = gbrap(&px, false);
    let l = layout("gbrpf32le").unwrap();
    let mut out = Vec::new();
    convert(&raw, &l, (2, 2), (1, 1), ImageDepth::Float, &mut out);
    let f = halves(&out);
    assert_eq!(f.len(), 4);
    assert!((f[0] - srgb_encode(2.0)).abs() < 2e-3, "{}", f[0]);
    // Half floats in, as FFmpeg 9 may give them.
    let raw16: Vec<u8> = gbrap(&px, false)
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|b| f32_to_half(f32::from_le_bytes(*b)).to_le_bytes())
        .collect();
    let l16 = layout("gbrpf16le").unwrap();
    let mut out16 = Vec::new();
    convert(&raw16, &l16, (2, 2), (1, 1), ImageDepth::Float, &mut out16);
    assert_eq!(out16, out);
    // Too little data: black, not a panic.
    convert(&raw[..8], &l, (2, 2), (2, 2), ImageDepth::Eight, &mut out);
    assert_eq!(out, vec![0; 16]);
}

/// (Not a check: a measure, run by hand with `--ignored --nocapture`.) How
/// long one 1920 x 1080 frame of `gbrapf32le` takes to become half floats,
/// as an EXR sequence's reader does each frame.
#[test]
#[ignore]
fn time_a_1080p_frame() {
    let (w, h) = (1920u32, 1080u32);
    let l = layout("gbrapf32le").unwrap();
    let raw: Vec<u8> = (0..l.len((w, h)) / 4)
        .flat_map(|i| ((i % 977) as f32 * 0.01).to_le_bytes())
        .collect();
    let mut out = Vec::new();
    convert(&raw, &l, (w, h), (w, h), ImageDepth::Float, &mut out);
    let t0 = std::time::Instant::now();
    for _ in 0..10 {
        convert(&raw, &l, (w, h), (w, h), ImageDepth::Float, &mut out);
    }
    eprintln!("1080p frame: {:?} each", t0.elapsed() / 10);
}

/// A width that isn't a whole multiple: each pixel the average of the light
/// it covers, a partly covered pixel counted for its part; nothing at the
/// edges left out.
#[test]
fn a_picture_is_resampled_by_the_part_of_each_pixel_covered() {
    // 3 across to 2: the first is p0 + half p1, the second half p1 + p2.
    let px = [
        [3.0, 3.0, 3.0, 1.0],
        [1.5, 1.5, 1.5, 1.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let raw = gbrap(&px, false);
    let l = layout("gbrpf32le").unwrap();
    let mut out = Vec::new();
    convert(&raw, &l, (3, 1), (2, 1), ImageDepth::Float, &mut out);
    let f = halves(&out);
    let want = [(3.0 + 0.75) / 1.5, 0.75 / 1.5];
    for (i, v) in want.iter().enumerate() {
        assert!(
            (f[4 * i] - srgb_encode(*v)).abs() < 2e-3,
            "pixel {i}: {} for {}",
            f[4 * i],
            srgb_encode(*v)
        );
    }
    // A 3839-wide picture for a 1920-wide display: 1920 wide, the last
    // pixel from the last of the picture (a ramp of light).
    let (nw, w) = (3839u32, 1920u32);
    let ramp: Vec<[f32; 4]> = (0..nw)
        .map(|x| [x as f32 / 1000.0, 0.0, 0.0, 1.0])
        .collect();
    let raw = gbrap(&ramp, false);
    convert(&raw, &l, (nw, 1), (w, 1), ImageDepth::Float, &mut out);
    assert_eq!(out.len(), w as usize * 8);
    let f = halves(&out);
    let last = (nw as f32 - 1.0) / 1000.0;
    assert!(
        (f[4 * (w as usize - 1)] - srgb_encode(last)).abs() < 3e-3,
        "{} for {}",
        f[4 * (w as usize - 1)],
        srgb_encode(last)
    );
}

/// A faint alpha with colour (an additive glow, or rounding) divided out is
/// the largest half float, past white, never infinity (which would be read
/// as black); alpha 0 keeps its colour as stored (shown as nothing).
#[test]
fn a_faint_alpha_divided_out_is_bright_never_black() {
    let px: [[f32; 4]; 2] = [[1.0, 1.0, 1.0, 1e-30], [2.0, 2.0, 2.0, 0.0]];
    let mut raw = Vec::new();
    for c in [1usize, 2, 0, 3] {
        for p in &px {
            raw.extend_from_slice(&p[c].to_le_bytes());
        }
    }
    let l = layout("gbrapf32le").unwrap();
    let mut out = Vec::new();
    convert(&raw, &l, (2, 1), (2, 1), ImageDepth::Float, &mut out);
    let f = halves(&out);
    assert!(f[0] > 50.0 && f[0].is_finite(), "{}", f[0]);
    assert_eq!(f[7], 0.0);
    convert(&raw, &l, (2, 1), (2, 1), ImageDepth::Eight, &mut out);
    assert_eq!(out[0], 255);
}

/// More than 8K's worth of pixels is refused in words: it would be read
/// whole into memory.
#[test]
fn a_picture_too_big_is_refused_in_words() {
    assert!(too_big((7680, 4320)).is_none());
    assert!(too_big((4320, 7680)).is_none());
    assert!(too_big((1, 1)).is_none());
    let why = too_big((7681, 4320)).expect("refused");
    assert!(why.contains("7681 x 4320") && why.contains("8K"), "{why}");
    assert!(too_big((u32::MAX, u32::MAX)).is_some());
}
