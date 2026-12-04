//! Scene-linear float pictures (OpenEXR): FFmpeg decodes them to floats of
//! linear light; this turns those into what the compositor holds.
//!
//! The rule (`media-and-streams.md`, "EXR"): linear 1.0 is SDR white. The
//! compositor holds sRGB-encoded values, so each channel is put through the
//! sRGB curve (IEC 61966-2-1), continued past 1 for a 16-bit display
//! (`Rgba16Float`, `ImageDepth::Float`), where an HDR display shows it above
//! SDR white (`deep.rs`) and an SDR one clips it at white; for an 8-bit
//! picture (`ImageDepth::Eight`) it is clipped at white here. Negative light
//! and NaN are black, infinity the largest half float. EXR's alpha is
//! premultiplied: it is divided out (the compositor multiplies by alpha).
//!
//! FFmpeg's own conversions (swscale) clip floats at 1, so a picture is read
//! in the decoder's own pixel format at its own size, with no filter, and
//! made smaller here by whole steps (`step`), averaging linear light.

use super::video::ImageDepth;

/// How the samples of a float pixel format lie.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    /// Bytes a sample: 2 (half float) or 4 (float).
    pub bytes: usize,
    /// Planar (each channel a plane of its own), or packed.
    pub planar: bool,
    /// Where red, green, blue and alpha are among the planes or a pixel's
    /// samples (alpha None: opaque; grey: all three the same).
    pub order: [Option<usize>; 4],
    /// Samples a pixel (planes, for a planar format).
    pub channels: usize,
}

/// The layout of an FFmpeg pixel format of floats, little-endian (what
/// FFmpeg's EXR decoder gives), or None for any other.
pub fn layout(pix_fmt: &str) -> Option<Layout> {
    let f = pix_fmt.trim().strip_suffix("le")?;
    let (stem, bytes) = match f.strip_suffix("f32") {
        Some(s) => (s, 4),
        None => (f.strip_suffix("f16")?, 2),
    };
    let (planar, order, channels) = match stem {
        // FFmpeg's planar RGB is G, B, R.
        "gbrp" => (true, [Some(2), Some(0), Some(1), None], 3),
        "gbrap" => (true, [Some(2), Some(0), Some(1), Some(3)], 4),
        "gray" => (true, [Some(0), Some(0), Some(0), None], 1),
        "rgb" => (false, [Some(0), Some(1), Some(2), None], 3),
        "rgba" => (false, [Some(0), Some(1), Some(2), Some(3)], 4),
        "ya" => (false, [Some(0), Some(0), Some(0), Some(1)], 2),
        _ => return None,
    };
    Some(Layout {
        bytes,
        planar,
        order,
        channels,
    })
}

/// Whether a picture of this codec and pixel format is read as scene-linear
/// floats here: an OpenEXR whose format `layout` knows.
pub fn is_linear(codec: &str, pix_fmt: &str) -> bool {
    codec == "exr" && layout(pix_fmt).is_some()
}

impl Layout {
    /// Bytes of a picture `w` x `h`.
    pub fn len(&self, (w, h): (u32, u32)) -> usize {
        w as usize * h as usize * self.channels * self.bytes
    }

    /// Sample `c` (a plane or a place in the pixel) of pixel `i` of `n`.
    fn sample(&self, raw: &[u8], n: usize, i: usize, c: usize) -> f32 {
        let at = if self.planar {
            (c * n + i) * self.bytes
        } else {
            (i * self.channels + c) * self.bytes
        };
        match self.bytes {
            2 => half_to_f32(u16::from_le_bytes([raw[at], raw[at + 1]])),
            _ => f32::from_le_bytes([raw[at], raw[at + 1], raw[at + 2], raw[at + 3]]),
        }
    }

    /// Pixel `i` of `n` as straight-alpha linear RGBA (alpha 1 without one).
    fn pixel(&self, raw: &[u8], n: usize, i: usize) -> [f32; 4] {
        let mut px = [0.0, 0.0, 0.0, 1.0];
        for (k, at) in self.order.iter().enumerate() {
            if let Some(c) = at {
                px[k] = self.sample(raw, n, i, *c);
            }
        }
        px
    }
}

/// The whole step a picture `native` is made smaller by on its way to a
/// display that wants `want` (1: kept as it is): as many whole times as it
/// is larger both ways.
pub fn step(native: (u32, u32), want: (u32, u32)) -> u32 {
    let k = (native.0 / want.0.max(1)).min(native.1 / want.1.max(1));
    k.max(1)
}

/// The size of a picture `native` made smaller by `k` (what is left over
/// at its right and bottom, under `k` pixels, is left out).
pub fn stepped(native: (u32, u32), k: u32) -> (u32, u32) {
    let k = k.max(1);
    ((native.0 / k).max(1), (native.1 / k).max(1))
}

/// A picture of `raw` floats (`layout`, `native` in size) as RGBA of
/// `depth` (`Eight`: bytes; `Float`: half floats, little-endian), made
/// smaller by `k` (`step`) averaging premultiplied linear light, into `out`
/// (sized here). `Sixteen` is not made here: it is taken as `Float`.
pub fn convert(
    raw: &[u8],
    layout: &Layout,
    native: (u32, u32),
    k: u32,
    depth: ImageDepth,
    out: &mut Vec<u8>,
) {
    let k = k.max(1) as usize;
    let (nw, nh) = (native.0 as usize, native.1 as usize);
    let (w, h) = stepped(native, k as u32);
    let (w, h) = (w as usize, h as usize);
    let n = nw * nh;
    let eight = depth == ImageDepth::Eight;
    out.clear();
    out.resize(w * h * 4 * if eight { 1 } else { 2 }, 0);
    if raw.len() < layout.len(native) || nw == 0 || nh == 0 {
        return;
    }
    let tables = tables();
    let px = if eight { 4 } else { 8 };
    // Bands of rows on a few threads (a 1080p frame is about 2 million
    // pixels; one thread is slower than a frame at 25 a second).
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .clamp(1, 8)
        .min(h);
    let band = h.div_ceil(threads.max(1)).max(1);
    let rows = |y0: usize, part: &mut [u8]| {
        let mut at = 0;
        for y in y0..y0 + part.len() / (w * px) {
            for x in 0..w {
                // The average of the k x k pixels, premultiplied as stored.
                let mut sum = [0.0f32; 4];
                for yy in y * k..(y * k + k).min(nh) {
                    for xx in x * k..(x * k + k).min(nw) {
                        let p = layout.pixel(raw, n, yy * nw + xx);
                        for c in 0..4 {
                            sum[c] += sane(p[c]);
                        }
                    }
                }
                let cells = (k * k) as f32;
                let a = (sum[3] / cells).clamp(0.0, 1.0);
                for c in 0..3 {
                    let mut v = sum[c] / cells;
                    // Straight alpha (nothing to divide where it is clear).
                    if a > 0.0 && a < 1.0 {
                        v /= a;
                    }
                    let h = f32_to_half(v.max(0.0));
                    if eight {
                        part[at + c] = tables.eight[usize::from(h)];
                    } else {
                        let e = tables.float[usize::from(h)].to_le_bytes();
                        part[at + 2 * c] = e[0];
                        part[at + 2 * c + 1] = e[1];
                    }
                }
                if eight {
                    part[at + 3] = (a * 255.0).round() as u8;
                } else {
                    let e = f32_to_half(a).to_le_bytes();
                    part[at + 6] = e[0];
                    part[at + 7] = e[1];
                }
                at += px;
            }
        }
    };
    if threads <= 1 {
        rows(0, out);
        return;
    }
    std::thread::scope(|s| {
        for (i, part) in out.chunks_mut(band * w * px).enumerate() {
            let rows = &rows;
            s.spawn(move || rows(i * band, part));
        }
    });
}

/// NaN as 0, infinity as the largest half float, a number as itself.
fn sane(v: f32) -> f32 {
    if v.is_nan() {
        0.0
    } else {
        v.clamp(-HALF_MAX, HALF_MAX)
    }
}

/// The largest finite half float.
pub const HALF_MAX: f32 = 65504.0;

/// The sRGB curve (IEC 61966-2-1), linear light to its encoded value,
/// continued past 1 (where it keeps rising: 4.0 is about 1.79); negative
/// light is 0.
pub fn srgb_encode(v: f32) -> f32 {
    let v = f64::from(v);
    let e = if v.is_nan() || v <= 0.0 {
        0.0
    } else if v <= 0.003_130_8 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    e as f32
}

/// What each half float of linear light is encoded as: an 8-bit code
/// (clipped at white) and a half float (not clipped).
struct Tables {
    eight: Vec<u8>,
    float: Vec<u16>,
}

fn tables() -> &'static Tables {
    static T: std::sync::OnceLock<Tables> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        let mut eight = vec![0u8; 1 << 16];
        let mut float = vec![0u16; 1 << 16];
        for h in 0..=u16::MAX {
            let v = half_to_f32(h);
            let e = srgb_encode(if v.is_finite() { v } else { 0.0 });
            eight[usize::from(h)] = (e.clamp(0.0, 1.0) * 255.0).round() as u8;
            float[usize::from(h)] = f32_to_half(e);
        }
        Tables { eight, float }
    })
}

/// A half float's value.
pub fn half_to_f32(h: u16) -> f32 {
    let sign = if h & 0x8000 != 0 { -1.0f32 } else { 1.0 };
    let exp = i32::from((h >> 10) & 0x1f);
    let man = f32::from(h & 0x3ff);
    match exp {
        0 => sign * man * (2.0f32).powi(-24),
        31 if man == 0.0 => sign * f32::INFINITY,
        31 => f32::NAN,
        _ => sign * (1.0 + man / 1024.0) * (2.0f32).powi(exp - 15),
    }
}

/// The half float nearest `v` (ties to even); past the largest, infinity;
/// NaN a NaN.
pub fn f32_to_half(v: f32) -> u16 {
    let bits = v.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    if v.is_nan() {
        return 0x7e00;
    }
    let a = v.abs();
    if a >= 65520.0 {
        // (65520 and up round to infinity.)
        return sign | 0x7c00;
    }
    if a < f32::from_bits(0x3300_0000) {
        // Rounds to zero (half of the smallest subnormal and under; the
        // tie at exactly 2^-25 goes to even, zero).
        return sign;
    }
    let exp = ((bits >> 23) & 0xff) as i32 - 127;
    if exp < -14 {
        // Subnormal: a whole number of 2^-24, rounded to even.
        let m = a * 16_777_216.0;
        let r = round_even(m) as u16;
        return sign | r;
    }
    // Normal: 10 bits of the 23, rounded to even (a carry may lift the
    // exponent, which is right).
    let man = bits & 0x7f_ffff;
    let mut h = (((exp + 15) as u32) << 10) | (man >> 13);
    let rest = man & 0x1fff;
    if rest > 0x1000 || (rest == 0x1000 && h & 1 == 1) {
        h += 1;
    }
    sign | h as u16
}

fn round_even(m: f32) -> f32 {
    let r = m.round();
    if (m - m.trunc() - 0.5).abs() < f32::EPSILON && r % 2.0 != 0.0 {
        r - 1.0
    } else {
        r
    }
}

#[cfg(test)]
#[path = "linear_tests.rs"]
mod tests;
