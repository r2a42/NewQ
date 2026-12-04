//! The brightness and colour match by simulation (`sim.rs`): projectors of
//! different brightness, falloff and white point, a colour camera with a
//! gamma and noise; the real capture order, decode, readings and solve; and
//! the result measured through what ships (`blend::drawn_rgb`, as the
//! compositor draws it) against the rig's own light on the surface
//! (`Rig::wall_light`), not through the camera.

use super::Frame;
use super::capture::Capture;
use super::decode::{Captures, Decoded, Settings, decode};
use super::fit::Homography;
use super::light::{self, Choice, Colour, LightSolved, delta_e, luminance};
use super::patterns::{Pattern, light_sequence, sequence};
use super::sim::{Photometry, Rig};
use super::solve::{CanvasChoice, Solved};
use super::tests::{SimCamera, SimDisplays, solve_all, three, two};
use crate::show::EdgeBlend;
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Projectors unlike each other: brightness, falloff, white point.
fn photometry() -> Vec<Photometry> {
    vec![
        Photometry {
            brightness: 1.0,
            falloff: 0.25,
            primaries: [[0.95, 0.08, 0.02], [0.04, 1.0, 0.06], [0.01, 0.05, 1.05]],
            gamma: 2.2,
        },
        Photometry {
            brightness: 0.7,
            falloff: 0.35,
            primaries: [[0.85, 0.06, 0.03], [0.06, 0.95, 0.10], [0.02, 0.08, 1.2]],
            gamma: 2.2,
        },
        Photometry {
            brightness: 0.85,
            falloff: 0.3,
            primaries: [[1.05, 0.10, 0.02], [0.03, 1.02, 0.05], [0.0, 0.04, 0.85]],
            gamma: 2.2,
        },
    ]
}

/// A rig for the match: a colour camera with no lens falloff of its own
/// (which it couldn't tell from the wall's: `camera_vignetting_is_taken_as_the_walls`).
fn coloured(mut rig: Rig) -> Rig {
    rig.colour = true;
    rig.vignetting = 0.0;
    rig.exposure = 0.7;
    rig.photometry = photometry();
    rig
}

/// Every projector's patterns and flat fields through the rig, in the
/// order the sequencer shows them (`Capture::with_light`), the frames
/// numbered as they go.
fn capture(rig: &Rig) -> Vec<Captures> {
    let n = rig.projectors.len();
    let sizes: Vec<(u32, u32)> = rig.projectors.iter().map(|p| p.size).collect();
    let mut todo: Vec<(usize, Pattern)> = Vec::new();
    for (d, size) in sizes.iter().enumerate() {
        todo.extend(sequence(*size).into_iter().map(|p| (d, p)));
        todo.extend(
            light_sequence()
                .into_iter()
                .filter(|p| !(d == 0 && n > 1 && *p == Pattern::Again))
                .map(|p| (d, p)),
        );
    }
    if n > 1 {
        todo.push((0, Pattern::Again));
    }
    let mut out = vec![Captures::default(); n];
    for (frame, (d, p)) in todo.into_iter().enumerate() {
        let mut shown = vec![None; n];
        shown[d] = Some(p);
        let f = rig.render(&shown, frame as u64 + 1);
        let f = match p {
            Pattern::Stripes { .. } => f.grey(),
            _ => f,
        };
        out[d].frames.insert(p, f);
    }
    out
}

/// Decoded, with the flat fields read (as the app's decode thread does).
fn decode_all(rig: &Rig, captures: &[Captures]) -> Vec<Decoded> {
    captures
        .iter()
        .enumerate()
        .map(|(k, c)| {
            let mut d = decode(c, rig.projectors[k].size, &Settings::default());
            d.light = light::read(c, &d.lit);
            d
        })
        .collect()
}

fn solved(rig: &Rig) -> (Solved, LightSolved) {
    let decoded = decode_all(rig, &capture(rig));
    let solved = solve_all(&decoded, CanvasChoice::Largest).expect("solved");
    let light = solved
        .light
        .clone()
        .expect("the flat fields were read")
        .expect("the match is trusted");
    eprintln!("{}\n{}", solved.words.join("\n"), light.words.join("\n"));
    (solved, light)
}

/// Each display's blend as Apply writes it for `choice` (its blend map, and
/// its match), by projector.
fn blends(rig: &Rig, s: &Solved, l: &LightSolved, choice: Option<&Choice>) -> Vec<EdgeBlend> {
    (0..rig.projectors.len())
        .map(|k| {
            let p = s.projectors.iter().find(|p| p.index == k).expect("solved");
            let lp = l.projectors.iter().find(|p| p.index == k).expect("matched");
            EdgeBlend {
                gamma: 2.2,
                map: Some(Arc::new(p.blend.clone())),
                light: choice.and_then(|c| l.light_match(lp, c)).map(Arc::new),
                ..EdgeBlend::default()
            }
        })
        .collect()
}

/// The surface's light where the canvas is (a grid of points a little in
/// from its edges), every projector drawing `signal` through its blend.
fn wall(rig: &Rig, s: &Solved, blends: &[EdgeBlend], signal: [f32; 3]) -> Vec<[f64; 3]> {
    let canvas = Homography::from_unit_square(&s.canvas).unwrap();
    let mut out = Vec::new();
    for j in 0..24 {
        for i in 0..40 {
            let q = [0.02 + 0.96 * i as f64 / 39.0, 0.02 + 0.96 * j as f64 / 23.0];
            let c = canvas.apply(q);
            out.push(rig.wall_light(c, &|k, u, v| {
                crate::blend::drawn_rgb(&blends[k], u as f32, v as f32, signal).map(|v| v as f64)
            }));
        }
    }
    out
}

/// The dimmest white as a share of the brightest.
fn evenness(light: &[[f64; 3]]) -> f64 {
    let ys: Vec<f64> = light.iter().map(|v| luminance(*v)).collect();
    let lo = ys.iter().cloned().fold(f64::MAX, f64::min);
    let hi = ys.iter().cloned().fold(0.0, f64::max);
    lo / hi
}

/// The largest colour difference between two projectors' `signal` (each
/// where it is alone: the middle of its picture), at equal brightness.
fn colour_spread(rig: &Rig, blends: &[EdgeBlend], signal: [f32; 3]) -> f64 {
    let colours: Vec<[f64; 3]> = (0..rig.projectors.len())
        .map(|k| {
            let (w, h) = rig.projectors[k].size;
            let c = rig.to_camera(k, [w as f64 / 2.0, h as f64 / 2.0]);
            rig.wall_light(c, &|j, u, v| {
                if j == k {
                    crate::blend::drawn_rgb(&blends[j], u as f32, v as f32, signal)
                        .map(|v| v as f64)
                } else {
                    [0.0; 3]
                }
            })
        })
        .collect();
    let mean = colours
        .iter()
        .fold([0.0; 3], |a, c| {
            let y = luminance(*c);
            [a[0] + c[0] / y, a[1] + c[1] / y, a[2] + c[2] / y]
        })
        .map(|v| v / colours.len() as f64);
    let mut worst = 0.0f64;
    for a in &colours {
        for b in &colours {
            worst = worst.max(delta_e(*a, *b, mean));
        }
    }
    worst
}

/// The camera's response is measured from the stripes (stripe + inverse =
/// white + black in light), whatever the camera's gamma, to within 0.05.
#[test]
fn the_cameras_response_is_measured_from_the_stripes() {
    for gamma in [1.8, 2.2, 2.6] {
        let mut rig = coloured(two((640, 360), (480, 270), 0.02));
        rig.camera_gamma = gamma;
        let (_, l) = solved(&rig);
        assert!(
            (l.response.gamma - gamma).abs() <= 0.05,
            "camera gamma {gamma}: measured {:?}",
            l.response
        );
        assert!(l.response.misfit < 0.03, "{:?}", l.response);
    }
}

/// The camera's response is fitted once, as each projector's frames are
/// read (on the decode thread), and a solve again (*Use these corners*)
/// uses that fit instead of fitting again.
#[test]
fn the_cameras_response_is_fitted_once_when_read() {
    let rig = coloured(two((640, 360), (480, 270), 0.02));
    let mut decoded = decode_all(&rig, &capture(&rig));
    for d in &decoded {
        let r = d
            .light
            .as_ref()
            .unwrap()
            .response
            .expect("fitted when read");
        assert!((r.gamma - 2.2).abs() <= 0.05, "{r:?}");
    }
    // Change the kept fit: a solve again uses it as it is.
    for d in &mut decoded {
        let r = d.light.as_mut().unwrap().response.as_mut().unwrap();
        r.gamma = 2.0;
    }
    let s = solve_all(&decoded, CanvasChoice::Largest).expect("solved");
    let l = s.light.expect("read").expect("trusted");
    assert!((l.response.gamma - 2.0).abs() < 1e-9, "{:?}", l.response);
}

/// Three projectors of different brightness, falloff and white point: at
/// Match 100% with per-channel gains the wall's dimmest white is within 10%
/// of its brightest (it was under 60%; 0.93 when written) and the whites
/// are within ΔE 2 of each other (they were more than 5 apart; 0.14 when
/// written); no gain is above 1; the solve's own figures agree with the
/// truth (before within 5%, after within 10%).
#[test]
fn the_match_evens_the_wall_and_matches_the_whites() {
    let rig = coloured(three((640, 360), (480, 270), 0.02));
    let (s, l) = solved(&rig);
    let plain = blends(&rig, &s, &l, None);
    let choice = Choice::default();
    let matched = blends(&rig, &s, &l, Some(&choice));
    let before = evenness(&wall(&rig, &s, &plain, [1.0; 3]));
    let after = evenness(&wall(&rig, &s, &matched, [1.0; 3]));
    let (de_before, de_after) = (
        colour_spread(&rig, &plain, [1.0; 3]),
        colour_spread(&rig, &matched, [1.0; 3]),
    );
    let predicted = l.evenness(&choice);
    eprintln!(
        "evenness {before:.3} -> {after:.3} (predicted {predicted:?}); white ΔE {de_before:.2} \
         -> {de_after:.2} (predicted {:?})",
        l.delta_e
    );
    assert!(before < 0.6, "the rig should start uneven: {before}");
    assert!(after >= 0.9, "the wall after: {after}");
    assert!(
        de_before > 5.0,
        "the rig's whites should differ: {de_before}"
    );
    assert!(de_after <= 2.0, "the whites after: {de_after}");
    // The prediction knows only the cells it read (at full match it is even
    // by making); the truth's worst is in the canvas's last cells, carried
    // on from inside: within 10% of it.
    assert!(
        (predicted.after - after).abs() <= 0.1,
        "{predicted:?} against {after}"
    );
    assert!(
        (predicted.before - before).abs() <= 0.05,
        "{predicted:?} against {before}"
    );
    // A mid grey is as even (the gains are in light, as the projectors'
    // gamma is the blend's).
    let grey = evenness(&wall(&rig, &s, &matched, [0.5; 3]));
    assert!(grey >= 0.9, "a mid grey after: {grey}");
    // Nothing above 1.
    for p in &l.projectors {
        for r in p.ratio.iter().flatten() {
            assert!(*r <= 1.0 && *r > 0.0, "{}: {r}", p.index);
        }
        assert!(p.channels.iter().all(|c| *c <= 1.0 && *c > 0.0));
        assert!(p.channels.contains(&1.0), "{:?}", p.channels);
    }
}

/// With the matrix the primaries match too: each projector's red, green and
/// blue within ΔE 3 of the others' (they were far apart), the whites within
/// 2; no output channel can go past 1 (every row's terms add to at most 1).
#[test]
fn the_matrix_matches_the_primaries_too() {
    let rig = coloured(three((640, 360), (480, 270), 0.02));
    let (s, l) = solved(&rig);
    assert!(l.has_matrix(), "{:?}", l.words);
    let plain = blends(&rig, &s, &l, None);
    let choice = Choice {
        match_pct: 100.0,
        colour: Colour::Matrix,
    };
    let matched = blends(&rig, &s, &l, Some(&choice));
    for p in &l.projectors {
        let m = p.matrix.expect("a matrix");
        for r in 0..3 {
            let sum: f32 = (0..3).map(|c| m[r * 3 + c].max(0.0)).sum();
            assert!(sum <= 1.0 + 1e-5, "{}: row {r} adds to {sum}", p.index);
        }
    }
    for (what, signal) in [
        ("white", [1.0f32, 1.0, 1.0]),
        ("red", [1.0, 0.0, 0.0]),
        ("green", [0.0, 1.0, 0.0]),
        ("blue", [0.0, 0.0, 1.0]),
    ] {
        let (b, a) = (
            colour_spread(&rig, &plain, signal),
            colour_spread(&rig, &matched, signal),
        );
        eprintln!("{what}: ΔE {b:.2} -> {a:.2}");
        let most = if what == "white" { 2.0 } else { 3.0 };
        assert!(a <= most, "{what} after: ΔE {a}");
        assert!(a < b, "{what}: {b} -> {a}");
    }
    let after = evenness(&wall(&rig, &s, &matched, [1.0; 3]));
    assert!(after >= 0.9, "the wall with the matrix: {after}");
}

/// Match 0% leaves brightness alone (no gain map; brightness only: no match
/// at all), and halfway is between: the gains are the full match's raised
/// to the half, so the wall is evener than before and brighter than at 100%.
#[test]
fn match_zero_leaves_brightness_alone() {
    let rig = coloured(two((640, 360), (480, 270), 0.02));
    let (s, l) = solved(&rig);
    for p in &l.projectors {
        let none = Choice {
            match_pct: 0.0,
            colour: Colour::Off,
        };
        assert!(l.light_match(p, &none).is_none(), "{}", p.index);
        let colour_only = l
            .light_match(
                p,
                &Choice {
                    match_pct: 0.0,
                    colour: Colour::Channels,
                },
            )
            .expect("its colour");
        assert!(colour_only.gains().is_none());
    }
    let wall_at = |pct: f32| {
        let c = Choice {
            match_pct: pct,
            colour: Colour::Off,
        };
        let w = wall(&rig, &s, &blends(&rig, &s, &l, Some(&c)), [1.0; 3]);
        let top = w.iter().map(|v| luminance(*v)).fold(0.0, f64::max);
        (evenness(&w), top)
    };
    let (e0, top0) = wall_at(0.0);
    let (e50, top50) = wall_at(50.0);
    let (e100, top100) = wall_at(100.0);
    let plain = wall(&rig, &s, &blends(&rig, &s, &l, None), [1.0; 3]);
    assert!((e0 - evenness(&plain)).abs() < 1e-9);
    eprintln!(
        "evenness {e0:.3} / {e50:.3} / {e100:.3}, brightest {top0:.3} / {top50:.3} / {top100:.3}"
    );
    assert!(e0 < e50 && e50 < e100, "{e0} {e50} {e100}");
    assert!(top0 > top50 && top50 > top100, "{top0} {top50} {top100}");
    // The predicted figures follow the same way.
    let pred = |pct| {
        l.evenness(&Choice {
            match_pct: pct,
            colour: Colour::Off,
        })
    };
    assert!(pred(0.0).after < pred(50.0).after && pred(50.0).after < pred(100.0).after);
    assert!((pred(0.0).after - pred(0.0).before).abs() < 1e-9);
}

/// An exposure that moves part way through (an automatic exposure) is
/// caught and refused in words; so is one that follows the picture (the
/// coarse stripes read brighter than white); so is white at the top of the
/// camera's range.
#[test]
fn an_exposure_that_moves_is_refused_in_words() {
    let base = coloured(two((640, 360), (480, 270), 0.02));
    let frames = sequence(base.projectors[0].size).len() as u64;
    // Brighter by 8% from the second projector on.
    let mut moved = base.clone();
    moved.exposure_change = Some((frames + 6, 1.08));
    let decoded = decode_all(&moved, &capture(&moved));
    let s = solve_all(&decoded, CanvasChoice::Largest).expect("the geometry still solves");
    let e = s.light.expect("read").expect_err("refused");
    assert!(
        e.contains("exposure changed") && e.contains("brighter"),
        "{e}"
    );
    // Following the picture: brighter from the first stripes to the end of
    // the first projector's sequence, then back.
    let mut follows = base.clone();
    follows.exposure_change = Some((3, 1.1));
    let mut caps = capture(&follows);
    // (Its white again and the second projector as at the start.)
    let calm = capture(&base);
    caps[1] = calm[1].clone();
    for p in light_sequence() {
        if let Some(f) = calm[0].frames.get(&p) {
            caps[0].frames.insert(p, f.clone());
        }
    }
    let decoded = decode_all(&follows, &caps);
    let s = solve_all(&decoded, CanvasChoice::Largest).expect("the geometry still solves");
    let e = s.light.expect("read").expect_err("refused");
    assert!(e.contains("followed the picture"), "{e}");
    // Too bright for the camera.
    let mut bright = base.clone();
    bright.exposure = 1.6;
    let decoded = decode_all(&bright, &capture(&bright));
    let s = solve_all(&decoded, CanvasChoice::Largest).expect("the geometry still solves");
    let e = s.light.expect("read").expect_err("refused");
    assert!(e.contains("top of the camera's range"), "{e}");
    // A steady one isn't refused.
    let decoded = decode_all(&base, &capture(&base));
    let s = solve_all(&decoded, CanvasChoice::Largest).unwrap();
    assert!(s.light.expect("read").is_ok());
}

/// A projector whose corners are far dimmer than the rest of the surface:
/// matching everything down to them is said in words, naming it.
#[test]
fn a_dimmest_part_far_below_the_rest_is_said() {
    let mut rig = coloured(two((640, 360), (480, 270), 0.02));
    rig.photometry[1].falloff = 0.9;
    let (_, l) = solved(&rig);
    let w = l.warning.clone().expect("said");
    assert!(w.contains("Display 2") && w.contains("dimmest"), "{w}");
    // The usual rig isn't.
    let (_, l) = solved(&coloured(two((640, 360), (480, 270), 0.02)));
    assert!(l.warning.is_none(), "{:?}", l.warning);
}

/// A colour camera that barely tells colours apart (its saturation turned
/// right down: every primary nearly the same colour to it) matches
/// brightness only and says so, instead of arbitrary channel gains.
#[test]
fn a_camera_that_hardly_sees_colour_matches_brightness_only() {
    let mut rig = coloured(two((640, 360), (480, 270), 0.02));
    for p in &mut rig.photometry {
        // What the camera sees of each primary: a third of each channel,
        // and a hint of its own (two projectors a little unlike).
        let hint = 0.02 + 0.01 * p.brightness;
        p.primaries = [
            [0.33 + hint, 0.33, 0.33],
            [0.33, 0.33 + hint, 0.33],
            [0.33, 0.33, 0.33 + 0.5 * hint],
        ];
    }
    let (_, l) = solved(&rig);
    assert!(!l.colour && !l.has_matrix(), "{:?}", l.words);
    assert!(
        l.words
            .iter()
            .any(|w| w.contains("doesn't see colour well enough")),
        "{:?}",
        l.words
    );
    assert!(
        !l.words.iter().any(|w| w.contains("can't reach")),
        "{:?}",
        l.words
    );
    for p in &l.projectors {
        let m = l.light_match(p, &Choice::default()).expect("a gain map");
        assert_eq!(m.channels(), [1.0; 3]);
    }
    // The usual camera sees colour.
    let (_, l) = solved(&coloured(two((640, 360), (480, 270), 0.02)));
    assert!(l.colour);
}

/// A grey camera matches brightness only, and says so.
#[test]
fn a_grey_camera_matches_brightness_only() {
    let mut rig = coloured(two((640, 360), (480, 270), 0.02));
    rig.colour = false;
    let (s, l) = solved(&rig);
    assert!(!l.colour && !l.has_matrix());
    assert!(l.words.iter().any(|w| w.contains("grey pictures")));
    let choice = Choice::default();
    for p in &l.projectors {
        let m = l.light_match(p, &choice).expect("a gain map");
        assert_eq!(m.channels(), [1.0; 3]);
        assert!(m.matrix().is_none() && m.gains().is_some());
    }
    let after = evenness(&wall(
        &rig,
        &s,
        &blends(&rig, &s, &l, Some(&choice)),
        [1.0; 3],
    ));
    assert!(after >= 0.9, "{after}");
}

/// The camera's own lens falloff can't be told from the wall's: it is
/// taken as the wall's (documented), so a camera darker at its corners
/// leaves the wall brighter there: the result is measurably less even than
/// with a camera without falloff. This pins what the README says.
#[test]
fn camera_vignetting_is_taken_as_the_walls() {
    let plain = coloured(two((640, 360), (480, 270), 0.02));
    let even = |rig: &Rig| {
        let (s, l) = solved(rig);
        let matched = blends(rig, &s, &l, Some(&Choice::default()));
        evenness(&wall(rig, &s, &matched, [1.0; 3]))
    };
    let without = even(&plain);
    let mut vignetting = plain.clone();
    vignetting.vignetting = 0.2;
    let with = even(&vignetting);
    eprintln!("evenness after: {without:.3} with a plain camera, {with:.3} with a vignetting one");
    // Worse by the camera's own falloff over the canvas (its corners are
    // well inside the frame's: 0.947 to 0.900 when written), but not wildly.
    assert!(without - with > 0.03, "{without} {with}");
    assert!(with > 0.7, "{with}");
}

/// Through the sequencer (the app's order and waits, the camera a frame
/// late) with the flat fields: the match is read and trusted.
#[test]
fn the_sequencer_captures_the_flat_fields() {
    let camera_size = (640, 360);
    let rig = coloured(two(camera_size, (480, 270), 0.02));
    let camera = SimCamera {
        rig: &rig,
        frame: RefCell::new(None),
    };
    let mut displays = SimDisplays {
        showing: Cell::new(None),
        upload: Cell::new(0),
        restored: Cell::new(0),
    };
    let sizes: Vec<(u32, u32)> = rig.projectors.iter().map(|p| p.size).collect();
    let names = vec!["Left".to_string(), "Right".to_string()];
    let mut c = Capture::with_light(sizes, names, Default::default(), true);
    let start = Instant::now();
    let mut before = None::<(usize, Pattern)>;
    for tick in 0..6000u64 {
        let now = start + Duration::from_millis(33 * tick);
        let mut shown = vec![None; rig.projectors.len()];
        if let Some((d, p)) = before {
            shown[d] = Some(p);
        }
        let frame = if tick == 0 {
            Frame::flat(camera_size.0, camera_size.1, 128)
        } else {
            camera.rig.render(&shown, tick)
        };
        *camera.frame.borrow_mut() = Some((tick + 1, frame));
        before = displays.showing.get();
        displays.upload.set(displays.upload.get().saturating_sub(1));
        c.step(now, &camera, &mut displays);
        if c.is_over() {
            break;
        }
    }
    assert!(c.finished());
    // Every flat field was taken, in colour; the stripes in grey.
    for cap in &c.captures {
        for p in light_sequence() {
            assert!(cap.frames.get(&p).is_some_and(|f| f.rgb.is_some()), "{p:?}");
        }
        assert!(
            cap.frames
                .iter()
                .all(|(p, f)| !matches!(p, Pattern::Stripes { .. }) || f.rgb.is_none())
        );
    }
    let decoded: Vec<Decoded> = c
        .captures
        .iter()
        .enumerate()
        .map(|(k, cap)| {
            let mut d = decode(cap, rig.projectors[k].size, &Settings::default());
            d.light = light::read(cap, &d.lit);
            d
        })
        .collect();
    let s = solve_all(&decoded, CanvasChoice::Largest).expect("solved");
    let l = s.light.clone().expect("read").expect("trusted");
    let after = evenness(&wall(
        &rig,
        &s,
        &blends(&rig, &s, &l, Some(&Choice::default())),
        [1.0; 3],
    ));
    assert!(after >= 0.9, "{after}");
}

/// Apply writes each display's match as chosen (one show edit, so one Undo
/// step, as the geometry's), says how even it made the wall, writes none at
/// Match 0% with brightness only, and none (removing an old one, made for
/// an earlier warp) when the match was refused; the show round-trips.
#[test]
fn apply_writes_each_displays_match_as_chosen() {
    use super::session::{Outcome, apply};
    use crate::show::Show;
    let rig = coloured(two((640, 360), (480, 270), 0.02));
    let decoded = decode_all(&rig, &capture(&rig));
    let solved = solve_all(&decoded, CanvasChoice::Largest).expect("solved");
    let mut show = Show::default();
    let left = show.outputs[0].id;
    let right = show.add_display();
    let outcome = Outcome {
        solved,
        still: Frame::flat(640, 360, 0),
        displays: vec![(left, "Left".into()), (right, "Right".into())],
        decoded: decoded.into_iter().map(Arc::new).collect(),
        stage: Vec::new(),
    };
    let (_, words) = apply(&mut show, &outcome, &Choice::default()).expect("applied");
    assert!(
        words.contains("Brightness matched, and the whites") && words.contains("look at"),
        "{words}"
    );
    for id in [left, right] {
        let b = &show.output(id).unwrap().blend;
        let l = b.light.as_ref().expect("a match");
        assert!(l.gains().is_some() && l.channels() != [1.0; 3] && l.matrix().is_none());
        assert!(b.has_light() && b.has_map());
    }
    let text = serde_json::to_string(&show).unwrap();
    let back: Show = serde_json::from_str(&text).unwrap();
    assert_eq!(serde_json::to_string(&back).unwrap(), text);
    assert_eq!(
        back.output(left).unwrap().blend.light,
        show.output(left).unwrap().blend.light
    );
    // Brightness only, at 0%: nothing to write.
    let off = Choice {
        match_pct: 0.0,
        colour: Colour::Off,
    };
    apply(&mut show, &outcome, &off).expect("applied");
    assert!(show.outputs.iter().all(|o| o.blend.light.is_none()));
    // Refused: the warps and blends are written, no match (an old one goes).
    apply(&mut show, &outcome, &Choice::default()).expect("applied");
    let mut refused = Outcome {
        solved: outcome.solved.clone(),
        still: outcome.still.clone(),
        displays: outcome.displays.clone(),
        decoded: outcome.decoded.clone(),
        stage: Vec::new(),
    };
    refused.solved.light = Some(Err("The camera's exposure changed.".into()));
    let (_, words) = apply(&mut show, &refused, &Choice::default()).expect("applied");
    assert!(words.contains("weren't matched"), "{words}");
    assert!(show.outputs.iter().all(|o| o.blend.light.is_none()));
    assert!(show.output(left).unwrap().blend.has_map());
}
