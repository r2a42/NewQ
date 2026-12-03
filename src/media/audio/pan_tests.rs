//! The panning sums on their own (`pan.rs`).

use super::*;

const DBAP: Method = Method::Dbap { rolloff_db: 6.0 };

/// Four speakers in a square around the middle, at ear height (Y up).
fn quad() -> Vec<P3> {
    vec![
        [-3.0, 1.5, -3.0],
        [3.0, 1.5, -3.0],
        [3.0, 1.5, 3.0],
        [-3.0, 1.5, 3.0],
    ]
}

/// A theatre's: a pair either side of the proscenium, a centre cluster up
/// high, surrounds at the back, a sub on the floor. Not in a plane.
fn theatre() -> Vec<P3> {
    vec![
        [-5.0, 4.0, 0.0],
        [5.0, 4.0, 0.0],
        [0.0, 7.0, 0.5],
        [-8.0, 3.0, 14.0],
        [8.0, 3.0, 14.0],
        [0.5, 0.2, -1.0],
    ]
}

/// A ring of eight, four above, one overhead.
fn dome() -> Vec<P3> {
    let mut v = Vec::new();
    for k in 0..8 {
        let a = k as f32 * std::f32::consts::TAU / 8.0;
        v.push([5.0 * a.cos(), 0.0, 5.0 * a.sin()]);
    }
    for k in 0..4 {
        let a = (k as f32 + 0.5) * std::f32::consts::TAU / 4.0;
        v.push([3.5 * a.cos(), 3.5, 3.5 * a.sin()]);
    }
    v.push([0.0, 5.0, 0.0]);
    v
}

fn line() -> Vec<P3> {
    vec![[-4.0, 3.0, 0.0], [0.0, 3.0, 0.0], [4.0, 3.0, 0.0]]
}

fn layouts() -> Vec<(&'static str, Vec<P3>)> {
    vec![
        ("quad", quad()),
        ("theatre", theatre()),
        ("dome", dome()),
        ("line", line()),
        ("pair", vec![[-2.0, 1.0, 0.0], [2.0, 1.0, 0.0]]),
    ]
}

/// A spread of sources through and around the room (deterministic).
fn sources() -> Vec<P3> {
    let mut s = Vec::new();
    let mut x: u32 = 12345;
    let mut next = || {
        x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
        ((x >> 8) as f32 / (1u32 << 24) as f32) * 24.0 - 12.0
    };
    for _ in 0..300 {
        s.push([next(), next() * 0.5, next()]);
    }
    s
}

fn power(g: &[f32]) -> f64 {
    g.iter().map(|v| f64::from(*v) * f64::from(*v)).sum()
}

fn gains(p: &Panner, src: P3, spread: f32) -> Vec<f32> {
    let mut g = vec![9.0; p.speakers()];
    p.gains(src, spread, &mut g);
    g
}

#[test]
fn the_power_is_the_same_wherever_the_source_is() {
    for (name, l) in layouts() {
        for method in [DBAP, Method::Dbap { rolloff_db: 3.0 }, Method::Vbap] {
            let p = Panner::new(&l, method);
            for spread in [0.0, 0.5, 4.0] {
                for s in sources() {
                    let g = gains(&p, s, spread);
                    assert!(
                        (power(&g) - 1.0).abs() < 1e-6,
                        "{name} {method:?} {s:?} spread {spread}: {g:?}"
                    );
                    assert!(g.iter().all(|v| v.is_finite() && *v >= 0.0), "{g:?}");
                }
            }
        }
    }
}

#[test]
fn a_source_at_a_speaker_plays_on_that_speaker() {
    for (name, l) in layouts() {
        // The nearest other speaker, for DBAP's bound.
        for (i, at) in l.iter().enumerate() {
            let vbap = gains(&Panner::new(&l, Method::Vbap), *at, 0.0);
            let share = f64::from(vbap[i]).powi(2);
            assert!(share > 1.0 - 1e-6, "{name} VBAP at {i}: {vbap:?}");
            let dbap = gains(&Panner::new(&l, DBAP), *at, 0.0);
            let share = f64::from(dbap[i]).powi(2);
            // Stated tolerance: all but (FLOOR / nearest)^2 of the power for
            // each other speaker; the speakers here are at least 2 m apart.
            let bound = (l.len() as f64) * (FLOOR / 2.0).powi(2);
            assert!(share > 1.0 - bound - 1e-9, "{name} DBAP at {i}: {dbap:?}");
            assert!(share > 0.9999, "{name} DBAP at {i}: {dbap:?}");
        }
    }
}

#[test]
fn a_symmetric_layout_gives_mirrored_gains() {
    // The quad is mirrored by x -> -x: speakers 0<->1 and 2<->3.
    let mirror = [1, 0, 3, 2];
    for method in [DBAP, Method::Vbap] {
        let p = Panner::new(&quad(), method);
        for s in sources() {
            let a = gains(&p, s, 0.3);
            let b = gains(&p, [-s[0], s[1], s[2]], 0.3);
            for k in 0..4 {
                assert!(
                    (a[k] - b[mirror[k]]).abs() < 1e-5,
                    "{method:?} {s:?}: {a:?} vs {b:?}"
                );
            }
        }
        // On the line of symmetry, the two sides alike.
        let g = gains(&p, [0.0, 1.5, -1.0], 0.0);
        assert!(
            (g[0] - g[1]).abs() < 1e-6 && (g[2] - g[3]).abs() < 1e-6,
            "{g:?}"
        );
    }
    // The theatre is mirrored too, but for the centre and the sub.
    let p = Panner::new(&theatre()[..5], DBAP);
    let g = gains(&p, [0.0, 2.0, 5.0], 0.0);
    assert!(
        (g[0] - g[1]).abs() < 1e-6 && (g[3] - g[4]).abs() < 1e-6,
        "{g:?}"
    );
}

#[test]
fn dbap_falls_by_its_rolloff_each_doubling() {
    for rolloff in [3.0f32, 6.0, 9.0] {
        let p = Panner::new(
            &[[0.0, 0.0, 0.0], [3.0, 0.0, 0.0]],
            Method::Dbap {
                rolloff_db: rolloff,
            },
        );
        // 1 m from the first, 2 m from the second.
        let g = gains(&p, [1.0, 0.0, 0.0], 0.0);
        let db = 20.0 * (g[0] / g[1]).log10();
        assert!((db - rolloff).abs() < 0.01, "{rolloff}: {db}");
    }
}

#[test]
fn vbap_between_two_speakers_is_the_tangent_law() {
    // A ring of four; a source half way between two neighbours gets them alike,
    // the others nothing.
    let p = Panner::new(&quad(), Method::Vbap);
    let g = gains(&p, [0.0, 1.5, -3.0], 0.0);
    assert!(
        (g[0] - g[1]).abs() < 1e-6 && g[2] < 1e-6 && g[3] < 1e-6,
        "{g:?}"
    );
    assert!((g[0] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-5);
    // A source straight overhead on a dome: the top speaker alone.
    let p = Panner::new(&dome(), Method::Vbap);
    let g = gains(&p, [0.0, 50.0, 0.0], 0.0);
    assert!(g[12] > 0.999, "{g:?}");
    // Spread mixes the others in.
    let wide = gains(&p, [0.0, 50.0, 0.0], 3.0);
    assert!(
        wide[12] < g[12] && wide.iter().all(|v| *v > 0.0),
        "{wide:?}"
    );
}

#[test]
fn strange_layouts_never_panic_or_give_non_numbers() {
    let nan = f32::NAN;
    let inf = f32::INFINITY;
    let cases: Vec<Vec<P3>> = vec![
        vec![],
        vec![[1.0, 2.0, 3.0]],
        vec![[1.0, 1.0, 1.0]; 5],
        vec![[nan, 0.0, 0.0], [1.0, 0.0, 0.0], [-1.0, 0.0, 0.0]],
        vec![[nan, nan, nan]; 3],
        vec![[inf, 0.0, 0.0], [0.0, -inf, 1.0]],
        vec![[0.0, 0.0, 0.0], [1e-12, 0.0, 0.0]],
        vec![[1e30, 0.0, 0.0], [-1e30, 0.0, 0.0], [0.0, 0.0, 1e30]],
    ];
    let srcs = [
        [0.0, 0.0, 0.0],
        [1.0, 1.0, 1.0],
        [nan, 0.0, 0.0],
        [inf, -inf, nan],
        [1e30, 1e30, 1e30],
    ];
    for l in &cases {
        let valid = l.iter().filter(|p| p.iter().all(|v| v.is_finite())).count();
        for method in [
            DBAP,
            Method::Vbap,
            Method::Dbap { rolloff_db: nan },
            Method::Dbap { rolloff_db: -3.0 },
            Method::Dbap { rolloff_db: 1e9 },
        ] {
            let p = Panner::new(l, method);
            for s in srcs {
                for spread in [0.0, nan, -1.0, inf, 1e30] {
                    let g = gains(&p, s, spread);
                    assert!(
                        g.iter().all(|v| v.is_finite()),
                        "{l:?} {method:?} {s:?}: {g:?}"
                    );
                    let want = if valid == 0 { 0.0 } else { 1.0 };
                    assert!(
                        (power(&g) - want).abs() < 1e-6,
                        "{l:?} {method:?} {s:?} {spread}: {g:?}"
                    );
                    for (k, p) in l.iter().enumerate() {
                        if !p.iter().all(|v| v.is_finite()) {
                            assert_eq!(g[k], 0.0, "a speaker with no place plays nothing");
                        }
                    }
                }
            }
        }
    }
    // One speaker: everything.
    let g = gains(
        &Panner::new(&[[4.0, 2.0, 1.0]], Method::Vbap),
        [9.0, 0.0, 0.0],
        0.0,
    );
    assert_eq!(g, vec![1.0]);
    // All at one point: alike.
    let g = gains(
        &Panner::new(&[[1.0, 1.0, 1.0]; 4], DBAP),
        [5.0, 0.0, 0.0],
        0.0,
    );
    assert!(g.iter().all(|v| (v - 0.5).abs() < 1e-6), "{g:?}");
}

/// Eight speakers at the corners of a box (each side four speakers in one
/// plane): a source swept across a side, and across the box's top, never
/// jumps (each step of 0.1 degree changes no gain by more than 0.02).
#[test]
fn vbap_on_a_box_moves_smoothly_across_a_side() {
    let mut boxed = Vec::new();
    for x in [-4.0, 4.0] {
        for y in [0.5, 5.5] {
            for z in [-3.0, 3.0] {
                boxed.push([x, y, z]);
            }
        }
    }
    let p = Panner::new(&boxed, Method::Vbap);
    let centre = [0.0f32, 3.0, 0.0];
    for (from, to) in [
        // Across the front side (z = -3), corner to corner both ways.
        ([-1.0f32, -0.9, -1.0], [1.0f32, 0.9, -1.0]),
        ([-1.0, 0.9, -1.0], [1.0, -0.9, -1.0]),
        // Across the top.
        ([-1.0, 1.0, -0.9], [1.0, 1.0, 0.9]),
    ] {
        let mut last: Option<Vec<f32>> = None;
        for i in 0..=2000 {
            let t = i as f32 / 2000.0;
            let d = [
                from[0] + (to[0] - from[0]) * t,
                from[1] + (to[1] - from[1]) * t,
                from[2] + (to[2] - from[2]) * t,
            ];
            let src = [
                centre[0] + 10.0 * d[0],
                centre[1] + 10.0 * d[1],
                centre[2] + 10.0 * d[2],
            ];
            let g = gains(&p, src, 0.0);
            if let Some(l) = &last {
                let jump = g
                    .iter()
                    .zip(l)
                    .map(|(a, b)| (a - b).abs())
                    .fold(0.0, f32::max);
                assert!(
                    jump < 0.02,
                    "step {i} of {from:?} -> {to:?}: {jump} ({l:?} -> {g:?})"
                );
            }
            last = Some(g);
        }
    }
}
