//! Sound placed in the room, through the mixer: tones made as they play on
//! the test's sound card (`AudioOut::with_manual_device_of`), panned over
//! the speakers of a bus placed in the room, and what comes out of each of
//! the card's channels measured.

use super::pan::{Method, Panner};
use super::*;
use crate::show::{Placed, Show, Speaker};

const RATE: f64 = 48_000.0;

struct Level(f32);
impl Generate for Level {
    fn next_sample(&mut self) -> f32 {
        self.0
    }
}

struct Sine {
    hz: f64,
    amp: f32,
    n: u64,
}
impl Generate for Sine {
    fn next_sample(&mut self) -> f32 {
        let v = (std::f64::consts::TAU * self.hz * self.n as f64 / RATE).sin();
        self.n += 1;
        self.amp * v as f32
    }
}

/// A show whose audio output has speakers on device channels 1 and 4 (of
/// four), 6 m apart, and a bus placed in the room on it.
fn room() -> (Show, AudioOutputId, BusId) {
    let mut show = Show::default();
    let out = show.add_audio_output();
    show.audio_outputs[0].speakers = vec![
        Speaker {
            channel: 0,
            at: [-3.0, 2.0, 0.0],
            name: "L".into(),
        },
        Speaker {
            channel: 3,
            at: [3.0, 2.0, 0.0],
            name: "R".into(),
        },
    ];
    let b = show.add_bus();
    let bus = show.bus_mut(b).unwrap();
    bus.output = Some(out);
    bus.placed = Some(Placed::default());
    (show, out, b)
}

fn card(show: &Show) -> (AudioOut, ManualMix) {
    let (mut audio, card) = AudioOut::with_manual_device_of(4);
    audio.sync(&show.audio_outputs);
    audio.set_mixing(&MixPlan::of(show));
    (audio, card)
}

/// The gains, by device channel, for a source at `x` between the two.
fn gains_at(p: &Panner, x: f32) -> [f32; 4] {
    let mut g = [0.0; 2];
    p.gains([x, 2.0, 0.0], 0.5, &mut g);
    [g[0], 0.0, 0.0, g[1]]
}

fn rms(xs: &[f32]) -> f64 {
    (xs.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / xs.len().max(1) as f64).sqrt()
}

#[test]
fn speakers_alone_ask_the_mixer_for_nothing_and_a_placed_bus_for_a_channel_each() {
    let (mut show, _, b) = room();
    show.bus_mut(b).unwrap().placed = None;
    show.audio_buses.clear();
    assert!(
        MixPlan::of(&show).is_empty(),
        "speakers alone build nothing"
    );
    let (show, _, _) = room();
    let plan = MixPlan::of(&show);
    assert_eq!(plan.buses[0].width, 4);
    assert_eq!(
        plan.buses[0].matrix,
        (0..4).map(|c| (c, c, 1.0)).collect::<Vec<_>>()
    );
    // A speaker dragged doesn't change the plan (the strips aren't rebuilt).
    let mut moved = show.clone();
    moved.audio_outputs[0].speakers[0].at = [-1.0, 0.0, 5.0];
    assert_eq!(MixPlan::of(&moved), plan);
}

/// A tone moved from the left speaker to the right over two seconds, its
/// gains set at each buffer as the engine's tick would: each speaker's
/// level follows the designed curve (DBAP's gains at the source's place)
/// within 0.5 dB at every quarter, and the other channels are silent.
#[test]
fn a_moving_source_follows_the_designed_curve_on_each_speaker() {
    let (show, out, b) = room();
    let (audio, mut card) = card(&show);
    let p = Panner::new(
        &[[-3.0, 2.0, 0.0], [3.0, 2.0, 0.0]],
        Method::Dbap { rolloff_db: 6.0 },
    );
    let amp = 0.5;
    let v = audio
        .spawn_made_voice(
            Box::new(Sine {
                hz: 1_000.0,
                amp,
                n: 0,
            }),
            1.0,
            (Some(out), 0),
            Some(b),
        )
        .unwrap();
    let x = |t: f64| (-3.0 + 6.0 * (t / 2.0).min(1.0)) as f32;
    v.set_pan(Some(&gains_at(&p, x(0.0))));
    v.set_paused(false);
    // 480 frames (10 ms, ten periods of the tone) a buffer.
    let frames = 480;
    let mut checked = 0;
    for k in 0..=200 {
        let t = k as f64 * frames as f64 / RATE;
        v.set_pan(Some(&gains_at(&p, x(t))));
        card.mix(frames);
        // The buffer glides from the last buffer's gains to these: its
        // level is between them; the designed level is in the middle.
        if k > 0 && k % 50 == 0 {
            let before = gains_at(&p, x(t - frames as f64 / RATE));
            let now = gains_at(&p, x(t));
            for c in [0, 3] {
                let want = f64::from(amp) / 2f64.sqrt() * f64::from((before[c] + now[c]) / 2.0);
                let got = rms(&card.channel(c));
                let off = 20.0 * (got / want).log10();
                assert!(off.abs() < 0.5, "t {t:.2} channel {c}: {off:.3} dB");
            }
            for c in [1, 2] {
                assert!(card.channel(c).iter().all(|s| *s == 0.0));
            }
            checked += 1;
        }
    }
    assert_eq!(checked, 4);
    // At the end: all but a sliver on the right.
    let r = rms(&card.channel(3));
    let l = rms(&card.channel(0));
    assert!(20.0 * (l / r).log10() < -20.0, "{l} {r}");
}

/// A source thrown at once from one speaker to the other: no sample moves
/// by more than the stated bound, level / 256 (the glide is `PAN_GLIDE`,
/// 15 ms = 720 samples at 48 kHz, whatever the buffer), at 256-frame and at
/// 64-frame buffers; and it gets there.
#[test]
fn a_jump_in_place_glides_without_a_click_at_any_buffer_size() {
    for frames in [256, 64] {
        let (show, out, b) = room();
        let (audio, mut card) = card(&show);
        let level = 0.8f32;
        let v = audio
            .spawn_made_voice(Box::new(Level(level)), 1.0, (Some(out), 0), Some(b))
            .unwrap();
        v.set_pan(Some(&[1.0, 0.0, 0.0, 0.0]));
        v.set_paused(false);
        let bound = level / 256.0 + 1e-6;
        let mut last = [0.0f32; 4];
        let mut first = true;
        // 40 ms a step, at any buffer size.
        let per = 1920 / frames;
        for k in 0..6 * per {
            if k == 2 * per {
                v.set_pan(Some(&[0.0, 0.0, 0.0, 1.0]));
            }
            if k == 4 * per {
                v.set_pan(Some(&[0.7, 0.0, 0.0, 0.7]));
            }
            card.mix(frames);
            for f in card.last().as_chunks::<4>().0 {
                if !first {
                    for c in 0..4 {
                        assert!(
                            (f[c] - last[c]).abs() <= bound,
                            "{frames} frames, buffer {k} channel {c}: {} to {}",
                            last[c],
                            f[c]
                        );
                    }
                }
                first = false;
                last.copy_from_slice(f);
            }
        }
        // And it got there.
        assert!(
            (last[0] - 0.7 * level).abs() < 1e-6 && (last[3] - 0.7 * level).abs() < 1e-6,
            "{frames}: {last:?}"
        );
        // Let go of the room: back to its own route (the bus's channel 1).
        v.set_pan(None);
        card.mix(frames);
        assert!(card.channel(0).iter().all(|s| (*s - level).abs() < 1e-6));
        assert!(card.channel(3).iter().all(|s| *s == 0.0));
    }
}

/// Counts its samples: 1, 2, 3... (thousandths).
struct Count(u32);
impl Generate for Count {
    fn next_sample(&mut self) -> f32 {
        self.0 += 1;
        self.0 as f32 * 0.001
    }
}

/// A voice on a placed bus let play before the engine has placed it (its
/// tick hasn't come yet) waits: nothing is mixed or taken, so when it is
/// placed its first sample comes out first, at the placed gain (its attack
/// isn't lost to a buffer at gain 0).
#[test]
fn a_placed_voice_let_play_before_it_is_placed_loses_none_of_its_attack() {
    let (show, out, b) = room();
    let (audio, mut card) = card(&show);
    let v = audio
        .spawn_made_voice(Box::new(Count(0)), 1.0, (Some(out), 0), Some(b))
        .unwrap();
    v.set_paused(false);
    card.mix(128);
    assert!(card.last().iter().all(|s| *s == 0.0));
    v.set_pan(Some(&[0.0, 0.0, 0.0, 0.5]));
    card.mix(128);
    let right = card.channel(3);
    assert_eq!(
        right[0],
        0.001 * 0.5,
        "its first sample, at the placed gain"
    );
    assert!((right[9] - 0.005).abs() < 1e-7);
    assert!(card.channel(0).iter().all(|s| *s == 0.0));
}

/// A source of several channels is summed to one point at equal power: two
/// alike come out 3 dB louder than one; two in opposite phase cancel.
#[test]
fn a_wide_source_is_summed_at_equal_power() {
    assert_eq!(super::to_one(&[0.5]), 0.5);
    assert!((super::to_one(&[0.5, 0.5]) - 0.5 * 2f32.sqrt()).abs() < 1e-6);
    assert!(
        super::to_one(&[0.5, -0.5]).abs() < 1e-6,
        "opposite phase cancels"
    );
    assert!((super::to_one(&[1.0; 4]) - 2.0).abs() < 1e-6);
}

/// The first buffer of a placed voice starts where it is placed, not from
/// silence or from its own route.
#[test]
fn a_placed_voice_starts_where_it_is() {
    let (show, out, b) = room();
    let (audio, mut card) = card(&show);
    let v = audio
        .spawn_made_voice(Box::new(Level(0.5)), 1.0, (Some(out), 0), Some(b))
        .unwrap();
    v.set_pan(Some(&[0.0, 0.0, 0.0, 1.0]));
    v.set_paused(false);
    card.mix(128);
    assert!(card.channel(0).iter().all(|s| *s == 0.0));
    assert!(card.channel(3).iter().all(|s| *s == 0.5));
    assert!(v.is_panned());
}
