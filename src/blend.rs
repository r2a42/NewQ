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
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The most values a blend map holds: what the fade shader's uniform has room
/// for (`gpu.rs`, `MAP_VECS` vec4s: 15 KB, under the 16 KB downlevel limit).
pub const MAP_MOST: usize = 3840;
/// The fewest lines of a blend map either way (its edges).
pub const MAP_FEWEST: usize = 2;
/// The last NewQ without blend maps: one this old or older draws a display
/// with a map as having no blend (`ui/network.rs` says so).
pub const MAPS_AFTER: &str = "0.36.0";

/// A blend map: the share of its light a projector gives, on a grid over its
/// display (`cols × rows` points from the top left corner to the bottom
/// right, row by row), for an overlap that isn't a straight band (a curved
/// screen, projectors at angles: camera alignment, `align/`). Between points
/// the share is bilinear, in light; the signal is the share raised to
/// `1 / gamma`, as the edges' fade is, and multiplies with the edges' fades.
/// Kept as 16-bit numbers, written as base64 in the show file (80 × 45 is
/// about 10 KB).
#[derive(Clone, Debug)]
pub struct BlendMap {
    cols: u16,
    rows: u16,
    /// Each point's share, 0 to 65535 for 0 to 1.
    shares: Vec<u16>,
    /// A map this NewQ couldn't read (a later NewQ's, or broken), kept as it
    /// was written and written back so: never drawn (`is_valid` is false).
    kept: Option<serde_json::Value>,
    /// Which map this is, of every map made while NewQ runs (never reused:
    /// a key that changes with the map, `EdgeBlend::key`).
    stamp: u64,
}

/// The next map's stamp.
fn next_stamp() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Two maps are alike when their sizes and shares are (whichever stamp).
impl PartialEq for BlendMap {
    fn eq(&self, other: &Self) -> bool {
        self.cols == other.cols
            && self.rows == other.rows
            && self.shares == other.shares
            && self.kept == other.kept
    }
}

impl BlendMap {
    /// A map of `cols × rows` shares (0 to 1, row by row), or None if the
    /// sizes are out of range or the count doesn't match.
    pub fn new(cols: usize, rows: usize, shares: &[f32]) -> Option<BlendMap> {
        let ok = cols >= MAP_FEWEST
            && rows >= MAP_FEWEST
            && cols * rows <= MAP_MOST
            && shares.len() == cols * rows;
        ok.then(|| BlendMap {
            kept: None,
            stamp: next_stamp(),
            cols: cols as u16,
            rows: rows as u16,
            shares: shares
                .iter()
                .map(|s| {
                    let s = if s.is_finite() {
                        s.clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    (s * 65535.0).round() as u16
                })
                .collect(),
        })
    }

    pub fn cols(&self) -> usize {
        self.cols as usize
    }

    pub fn rows(&self) -> usize {
        self.rows as usize
    }

    /// Whether the numbers hang together (a show file may hold anything).
    pub fn is_valid(&self) -> bool {
        let (c, r) = (self.cols(), self.rows());
        self.kept.is_none()
            && c >= MAP_FEWEST
            && r >= MAP_FEWEST
            && c * r <= MAP_MOST
            && self.shares.len() == c * r
    }

    /// One this NewQ can't read, kept as `value` to be written back.
    pub fn kept(value: serde_json::Value) -> BlendMap {
        BlendMap {
            cols: 0,
            rows: 0,
            shares: Vec::new(),
            kept: Some(value),
            stamp: next_stamp(),
        }
    }

    /// Which map this is (see `stamp`).
    pub fn stamp(&self) -> u64 {
        self.stamp
    }

    /// Whether it is one this NewQ couldn't read (kept, not drawn).
    pub fn is_kept(&self) -> bool {
        self.kept.is_some()
    }

    /// The share at grid point (`col`, `row`).
    pub fn share(&self, col: usize, row: usize) -> f32 {
        self.shares[row * self.cols() + col] as f32 / 65535.0
    }

    /// The share of its light at `(x, y)` of the display (0 to 1 across and
    /// down; past an edge, the edge's), bilinear between the grid's points:
    /// what the shader does.
    pub fn share_at(&self, x: f32, y: f32) -> f32 {
        if !self.is_valid() {
            return 1.0;
        }
        let (c, r) = (self.cols(), self.rows());
        let place = |v: f32, n: usize| {
            let v = if v.is_finite() {
                v.clamp(0.0, 1.0)
            } else {
                0.0
            };
            let f = v * (n - 1) as f32;
            let i = (f.floor() as usize).min(n - 2);
            (i, f - i as f32)
        };
        let (i, fx) = place(x, c);
        let (j, fy) = place(y, r);
        let top = self.share(i, j) * (1.0 - fx) + self.share(i + 1, j) * fx;
        let bottom = self.share(i, j + 1) * (1.0 - fx) + self.share(i + 1, j + 1) * fx;
        top * (1.0 - fy) + bottom * fy
    }

    /// The shares as the shader reads them (0 to 1, row by row).
    pub fn values(&self) -> Vec<f32> {
        self.shares.iter().map(|&s| s as f32 / 65535.0).collect()
    }
}

/// How a blend map is written: its size, and its shares as base64 of
/// little-endian 16-bit numbers.
#[derive(Serialize, Deserialize)]
struct Written {
    cols: u16,
    rows: u16,
    shares: String,
}

impl Serialize for BlendMap {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use base64::Engine as _;
        if let Some(v) = &self.kept {
            return v.serialize(s);
        }
        let bytes: Vec<u8> = self.shares.iter().flat_map(|v| v.to_le_bytes()).collect();
        Written {
            cols: self.cols,
            rows: self.rows,
            shares: base64::engine::general_purpose::STANDARD.encode(bytes),
        }
        .serialize(s)
    }
}

impl<'de> Deserialize<'de> for BlendMap {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<BlendMap, D::Error> {
        use base64::Engine as _;
        let w = Written::deserialize(d)?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(w.shares.trim())
            .map_err(serde::de::Error::custom)?;
        let map = BlendMap {
            kept: None,
            stamp: next_stamp(),
            cols: w.cols,
            rows: w.rows,
            shares: bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| u16::from_le_bytes(*b))
                .collect(),
        };
        if map.is_valid() && bytes.len() % 2 == 0 {
            Ok(map)
        } else {
            Err(serde::de::Error::custom(
                "a blend map whose sizes don't hang together",
            ))
        }
    }
}

/// `EdgeBlend::map` in the show file: written as the map; one this NewQ
/// can't read (a later NewQ's, or broken) is kept as it was (`BlendMap::kept`:
/// never drawn, written back the same), so it never stops a show from loading
/// and a save here doesn't lose it.
pub mod map_serde {
    use super::BlendMap;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::sync::Arc;

    pub fn serialize<S: Serializer>(m: &Option<Arc<BlendMap>>, s: S) -> Result<S::Ok, S::Error> {
        m.as_deref().serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Arc<BlendMap>>, D::Error> {
        let v = serde_json::Value::deserialize(d)?;
        Ok(match Option::<BlendMap>::deserialize(&v) {
            Ok(m) => m.map(Arc::new),
            Err(e) => {
                log::warn!(
                    "show: a display's blend map isn't readable here ({e}); it is kept as it \
                     was, not drawn"
                );
                Some(Arc::new(BlendMap::kept(v)))
            }
        })
    }
}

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
    let edges = edge(x, b.left) * edge(1.0 - x, b.right) * edge(y, b.top) * edge(1.0 - y, b.bottom);
    match &b.map {
        None => edges,
        Some(m) if m.is_valid() => edges * m.share_at(x, y).powf(1.0 / b.gamma.max(1.0)),
        Some(_) => edges,
    }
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
    if !b.lifts() {
        return 0.0;
    }
    let b = b.clamped();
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
                    ..blend.clone()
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
        assert_eq!(
            lift(
                &EdgeBlend {
                    black: 0.0,
                    ..b.clone()
                },
                0.5,
                0.5
            ),
            0.0
        );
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
                    ..b.clone()
                },
                0.5,
                0.5
            ),
            0.0
        );
        assert_eq!(
            lift(
                &EdgeBlend {
                    black: -1.0,
                    ..b.clone()
                },
                0.5,
                0.5
            ),
            0.0
        );
        assert!(
            lift(
                &EdgeBlend {
                    black: 50.0,
                    ..b.clone()
                },
                0.5,
                0.5
            ) < 1.0
        );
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

    #[test]
    fn a_blend_map_is_its_points_at_its_points_and_bilinear_between() {
        let m = BlendMap::new(3, 2, &[0.0, 0.5, 1.0, 1.0, 0.25, 0.0]).unwrap();
        assert!(m.is_valid());
        for (i, j, v) in [
            (0, 0, 0.0),
            (1, 0, 0.5),
            (2, 0, 1.0),
            (0, 1, 1.0),
            (2, 1, 0.0),
        ] {
            let got = m.share_at(i as f32 / 2.0, j as f32);
            assert!((got - v).abs() < 1e-4, "({i},{j}): {got}");
        }
        // Halfway between the top's first two, and the middle of all.
        assert!((m.share_at(0.25, 0.0) - 0.25).abs() < 1e-4);
        assert!((m.share_at(0.5, 0.5) - 0.375).abs() < 1e-4);
        // Past an edge, the edge's; nonsense is the first point's.
        assert!((m.share_at(-3.0, 0.0) - 0.0).abs() < 1e-4);
        assert!((m.share_at(9.0, 0.0) - 1.0).abs() < 1e-4);
        assert!(m.share_at(f32::NAN, f32::NAN).is_finite());
        // Sizes out of range or not matching make none.
        assert!(BlendMap::new(1, 2, &[0.0, 0.0]).is_none());
        assert!(BlendMap::new(3, 2, &[0.0; 5]).is_none());
        assert!(BlendMap::new(80, 49, &vec![0.0; 80 * 49]).is_none());
        assert!(BlendMap::new(80, 48, &vec![0.0; 80 * 48]).is_some());
        // Shares out of range are kept in it.
        let odd = BlendMap::new(2, 2, &[-1.0, 2.0, f32::NAN, 0.5]).unwrap();
        for (got, want) in odd.values().iter().zip([0.0, 1.0, 0.0, 0.5]) {
            assert!((got - want).abs() < 1e-4, "{:?}", odd.values());
        }
        // The fade is the share as a signal (gamma), times the edges'.
        let b = EdgeBlend {
            left: 0.2,
            gamma: 2.0,
            map: Some(std::sync::Arc::new(m.clone())),
            ..EdgeBlend::default()
        };
        let x = 0.75;
        let want = m.share_at(x, 0.5).sqrt();
        assert!((mask(&b, x, 0.5) - want).abs() < 1e-5);
        assert!((mask(&b, 0.1, 0.5) - signal(0.5, 2.0) * m.share_at(0.1, 0.5).sqrt()).abs() < 1e-5);
        // A map has no black-level lift (its overlap isn't a band).
        let lifted = EdgeBlend { black: 0.01, ..b };
        assert!(!lifted.lifts());
        assert_eq!(lift(&lifted, 0.5, 0.5), 0.0);
    }
}
