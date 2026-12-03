//! Speaker processing's sums: EQ bands, the delay for lining up speakers, the
//! limiter and the ducker. Everything that allocates (`new`) runs off the
//! audio thread; `process` and friends only read and write what is already
//! there. Pure, and tested on their own sums (`dsp_tests.rs`).

use crate::show::{EqBand, EqKind};

/// One EQ band's coefficients (RBJ's cookbook, worked out in f64).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

impl Biquad {
    /// The band at `rate`, or None when it changes nothing.
    pub fn of(band: &EqBand, rate: u32) -> Option<Biquad> {
        if !band.acts() {
            return None;
        }
        let rate = f64::from(rate.max(1));
        // Kept below Nyquist, and above nothing (a band set past the top of a
        // slow device is at its top).
        let f0 = f64::from(band.freq).min(rate * 0.49).max(1.0);
        let gain = f64::from(band.gain_db).clamp(-48.0, 48.0);
        let q = if band.q.is_finite() && band.q > 0.0 {
            f64::from(band.q).clamp(0.05, 50.0)
        } else {
            1.0
        };
        let w = std::f64::consts::TAU * f0 / rate;
        let (sin, cos) = w.sin_cos();
        let shelf_alpha = sin / 2.0 * std::f64::consts::SQRT_2;
        let filter_alpha = sin / (2.0 * std::f64::consts::FRAC_1_SQRT_2);
        let a = 10f64.powf(gain / 40.0);
        let (b, d) = match band.kind {
            EqKind::Peak => {
                let alpha = sin / (2.0 * q);
                (
                    [1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a],
                    [1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a],
                )
            }
            EqKind::LowShelf => {
                let k = 2.0 * a.sqrt() * shelf_alpha;
                (
                    [
                        a * ((a + 1.0) - (a - 1.0) * cos + k),
                        2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
                        a * ((a + 1.0) - (a - 1.0) * cos - k),
                    ],
                    [
                        (a + 1.0) + (a - 1.0) * cos + k,
                        -2.0 * ((a - 1.0) + (a + 1.0) * cos),
                        (a + 1.0) + (a - 1.0) * cos - k,
                    ],
                )
            }
            EqKind::HighShelf => {
                let k = 2.0 * a.sqrt() * shelf_alpha;
                (
                    [
                        a * ((a + 1.0) + (a - 1.0) * cos + k),
                        -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
                        a * ((a + 1.0) + (a - 1.0) * cos - k),
                    ],
                    [
                        (a + 1.0) - (a - 1.0) * cos + k,
                        2.0 * ((a - 1.0) - (a + 1.0) * cos),
                        (a + 1.0) - (a - 1.0) * cos - k,
                    ],
                )
            }
            EqKind::LowPass => (
                [(1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0],
                [1.0 + filter_alpha, -2.0 * cos, 1.0 - filter_alpha],
            ),
            EqKind::HighPass => (
                [(1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0],
                [1.0 + filter_alpha, -2.0 * cos, 1.0 - filter_alpha],
            ),
            EqKind::Other(_) => return None,
        };
        Some(Biquad {
            b0: b[0] / d[0],
            b1: b[1] / d[0],
            b2: b[2] / d[0],
            a1: d[1] / d[0],
            a2: d[2] / d[0],
        })
    }

    #[cfg(test)]
    /// Its gain (dB) at `hz`, worked out from the coefficients.
    pub fn response_db(&self, hz: f64, rate: u32) -> f64 {
        let w = std::f64::consts::TAU * hz / f64::from(rate);
        let (z1, z2) = ((-w).cos(), (-w).sin());
        let (z2r, z2i) = ((-2.0 * w).cos(), (-2.0 * w).sin());
        let num = (
            self.b0 + self.b1 * z1 + self.b2 * z2r,
            self.b1 * z2 + self.b2 * z2i,
        );
        let den = (
            1.0 + self.a1 * z1 + self.a2 * z2r,
            self.a1 * z2 + self.a2 * z2i,
        );
        let mag = (num.0.hypot(num.1)) / den.0.hypot(den.1);
        20.0 * mag.log10()
    }

    /// One sample through, with that channel's memory `z`.
    #[inline]
    pub fn run(&self, x: f64, z: &mut [f64; 2]) -> f64 {
        let y = self.b0 * x + z[0];
        z[0] = self.b1 * x - self.a1 * y + z[1];
        z[1] = self.b2 * x - self.a2 * y;
        y
    }
}

/// Write `v` through `buf` a page at a time, off the audio thread, so the
/// system has really given the memory before the audio thread first uses it
/// (zeroed memory it hasn't yet can cost a page fault on the first write).
pub fn touch<T: Copy>(buf: &mut [T], v: T) {
    for x in buf.iter_mut().step_by(512) {
        // SAFETY: `x` is a valid, aligned, exclusive reference.
        unsafe { std::ptr::write_volatile(x, v) };
    }
}

/// A filter memory this small is nothing: flushed to 0, so silence after a
/// sound never leaves the sums in the slow denormal range.
const TINY: f64 = 1e-30;

/// The EQ of a strip: its bands and each channel's memory of each.
pub struct Eq {
    /// The bands that change the sound: (its place among the show's bands,
    /// its kind, its coefficients).
    bands: Vec<(usize, EqKind, Biquad)>,
    /// `bands.len()` per channel, channel by channel.
    z: Vec<[f64; 2]>,
    width: usize,
}

impl Eq {
    /// None when no band changes anything.
    pub fn new(bands: &[EqBand], rate: u32, width: usize) -> Option<Eq> {
        let bands: Vec<(usize, EqKind, Biquad)> = bands
            .iter()
            .take(crate::show::buses::MAX_EQ_BANDS)
            .enumerate()
            .filter_map(|(i, b)| Biquad::of(b, rate).map(|q| (i, b.kind, q)))
            .collect();
        (!bands.is_empty()).then(|| Eq {
            z: vec![[0.0; 2]; bands.len() * width],
            bands,
            width,
        })
    }

    pub fn touch(&mut self) {
        touch(&mut self.z, [0.0; 2]);
    }

    /// Run `frames` interleaved frames through, in place. A sample that isn't
    /// a number (an effect gone wrong upstream) is silence, and a memory that
    /// stops being one is cleared, so one bad sample can't silence the strip
    /// for the rest of the show.
    pub fn process(&mut self, buf: &mut [f32], frames: usize) {
        let (n, w) = (self.bands.len(), self.width);
        for f in buf.chunks_exact_mut(w).take(frames) {
            for (c, s) in f.iter_mut().enumerate() {
                let z = &mut self.z[c * n..(c + 1) * n];
                let mut x = if s.is_finite() { f64::from(*s) } else { 0.0 };
                for ((_, _, b), z) in self.bands.iter().zip(z.iter_mut()) {
                    x = b.run(x, z);
                    for m in z.iter_mut() {
                        if !m.is_finite() || m.abs() < TINY {
                            *m = 0.0;
                        }
                    }
                }
                if !x.is_finite() {
                    x = 0.0;
                    z.fill([0.0; 2]);
                }
                *s = x as f32;
            }
        }
    }

    /// Carry on with `old`'s memory for each band that is the same band (its
    /// place and kind) as before, for as many channels: a band switched on or
    /// off, or one changed, leaves the others' sound as it was.
    pub fn adopt(&mut self, old: &mut Eq) {
        if old.width != self.width {
            return;
        }
        let (n, m) = (self.bands.len(), old.bands.len());
        for (i, (slot, kind, _)) in self.bands.iter().enumerate() {
            let Some(j) = old
                .bands
                .iter()
                .position(|(s, k, _)| s == slot && k == kind)
            else {
                continue;
            };
            for c in 0..self.width {
                self.z[c * n + i] = old.z[c * m + j];
            }
        }
    }

    #[cfg(test)]
    pub fn memory(&self) -> &[[f64; 2]] {
        &self.z
    }
}

/// A delay of whole samples on every channel of a strip.
pub struct Delay {
    /// Interleaved, `cap` frames.
    ring: Vec<f32>,
    cap: usize,
    pos: usize,
    delay: usize,
    width: usize,
}

impl Delay {
    /// `ms` at `rate`, rounded to the nearest sample; None for no delay.
    pub fn new(ms: f32, rate: u32, width: usize) -> Option<Delay> {
        let delay = (f64::from(ms) * f64::from(rate) / 1000.0).round() as usize;
        if delay == 0 || width == 0 {
            return None;
        }
        let cap = (delay + 1).next_power_of_two().max(1024);
        Some(Delay {
            ring: vec![0.0; cap * width],
            cap,
            pos: 0,
            delay,
            width,
        })
    }

    pub fn touch(&mut self) {
        touch(&mut self.ring, 0.0);
    }

    #[cfg(test)]
    pub fn samples(&self) -> usize {
        self.delay
    }

    pub fn process(&mut self, buf: &mut [f32], frames: usize) {
        let w = self.width;
        for f in buf.chunks_exact_mut(w).take(frames) {
            let write = self.pos * w;
            let read = ((self.pos + self.cap - self.delay) % self.cap) * w;
            for (c, s) in f.iter_mut().enumerate() {
                self.ring[write + c] = *s;
                *s = self.ring[read + c];
            }
            self.pos = (self.pos + 1) % self.cap;
        }
    }

    /// Carry on with what `old` holds (a change of delay keeps the sound
    /// that is in it, read from the new distance): as it is if the ring is the
    /// same size, else the frames the new delay will read, copied in order.
    pub fn adopt(&mut self, old: &mut Delay) {
        if old.width != self.width {
            return;
        }
        if old.cap == self.cap {
            std::mem::swap(&mut self.ring, &mut old.ring);
            self.pos = old.pos;
            return;
        }
        let w = self.width;
        let keep = old.cap.min(self.cap).min(self.delay + 1);
        for i in 0..keep {
            let from = (old.pos + old.cap - keep + i) % old.cap;
            self.ring[i * w..(i + 1) * w].copy_from_slice(&old.ring[from * w..(from + 1) * w]);
        }
        self.pos = keep % self.cap;
    }
}

/// How far ahead the limiter looks (seconds): the sound is held back this
/// much, less a sample, while it is on.
pub const LOOKAHEAD: f64 = 0.0015;

/// A brickwall limiter that looks ahead: the gain each sample needs is the
/// least over the window it is in (a sliding minimum, so the gain is down by
/// the time the peak is played), smoothed by an average over the same window
/// (each value of which is at most what the peak needs), then let go at its
/// release. The channels share one gain. Each sample costs the same whatever
/// the window (a running minimum and a running sum).
pub struct Limiter {
    threshold: f32,
    release: f32,
    len: usize,
    width: usize,
    /// The running minimum of the last `len` needs: (sample number, need),
    /// a ring of `len` slots from `head`, `count` of them in use, rising.
    mins: Vec<(u64, f32)>,
    head: usize,
    count: usize,
    /// The sliding minimum of the last `len` samples, and their sum.
    least: Vec<f32>,
    sum: f64,
    /// The sound held back by `len - 1` frames, interleaved.
    held: Vec<f32>,
    /// Samples seen.
    n: u64,
    gain: f32,
}

impl Limiter {
    pub fn new(threshold_db: f32, release_ms: f32, rate: u32, width: usize) -> Limiter {
        let len = ((LOOKAHEAD * f64::from(rate)).round() as usize).max(2);
        let release_s = if release_ms.is_finite() {
            f64::from(release_ms).clamp(1.0, 5000.0) / 1000.0
        } else {
            0.1
        };
        let threshold_db = if threshold_db.is_finite() {
            threshold_db.clamp(-60.0, 0.0)
        } else {
            0.0
        };
        let width = width.max(1);
        Limiter {
            threshold: 10f32.powf(threshold_db / 20.0),
            release: (-1.0 / (release_s * f64::from(rate.max(1)))).exp() as f32,
            len,
            width,
            mins: vec![(0, 1.0); len],
            head: 0,
            count: 0,
            least: vec![1.0; len],
            sum: len as f64,
            held: vec![0.0; (len - 1) * width],
            n: 0,
            gain: 1.0,
        }
    }

    pub fn touch(&mut self) {
        touch(&mut self.held, 0.0);
        touch(&mut self.least, 1.0);
    }

    /// How many frames it holds the sound back.
    #[cfg(test)]
    pub fn latency(&self) -> usize {
        self.len - 1
    }

    /// The least need over the last `len` samples, `need` the newest.
    fn running_min(&mut self, need: f32) -> f32 {
        let len = self.len;
        let n = self.n;
        // Out of the window at the front.
        while self.count > 0 && self.mins[self.head].0 + len as u64 <= n {
            self.head = (self.head + 1) % len;
            self.count -= 1;
        }
        // No longer the least at the back.
        while self.count > 0 {
            let back = (self.head + self.count - 1) % len;
            if self.mins[back].1 >= need {
                self.count -= 1;
            } else {
                break;
            }
        }
        let at = (self.head + self.count) % len;
        self.mins[at] = (n, need);
        self.count += 1;
        self.mins[self.head].1
    }

    pub fn process(&mut self, buf: &mut [f32], frames: usize) {
        let (w, len) = (self.width, self.len);
        let hold = len - 1;
        for f in buf.chunks_exact_mut(w).take(frames) {
            // A sample that isn't a number is silence.
            let mut peak = 0.0f32;
            for s in f.iter_mut() {
                if !s.is_finite() {
                    *s = 0.0;
                }
                peak = peak.max(s.abs());
            }
            let need = if peak > self.threshold {
                self.threshold / peak
            } else {
                1.0
            };
            let least = self.running_min(need);
            let slot = (self.n % len as u64) as usize;
            self.sum += f64::from(least) - f64::from(self.least[slot]);
            self.least[slot] = least;
            // Worked out again from the ring once a window, so the running
            // sum never drifts.
            if slot == len - 1 {
                self.sum = self.least.iter().map(|v| f64::from(*v)).sum();
            }
            let smooth = (self.sum / len as f64) as f32;
            // Never above what the window needs; back up by the release.
            self.gain = if smooth < self.gain {
                smooth
            } else {
                smooth + (self.gain - smooth) * self.release
            };
            // The frame `len - 1` ago comes out, this one goes in.
            let h = (self.n % hold as u64) as usize * w;
            for (c, s) in f.iter_mut().enumerate() {
                let out = self.held[h + c];
                self.held[h + c] = *s;
                *s = out * self.gain;
            }
            self.n += 1;
        }
    }

    pub fn adopt(&mut self, old: &mut Limiter) {
        if old.len == self.len && old.width == self.width {
            std::mem::swap(&mut self.mins, &mut old.mins);
            std::mem::swap(&mut self.least, &mut old.least);
            std::mem::swap(&mut self.held, &mut old.held);
            self.head = old.head;
            self.count = old.count;
            self.sum = old.sum;
            self.n = old.n;
            self.gain = old.gain;
        }
    }
}

/// Turns a strip down while another bus is louder than a threshold: the level
/// moves in dB, going down by `amount` over the attack time and back up over
/// the release. The key counts as loud for `DUCK_HOLD` after it last was (no
/// flutter in a voice's pauses), and as silent once its bus hasn't been mixed
/// for `KEY_STALE` (its device was lost, or it was taken away).
pub struct Ducker {
    amount: f32,
    down_per_sample: f32,
    up_per_sample: f32,
    threshold: f32,
    hold: usize,
    held: usize,
    stale_after: usize,
    stale: usize,
    last_beat: Option<u32>,
    /// Where it is now (dB, 0 or below).
    pub db: f32,
    gain: f32,
}

impl Ducker {
    pub fn new(d: &crate::show::Duck, rate: u32) -> Ducker {
        let finite = |v: f32, or: f32| if v.is_finite() { v } else { or };
        let amount = finite(d.amount_db, 12.0).abs().min(96.0);
        let per = |ms: f32| {
            let s = (finite(ms, 50.0).max(0.0) / 1000.0) * rate.max(1) as f32;
            if s < 1.0 { f32::INFINITY } else { amount / s }
        };
        let samples = |secs: f64| (secs * f64::from(rate.max(1))) as usize;
        Ducker {
            amount,
            down_per_sample: per(d.attack_ms),
            up_per_sample: per(d.release_ms),
            threshold: 10f32.powf(finite(d.threshold_db, -40.0).min(0.0) / 20.0),
            hold: samples(super::mixer::DUCK_HOLD),
            held: 0,
            stale_after: samples(super::mixer::KEY_STALE),
            stale: 0,
            last_beat: None,
            db: 0.0,
            gain: 1.0,
        }
    }

    /// Turn `frames` frames down as the key's level asks: `key` is a gain
    /// (the loudest it was in its last buffer) and `beat` counts its buffers.
    pub fn process(&mut self, buf: &mut [f32], frames: usize, width: usize, key: f32, beat: u32) {
        if self.last_beat == Some(beat) {
            self.stale = self.stale.saturating_add(frames);
        } else {
            self.stale = 0;
            self.last_beat = Some(beat);
        }
        let loud = self.stale <= self.stale_after && key >= self.threshold;
        if loud {
            self.held = self.hold;
        }
        for f in buf.chunks_exact_mut(width.max(1)).take(frames) {
            let target = if loud {
                -self.amount
            } else if self.held > 0 {
                self.held -= 1;
                -self.amount
            } else {
                0.0
            };
            if self.db != target {
                self.db = if self.db > target {
                    (self.db - self.down_per_sample).max(target)
                } else {
                    (self.db + self.up_per_sample).min(target)
                };
                self.gain = 10f32.powf(self.db / 20.0);
            }
            if self.gain != 1.0 {
                for s in f {
                    *s *= self.gain;
                }
            }
        }
    }

    pub fn adopt(&mut self, old: &Ducker) {
        self.db = old.db.max(-self.amount);
        self.gain = 10f32.powf(self.db / 20.0);
        self.held = old.held;
        self.stale = old.stale;
        self.last_beat = old.last_beat;
    }
}

#[cfg(test)]
#[path = "dsp_tests.rs"]
mod tests;
