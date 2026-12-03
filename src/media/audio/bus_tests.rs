//! Buses and speaker processing end to end: tones made as they play (no
//! FFmpeg, no clock but the test card's samples) sent through the show's
//! buses and audio outputs' processing on the test's sound card
//! (`AudioOut::with_manual_device_of`), and what comes out of the card's
//! channels measured.

use super::*;
use crate::show::{Crosspoint, Duck, EqBand, EqKind, Limiter, Processing, Show};

const RATE: f64 = 48_000.0;

/// A steady level.
struct Level(f32);
impl Generate for Level {
    fn next_sample(&mut self) -> f32 {
        self.0
    }
}

/// A sine at `hz`, `amp` high.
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

/// One sample at 1, then silence.
struct Click(bool);
impl Generate for Click {
    fn next_sample(&mut self) -> f32 {
        if std::mem::replace(&mut self.0, true) {
            0.0
        } else {
            1.0
        }
    }
}

/// A show with one audio output on the test card (the system default).
fn show_with_output() -> (Show, AudioOutputId) {
    let mut show = Show::default();
    let id = show.add_audio_output();
    (show, id)
}

/// The card, given `show`'s outputs, buses and processing.
fn card(show: &Show, channels: u16) -> (AudioOut, ManualMix) {
    let (mut audio, card) = AudioOut::with_manual_device_of(channels);
    audio.sync(&show.audio_outputs);
    audio.set_mixing(&MixPlan::of(show));
    (audio, card)
}

fn play(
    audio: &AudioOut,
    g: impl Generate + 'static,
    out: Option<AudioOutputId>,
    ch: u16,
    bus: Option<BusId>,
) -> Voice {
    let v = audio
        .spawn_made_voice(Box::new(g), 1.0, (out, ch), bus)
        .unwrap();
    v.set_paused(false);
    v
}

fn peak(xs: &[f32]) -> f32 {
    xs.iter().fold(0.0f32, |p, s| p.max(s.abs()))
}

fn db(g: f32) -> f64 {
    20.0 * f64::from(g).log10()
}

/// A stereo bus whose channels go to device channels 4 and 2 (one at -6 dB).
fn bus_on(show: &mut Show, out: AudioOutputId) -> BusId {
    let b = show.add_bus();
    let bus = show.bus_mut(b).unwrap();
    bus.output = Some(out);
    bus.matrix = vec![
        Crosspoint {
            from: 0,
            to: 3,
            db: 0.0,
        },
        Crosspoint {
            from: 1,
            to: 1,
            db: -6.0,
        },
    ];
    b
}

#[test]
fn a_bus_routes_its_channels_through_its_matrix_at_its_level_and_mute() {
    let (mut show, out) = show_with_output();
    let b = bus_on(&mut show, out);
    let (audio, mut card) = card(&show, 4);
    let _l = play(&audio, Level(0.25), Some(out), 0, Some(b));
    let _r = play(&audio, Level(0.5), Some(out), 1, Some(b));
    card.mix(256);
    let half = crate::show::db_to_gain(-6.0);
    for f in card.last().as_chunks::<4>().0 {
        assert_eq!(f[0], 0.0);
        assert_eq!(f[2], 0.0);
        assert_eq!(f[3], 0.25, "bus channel 1 on device channel 4");
        assert_eq!(
            f[1],
            0.5 * half,
            "bus channel 2 on device channel 2 at -6 dB"
        );
    }
    // Its level, ramped over a buffer, then held.
    audio.set_bus(b, 0.5, false);
    card.mix(256);
    card.mix(256);
    assert!(card.channel(3).iter().all(|s| *s == 0.125));
    // Muted: silence.
    audio.set_bus(b, 0.5, true);
    card.mix(256);
    card.mix(256);
    assert!(card.last().iter().all(|s| *s == 0.0));
}

#[test]
fn a_cue_whose_bus_is_gone_is_silent_not_on_the_buses_channel_numbers() {
    let (mut show, out) = show_with_output();
    let b = bus_on(&mut show, out);
    show.bus_mut(b).unwrap().mute = true;
    let (mut audio, mut card) = card(&show, 4);
    let _v = play(&audio, Level(0.25), Some(out), 0, Some(b));
    card.mix(64);
    assert!(card.last().iter().all(|s| *s == 0.0), "a muted bus");
    // Taken away while it plays: the bus's channel 1 is not the device's.
    show.remove_bus(b);
    audio.set_mixing(&MixPlan::of(&show));
    for frames in [64, 3000] {
        card.mix(frames);
        assert!(card.last().iter().all(|s| *s == 0.0), "{frames}");
    }
}

#[test]
fn a_bus_on_an_outputs_eq_is_filtered_as_a_cue_sent_straight_there() {
    let bands = vec![EqBand {
        kind: EqKind::Peak,
        freq: 1000.0,
        gain_db: -9.0,
        q: 2.0,
        on: true,
    }];
    let level = |through_bus: bool| -> f64 {
        let (mut show, out) = show_with_output();
        show.audio_outputs[0].processing.eq = bands.clone();
        let bus = through_bus.then(|| {
            let b = show.add_bus();
            show.bus_mut(b).unwrap().output = Some(out);
            b
        });
        let (audio, mut card) = card(&show, 2);
        let _v = play(
            &audio,
            Sine {
                hz: 1000.0,
                amp: 0.25,
                n: 0,
            },
            Some(out),
            0,
            bus,
        );
        for _ in 0..40 {
            card.mix(480);
        }
        let mut power = 0.0f64;
        for _ in 0..20 {
            card.mix(480);
            power += card
                .channel(0)
                .iter()
                .map(|s| f64::from(*s) * f64::from(*s))
                .sum::<f64>();
        }
        10.0 * (power / 9600.0).log10()
    };
    let (straight, bussed) = (level(false), level(true));
    assert!((straight - bussed).abs() <= 0.5, "{straight} {bussed}");
    // And it is the EQ's cut: 9 dB under the sine's own power.
    let own = 10.0 * (0.25f64 * 0.25 / 2.0).log10();
    assert!((straight - own + 9.0).abs() <= 0.5, "{straight} vs {own}");
}

#[test]
fn a_voice_over_bus_taken_away_lets_the_music_back_up() {
    let (mut show, out) = show_with_output();
    let music = show.add_bus();
    let vo = show.add_bus();
    show.bus_mut(music).unwrap().output = Some(out);
    show.bus_mut(music).unwrap().processing.duck = Some(Duck {
        by: vo,
        amount_db: 12.0,
        attack_ms: 0.0,
        release_ms: 0.0,
        threshold_db: -40.0,
    });
    show.bus_mut(vo).unwrap().output = Some(out);
    let (mut audio, mut card) = card(&show, 2);
    let _m = play(&audio, Level(0.5), Some(out), 0, Some(music));
    let _s = play(&audio, Level(0.3), Some(out), 1, Some(vo));
    card.mix(480);
    card.mix(480);
    assert!((db(*card.channel(0).last().unwrap()) - db(0.5) + 12.0).abs() < 0.01);
    // The voice-over's bus goes (while its voice is still sounding): the
    // music is no longer held down by the last level it told.
    let mut without = show.clone();
    without.audio_buses.retain(|b| b.id != vo);
    without.bus_mut(music).unwrap().processing.duck = Some(Duck {
        by: vo,
        amount_db: 12.0,
        attack_ms: 0.0,
        release_ms: 0.0,
        threshold_db: -40.0,
    });
    // (The ducker keeps its key from before: `remove_bus` would take the duck
    // away too, so this is the mixer's own guard.)
    audio.set_bus(music, 1.0, false);
    audio.set_mixing(&MixPlan::of(&without));
    for _ in 0..30 {
        card.mix(480);
    }
    assert_eq!(*card.channel(0).last().unwrap(), 0.5);
}

#[test]
fn a_wide_files_queue_is_kept_to_a_size() {
    assert_eq!(queue_frames(48_000, 2), 96_000);
    assert_eq!(queue_frames(48_000, 8), 96_000);
    assert_eq!(queue_frames(48_000, 16), 48_000);
    // 64 channels at 192 kHz: half a second, 24 MB of floats, not 98.
    assert_eq!(queue_frames(192_000, 64), 96_000);
}

/// The EQ's gain at a frequency: a sine through an output's processing,
/// against the same sine with none.
fn eq_gain_db(bands: Vec<EqBand>, hz: f64) -> f64 {
    let (mut show, out) = show_with_output();
    show.audio_outputs[0].processing.eq = bands;
    let (audio, mut card) = card(&show, 2);
    let _v = play(
        &audio,
        Sine {
            hz,
            amp: 0.25,
            n: 0,
        },
        Some(out),
        0,
        None,
    );
    // Settled (the filters' start passes), then a whole number of cycles
    // measured by their power (a peak of a few samples a cycle misses).
    for _ in 0..40 {
        card.mix(480);
    }
    let mut power = 0.0f64;
    for _ in 0..20 {
        card.mix(480);
        power += card
            .channel(0)
            .iter()
            .map(|s| f64::from(*s) * f64::from(*s))
            .sum::<f64>();
    }
    let rms = (power / 9600.0).sqrt();
    20.0 * (rms / (0.25 / std::f64::consts::SQRT_2)).log10()
}

#[test]
fn an_outputs_eq_has_its_designed_response_on_the_card() {
    let bands = vec![
        EqBand {
            kind: EqKind::Peak,
            freq: 1000.0,
            gain_db: 6.0,
            q: 2.0,
            on: true,
        },
        EqBand {
            kind: EqKind::HighPass,
            freq: 80.0,
            gain_db: 0.0,
            q: 1.0,
            on: true,
        },
        EqBand {
            kind: EqKind::HighShelf,
            freq: 6000.0,
            gain_db: -6.0,
            q: 1.0,
            on: true,
        },
    ];
    let designed = |hz: f64| -> f64 {
        bands
            .iter()
            .filter_map(|b| super::dsp::Biquad::of(b, 48_000))
            .map(|b| b.response_db(hz, 48_000))
            .sum()
    };
    for hz in [40.0, 250.0, 1000.0, 2500.0, 12_000.0] {
        let got = eq_gain_db(bands.clone(), hz);
        let want = designed(hz);
        assert!(
            (got - want).abs() <= 0.5,
            "{hz} Hz: {got:.2} dB, designed {want:.2} dB"
        );
    }
    // And what was designed is what was asked for, where it was asked.
    assert!((designed(1000.0) - 6.0).abs() < 0.3);
    assert!(designed(40.0) < -10.0);
}

#[test]
fn an_outputs_delay_holds_its_sound_back_by_exactly_its_samples() {
    let (mut show, out) = show_with_output();
    show.audio_outputs[0].processing.delay_ms = 12.5;
    let (audio, mut card) = card(&show, 2);
    let _v = play(&audio, Click(false), Some(out), 1, None);
    let mut heard = Vec::new();
    for _ in 0..4 {
        card.mix(300);
        heard.extend(card.channel(1));
    }
    let at: Vec<usize> = (0..heard.len()).filter(|i| heard[*i] != 0.0).collect();
    // 12.5 ms at 48 kHz.
    assert_eq!(at, [600]);
    assert_eq!(heard[600], 1.0);
}

#[test]
fn a_limiter_keeps_the_output_under_its_threshold() {
    let (mut show, out) = show_with_output();
    show.audio_outputs[0].processing.limiter = Some(Limiter {
        threshold_db: -6.0,
        release_ms: 80.0,
    });
    let (audio, mut card) = card(&show, 2);
    let _v = play(
        &audio,
        Sine {
            hz: 997.0,
            amp: 1.8,
            n: 0,
        },
        Some(out),
        0,
        None,
    );
    let mut most = 0.0f32;
    for n in [1usize, 64, 480, 1500, 7, 2048].iter().cycle().take(60) {
        card.mix(*n);
        most = most.max(peak(&card.channel(0)));
    }
    assert!(db(most) <= -6.0 + 0.1, "{:.3} dB", db(most));
    // It limits, it doesn't mute: the loud sine comes out near the threshold.
    assert!(db(most) > -7.0, "{:.3} dB", db(most));
}

#[test]
fn music_is_ducked_under_a_voice_over_by_its_amount_after_its_attack() {
    let (mut show, out) = show_with_output();
    let music = show.add_bus();
    let vo = show.add_bus();
    {
        let m = show.bus_mut(music).unwrap();
        m.output = Some(out);
        m.matrix = vec![Crosspoint {
            from: 0,
            to: 0,
            db: 0.0,
        }];
        m.processing.duck = Some(Duck {
            by: vo,
            amount_db: 12.0,
            attack_ms: 100.0,
            release_ms: 300.0,
            threshold_db: -40.0,
        });
    }
    {
        let v = show.bus_mut(vo).unwrap();
        v.output = Some(out);
        v.matrix = vec![Crosspoint {
            from: 0,
            to: 1,
            db: 0.0,
        }];
    }
    let (audio, mut card) = card(&show, 2);
    let _m = play(&audio, Level(0.5), Some(out), 0, Some(music));
    card.mix(480);
    assert!(card.channel(0).iter().all(|s| *s == 0.5), "not ducked yet");
    let speech = play(&audio, Level(0.3), Some(out), 0, Some(vo));
    // The attack is 100 ms: ten buffers of 10 ms, and one more.
    for _ in 0..11 {
        card.mix(480);
    }
    let level = db(*card.channel(0).last().unwrap()) - db(0.5);
    assert!((level + 12.0).abs() <= 0.5, "ducked by {level:.2} dB");
    assert!(
        card.channel(1).iter().all(|s| *s == 0.3),
        "the voice-over itself"
    );
    let ducked = audio.bus_shared(music).unwrap().ducked_db();
    assert!((ducked + 12.0).abs() <= 0.5);
    // The voice stops: back up over the release.
    drop(speech);
    // (The hold, then the release.)
    for _ in 0..40 {
        card.mix(480);
    }
    assert_eq!(*card.channel(0).last().unwrap(), 0.5);
}

#[test]
fn ltc_goes_straight_to_the_wire_past_an_outputs_processing() {
    let (mut show, out) = show_with_output();
    show.audio_outputs[0].processing = Processing {
        eq: vec![EqBand {
            kind: EqKind::LowShelf,
            freq: 500.0,
            gain_db: -12.0,
            q: 1.0,
            on: true,
        }],
        delay_ms: 5.0,
        limiter: Some(Limiter {
            threshold_db: -20.0,
            release_ms: 50.0,
        }),
        duck: None,
    };
    let (audio, mut card) = card(&show, 2);
    let v = audio
        .spawn_generated_voice(Box::new(Level(0.7)), 1.0, (Some(out), 1))
        .unwrap();
    v.set_paused(false);
    card.mix(480);
    assert!(card.channel(1).iter().all(|s| *s == 0.7));
}

#[test]
fn an_old_show_builds_nothing_in_the_mixer() {
    let (show, _) = show_with_output();
    assert!(MixPlan::of(&show).is_empty());
    // Processing all off (a band switched off) is nothing too.
    let (mut show, _) = show_with_output();
    show.audio_outputs[0].processing.eq.push(EqBand {
        on: false,
        ..EqBand::new(EqKind::Peak)
    });
    assert!(MixPlan::of(&show).outputs.is_empty());
}

#[test]
fn a_sixteen_channel_files_thirteenth_channel_plays_where_its_matrix_says() {
    let Some((ff, _)) = crate::media::test_media("tone_5s.wav") else {
        return;
    };
    let dir = std::env::temp_dir().join("newq_test_sixteen");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("sixteen.wav");
    // A tone on channel 13 alone.
    let ok = ff
        .command()
        .args(["-y", "-f", "lavfi", "-i", "sine=frequency=440:duration=2"])
        .args(["-af", "pan=16c|c12=c0"])
        .arg(&file)
        .status()
        .unwrap()
        .success();
    assert!(ok, "ffmpeg could not make the sixteen-channel file");
    assert_eq!(ff.probe(&file).unwrap().audio_channels, 16);
    let (audio, mut card) = AudioOut::with_manual_device_of(8);
    // File channel 13 (index 12) on device channel 6 (index 5); channel 1 on 1.
    let matrix = Matrix {
        points: vec![(12, 5, 1.0), (0, 0, 1.0)],
        keys: vec![(12, 5), (0, 0)],
        source_channels: 16,
        crop: false,
    };
    let voice = audio
        .spawn_voice_routed(
            &ff,
            &file,
            0.0,
            Playback::Once {
                duration: Some(1.0),
            },
            1.0,
            (None, 0),
            &[],
            1.0,
            Some(&matrix),
            None,
            None,
            None,
        )
        .unwrap();
    // Decoded a good way ahead before the card plays it.
    let began = std::time::Instant::now();
    while voice.shared.received_frames.load(Ordering::Relaxed) < 9600 {
        assert!(
            began.elapsed() < Duration::from_secs(20),
            "nothing decoded: {:?}",
            voice.error()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    voice.set_paused(false);
    card.mix(4800);
    // FFmpeg's sine is at an eighth of full scale.
    let p = peak(&card.channel(5));
    assert!((p - 0.125).abs() < 0.01, "{p}");
    for silent in [0, 1, 2, 3, 4, 6, 7] {
        assert_eq!(peak(&card.channel(silent)), 0.0, "channel {}", silent + 1);
    }
}
