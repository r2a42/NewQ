//! A sound played as slices (`media::slices`) through the fake device: every
//! sample of a file whose samples count themselves, so a join that loses or
//! repeats a single sample shows; a devamp moving it on; a seek part way;
//! the envelope's level on the samples.

use super::*;
use crate::media::slices::{Course, Envelope, Leaves, Plan};
use crate::show::{Curve, Keyframe};

const RATE: u32 = 48_000;
/// Sample `k` of the counting file is `k / SCALE` (exact in f32), on the
/// left; the right is its negative.
const SCALE: f32 = 1_048_576.0;

/// A WAV of 32-bit floats at the device's rate, `secs` long, whose samples count.
fn counting_wav(secs: u32) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("newq_slices_wav_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let n = std::thread::current().id();
    let path = dir.join(format!("count_{secs}_{n:?}.wav").replace(['(', ')'], ""));
    let frames = RATE * secs;
    let data_len = frames * 8;
    let mut b: Vec<u8> = Vec::with_capacity(44 + data_len as usize);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&3u16.to_le_bytes()); // IEEE float
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&RATE.to_le_bytes());
    b.extend_from_slice(&(RATE * 8).to_le_bytes());
    b.extend_from_slice(&8u16.to_le_bytes());
    b.extend_from_slice(&32u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    for k in 0..frames {
        let v = k as f32 / SCALE;
        b.extend_from_slice(&v.to_le_bytes());
        b.extend_from_slice(&(-v).to_le_bytes());
    }
    std::fs::write(&path, b).unwrap();
    path
}

/// The voice's sound as the device was given it, frame by frame (the left
/// channel; the right is checked to be its negative), until it ends.
/// `each` is called with the frames played so far before each buffer.
fn play(
    ff: &Ffmpeg,
    wav: &std::path::Path,
    course: Arc<Course>,
    from: f64,
    envelope: Option<Envelope>,
    each: impl FnMut(u64),
) -> Vec<f32> {
    play_as(
        ff,
        wav,
        Some(course),
        0.0,
        Playback::Once { duration: None },
        from,
        envelope,
        each,
    )
}

/// `play`, with no course (as before slices): from `start` as `playback` says.
#[allow(clippy::too_many_arguments)]
fn play_as(
    ff: &Ffmpeg,
    wav: &std::path::Path,
    course: Option<Arc<Course>>,
    start: f64,
    playback: Playback,
    from: f64,
    envelope: Option<Envelope>,
    mut each: impl FnMut(u64),
) -> Vec<f32> {
    let (device, rx) = Device::for_test(2);
    let mut audio = AudioOut::new();
    audio.devices.insert(None, device);
    let voice = audio
        .spawn_voice_sliced(
            ff,
            wav,
            start,
            playback,
            1.0,
            (None, 0),
            &[],
            1.0,
            None,
            None,
            None,
            None,
            Some(Sliced {
                course,
                from,
                envelope,
            }),
        )
        .unwrap();
    voice.set_paused(false);
    let mut mv = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let mut out = Vec::new();
    let mut mix = vec![0.0f32; 480 * 2];
    let began = std::time::Instant::now();
    loop {
        let played = mv.shared.played_frames.load(Ordering::Relaxed);
        each(played);
        mix.fill(0.0);
        let alive = mix_voice(&mut mv, &mut mix, 480, 2);
        let now = mv.shared.played_frames.load(Ordering::Relaxed);
        for f in mix[..(now - played) as usize * 2].as_chunks::<2>().0 {
            assert_eq!(f[1], -f[0], "the right is the left's negative");
            out.push(f[0]);
        }
        if !alive {
            break;
        }
        assert!(
            began.elapsed() < Duration::from_secs(60),
            "never finished: {} frames",
            out.len()
        );
        if now == played {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    assert!(voice.error().is_none(), "{:?}", voice.error());
    out
}

/// The frames of the file from `a` to `b` seconds.
fn frames(a: f64, b: f64) -> std::ops::Range<u32> {
    (a * f64::from(RATE)).round() as u32..(b * f64::from(RATE)).round() as u32
}

/// Where `got` first differs from `want`, for the message.
fn first_difference(got: &[f32], want: &[u32]) -> Option<(usize, f32, f32)> {
    got.iter()
        .zip(want)
        .enumerate()
        .map(|(i, (g, w))| (i, *g, *w as f32 / SCALE))
        .find(|(_, g, w)| g != w)
}

fn check(got: &[f32], want: &[u32]) {
    if let Some((i, g, w)) = first_difference(got, want) {
        panic!("frame {i}: {} where {} was wanted", g * SCALE, w * SCALE);
    }
    assert_eq!(got.len(), want.len(), "how many frames");
}

#[test]
fn slices_play_their_counts_joined_to_the_sample() {
    let Some((ff, _)) = crate::media::test_media("tone_5s.wav") else {
        return;
    };
    let wav = counting_wav(4);
    // Once 0..1, three times 1..2 (a loop back to its start each time), once
    // 2..3, then the end: the out point.
    let plan = Plan::new(0.0, 3.0, &[(1.0, 1), (2.0, 3)], Some(1), None);
    let got = play(
        &ff,
        &wav,
        Course::new(plan, Leaves::default()),
        0.0,
        None,
        |_| {},
    );
    let want: Vec<u32> = frames(0.0, 1.0)
        .chain(frames(1.0, 2.0))
        .chain(frames(1.0, 2.0))
        .chain(frames(1.0, 2.0))
        .chain(frames(2.0, 3.0))
        .collect();
    check(&got, &want);
}

#[test]
fn a_devamp_moves_a_loop_on_to_the_next_slice_after_its_pass() {
    let Some((ff, _)) = crate::media::test_media("tone_5s.wav") else {
        return;
    };
    let wav = counting_wav(4);
    // An intro 0..0.5, a loop 0.5..1.25 until devamped, an outro 1.25..2.
    let plan = Plan::new(0.0, 2.0, &[(0.5, 1), (1.25, 0)], Some(1), None);
    let course = Course::new(plan, Leaves::default());
    let mut devamped = None;
    let c = course.clone();
    let got = play(&ff, &wav, course, 0.0, None, |played| {
        // Two and a bit passes in, devamp (as the engine does: the margin).
        let t = played as f64 / f64::from(RATE);
        if devamped.is_none() && t >= 0.5 + 2.2 * 0.75 {
            devamped = Some(c.devamp(t, crate::media::slices::DEVAMP_MARGIN).unwrap());
        }
    });
    let d = devamped.expect("devamped");
    assert_eq!(d.slice, 1);
    // 2.15 s in: 1.85 s into the loop, past the margin of its third pass's
    // end (2.75 s): the fourth is the last.
    assert_eq!(d.passes, 4);
    let mut want: Vec<u32> = frames(0.0, 0.5).collect();
    for _ in 0..d.passes {
        want.extend(frames(0.5, 1.25));
    }
    want.extend(frames(1.25, 2.0));
    check(&got, &want);
    // Where the outro begins is where the plan says.
    assert_eq!(
        frames(0.0, d.at).len(),
        want.len() - frames(1.25, 2.0).len()
    );
}

#[test]
fn a_course_started_part_way_and_played_on_past_the_last_slice() {
    let Some((ff, _)) = crate::media::test_media("tone_5s.wav") else {
        return;
    };
    let wav = counting_wav(4);
    // A loop 1..2 to the end, played on to the end of the file once left.
    let plan = Plan::new(0.0, 2.0, &[(1.0, 1)], None, Some(4.0));
    let mut left = Leaves::default();
    left.set(1, 2);
    // Started 1.5 s into the course: half way through the first pass of the loop.
    let got = play(&ff, &wav, Course::new(plan, left), 1.5, None, |_| {});
    let want: Vec<u32> = frames(1.5, 2.0)
        .chain(frames(1.0, 2.0))
        .chain(frames(2.0, 4.0))
        .collect();
    check(&got, &want);
}

#[test]
fn the_envelope_sets_the_level_of_each_sample_by_its_place_in_the_file() {
    let Some((ff, _)) = crate::media::test_media("tone_5s.wav") else {
        return;
    };
    let wav = counting_wav(2);
    let k = |t, v| Keyframe {
        t,
        v,
        curve: Curve::Linear,
    };
    // 0 dB to -12 dB over the first second (linear in dB), -12 after; the
    // slice 0.5..1 goes round twice and has the same levels each time.
    let env = Envelope::new(&[k(0.0, 0.0), k(1.0, -12.0)]).unwrap();
    let plan = Plan::new(0.0, 1.5, &[(0.5, 1), (1.0, 2)], Some(1), None);
    let got = play(
        &ff,
        &wav,
        Course::new(plan, Leaves::default()),
        0.0,
        Some(env.clone()),
        |_| {},
    );
    let order: Vec<u32> = frames(0.0, 0.5)
        .chain(frames(0.5, 1.0))
        .chain(frames(0.5, 1.0))
        .chain(frames(1.0, 1.5))
        .collect();
    assert_eq!(got.len(), order.len());
    for (i, (g, f)) in got.iter().zip(&order).enumerate() {
        let t = f64::from(*f) / f64::from(RATE);
        let want = (*f as f32 / SCALE) * env.gain(t);
        assert!(
            (g - want).abs() <= want.abs() * 1e-6 + 1e-9,
            "frame {i} (file {t:.5} s): {g} where {want} was wanted"
        );
    }
    // Half way: -6 dB; at 1 s and after: -12 dB.
    let at = |t: f64| order.iter().position(|f| *f == frames(0.0, t).end).unwrap();
    let ratio = |i: usize| got[i] / (order[i] as f32 / SCALE);
    assert!((ratio(at(0.5)) - 0.501_187).abs() < 1e-4);
    assert!((ratio(at(1.2)) - 0.251_189).abs() < 1e-4);
}

/// The envelope on a sound played as before slices (no markers): by each
/// sample's place in the file, with no out point and no length known, and
/// through a loop jumped into part way (its first pass starts in the slice).
#[test]
fn the_envelope_is_played_on_a_sound_without_slices() {
    let Some((ff, _)) = crate::media::test_media("tone_5s.wav") else {
        return;
    };
    let wav = counting_wav(2);
    let k = |t, v| Keyframe {
        t,
        v,
        curve: Curve::Linear,
    };
    let env = Envelope::new(&[k(0.0, 0.0), k(2.0, -24.0)]).unwrap();
    let check = |got: &[f32], order: &[u32]| {
        assert_eq!(got.len(), order.len(), "how many frames");
        for (i, (g, f)) in got.iter().zip(order).enumerate() {
            let t = f64::from(*f) / f64::from(RATE);
            let want = (*f as f32 / SCALE) * env.gain(t);
            assert!(
                (g - want).abs() <= want.abs() * 1e-6 + 1e-9,
                "frame {i} (file {t:.5} s): {g} where {want} was wanted"
            );
        }
    };
    // Once, from 0.5 s, to the end of the file (no out point, no length).
    let got = play_as(
        &ff,
        &wav,
        None,
        0.5,
        Playback::Once { duration: None },
        0.0,
        Some(env.clone()),
        |_| {},
    );
    check(&got, &frames(0.5, 2.0).collect::<Vec<_>>());
    // A loop of 0.5..1.5 played twice, jumped into 0.25 s in.
    let pb = Playback::Slice {
        len: 1.0,
        passes: Some(2),
    }
    .started_at(0.25);
    let got = play_as(&ff, &wav, None, 0.5, pb, 0.0, Some(env.clone()), |_| {});
    let order: Vec<u32> = frames(0.75, 1.5).chain(frames(0.5, 1.5)).collect();
    check(&got, &order);
}
