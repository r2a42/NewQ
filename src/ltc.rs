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
//! off-speed reads as whichever its frames' length is nearer, and the choice
//! once made changes only when the length has said the other for
//! `FLIP_AFTER` frames in a row, well past the middle (jitter never flips it).
//!
//! What is handed on is checked first: no frame is read until the rate is
//! known (two frame lengths in a row that agree), so the first frame read
//! is never counted at a guessed rate; a frame whose count of ones is odd is
//! a misread (the encoder's polarity bit, 27 or 59, makes it even), unless
//! the source is one that doesn't keep that bit (`PARITY_OFF_AFTER`); and a
//! frame that isn't where the clock should be by now, from the last one read
//! (a bit flipped in the hours, say, that kept the count even), is held back
//! until the next frame confirms it: a real jump is followed one frame late,
//! a misread never.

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
/// Frame lengths measured before a source counting 30 a second is read: their
/// mean says whether it is 29.97 or 30.
const THIRTY_LENGTHS: u32 = 8;
/// 30 and 29.97 counted alike: which it is changes only after this many
/// frames in a row measured past the far side of the middle.
const FLIP_AFTER: u32 = 12;
/// Frames a second either side of which the measure says 29.97 or 30 again
/// once one of them has been chosen (the middle being 29.985).
const SAY_2997: f64 = 29.976;
const SAY_30: f64 = 29.994;
/// A source with this many of its last 16 frames' counts of ones odd doesn't
/// keep the polarity bit (a misread is far rarer): the count is not checked,
/// until `PARITY_ON_AFTER` even ones in a row say it does after all.
const PARITY_OFF_AFTER: u32 = 4;
const PARITY_ON_AFTER: u32 = 50;
/// The most frames on from the last one read that a frame may be, by the
/// time between them, and still be taken as where the clock is now (a
/// dropout of up to about a second); further, it needs confirming.
const MOST_ON: u64 = 30;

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
    /// Frame lengths measured, the last of them, and whether two in a row
    /// have agreed (the rate is known).
    lengths: u32,
    last_len: Option<f64>,
    known: bool,
    /// Frames a second as the frame numbers count (seen at a wrap to 0).
    counted: Option<u8>,
    /// The highest frame number read.
    highest: u8,
    /// 30 counted is 29.97 (once chosen), and the frames in a row that have
    /// measured as the other.
    is_2997: Option<bool>,
    flip: u32,
    /// The count of ones is checked; which of the last 16 frames' counts
    /// were odd (a bit each, the newest at the bottom), and the even ones in
    /// a row.
    parity_on: bool,
    odd_ones: u16,
    evens: u32,
    /// The last frame read (handed on, or held back for want of the rate),
    /// and one that wasn't where the clock should be, waiting for the next
    /// to confirm it.
    taken: Option<(f64, Timecode)>,
    doubt: Option<(f64, Timecode)>,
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
            lengths: 0,
            last_len: None,
            known: false,
            counted: None,
            highest: 0,
            is_2997: None,
            flip: 0,
            parity_on: true,
            odd_ones: 0,
            evens: 0,
            taken: None,
            doubt: None,
        }
    }

    /// Samples read since it began (a `Read::end` this far back was this
    /// many samples ago).
    pub fn samples_seen(&self) -> u64 {
        self.n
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
        let odd = bits.iter().filter(|b| **b).count() % 2 == 1;
        if !self.parity(odd) {
            return None;
        }
        self.frame(tc, flag, at)
    }

    /// Whether a frame whose count of ones is `odd` (or not) is taken. The
    /// count is even (the polarity bit makes it so) unless the source is one
    /// that doesn't keep that bit, which its frames show.
    fn parity(&mut self, odd: bool) -> bool {
        self.odd_ones = (self.odd_ones << 1) | u16::from(odd);
        self.evens = if odd { 0 } else { self.evens.saturating_add(1) };
        if self.odd_ones.count_ones() >= PARITY_OFF_AFTER {
            self.parity_on = false;
        } else if self.evens >= PARITY_ON_AFTER {
            self.parity_on = true;
        }
        !(odd && self.parity_on)
    }

    /// A frame read: learn the rate it runs at from it, and hand it on if
    /// the rate is known and it is where the clock should be (or the frame
    /// before it, held back, is confirmed by it).
    fn frame(&mut self, tc: Timecode, flag: bool, end: f64) -> Option<Read> {
        // After a silence (longer than a dropout ridden through), what was
        // learnt is forgotten: the next source may run at another rate.
        if let Some((last_end, _)) = self.last {
            let len = self
                .frame_len
                .unwrap_or(self.sample_rate / self.nominal_guess());
            if end - last_end > (MOST_ON + 1) as f64 * len {
                self.forget();
            }
        }
        // In a row with the last read (the next frame number, or a wrap to 0
        // a second on): its length counts.
        if let Some((last_end, last_tc)) = self.last {
            let len = end - last_end;
            // A length a frame can have: near the lengths so far, or before
            // there are any, one of any rate at any speed allowed.
            let likely = match self.frame_len {
                Some(f) => len > 0.8 * f && len < 1.25 * f,
                None => {
                    let fps = self.sample_rate / len;
                    fps > 24.0 * SPEED_RANGE.0 && fps < 30.0 * SPEED_RANGE.1
                }
            };
            if next_or_wrap(last_tc, tc) && likely {
                // The mean of the lengths so far, then a running average
                // (that follows varispeed).
                self.lengths = self.lengths.saturating_add(1);
                let weight = (1.0 / f64::from(self.lengths)).max(0.05);
                self.frame_len = Some(match self.frame_len {
                    None => len,
                    Some(f) => f + weight * (len - f),
                });
                // Two in a row that agree say the rate is known; for 30
                // counted (29.97 non-drop or 30, 0.1% apart) the mean of
                // `THIRTY_LENGTHS` says which.
                let agree = self.last_len.is_some_and(|l| (len - l).abs() <= 0.01 * l);
                let thirty = !flag && self.measured().is_some_and(|fps| fps > 27.5);
                if agree && (!thirty || self.lengths >= THIRTY_LENGTHS) {
                    self.known = true;
                }
                self.last_len = Some(len);
            } else {
                self.last_len = None;
            }
        }
        self.last = Some((end, tc));
        // Where the clock should be: on from the last frame taken by the
        // time between them, or from one held back that this confirms.
        let from = [self.taken, self.doubt]
            .into_iter()
            .flatten()
            .find(|(e, t)| self.on_from(*e, *t, end, tc, flag));
        let Some((before_end, before)) = from else {
            self.doubt = Some((end, tc));
            return None;
        };
        self.doubt = None;
        self.taken = Some((end, tc));
        // A wrap to 0 from the frame just before says how many a second
        // (only a rate there is: a misread says nothing).
        let one_on = self
            .frame_len
            .is_some_and(|l| ((end - before_end) / l).round() == 1.0);
        if tc.frames == 0 && tc.seconds != before.seconds && one_on && next_or_wrap(before, tc) {
            let n = before.frames + 1;
            if [24, 25, 30].contains(&n) {
                self.counted = Some(n);
            }
        }
        self.highest = self.highest.max(tc.frames);
        // Not handed on until the rate is known: the first frame read at a
        // guessed rate would be off by the guess.
        if !self.known {
            return None;
        }
        let rate = self.rate_now(flag);
        let drop = flag && rate == Rate::Fps2997;
        Some(Read {
            tc,
            rate,
            drop,
            end,
        })
    }

    /// Start learning the rate again, as at first.
    fn forget(&mut self) {
        self.frame_len = None;
        self.lengths = 0;
        self.last_len = None;
        self.known = false;
        self.counted = None;
        self.highest = 0;
        self.is_2997 = None;
        self.flip = 0;
        self.taken = None;
        self.doubt = None;
    }

    /// Whether `tc`, ending at `end`, is where a clock that was at `was`
    /// (ending at `was_end`) is by now: as many frames on as the time
    /// between them holds, counted at any rate it may be (before the rate is
    /// known: 24, 25 or 30; drop frame by its flag).
    fn on_from(&self, was_end: f64, was: Timecode, end: f64, tc: Timecode, flag: bool) -> bool {
        let len = self
            .frame_len
            .unwrap_or(self.sample_rate / self.nominal_guess());
        let k = ((end - was_end) / len).round();
        if !(1.0..=MOST_ON as f64).contains(&k) {
            return false;
        }
        let k = k as u64;
        let known = self.counted.is_some() || self.highest >= 25;
        let rates: &[Rate] = if flag {
            &[Rate::Fps2997]
        } else if known {
            &[Rate::Fps24, Rate::Fps25, Rate::Fps30][match self.counted {
                Some(24) => 0..1,
                Some(25) => 1..2,
                _ => 2..3,
            }]
        } else {
            &[Rate::Fps24, Rate::Fps25, Rate::Fps30]
        };
        rates.iter().any(|r| was.later(k, *r, flag) == tc)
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
    /// second once a wrap has shown it (else the highest frame number read
    /// and the frames' length); 30 counted is 29.97 if the frames are 0.1%
    /// long (`thirty`).
    fn rate_now(&mut self, drop: bool) -> Rate {
        if drop {
            return Rate::Fps2997;
        }
        let measured = self.measured();
        match self.counted {
            Some(24) => Rate::Fps24,
            Some(25) => Rate::Fps25,
            Some(_) => self.thirty(),
            None if self.highest >= 25 => self.thirty(),
            None => match measured {
                Some(fps) if fps < 24.5 => Rate::Fps24,
                Some(fps) if fps < 27.5 => Rate::Fps25,
                _ => self.thirty(),
            },
        }
    }

    /// 30 counted: 29.97 or 30 by the frames' length, the choice kept until
    /// the length has said the other, well past the middle, `FLIP_AFTER`
    /// frames in a row.
    fn thirty(&mut self) -> Rate {
        let fps = self.measured().unwrap_or(30.0);
        let is_2997 = match self.is_2997 {
            None => fps < (SAY_2997 + SAY_30) / 2.0,
            Some(now) => {
                let other = if now { fps > SAY_30 } else { fps < SAY_2997 };
                self.flip = if other { self.flip + 1 } else { 0 };
                if self.flip >= FLIP_AFTER {
                    self.flip = 0;
                    !now
                } else {
                    now
                }
            }
        };
        self.is_2997 = Some(is_2997);
        if is_2997 { Rate::Fps2997 } else { Rate::Fps30 }
    }
}

/// Whether `tc` is the frame after `was` as any rate counts: the next
/// frame number in the same second, or a wrap to 0 (or to 2, where drop frame
/// leaves 0 and 1 out) a second on.
fn next_or_wrap(was: Timecode, tc: Timecode) -> bool {
    let next_second =
        Timecode::new(was.hours, was.minutes, was.seconds, 0).later(30, Rate::Fps30, false);
    let same = (tc.hours, tc.minutes, tc.seconds) == (was.hours, was.minutes, was.seconds);
    (same && tc.frames == was.frames + 1)
        || (tc.frames <= 2
            && (tc.hours, tc.minutes, tc.seconds)
                == (next_second.hours, next_second.minutes, next_second.seconds))
}

#[cfg(test)]
mod tests;
