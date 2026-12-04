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
//! made smaller here to the size wanted (`out_size`), each pixel the
//! average of the linear light it covers (partly covered pixels counted for
//! the part covered). A picture of more than `MAX_PIXELS` is refused in
//! words before FFmpeg is asked: it would be read whole into memory.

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

    /// Row `y` of a picture `nw` x `nh` in `raw`, as premultiplied linear
    /// RGBA (alpha 1 without one; NaN 0, infinity the largest half), into
    /// `row` (`nw` long).
    fn read_row(&self, raw: &[u8], (nw, nh): (usize, usize), y: usize, row: &mut [[f32; 4]]) {
        let b = self.bytes;
        let value = |s: &[u8]| -> f32 {
            sane(match b {
                2 => half_to_f32(u16::from_le_bytes([s[0], s[1]])),
                _ => f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
            })
        };
        for px in row.iter_mut() {
            *px = [0.0, 0.0, 0.0, 1.0];
        }
        if self.planar {
            for (k, at) in self.order.iter().enumerate() {
                let Some(c) = at else { continue };
                let start = ((c * nh + y) * nw) * b;
                let plane = &raw[start..start + nw * b];
                for (px, s) in row.iter_mut().zip(plane.chunks_exact(b)) {
                    px[k] = value(s);
                }
            }
        } else {
            let start = y * nw * self.channels * b;
            let line = &raw[start..start + nw * self.channels * b];
            for (px, p) in row.iter_mut().zip(line.chunks_exact(self.channels * b)) {
                for (k, at) in self.order.iter().enumerate() {
                    if let Some(c) = at {
                        px[k] = value(&p[c * b..]);
                    }
                }
            }
        }
    }
}

/// The most pixels an EXR may have (8K UHD, 7680 x 4320): its frame is read
/// whole, up to 16 bytes a pixel (about 530 MB here).
pub const MAX_PIXELS: u64 = 7680 * 4320;

/// Why a picture of `native` size isn't read (None: it is).
pub fn too_big(native: (u32, u32)) -> Option<String> {
    (u64::from(native.0) * u64::from(native.1) > MAX_PIXELS).then(|| {
        format!(
            "this EXR is {} x {} pixels: NewQ reads EXR pictures of up to 8K (7680 x 4320 pixels' worth); make it smaller",
            native.0, native.1
        )
    })
}

/// The size a picture `native` is made for a display that wants `want`
/// (fitted already, `video::decode_size`): never larger than either.
pub fn out_size(native: (u32, u32), want: (u32, u32)) -> (u32, u32) {
    (native.0.min(want.0).max(1), native.1.min(want.1).max(1))
}

/// For each of `n_out` pixels across, the pixels of `n_in` it covers and
/// how much of each (summing to 1): an area average, partly covered pixels
/// counted for the part covered.
fn spans(n_in: usize, n_out: usize) -> Vec<Vec<(usize, f32)>> {
    let s = n_in as f64 / n_out.max(1) as f64;
    (0..n_out)
        .map(|i| {
            let (a, b) = (i as f64 * s, (i as f64 + 1.0) * s);
            let mut out = Vec::new();
            let mut j = a.floor() as usize;
            while (j as f64) < b && j < n_in {
                let w = (b.min(j as f64 + 1.0) - a.max(j as f64)) / s;
                if w > 1e-9 {
                    out.push((j, w as f32));
                }
                j += 1;
            }
            out
        })
        .collect()
}

/// How many threads a frame is converted on: leaves two cores to the rest
/// (the outputs, the sound), at most 4, at least 1.
fn threads_for(rows: usize) -> usize {
    std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .saturating_sub(2)
        .clamp(1, 4)
        .min(rows.max(1))
}

/// A picture of `raw` floats (`layout`, `native` in size) as RGBA of
/// `depth` (`Eight`: bytes; `Float`: half floats, little-endian), `size`
/// big (`out_size`; each pixel the average of the light it covers), into
/// `out` (sized here). `Sixteen` is not made here: it is taken as `Float`.
pub fn convert(
    raw: &[u8],
    layout: &Layout,
    native: (u32, u32),
    size: (u32, u32),
    depth: ImageDepth,
    out: &mut Vec<u8>,
) {
    let (nw, nh) = (native.0 as usize, native.1 as usize);
    let (w, h) = (size.0.max(1) as usize, size.1.max(1) as usize);
    let eight = depth == ImageDepth::Eight;
    let px = if eight { 4 } else { 8 };
    out.clear();
    out.resize(w * h * px, 0);
    if raw.len() < layout.len(native) || nw == 0 || nh == 0 {
        return;
    }
    let tables = tables();
    let (across, down) = (spans(nw, w), spans(nh, h));
    let same = (nw, nh) == (w, h);
    let rows = |y0: usize, part: &mut [u8]| {
        let mut line = vec![[0.0f32; 4]; nw];
        let mut acc = vec![[0.0f32; 4]; w];
        for (r, dst) in part.chunks_exact_mut(w * px).enumerate() {
            if same {
                // At its own size: each pixel as it is.
                layout.read_row(raw, (nw, nh), y0 + r, &mut line);
                for (a, d) in line.iter().zip(dst.chunks_exact_mut(px)) {
                    encode(a, eight, tables, d);
                }
                continue;
            }
            for a in acc.iter_mut() {
                *a = [0.0; 4];
            }
            for &(j, wy) in &down[y0 + r] {
                layout.read_row(raw, (nw, nh), j, &mut line);
                for (a, span) in acc.iter_mut().zip(&across) {
                    for &(i, wx) in span {
                        let k = wx * wy;
                        let p = &line[i];
                        for c in 0..4 {
                            a[c] += p[c] * k;
                        }
                    }
                }
            }
            for (a, d) in acc.iter().zip(dst.chunks_exact_mut(px)) {
                encode(a, eight, tables, d);
            }
        }
    };
    let threads = threads_for(h);
    let band = h.div_ceil(threads);
    if threads <= 1 {
        rows(0, out);
        return;
    }
    // Each band in a slot of its own, so a band whose thread the system
    // won't give is converted here instead.
    let slots: Vec<std::sync::Mutex<Option<&mut [u8]>>> = out
        .chunks_mut(band * w * px)
        .map(|p| std::sync::Mutex::new(Some(p)))
        .collect();
    let run = |i: usize| {
        let part = slots[i].lock().ok().and_then(|mut p| p.take());
        if let Some(part) = part {
            rows(i * band, part);
        }
    };
    std::thread::scope(|s| {
        for i in 0..slots.len() {
            let run = &run;
            let spawned = std::thread::Builder::new()
                .name("exr-rows".into())
                .spawn_scoped(s, move || run(i));
            if let Err(e) = spawned {
                log::warn!("an EXR frame's thread could not start ({e}); converting it here");
                run(i);
            }
        }
    });
}

/// One pixel of premultiplied linear light `a` into `out` (4 bytes, or 4
/// half floats): alpha divided out, the curve, clipped at white for 8 bits.
fn encode(a: &[f32; 4], eight: bool, tables: &Tables, out: &mut [u8]) {
    let alpha = a[3].clamp(0.0, 1.0);
    for c in 0..3 {
        let mut v = a[c];
        // Straight alpha (nothing to divide where it is clear); a faint
        // alpha can make it huge: the largest half, never infinity.
        if alpha > 0.0 && alpha < 1.0 {
            v /= alpha;
        }
        let h = f32_to_half(v.clamp(0.0, HALF_MAX));
        if eight {
            out[c] = tables.eight[usize::from(h)];
        } else {
            out[2 * c..2 * c + 2].copy_from_slice(&tables.float[usize::from(h)].to_le_bytes());
        }
    }
    if eight {
        out[3] = (alpha * 255.0).round() as u8;
    } else {
        out[6..8].copy_from_slice(&f32_to_half(alpha).to_le_bytes());
    }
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
