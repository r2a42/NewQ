//! HDR output: the PQ and HLG curves against their published values, the
//! primaries' matrix, HLG placed display-referred, the monitor's HDR state
//! and the surface choice and its fallback as pure functions, and the
//! present pass on a graphics card (lavapipe: an `Rgb10a2Unorm` and an
//! `Rgba16Float` texture stand for the HDR surface no window here offers),
//! every pixel the CPU reference's dithered code. `gpu()` panics when
//! `NEWQ_REQUIRE_GPU` is set and there is none, so in CI these never skip.

use super::tests::{gpu, halves, read, target_of};
use super::*;
use crate::fx::VideoFx;
use crate::gpu::{DrawLayer, Geometry, LayerTexture, corner_pin};
use crate::show::{ColorAdjust, Fit, Kept, LayerTransform};
use std::time::{Duration, Instant};
use wgpu::SurfaceColorSpace as Space;
use wgpu::SurfaceColorSpaces as S;
use wgpu::TextureFormat as F;

fn near(got: f64, want: f64, tol: f64, what: &str) {
    assert!(
        (got - want).abs() <= tol,
        "{what}: {got} is not {want} (within {tol})"
    );
}

/// HLG's inverse OETF (BT.2100): signal to scene light.
fn hlg_scene_of(signal: f64) -> f64 {
    let (a, c) = (0.178_832_77, 0.559_910_73);
    let b = 1.0 - 4.0 * a;
    if signal <= 0.5 {
        signal * signal / 3.0
    } else {
        (((signal - c) / a).exp() + b) / 12.0
    }
}

/// What a 1000-nit HLG monitor (system gamma 1.2) shows for `signal`, in
/// nits: the inverse OETF, then BT.2100's OOTF.
fn hlg_monitor_nits(signal: [f64; 3]) -> [f64; 3] {
    let scene = signal.map(hlg_scene_of);
    let y: f64 = (0..3).map(|i| BT2020_LUMA[i] * scene[i]).sum();
    scene.map(|c| HLG_PEAK * y.powf(HLG_GAMMA - 1.0) * c)
}

/// PQ's EOTF: signal to nits.
fn pq_nits(signal: f64) -> f64 {
    let (m1, m2) = (2610.0 / 16384.0, 2523.0 / 4096.0 * 128.0);
    let (c1, c2, c3) = (
        3424.0 / 4096.0,
        2413.0 / 4096.0 * 32.0,
        2392.0 / 4096.0 * 32.0,
    );
    let p = signal.powf(1.0 / m2);
    PQ_PEAK * ((p - c1).max(0.0) / (c2 - c3 * p)).powf(1.0 / m1)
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
    // Rising all the way: no step back anywhere; and the EOTF undoes it.
    let mut last = -1.0;
    for i in 0..=10000 {
        let v = pq_encode(f64::from(i));
        assert!(v > last, "{i} nits");
        last = v;
    }
    near(pq_nits(pq_encode(43.0)), 43.0, 1e-6, "back to nits");
}

/// BT.2100's HLG OETF: 0 → 0, 1/12 → 0.5 (where its two pieces meet), 1 →
/// 1; and SDR white at 203 nits is BT.2408's 75% of the signal.
#[test]
fn hlg_matches_bt2100_and_bt2408() {
    near(hlg_oetf(0.0), 0.0, 0.0, "0");
    near(hlg_oetf(1.0 / 12.0), 0.5, 1e-12, "1/12");
    near(hlg_oetf(1.0 / 12.0 + 1e-9), 0.5, 1e-7, "just over 1/12");
    near(hlg_oetf(1.0), 1.0, 1e-6, "1");
    near(hlg_oetf(2.0), hlg_oetf(1.0), 0.0, "over 1");
    near(hlg_oetf(-1.0), 0.0, 0.0, "below 0");
    near(hlg_oetf(f64::NAN), 0.0, 0.0, "no number");
    near(hlg_scene_of(hlg_oetf(0.3)), 0.3, 1e-12, "the inverse");
    near(hlg_scene_of(0.75), 0.2650, 5e-4, "75%'s scene light");
    for ch in encoded([1.0; 3], Encode::Hlg { white: 203.0 }) {
        near(ch, 0.75, 1e-3, "SDR white at 203 nits");
    }
    // The monitor's peak (1000 nits) is 100%.
    for ch in encoded([1.0; 3], Encode::Hlg { white: 1000.0 }) {
        near(ch, 1.0, 1e-6, "white at the peak");
    }
    // Black, and the inverse OOTF's guard at no light.
    assert_eq!(encoded([0.0; 3], Encode::Hlg { white: 203.0 }), [0.0; 3]);
    assert_eq!(hlg_inverse_ootf([0.0; 3]), [0.0; 3]);
}

/// HLG is placed display-referred: what a 1000-nit HLG monitor shows of a
/// value (after its own OOTF) is what PQ sends for it, in nits, grey or
/// colour: sRGB 0.5 is 0.214 of 203 nits (43.45) in both, not the 31.9 a
/// scene-referred placing (white scaled, the OOTF's gamma on the greys)
/// would show.
#[test]
fn hlg_greys_and_colours_show_the_nits_pq_sends() {
    let grey = encoded([0.5; 3], Encode::Hlg { white: 203.0 });
    let shown = hlg_monitor_nits(grey);
    let want = srgb_linear(0.5) * 203.0;
    near(want, 43.45, 0.01, "mid grey in nits");
    for ch in shown {
        near(ch, want, 1e-6, "HLG mid grey on the monitor");
    }
    for ch in encoded([0.5; 3], Encode::Pq { white: 203.0 }) {
        near(pq_nits(ch), want, 1e-6, "PQ mid grey");
    }
    // Scene-referred (the first version) was darker: 203 · 0.214^1.2.
    assert!(203.0 * srgb_linear(0.5).powf(1.2) < want - 5.0);
    for rgb in [
        [224.0 / 255.0, 172.0 / 255.0, 138.0 / 255.0],
        [0.1, 0.6, 0.9],
        [1.0, 0.0, 0.0],
    ] {
        let hlg = hlg_monitor_nits(encoded(rgb, Encode::Hlg { white: 300.0 }));
        let pq = encoded(rgb, Encode::Pq { white: 300.0 }).map(pq_nits);
        for ch in 0..3 {
            near(
                hlg[ch],
                pq[ch],
                1e-6 * pq[ch].max(1.0),
                &format!("{rgb:?} {ch}"),
            );
        }
    }
}

/// The sRGB curve and the BT.709 to BT.2020 matrix: entries pinned to
/// BT.2087's four places, white stays white (each row sums to 1), BT.709's
/// red is the first column, and SDR white at 203 nits is PQ's 0.5807.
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
    near(BT709_TO_2020[0][0], 0.6274, 5e-5, "R from R");
    near(BT709_TO_2020[0][1], 0.3293, 5e-5, "R from G");
    near(BT709_TO_2020[1][0], 0.0691, 5e-5, "G from R");
    near(BT709_TO_2020[2][2], 0.8956, 5e-5, "B from B");
    for (i, row) in BT709_TO_2020.iter().enumerate() {
        near(row.iter().sum(), 1.0, 1e-6, &format!("row {i}"));
    }
    near(BT2020_LUMA.iter().sum(), 1.0, 1e-12, "BT.2020's luma");
    let red = encoded([1.0, 0.0, 0.0], Encode::Pq { white: 10000.0 });
    for (i, ch) in red.iter().enumerate() {
        near(
            *ch,
            pq_encode(BT709_TO_2020[i][0] * 10000.0),
            1e-9,
            "709 red",
        );
    }
    // Its green in BT.2020 is 0.0691 of white, not 0.329 (transposed).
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

fn want(range: DynamicRange, monitor: MonitorHdr) -> Hdr {
    Hdr {
        range,
        monitor,
        ..Hdr::default()
    }
}

/// Whether the monitor is in HDR, from what each system says: Windows'
/// colour space (a PQ swap chain offered whatever the monitor), a Mac's
/// EDR headroom (current, or potential: the current one stays 1 until a
/// window asks for EDR), nothing (Vulkan on Linux).
#[test]
fn the_monitors_hdr_is_read_from_what_its_system_says() {
    let windows = |hdr: bool| wgpu::DisplayHdrInfo {
        luminance: Some(wgpu::DisplayLuminance {
            max_nits: Some(270.0),
            ..Default::default()
        }),
        coarse: Some(wgpu::DisplayCoarseRange {
            high_dynamic_range: Some(hdr),
            gamut: None,
        }),
        ..Default::default()
    };
    assert_eq!(MonitorHdr::of(&windows(false)), MonitorHdr::Off);
    assert_eq!(MonitorHdr::of(&windows(true)), MonitorHdr::On);
    let mac = |current: f32, potential: Option<f32>| wgpu::DisplayHdrInfo {
        headroom: Some(wgpu::DisplayHeadroom {
            current: Some(current),
            potential,
            reference: None,
        }),
        coarse: Some(wgpu::DisplayCoarseRange {
            high_dynamic_range: current.is_finite().then_some(current > 1.0),
            gamut: None,
        }),
        ..Default::default()
    };
    assert_eq!(MonitorHdr::of(&mac(1.0, Some(1.0))), MonitorHdr::Off);
    assert_eq!(MonitorHdr::of(&mac(1.0, None)), MonitorHdr::Off);
    assert_eq!(MonitorHdr::of(&mac(1.0, Some(16.0))), MonitorHdr::On);
    assert_eq!(MonitorHdr::of(&mac(2.5, Some(16.0))), MonitorHdr::On);
    assert_eq!(MonitorHdr::of(&mac(f32::NAN, None)), MonitorHdr::Unknown);
    assert_eq!(
        MonitorHdr::of(&wgpu::DisplayHdrInfo::default()),
        MonitorHdr::Unknown
    );
}

/// The surface a window draws in, for each offered list (none, PQ only,
/// HLG only, both, half float only) and each monitor state: never HDR on a
/// monitor known to be out of HDR (Direct3D 12 and Metal offer PQ whatever
/// the monitor), nor at 8 bits, nor for a newer NewQ's range; and what the
/// Displays page is told.
#[test]
fn the_surface_is_chosen_from_the_pairs_offered_and_the_monitors_state() {
    use DynamicRange::{HdrHlg, HdrPq};
    use MonitorHdr::{Off, On, Unknown};
    let first = F::Bgra8Unorm;
    let formats = [F::Bgra8Unorm, F::Bgra8UnormSrgb, F::Rgb10a2Unorm];
    let pq = Surface {
        format: F::Rgb10a2Unorm,
        space: Space::Bt2100Pq,
    };
    let hlg = Surface {
        format: F::Rgb10a2Unorm,
        space: Space::Bt2100Hlg,
    };
    let shown = |caps: &[wgpu::SurfaceFormatCapabilities], p: Precision, w: Hdr| {
        let a = Asking::new(first, formats.to_vec(), caps);
        let drawn = a.want(Instant::now(), p, w);
        (drawn, a.shown(w, drawn))
    };
    let p16 = Precision::Sixteen;
    let sdr = [cap(F::Bgra8Unorm, S::SRGB), cap(F::Rgb10a2Unorm, S::SRGB)];
    assert!(hdr_offered(&sdr).is_empty() && hdr_offered(&[]).is_empty());
    for r in [HdrPq, HdrHlg] {
        for m in [Unknown, On] {
            assert_eq!(
                shown(&sdr, p16, want(r, m)),
                (Surface::sdr(first), HdrShown::NotOffered)
            );
            // "To a 10-bit monitor": its 10-bit SDR, as without HDR.
            assert_eq!(
                shown(&sdr, Precision::SixteenTo10, want(r, m)),
                (Surface::sdr(F::Rgb10a2Unorm), HdrShown::NotOffered)
            );
        }
    }
    // PQ only (every Windows machine): by the monitor's state.
    let pq_only = [
        cap(F::Bgra8Unorm, S::SRGB),
        cap(F::Rgb10a2Unorm, S::SRGB | S::BT2100_PQ),
    ];
    assert_eq!(hdr_offered(&pq_only), vec![pq]);
    assert_eq!(
        shown(&pq_only, p16, want(HdrPq, On)),
        (pq, HdrShown::Hdr(HdrPq))
    );
    assert_eq!(
        shown(&pq_only, p16, want(HdrPq, Unknown)),
        (pq, HdrShown::Unconfirmed(HdrPq))
    );
    assert_eq!(
        shown(&pq_only, p16, want(HdrPq, Off)),
        (Surface::sdr(first), HdrShown::MonitorSdr)
    );
    assert_eq!(
        shown(&pq_only, p16, want(HdrHlg, On)),
        (Surface::sdr(first), HdrShown::NotOffered)
    );
    // HLG only (a format offered only in HDR, so not in `formats`).
    let hlg_only = [
        cap(F::Bgra8Unorm, S::SRGB),
        cap(F::Rgb10a2Unorm, S::BT2100_HLG),
    ];
    assert_eq!(hdr_offered(&hlg_only), vec![hlg]);
    assert_eq!(
        shown(&hlg_only, p16, want(HdrHlg, On)),
        (hlg, HdrShown::Hdr(HdrHlg))
    );
    assert_eq!(
        shown(&hlg_only, p16, want(HdrPq, On)),
        (Surface::sdr(first), HdrShown::NotOffered)
    );
    // Both (every Mac), and half floats too: 10 bits first.
    let both = [
        cap(F::Bgra8Unorm, S::SRGB),
        cap(F::Rgba16Float, S::EXTENDED_SRGB_LINEAR | S::BT2100_PQ),
        cap(F::Rgb10a2Unorm, S::SRGB | S::BT2100_PQ | S::BT2100_HLG),
    ];
    assert_eq!(hdr_offered(&both).len(), 3);
    assert_eq!(shown(&both, p16, want(HdrPq, On)).0, pq);
    assert_eq!(shown(&both, p16, want(HdrHlg, On)).0, hlg);
    assert_eq!(
        shown(&both, p16, want(HdrHlg, Off)),
        (Surface::sdr(first), HdrShown::MonitorSdr)
    );
    let float_pq = [
        cap(F::Rgba16Float, S::BT2100_PQ),
        cap(F::Rgb10a2Unorm, S::SRGB),
    ];
    assert_eq!(
        shown(&float_pq, p16, want(HdrPq, On)).0,
        Surface {
            format: F::Rgba16Float,
            space: Space::Bt2100Pq
        }
    );
    // Never at 8 bits, never for SDR or a range this NewQ doesn't know.
    let newer = DynamicRange::Other(Kept::new(serde_json::json!("HdrDolbyVision")));
    for (p, r) in [
        (Precision::Eight, HdrPq),
        (
            Precision::Other(Kept::new(serde_json::json!("ThirtyTwo"))),
            HdrPq,
        ),
        (p16, DynamicRange::Sdr),
        (p16, newer),
    ] {
        let (drawn, _) = shown(&both, p, want(r, On));
        assert_eq!(drawn, Surface::sdr(first), "{p:?} {r:?}");
    }
    assert_eq!(shown(&both, p16, want(newer, On)).1, HdrShown::Sdr);
    // The page's state crosses threads as a number and back.
    for s in [
        HdrShown::Sdr,
        HdrShown::Hdr(HdrPq),
        HdrShown::Hdr(HdrHlg),
        HdrShown::Unconfirmed(HdrPq),
        HdrShown::Unconfirmed(HdrHlg),
        HdrShown::MonitorSdr,
        HdrShown::NotOffered,
        HdrShown::Refused,
    ] {
        assert_eq!(HdrShown::from_code(s.code()), s);
        assert_eq!(s.note().is_some(), s != HdrShown::Sdr);
    }
    assert_eq!(
        HdrShown::MonitorSdr.note(),
        Some("This monitor isn't in HDR mode; showing SDR.")
    );
    assert_eq!(
        HdrShown::Unconfirmed(HdrPq).note(),
        Some("Asked this computer for HDR (PQ); it can't say whether the monitor shows it.")
    );
    // Encoded for the surface as configured, the white within range.
    assert_eq!(Encode::of(Space::Auto, 203.0), Encode::Sdr);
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

/// A window's `Asking` over its life. PQ refused where SDR configures: SDR
/// at once, PQ asked for again after `RETRY_OTHER`. A frame presented in
/// PQ forgets the refusal, so one display rearrangement or projector
/// power-cycle a while later doesn't give it up; two refusals with no frame
/// between do, while 10-bit SDR stays asked for; choosing the range again,
/// or the window's offer read again, asks for it again. Whether to swap a
/// failing surface for the first: never the first, never a 10-bit SDR
/// surface that stopped (`Ready` retries it, as before HDR), an HDR pair
/// that stopped yes.
#[test]
fn a_refused_hdr_surface_is_retried_forgotten_once_presented_and_restored() {
    let caps = [
        cap(F::Bgra8Unorm, S::SRGB),
        cap(F::Rgb10a2Unorm, S::SRGB | S::BT2100_PQ),
    ];
    let mut a = Asking::new(F::Bgra8Unorm, vec![F::Bgra8Unorm, F::Rgb10a2Unorm], &caps);
    let (p, w) = (
        Precision::SixteenTo10,
        want(DynamicRange::HdrPq, MonitorHdr::On),
    );
    let t0 = Instant::now();
    let at = |s: u64| t0 + Duration::from_secs(s);
    let pq = a.want(t0, p, w);
    assert_eq!(pq.space, Space::Bt2100Pq);
    let ten = Surface::sdr(F::Rgb10a2Unorm);
    // When to swap for the first.
    assert!(!a.tries_first(a.first, false) && !a.tries_first(a.first, true));
    assert!(a.tries_first(pq, false) && a.tries_first(pq, true));
    assert!(
        a.tries_first(ten, false),
        "a 10-bit surface refused when asked for"
    );
    assert!(
        !a.tries_first(ten, true),
        "a 10-bit surface that stopped: Ready's"
    );
    // Refused, SDR configured: struck once, SDR until the wait is over.
    let retry = at(1) + RETRY_OTHER;
    assert!(RETRY_OTHER >= Duration::from_secs(2));
    assert_eq!(
        a.struck(pq, retry),
        FellBack {
            failures: 1,
            again: true
        }
    );
    assert_eq!(a.want(at(2), p, w), a.first, "SDR while it waits");
    assert_eq!(a.shown(w, a.first), HdrShown::Refused);
    assert_eq!(a.want(retry, p, w), pq, "asked for again");
    // It presents: the refusal is forgotten; refused again later, it is
    // asked for again once more (not given up).
    a.presented(pq);
    assert!(a.struck(pq, at(10)).again);
    // Refused again with no frame between: given up; 10-bit SDR kept.
    assert_eq!(
        a.struck(pq, at(20)),
        FellBack {
            failures: 2,
            again: false
        }
    );
    assert_eq!(a.want(at(30), p, w), ten);
    assert_eq!(a.shown(w, ten), HdrShown::Refused);
    // The range chosen again on the page: asked for again.
    a.restore(None);
    assert_eq!(a.want(at(30), p, w), pq);
    // Given up again, then the offer read again (the monitor's HDR changed).
    a.struck(pq, at(31));
    a.struck(pq, at(32));
    assert_eq!(a.want(at(40), p, w), ten);
    let hlg_now = [cap(F::Rgb10a2Unorm, S::SRGB | S::BT2100_HLG)];
    a.restore(Some((vec![F::Bgra8Unorm, F::Rgb10a2Unorm], &hlg_now)));
    assert_eq!(a.want(at(40), p, w), ten, "PQ no longer offered");
    assert_eq!(a.shown(w, ten), HdrShown::NotOffered);
    assert_eq!(
        a.want(at(40), p, want(DynamicRange::HdrHlg, MonitorHdr::On))
            .space,
        Space::Bt2100Hlg
    );
    // The 10-bit format refused twice when asked for leaves HDR asked for.
    let mut b = Asking::new(F::Bgra8Unorm, vec![F::Bgra8Unorm, F::Rgb10a2Unorm], &caps);
    let sdr = want(DynamicRange::Sdr, MonitorHdr::Unknown);
    assert_eq!(b.want(t0, p, sdr), ten);
    assert!(b.struck(ten, at(1)).again);
    assert!(!b.struck(ten, at(2)).again);
    assert_eq!(b.want(at(3), p, sdr), b.first);
    assert_eq!(b.want(at(3), p, w), pq);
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

/// The scene drawn into a texture of `format` by `kit` at 16 bits (with
/// `blend`): the surface's bytes and the 16-bit picture's values.
struct Drawn {
    out: Vec<u8>,
    deep: Vec<f32>,
}

fn draw_scene(gpu: &Gpu, kit: &mut WindowKit, format: F, blend: &EdgeBlend) -> Drawn {
    let (w, h, px) = hdr_scene();
    let tex = LayerTexture::new_rgba(gpu, w, h);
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
            mix: &crate::layer_mix::PLAIN,
        }],
        geometry: Geometry {
            canvas: (w, h),
            warp: identity,
            pin: identity,
            mesh: None,
            slice: Geometry::WHOLE,
        },
    }];
    let t = target_of(gpu, format, (w, h));
    let cmds = kit.draw(
        gpu,
        Slot::Window(0),
        &t.create_view(&Default::default()),
        &groups,
        blend,
        Precision::SixteenTo10,
    );
    let out = read(gpu, &t, cmds);
    let deep = halves(&read(gpu, &kit.deep_texture().unwrap(), Vec::new()));
    Drawn { out, deep }
}

/// Every pixel's channels of `d` (on a surface of `levels` with dead zone
/// `dead`, read by `code`) against the CPU reference `encoded` then the
/// dither: the dithered code exactly, except where the reference lies within
/// 0.01 of a code of a rounding edge (the card's float sums may land either
/// side), and there within one; such ties are few. Returns the worst
/// distance from the undithered reference, in codes.
fn check_codes(
    d: &Drawn,
    encode: Encode,
    (levels, dead): (f64, f32),
    code: impl Fn(&[u8], usize, usize) -> u32,
    what: &str,
) -> f64 {
    let (w, h, _) = hdr_scene();
    let (mut worst, mut ties, mut all) = (0.0f64, 0usize, 0usize);
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) as usize;
            let want = encoded(
                [d.deep[4 * i], d.deep[4 * i + 1], d.deep[4 * i + 2]],
                encode,
            );
            for (ch, e) in want.iter().enumerate() {
                let got = f64::from(code(&d.out, i, ch));
                let s = e * levels + f64::from(threshold(x, y, dead));
                let dith = s.floor().min(levels);
                let tie = (s - s.round()).abs() < 0.01;
                all += 1;
                ties += usize::from(tie);
                worst = worst.max((got - e * levels).abs());
                assert!(
                    got == dith || (tie && (got - dith).abs() <= 1.0),
                    "{what} {encode:?} ({x}, {y}) channel {ch}: {got}, the dithered reference {dith} (from {:.4})",
                    e * levels
                );
            }
        }
    }
    assert!(ties * 10 < all, "{what} {encode:?}: {ties} ties of {all}");
    worst
}

fn ten(out: &[u8], i: usize, ch: usize) -> u32 {
    let word = u32::from_le_bytes([out[4 * i], out[4 * i + 1], out[4 * i + 2], out[4 * i + 3]]);
    (word >> (10 * ch)) & 0x3ff
}

/// The present pass into a 10-bit texture (standing for an HDR10 or HLG
/// surface) and a half-float one: every pixel of the ramp and the patches
/// is the CPU reference (`encoded` of the 16-bit picture read back) dithered
/// at 10 bits with no dead zone, code for code (so a dither missing, or one
/// applied before the encoding, fails); SDR white at its level; the
/// half-float surface undithered, within a half float's rounding. Back to
/// SDR, the same window draws what a window that never sent HDR draws.
#[test]
fn the_present_pass_encodes_pq_and_hlg_as_the_cpu_reference() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter here (NEWQ_REQUIRE_GPU unset); skipping");
        return;
    };
    let blend = EdgeBlend::default();
    let fresh = draw_scene(&gpu, &mut WindowKit::new(&gpu, TEN_BIT), TEN_BIT, &blend).out;
    let mut kit = WindowKit::new(&gpu, TEN_BIT);
    let (w, h, _) = hdr_scene();
    for encode in [
        Encode::Pq { white: 203.0 },
        Encode::Hlg { white: 203.0 },
        Encode::Pq { white: 1000.0 },
        Encode::Hlg { white: 80.0 },
    ] {
        kit.set_encode(encode);
        let d = draw_scene(&gpu, &mut kit, TEN_BIT, &blend);
        let worst = check_codes(&d, encode, (1023.0, 0.0), ten, "10-bit");
        eprintln!("{encode:?}: worst {worst:.3} of a code from the undithered reference");
        // The anchor: SDR white (patch 6) at its level.
        let white = ((h - 1) * w + 6 * 16) as usize;
        let level = match encode {
            Encode::Pq { white } => pq_encode(f64::from(white)),
            Encode::Hlg { .. } => encoded([1.0; 3], encode)[0],
            Encode::Sdr => unreachable!(),
        };
        for ch in 0..3 {
            near(
                f64::from(ten(&d.out, white, ch)),
                level * 1023.0,
                1.0,
                &format!("{encode:?} white"),
            );
        }
    }
    // Back to SDR on the same window: what it drew before HDR, byte for byte.
    kit.set_encode(Encode::Sdr);
    assert!(
        draw_scene(&gpu, &mut kit, TEN_BIT, &blend).out == fresh,
        "SDR after HDR"
    );
    // A half-float surface: no dither, the reference within a half float.
    let mut kit = WindowKit::new(&gpu, F::Rgba16Float);
    let encode = Encode::Pq { white: 203.0 };
    kit.set_encode(encode);
    let d = draw_scene(&gpu, &mut kit, F::Rgba16Float, &blend);
    let got = halves(&d.out);
    for i in 0..(w * h) as usize {
        let want = encoded(
            [d.deep[4 * i], d.deep[4 * i + 1], d.deep[4 * i + 2]],
            encode,
        );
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

/// The SDR path of the present pass (mode 0) after the change: on an 8-bit
/// surface (dead zone `DEAD`) and a 10-bit one (none), with a fade giving
/// fractions of a level everywhere, every pixel is `dithered` of the 16-bit
/// picture, the reference the 16-bit SDR path has always been held to,
/// whether the window never sent HDR or went to PQ and back.
#[test]
fn the_sdr_present_pass_leaves_values_alone() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter here (NEWQ_REQUIRE_GPU unset); skipping");
        return;
    };
    let blend = EdgeBlend {
        left: 0.5,
        gamma: 1.0,
        ..EdgeBlend::default()
    };
    let eight = |out: &[u8], i: usize, ch: usize| u32::from(out[4 * i + ch]);
    for (format, levels, dead, code) in [
        (
            F::Rgba8Unorm,
            255.0,
            DEAD,
            &eight as &dyn Fn(&[u8], usize, usize) -> u32,
        ),
        (TEN_BIT, 1023.0, 0.0, &ten),
    ] {
        let mut kit = WindowKit::new(&gpu, format);
        let d = draw_scene(&gpu, &mut kit, format, &blend);
        check_codes(&d, Encode::Sdr, (levels, dead), code, "never HDR");
        kit.set_encode(Encode::Pq { white: 203.0 });
        let _ = draw_scene(&gpu, &mut kit, format, &blend);
        kit.set_encode(Encode::Sdr);
        let back = draw_scene(&gpu, &mut kit, format, &blend);
        check_codes(&back, Encode::Sdr, (levels, dead), code, "after PQ");
        assert!(back.out == d.out, "{format:?}: the same bytes after PQ");
    }
}
