use super::*;

fn tc(h: u8, m: u8, s: u8, f: u8) -> Timecode {
    Timecode::new(h, m, s, f)
}

/// A seeded generator of noise (xorshift), so a test is the same every time.
struct Noise(u64);

impl Noise {
    /// Uniform in -1..1.
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 23) as f32 - 1.0
    }
}

/// Bits as text, bit 0 first.
fn bits_text(bits: &[bool; BITS]) -> String {
    bits.iter().map(|b| if *b { '1' } else { '0' }).collect()
}

/// A recording made by the encoder: its samples, and where each whole frame
/// ended (the sample it ended in) with what it said.
struct Take {
    samples: Vec<f32>,
    ends: Vec<(u64, Timecode)>,
}

impl Take {
    fn new() -> Take {
        Take {
            samples: Vec::new(),
            ends: Vec::new(),
        }
    }

    /// `n` more samples from `e`, each put through `shape` (its index in the
    /// take, the sample).
    fn record(&mut self, e: &mut Encoder, n: usize, mut shape: impl FnMut(usize, f32) -> f32) {
        for _ in 0..n {
            let i = self.samples.len();
            let before = (e.frames_sent(), e.position());
            let s = e.next_sample();
            if e.frames_sent() != before.0 {
                self.ends.push((i as u64, before.1));
            }
            self.samples.push(shape(i, s));
        }
    }

    /// Everything the decoder reads from it.
    fn decode(&self, sample_rate: u32) -> Vec<Read> {
        let mut d = Decoder::new(sample_rate);
        let mut reads = Vec::new();
        d.feed(&self.samples, &mut |r| reads.push(r));
        reads
    }

    /// Every read is a frame that ended there (within two samples), saying
    /// what it said; at most `lost` frames are not read. Returns the reads.
    fn check(&self, reads: &[Read], lost: usize, what: &str) {
        for r in reads {
            let near = self
                .ends
                .iter()
                .find(|(i, _)| (*i as f64 - r.end).abs() <= 2.0)
                .unwrap_or_else(|| panic!("{what}: a read at {} where no frame ended", r.end));
            assert_eq!(r.tc, near.1, "{what}: read at {}", r.end);
        }
        // The first frame's first bit has nothing before it to be read
        // against; a frame that ends on the take's last samples can't be seen
        // to (its last transition is the next frame's first).
        let whole = self.samples.len() as u64 - 3;
        let ends = self.ends.iter().filter(|(i, _)| *i < whole).count();
        let missed = ends.saturating_sub(reads.len());
        assert!(
            missed <= lost + 1,
            "{what}: {missed} of {} frames not read",
            self.ends.len()
        );
    }
}

#[test]
fn the_bits_are_smpte_12ms_table() {
    // Worked out by hand from the table, not by `frame_bits`: 01:23:45:12 at
    // 25 fps. Frame units 2, tens 1; seconds 5 and 4; minutes 3 and 2; hours
    // 1 and 0, each least significant bit first, user bits 0, the flags 0,
    // the sync word at the end. 22 ones: the polarity bit (59 at 25) is 0.
    let want = concat!(
        "0100",
        "0000",
        "10",
        "0",
        "0",
        "0000", // frames, drop, colour
        "1010",
        "0000",
        "001",
        "0",
        "0000", // seconds, flag 27
        "1100",
        "0000",
        "010",
        "0",
        "0000", // minutes, flag 43
        "1000",
        "0000",
        "00",
        "0",
        "0",
        "0000",             // hours, flags 58 and 59
        "0011111111111101", // sync
    );
    let bits = frame_bits(tc(1, 23, 45, 12), Rate::Fps25, false);
    assert_eq!(bits_text(&bits), want);
    assert_eq!(read_bits(&bits), Some((tc(1, 23, 45, 12), false)));
    // 00:00:00:03 at 30: two ones and the sync word's 13, odd, so the
    // polarity bit (27 at 30) is set.
    let want = concat!(
        "1100",
        "0000",
        "00",
        "0",
        "0",
        "0000", //
        "0000",
        "0000",
        "000",
        "1",
        "0000", //
        "0000",
        "0000",
        "000",
        "0",
        "0000", //
        "0000",
        "0000",
        "00",
        "0",
        "0",
        "0000", //
        "0011111111111101",
    );
    assert_eq!(
        bits_text(&frame_bits(tc(0, 0, 0, 3), Rate::Fps30, false)),
        want
    );
    // Drop frame sets bit 10, at 29.97 only.
    assert!(frame_bits(tc(0, 0, 0, 3), Rate::Fps2997, true)[10]);
    assert!(!frame_bits(tc(0, 0, 0, 3), Rate::Fps30, true)[10]);
    // Every frame has an even count of ones, so each begins the same way.
    for rate in Rate::ALL {
        for t in [tc(0, 0, 0, 0), tc(23, 59, 59, 23), tc(12, 34, 56, 7)] {
            let ones = frame_bits(t, rate, false).iter().filter(|b| **b).count();
            assert_eq!(ones % 2, 0, "{t} {rate:?}");
        }
    }
}

/// Biphase mark made here, by the textbook, from bits written by hand: a
/// check on the decoder that does not go through the encoder.
#[test]
fn a_frame_modulated_by_hand_is_read() {
    let bits: Vec<bool> = concat!(
        "0100000010000000",
        "1010000000100000",
        "1100000001000000",
        "1000000000000000",
        "0011111111111101",
    )
    .chars()
    .map(|c| c == '1')
    .collect();
    // 48 kHz at 25 fps: 24 samples a bit, so a half is 12.
    let mut level = 0.7f32;
    let mut samples = Vec::new();
    for _ in 0..3 {
        for &one in &bits {
            level = -level;
            samples.extend(std::iter::repeat_n(level, 12));
            if one {
                level = -level;
            }
            samples.extend(std::iter::repeat_n(level, 12));
        }
    }
    let mut d = Decoder::new(48_000);
    let mut reads = Vec::new();
    d.feed(&samples, &mut |r| reads.push(r));
    assert!(!reads.is_empty());
    for r in &reads {
        assert_eq!(r.tc, tc(1, 23, 45, 12));
        assert!(!r.drop);
        // A frame ends on a whole frame of samples (1920 at 25 fps).
        let frames = r.end / 1920.0;
        assert!((frames - frames.round()).abs() * 1920.0 < 1.5, "{}", r.end);
    }
}

#[test]
fn frames_fall_exactly_where_they_should() {
    // 29.97 at 48 kHz is 1601.6 samples a frame: 300 frames are 480,480.
    let mut e = Encoder::new(tc(1, 0, 0, 0), Rate::Fps2997, false, 48_000);
    for _ in 0..480_479 {
        e.next_sample();
    }
    assert_eq!(e.frames_sent(), 299);
    e.next_sample();
    assert_eq!(e.frames_sent(), 300);
    assert_eq!(e.position(), tc(1, 0, 10, 0));
    // 25 fps at 44.1 kHz: 1764 samples a frame, an hour of them.
    let mut e = Encoder::new(tc(0, 0, 0, 0), Rate::Fps25, false, 44_100);
    let mut out = vec![0.0; 1764];
    for _ in 0..25 * 60 {
        e.fill(&mut out);
    }
    assert_eq!(e.frames_sent(), 25 * 60);
    assert_eq!(e.position(), tc(0, 1, 0, 0));
    // The level stays within the amplitude asked for.
    assert!(out.iter().all(|s| s.abs() <= 0.5 + 1e-6));
    assert!(out.iter().any(|s| *s > 0.49) && out.iter().any(|s| *s < -0.49));
}

#[test]
fn every_rate_reads_back_at_every_sample_rate() {
    let rates = [
        (Rate::Fps24, false),
        (Rate::Fps25, false),
        (Rate::Fps2997, true),
        (Rate::Fps2997, false),
        (Rate::Fps30, false),
    ];
    for sr in [44_100, 48_000, 96_000] {
        for (rate, drop) in rates {
            let what = format!("{} at {sr}", rate.label_drop(drop));
            // Across a minute, where drop frame leaves out two numbers.
            let mut e = Encoder::new(tc(0, 0, 57, 0), rate, drop, sr);
            let mut take = Take::new();
            take.record(&mut e, sr as usize * 4, |_, s| s);
            let reads = take.decode(sr);
            take.check(&reads, 0, &what);
            for w in reads.windows(2) {
                assert_eq!(w[1].tc, w[0].tc.later(1, rate, drop), "{what}");
            }
            let last = reads.last().unwrap();
            assert_eq!((last.rate, last.drop), (rate, drop), "{what}");
            assert_eq!(last.now(), last.tc.later(1, rate, drop));
            if drop {
                assert!(reads.iter().any(|r| r.tc == tc(0, 1, 0, 2)), "{what}");
                assert!(!reads.iter().any(|r| r.tc == tc(0, 1, 0, 0)), "{what}");
            }
        }
    }
}

#[test]
fn noise_level_changes_and_either_polarity_are_read() {
    let sr = 48_000;
    for invert in [false, true] {
        let sign = if invert { -1.0 } else { 1.0 };
        // Noise a fifth of the signal.
        let mut e = Encoder::new(tc(10, 0, 0, 0), Rate::Fps25, false, sr);
        let mut noise = Noise(0x9E37_79B9_7F4A_7C15);
        let mut take = Take::new();
        take.record(&mut e, sr as usize * 3, |_, s| {
            sign * s + 0.1 * noise.next()
        });
        take.check(&take.decode(sr), 0, "noisy");
        // The level falls by 20 dB at once, then comes up again.
        let mut e = Encoder::new(tc(10, 0, 0, 0), Rate::Fps30, false, sr);
        let mut noise = Noise(42);
        let mut take = Take::new();
        let n = sr as usize;
        take.record(&mut e, n * 4, |i, s| {
            let gain = match i / n {
                0 => 1.8,
                1 | 2 => 0.16,
                _ => 1.2,
            };
            sign * s * gain + 0.002 * noise.next()
        });
        take.check(&take.decode(sr), 2, "level steps");
        // And slowly, from loud to quiet.
        let mut e = Encoder::new(tc(10, 0, 0, 0), Rate::Fps24, false, sr);
        let mut take = Take::new();
        take.record(&mut e, n * 3, |i, s| {
            sign * s * (1.6 - 1.5 * i as f32 / (3 * n) as f32)
        });
        take.check(&take.decode(sr), 0, "fading");
    }
}

#[test]
fn varispeed_within_ten_percent_is_followed() {
    let sr = 48_000;
    for rate in [Rate::Fps24, Rate::Fps25, Rate::Fps30] {
        for speed in [0.9, 1.1] {
            let mut e = Encoder::new(tc(1, 0, 0, 0), rate, false, sr);
            e.set_speed(speed);
            let mut take = Take::new();
            take.record(&mut e, sr as usize * 3, |_, s| s);
            let reads = take.decode(sr);
            take.check(&reads, 0, &format!("{rate:?} at {speed}"));
            for w in reads.windows(2) {
                assert_eq!(w[1].tc, w[0].tc.later(1, rate, false));
            }
        }
        // A tape speeding up from 8% slow to 8% fast.
        let mut e = Encoder::new(tc(1, 0, 0, 0), rate, false, sr);
        let mut take = Take::new();
        for step in 0..40 {
            e.set_speed(0.92 + 0.16 * f64::from(step) / 39.0);
            take.record(&mut e, sr as usize / 10, |_, s| s);
        }
        take.check(&take.decode(sr), 0, &format!("{rate:?} speeding up"));
    }
}

#[test]
fn a_dropout_and_a_jump_are_read_through() {
    let sr = 44_100;
    let mut e = Encoder::new(tc(0, 10, 0, 0), Rate::Fps25, false, sr);
    let mut take = Take::new();
    take.record(&mut e, sr as usize * 2, |_, s| s);
    // A third of a second of nothing (a cable pulled out), the clock going on.
    take.record(&mut e, sr as usize / 3, |_, _| 0.0);
    take.record(&mut e, sr as usize * 2, |_, s| s);
    // A jump (an edit), part way through a frame.
    take.record(&mut e, 700, |_, s| s);
    e.locate(tc(5, 0, 0, 0));
    take.record(&mut e, sr as usize * 2, |_, s| s);
    let reads = take.decode(sr);
    // Frames around the dropout and the jump may be lost, none misread.
    take.check(&reads, 12, "dropout and jump");
    let dropout_end = (sr as usize * 2 + sr as usize / 3) as f64;
    assert!(
        reads
            .iter()
            .any(|r| r.end > dropout_end && r.end < dropout_end + 0.2 * f64::from(sr)),
        "read again within a few frames of the sound coming back"
    );
    let after = reads.iter().filter(|r| r.tc.hours == 5).count();
    assert!(after >= 2 * 25 - 3, "{after} frames read after the jump");
    assert_eq!(reads.last().unwrap().tc.hours, 5);
}
