//! What a device's callback does with its voices: mix them, straight into the
//! device's buffer, or through the buses and the audio outputs' processing
//! (`Strip`s) when the show has any.
//!
//! A show with no buses and no processing has no strips, and then its voices
//! are mixed exactly as before there were any (the same sums in the same
//! order: `mixing_without_buses_is_the_same_sample_for_sample_as_before`).
//! Strips are built off the audio thread (`AudioOut::set_mixing`), sent over a
//! channel and swapped in; what they replace goes to the janitor thread to be
//! freed. Nothing here allocates, locks or waits.

use super::dsp::{Delay, Ducker, Eq, Limiter};
use super::{MixVoice, mix_voice};
use crate::show::{AudioOutputId, BusId, Processing};
use crossbeam_channel::{Receiver, Sender};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// What the janitor frees off the audio thread (held only to be dropped there).
#[allow(clippy::large_enum_variant, dead_code)]
pub(super) enum Garbage {
    Voice(MixVoice),
    Strips(Vec<Strip>),
}

/// The most frames a strip works on at once: a longer buffer is mixed in
/// parts this long (only when there are strips).
pub(super) const BLOCK: usize = 1024;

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
    /// Made off the audio thread: every buffer it will use is made here.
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
        Strip {
            key,
            width,
            buf: vec![0.0; BLOCK * width],
            gain,
            eq: Eq::new(&p.eq, rate, width),
            delay: Delay::new(p.align_ms(), rate, width),
            limiter: p
                .limiter
                .map(|l| Limiter::new(l.threshold_db, l.release_ms, rate, width)),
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
    }

    /// Ducking, its delay and its limiter; its meters.
    fn second_half(&mut self, n: usize) {
        let w = self.width;
        let buf = &mut self.buf[..n * w];
        if let Some((d, key)) = &mut self.duck {
            d.process(buf, n, w, key.level());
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
    dead: Sender<Garbage>,
    /// Calls `crash::test_panic` in each voice's mixing (a real device's).
    panic_test: bool,
}

impl Mixer {
    /// A mixer and the thread that frees what it lets go of (which ends with it).
    pub(super) fn new(
        voices_rx: Receiver<MixVoice>,
        strips_rx: Receiver<Vec<Strip>>,
        panic_test: bool,
    ) -> Mixer {
        let (dead, dead_rx) = crossbeam_channel::unbounded::<Garbage>();
        let _ = std::thread::Builder::new()
            .name("audio-janitor".into())
            .spawn(move || while dead_rx.recv().is_ok() {});
        Mixer {
            voices_rx,
            strips_rx,
            voices: Vec::with_capacity(64),
            strips: Vec::new(),
            dead,
            panic_test,
        }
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

    /// Whether the device's `AudioOut` has gone (nothing more will come).
    /// Takes in a voice sent meanwhile.
    pub(super) fn unplugged(&mut self) -> bool {
        loop {
            match self.voices_rx.try_recv() {
                Ok(v) => self.voices.push(v),
                Err(crossbeam_channel::TryRecvError::Disconnected) => return true,
                Err(crossbeam_channel::TryRecvError::Empty) => return false,
            }
        }
    }

    /// Mix one buffer of `frames` frames into `mix` (`channels` wide, zeroed).
    pub(super) fn mix(&mut self, mix: &mut [f32], frames: usize, channels: usize) {
        while let Ok(v) = self.voices_rx.try_recv() {
            self.voices.push(v);
        }
        while let Ok(mut strips) = self.strips_rx.try_recv() {
            for s in &mut strips {
                if let Some(old) = self.strips.iter_mut().find(|o| o.key == s.key) {
                    s.adopt(old);
                }
            }
            let old = std::mem::replace(&mut self.strips, strips);
            let _ = self.dead.send(Garbage::Strips(old));
        }
        let test = self.panic_test;
        if self.strips.is_empty() {
            super::mix_each(&mut self.voices, mix, &self.dead, |v, mix| {
                if test {
                    crate::crash::test_panic("audio");
                }
                mix_voice(v, mix, frames, channels)
            });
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
                device: part,
                strips: &mut self.strips,
            };
            super::mix_each(&mut self.voices, &mut to, &self.dead, |v, to| {
                if test {
                    crate::crash::test_panic("audio");
                }
                match to.strip_for(v) {
                    Some(i) => {
                        let s = &mut to.strips[i];
                        mix_voice(v, &mut s.buf[..n * s.width], n, s.width)
                    }
                    None => mix_voice(v, to.device, n, channels),
                }
            });
            run_strips(&mut self.strips, part, n, channels);
            done += n;
        }
    }
}

/// Where a voice's sound can go in one block.
pub(super) struct Targets<'a> {
    device: &'a mut [f32],
    strips: &'a mut [Strip],
}

impl Targets<'_> {
    fn strip_for(&self, v: &MixVoice) -> Option<usize> {
        if v.to.direct {
            return None;
        }
        let find = |k: StripKey| self.strips.iter().position(|s| s.key == k);
        v.to.bus
            .and_then(|b| find(StripKey::Bus(b)))
            .or_else(|| v.to.output.and_then(|o| find(StripKey::Output(o))))
    }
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
        self.device.fill(0.0);
        for s in self.strips.iter_mut() {
            s.buf.fill(0.0);
        }
    }
}

/// The strips' part of a block: the buses (EQ and level first for all of
/// them, so a bus ducked by another hears this block of it), then each bus's
/// ducking, delay and limiter and its matrix into its output's strip or the
/// device; then the outputs' processing, added into the device's buffer.
fn run_strips(strips: &mut [Strip], device: &mut [f32], n: usize, channels: usize) {
    let buses = strips.iter().take_while(|s| s.is_bus()).count();
    for s in strips.iter_mut() {
        s.first_half(n);
    }
    let (buses, outputs) = strips.split_at_mut(buses);
    for b in buses.iter_mut() {
        b.second_half(n);
        let w = b.width;
        match b.dest.and_then(|i| outputs.get_mut(i)) {
            Some(o) => cross_into(&mut o.buf[..n * o.width], o.width, &b.buf, w, &b.matrix, n),
            None => cross_into(device, channels, &b.buf, w, &b.matrix, n),
        }
    }
    for o in outputs.iter_mut() {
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

/// Whether two strips' shared numbers are the same.
#[allow(dead_code)]
pub(super) fn shares(a: &Strip, b: &Arc<StripShared>) -> bool {
    Arc::ptr_eq(&a.shared, b)
}
