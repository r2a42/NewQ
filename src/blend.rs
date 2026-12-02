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
//! light at black gives `2b`, what the overlap shows. It is drawn as
//! `k + (1 - k) s` with `k = l^(1/gamma)` (the same gamma-correct space as
//! the fade): exactly `l` of light at black, white stays white, and in
//! between the lift fades out (a blend state can't read the picture to add
//! light exactly, and above black the lift is lost in the picture anyway).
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

/// The signal floor `k` at a point `(x, y)` of the display: the picture is
/// drawn as `k + (1 - k) s`. 0 inside any faded edge, and with no lift.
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
    lift_floor(&b)
}

/// The floor outside the fades, `k`, for a clamped blend.
pub fn lift_floor(b: &EdgeBlend) -> f32 {
    lift_light(b.black).powf(1.0 / b.gamma.max(1.0))
}

/// The signal a pixel of `signal` is drawn with at `(x, y)`: faded, then
/// lifted (what the blend pass and the lift pass do between them).
pub fn drawn(b: &EdgeBlend, x: f32, y: f32, signal: f32) -> f32 {
    let k = lift(b, x, y);
    k + (1.0 - k) * signal * mask(&b.clamped(), x, y)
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

    #[test]
    fn the_lift_leaves_white_white_and_is_off_by_default() {
        let b = EdgeBlend {
            left: 0.1,
            black: 0.02,
            ..EdgeBlend::default()
        };
        assert_eq!(drawn(&b, 0.5, 0.5, 1.0), 1.0);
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
