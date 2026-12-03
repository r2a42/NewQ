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

/// Frames a decoder reads and then holds back at the start, until the rate
/// is known: two frame lengths in a row that agree (the first two frames),
/// and for 30 counted non-drop (29.97 or 30) `THIRTY_LENGTHS` of them.
fn warm_up(rate: Rate, drop: bool) -> usize {
    if rate.nominal() == 30 && !drop {
        THIRTY_LENGTHS as usize + 1
    } else {
        2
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
    /// The rate and counting it was recorded at (the last encoder's).
    rate: (Rate, bool),
}

impl Take {
    fn new() -> Take {
        Take {
            samples: Vec::new(),
            ends: Vec::new(),
            rate: (Rate::Fps25, false),
        }
    }

    /// `n` more samples from `e`, each put through `shape` (its index in the
    /// take, the sample).
    fn record(&mut self, e: &mut Encoder, n: usize, mut shape: impl FnMut(usize, f32) -> f32) {
        self.rate = (e.rate, e.drop);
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
    /// what it said; at most `lost` frames are not read, besides those held
    /// back at the start (`warm_up`).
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
            missed <= lost + 1 + warm_up(self.rate.0, self.rate.1),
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
    // 48 kHz at 25 fps: 24 samples a bit, so a half is 12. The frames before
    // and after it (made by `frame_bits`) let the decoder learn the rate and
    // see it is where the clock is: the frame by hand is read between them.
    let mut hand = [false; BITS];
    hand.copy_from_slice(&bits);
    let at = |f: u8| frame_bits(tc(1, 23, 45, f), Rate::Fps25, false);
    let samples = modulate(&[at(9), at(10), at(11), hand, at(13), at(14)]);
    let mut d = Decoder::new(48_000);
    let mut reads = Vec::new();
    d.feed(&samples, &mut |r| reads.push(r));
    let r = reads
        .iter()
        .find(|r| r.tc == tc(1, 23, 45, 12))
        .expect("the frame by hand is read");
    assert!(!r.drop && r.rate == Rate::Fps25);
    // It ends on a whole frame of samples (1920 at 25 fps): the fourth.
    assert!((r.end - 4.0 * 1920.0).abs() < 1.5, "{}", r.end);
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

/// The rate known before the first frame is handed on: at every rate, the
/// first frame read is counted as the rest are, so a timeline following it
/// never starts and then jumps (at 29.97 non-drop a frame counted at 30
/// would be 3.6 s off at 10 hours).
#[test]
fn the_first_frame_read_is_at_the_rate_of_the_rest() {
    let rates = [
        (Rate::Fps24, false),
        (Rate::Fps25, false),
        (Rate::Fps2997, true),
        (Rate::Fps2997, false),
        (Rate::Fps30, false),
    ];
    for sr in [44_100, 48_000] {
        for (rate, drop) in rates {
            let what = format!("{} at {sr}", rate.label_drop(drop));
            // Rolling in from silence, as a desk starts.
            let mut e = Encoder::new(tc(10, 0, 0, 0), rate, drop, sr);
            let mut take = Take::new();
            take.record(&mut e, sr as usize / 5, |_, _| 0.0);
            take.record(&mut e, sr as usize * 2, |_, s| s);
            let reads = take.decode(sr);
            // (The frames in the silence, and one it cut short.)
            let silent = rate.nominal() as usize / 5 + 1;
            take.check(&reads, silent, &what);
            assert!(!reads.is_empty(), "{what}");
            for r in &reads {
                assert_eq!((r.rate, r.drop), (rate, drop), "{what}: {:?}", r.tc);
            }
            // So the time each says runs on frame by frame from the first.
            let first = reads[0].tc.seconds(rate, drop);
            for (i, r) in reads.iter().enumerate() {
                let want = first + i as f64 * rate.frame_seconds();
                assert!((r.tc.seconds(r.rate, r.drop) - want).abs() < 1e-6, "{what}");
            }
        }
    }
}

/// A 29.97 source a little fast and unsteady (as a tape is): its length sits
/// near the middle between 29.97 and 30 and wanders across it. Once chosen,
/// 29.97 is kept.
#[test]
fn a_wavering_2997_source_is_not_read_as_30_now_and_then() {
    let sr = 48_000;
    let mut e = Encoder::new(tc(1, 0, 0, 0), Rate::Fps2997, false, sr);
    let mut noise = Noise(7);
    let mut take = Take::new();
    for _ in 0..900 {
        // 0.02% fast (29.976 fps), give or take 0.06%, changing every frame.
        e.set_speed(1.0002 + 0.0006 * f64::from(noise.next()));
        take.record(&mut e, 1600, |_, s| s);
    }
    let reads = take.decode(sr);
    assert!(reads.len() > 850, "{} read", reads.len());
    let thirty = reads.iter().filter(|r| r.rate != Rate::Fps2997).count();
    assert_eq!(thirty, 0, "{thirty} of {} read as 30", reads.len());
    // A plain choice by the middle (29.985) of the frames' running average
    // length would have flipped to 30 and back: this source is one that
    // tests the hysteresis.
    let mut avg = None;
    let mut crossings = 0;
    let mut above = false;
    for w in reads.windows(2) {
        let len = w[1].end - w[0].end;
        let a = avg.map_or(len, |a: f64| a + 0.05 * (len - a));
        avg = Some(a);
        let now = f64::from(sr) / a > 29.985;
        crossings += usize::from(now != above);
        above = now;
    }
    assert!(crossings >= 2, "{crossings}: not a test of the hysteresis");
    // A real 30 is still 30, and a source that goes from one to the other
    // is followed once it has said so for a while.
    let mut e = Encoder::new(tc(1, 0, 0, 0), Rate::Fps30, false, sr);
    let mut take = Take::new();
    take.record(&mut e, sr as usize * 3, |_, s| s);
    e.set_speed(30_000.0 / 1001.0 / 30.0);
    take.record(&mut e, sr as usize * 12, |_, s| s);
    let reads = take.decode(sr);
    assert!(reads[..60].iter().all(|r| r.rate == Rate::Fps30));
    assert_eq!(reads.last().unwrap().rate, Rate::Fps2997);
    let flips = reads.windows(2).filter(|w| w[0].rate != w[1].rate).count();
    assert_eq!(flips, 1);
}

/// One decoder, one source and then, after a silence, another at another
/// rate: the second is learnt afresh (nothing read until its rate is known,
/// then every frame at it), as a reader left open between sessions is.
#[test]
fn after_a_silence_a_source_at_another_rate_is_learnt_afresh() {
    let sr = 48_000;
    let pairs = [
        ((Rate::Fps25, false), (Rate::Fps30, false)),
        ((Rate::Fps25, false), (Rate::Fps24, false)),
        ((Rate::Fps30, false), (Rate::Fps2997, false)),
        ((Rate::Fps2997, true), (Rate::Fps25, false)),
    ];
    for ((r1, d1), (r2, d2)) in pairs {
        let what = format!("{} then {}", r1.label_drop(d1), r2.label_drop(d2));
        let mut take = Take::new();
        let mut e = Encoder::new(tc(1, 0, 0, 0), r1, d1, sr);
        take.record(&mut e, sr as usize * 2, |_, s| s);
        take.record(&mut e, sr as usize * 3 / 2, |_, _| 0.0);
        let second = take.samples.len() as f64;
        let mut e = Encoder::new(tc(2, 0, 0, 0), r2, d2, sr);
        take.record(&mut e, sr as usize * 3, |_, s| s);
        let reads = take.decode(sr);
        let after: Vec<_> = reads.iter().filter(|r| r.end > second).collect();
        // Three seconds of it, less the warm-up.
        let most = r2.nominal() as usize * 3;
        assert!(after.len() + 12 >= most, "{what}: {} read", after.len());
        for r in &after {
            assert_eq!((r.rate, r.drop), (r2, d2), "{what}: {}", r.tc);
        }
        for w in after.windows(2) {
            assert_eq!(w[1].tc, w[0].tc.later(1, r2, d2), "{what}");
        }
    }
}

/// The polarity check alone: a frame whose time is right but one of its
/// user bits flipped (the count of ones odd) is not read.
#[test]
fn a_frame_with_its_count_of_ones_odd_is_not_read() {
    let reads = spoiled_take(|b| b[4] = !b[4]);
    let spoiled = tc(1, 0, 0, 0).later(30, Rate::Fps25, false);
    assert!(
        reads.iter().all(|r| r.tc != spoiled),
        "the odd frame was read"
    );
    assert!(
        reads
            .iter()
            .any(|r| r.tc == spoiled.later(1, Rate::Fps25, false))
    );
    assert!(
        reads
            .iter()
            .any(|r| r.tc.later(1, Rate::Fps25, false) == spoiled)
    );
}

/// Biphase mark of `frames` by the textbook, at 25 fps and 48 kHz (12
/// samples a half bit), starting low.
fn modulate(frames: &[[bool; BITS]]) -> Vec<f32> {
    let mut level = 0.7f32;
    let mut samples = Vec::new();
    for bits in frames {
        for &one in bits {
            level = -level;
            samples.extend(std::iter::repeat_n(level, 12));
            if one {
                level = -level;
            }
            samples.extend(std::iter::repeat_n(level, 12));
        }
    }
    samples
}

/// Two seconds of 25 fps frames from 01:00:00:00, frame 30 (01:00:01:05)
/// spoiled by `spoil`, and what the decoder reads of them, with where each
/// one ended.
fn spoiled_take(spoil: impl Fn(&mut [bool; BITS])) -> Vec<Read> {
    let frames: Vec<[bool; BITS]> = (0..50)
        .map(|i| {
            let t = tc(1, 0, 0, 0).later(i, Rate::Fps25, false);
            let mut bits = frame_bits(t, Rate::Fps25, false);
            if i == 30 {
                spoil(&mut bits);
            }
            bits
        })
        .collect();
    let mut d = Decoder::new(48_000);
    let mut reads = Vec::new();
    d.feed(&modulate(&frames), &mut |r| reads.push(r));
    reads
}

/// No read ever says a time the source didn't, and each is where the clock
/// is: a misread frame is not handed on, neither jumping a timeline nor
/// firing a trigger set for the time it would have said.
fn nothing_misread(reads: &[Read], wrong: Timecode) {
    assert!(reads.len() >= 40, "{} read", reads.len());
    for r in reads {
        assert_ne!(r.tc, wrong);
        // 1920 samples a frame: the frame read ended where that frame did.
        let n = (r.end / 1920.0).round() as u64 - 1;
        assert_eq!(
            r.tc,
            tc(1, 0, 0, 0).later(n, Rate::Fps25, false),
            "at {}",
            r.end
        );
    }
    let id = crate::show::CueId(9);
    let mut f = crate::timecode::Follower::default();
    for r in reads {
        let fired = f.advance(&[(id, wrong.later(1, Rate::Fps25, false))], r.now(), r.rate);
        assert!(fired.is_empty(), "fired at {}", r.tc);
    }
}

#[test]
fn a_frame_with_a_bit_flipped_is_not_read() {
    // Bit 41 (the second bit of the minutes' tens): 01:20:01:05. The count of
    // ones is odd: a misread.
    let reads = spoiled_take(|b| b[41] = !b[41]);
    nothing_misread(&reads, tc(1, 20, 1, 5));
}

#[test]
fn a_frame_with_two_bits_flipped_is_held_back_and_dropped() {
    // The hours' 1 and the minutes' 1 both flipped: 00:01:01:05, the count of
    // ones even. It is not where the clock should be, and the next frame
    // doesn't confirm it.
    let reads = spoiled_take(|b| {
        b[48] = !b[48];
        b[32] = !b[32];
    });
    nothing_misread(&reads, tc(0, 1, 1, 5));
}

#[test]
fn a_real_jump_is_followed_one_frame_later() {
    let mut frames: Vec<[bool; BITS]> = (0..30)
        .map(|i| {
            frame_bits(
                tc(1, 0, 0, 0).later(i, Rate::Fps25, false),
                Rate::Fps25,
                false,
            )
        })
        .collect();
    frames.extend((0..20).map(|i| {
        frame_bits(
            tc(5, 0, 0, 0).later(i, Rate::Fps25, false),
            Rate::Fps25,
            false,
        )
    }));
    let mut d = Decoder::new(48_000);
    let mut reads = Vec::new();
    d.feed(&modulate(&frames), &mut |r| reads.push(r));
    let first = reads
        .iter()
        .find(|r| r.tc.hours == 5)
        .expect("the jump read");
    // 05:00:00:00 is held back; 05:00:00:01 confirms it and is read.
    assert_eq!(first.tc, tc(5, 0, 0, 1));
    assert!((first.end - 32.0 * 1920.0).abs() < 2.0, "{}", first.end);
    let after = reads.iter().filter(|r| r.tc.hours == 5).count();
    assert!(after >= 18, "{after}");
}

/// A source that doesn't keep the polarity bit (it leaves it at 0, so half
/// its frames have an odd count of ones) is still read, every frame of it
/// once that is seen.
#[test]
fn a_source_that_leaves_the_polarity_bit_alone_is_read() {
    let frames: Vec<[bool; BITS]> = (0..100)
        .map(|i| {
            let mut bits = frame_bits(
                tc(2, 0, 0, 0).later(i, Rate::Fps25, false),
                Rate::Fps25,
                false,
            );
            bits[59] = false;
            bits
        })
        .collect();
    let mut d = Decoder::new(48_000);
    let mut reads = Vec::new();
    d.feed(&modulate(&frames), &mut |r| reads.push(r));
    assert!(reads.len() >= 85, "{} read", reads.len());
    // Once it has shown itself, every frame after.
    let tail: Vec<_> = reads.iter().filter(|r| r.end > 30.0 * 1920.0).collect();
    for w in tail.windows(2) {
        assert_eq!(w[1].tc, w[0].tc.later(1, Rate::Fps25, false));
    }
}
