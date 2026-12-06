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
    /// Each audition channel's gain at the end of the last block: one over
    /// the show's channels that sounded on it (`fold_into`).
    gains: [f32; 2],
}

/// Add `wide` (`n` frames, `FOLD_WIDTH` wide) onto `out` (`n` frames,
/// `channels` wide) as `fold` says, each audition channel scaled by one over
/// how many of the show's channels sound on it in this block (an eight
/// channel cue folded onto a pair is as loud as a stereo one, not 12 dB
/// louder), the gain gliding there across the block. A channel past the
/// device's is dropped.
fn fold_into(
    wide: &[f32],
    out: &mut [f32],
    n: usize,
    channels: usize,
    fold: Fold,
    gains: &mut [f32; 2],
) {
    let (first, count) = (usize::from(fold.first), usize::from(fold.count.clamp(1, 2)));
    let frames = &wide.as_chunks::<FOLD_WIDTH>().0[..n.min(wide.len() / FOLD_WIDTH)];
    let mut sounding = [0usize; 2];
    for c in 0..FOLD_WIDTH {
        if frames.iter().any(|f| f[c] != 0.0) {
            sounding[c % count] += 1;
        }
    }
    let target = sounding.map(|k| 1.0 / k.max(1) as f32);
    let len = frames.len().max(1) as f32;
    for (i, (frame, into)) in frames
        .iter()
        .zip(out.chunks_exact_mut(channels.max(1)))
        .enumerate()
    {
        let t = (i + 1) as f32 / len;
        let mut sum = [0.0f32; 2];
        for (c, v) in frame.iter().enumerate() {
            sum[c % count] += *v;
        }
        for k in 0..count {
            let g = gains[k] + (target[k] - gains[k]) * t;
            if sum[k] != 0.0
                && let Some(o) = into.get_mut(first + k)
            {
                *o += sum[k] * g;
            }
        }
    }
    *gains = target;
}

#[cfg(test)]
mod fold_tests {
    use super::*;

    fn fold_of(width: usize, v: f32, blocks: usize) -> Vec<f32> {
        let fold = Fold { first: 2, count: 2 };
        let mut gains = [1.0; 2];
        let n = 64;
        let mut out = Vec::new();
        for _ in 0..blocks {
            let mut wide = vec![0.0; n * FOLD_WIDTH];
            for f in 0..n {
                for c in 0..width {
                    wide[f * FOLD_WIDTH + c] = v;
                }
            }
            out = vec![0.0; n * 4];
            fold_into(&wide, &mut out, n, 4, fold, &mut gains);
        }
        out
    }

    #[test]
    fn a_wide_cue_folded_onto_a_pair_is_as_loud_as_a_stereo_one() {
        // Stereo: each side as it is, from the first sample.
        let stereo = fold_of(2, 0.5, 1);
        assert!(
            stereo.chunks(4).all(|f| f == [0.0, 0.0, 0.5, 0.5]),
            "{stereo:?}"
        );
        // Eight channels: four on each side, at a quarter each once glided
        // there (summed, they would be +12 dB: 2.0).
        let eight = fold_of(8, 0.5, 2);
        for f in eight.chunks(4) {
            assert_eq!((f[0], f[1]), (0.0, 0.0));
            assert!(
                (f[2] - 0.5).abs() < 1e-6 && (f[3] - 0.5).abs() < 1e-6,
                "{f:?}"
            );
        }
        // One channel on a pair: the left alone, at its level.
        let one = fold_of(1, 0.5, 1);
        assert!(one.chunks(4).all(|f| f == [0.0, 0.0, 0.5, 0.0]), "{one:?}");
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
                gains: [1.0; 2],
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
            fold_into(wide, out, n, channels, f.fold, &mut f.gains);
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
