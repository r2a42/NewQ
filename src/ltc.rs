//! Linear timecode (LTC, SMPTE 12M): the time as sound, one 80-bit frame per
//! frame of the clock, sent as biphase mark (the level changes at the start of
//! every bit, and also half way through a 1). Each frame ends with a sync word
//! that says where frames begin and which way the tape runs.
//!
//! `Encoder` makes the sound sample by sample, transitions placed exactly
//! where they fall (a bit is seldom a whole number of samples: 29.97 fps at
//! 48 kHz is 1601.6 samples a frame) and smoothed over the sample they fall
//! in. `Decoder` reads it back from any channel at any sample rate: either
//! polarity (biphase mark carries its bits in where the level changes, not
//! in which way), a level that changes, noise, speed within about 10% of
//! the rate (varispeed), dropouts and jumps. User bits are ignored and sent
//! as zeros. Both are pure: tested with the encoder's own samples, no device.
//!
//! What the bits leave open: 29.97 non-drop and 30 are the same bits, told
//! apart only by the frame's measured length (0.1% apart); a source playing
//! off-speed reads as whichever its frames' length is nearer.

use crate::timecode::{Rate, Timecode};

/// Bits in a frame.
pub const BITS: usize = 80;
/// The sync word, bits 64 to 79, the first sent at the top.
const SYNC: u16 = 0b0011_1111_1111_1101;

/// The rate as a fraction (frames a second = `num / den`).
fn fraction(rate: Rate) -> (u64, u64) {
    match rate {
        Rate::Fps24 => (24, 1),
        Rate::Fps25 => (25, 1),
        Rate::Fps2997 => (30_000, 1001),
        Rate::Fps30 => (30, 1),
    }
}

/// The bit that keeps every frame starting with the level going the same way
/// (it makes the count of 1s even): bit 59 at 25 fps, bit 27 otherwise.
fn polarity_bit(rate: Rate) -> usize {
    if rate == Rate::Fps25 { 59 } else { 27 }
}

/// The 80 bits of the frame that says `tc`, bit 0 first. User bits are zero.
pub fn frame_bits(tc: Timecode, rate: Rate, drop: bool) -> [bool; BITS] {
    let mut bits = [false; BITS];
    let mut put = |at: usize, width: usize, value: u8| {
        for i in 0..width {
            bits[at + i] = value >> i & 1 == 1;
        }
    };
    put(0, 4, tc.frames % 10);
    put(8, 2, tc.frames / 10);
    put(16, 4, tc.seconds % 10);
    put(24, 3, tc.seconds / 10);
    put(32, 4, tc.minutes % 10);
    put(40, 3, tc.minutes / 10);
    put(48, 4, tc.hours % 10);
    put(56, 2, tc.hours / 10);
    bits[10] = rate.drops(drop);
    for (i, b) in bits[64..].iter_mut().enumerate() {
        *b = SYNC >> (15 - i) & 1 == 1;
    }
    let ones = bits.iter().filter(|b| **b).count();
    bits[polarity_bit(rate)] = ones % 2 == 1;
    bits
}

/// What a frame's bits say: the time and the drop-frame flag. None when a
/// digit is out of range (a misread).
fn read_bits(bits: &[bool; BITS]) -> Option<(Timecode, bool)> {
    let get = |at: usize, width: usize| -> u8 {
        (0..width).fold(0, |v, i| v | (u8::from(bits[at + i]) << i))
    };
    let digits = [
        (get(0, 4), 9),
        (get(8, 2), 2),
        (get(16, 4), 9),
        (get(24, 3), 5),
        (get(32, 4), 9),
        (get(40, 3), 5),
        (get(48, 4), 9),
        (get(56, 2), 2),
    ];
    if digits.iter().any(|(d, most)| d > most) {
        return None;
    }
    let tc = Timecode::new(
        get(56, 2) * 10 + get(48, 4),
        get(40, 3) * 10 + get(32, 4),
        get(24, 3) * 10 + get(16, 4),
        get(8, 2) * 10 + get(0, 4),
    );
    (tc.hours < 24 && tc.frames < 30).then_some((tc, bits[10]))
}

/// Makes LTC as sound, one sample at a time, from a start position on.
pub struct Encoder {
    rate: Rate,
    drop: bool,
    /// The frame being sent (as `Timecode::count` counts) and its bits.
    count: u64,
    bits: [bool; BITS],
    /// Where in the frame it is, in ticks: a bit is `bit` ticks long and a
    /// sample moves `step` ticks on, both whole numbers, so frames fall
    /// exactly where they should however long they run.
    pos: u64,
    bit: u64,
    step: u64,
    /// The level until the next transition (+1 or -1).
    level: i64,
    amplitude: f32,
    /// Frames sent whole.
    sent: u64,
}

impl Encoder {
    /// LTC from `start` at `rate` for a device running at `sample_rate`, at
    /// half of full scale (-6 dBFS).
    pub fn new(start: Timecode, rate: Rate, drop: bool, sample_rate: u32) -> Encoder {
        let (num, den) = fraction(rate);
        let mut e = Encoder {
            rate,
            drop,
            count: start.count(rate, drop),
            bits: [false; BITS],
            pos: 0,
            // Ticks of 1 / (den * rate * 2) of a bit (the 2 so that half a
            // bit is whole too), a sample being 80 * num * 2 of them.
            bit: den * u64::from(sample_rate.max(1)) * 2,
            step: 80 * num * 2,
            level: -1,
            amplitude: 0.5,
            sent: 0,
        };
        e.bits = frame_bits(Timecode::from_count(e.count, rate, drop), rate, drop);
        e
    }

    /// Run `speed` times as fast (a test's varispeed), from here on.
    #[cfg(test)]
    pub fn set_speed(&mut self, speed: f64) {
        let (num, _) = fraction(self.rate);
        let speed = if speed.is_finite() {
            speed.clamp(0.5, 2.0)
        } else {
            1.0
        };
        self.step = ((80 * num * 2) as f64 * speed).round().max(1.0) as u64;
    }

    /// The peak level, 0 to 1.
    pub fn set_amplitude(&mut self, amplitude: f32) {
        self.amplitude = if amplitude.is_finite() {
            amplitude.clamp(0.0, 1.0)
        } else {
            0.0
        };
    }

    /// Go on from `tc` at once: the frame being sent is cut short (a jump, as
    /// an edit in a recording makes).
    #[cfg(test)]
    pub fn locate(&mut self, tc: Timecode) {
        self.count = tc.count(self.rate, self.drop);
        self.pos = 0;
        self.bits = frame_bits(tc, self.rate, self.drop);
    }

    /// The frame being sent.
    #[cfg(test)]
    pub fn position(&self) -> Timecode {
        Timecode::from_count(self.count, self.rate, self.drop)
    }

    /// Frames sent whole since it began.
    #[cfg(test)]
    pub fn frames_sent(&self) -> u64 {
        self.sent
    }

    /// Where the next transition is, in ticks from the frame's start.
    fn next_edge(&self) -> u64 {
        let i = self.pos / self.bit;
        let into = self.pos % self.bit;
        let half = self.bit / 2;
        if self.bits[i as usize] && into < half {
            i * self.bit + half
        } else {
            (i + 1) * self.bit
        }
    }

    /// The next sample: the level averaged over the time the sample covers.
    pub fn next_sample(&mut self) -> f32 {
        let mut left = self.step;
        let mut sum: i64 = 0;
        while left > 0 {
            let to_edge = self.next_edge() - self.pos;
            if to_edge > left {
                sum += self.level * left as i64;
                self.pos += left;
                left = 0;
            } else {
                sum += self.level * to_edge as i64;
                self.pos += to_edge;
                left -= to_edge;
                self.level = -self.level;
                if self.pos >= self.bit * BITS as u64 {
                    self.pos = 0;
                    self.sent += 1;
                    self.count += 1;
                    let tc = Timecode::from_count(self.count, self.rate, self.drop);
                    // Past midnight the count starts again.
                    self.count = tc.count(self.rate, self.drop);
                    self.bits = frame_bits(tc, self.rate, self.drop);
                }
            }
        }
        (sum as f64 / self.step as f64) as f32 * self.amplitude
    }

    /// Fill `out` with the next samples.
    #[cfg(test)]
    pub fn fill(&mut self, out: &mut [f32]) {
        for s in out {
            *s = self.next_sample();
        }
    }
}

/// A frame read from the sound.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Read {
    /// What the frame says: the frame that ended at `end`.
    pub tc: Timecode,
    pub rate: Rate,
    /// Drop-frame counting (its flag set, at 29.97).
    pub drop: bool,
    /// Where it ended, in samples since the decoder began (fractional: where
    /// the level crossed): the frame after it begins there.
    pub end: f64,
}

impl Read {
    /// The position at `end`: the frame that begins there, one after the frame
    /// read (MTC's reader says two on, for the same reason).
    pub fn now(&self) -> Timecode {
        self.tc.later(1, self.rate, self.drop)
    }
}

/// The fastest and slowest a source may run against its rate.
const SPEED_RANGE: (f64, f64) = (0.88, 1.12);

/// Reads LTC from a channel's samples.
pub struct Decoder {
    sample_rate: f64,
    /// Samples seen.
    n: u64,
    /// A DC blocker's state and its pole.
    dc_x: f32,
    dc_y: f32,
    pole: f32,
    /// The recent peak level, falling away by `fall` a sample.
    envelope: f32,
    fall: f32,
    /// Which side of zero the signal is on (None until it has been on one).
    high: Option<bool>,
    prev: f32,
    /// Where the last transition was (fractional samples).
    last_edge: Option<f64>,
    /// A bit's length in samples, as it has been lately.
    period: f64,
    period_range: (f64, f64),
    /// Half a 1 has come; the other half is next.
    half: bool,
    /// The bits so far, the newest at the bottom, and how many are good.
    reg: u128,
    good: u32,
    /// The last frame read: where it ended and what it said.
    last: Option<(f64, Timecode)>,
    /// A frame's length in samples, averaged over frames read in a row.
    frame_len: Option<f64>,
    /// Frames a second as the frame numbers count (seen at a wrap to 0).
    counted: Option<u8>,
    /// The highest frame number seen.
    highest: u8,
}

impl Decoder {
    pub fn new(sample_rate: u32) -> Decoder {
        let sr = f64::from(sample_rate.max(1));
        // A bit is shortest at 30 fps running fast, longest at 24 running slow.
        let range = (
            sr / (30.0 * 80.0 * SPEED_RANGE.1),
            sr / (24.0 * 80.0 * SPEED_RANGE.0),
        );
        Decoder {
            sample_rate: sr,
            n: 0,
            dc_x: 0.0,
            dc_y: 0.0,
            // About 5 ms: far below LTC's lowest tone (960 Hz).
            pole: (1.0 - 1.0 / (0.005 * sr)) as f32,
            envelope: 0.0,
            // Halves in 10 ms.
            fall: 0.5f64.powf(1.0 / (0.01 * sr)) as f32,
            high: None,
            prev: 0.0,
            last_edge: None,
            period: (range.0 + range.1) / 2.0,
            period_range: range,
            half: false,
            reg: 0,
            good: 0,
            last: None,
            frame_len: None,
            counted: None,
            highest: 0,
        }
    }

    /// Read `samples`, handing each frame read to `out`.
    pub fn feed(&mut self, samples: &[f32], out: &mut impl FnMut(Read)) {
        for &s in samples {
            if let Some(r) = self.push(s) {
                out(r);
            }
        }
    }

    /// One sample; a frame when it completes one.
    pub fn push(&mut self, sample: f32) -> Option<Read> {
        let x = if sample.is_finite() { sample } else { 0.0 };
        let y = x - self.dc_x + self.pole * self.dc_y;
        self.dc_x = x;
        self.dc_y = y;
        let i = self.n;
        self.n += 1;
        self.envelope = y.abs().max(self.envelope * self.fall);
        let threshold = (self.envelope * 0.3).max(1e-3);
        let prev = std::mem::replace(&mut self.prev, y);
        let crossed = match self.high {
            None if y.abs() > threshold => {
                self.high = Some(y > 0.0);
                None
            }
            Some(true) if y < -threshold => Some(-threshold),
            Some(false) if y > threshold => Some(threshold),
            _ => None,
        };
        let level = crossed?;
        self.high = Some(level > 0.0);
        // Where between the two samples it crossed the threshold.
        let span = y - prev;
        let frac = if span.abs() > f32::EPSILON {
            f64::from(((level - prev) / span).clamp(0.0, 1.0))
        } else {
            1.0
        };
        let at = i as f64 - 1.0 + frac;
        let last = self.last_edge.replace(at)?;
        self.interval(at - last, at)
    }

    /// The time between two transitions, ending at `at`.
    fn interval(&mut self, d: f64, at: f64) -> Option<Read> {
        let p = self.period;
        if d < 0.3 * p || d > 1.6 * p {
            // A glitch, or the sound stopped and came back: start again.
            self.half = false;
            self.good = 0;
            return None;
        }
        let (lo, hi) = self.period_range;
        if d < 0.75 * p {
            self.period = (p + 0.1 * (2.0 * d - p)).clamp(lo, hi);
            if self.half {
                self.half = false;
                self.bit(true, at)
            } else {
                self.half = true;
                None
            }
        } else {
            self.period = (p + 0.1 * (d - p)).clamp(lo, hi);
            if self.half {
                // Half a 1 and then a whole bit: out of step.
                self.half = false;
                self.good = 0;
            }
            self.bit(false, at)
        }
    }

    fn bit(&mut self, one: bool, at: f64) -> Option<Read> {
        self.reg = (self.reg << 1) | u128::from(one);
        self.good = self.good.saturating_add(1);
        if self.good < BITS as u32 || (self.reg & 0xFFFF) as u16 != SYNC {
            return None;
        }
        let mut bits = [false; BITS];
        for (i, b) in bits.iter_mut().enumerate() {
            *b = self.reg >> (BITS - 1 - i) & 1 == 1;
        }
        let (tc, flag) = read_bits(&bits)?;
        // A drop-frame clock never shows the numbers it leaves out.
        if flag && !tc.possible(Rate::Fps2997, true) {
            return None;
        }
        Some(self.frame(tc, flag, at))
    }

    /// A frame read: work out the rate it runs at and remember it.
    fn frame(&mut self, tc: Timecode, flag: bool, end: f64) -> Read {
        self.highest = self.highest.max(tc.frames);
        // In a row with the last (the next frame number, or a wrap to 0 a
        // second on): its length counts, and a wrap says how many a second.
        if let Some((last_end, last_tc)) = self.last {
            let len = end - last_end;
            let next_second = Timecode::new(last_tc.hours, last_tc.minutes, last_tc.seconds, 0)
                .later(30, Rate::Fps30, false);
            let in_row_same = tc.frames == last_tc.frames + 1
                && (tc.hours, tc.minutes, tc.seconds)
                    == (last_tc.hours, last_tc.minutes, last_tc.seconds);
            let wrapped = tc.frames <= 2
                && (tc.hours, tc.minutes, tc.seconds)
                    == (next_second.hours, next_second.minutes, next_second.seconds);
            if wrapped && tc.frames == 0 {
                self.counted = Some(last_tc.frames + 1);
            }
            let ratio = len * self.nominal_guess() / self.sample_rate;
            if (in_row_same || wrapped) && ratio > 0.8 && ratio < 1.25 {
                self.frame_len = Some(match self.frame_len {
                    None => len,
                    Some(f) => f + 0.05 * (len - f),
                });
            }
        }
        let rate = self.rate_now(flag);
        let drop = flag && rate == Rate::Fps2997;
        self.last = Some((end, tc));
        Read {
            tc,
            rate,
            drop,
            end,
        }
    }

    /// Frames a second as far as is known (for judging a frame's length).
    fn nominal_guess(&self) -> f64 {
        match self.counted {
            Some(n) => f64::from(n),
            None => self.measured().unwrap_or(25.0),
        }
    }

    /// Frames a second as the frames' length says.
    fn measured(&self) -> Option<f64> {
        self.frame_len
            .filter(|l| *l > 0.0)
            .map(|l| self.sample_rate / l)
    }

    /// The rate: drop frame is 29.97 whatever else; the count of frames a
    /// second once a wrap has shown it (else the highest frame number seen
    /// and the frames' length); 30 counted is 29.97 if the frames are 0.1%
    /// long.
    fn rate_now(&self, drop: bool) -> Rate {
        if drop {
            return Rate::Fps2997;
        }
        let measured = self.measured();
        let thirty = || match measured {
            Some(fps) if fps < 29.985 => Rate::Fps2997,
            _ => Rate::Fps30,
        };
        match self.counted {
            Some(24) => Rate::Fps24,
            Some(25) => Rate::Fps25,
            Some(_) => thirty(),
            None if self.highest >= 25 => thirty(),
            None => match measured {
                Some(fps) if fps < 24.5 => Rate::Fps24,
                Some(fps) if fps < 27.5 => Rate::Fps25,
                Some(_) => thirty(),
                None => Rate::Fps25,
            },
        }
    }
}

#[cfg(test)]
mod tests;
