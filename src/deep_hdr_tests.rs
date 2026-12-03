//! HDR output: the PQ and HLG curves against their published values, the
//! primaries' matrix, the surface choice and its fallback as pure functions,
//! and the present pass on a graphics card (lavapipe: an `Rgb10a2Unorm` and
//! an `Rgba16Float` texture stand for the HDR surface no window here
//! offers), every pixel within a code of the CPU reference.

use super::tests::{gpu, halves, read, target_of};
use super::*;
use crate::fx::VideoFx;
use crate::gpu::{DrawLayer, Geometry, LayerTexture, corner_pin};
use crate::show::{ColorAdjust, Fit, Kept, LayerTransform};
use wgpu::SurfaceColorSpace as Space;
use wgpu::TextureFormat as F;

fn near(got: f64, want: f64, tol: f64, what: &str) {
    assert!(
        (got - want).abs() <= tol,
        "{what}: {got} is not {want} (within {tol})"
    );
}

/// ST 2084's inverse EOTF at the values every PQ table gives (BT.2408,
/// BT.2100 annex): 0, 100, 203, 1000 and 10000 nits.
#[test]
fn pq_matches_its_published_values() {
    near(pq_encode(0.0), 0.0, 1e-6, "0 nits");
    near(pq_encode(100.0), 0.508_078, 5e-5, "100 nits");
    near(pq_encode(203.0), 0.580_690, 5e-5, "203 nits");
    near(pq_encode(1000.0), 0.751_827, 5e-5, "1000 nits");
    near(pq_encode(10000.0), 1.0, 1e-9, "10000 nits");
    // As 10-bit codes (full range): 100 nits is code 520, 203 is 594.
    assert_eq!((pq_encode(100.0) * 1023.0).round(), 520.0);
    assert_eq!((pq_encode(203.0) * 1023.0).round(), 594.0);
    // Rising all the way: no step back anywhere.
    let mut last = -1.0;
    for i in 0..=10000 {
        let v = pq_encode(f64::from(i));
        assert!(v > last, "{i} nits");
        last = v;
    }
}

/// BT.2100's HLG OETF: 0 → 0, 1/12 → 0.5 (where its two pieces meet, in
/// value and nearly in slope), 1 → 1; and BT.2408's SDR white, 75% of the
/// signal, is where `hlg_scale` puts 203 nits.
#[test]
fn hlg_matches_bt2100_and_bt2408() {
    near(hlg_oetf(0.0), 0.0, 0.0, "0");
    near(hlg_oetf(1.0 / 12.0), 0.5, 1e-12, "1/12");
    near(hlg_oetf(1.0 / 12.0 + 1e-9), 0.5, 1e-7, "just over 1/12");
    near(hlg_oetf(1.0), 1.0, 1e-6, "1");
    // Out of range is kept in it.
    near(hlg_oetf(2.0), hlg_oetf(1.0), 0.0, "over 1");
    near(hlg_oetf(-1.0), 0.0, 0.0, "below 0");
    near(hlg_oetf(f64::NAN), 0.0, 0.0, "no number");
    // BT.2100's inverse, at 75%: the scene light that is the reference white.
    let (a, b, c): (f64, f64, f64) = (0.178_832_77, 1.0 - 4.0 * 0.178_832_77, 0.559_910_73);
    let white = (((0.75 - c) / a).exp() + b) / 12.0;
    near(white, 0.2650, 5e-4, "75%'s scene light");
    near(
        hlg_scale(203.0),
        white,
        5e-4,
        "203 nits on a 1000-nit HLG monitor",
    );
    let sdr_white = encoded([1.0; 3], Encode::Hlg { white: 203.0 });
    for ch in sdr_white {
        near(ch, 0.75, 1e-3, "SDR white at 203 nits");
    }
    // The monitor's peak (1000 nits) is 100%.
    for ch in encoded([1.0; 3], Encode::Hlg { white: 1000.0 }) {
        near(ch, 1.0, 1e-6, "white at the peak");
    }
}

/// The sRGB curve and the BT.709 to BT.2020 matrix: white stays white (each
/// row sums to 1), BT.709's red is the matrix's first column, and SDR white
/// at 203 nits is PQ's 0.5807 on every channel.
#[test]
fn the_composite_is_made_linear_and_moved_to_bt2020_exactly() {
    near(srgb_linear(0.0), 0.0, 0.0, "black");
    near(srgb_linear(1.0), 1.0, 1e-12, "white");
    near(srgb_linear(0.5), 0.214_041, 1e-6, "half");
    near(srgb_linear(0.040_45), 0.040_45 / 12.92, 1e-12, "the knee");
    near(
        srgb_linear(0.040_45),
        ((0.040_45 + 0.055) / 1.055f64).powf(2.4),
        1e-6,
        "the knee, either side",
    );
    for (i, row) in BT709_TO_2020.iter().enumerate() {
        near(row.iter().sum(), 1.0, 1e-6, &format!("row {i}"));
    }
    let red = encoded([1.0, 0.0, 0.0], Encode::Pq { white: 10000.0 });
    for (i, ch) in red.iter().enumerate() {
        near(
            *ch,
            pq_encode(BT709_TO_2020[i][0] * 10000.0),
            1e-9,
            "709 red",
        );
    }
    // Its green in BT.2020 is 0.0691 of white, not 0.329 (a transposed
    // matrix would give that).
    assert!(red[1] < pq_encode(0.1 * 10000.0));
    for ch in encoded([1.0; 3], Encode::Pq { white: 203.0 }) {
        near(ch, 0.580_690, 1e-4, "SDR white at 203 nits");
    }
    for ch in encoded([0.0; 3], Encode::Pq { white: 203.0 }) {
        near(ch, 0.0, 1e-6, "black");
    }
    // SDR is left as it was (clamped, as the present pass always has).
    assert_eq!(encoded([0.25, 1.5, -1.0], Encode::Sdr), [0.25, 1.0, 0.0]);
}

/// What a surface offers of `format` in `spaces`.
fn cap(format: F, spaces: wgpu::SurfaceColorSpaces) -> wgpu::SurfaceFormatCapabilities {
    wgpu::SurfaceFormatCapabilities {
        format,
        color_spaces: spaces,
    }
}

/// The surface a window draws in, for each offered list: none, PQ only,
/// HLG only, both; a half-float PQ taken only where 10 bits isn't offered;
/// never HDR at 8 bits or for a newer NewQ's range; and what the Displays
/// page is told.
#[test]
fn the_surface_is_chosen_from_the_hdr_pairs_offered() {
    use wgpu::SurfaceColorSpaces as S;
    let first = F::Bgra8Unorm;
    let formats = [F::Bgra8Unorm, F::Bgra8UnormSrgb, F::Rgb10a2Unorm];
    let sdr = [cap(F::Bgra8Unorm, S::SRGB), cap(F::Rgb10a2Unorm, S::SRGB)];
    let pq = Surface {
        format: F::Rgb10a2Unorm,
        space: Space::Bt2100Pq,
    };
    let hlg = Surface {
        format: F::Rgb10a2Unorm,
        space: Space::Bt2100Hlg,
    };
    let choose =
        |hdr: &[Surface], p: Precision, r: DynamicRange| surface_choice(first, &formats, hdr, p, r);
    let shown = |caps: &[wgpu::SurfaceFormatCapabilities], p, r| {
        let hdr = hdr_offered(caps);
        let drawn = choose(&hdr, p, r);
        let offered = hdr_space(r).is_some_and(|s| hdr.iter().any(|h| h.space == s));
        (drawn, HdrShown::of(r, drawn, offered))
    };
    let p16 = Precision::Sixteen;
    // None offered (Xvfb, every SDR system): SDR, said.
    assert!(hdr_offered(&sdr).is_empty());
    assert!(hdr_offered(&[]).is_empty());
    for r in [DynamicRange::HdrPq, DynamicRange::HdrHlg] {
        assert_eq!(
            shown(&sdr, p16, r),
            (Surface::sdr(first), HdrShown::NotOffered)
        );
        // "To a 10-bit monitor": its 10-bit SDR, as without HDR.
        assert_eq!(
            shown(&sdr, Precision::SixteenTo10, r),
            (Surface::sdr(F::Rgb10a2Unorm), HdrShown::NotOffered)
        );
    }
    // PQ only.
    let pq_only = [
        cap(F::Bgra8Unorm, S::SRGB),
        cap(F::Rgb10a2Unorm, S::SRGB | S::BT2100_PQ),
    ];
    assert_eq!(hdr_offered(&pq_only), vec![pq]);
    assert_eq!(
        shown(&pq_only, p16, DynamicRange::HdrPq),
        (pq, HdrShown::Hdr(DynamicRange::HdrPq))
    );
    assert_eq!(
        shown(&pq_only, p16, DynamicRange::HdrHlg),
        (Surface::sdr(first), HdrShown::NotOffered)
    );
    // HLG only (a format offered only in HDR, so not in `formats`).
    let hlg_only = [
        cap(F::Bgra8Unorm, S::SRGB),
        cap(F::Rgb10a2Unorm, S::BT2100_HLG),
    ];
    assert_eq!(hdr_offered(&hlg_only), vec![hlg]);
    assert_eq!(
        shown(&hlg_only, p16, DynamicRange::HdrHlg),
        (hlg, HdrShown::Hdr(DynamicRange::HdrHlg))
    );
    assert_eq!(
        shown(&hlg_only, p16, DynamicRange::HdrPq),
        (Surface::sdr(first), HdrShown::NotOffered)
    );
    // Both, and half floats too: 10 bits first.
    let both = [
        cap(F::Bgra8Unorm, S::SRGB),
        cap(F::Rgba16Float, S::EXTENDED_SRGB_LINEAR | S::BT2100_PQ),
        cap(F::Rgb10a2Unorm, S::SRGB | S::BT2100_PQ | S::BT2100_HLG),
    ];
    let hdr = hdr_offered(&both);
    assert_eq!(hdr.len(), 3, "{hdr:?}");
    assert_eq!(choose(&hdr, p16, DynamicRange::HdrPq), pq);
    assert_eq!(choose(&hdr, p16, DynamicRange::HdrHlg), hlg);
    // Half floats in PQ where 10 bits isn't offered in it.
    let float_pq = [
        cap(F::Rgba16Float, S::BT2100_PQ),
        cap(F::Rgb10a2Unorm, S::SRGB),
    ];
    assert_eq!(
        shown(&float_pq, p16, DynamicRange::HdrPq).0,
        Surface {
            format: F::Rgba16Float,
            space: Space::Bt2100Pq
        }
    );
    // Never at 8 bits (the page greys it out; `Show::range_of` sends SDR),
    // never for SDR or a range this NewQ doesn't know.
    let newer = DynamicRange::Other(Kept::new(serde_json::json!("HdrDolbyVision")));
    for (p, r) in [
        (Precision::Eight, DynamicRange::HdrPq),
        (
            Precision::Other(Kept::new(serde_json::json!("ThirtyTwo"))),
            DynamicRange::HdrPq,
        ),
        (p16, DynamicRange::Sdr),
        (p16, newer),
    ] {
        assert_eq!(choose(&hdr, p, r), Surface::sdr(first), "{p:?} {r:?}");
    }
    assert_eq!(shown(&both, p16, newer).1, HdrShown::Sdr);
    assert_eq!(shown(&both, p16, DynamicRange::Sdr).1, HdrShown::Sdr);
    // The page's state crosses threads as a number and back.
    for s in [
        HdrShown::Sdr,
        HdrShown::Hdr(DynamicRange::HdrPq),
        HdrShown::Hdr(DynamicRange::HdrHlg),
        HdrShown::NotOffered,
        HdrShown::Refused,
    ] {
        assert_eq!(HdrShown::from_code(s.code()), s);
        assert_eq!(s.note().is_some(), s != HdrShown::Sdr);
    }
    assert!(
        HdrShown::NotOffered
            .note()
            .unwrap()
            .contains("offers no HDR output")
    );
}

/// An HDR pair that won't configure: SDR at once, asked for again once,
/// then given up for the window's life, the SDR 10-bit format untouched;
/// the present pass always encodes for the surface as configured.
#[test]
fn a_refused_hdr_surface_is_retried_then_falls_back_to_sdr() {
    use wgpu::SurfaceColorSpaces as S;
    let first_format = F::Bgra8Unorm;
    let first = Surface::sdr(first_format);
    let formats = vec![F::Bgra8Unorm, F::Rgb10a2Unorm];
    let caps = [
        cap(F::Bgra8Unorm, S::SRGB),
        cap(F::Rgb10a2Unorm, S::SRGB | S::BT2100_PQ),
    ];
    let offered = hdr_offered(&caps);
    let pq = offered[0];
    let p = Precision::SixteenTo10;
    let range = DynamicRange::HdrPq;
    assert_eq!(
        surface_choice(first_format, &formats, &offered, p, range),
        pq
    );
    // Taken: kept, and encoded for.
    let ok = after_configure(pq, first, true, 0, &offered);
    assert!(!ok.fall_back && ok.format == pq && ok.offered == offered);
    assert_eq!(
        Encode::of(ok.format.space, 203.0),
        Encode::Pq { white: 203.0 }
    );
    // Refused once: SDR now (encoded as SDR), PQ still asked for later.
    let once = after_configure(pq, first, false, 0, &offered);
    assert!(once.fall_back && once.failures == 1);
    assert_eq!(once.format, first);
    assert_eq!(Encode::of(once.format.space, 203.0), Encode::Sdr);
    assert_eq!(
        surface_choice(first_format, &formats, &once.offered, p, range),
        pq
    );
    assert_eq!(HdrShown::of(range, once.format, true), HdrShown::Refused);
    // Refused again: given up; the display is sent as 16-bit to a 10-bit
    // monitor was without HDR (its 10-bit SDR format is not struck off).
    let twice = after_configure(pq, first, false, once.failures, &once.offered);
    assert!(twice.fall_back && twice.failures == 2 && twice.offered.is_empty());
    let after = surface_choice(first_format, &formats, &twice.offered, p, range);
    assert_eq!(after, Surface::sdr(F::Rgb10a2Unorm));
    assert_eq!(HdrShown::of(range, after, true), HdrShown::Refused);
    assert_eq!(Encode::of(after.space, 203.0), Encode::Sdr);
    // Refused, then taken on the retry: kept.
    let retry = after_configure(pq, first, true, once.failures, &once.offered);
    assert!(!retry.fall_back && retry.format == pq);
    // The white level reaches the encoding within its range.
    assert_eq!(
        Encode::of(Space::Bt2100Hlg, f32::NAN),
        Encode::Hlg {
            white: crate::show::SDR_WHITE
        }
    );
    assert_eq!(
        Encode::of(Space::Bt2100Pq, 5.0),
        Encode::Pq {
            white: crate::show::SDR_WHITE_RANGE.0
        }
    );
}

/// The colours drawn: a grey ramp (all 256 codes) in the top rows, colour
/// patches (primaries, secondaries, skin, dark and near-white mixes) below.
fn hdr_scene() -> (u32, u32, Vec<u8>) {
    let (w, h) = (256u32, 16u32);
    let patches: [[u8; 3]; 16] = [
        [255, 0, 0],
        [0, 255, 0],
        [0, 0, 255],
        [255, 255, 0],
        [0, 255, 255],
        [255, 0, 255],
        [255, 255, 255],
        [0, 0, 0],
        [224, 172, 138],
        [30, 60, 90],
        [5, 3, 1],
        [250, 245, 240],
        [128, 128, 128],
        [255, 128, 64],
        [64, 255, 128],
        [12, 40, 200],
    ];
    let mut px = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let c = if y < 8 {
                [x as u8; 3]
            } else {
                patches[(x / 16) as usize]
            };
            px.extend_from_slice(&[c[0], c[1], c[2], 255]);
        }
    }
    (w, h, px)
}

/// The present pass into a 10-bit texture (standing for an HDR10 or HLG
/// surface) and a half-float one: every pixel of the ramp and the patches
/// is the CPU reference (`encoded` of the 16-bit picture read back), within
/// a 10-bit code, dithered as `dithered(.., 1023, 0)` says; the half-float
/// surface undithered, within a half float's rounding. Back to SDR, the same
/// window draws what a window that never sent HDR draws.
#[test]
fn the_present_pass_encodes_pq_and_hlg_as_the_cpu_reference() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter here; skipping the HDR present test");
        return;
    };
    let (w, h, px) = hdr_scene();
    let tex = LayerTexture::new_rgba(&gpu, w, h);
    tex.upload_rgba(&gpu.queue, &px);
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
            canvas: (w, h),
            warp: identity,
            pin: identity,
            mesh: None,
            slice: Geometry::WHOLE,
        },
    }];
    let blend = EdgeBlend::default();
    let draw = |kit: &mut WindowKit, format: F| {
        let t = target_of(&gpu, format, (w, h));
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
        (out, deep)
    };
    let ten = |out: &[u8], i: usize, ch: usize| {
        let word = u32::from_le_bytes([out[4 * i], out[4 * i + 1], out[4 * i + 2], out[4 * i + 3]]);
        (word >> (10 * ch)) & 0x3ff
    };
    let fresh = draw(&mut WindowKit::new(&gpu, TEN_BIT), TEN_BIT).0;
    let mut kit = WindowKit::new(&gpu, TEN_BIT);
    for encode in [
        Encode::Pq { white: 203.0 },
        Encode::Hlg { white: 203.0 },
        Encode::Pq { white: 1000.0 },
        Encode::Hlg { white: 80.0 },
    ] {
        kit.set_encode(encode);
        let (out, deep) = draw(&mut kit, TEN_BIT);
        let mut worst = 0.0f64;
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) as usize;
                let want = encoded([deep[4 * i], deep[4 * i + 1], deep[4 * i + 2]], encode);
                for (ch, e) in want.iter().enumerate() {
                    let got = f64::from(ten(&out, i, ch));
                    let exact = e * 1023.0;
                    worst = worst.max((got - exact).abs());
                    let dith = (f64::from(dithered(*e as f32, x, y, 1023.0, 0.0)) * 1023.0).round();
                    assert!(
                        (got - exact).abs() <= 1.0 && (got - dith).abs() <= 1.0,
                        "{encode:?} ({x}, {y}) channel {ch}: {got}, the reference {exact:.3} (dithered {dith})"
                    );
                }
            }
        }
        eprintln!("{encode:?}: worst {worst:.3} of a code");
        // The anchor: SDR white (patch 6) at its level.
        let white = ((h - 1) * w + 6 * 16) as usize;
        let level = match encode {
            Encode::Pq { white } => pq_encode(f64::from(white)),
            Encode::Hlg { white } => hlg_oetf(hlg_scale(f64::from(white))),
            Encode::Sdr => unreachable!(),
        };
        for ch in 0..3 {
            near(
                f64::from(ten(&out, white, ch)),
                level * 1023.0,
                1.0,
                &format!("{encode:?} white"),
            );
        }
    }
    // Back to SDR on the same window: what it drew before HDR, byte for byte.
    kit.set_encode(Encode::Sdr);
    assert!(draw(&mut kit, TEN_BIT).0 == fresh, "SDR after HDR");
    // A half-float surface: no dither, the reference within a half float.
    let mut kit = WindowKit::new(&gpu, F::Rgba16Float);
    let encode = Encode::Pq { white: 203.0 };
    kit.set_encode(encode);
    let (out, deep) = draw(&mut kit, F::Rgba16Float);
    let got = halves(&out);
    for i in 0..(w * h) as usize {
        let want = encoded([deep[4 * i], deep[4 * i + 1], deep[4 * i + 2]], encode);
        for (ch, e) in want.iter().enumerate() {
            near(
                f64::from(got[4 * i + ch]),
                *e,
                1e-3,
                &format!("half float pixel {i} channel {ch}"),
            );
        }
    }
}

/// A window's `Asking` over its life: PQ taken; later it stops configuring
/// (the system's HDR switched off): SDR at once, PQ asked for again after
/// the wait, refused again: given up, while the 10-bit SDR format of
/// "to a 10-bit monitor" is still asked for (counted apart); the 10-bit
/// format's own refusals leave HDR asked for; the first is never struck.
#[test]
fn a_window_that_worked_in_hdr_and_then_stopped_falls_back_to_sdr() {
    use std::time::{Duration, Instant};
    use wgpu::SurfaceColorSpaces as S;
    let caps = [
        cap(F::Bgra8Unorm, S::SRGB),
        cap(F::Rgb10a2Unorm, S::SRGB | S::BT2100_PQ),
    ];
    let mut a = Asking::new(F::Bgra8Unorm, vec![F::Bgra8Unorm, F::Rgb10a2Unorm], &caps);
    let (p, range) = (Precision::SixteenTo10, DynamicRange::HdrPq);
    let t0 = Instant::now();
    let later = |s: u64| t0 + Duration::from_secs(s);
    let pq = a.want(t0, p, range);
    assert_eq!(pq.space, Space::Bt2100Pq);
    // Configured: kept.
    assert_eq!(a.configured(pq, true, later(1)), None);
    assert_eq!(a.want(t0, p, range), pq);
    assert_eq!(a.shown(range, pq), HdrShown::Hdr(range));
    // Then it stops: SDR now, PQ asked for again after the wait.
    assert_eq!(
        a.configured(pq, false, later(1)),
        Some(FellBack {
            failures: 1,
            again: true
        })
    );
    assert_eq!(a.want(t0, p, range), a.first, "SDR while it waits");
    assert_eq!(a.shown(range, a.first), HdrShown::Refused);
    assert_eq!(a.want(later(2), p, range), pq, "asked for again");
    // Refused again: given up; 10-bit SDR still asked for.
    assert_eq!(
        a.configured(pq, false, later(3)),
        Some(FellBack {
            failures: 2,
            again: false
        })
    );
    let after = a.want(later(4), p, range);
    assert_eq!(after, Surface::sdr(F::Rgb10a2Unorm));
    assert_eq!(a.shown(range, after), HdrShown::Refused);
    // The first's own failures are `Ready`'s: nothing struck.
    assert_eq!(a.configured(a.first, false, later(5)), None);
    assert_eq!(a.want(later(6), p, range), after);

    // The 10-bit format refused twice leaves HDR asked for.
    let mut b = Asking::new(F::Bgra8Unorm, vec![F::Bgra8Unorm, F::Rgb10a2Unorm], &caps);
    let ten = Surface::sdr(F::Rgb10a2Unorm);
    assert_eq!(b.want(t0, p, DynamicRange::Sdr), ten);
    assert!(b.configured(ten, false, later(1)).is_some());
    assert!(b.configured(ten, false, later(2)).is_some_and(|f| !f.again));
    assert_eq!(b.want(later(3), p, DynamicRange::Sdr), b.first);
    assert_eq!(b.want(later(3), p, range), pq);
}
