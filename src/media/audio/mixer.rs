//! What a device's callback does with its voices: mix them, straight into the
//! device's buffer, or through the buses and the audio outputs' processing
//! (`Strip`s) when the show has any.
//!
//! The voices that go straight to the device are always mixed as they were
//! before there were buses: over the whole buffer, one after the other, into
//! the device's buffer (`mixing_without_buses_is_the_same_sample_for_sample_as_before`,
//! `an_unused_bus_changes_no_sample_of_the_other_cues`). Only then are the
//! strips' voices mixed, in blocks of at most `BLOCK` frames, run through
//! their strips and added in (a silent sample adds nothing, not even a sign).
//! Strips are built off the audio thread (`AudioOut::set_mixing`), sent over a
//! channel and swapped in; what they replace goes to the janitor thread to be
//! freed. Nothing here allocates, locks or waits.

use super::dsp::{Delay, Ducker, Eq, Limiter, touch};
use super::{MixVoice, mix_voice};
use crate::show::{AudioOutputId, BusId, Processing};
use crossbeam_channel::{Receiver, Sender, TrySendError};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// What the janitor frees off the audio thread (held only to be dropped there).
#[allow(clippy::large_enum_variant, dead_code)]
pub(super) enum Garbage {
    Voice(MixVoice),
    Strips(Vec<Strip>),
}

/// Where the audio thread puts what it lets go of: a bounded channel (its
/// slots are made beforehand, so sending never allocates) to the janitor
/// thread, and a few places to keep what doesn't fit until the next buffer.
/// If there is no janitor (its thread couldn't be started) or no room at
/// all, it is leaked rather than freed on the audio thread.
pub(super) struct Bin {
    tx: Sender<Garbage>,
    held: Vec<Garbage>,
}

/// Slots in the janitor's channel, and what is kept back when it is full.
const BIN_SLOTS: usize = 256;
const BIN_HELD: usize = 64;

impl Bin {
    pub(super) fn new() -> Bin {
        let (tx, rx) = crossbeam_channel::bounded::<Garbage>(BIN_SLOTS);
        let _ = std::thread::Builder::new()
            .name("audio-janitor".into())
            .spawn(move || while rx.recv().is_ok() {});
        Bin {
            tx,
            held: Vec::with_capacity(BIN_HELD),
        }
    }

    /// A bin whose janitor is the test.
    #[cfg(test)]
    pub(super) fn for_test() -> (Bin, Receiver<Garbage>) {
        let (tx, rx) = crossbeam_channel::bounded::<Garbage>(BIN_SLOTS);
        (
            Bin {
                tx,
                held: Vec::with_capacity(BIN_HELD),
            },
            rx,
        )
    }

    pub(super) fn throw(&mut self, g: Garbage) {
        match self.tx.try_send(g) {
            Ok(()) => {}
            Err(TrySendError::Full(g)) if self.held.len() < self.held.capacity() => {
                self.held.push(g)
            }
            Err(TrySendError::Full(g) | TrySendError::Disconnected(g)) => std::mem::forget(g),
        }
    }

    /// Send on what was kept back.
    fn retry(&mut self) {
        while let Some(g) = self.held.pop() {
            match self.tx.try_send(g) {
                Ok(()) => {}
                Err(TrySendError::Full(g)) => {
                    self.held.push(g);
                    return;
                }
                Err(TrySendError::Disconnected(g)) => std::mem::forget(g),
            }
        }
    }
}

/// The most frames a strip works on at once: a longer buffer's strips are
/// run in parts this long.
pub(super) const BLOCK: usize = 1024;

/// The widest a voice can write: a voice with nowhere to go (its bus is gone)
/// is mixed into this many channels and thrown away.
const NOWHERE_WIDTH: usize = 64;

/// How many voices a device mixes at most; more wait their turn in the
/// channel (the list is never grown on the audio thread).
const MOST_VOICES: usize = 512;

/// How long the key of a ducker stays "on" after it was last over its
/// threshold (seconds), so a voice's short pauses don't make the music flutter.
pub(super) const DUCK_HOLD: f64 = 0.05;
/// A key bus that hasn't been mixed for this long (seconds) is silent (its
/// device was lost or it was taken away).
pub(super) const KEY_STALE: f64 = 0.1;

/// Which strip a voice is sent to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Dest {
    /// Its bus.
    pub bus: Option<BusId>,
    /// The audio output it plays on (None: no output in the show).
    pub output: Option<AudioOutputId>,
    /// Straight to the device whatever the strips: LTC, which must reach the
    /// wire as it was made.
    pub direct: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum StripKey {
    Bus(BusId),
    Output(AudioOutputId),
}

/// What the engine and the window share with a strip: its level, mute, how
/// loud it is (for meters and for whatever it ducks) and how far it is ducked.
pub struct StripShared {
    gain: AtomicU32,
    mute: AtomicBool,
    /// The loudest it was in its last buffer, after its level (a gain).
    level: AtomicU32,
    /// Counts its buffers, so a ducker can tell a level that is no longer
    /// being told (its strip stopped) from one that is.
    beat: AtomicU32,
    /// Each channel's recent peak, falling away by itself.
    peaks: [AtomicU32; 64],
    /// How far it is ducked now (dB).
    ducked: AtomicU32,
}

impl Default for StripShared {
    fn default() -> StripShared {
        StripShared {
            gain: AtomicU32::new(1.0f32.to_bits()),
            mute: AtomicBool::new(false),
            level: AtomicU32::new(0),
            beat: AtomicU32::new(0),
            peaks: std::array::from_fn(|_| AtomicU32::new(0)),
            ducked: AtomicU32::new(0),
        }
    }
}

impl StripShared {
    pub fn set(&self, gain: f32, mute: bool) {
        let gain = if gain.is_finite() { gain.max(0.0) } else { 0.0 };
        self.gain.store(gain.to_bits(), Ordering::Relaxed);
        self.mute.store(mute, Ordering::Relaxed);
    }
    fn target(&self) -> f32 {
        if self.mute.load(Ordering::Relaxed) {
            0.0
        } else {
            f32::from_bits(self.gain.load(Ordering::Relaxed))
        }
    }
    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }
    fn beat(&self) -> u32 {
        self.beat.load(Ordering::Relaxed)
    }
    /// It no longer plays: silent to whatever it ducks.
    fn silenced(&self) {
        self.level.store(0, Ordering::Relaxed);
        self.ducked.store(0, Ordering::Relaxed);
    }
    pub fn peaks(&self, n: usize) -> Vec<f32> {
        self.peaks
            .iter()
            .take(n)
            .map(|p| f32::from_bits(p.load(Ordering::Relaxed)))
            .collect()
    }
    pub fn ducked_db(&self) -> f32 {
        f32::from_bits(self.ducked.load(Ordering::Relaxed))
    }
}

/// A bus, or an audio output's processing, on one device.
pub(super) struct Strip {
    pub key: StripKey,
    width: usize,
    /// What its voices are mixed into (`BLOCK` frames).
    buf: Vec<f32>,
    shared: Arc<StripShared>,
    /// A bus's level now, ramped to the shared one across a buffer.
    gain: f32,
    eq: Option<Eq>,
    delay: Option<Delay>,
    limiter: Option<Limiter>,
    duck: Option<(Ducker, Arc<StripShared>)>,
    /// A bus: (its channel, device channel, gain). Its output's strip, if it
    /// has one, by index in the set; else the device.
    matrix: Vec<(usize, usize, f32)>,
    dest: Option<usize>,
    sr: f32,
}

impl Strip {
    /// Made off the audio thread: every buffer it will use is made, and
    /// written to (so the system has really given it), here.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        key: StripKey,
        width: usize,
        rate: u32,
        p: &Processing,
        shared: Arc<StripShared>,
        duck_key: Option<Arc<StripShared>>,
        matrix: Vec<(usize, usize, f32)>,
    ) -> Strip {
        let width = width.max(1);
        let gain = match key {
            StripKey::Bus(_) => shared.target(),
            StripKey::Output(_) => 1.0,
        };
        let mut buf = vec![0.0; BLOCK * width];
        touch(&mut buf, 0.0);
        let mut eq = Eq::new(&p.eq, rate, width);
        let mut delay = Delay::new(p.align_ms(), rate, width);
        let mut limiter = p
            .limiter
            .map(|l| Limiter::new(l.threshold_db, l.release_ms, rate, width));
        if let Some(e) = &mut eq {
            e.touch();
        }
        if let Some(d) = &mut delay {
            d.touch();
        }
        if let Some(l) = &mut limiter {
            l.touch();
        }
        Strip {
            key,
            width,
            buf,
            gain,
            eq,
            delay,
            limiter,
            duck: p
                .duck
                .zip(duck_key)
                .map(|(d, k)| (Ducker::new(&d, rate), k)),
            shared,
            matrix,
            dest: None,
            sr: rate as f32,
        }
    }

    pub(super) fn is_bus(&self) -> bool {
        matches!(self.key, StripKey::Bus(_))
    }

    /// Carry on from `old`, the strip this one replaces: the sound in its
    /// filters, delay and limiter, its level and how far it is ducked.
    fn adopt(&mut self, old: &mut Strip) {
        self.gain = old.gain;
        if let (Some(a), Some(b)) = (&mut self.eq, &mut old.eq) {
            a.adopt(b);
        }
        if let (Some(a), Some(b)) = (&mut self.delay, &mut old.delay) {
            a.adopt(b);
        }
        if let (Some(a), Some(b)) = (&mut self.limiter, &mut old.limiter) {
            a.adopt(b);
        }
        if let (Some(a), Some(b)) = (&mut self.duck, &old.duck) {
            a.0.adopt(&b.0);
        }
    }

    /// Its EQ, then (a bus) its level; tells how loud it is.
    fn first_half(&mut self, n: usize) {
        let w = self.width;
        let bus = self.is_bus();
        let buf = &mut self.buf[..n * w];
        if let Some(eq) = &mut self.eq {
            eq.process(buf, n);
        }
        if bus {
            let target = self.shared.target();
            if target != self.gain || self.gain != 1.0 {
                let step = (target - self.gain) / n.max(1) as f32;
                for f in buf.chunks_exact_mut(w) {
                    self.gain += step;
                    for s in f {
                        *s *= self.gain;
                    }
                }
            }
            self.gain = target;
        }
        let loudest = buf.iter().fold(0.0f32, |p, s| p.max(s.abs()));
        self.shared
            .level
            .store(loudest.to_bits(), Ordering::Relaxed);
        self.shared.beat.fetch_add(1, Ordering::Relaxed);
    }

    /// Ducking, its delay and its limiter; its meters.
    fn second_half(&mut self, n: usize) {
        let w = self.width;
        let buf = &mut self.buf[..n * w];
        if let Some((d, key)) = &mut self.duck {
            d.process(buf, n, w, key.level(), key.beat());
            self.shared.ducked.store(d.db.to_bits(), Ordering::Relaxed);
        }
        if let Some(delay) = &mut self.delay {
            delay.process(buf, n);
        }
        if let Some(l) = &mut self.limiter {
            l.process(buf, n);
        }
        let fall = 0.5f32.powf(n as f32 / self.sr.max(1.0) / 0.3);
        super::update_peaks(&self.shared.peaks, buf, w, 1.0, fall);
    }
}

/// The voices of one device and what they are mixed through.
pub(super) struct Mixer {
    voices_rx: Receiver<MixVoice>,
    strips_rx: Receiver<Vec<Strip>>,
    voices: Vec<MixVoice>,
    strips: Vec<Strip>,
    /// Where a voice whose bus is gone is mixed, unheard.
    nowhere: Vec<f32>,
    bin: Bin,
    /// Calls `crash::test_panic` in each voice's mixing (a real device's).
    panic_test: bool,
    /// The audition output's: everything mixed `FOLD_WIDTH` wide as the show
    /// routes it, then folded onto a few of the device's channels.
    fold: Option<Folder>,
}

/// How wide the show's sound is mixed before it is folded (`Mixer::fold`):
/// any channel a cue, a bus or a matrix can name.
pub const FOLD_WIDTH: usize = 64;
/// Frames folded at a time (the scratch is this many frames, made beforehand).
const FOLD_FRAMES: usize = 256;

/// Where the audition output's sound goes on its device: `count` channels from
/// `first` (from 0). Each of the show's channels `c` is added onto
/// `first + c % count`: with two, the show's odd channels on the left and its
/// even ones on the right, as headphones hear a stereo pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fold {
    pub first: u16,
    pub count: u16,
}

struct Folder {
    fold: Fold,
    scratch: Vec<f32>,
    /// Each of the show's channels' gain now (NaN: never routed yet).
    gains: [f32; FOLD_WIDTH],
}

/// How far a folded channel's gain moves in one sample (a full step from 1
/// to a quarter takes 15 ms at 48 kHz), whatever the length of the buffers.
const FOLD_GLIDE: f32 = 1.0 / 960.0;

/// Each of the show's channels' gain as the playing voices route them
/// (`routes`: each voice's device channels, a bit each): one over how many of
/// that voice's channels land on the same audition channel, so an eight
/// channel cue folded onto a pair is as loud as a stereo one and a second cue
/// on other channels changes nothing of the first. A channel no voice routes
/// is NaN: its gain is held.
fn fold_targets(routes: impl Iterator<Item = u64>, count: usize) -> [f32; FOLD_WIDTH] {
    let count = count.clamp(1, 2);
    let mut side = [0u64; 2];
    for c in 0..FOLD_WIDTH {
        side[c % count] |= 1 << c;
    }
    let mut t = [f32::NAN; FOLD_WIDTH];
    for mask in routes {
        for (k, s) in side.iter().enumerate().take(count) {
            let on = mask & s;
            let n = on.count_ones();
            if n == 0 {
                continue;
            }
            let g = 1.0 / n as f32;
            for (c, slot) in t.iter_mut().enumerate() {
                if on & (1 << c) != 0 {
                    // Shared by two voices of different widths: the quieter.
                    *slot = if slot.is_nan() { g } else { slot.min(g) };
                }
            }
            let _ = k;
        }
    }
    t
}

/// Add `wide` (`n` frames, `FOLD_WIDTH` wide) onto `out` (`n` frames,
/// `channels` wide) as `fold` says, each show channel at its gain, which
/// glides to `targets` (`fold_targets`) by at most `FOLD_GLIDE` a sample and
/// starts there when first routed. A channel past the device's is dropped.
fn fold_into(
    wide: &[f32],
    out: &mut [f32],
    n: usize,
    channels: usize,
    fold: Fold,
    gains: &mut [f32; FOLD_WIDTH],
    targets: &[f32; FOLD_WIDTH],
) {
    let (first, count) = (usize::from(fold.first), usize::from(fold.count.clamp(1, 2)));
    for (g, t) in gains.iter_mut().zip(targets) {
        if g.is_nan() {
            *g = *t;
        }
    }
    let frames = &wide.as_chunks::<FOLD_WIDTH>().0[..n.min(wide.len() / FOLD_WIDTH)];
    for (frame, into) in frames.iter().zip(out.chunks_exact_mut(channels.max(1))) {
        let mut sum = [0.0f32; 2];
        for (c, v) in frame.iter().enumerate() {
            let g = &mut gains[c];
            let t = targets[c];
            if !t.is_nan() {
                *g += (t - *g).clamp(-FOLD_GLIDE, FOLD_GLIDE);
            }
            if *v != 0.0 && !g.is_nan() {
                sum[c % count] += *v * *g;
            }
        }
        for (k, s) in sum.iter().enumerate().take(count) {
            if *s != 0.0
                && let Some(o) = into.get_mut(first + k)
            {
                *o += *s;
            }
        }
    }
    // A channel no voice routes that was silent all this block has no tail
    // to hold: the next voice on it starts at its own level (an 8-channel
    // cue after a stereo one isn't hot on the stereo one's channels). One
    // that still sounds (a bus's echo) keeps its gain.
    for (c, g) in gains.iter_mut().enumerate() {
        if targets[c].is_nan() && frames.iter().all(|f| f[c] == 0.0) {
            *g = f32::NAN;
        }
    }
}

/// The device channels a crosspoint grid sends to, a bit each: only those
/// it sends something to (a silent crosspoint routes nothing).
fn matrix_bits(m: &[(usize, usize, f32)]) -> u64 {
    m.iter()
        .filter(|(_, to, g)| *g != 0.0 && *to < FOLD_WIDTH)
        .fold(0, |bits, (_, to, _)| bits | (1u64 << to))
}

/// The device channels `v` plays on, a bit each (`fold_targets`).
fn routed(v: &MixVoice, strips: &[Strip]) -> u64 {
    let bit = |c: usize| if c < FOLD_WIDTH { 1u64 << c } else { 0 };
    let own = || {
        if v.matrix.is_empty() {
            bit(v.first_channel) | bit(v.first_channel + 1)
        } else {
            matrix_bits(&v.matrix)
        }
    };
    match route(v, strips) {
        Route::Device => own(),
        Route::Strip(i) => match strips[i].key {
            StripKey::Bus(_) => matrix_bits(&strips[i].matrix),
            StripKey::Output(_) => own(),
        },
        Route::Nowhere => 0,
    }
}

#[cfg(test)]
mod fold_tests {
    use super::*;

    /// `blocks` blocks of `n` frames of `v` on the show's channels in
    /// `playing` (a bit each), folded onto 3-4 of a 4-channel card routed as
    /// `routes` says: each block's output.
    fn run(
        gains: &mut [f32; FOLD_WIDTH],
        routes: &[u64],
        playing: u64,
        v: f32,
        n: usize,
        blocks: usize,
    ) -> Vec<Vec<f32>> {
        let fold = Fold { first: 2, count: 2 };
        let targets = fold_targets(routes.iter().copied(), 2);
        (0..blocks)
            .map(|_| {
                let mut wide = vec![0.0; n * FOLD_WIDTH];
                for f in 0..n {
                    for c in 0..FOLD_WIDTH {
                        if playing & (1 << c) != 0 {
                            wide[f * FOLD_WIDTH + c] = v;
                        }
                    }
                }
                let mut out = vec![0.0; n * 4];
                fold_into(&wide, &mut out, n, 4, fold, gains, &targets);
                out
            })
            .collect()
    }

    fn fresh() -> [f32; FOLD_WIDTH] {
        [f32::NAN; FOLD_WIDTH]
    }

    #[test]
    fn a_wide_cue_after_a_stereo_one_is_not_hot_on_its_channels() {
        let mut g = fresh();
        let _ = run(&mut g, &[0b11], 0b11, 0.5, 64, 3);
        // The stereo cue ends (a silent block, nothing routed), then an
        // eight-channel cue: at its own level from its first sample.
        let _ = run(&mut g, &[], 0, 0.5, 64, 1);
        let eight = run(&mut g, &[0xFF], 0xFF, 0.5, 64, 1);
        let first = &eight[0][..4];
        assert!((first[2] - 0.5).abs() < 1e-6, "{first:?}");
    }

    #[test]
    fn a_tail_still_sounding_keeps_its_gain() {
        let mut g = fresh();
        let _ = run(&mut g, &[0xFF], 0xFF, 0.5, 64, 2);
        // Nothing routed, but still sounding (a bus's echo): held at a quarter.
        let tail = run(&mut g, &[], 0xFF, 0.5, 64, 1);
        assert!((tail[0][2] - 0.5).abs() < 1e-6, "{:?}", &tail[0][..4]);
    }

    #[test]
    fn a_silent_crosspoint_routes_nothing() {
        assert_eq!(
            matrix_bits(&[(0, 0, 1.0), (1, 1, 0.0), (0, 3, 0.5)]),
            0b1001
        );
        assert_eq!(matrix_bits(&[(0, 70, 1.0)]), 0);
    }

    #[test]
    fn a_wide_cue_folded_onto_a_pair_is_as_loud_as_a_stereo_one_from_its_first_sample() {
        // Stereo: each side as it is.
        let stereo = run(&mut fresh(), &[0b11], 0b11, 0.5, 64, 1);
        assert!(stereo[0].chunks(4).all(|f| f == [0.0, 0.0, 0.5, 0.5]));
        // Eight channels: four on each side at a quarter, from the first
        // sample (never hot while a gain glides down from 1).
        let eight = run(&mut fresh(), &[0xFF], 0xFF, 0.5, 64, 1);
        for f in eight[0].chunks(4) {
            assert_eq!((f[0], f[1]), (0.0, 0.0));
            assert!(
                (f[2] - 0.5).abs() < 1e-6 && (f[3] - 0.5).abs() < 1e-6,
                "{f:?}"
            );
        }
        // One channel: the left alone, at its level.
        let one = run(&mut fresh(), &[0b1], 0b1, 0.5, 64, 1);
        assert!(one[0].chunks(4).all(|f| f == [0.0, 0.0, 0.5, 0.0]));
    }

    #[test]
    fn a_silent_block_in_a_wide_cue_brings_no_burst_after_it() {
        let mut g = fresh();
        let _ = run(&mut g, &[0xFF], 0xFF, 0.5, 64, 2);
        // Silence (it still plays: its routing is the same), then sound.
        let _ = run(&mut g, &[0xFF], 0, 0.5, 64, 3);
        let after = run(&mut g, &[0xFF], 0xFF, 0.5, 64, 1);
        let most = after[0].iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!(most <= 0.5 + 1e-6, "a burst of {most}");
    }

    #[test]
    fn a_second_cue_on_other_channels_does_not_move_the_first() {
        let mut g = fresh();
        let before = run(&mut g, &[0b11], 0b11, 0.5, 64, 2);
        // Another stereo cue starts on 3-4 (silent here, to hear the first alone).
        let with = run(&mut g, &[0b11, 0b1100], 0b11, 0.5, 64, 2);
        assert_eq!(before[1], with[1], "the first cue's level moved");
    }

    #[test]
    fn short_blocks_glide_without_a_step() {
        // A stereo cue, then an eight-channel one on the same pair: the
        // shared channels' gain goes from 1 to a quarter, in blocks of 32.
        let mut g = fresh();
        let mut outs = run(&mut g, &[0b11], 0b11, 0.5, 32, 1).remove(0);
        for _ in 0..40 {
            outs.extend(run(&mut g, &[0b11, 0xFF], 0b11, 0.5, 32, 1).remove(0));
        }
        let left: Vec<f32> = outs.chunks(4).map(|f| f[2]).collect();
        let most = left
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0f32, f32::max);
        assert!(most <= 0.5 * FOLD_GLIDE + 1e-6, "a step of {most}");
        assert!(
            (left[left.len() - 1] - 0.125).abs() < 1e-4,
            "{}",
            left[left.len() - 1]
        );
    }
}

impl Mixer {
    /// A mixer and the thread that frees what it lets go of (which ends with it).
    pub(super) fn new(
        voices_rx: Receiver<MixVoice>,
        strips_rx: Receiver<Vec<Strip>>,
        panic_test: bool,
    ) -> Mixer {
        let mut nowhere = vec![0.0; BLOCK * NOWHERE_WIDTH];
        touch(&mut nowhere, 0.0);
        Mixer {
            voices_rx,
            strips_rx,
            voices: Vec::with_capacity(MOST_VOICES),
            strips: Vec::new(),
            nowhere,
            bin: Bin::new(),
            panic_test,
            fold: None,
        }
    }

    /// The audition output's mixer: the show's sound folded onto `fold`.
    pub(super) fn folded(mut self, fold: Option<Fold>) -> Mixer {
        self.fold = fold.map(|fold| {
            let mut scratch = vec![0.0; FOLD_FRAMES * FOLD_WIDTH];
            touch(&mut scratch, 0.0);
            Folder {
                fold,
                scratch,
                gains: [f32::NAN; FOLD_WIDTH],
            }
        });
        self
    }

    /// A voice sent to it, for a test to mix by hand.
    #[cfg(test)]
    pub(super) fn recv_timeout(
        &self,
        d: std::time::Duration,
    ) -> Result<MixVoice, crossbeam_channel::RecvTimeoutError> {
        self.voices_rx.recv_timeout(d)
    }

    #[cfg(test)]
    pub(super) fn try_recv(&self) -> Result<MixVoice, crossbeam_channel::TryRecvError> {
        self.voices_rx.try_recv()
    }

    /// How many voices it is mixing.
    #[cfg(test)]
    pub(super) fn voices(&self) -> usize {
        self.voices.len()
    }

    /// Take in the voices sent, as many as there is room for.
    fn take_voices(&mut self) -> Result<(), crossbeam_channel::TryRecvError> {
        while self.voices.len() < self.voices.capacity() {
            self.voices.push(self.voices_rx.try_recv()?);
        }
        Ok(())
    }

    /// Whether the device's `AudioOut` has gone (nothing more will come).
    /// Takes in a voice sent meanwhile.
    pub(super) fn unplugged(&mut self) -> bool {
        matches!(
            self.take_voices(),
            Err(crossbeam_channel::TryRecvError::Disconnected)
        )
    }

    /// Mix one buffer of `frames` frames into `mix` (`channels` wide, zeroed).
    pub(super) fn mix(&mut self, mix: &mut [f32], frames: usize, channels: usize) {
        let Some(mut f) = self.fold.take() else {
            return self.mix_wide(mix, frames, channels);
        };
        let mut done = 0;
        while done < frames {
            let n = (frames - done).min(FOLD_FRAMES);
            let wide = &mut f.scratch[..n * FOLD_WIDTH];
            wide.fill(0.0);
            self.mix_wide(wide, n, FOLD_WIDTH);
            let out = &mut mix[done * channels..(done + n) * channels];
            let targets = fold_targets(
                self.voices.iter().map(|v| routed(v, &self.strips)),
                usize::from(f.fold.count),
            );
            fold_into(wide, out, n, channels, f.fold, &mut f.gains, &targets);
            done += n;
        }
        self.fold = Some(f);
    }

    /// `mix`, at the width the voices and strips are routed for.
    fn mix_wide(&mut self, mix: &mut [f32], frames: usize, channels: usize) {
        self.bin.retry();
        let _ = self.take_voices();
        while let Ok(mut strips) = self.strips_rx.try_recv() {
            for s in &mut strips {
                if let Some(old) = self.strips.iter_mut().find(|o| o.key == s.key) {
                    s.adopt(old);
                }
            }
            // A strip taken away no longer ducks anything.
            for old in &self.strips {
                if !strips.iter().any(|s| s.key == old.key) {
                    old.shared.silenced();
                }
            }
            let old = std::mem::replace(&mut self.strips, strips);
            self.bin.throw(Garbage::Strips(old));
        }
        let test = self.panic_test;
        // The voices that go straight to the device: as they always were.
        let strips = &self.strips;
        super::mix_each(&mut self.voices, mix, &mut self.bin, |v, mix| {
            if route(v, strips) != Route::Device {
                return true;
            }
            if test {
                crate::crash::test_panic("audio");
            }
            mix_voice(v, mix, frames, channels)
        });
        if self.strips.is_empty()
            && self
                .voices
                .iter()
                .all(|v| route(v, &self.strips) == Route::Device)
        {
            return;
        }
        let mut done = 0;
        while done < frames {
            let n = (frames - done).min(BLOCK);
            let part = &mut mix[done * channels..(done + n) * channels];
            for s in &mut self.strips {
                s.buf[..n * s.width].fill(0.0);
            }
            let mut to = Targets {
                strips: &mut self.strips,
                nowhere: &mut self.nowhere,
            };
            super::mix_each(
                &mut self.voices,
                &mut to,
                &mut self.bin,
                |v, to| match route(v, to.strips) {
                    Route::Device => true,
                    Route::Strip(i) => {
                        if test {
                            crate::crash::test_panic("audio");
                        }
                        let s = &mut to.strips[i];
                        mix_voice(v, &mut s.buf[..n * s.width], n, s.width)
                    }
                    Route::Nowhere => {
                        let w = NOWHERE_WIDTH;
                        mix_voice(v, &mut to.nowhere[..n * w], n, w)
                    }
                },
            );
            // A strip that panics (a sum gone wrong) is let go, its part of
            // this buffer silent, rather than taking the sound down.
            let strips = &mut self.strips;
            let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_strips(strips, &mut *part, n, channels)
            }));
            if ran.is_err() {
                part.fill(0.0);
                for s in &self.strips {
                    s.shared.silenced();
                }
                let old = std::mem::take(&mut self.strips);
                self.bin.throw(Garbage::Strips(old));
            }
            done += n;
        }
    }
}

/// Where a voice is mixed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    Device,
    Strip(usize),
    /// Its bus isn't here (taken away, or moved to another device): unheard.
    Nowhere,
}

fn route(v: &MixVoice, strips: &[Strip]) -> Route {
    if v.to.direct {
        return Route::Device;
    }
    let find = |k: StripKey| strips.iter().position(|s| s.key == k);
    if let Some(b) = v.to.bus {
        return find(StripKey::Bus(b)).map_or(Route::Nowhere, Route::Strip);
    }
    v.to.output
        .and_then(|o| find(StripKey::Output(o)))
        .map_or(Route::Device, Route::Strip)
}

/// Where a strip's voices can go in one block.
pub(super) struct Targets<'a> {
    strips: &'a mut [Strip],
    nowhere: &'a mut [f32],
}

/// A voice that panicked may have left anything in the buffers: all silent.
pub(super) trait Silence {
    fn silence(&mut self);
}

impl Silence for [f32] {
    fn silence(&mut self) {
        self.fill(0.0);
    }
}

impl Silence for Targets<'_> {
    fn silence(&mut self) {
        for s in self.strips.iter_mut() {
            s.buf.fill(0.0);
        }
    }
}

/// The strips' part of a block: the buses (EQ and level first for all of
/// them, so a bus ducked by another hears this block of it), then each bus's
/// ducking, delay and limiter and its matrix into its output's strip or the
/// device; then each output's processing (all of it, after the buses that
/// play on it are in), added into the device's buffer.
fn run_strips(strips: &mut [Strip], device: &mut [f32], n: usize, channels: usize) {
    let buses = strips.iter().take_while(|s| s.is_bus()).count();
    let (buses, outputs) = strips.split_at_mut(buses);
    for b in buses.iter_mut() {
        b.first_half(n);
    }
    for b in buses.iter_mut() {
        b.second_half(n);
        let w = b.width;
        match b.dest.and_then(|i| outputs.get_mut(i)) {
            Some(o) => cross_into(&mut o.buf[..n * o.width], o.width, &b.buf, w, &b.matrix, n),
            None => cross_into(device, channels, &b.buf, w, &b.matrix, n),
        }
    }
    for o in outputs.iter_mut() {
        o.first_half(n);
        o.second_half(n);
        let w = o.width.min(channels);
        for (d, s) in device
            .chunks_exact_mut(channels)
            .zip(o.buf.chunks_exact(o.width))
            .take(n)
        {
            // (Silence adds nothing, not even a sign: -0.0 + 0.0 is 0.0.)
            for c in 0..w {
                if s[c] != 0.0 {
                    d[c] += s[c];
                }
            }
        }
    }
}

/// Add `n` frames of `from` (`fw` wide) into `to` (`tw` wide) through crosspoints.
fn cross_into(
    to: &mut [f32],
    tw: usize,
    from: &[f32],
    fw: usize,
    matrix: &[(usize, usize, f32)],
    n: usize,
) {
    for (o, i) in to.chunks_exact_mut(tw).zip(from.chunks_exact(fw)).take(n) {
        for &(f, t, g) in matrix {
            if let (Some(s), Some(d)) = (i.get(f), o.get_mut(t))
                && *s != 0.0
                && g != 0.0
            {
                *d += s * g;
            }
        }
    }
}

/// Puts the strips of one device in their order (buses first, then outputs)
/// and points each bus at its output's strip.
pub(super) fn arrange(
    mut buses: Vec<(Strip, Option<AudioOutputId>)>,
    outputs: Vec<Strip>,
) -> Vec<Strip> {
    for (b, out) in &mut buses {
        b.dest = out.and_then(|out| outputs.iter().position(|o| o.key == StripKey::Output(out)));
    }
    let mut all: Vec<Strip> = buses.into_iter().map(|(b, _)| b).collect();
    all.extend(outputs);
    all
}
