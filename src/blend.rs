//! Edge blending: the fade at the edge of a projector's picture, so that where
//! two projectors overlap the light of the two adds up to one even picture.
//!
//! A projector's light is its signal raised to its gamma, so to give a pixel
//! a share `L` of its light the signal is multiplied by `L^(1/gamma)`. The
//! shares across an overlap go 0 to 1 on one projector and 1 to 0 on the
//! other along a smoothstep, which add up to 1 at every point. The shader in
//! `gpu.rs` multiplies by the same number (this module is the reference it is
//! tested against).
//!
//! **The black-level lift.** A projector showing black still gives some
//! light (its black level `b`, a share of its white). Where two overlap,
//! their blacks add up, so in a dark scene the overlap is a grey band. The
//! lift raises the floor of the rest of the picture (outside every faded
//! edge) by the light of one more projector's black: with the light of a
//! signal `s` modelled as `b + (1 - b) s^gamma`, adding `l = b / (1 - b)` of
//! light at black gives `2b`, what the overlap shows. It is added in light,
//! not in signal: a pixel of signal `s` is drawn as
//! `s' = (l + (1 - l) s^gamma)^(1/gamma)`, so its light is
//! `2b + (1 - 2b) s^gamma` where the overlap's is `2b + (1 - b) s^gamma`: the
//! same at black, and never more than `b s^gamma` apart (the overlap's white
//! is `1 + b`, which one projector can't reach; white stays white). (0.30's
//! first lift, `k + (1 - k) s` in signal, matched only at black: a mid grey
//! came out 12% brighter than the overlap at a 0.2% black.) It needs the
//! picture read, so the gpu draws it in its own pass (`gpu.rs`, the lift
//! pass reads the composite and fades and lifts it).
//! Inside a faded edge there is no lift: the other projector's black is
//! there. Where four projectors overlap (a corner of a 2 × 2 grid) there
//! are four blacks, which one level per display can't match: the lift
//! matches the two-projector bands.

use crate::show::EdgeBlend;

/// The share of its light a projector gives at `t` of the way through a fade
/// that goes from nothing (0) to everything (1).
pub fn share(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// What the signal is multiplied by for that share, for a projector of `gamma`.
pub fn signal(t: f32, gamma: f32) -> f32 {
    share(t).powf(1.0 / gamma.max(1.0))
}

/// The multiplier at a point `(x, y)` of the display (0 to 1 across and down).
pub fn mask(b: &EdgeBlend, x: f32, y: f32) -> f32 {
    let edge = |pos: f32, width: f32| {
        if width <= 0.0 {
            1.0
        } else {
            signal(pos / width, b.gamma)
        }
    };
    edge(x, b.left) * edge(1.0 - x, b.right) * edge(y, b.top) * edge(1.0 - y, b.bottom)
}

/// The lift's light for a projector whose black is `black` of its white:
/// one more projector's black, `b / (1 - b)` of its range.
pub fn lift_light(black: f32) -> f32 {
    let b = if black.is_finite() {
        black.clamp(0.0, 0.5)
    } else {
        0.0
    };
    b / (1.0 - b)
}

/// The light `l` the lift adds at a point `(x, y)` of the display (see
/// `lifted`). 0 inside any faded edge, and with no lift.
pub fn lift(b: &EdgeBlend, x: f32, y: f32) -> f32 {
    let b = b.clamped();
    if b.is_off() || b.black <= 0.0 {
        return 0.0;
    }
    let inside = |pos: f32, width: f32| width > 0.0 && pos < width;
    if inside(x, b.left)
        || inside(1.0 - x, b.right)
        || inside(y, b.top)
        || inside(1.0 - y, b.bottom)
    {
        return 0.0;
    }
    lift_light(b.black)
}

/// A signal `s` lifted by `l` of light for a projector of `gamma`:
/// `(l + (1 - l) s^gamma)^(1/gamma)`; `s` itself with no lift.
pub fn lifted(s: f32, l: f32, gamma: f32) -> f32 {
    if l <= 0.0 {
        return s;
    }
    let g = gamma.max(1.0);
    (l + (1.0 - l) * s.max(0.0).powf(g)).powf(1.0 / g)
}

/// The signal a pixel of `signal` is drawn with at `(x, y)`: faded, then
/// lifted (what the blend pass, or with a lift the lift pass, does).
pub fn drawn(b: &EdgeBlend, x: f32, y: f32, signal: f32) -> f32 {
    let c = b.clamped();
    lifted(signal * mask(&c, x, y), lift(b, x, y), c.gamma)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The light a projector of `black` level and `gamma` gives for a signal.
    fn light(black: f32, gamma: f32, signal: f32) -> f32 {
        black + (1.0 - black) * signal.powf(gamma)
    }

    #[test]
    fn with_the_lift_two_overlapping_projectors_make_one_flat_black_floor() {
        // Two projectors side by side, 1000 pixels each, overlapping by 200:
        // A's right edge fades over its last 20%, B's left over its first.
        for (black, gamma) in [(0.002f32, 2.2f32), (0.01, 2.4), (0.03, 1.8)] {
            let a = EdgeBlend {
                right: 0.2,
                gamma,
                black,
                ..EdgeBlend::default()
            };
            let b = EdgeBlend {
                left: 0.2,
                gamma,
                black,
                ..EdgeBlend::default()
            };
            // Across the wall (1800 pixels), at pixel centres, in a black scene.
            let floor = |lifted: bool| -> Vec<f32> {
                let pick = |blend: &EdgeBlend| EdgeBlend {
                    black: if lifted { blend.black } else { 0.0 },
                    ..*blend
                };
                (0..1800)
                    .map(|px| {
                        let x = px as f32 + 0.5;
                        let mut sum = 0.0;
                        if x < 1000.0 {
                            sum += light(black, gamma, drawn(&pick(&a), x / 1000.0, 0.5, 0.0));
                        }
                        if x >= 800.0 {
                            let u = (x - 800.0) / 1000.0;
                            sum += light(black, gamma, drawn(&pick(&b), u, 0.5, 0.0));
                        }
                        sum
                    })
                    .collect()
            };
            // Without the lift the overlap is twice as bright as the rest.
            let off = floor(false);
            assert!((off[100] - black).abs() < 1e-6 && (off[900] - 2.0 * black).abs() < 1e-6);
            // With it, flat: every pixel is two projectors' black.
            for (px, l) in floor(true).iter().enumerate() {
                assert!(
                    (l - 2.0 * black).abs() < 1e-5,
                    "black {black} gamma {gamma}: pixel {px} is {l}, not {}",
                    2.0 * black
                );
            }
        }
    }

    /// Above black too: at every signal level the lifted part of the
    /// picture gives the light the overlap gives, within `b · s^gamma` (the
    /// overlap's white is `1 + b`, which one projector can't reach), plus
    /// 1e-5 for the sums. (0.30's first lift, in signal, was 12% brighter
    /// at a mid grey and 40% at 0.2 with a 0.2% black.)
    #[test]
    fn the_lifted_picture_gives_the_overlaps_light_at_every_level() {
        for (black, gamma) in [(0.002f32, 2.2f32), (0.01, 2.4), (0.03, 1.8)] {
            let a = EdgeBlend {
                right: 0.2,
                gamma,
                black,
                ..EdgeBlend::default()
            };
            let b = EdgeBlend {
                left: 0.2,
                gamma,
                black,
                ..EdgeBlend::default()
            };
            for s in [0.0f32, 0.05, 0.2, 0.5, 1.0] {
                // The lifted part: A alone, at x = 0.5.
                let outside = light(black, gamma, drawn(&a, 0.5, 0.5, s));
                let tolerance = black * s.powf(gamma) + 1e-5;
                // Across the overlap (A's last 200 pixels, B's first).
                for px in 800..1000 {
                    let x = px as f32 + 0.5;
                    let overlap = light(black, gamma, drawn(&a, x / 1000.0, 0.5, s))
                        + light(black, gamma, drawn(&b, (x - 800.0) / 1000.0, 0.5, s));
                    assert!(
                        (outside - overlap).abs() <= tolerance,
                        "black {black} gamma {gamma} signal {s} pixel {px}: lifted {outside}, \
                         overlap {overlap}"
                    );
                }
            }
            // White stays white (within a rounding).
            assert!((drawn(&a, 0.5, 0.5, 1.0) - 1.0).abs() < 1e-6);
        }
    }

    #[test]
    fn the_lift_leaves_white_white_and_is_off_by_default() {
        let b = EdgeBlend {
            left: 0.1,
            black: 0.02,
            ..EdgeBlend::default()
        };
        assert!((drawn(&b, 0.5, 0.5, 1.0) - 1.0).abs() < 1e-6);
        assert!(drawn(&b, 0.5, 0.5, 0.0) > 0.0);
        // Inside the fade, none.
        assert_eq!(lift(&b, 0.05, 0.5), 0.0);
        // Off: no level, or no fade to match.
        assert_eq!(lift(&EdgeBlend { black: 0.0, ..b }, 0.5, 0.5), 0.0);
        let no_fade = EdgeBlend {
            black: 0.02,
            ..EdgeBlend::default()
        };
        assert_eq!(lift(&no_fade, 0.5, 0.5), 0.0);
        assert!(!no_fade.lifts() && b.lifts());
        // A level a file got wrong is no lift, or the most there is.
        assert_eq!(
            lift(
                &EdgeBlend {
                    black: f32::NAN,
                    ..b
                },
                0.5,
                0.5
            ),
            0.0
        );
        assert_eq!(lift(&EdgeBlend { black: -1.0, ..b }, 0.5, 0.5), 0.0);
        assert!(lift(&EdgeBlend { black: 50.0, ..b }, 0.5, 0.5) < 1.0);
    }

    #[test]
    fn the_shares_of_two_overlapping_projectors_add_to_one() {
        for i in 0..=20 {
            let t = i as f32 / 20.0;
            let sum = share(t) + share(1.0 - t);
            assert!((sum - 1.0).abs() < 1e-6, "t={t}: {sum}");
        }
    }

    #[test]
    fn the_light_adds_up_once_the_projectors_gamma_is_allowed_for() {
        for gamma in [1.8f32, 2.2, 2.6] {
            for i in 0..=20 {
                let t = i as f32 / 20.0;
                // The same signal on both: each makes its share of the light.
                let light = signal(t, gamma).powf(gamma) + signal(1.0 - t, gamma).powf(gamma);
                assert!((light - 1.0).abs() < 1e-4, "gamma {gamma} t={t}: {light}");
            }
        }
    }

    #[test]
    fn it_fades_from_black_at_the_edge_to_nothing_at_the_inside() {
        let b = EdgeBlend {
            left: 0.2,
            ..EdgeBlend::default()
        };
        assert_eq!(mask(&b, 0.0, 0.5), 0.0);
        assert!(mask(&b, 0.1, 0.5) > 0.0 && mask(&b, 0.1, 0.5) < 1.0);
        assert_eq!(mask(&b, 0.2, 0.5), 1.0);
        assert_eq!(mask(&b, 0.9, 0.5), 1.0);
        // The corner of two faded edges is darker than either alone.
        let c = EdgeBlend {
            left: 0.2,
            top: 0.2,
            ..EdgeBlend::default()
        };
        assert!(mask(&c, 0.1, 0.1) < mask(&c, 0.1, 0.9));
        assert!(mask(&c, 0.1, 0.1) < mask(&c, 0.9, 0.1));
        // No blend at all changes nothing anywhere.
        let off = EdgeBlend::default();
        assert_eq!(mask(&off, 0.0, 0.0), 1.0);
    }
}
