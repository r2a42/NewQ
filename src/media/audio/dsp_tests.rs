use super::*;
use crate::show::{Duck, EqBand, EqKind};

const RATE: u32 = 48_000;

/// `secs` of a sine at `hz`, amplitude `amp`, on `width` channels alike.
fn sine(hz: f64, amp: f32, secs: f64, width: usize) -> Vec<f32> {
    let n = (secs * f64::from(RATE)) as usize;
    (0..n)
        .flat_map(|i| {
            let v = amp * (std::f64::consts::TAU * hz * i as f64 / f64::from(RATE)).sin() as f32;
            std::iter::repeat_n(v, width)
        })
        .collect()
}

fn peak_db(buf: &[f32]) -> f64 {
    20.0 * f64::from(buf.iter().fold(0.0f32, |p, s| p.max(s.abs()))).log10()
}

fn band(kind: EqKind, freq: f32, gain_db: f32, q: f32) -> EqBand {
    EqBand {
        kind,
        freq,
        gain_db,
        q,
        on: true,
    }
}

#[test]
fn a_flat_band_or_one_switched_off_builds_no_eq() {
    assert!(Eq::new(&[band(EqKind::Peak, 1000.0, 0.0, 1.0)], RATE, 2).is_none());
    let mut off = band(EqKind::LowPass, 1000.0, 0.0, 1.0);
    off.on = false;
    assert!(Eq::new(&[off], RATE, 2).is_none());
    // A newer NewQ's kind of band is flat here.
    let other = band(
        EqKind::Other(crate::show::Kept::new(serde_json::json!("Tilt"))),
        1000.0,
        6.0,
        1.0,
    );
    assert!(Eq::new(&[other], RATE, 2).is_none());
}

#[test]
fn each_kind_of_band_has_its_designed_response() {
    // Peak: the gain at its frequency, nothing far away.
    let b = Biquad::of(&band(EqKind::Peak, 1000.0, 6.0, 2.0), RATE).unwrap();
    assert!((b.response_db(1000.0, RATE) - 6.0).abs() < 0.01);
    assert!(b.response_db(50.0, RATE).abs() < 0.1);
    // Shelves: the gain past their corner, half of it at the corner.
    let b = Biquad::of(&band(EqKind::LowShelf, 200.0, -9.0, 1.0), RATE).unwrap();
    assert!((b.response_db(20.0, RATE) + 9.0).abs() < 0.2);
    assert!((b.response_db(200.0, RATE) + 4.5).abs() < 0.1);
    assert!(b.response_db(10_000.0, RATE).abs() < 0.1);
    let b = Biquad::of(&band(EqKind::HighShelf, 4000.0, 4.0, 1.0), RATE).unwrap();
    assert!((b.response_db(18_000.0, RATE) - 4.0).abs() < 0.2);
    // Filters: -3 dB at the corner, 12 dB an octave beyond.
    let b = Biquad::of(&band(EqKind::HighPass, 100.0, 0.0, 1.0), RATE).unwrap();
    assert!((b.response_db(100.0, RATE) + 3.01).abs() < 0.05);
    assert!((b.response_db(25.0, RATE) + 24.0).abs() < 0.5);
    let b = Biquad::of(&band(EqKind::LowPass, 2000.0, 0.0, 1.0), RATE).unwrap();
    assert!((b.response_db(2000.0, RATE) + 3.01).abs() < 0.05);
}

#[test]
fn a_delay_is_exactly_its_samples() {
    // 10 ms at 48 kHz: 480 samples.
    let mut d = Delay::new(10.0, RATE, 2).unwrap();
    assert_eq!(d.samples(), 480);
    let mut buf = vec![0.0f32; 1000 * 2];
    buf[0] = 1.0;
    buf[1] = -0.5;
    d.process(&mut buf, 1000);
    let at: Vec<usize> = (0..1000).filter(|f| buf[f * 2] != 0.0).collect();
    assert_eq!(at, [480]);
    assert_eq!(buf[480 * 2 + 1], -0.5);
    assert!(Delay::new(0.0, RATE, 2).is_none());
}

#[test]
fn the_limiter_never_lets_a_sample_over_its_threshold() {
    let mut l = Limiter::new(-6.0, 50.0, RATE, 2);
    let threshold = 10f32.powf(-6.0 / 20.0);
    // Quiet, then a sudden loud burst, then quiet again: in blocks of all sizes.
    let mut buf = sine(440.0, 0.1, 0.1, 2);
    buf.extend(sine(1000.0, 2.0, 0.2, 2));
    buf.extend(sine(440.0, 0.1, 0.3, 2));
    let input = buf.clone();
    let mut done = 0;
    for (k, n) in [7usize, 512, 1, 333, 1024].iter().cycle().enumerate() {
        if done >= buf.len() / 2 || k > 100_000 {
            break;
        }
        let n = (*n).min(buf.len() / 2 - done);
        l.process(&mut buf[done * 2..(done + n) * 2], n);
        done += n;
    }
    let worst = peak_db(&buf);
    assert!(worst <= -6.0 + 0.1, "{worst:.3} dB");
    // It is held back by its lookahead, and quiet sound passes untouched
    // (once it has let go).
    let lag = l.latency();
    assert_eq!(lag, (LOOKAHEAD * f64::from(RATE)).round() as usize - 1);
    for f in 100..1000 {
        assert!(
            (buf[f * 2] - input[(f - lag) * 2]).abs() < 1e-6,
            "frame {f}"
        );
    }
    let tail = (0.6 * f64::from(RATE)) as usize - 2000;
    assert!((buf[tail * 2] - input[(tail - lag) * 2]).abs() < 1e-3);
    assert!(threshold > 0.0);
}

#[test]
fn the_ducker_goes_down_by_its_amount_in_its_attack_and_back_in_its_release() {
    let d = Duck {
        by: crate::show::BusId(1),
        amount_db: 12.0,
        attack_ms: 100.0,
        release_ms: 400.0,
        threshold_db: -40.0,
    };
    let mut duck = Ducker::new(&d, RATE);
    let ms = |m: usize| m * RATE as usize / 1000;
    // The key is loud: half way through the attack it is half way down.
    let mut buf = vec![1.0f32; ms(50)];
    duck.process(&mut buf, ms(50), 1, 0.5);
    assert!((duck.db + 6.0).abs() < 0.01, "{}", duck.db);
    let mut buf = vec![1.0f32; ms(60)];
    duck.process(&mut buf, ms(60), 1, 0.5);
    assert_eq!(duck.db, -12.0);
    assert!((20.0 * buf.last().unwrap().log10() + 12.0).abs() < 0.01);
    // Quiet key (under the threshold): back up over the release.
    let mut buf = vec![1.0f32; ms(200)];
    duck.process(&mut buf, ms(200), 1, 0.001);
    assert!((duck.db + 6.0).abs() < 0.01, "{}", duck.db);
}
