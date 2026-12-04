//! The brightness and colour match: after the stripes, each projector shows
//! flat fields (`patterns::light_sequence`: red, green, blue, a mid grey,
//! white again) and from what the camera saw, through the geometry already
//! solved, each display gets what its light is multiplied by
//! (`blend::LightMatch`) so that the wall is even and every projector's white
//! (and, with the matrix, its primaries) match.
//!
//! 1. **The camera's response** (`response`): a camera's picture isn't its
//!    light (a gamma, made for eyes). Its curve is fitted from what the
//!    projectors' light must add up to, whatever their own gamma: at a
//!    pixel a stripe lights partly (a fraction `p`, the camera blurring the
//!    stripe's edge or stripes finer than it sees), the stripe and its
//!    inverse light `p` and `1 - p` of it, so stripe + inverse = white +
//!    black, in light. The gamma that makes that hold best over thousands
//!    of such pixels is the camera's (`lin(code) = (code/255)^gamma`). It
//!    takes no extra pictures.
//! 2. **The camera's exposure** must not move: an automatic exposure would
//!    be read as the projectors' light changing. It is checked twice: where
//!    the coarsest stripes light a pixel fully it must read as it did in
//!    white (an exposure that follows the picture: half the wall dark), and
//!    white is shown again at the end of each projector (`Pattern::Again`;
//!    the first projector's comes last of all) and must read as its first
//!    white did. Either moving by more than `EXPOSURE_MOST` refuses the
//!    match in words; so does white at the top of the camera's range.
//! 3. **Colour** (a colour camera only): each projector's red, green and
//!    blue as the camera sees them (its primaries, `P`, over its picture),
//!    its white `w`. The common white is the mean of their whites (each at
//!    the same brightness). Per-channel gains `c = P⁻¹ w_t`, the largest 1,
//!    bring each one's white there. With the matrix, the common primaries are
//!    the mean of theirs, moved towards white just as far as every projector
//!    can make them (no term of any `P⁻¹ T` below 0), and `M = P⁻¹ T`
//!    scaled so no channel goes past 1. All of it in the camera's colours,
//!    which are not quite the eye's: a match for the camera, close for the
//!    eye (a camera isn't a colorimeter).
//! 4. **Brightness**: at each cell of the canvas the wall's white is
//!    `W = Σ share_k · f_k · L_k` (the blend's shares, each projector's
//!    light there `L_k`, after its colour correction's cost `f_k`). The
//!    dimmest part of the wall sets what all of it can reach (`floor`); a
//!    cell's gain is `floor / W`, never above 1, and with *Match* below
//!    100% it is `(floor / W)^match` (0%: brightness left alone). Each
//!    display's gain map samples that over its blend map's grid, through the
//!    camera point each grid point draws.
//!
//! The camera's own lens falloff (vignetting) can't be told from the wall's:
//! it is taken as the wall's, so a camera whose corners are darker makes the
//! wall's corners brighter by as much (the README says so).
//!
//! Pure; tried only in simulation (`sim.rs`, `tests.rs`).

use super::Frame;
use super::decode::Captures;
use super::fit::Homography;
use super::patterns::{Axis, MID_GREY, Pattern};
use super::solve::{COVER_CELL, Fitted, shares};
use crate::blend::{BlendMap, LightMatch};

/// The side of a cell, in camera pixels (the coverage grid's).
pub const CELL: usize = COVER_CELL;

/// The most a white read again (or a fully lit stripe) may differ from the
/// first white, in light, before the exposure is said to have moved.
pub const EXPOSURE_MOST: f64 = 0.03;

/// How much darker than white a fully lit coarse stripe may read before
/// the exposure is said to have followed the picture (less light bounces
/// round the room and flares in the lens with half the picture dark).
const STRIPES_DARKER_MOST: f64 = 0.10;

/// The most of a projector's white that may be at the top of the camera's
/// range.
const CLIPPED_MOST: f32 = 0.02;

/// The worst fit of the camera's response that is still one curve.
const MISFIT_MOST: f64 = 0.05;

/// How many pixels of stripes are kept to fit the camera's response with.
const PAIRS_MOST: usize = 40_000;

/// What was read of one projector's flat fields, a cell (`CELL` pixels a
/// side) at a time, and of its stripes for the camera's response.
#[derive(Clone, Debug, Default)]
pub struct Readings {
    pub cols: usize,
    pub rows: usize,
    /// Each cell's mean codes (red, green, blue), per picture.
    pub black: Vec<[f32; 3]>,
    pub white: Vec<[f32; 3]>,
    pub red: Vec<[f32; 3]>,
    pub green: Vec<[f32; 3]>,
    pub blue: Vec<[f32; 3]>,
    pub grey: Vec<[f32; 3]>,
    pub again: Vec<[f32; 3]>,
    /// Cells this projector lights all over (every pixel read in the
    /// stripes).
    pub lit: Vec<bool>,
    /// Whether the camera gave colour (else every channel is its luma).
    pub colour: bool,
    /// The camera's response fitted to this projector's partly lit stripe
    /// pixels (`response`), once, on the decode thread (setting the canvas
    /// again doesn't fit it again); None with too few of them.
    pub response: Option<Response>,
    /// Where the coarsest stripes light a pixel fully: how far it read
    /// from the same pixel in white (median, levels; None: too few).
    pub stripe_drift: Option<f32>,
    /// The median white level over the lit pixels.
    pub white_level: f32,
    /// The share of the lit pixels whose white is at the top of the
    /// camera's range (any channel 250 or more).
    pub clipped: f32,
}

/// Each cell's mean codes of `f` (its colour, or its luma for all three).
fn cell_means(f: &Frame, cols: usize, rows: usize) -> Vec<[f32; 3]> {
    let (w, h) = (f.width as usize, f.height as usize);
    let mut sums = vec![[0u32; 3]; cols * rows];
    let mut counts = vec![0u32; cols * rows];
    for y in 0..h {
        let cy = (y / CELL).min(rows - 1);
        for x in 0..w {
            let k = cy * cols + (x / CELL).min(cols - 1);
            let i = y * w + x;
            let px = match &f.rgb {
                Some(rgb) => [rgb[i * 3], rgb[i * 3 + 1], rgb[i * 3 + 2]],
                None => [f.luma[i]; 3],
            };
            for c in 0..3 {
                sums[k][c] += px[c] as u32;
            }
            counts[k] += 1;
        }
    }
    sums.iter()
        .zip(&counts)
        .map(|(s, n)| s.map(|v| v as f32 / (*n).max(1) as f32))
        .collect()
}

fn median(v: &mut [f32]) -> Option<f32> {
    if v.is_empty() {
        return None;
    }
    let k = v.len() / 2;
    Some(*v.select_nth_unstable_by(k, |a, b| a.total_cmp(b)).1)
}

/// Read one projector's flat fields and stripes (its frames, and which
/// camera pixels it lit, `Decoded::lit`). None when its flat fields weren't
/// captured (a capture without the match, or a projector never seen).
pub fn read(cap: &Captures, lit: &[bool]) -> Option<Readings> {
    let get = |p: Pattern| cap.frames.get(&p);
    let black = get(Pattern::Black)?;
    let white = get(Pattern::White)?;
    let flats = [
        get(Pattern::Flat([255, 0, 0]))?,
        get(Pattern::Flat([0, 255, 0]))?,
        get(Pattern::Flat([0, 0, 255]))?,
        get(Pattern::Flat(MID_GREY))?,
        get(Pattern::Again)?,
    ];
    let (w, h) = (white.width, white.height);
    let n = (w * h) as usize;
    if lit.len() != n
        || std::iter::once(black)
            .chain(flats)
            .any(|f| (f.width, f.height) != (w, h))
    {
        return None;
    }
    let (cols, rows) = ((w as usize).div_ceil(CELL), (h as usize).div_ceil(CELL));
    // Cells it lights all over.
    let mut count = vec![0u32; cols * rows];
    let mut all = vec![0u32; cols * rows];
    for y in 0..h as usize {
        for x in 0..w as usize {
            let k = (y / CELL).min(rows - 1) * cols + (x / CELL).min(cols - 1);
            all[k] += 1;
            count[k] += lit[y * w as usize + x] as u32;
        }
    }
    let lit_cells = count.iter().zip(&all).map(|(c, a)| c == a).collect();
    // The white's top of range, and its level.
    let mut clipped = 0usize;
    let mut levels = Vec::new();
    let mut lit_n = 0usize;
    for (i, on) in lit.iter().enumerate() {
        if !on {
            continue;
        }
        lit_n += 1;
        let top = match &white.rgb {
            Some(rgb) => rgb[i * 3..i * 3 + 3].iter().any(|v| *v >= 250),
            None => white.luma[i] >= 250,
        };
        clipped += top as usize;
        if i % 7 == 0 {
            levels.push(white.luma[i] as f32);
        }
    }
    let white_level = median(&mut levels).unwrap_or(0.0);
    // Stripes: partly lit pixels for the response, fully lit ones for the
    // exposure.
    let (wl, bl) = (&white.luma, &black.luma);
    let mut candidates: Vec<[u8; 4]> = Vec::new();
    let mut drift = Vec::new();
    for axis in [Axis::Columns, Axis::Rows] {
        for bit in 0..16u8 {
            let (Some(s), Some(v)) = (
                get(Pattern::Stripes {
                    axis,
                    bit,
                    inverse: false,
                }),
                get(Pattern::Stripes {
                    axis,
                    bit,
                    inverse: true,
                }),
            ) else {
                continue;
            };
            if (s.width, s.height) != (w, h) || (v.width, v.height) != (w, h) {
                continue;
            }
            for i in (0..n).step_by(3) {
                if !lit[i] {
                    continue;
                }
                let (wv, bv, sv, iv) = (wl[i], bl[i], s.luma[i], v.luma[i]);
                let range = wv as f32 - bv as f32;
                if range < 40.0 || wv > 250 {
                    continue;
                }
                let lo = bv as f32 + 0.1 * range;
                let hi = wv as f32 - 0.1 * range;
                let partly = |c: u8| (c as f32) > lo && (c as f32) < hi;
                if partly(sv) && partly(iv) {
                    candidates.push([wv, bv, sv, iv]);
                }
                if bit == 0 {
                    let dark = bv as f32 + 0.03 * range;
                    if (iv as f32) <= dark && sv as f32 >= bv as f32 + 0.5 * range {
                        drift.push(sv as f32 - wv as f32);
                    } else if (sv as f32) <= dark && iv as f32 >= bv as f32 + 0.5 * range {
                        drift.push(iv as f32 - wv as f32);
                    }
                }
            }
        }
    }
    // Spread over all of them when there are too many.
    let pairs = if candidates.len() > PAIRS_MOST {
        let step = candidates.len() as f64 / PAIRS_MOST as f64;
        (0..PAIRS_MOST)
            .map(|k| candidates[(k as f64 * step) as usize])
            .collect()
    } else {
        candidates
    };
    let stripe_drift = if drift.len() >= 200 {
        median(&mut drift)
    } else {
        None
    };
    let [red, green, blue, grey, again] = flats.map(|f| cell_means(f, cols, rows));
    Some(Readings {
        cols,
        rows,
        black: cell_means(black, cols, rows),
        white: cell_means(white, cols, rows),
        red,
        green,
        blue,
        grey,
        again,
        lit: lit_cells,
        colour: white.rgb.is_some(),
        response: response(&pairs),
        stripe_drift,
        white_level,
        clipped: clipped as f32 / lit_n.max(1) as f32,
    })
}

/// The camera's response: its gamma, how well one curve fits (the RMS of
/// how far stripe + inverse is from white + black, in white's light) and
/// over how many pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Response {
    pub gamma: f64,
    pub misfit: f64,
    pub samples: usize,
}

/// A code's light for a camera of `gamma` (0 to 1).
pub fn linear(code: f32, gamma: f64) -> f64 {
    (code.max(0.0) as f64 / 255.0).powf(gamma)
}

/// Fit the camera's response to `pairs` (white, black, stripe, inverse):
/// the gamma that makes stripe + inverse = white + black hold best in light
/// (the worst 5% left out). None with too few pixels to say.
pub fn response(pairs: &[[u8; 4]]) -> Option<Response> {
    if pairs.len() < 300 {
        return None;
    }
    let cost = |g: f64| {
        let mut r: Vec<f64> = pairs
            .iter()
            .map(|p| {
                let [w, b, s, i] = p.map(|c| linear(c as f32, g));
                ((s + i - w - b) / (w - b).max(1e-9)).powi(2)
            })
            .collect();
        let keep = r.len() * 95 / 100;
        let at = keep.min(r.len() - 1);
        r.select_nth_unstable_by(at, |a, b| a.total_cmp(b));
        r[..keep].iter().sum::<f64>() / keep.max(1) as f64
    };
    let mut best = (f64::MAX, 2.2);
    for k in 0..=130 {
        let g = 1.0 + k as f64 * 0.02;
        let c = cost(g);
        if c < best.0 {
            best = (c, g);
        }
    }
    let centre = best.1;
    for k in -20..=20 {
        let g = centre + k as f64 * 0.001;
        let c = cost(g);
        if c < best.0 {
            best = (c, g);
        }
    }
    Some(Response {
        gamma: best.1,
        misfit: best.0.sqrt(),
        samples: pairs.len(),
    })
}

/// How the colour is matched.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Colour {
    /// Not at all: brightness only.
    Off,
    /// Per-channel gains: every white the common white.
    #[default]
    Channels,
    /// A 3 × 3: whites and primaries matched.
    Matrix,
}

impl Colour {
    pub const ALL: [Colour; 3] = [Colour::Off, Colour::Channels, Colour::Matrix];

    fn at(self) -> usize {
        self as usize
    }

    pub fn label(self) -> &'static str {
        match self {
            Colour::Off => "Brightness only",
            Colour::Channels => "White (a gain per channel)",
            Colour::Matrix => "White and primaries (a 3 × 3)",
        }
    }
}

/// What the user chose of the match.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Choice {
    /// How even (0 to 100%): 100% fully even, 0% brightness left alone.
    pub match_pct: f32,
    pub colour: Colour,
}

impl Default for Choice {
    fn default() -> Self {
        Choice {
            match_pct: 100.0,
            colour: Colour::Channels,
        }
    }
}

impl Choice {
    /// Match as a share (0 to 1, whatever was given).
    pub fn amount(&self) -> f64 {
        if self.match_pct.is_finite() {
            (self.match_pct as f64 / 100.0).clamp(0.0, 1.0)
        } else {
            1.0
        }
    }
}

/// One display's part of the match.
#[derive(Clone, Debug)]
pub struct ProjectorLight {
    /// Its place in the solve's input.
    pub index: usize,
    /// Its gain map's grid (its blend map's).
    pub cols: usize,
    pub rows: usize,
    /// Per colour choice (`Colour::ALL`), its gain at full match per grid
    /// point (`floor / W` there, never above 1).
    pub ratio: [Vec<f32>; 3],
    /// Its channel gains (`Colour::Channels`).
    pub channels: [f32; 3],
    /// Its matrix (`Colour::Matrix`), when one could be made.
    pub matrix: Option<[f32; 9]>,
}

/// The match worked out.
#[derive(Clone, Debug)]
pub struct LightSolved {
    pub response: Response,
    pub projectors: Vec<ProjectorLight>,
    /// The cell grid (`CELL` pixels a side), and over it (row by row, NaN
    /// outside the canvas or with no reading): the wall's white before,
    /// and per colour choice after its colour correction, and the gain at
    /// full match there.
    pub cols: usize,
    pub rows: usize,
    pub before: Vec<f32>,
    pub after: [Vec<f32>; 3],
    pub ratio: [Vec<f32>; 3],
    /// The largest colour difference of a projector's white from the common
    /// white (CIE 1976 ΔE at equal brightness, the camera's colours taken as
    /// sRGB's), as it is and per colour choice.
    pub delta_e: (f64, [f64; 3]),
    /// Whether a colour camera was used (else only brightness is offered).
    pub colour: bool,
    /// Something the user should see before applying (a dimmest part far
    /// below the rest).
    pub warning: Option<String>,
    /// The result in words, a line each.
    pub words: Vec<String>,
}

/// How even the wall is: its dimmest white as a share of its brightest.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Evenness {
    pub before: f64,
    pub after: f64,
    /// The brightest white after, as a share of the brightest before.
    pub kept: f64,
}

impl LightSolved {
    /// The gain at full match `r` at a share `m` of the match.
    fn gain(r: f32, m: f64) -> f32 {
        (r.clamp(0.0, 1.0) as f64).powf(m) as f32
    }

    /// The wall's evenness for `choice` (predicted from the readings).
    pub fn evenness(&self, choice: &Choice) -> Evenness {
        let c = choice.colour.at();
        let m = choice.amount();
        let (mut b_lo, mut b_hi, mut a_lo, mut a_hi) = (f64::MAX, 0.0f64, f64::MAX, 0.0f64);
        for k in 0..self.before.len() {
            let (b, a, r) = (self.before[k], self.after[c][k], self.ratio[c][k]);
            if !(b.is_finite() && a.is_finite() && r.is_finite()) {
                continue;
            }
            let after = a as f64 * Self::gain(r, m) as f64;
            b_lo = b_lo.min(b as f64);
            b_hi = b_hi.max(b as f64);
            a_lo = a_lo.min(after);
            a_hi = a_hi.max(after);
        }
        if b_hi <= 0.0 || a_hi <= 0.0 {
            return Evenness {
                before: 1.0,
                after: 1.0,
                kept: 1.0,
            };
        }
        Evenness {
            before: b_lo / b_hi,
            after: a_lo / a_hi,
            kept: a_hi / b_hi,
        }
    }

    /// How much brighter (or darker) cell `k`'s white is after than before,
    /// for `choice` (1 where there is no reading: the view's).
    pub fn factor(&self, k: usize, choice: &Choice) -> f32 {
        let c = choice.colour.at();
        let (b, a, r) = (self.before[k], self.after[c][k], self.ratio[c][k]);
        if b.is_finite() && a.is_finite() && r.is_finite() && b > 0.0 {
            a * Self::gain(r, choice.amount()) / b
        } else {
            1.0
        }
    }

    /// Display `p`'s match for `choice`: None when it would change nothing.
    pub fn light_match(&self, p: &ProjectorLight, choice: &Choice) -> Option<LightMatch> {
        let colour = if self.colour {
            choice.colour
        } else {
            Colour::Off
        };
        let m = choice.amount();
        let gains = (m > 0.0)
            .then(|| {
                let v: Vec<f32> = p.ratio[colour.at()]
                    .iter()
                    .map(|r| Self::gain(*r, m))
                    .collect();
                BlendMap::new(p.cols, p.rows, &v)
            })
            .flatten();
        let (channels, matrix) = match colour {
            Colour::Off => ([1.0; 3], None),
            Colour::Channels => (p.channels, None),
            Colour::Matrix => match p.matrix {
                Some(mx) => ([1.0; 3], Some(mx)),
                None => (p.channels, None),
            },
        };
        let lm = LightMatch::new(gains, channels, matrix);
        (!lm.is_identity()).then_some(lm)
    }

    /// Whether a matrix can be offered (a colour camera, and every display
    /// got one).
    pub fn has_matrix(&self) -> bool {
        self.colour && self.projectors.iter().all(|p| p.matrix.is_some())
    }
}

/// One projector's part of the solve's input.
pub struct LightIn<'a> {
    pub name: String,
    pub readings: &'a Readings,
}

/// One display solved for (a projector that got a blend map): its place in
/// the fitted projectors, its place in the input, and its blend
/// map's grid with each point's camera point (None: no reading).
pub struct LightOut {
    pub fitted: usize,
    pub index: usize,
    pub cols: usize,
    pub rows: usize,
    pub points: Vec<Option<[f64; 2]>>,
}

type M3 = [[f64; 3]; 3];

fn inverse(m: &M3) -> Option<M3> {
    let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
        - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    if !det.is_finite() || det.abs() < 1e-12 {
        return None;
    }
    let c = |r: usize, k: usize| {
        let (r1, r2) = ((r + 1) % 3, (r + 2) % 3);
        let (k1, k2) = ((k + 1) % 3, (k + 2) % 3);
        m[r1][k1] * m[r2][k2] - m[r1][k2] * m[r2][k1]
    };
    let mut out = [[0.0; 3]; 3];
    for (r, row) in out.iter_mut().enumerate() {
        for (k, v) in row.iter_mut().enumerate() {
            *v = c(k, r) / det;
        }
    }
    Some(out)
}

fn times(a: &M3, b: &M3) -> M3 {
    let mut out = [[0.0; 3]; 3];
    for (r, row) in out.iter_mut().enumerate() {
        for (k, v) in row.iter_mut().enumerate() {
            *v = (0..3).map(|j| a[r][j] * b[j][k]).sum();
        }
    }
    out
}

fn apply(m: &M3, v: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|r| m[r][0] * v[0] + m[r][1] * v[1] + m[r][2] * v[2])
}

/// Luminance of linear red, green, blue (BT.709's weights).
pub fn luminance(v: [f64; 3]) -> f64 {
    0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2]
}

/// CIE L*a*b* of linear sRGB `v` against the white `white` (both sRGB).
pub fn lab(v: [f64; 3], white: [f64; 3]) -> [f64; 3] {
    let xyz = |v: [f64; 3]| {
        [
            0.4124 * v[0] + 0.3576 * v[1] + 0.1805 * v[2],
            0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2],
            0.0193 * v[0] + 0.1192 * v[1] + 0.9505 * v[2],
        ]
    };
    let (p, n) = (xyz(v), xyz(white));
    let f = |t: f64| {
        if t > 216.0 / 24389.0 {
            t.cbrt()
        } else {
            (24389.0 / 27.0 * t + 16.0) / 116.0
        }
    };
    let [fx, fy, fz] = [0, 1, 2].map(|k| f(p[k] / n[k].max(1e-12)));
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

/// The colour difference (CIE 1976 ΔE) between two colours at the same
/// brightness (each scaled to `white`'s luminance first), against `white`.
pub fn delta_e(a: [f64; 3], b: [f64; 3], white: [f64; 3]) -> f64 {
    let at = |v: [f64; 3]| {
        let y = luminance(v);
        if y > 0.0 {
            v.map(|c| c * luminance(white) / y)
        } else {
            v
        }
    };
    let (la, lb) = (lab(at(a), white), lab(at(b), white));
    ((la[0] - lb[0]).powi(2) + (la[1] - lb[1]).powi(2) + (la[2] - lb[2]).powi(2)).sqrt()
}

/// Fill a grid's unknown values (NaN) from their known neighbours, outward
/// (each the mean of those around it); all unknown stays so.
fn fill(v: &mut [f32], cols: usize, rows: usize) {
    loop {
        let mut next = Vec::new();
        for j in 0..rows {
            for i in 0..cols {
                if v[j * cols + i].is_finite() {
                    continue;
                }
                let mut sum = 0.0;
                let mut n = 0;
                for (di, dj) in [(-1i64, 0i64), (1, 0), (0, -1), (0, 1)] {
                    let (a, b) = (i as i64 + di, j as i64 + dj);
                    if a >= 0 && b >= 0 && a < cols as i64 && b < rows as i64 {
                        let x = v[b as usize * cols + a as usize];
                        if x.is_finite() {
                            sum += x;
                            n += 1;
                        }
                    }
                }
                if n > 0 {
                    next.push((j * cols + i, sum / n as f32));
                }
            }
        }
        if next.is_empty() {
            break;
        }
        for (k, x) in next {
            v[k] = x;
        }
    }
}

/// Fill a grid's unknown values (NaN) outward from the known ones, each
/// carrying on the slope of the two known before it in that direction
/// (where there are two; else as `fill`), so a falloff towards a picture's
/// edge carries on past its last good reading. Kept within the measured
/// values' range: a slope carried far could otherwise reach nearly nothing
/// and, as the projection surface's dimmest part, dim every display.
fn extend(v: &mut [f32], cols: usize, rows: usize) {
    let known = v.iter().filter(|x| x.is_finite());
    let lo = known.clone().cloned().fold(f32::MAX, f32::min);
    let hi = known.cloned().fold(f32::MIN, f32::max);
    if lo > hi {
        return;
    }
    loop {
        let mut next = Vec::new();
        for j in 0..rows {
            for i in 0..cols {
                if v[j * cols + i].is_finite() {
                    continue;
                }
                let at = |a: i64, b: i64| {
                    (a >= 0 && b >= 0 && a < cols as i64 && b < rows as i64)
                        .then(|| v[b as usize * cols + a as usize])
                        .filter(|x| x.is_finite())
                };
                let mut sum = 0.0;
                let mut n = 0;
                for (di, dj) in [(-1i64, 0i64), (1, 0), (0, -1), (0, 1)] {
                    let (a, b) = (i as i64 + di, j as i64 + dj);
                    if let Some(x) = at(a, b) {
                        sum += match at(a + di, b + dj) {
                            Some(y) => (2.0 * x - y).max(0.0),
                            None => x,
                        };
                        n += 1;
                    }
                }
                if n > 0 {
                    next.push((j * cols + i, (sum / n as f32).clamp(lo, hi)));
                }
            }
        }
        if next.is_empty() {
            break;
        }
        for (k, x) in next {
            v[k] = x;
        }
    }
}

/// How far apart a projector's primaries must look to the camera for its
/// colour to be matched (`separation`: 1 for red, green and blue the camera
/// tells fully apart, 0 when it sees them alike).
const SEPARATION_LEAST: f64 = 0.05;

/// How far apart the camera sees the three primaries (`P`'s columns): the
/// volume they span against the most they could at their lengths
/// (|det P| / the product of the columns' lengths).
fn separation(p: &M3) -> f64 {
    let det = p[0][0] * (p[1][1] * p[2][2] - p[1][2] * p[2][1])
        - p[0][1] * (p[1][0] * p[2][2] - p[1][2] * p[2][0])
        + p[0][2] * (p[1][0] * p[2][1] - p[1][1] * p[2][0]);
    let len = |j: usize| (p[0][j].powi(2) + p[1][j].powi(2) + p[2][j].powi(2)).sqrt();
    let n = len(0) * len(1) * len(2);
    if n > 0.0 && det.is_finite() {
        det.abs() / n
    } else {
        0.0
    }
}

/// The share of the median below which the projection surface's dimmest
/// part is said: matching everything down to it costs most of the light.
pub const FLOOR_LOW: f32 = 0.4;

/// The mean of each known cell and its known neighbours (3 × 3).
fn smooth(v: &[f32], cols: usize, rows: usize) -> Vec<f32> {
    let mut out = vec![f32::NAN; v.len()];
    for j in 0..rows {
        for i in 0..cols {
            if !v[j * cols + i].is_finite() {
                continue;
            }
            let (mut sum, mut n) = (0.0f32, 0);
            for dj in -1i64..=1 {
                for di in -1i64..=1 {
                    let (a, b) = (i as i64 + di, j as i64 + dj);
                    if a >= 0 && b >= 0 && a < cols as i64 && b < rows as i64 {
                        let x = v[b as usize * cols + a as usize];
                        if x.is_finite() {
                            sum += x;
                            n += 1;
                        }
                    }
                }
            }
            out[j * cols + i] = sum / n as f32;
        }
    }
    out
}

/// Bilinear over the cell grid (cell centres) at camera point `c`.
fn sample(v: &[f32], cols: usize, rows: usize, c: [f64; 2]) -> f32 {
    let fx = (c[0] / CELL as f64 - 0.5).clamp(0.0, (cols - 1) as f64);
    let fy = (c[1] / CELL as f64 - 0.5).clamp(0.0, (rows - 1) as f64);
    let (i, j) = (
        (fx.floor() as usize).min(cols.saturating_sub(2)),
        (fy.floor() as usize).min(rows.saturating_sub(2)),
    );
    let (tx, ty) = ((fx - i as f64) as f32, (fy - j as f64) as f32);
    let at = |i: usize, j: usize| v[j.min(rows - 1) * cols + i.min(cols - 1)];
    let top = at(i, j) * (1.0 - tx) + at(i + 1, j) * tx;
    let bottom = at(i, j + 1) * (1.0 - tx) + at(i + 1, j + 1) * tx;
    top * (1.0 - ty) + bottom * ty
}

/// Work out the match. `inputs` are the fitted projectors' readings (as
/// `fits`), `outs` the displays to make a match for, `to_camera` the canvas
/// (unit square to camera). Err (in words) when it can't be trusted: the
/// camera's exposure moved, its white is at the top of its range, or its
/// response isn't one curve.
pub fn solve_light(
    inputs: &[LightIn],
    fits: &[&Fitted],
    outs: &[LightOut],
    to_camera: &Homography,
) -> Result<LightSolved, String> {
    let first = inputs
        .first()
        .ok_or_else(|| "Nothing was captured for the brightness and colour match.".to_string())?;
    let (cols, rows) = (first.readings.cols, first.readings.rows);
    if inputs
        .iter()
        .any(|p| (p.readings.cols, p.readings.rows) != (cols, rows))
    {
        return Err("The camera's picture changed size during the capture.".into());
    }
    let mut words = Vec::new();
    // The camera's white must be below the top of its range.
    for p in inputs {
        if p.readings.clipped > CLIPPED_MOST {
            return Err(format!(
                "{}'s white is at the top of the camera's range over {:.0}% of its picture, so \
                 how bright it is can't be read. Lower the camera's exposure or gain (or close \
                 its iris a little) and capture again.",
                p.name,
                p.readings.clipped * 100.0
            ));
        }
    }
    // An exposure that follows the picture (it would spoil the response's
    // fit too, so it is looked for first, with a typical camera's gamma).
    for p in inputs {
        let r = p.readings;
        if let Some(d) = r.stripe_drift {
            let w = linear(r.white_level, 2.2);
            let ratio = linear(r.white_level + d, 2.2) / w.max(1e-9);
            // Brighter is an exposure opening up for a darker picture; a
            // little darker is the room's bounce and the lens's flare
            // missing with half the picture dark, so only much darker counts.
            if ratio - 1.0 > EXPOSURE_MOST || 1.0 - ratio > STRIPES_DARKER_MOST {
                return Err(format!(
                    "The camera's exposure followed the picture: where {}'s coarsest stripes lit \
                     it fully, it read {:.0}% {} than in white. Turn off the camera's automatic \
                     exposure, gain and white balance, and capture again.",
                    p.name,
                    (ratio - 1.0).abs() * 100.0,
                    if ratio > 1.0 { "brighter" } else { "darker" }
                ));
            }
        }
    }
    // The camera's response: each projector's fit (made as its frames were
    // read), together: the gamma weighted by their pixels, the worst misfit.
    let fits_read: Vec<Response> = inputs.iter().filter_map(|p| p.readings.response).collect();
    let samples: usize = fits_read.iter().map(|r| r.samples).sum();
    let together = (samples > 0).then(|| Response {
        gamma: fits_read
            .iter()
            .map(|r| r.gamma * r.samples as f64)
            .sum::<f64>()
            / samples as f64,
        misfit: fits_read.iter().map(|r| r.misfit).fold(0.0, f64::max),
        samples,
    });
    let response = match together {
        Some(r) if r.misfit > MISFIT_MOST => {
            return Err(format!(
                "The camera's response to light doesn't follow one curve (it is {:.0}% off at \
                 best): is its exposure automatic, or its picture a \"log\" or HDR mode? Set \
                 it to a plain picture with fixed exposure, gain and white balance, and capture \
                 again.",
                r.misfit * 100.0
            ));
        }
        Some(r) => {
            words.push(format!(
                "The camera's response: a gamma of {:.2}, to within {:.1}% over {} readings.",
                r.gamma,
                r.misfit * 100.0,
                r.samples
            ));
            r
        }
        None => {
            words.push(
                "The camera's response couldn't be measured (too few partly lit pixels in the \
                 stripes): it is taken as a gamma of 2.2, and the brightness may be matched \
                 less well."
                    .into(),
            );
            Response {
                gamma: 2.2,
                misfit: 0.0,
                samples: 0,
            }
        }
    };
    let g = response.gamma;
    let lin3 = |v: [f32; 3]| v.map(|c| linear(c, g));
    let minus = |a: [f64; 3], b: [f64; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    // Each projector's white (above black) per cell, where it reads well.
    let n = cols * rows;
    let mut whites: Vec<Vec<Option<[f64; 3]>>> = Vec::new();
    for p in inputs {
        let r = p.readings;
        let raw: Vec<[f64; 3]> = (0..n)
            .map(|k| minus(lin3(r.white[k]), lin3(r.black[k])))
            .collect();
        let mut ys: Vec<f32> = (0..n)
            .filter(|k| r.lit[*k])
            .map(|k| luminance(raw[k]) as f32)
            .collect();
        let typical = median(&mut ys).unwrap_or(0.0) as f64;
        // Only cells well inside its picture: lit all over, and so are the
        // cells round them (a cell its edge crosses reads less than its light).
        let inside = |k: usize| {
            let (i, j) = ((k % cols) as i64, (k / cols) as i64);
            (-1..=1).all(|dj| {
                (-1..=1).all(|di| {
                    let (a, b) = (i + di, j + dj);
                    a >= 0
                        && b >= 0
                        && a < cols as i64
                        && b < rows as i64
                        && r.lit[b as usize * cols + a as usize]
                })
            })
        };
        whites.push(
            (0..n)
                .map(|k| (inside(k) && luminance(raw[k]) > 0.25 * typical).then_some(raw[k]))
                .collect(),
        );
    }
    // Each one's white's luminance over all the cells: where it reads well
    // (each cell with its neighbours, for the camera's noise), and carried
    // outward from there to its picture's edge (a projector's light changes
    // slowly across its picture). The wall's sum is not smoothed: an
    // overlap's ramp from a bright projector to a dim one may be steep.
    let lums: Vec<Vec<f32>> = whites
        .iter()
        .map(|w| {
            let v: Vec<f32> = w
                .iter()
                .map(|c| c.map_or(f32::NAN, |c| luminance(c) as f32))
                .collect();
            let mut v = smooth(&v, cols, rows);
            extend(&mut v, cols, rows);
            v
        })
        .collect();
    // The exposure: white again against white, and the coarsest stripes'.
    for (p, white) in inputs.iter().zip(&whites) {
        let r = p.readings;
        let mut ratios: Vec<f32> = (0..n)
            .filter_map(|k| {
                let w = white[k]?;
                let a = minus(lin3(r.again[k]), lin3(r.black[k]));
                Some((luminance(a) / luminance(w)) as f32)
            })
            .collect();
        if let Some(ratio) = median(&mut ratios)
            && (ratio as f64 - 1.0).abs() > EXPOSURE_MOST
        {
            return Err(format!(
                "The camera's exposure changed while capturing: {}'s white read {:.0}% {} at \
                 the end than at the start. Turn off the camera's automatic exposure, gain and \
                 white balance, and capture again.",
                p.name,
                (ratio as f64 - 1.0).abs() * 100.0,
                if ratio > 1.0 { "brighter" } else { "darker" }
            ));
        }
    }
    // Where the canvas is, cell by cell.
    let from_camera = to_camera
        .inverse()
        .ok_or_else(|| "The canvas's corners don't make a shape.".to_string())?;
    let centre = |k: usize| {
        [
            ((k % cols) * CELL) as f64 + CELL as f64 / 2.0,
            ((k / cols) * CELL) as f64 + CELL as f64 / 2.0,
        ]
    };
    let in_canvas: Vec<bool> = (0..n)
        .map(|k| {
            let q = from_camera.apply(centre(k));
            (0.0..=1.0).contains(&q[0]) && (0.0..=1.0).contains(&q[1])
        })
        .collect();
    // Colour: each projector's primaries and white (sums over its cells in
    // the canvas, or all its cells when it has too few there).
    // (Whether the feed was opened in colour: whether the camera sees colour
    // well enough is looked at once the primaries are read.)
    let grey_feed = !inputs.iter().all(|p| p.readings.colour);
    let mut colour = !grey_feed;
    let mut prims: Vec<M3> = Vec::new();
    let mut white_of: Vec<[f64; 3]> = Vec::new();
    for (p, white) in inputs.iter().zip(&whites) {
        let r = p.readings;
        let inside: Vec<usize> = (0..n)
            .filter(|k| white[*k].is_some() && in_canvas[*k])
            .collect();
        let cells: Vec<usize> = if inside.len() >= 20 {
            inside
        } else {
            (0..n).filter(|k| white[*k].is_some()).collect()
        };
        let sum = |v: &dyn Fn(usize) -> [f64; 3]| {
            cells.iter().fold([0.0; 3], |a, k| {
                let x = v(*k);
                [a[0] + x[0], a[1] + x[1], a[2] + x[2]]
            })
        };
        let w = sum(&|k| white[k].unwrap_or([0.0; 3]));
        let y = luminance(w).max(1e-12);
        let col = |f: &[[f32; 3]]| sum(&|k| minus(lin3(f[k]), lin3(r.black[k]))).map(|c| c / y);
        let [pr, pg, pb] = [col(&r.red), col(&r.green), col(&r.blue)];
        prims.push([0, 1, 2].map(|c| [pr[c], pg[c], pb[c]]));
        white_of.push(w.map(|c| c / y));
        // Its gamma, from the grey: light = (128/255)^gamma of white's.
        let grey = luminance(col(&r.grey));
        if grey > 0.0 && grey < 1.0 && colour {
            let gamma = grey.ln() / (MID_GREY[0] as f64 / 255.0).ln();
            words.push(format!(
                "{}: its gamma reads {gamma:.2} (the edge blend's gamma should be about that).",
                p.name
            ));
        }
    }
    // A camera that barely tells red, green and blue apart reads every
    // primary nearly the same: P⁻¹ is then mostly noise, and its gains
    // arbitrary. Brightness only, said.
    if colour
        && let Some((k, s)) = prims
            .iter()
            .map(|p| separation(p))
            .enumerate()
            .min_by(|a, b| a.1.total_cmp(&b.1))
        && s < SEPARATION_LEAST
    {
        colour = false;
        log::info!(
            "align: {}'s primaries are {s:.3} apart as the camera sees them: brightness only",
            inputs[k].name
        );
        words.push(
            "The camera doesn't see colour well enough to match colour (its red, green and blue \
             of the projectors look nearly alike): only brightness is matched. A camera with its \
             colour saturation turned up, or another camera, would match colour too."
                .into(),
        );
    }
    let k_n = inputs.len();
    let target = white_of
        .iter()
        .fold([0.0; 3], |a, w| [a[0] + w[0], a[1] + w[1], a[2] + w[2]])
        .map(|c| c / k_n as f64);
    // Per-channel gains: P c = the common white, the largest gain 1.
    let mut channels: Vec<[f64; 3]> = Vec::new();
    for (k, p) in prims.iter().enumerate() {
        let c = if colour {
            inverse(p).map(|i| apply(&i, target))
        } else {
            None
        };
        match c {
            Some(c) if c.iter().all(|v| *v > 0.05) => {
                let top = c.iter().cloned().fold(0.0, f64::max);
                channels.push(c.map(|v| v / top));
            }
            _ => {
                if colour {
                    words.push(format!(
                        "{}'s colour can't reach the others' white: its colour is left as it is.",
                        inputs[k].name
                    ));
                }
                channels.push([1.0; 3]);
            }
        }
    }
    // The matrix: common primaries every projector can make.
    let additive = prims.iter().zip(&white_of).enumerate().all(|(k, (p, w))| {
        let sum = apply(p, [1.0; 3]);
        let off = (0..3).map(|c| (sum[c] - w[c]).abs()).fold(0.0, f64::max);
        if off > 0.05 && colour {
            words.push(format!(
                "{}'s white is {:.0}% off its red, green and blue added (a projector with a \
                 white segment?): no 3 × 3 for it, only per-channel gains.",
                inputs[k].name,
                off * 100.0
            ));
        }
        off <= 0.05
    });
    let matrices: Option<Vec<[f32; 9]>> = (colour && additive)
        .then(|| {
            let mean_primary = |j: usize| {
                let mut t = [0.0; 3];
                for p in &prims {
                    let col = [p[0][j], p[1][j], p[2][j]];
                    let y = luminance(col).max(1e-12);
                    for c in 0..3 {
                        t[c] += col[c] / y / k_n as f64;
                    }
                }
                t
            };
            let t0 = [mean_primary(0), mean_primary(1), mean_primary(2)];
            let made = |lambda: f64| -> Option<Vec<M3>> {
                // Columns moved towards white (each at its own luminance).
                let cols3: Vec<[f64; 3]> = t0
                    .iter()
                    .map(|t| [0, 1, 2].map(|c| (1.0 - lambda) * t[c] + lambda * target[c]))
                    .collect();
                let tm: M3 = [0, 1, 2].map(|c| [cols3[0][c], cols3[1][c], cols3[2][c]]);
                let s = apply(&inverse(&tm)?, target);
                if s.iter().any(|v| *v <= 0.0) {
                    return None;
                }
                let ts: M3 = [0, 1, 2].map(|c| [0, 1, 2].map(|j| tm[c][j] * s[j]));
                let ms: Vec<M3> = prims
                    .iter()
                    .map(|p| inverse(p).map(|i| times(&i, &ts)))
                    .collect::<Option<_>>()?;
                ms.iter()
                    .all(|m| m.iter().flatten().all(|v| *v >= -0.005))
                    .then_some(ms)
            };
            let ms = match made(0.0) {
                Some(ms) => ms,
                None => {
                    let (mut lo, mut hi) = (0.0, 0.9);
                    made(hi)?;
                    for _ in 0..24 {
                        let mid = 0.5 * (lo + hi);
                        if made(mid).is_some() {
                            hi = mid;
                        } else {
                            lo = mid;
                        }
                    }
                    words.push(format!(
                        "The common primaries are {:.0}% of the way to white: as saturated as \
                         every projector can make them.",
                        hi * 100.0
                    ));
                    made(hi)?
                }
            };
            Some(
                ms.iter()
                    .map(|m| {
                        let m = m.map(|row| row.map(|v| v.max(0.0)));
                        let top = m
                            .iter()
                            .map(|row| row.iter().sum::<f64>())
                            .fold(0.0, f64::max)
                            .max(1e-12);
                        let mut out = [0.0f32; 9];
                        for r in 0..3 {
                            for c in 0..3 {
                                out[r * 3 + c] = (m[r][c] / top) as f32;
                            }
                        }
                        out
                    })
                    .collect(),
            )
        })
        .flatten();
    // What each colour choice costs each projector's white.
    let factor = |k: usize, c: Colour| -> f64 {
        let p = &prims[k];
        let base = luminance(apply(p, [1.0; 3])).max(1e-12);
        match c {
            Colour::Off => 1.0,
            Colour::Channels => luminance(apply(p, channels[k])) / base,
            Colour::Matrix => match &matrices {
                Some(ms) => {
                    let m = ms[k];
                    let row = |r: usize| (m[r * 3] + m[r * 3 + 1] + m[r * 3 + 2]) as f64;
                    luminance(apply(p, [row(0), row(1), row(2)])) / base
                }
                None => luminance(apply(p, channels[k])) / base,
            },
        }
    };
    let white_after = |k: usize, c: Colour| -> [f64; 3] {
        let p = &prims[k];
        match (c, &matrices) {
            (Colour::Off, _) => apply(p, [1.0; 3]),
            (Colour::Matrix, Some(ms)) => {
                let m = ms[k];
                let row = |r: usize| (m[r * 3] + m[r * 3 + 1] + m[r * 3 + 2]) as f64;
                apply(p, [row(0), row(1), row(2)])
            }
            _ => apply(p, channels[k]),
        }
    };
    let worst = |c: Colour| {
        (0..k_n)
            .map(|k| delta_e(white_after(k, c), target, target))
            .fold(0.0, f64::max)
    };
    let delta = (
        worst(Colour::Off),
        [
            worst(Colour::Off),
            worst(Colour::Channels),
            worst(Colour::Matrix),
        ],
    );
    // The wall's white per cell of the canvas: before, and per colour
    // choice after its colour correction.
    let mut before = vec![f32::NAN; n];
    let mut after: [Vec<f32>; 3] = std::array::from_fn(|_| vec![f32::NAN; n]);
    for k in 0..n {
        if !in_canvas[k] {
            continue;
        }
        let sh = shares(fits, centre(k));
        let mut known = true;
        let mut b = 0.0;
        let mut a = [0.0; 3];
        for (j, s) in sh.iter().enumerate() {
            if *s <= 0.01 {
                continue;
            }
            let y = lums.get(j).map_or(f32::NAN, |l| l[k]) as f64;
            if !y.is_finite() {
                known = false;
                break;
            }
            b += s * y;
            for c in Colour::ALL {
                a[c.at()] += s * factor(j, c) * y;
            }
        }
        if known && b > 0.0 {
            before[k] = b as f32;
            for c in 0..3 {
                after[c][k] = a[c] as f32;
            }
        }
    }
    if before.iter().all(|v| !v.is_finite()) {
        return Err(
            "No part of the canvas was read well enough for the brightness match: check that \
             the camera sees the projectors clearly."
                .into(),
        );
    }
    // A dimmest part far below the rest: said, with the projector whose
    // light is most of it there.
    let mut warning = None;
    {
        let mut known: Vec<(f32, usize)> = after[Colour::Off.at()]
            .iter()
            .enumerate()
            .filter(|(_, v)| v.is_finite())
            .map(|(k, v)| (*v, k))
            .collect();
        let mut values: Vec<f32> = known.iter().map(|(v, _)| *v).collect();
        let typical = median(&mut values).unwrap_or(0.0);
        known.sort_by(|a, b| a.0.total_cmp(&b.0));
        if let Some(&(low, k)) = known.first()
            && typical > 0.0
            && low < FLOOR_LOW * typical
        {
            let sh = shares(fits, centre(k));
            let most = (0..sh.len()).max_by(|a, b| sh[*a].total_cmp(&sh[*b]));
            let name = most
                .and_then(|j| inputs.get(j))
                .map_or("a projector", |p| p.name.as_str());
            warning = Some(format!(
                "The dimmest part of the projection surface, in {name}'s light, is only {:.0}% as \
                 bright as most of it: matching everything to it would dim every display that \
                 much. Check {name} (its lamp, a shutter, something in the way, its edge past \
                 the screen) or move the canvas off that part, or lower Match.",
                low / typical * 100.0
            ));
        }
    }
    let ratio: [Vec<f32>; 3] = std::array::from_fn(|c| {
        let floor = after[c]
            .iter()
            .filter(|v| v.is_finite())
            .cloned()
            .fold(f32::MAX, f32::min);
        after[c]
            .iter()
            .map(|a| {
                if a.is_finite() {
                    (floor / a).min(1.0)
                } else {
                    f32::NAN
                }
            })
            .collect()
    });
    // Each display's gain at full match over its grid.
    let filled: [Vec<f32>; 3] = std::array::from_fn(|c| {
        let mut v = ratio[c].clone();
        fill(&mut v, cols, rows);
        v
    });
    let projectors: Vec<ProjectorLight> = outs
        .iter()
        .map(|o| {
            let ratio: [Vec<f32>; 3] = std::array::from_fn(|c| {
                let mut v: Vec<f32> = o
                    .points
                    .iter()
                    .map(|p| p.map_or(f32::NAN, |p| sample(&filled[c], cols, rows, p)))
                    .collect();
                fill(&mut v, o.cols, o.rows);
                v.iter()
                    .map(|r| if r.is_finite() { r.min(1.0) } else { 1.0 })
                    .collect()
            });
            ProjectorLight {
                index: o.index,
                cols: o.cols,
                rows: o.rows,
                ratio,
                channels: channels[o.fitted].map(|v| v as f32),
                matrix: matrices.as_ref().map(|m| m[o.fitted]),
            }
        })
        .collect();
    // In words: each one's brightness against the brightest.
    let brightness: Vec<f64> = whites
        .iter()
        .map(|w| {
            let mut ys: Vec<f32> = w.iter().flatten().map(|v| luminance(*v) as f32).collect();
            median(&mut ys).unwrap_or(0.0) as f64
        })
        .collect();
    let top = brightness.iter().cloned().fold(0.0, f64::max);
    if inputs.len() > 1 && top > 0.0 {
        let each: Vec<String> = inputs
            .iter()
            .zip(&brightness)
            .map(|(p, b)| format!("{} {:.0}%", p.name, b / top * 100.0))
            .collect();
        words.push(format!(
            "How bright each projector is, against the brightest: {}.",
            each.join(", ")
        ));
    }
    if grey_feed {
        words.push(
            "The camera gave grey pictures, so only brightness is matched: open it in colour to \
             match colour too."
                .into(),
        );
    }
    Ok(LightSolved {
        response,
        projectors,
        cols,
        rows,
        before,
        after,
        ratio,
        delta_e: delta,
        colour,
        warning,
        words,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A slope carried past the last good readings stays within their
    /// range: a falloff steep at a picture's edge carried over a hole would
    /// otherwise reach nearly nothing and, as the dimmest part, dim every
    /// display.
    #[test]
    fn a_carried_slope_stays_within_the_readings() {
        let n = f32::NAN;
        // A row falling fast, then six unknown cells.
        let mut v = vec![1.0, 0.8, 0.6, n, n, n, n, n, n];
        extend(&mut v, 9, 1);
        assert!(v.iter().all(|x| *x >= 0.6 - 1e-6 && *x <= 1.0), "{v:?}");
        // Within the range the slope still carries (a cell past 0.8, 0.6).
        let mut w = vec![0.2, 0.6, 0.4, n];
        extend(&mut w, 4, 1);
        assert!((w[3] - 0.2).abs() < 1e-6, "{w:?}");
    }
}
