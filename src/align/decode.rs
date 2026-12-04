//! From one projector's frames to correspondences: for each camera pixel,
//! which projector pixel lit it, and how surely.
//!
//! Each bit is read from a stripe picture and its inverse: the pixel's bit is
//! whichever was brighter, and the bit is trusted only when the two differ by
//! enough (`Settings::min_contrast` levels and `Settings::ratio` of the
//! pixel's own range). Bits are read coarsest first and the reading stops at
//! the first untrusted one, so a pixel where the finest stripes are too fine
//! for the camera (blurred to grey) still gives its place to within the
//! stripes it could see; the sample is the middle of that range and the fit
//! (`fit.rs`) gets the sub-pixel accuracy from many of them. White and black
//! give the pixel's range where they make sense; where they don't (black
//! brighter than white: the camera's exposure moved, a light came on) the
//! stripe pairs give it, so a reversed white and black never flips a bit.

use super::Frame;
use super::patterns::{Axis, Pattern, bits, from_gray};
use std::collections::HashMap;

/// How strict the decoding is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    /// The least difference, in levels (0-255), between a stripe picture
    /// and its inverse for its bit to be trusted.
    pub min_contrast: u8,
    /// And the least as a share of the pixel's range.
    pub ratio: f32,
    /// The widest range, in projector pixels, a sample may still be given
    /// for (coarser readings are left out).
    pub widest: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            min_contrast: 10,
            ratio: 0.2,
            widest: 16,
        }
    }
}

/// One camera pixel's reading: where it is in the camera, the middle of the
/// range of projector pixels that lit it, and that range's spread (its
/// standard deviation, in projector pixels, the wider axis's).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub cam: [f32; 2],
    pub proj: [f32; 2],
    pub spread: f32,
}

/// What was read for one projector.
#[derive(Clone, Debug, Default)]
pub struct Decoded {
    pub camera: (u32, u32),
    pub projector: (u32, u32),
    pub samples: Vec<Sample>,
    /// Per camera pixel, whether this projector lit it (a reading in both
    /// axes).
    pub lit: Vec<bool>,
    /// The share of the camera's picture that went brighter from black to
    /// white (seen at all).
    pub seen: f32,
    /// What was read of its flat fields, for the brightness and colour
    /// match (`light::read`; None when they weren't captured).
    pub light: Option<super::light::Readings>,
}

/// One projector's frames, by pattern (a pattern that wasn't captured, such
/// as stripes too fine to be seen, is simply missing).
#[derive(Clone, Debug, Default)]
pub struct Captures {
    pub frames: HashMap<Pattern, Frame>,
}

/// Read one axis of one pixel: the Gray bits while they are trusted. Returns
/// the range of projector pixels [lo, hi) it was lit from.
fn read_axis(
    pairs: &[(&[u8], &[u8])],
    i: usize,
    threshold: i32,
    nbits: u8,
    n: u32,
) -> Option<(u32, u32)> {
    let mut g = 0u32;
    let mut depth = 0u8;
    for (on, off) in pairs {
        let d = on[i] as i32 - off[i] as i32;
        if d.abs() < threshold {
            break;
        }
        g = (g << 1) | (d > 0) as u32;
        depth += 1;
    }
    if depth == 0 {
        return None;
    }
    let shift = (nbits - depth) as u32;
    let lo = from_gray(g) << shift;
    let hi = ((from_gray(g) + 1) << shift).min(n);
    (lo < hi).then_some((lo, hi))
}

/// Decode a projector of `projector` pixels from its frames.
pub fn decode(captures: &Captures, projector: (u32, u32), s: &Settings) -> Decoded {
    let Some(white) = captures.frames.get(&Pattern::White) else {
        return Decoded::default();
    };
    let (cw, ch) = (white.width, white.height);
    let same = |f: &&Frame| f.width == cw && f.height == ch;
    let black = captures.frames.get(&Pattern::Black).filter(same);
    // Each axis's pairs, coarsest first, up to the first missing one.
    let pairs = |axis: Axis, n: u32| -> Vec<(&[u8], &[u8])> {
        let mut out = Vec::new();
        for bit in 0..bits(n) {
            let get = |inverse| {
                captures
                    .frames
                    .get(&Pattern::Stripes { axis, bit, inverse })
                    .filter(same)
            };
            match (get(false), get(true)) {
                (Some(a), Some(b)) => out.push((a.luma.as_slice(), b.luma.as_slice())),
                _ => break,
            }
        }
        out
    };
    let cols = pairs(Axis::Columns, projector.0);
    let rows = pairs(Axis::Rows, projector.1);
    let (bx, by) = (bits(projector.0), bits(projector.1));
    let n = (cw * ch) as usize;
    let mut lit = vec![false; n];
    let mut samples = Vec::new();
    let mut brighter = 0usize;
    let min = s.min_contrast as i32;
    for i in 0..n {
        let range_wb = black.map_or(0, |b| white.luma[i] as i32 - b.luma[i] as i32);
        if range_wb >= min {
            brighter += 1;
        }
        // The pixel's range: white over black, or the coarsest pairs'.
        let coarse = cols
            .iter()
            .take(2)
            .chain(rows.iter().take(2))
            .map(|(a, b)| (a[i] as i32 - b[i] as i32).abs())
            .max()
            .unwrap_or(0);
        let range = range_wb.max(coarse);
        if range < min {
            continue;
        }
        let threshold = min.max((s.ratio * range as f32).round() as i32);
        let Some((x0, x1)) = read_axis(&cols, i, threshold, bx, projector.0) else {
            continue;
        };
        let Some((y0, y1)) = read_axis(&rows, i, threshold, by, projector.1) else {
            continue;
        };
        lit[i] = true;
        let widest = (x1 - x0).max(y1 - y0);
        if widest > s.widest {
            continue;
        }
        let (x, y) = ((i as u32 % cw) as f32 + 0.5, (i as u32 / cw) as f32 + 0.5);
        samples.push(Sample {
            cam: [x, y],
            proj: [(x0 + x1) as f32 * 0.5, (y0 + y1) as f32 * 0.5],
            spread: widest as f32 / 12f32.sqrt(),
        });
    }
    Decoded {
        camera: (cw, ch),
        projector,
        samples,
        lit,
        seen: brighter as f32 / n.max(1) as f32,
        light: None,
    }
}
