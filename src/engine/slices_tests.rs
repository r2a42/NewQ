//! Cues played as slices (`media::slices`) by the engine, with real FFmpeg
//! and sound cards the test drives (`AudioOut::with_manual_device`), on a
//! shared clock the test moves (CLAUDE.md, Timing tests): the length a cue
//! has before and after a devamp, the slice it is in, the end, a film's
//! picture along its slices and held at its end, a slow film's devamp
//! margin, a loop with an envelope left as it was, and computers leaving a
//! slice after the same pass (a late command, one put right, one that joins
//! late).

use super::super::*;
use crate::media::audio::{AudioOut, ManualMix};
use crate::show::{CueType, Show, SliceMarker};
use std::time::{Duration, Instant};

const RATE: f64 = 48_000.0;

/// An engine with a card the test plays (from shared time `began`).
struct Side {
    e: Engine,
    card: ManualMix,
    began: f64,
}

impl Side {
    fn new(ff: &crate::media::ffmpeg::Ffmpeg, began: f64) -> Side {
        let (audio, card) = AudioOut::with_manual_device();
        let mut e = Engine::for_tests();
        e.ff = Some(ff.clone());
        e.audio = audio;
        Side { e, card, began }
    }

    /// Its card's buffers due by shared time `now`, then a tick at `now`.
    fn to(&mut self, show: &Show, now: f64) {
        let due = ((now - self.began).max(0.0) * RATE) as u64;
        while self.card.frames + 480 <= due {
            self.card.mix(480);
        }
        self.e.tick_shared(show, now);
    }

    fn cue(&self, id: CueId) -> Option<&ActiveCue> {
        self.e.active.iter().find(|a| a.cue_id == id)
    }
}

/// The test's shared clock: a step a pass, never ahead of the wall clock.
struct Clock {
    t0: Instant,
    now: f64,
}

impl Clock {
    fn new() -> Clock {
        Clock {
            t0: Instant::now(),
            now: 0.0,
        }
    }

    fn wall(&self) -> f64 {
        self.t0.elapsed().as_secs_f64()
    }

    fn step(&mut self, by: f64) -> f64 {
        self.now += by;
        let ahead = self.now - self.wall();
        if ahead > 0.0 {
            std::thread::sleep(Duration::from_secs_f64(ahead));
        }
        self.now
    }
}

/// A sound cue of the 5 s tone: an intro 0..1 once, a loop 1..2 until
/// devamped, an outro 2..3 once.
fn vamp(show: &mut Show, ty: CueType, file: &std::path::Path) -> CueId {
    let mut c = show.make_cue(ty, Some(file.to_path_buf()), show.cues.len());
    let m = c.kind.media_mut().unwrap();
    m.end = Some(3.0);
    m.slice_markers = vec![
        SliceMarker { at: 1.0, plays: 1 },
        SliceMarker { at: 2.0, plays: 0 },
    ];
    let id = c.id;
    show.cues.push(c);
    id
}

#[test]
fn a_devamp_moves_a_sliced_sound_on_and_it_ends_after_its_outro() {
    let Some((ff, tone)) = crate::media::test_media("tone_5s.wav") else {
        return;
    };
    let mut show = Show::default();
    let id = vamp(&mut show, CueType::Audio, &tone);
    let mut s = Side::new(&ff, 0.0);
    // Until devamped it has no end.
    let cue = show.cue(id).unwrap().clone();
    let mut clock = Clock::new();
    while s.e.cue_duration(&show, &cue).is_none() {
        assert!(clock.wall() < 20.0, "the file was never read");
        let now = clock.step(0.01);
        s.to(&show, now);
    }
    assert_eq!(s.e.cue_duration(&show, &cue), Some(None));
    let fired = clock.now;
    s.e.fire(&show, id);
    while s.cue(id).is_none() {
        assert!(clock.wall() < fired + 30.0, "never started");
        let now = clock.step(0.005);
        s.to(&show, now);
    }
    // In the loop's second pass (2.5 s), well before its end: no end yet.
    loop {
        let now = clock.step(0.005);
        s.to(&show, now);
        assert!(clock.wall() < fired + 30.0, "never got into the loop");
        let Some(a) = s.cue(id).filter(|a| a.started) else {
            continue;
        };
        if a.elapsed >= 2.4 {
            break;
        }
    }
    let a = s.cue(id).unwrap();
    assert!(a.course.is_some() && a.pass_len.is_none());
    assert_eq!(a.duration, None);
    let p = a.slice_place().unwrap();
    assert_eq!((p.slice, p.pass), (1, 1), "{p:?}");
    let devamp = {
        let mut c = show.make_cue(CueType::Control, None, show.cues.len());
        c.kind = CueKind::Control(ControlCue {
            action: ControlAction::Devamp,
            target: Some(id),
            ..Default::default()
        });
        let d = c.id;
        show.cues.push(c);
        d
    };
    let at = s.cue(id).unwrap().elapsed;
    s.e.fire(&show, devamp);
    // Under a second before the pass ends at 3 s: the pass after it is the
    // last (`DEVAMP_MARGIN`), then the outro: 1 + 3 + 1 s in all.
    let a = s.cue(id).unwrap();
    let want = if at + crate::media::slices::DEVAMP_MARGIN < 3.0 {
        4.0
    } else {
        5.0
    };
    assert!(
        (a.duration.unwrap() - want).abs() < 1e-9,
        "devamped at {at}: {:?}",
        a.duration
    );
    // A second devamp now finds nothing left going round.
    s.e.fire(&show, devamp);
    assert!(
        s.e.messages
            .iter()
            .any(|(_, m)| m.contains("not a loop that is playing")),
        "{:?}",
        s.e.messages
    );
    // It plays the outro and ends at its end, by its sound.
    let mut last = 0.0;
    while let Some(a) = s.cue(id) {
        last = a.elapsed;
        if let Some(p) = a.slice_place()
            && a.elapsed > want - 0.9
            && a.elapsed < want - 0.1
        {
            assert_eq!(p.slice, 2, "the outro at {}", a.elapsed);
        }
        let now = clock.step(0.005);
        s.to(&show, now);
        assert!(clock.wall() < fired + 40.0, "never ended");
    }
    assert!((last - want).abs() < 0.1, "ended at {last}, not {want}");
}

#[test]
fn a_film_plays_its_picture_and_sound_along_its_slices() {
    let Some((ff, film)) = crate::media::test_media("testsrc_10s.mp4") else {
        return;
    };
    let mut show = Show::default();
    let mut c = show.make_cue(CueType::Video, Some(film), 0);
    let m = c.kind.media_mut().unwrap();
    // 0..1 twice, then 1..2 once: three seconds in all.
    m.end = Some(2.0);
    m.slice_markers = vec![SliceMarker { at: 1.0, plays: 2 }];
    let id = c.id;
    let cue = c.clone();
    show.cues.push(c);
    let mut s = Side::new(&ff, 0.0);
    let mut clock = Clock::new();
    while s.e.cue_duration(&show, &cue).is_none() {
        assert!(clock.wall() < 20.0, "the file was never read");
        let now = clock.step(0.01);
        s.to(&show, now);
    }
    assert_eq!(s.e.cue_duration(&show, &cue), Some(Some(3.0)));
    let fired = clock.now;
    s.e.fire(&show, id);
    let shown_before = s.e.keeping().shown;
    while s.cue(id).is_none_or(|a| !a.started) {
        assert!(clock.wall() < fired + 30.0, "never started");
        let now = clock.step(0.005);
        s.to(&show, now);
    }
    let mut last = 0.0;
    while let Some(a) = s.cue(id) {
        if a.started {
            assert_eq!(a.duration, Some(3.0));
            last = a.elapsed;
        }
        let now = clock.step(0.005);
        s.to(&show, now);
        assert!(clock.wall() < fired + 40.0, "never ended");
    }
    // Its pictures came all through its passes (three seconds of them).
    let shown = s.e.keeping().shown - shown_before;
    assert!(
        shown >= 50,
        "{shown} pictures shown {:?}",
        s.e.take_problems()
    );
    assert!((last - 3.0).abs() < 0.15, "ended at {last}");
    assert!(s.e.take_problems().is_empty(), "{:?}", s.e.take_problems());
}

/// Fire `id` on `s` and tick until it has started, by the test's clock.
fn start(s: &mut Side, show: &Show, clock: &mut Clock, id: CueId) {
    s.e.fire(show, id);
    let fired = clock.wall();
    while s.cue(id).is_none_or(|a| !a.started) {
        assert!(clock.wall() < fired + 30.0, "never started");
        let now = clock.step(0.005);
        s.to(show, now);
    }
}

/// A film made here at `fps` frames a second, `secs` long, with no sound.
fn slow_film(ff: &crate::media::ffmpeg::Ffmpeg, fps: u32, secs: u32) -> Option<std::path::PathBuf> {
    let dir = std::env::temp_dir().join(format!("newq_slices_film_{}", std::process::id()));
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("slow_{fps}_{secs}.mp4"));
    if !path.is_file() {
        let made = ff
            .command()
            .args([
                "-y",
                "-f",
                "lavfi",
                "-i",
                &format!("testsrc=size=160x120:rate={fps}:duration={secs}"),
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&path)
            .output()
            .ok()?;
        if !made.status.success() {
            return None;
        }
    }
    Some(path)
}

/// Ticked as a single computer ticks (no shared clock): a film set to hold
/// its last frame is held there, sliced or not; slices don't end it at its
/// length.
#[test]
fn a_sliced_film_set_to_hold_its_last_frame_stays_up_past_its_length() {
    let Some((ff, film)) = crate::media::test_media("testsrc_10s.mp4") else {
        return;
    };
    for sliced in [false, true] {
        let mut show = Show::default();
        let mut c = show.make_cue(CueType::Video, Some(film.clone()), 0);
        let m = c.kind.media_mut().unwrap();
        m.end = Some(2.0);
        if sliced {
            m.slice_markers = vec![SliceMarker { at: 1.0, plays: 1 }];
        }
        m.hold_last_frame = true;
        // (With no fade-out of its own: one fades it away at its end.)
        m.fade_out = 0.0;
        let id = c.id;
        show.cues.push(c);
        let mut e = Engine::for_tests();
        e.ff = Some(ff.clone());
        e.fire(&show, id);
        let t0 = Instant::now();
        let mut last = Instant::now();
        let mut seen = false;
        loop {
            let a = e.active.iter().find(|a| a.cue_id == id);
            if let Some(a) = a.filter(|a| a.started) {
                assert_eq!(a.course.is_some(), sliced);
                seen = true;
                if a.held && a.elapsed >= 2.6 {
                    break;
                }
            } else if seen {
                panic!("sliced {sliced}: ended at its length");
            }
            assert!(
                t0.elapsed() < Duration::from_secs(30),
                "sliced {sliced}: never held"
            );
            std::thread::sleep(Duration::from_millis(5));
            let now = Instant::now();
            e.tick(&show, now.duration_since(last).as_secs_f64());
            last = now;
        }
    }
}

/// The level envelope is no reason to play a cue as slices: an endless loop
/// with one scrubs within its pass and devamps on into the rest of the file
/// exactly as without.
#[test]
fn an_envelope_leaves_a_loop_as_it_was() {
    let Some((ff, tone)) = crate::media::test_media("tone_5s.wav") else {
        return;
    };
    let run = |envelope: bool| {
        let mut show = Show::default();
        let mut c = show.make_cue(CueType::Audio, Some(tone.clone()), 0);
        let m = c.kind.media_mut().unwrap();
        m.loop_media = true;
        m.end = Some(1.0);
        m.play_on = true;
        if envelope {
            m.envelope = vec![crate::show::Keyframe {
                t: 0.5,
                v: -6.0,
                curve: crate::show::Curve::Linear,
            }];
        }
        let id = c.id;
        show.cues.push(c);
        let mut s = Side::new(&ff, 0.0);
        let mut clock = Clock::new();
        start(&mut s, &show, &mut clock, id);
        let a = s.cue(id).unwrap();
        assert!(a.course.is_none(), "not as slices");
        assert_eq!(a.scrub_length(&show), Some(1.0), "a pass to scrub in");
        // Devamped 0.1 s before a pass ends: the next pass boundary, as before.
        while s.cue(id).unwrap().elapsed < 1.9 {
            let now = clock.step(0.005);
            s.to(&show, now);
        }
        s.e.control_target(&show, ControlAction::Devamp, id, "test");
        let mut end = None;
        while let Some(a) = s.cue(id) {
            end = a.duration;
            if s.cue(id)
                .is_some_and(|a| a.duration.is_some_and(|d| a.elapsed > d - 3.0))
            {
                break;
            }
            let now = clock.step(0.005);
            s.to(&show, now);
            assert!(clock.wall() < 40.0, "never went on");
        }
        end.expect("an end")
    };
    let (with, without) = (run(true), run(false));
    assert!((with - without).abs() < 1e-6, "{with} {without}");
}

/// A low frame rate film's picture is read further ahead than a second: the
/// devamp's margin is the file's (eight frames at 2 frames a second: 4 s).
#[test]
fn a_slow_films_devamp_leaves_room_for_its_picture_reader() {
    let Some((ff, _)) = crate::media::test_media("testsrc_10s.mp4") else {
        return;
    };
    let Some(film) = slow_film(&ff, 2, 10) else {
        return;
    };
    let mut show = Show::default();
    let mut c = show.make_cue(CueType::Video, Some(film), 0);
    let m = c.kind.media_mut().unwrap();
    // 0..2 once, 2..6 until devamped, 6..8 once.
    m.end = Some(8.0);
    m.slice_markers = vec![
        SliceMarker { at: 2.0, plays: 1 },
        SliceMarker { at: 6.0, plays: 0 },
    ];
    let id = c.id;
    show.cues.push(c);
    let mut s = Side::new(&ff, 0.0);
    let mut clock = Clock::new();
    start(&mut s, &show, &mut clock, id);
    while s.cue(id).unwrap().elapsed < 2.5 {
        assert!(clock.wall() < 40.0);
        let now = clock.step(0.005);
        s.to(&show, now);
    }
    // 3.5 s before the loop's first pass ends, within 4 s: after the second.
    s.e.control_target(&show, ControlAction::Devamp, id, "test");
    assert_eq!(s.cue(id).unwrap().duration, Some(2.0 + 8.0 + 2.0));
}

/// A sliced sound on a primary and a follower, and on a third that is let
/// go its own way. The follower's devamp command comes 50 ms late, across
/// the end of a pass by the margin: worked out at the command's time, it
/// leaves after the same pass as the primary. The third is devamped at the
/// wrong time by itself; the primary's heartbeat puts its record right and
/// its readers on the primary's pass. A fourth joins after the devamp and
/// is started part way from the heartbeat, on the same course.
#[test]
fn computers_leave_a_slice_after_the_same_pass_and_put_a_different_one_right() {
    let Some((ff, tone)) = crate::media::test_media("tone_5s.wav") else {
        return;
    };
    let mut show = Show::default();
    let id = vamp(&mut show, CueType::Audio, &tone);
    // A longer outro: 2..5.
    show.cue_mut(id).unwrap().kind.media_mut().unwrap().end = Some(5.0);
    let mut p = Side::new(&ff, 0.0);
    let mut f = Side::new(&ff, 0.0);
    let mut g = Side::new(&ff, 0.0);
    let mut clock = Clock::new();
    for s in [&mut p, &mut f, &mut g] {
        s.e.tick_shared(&show, 0.0);
        s.e.load_ahead(&show, id);
    }
    while !(p.e.prepared.len() == 1 && f.e.prepared.len() == 1 && g.e.prepared.len() == 1) {
        assert!(clock.wall() < 30.0, "never got ready");
        let now = clock.step(0.01);
        for s in [&mut p, &mut f, &mut g] {
            s.to(&show, now);
        }
    }
    let fire_at = clock.now + 0.2;
    // 30 ms before the margin reaches the end of the loop's second pass (3 s).
    let devamp_at = fire_at + 1.97;
    let late = 0.05;
    let cmd = crate::net::play::Command::Control {
        action: ControlAction::Devamp,
        target: id,
        from: "OSC".into(),
    };
    let (mut fired, mut devamped, mut f_devamped, mut g_devamped) = (false, false, false, false);
    let mut joiner: Option<Side> = None;
    let mut doubts_g = net::NetCorrection::default();
    let mut doubts_j = net::NetCorrection::default();
    let (mut compared, mut g_compared) = (0, 0);
    let mut now = clock.now;
    loop {
        assert!(clock.wall() < fire_at + 60.0, "never compared");
        // The joiner's start is waited for with the shared clock held.
        let waiting = joiner
            .as_ref()
            .is_some_and(|j| j.cue(id).is_none_or(|c| !c.started));
        if waiting {
            std::thread::sleep(Duration::from_millis(5));
        } else {
            now = clock.step(0.004);
        }
        if !fired && now >= fire_at {
            for s in [&mut p, &mut f, &mut g] {
                s.to(&show, fire_at);
                s.e.fire(&show, id);
            }
            fired = true;
        }
        if fired && !devamped && now >= devamp_at {
            p.to(&show, devamp_at);
            p.e.net_apply(&show, &cmd, 0.0);
            devamped = true;
        }
        if devamped && !f_devamped && now >= devamp_at + late {
            f.to(&show, devamp_at + late);
            f.e.net_apply(&show, &cmd, late);
            f_devamped = true;
        }
        if devamped && !g_devamped && now >= devamp_at + 0.5 {
            g.to(&show, devamp_at + 0.5);
            g.e.control_target(&show, ControlAction::Devamp, id, "by itself");
            g_devamped = true;
        }
        if !waiting {
            for s in [&mut p, &mut f, &mut g] {
                s.to(&show, now);
            }
        }
        if let Some(j) = &mut joiner {
            j.to(&show, now);
        }
        if !(f_devamped && g_devamped) {
            continue;
        }
        let Some(a) = p.cue(id) else {
            panic!("over before it was compared: {compared} {g_compared}");
        };
        // The primary and the late follower: one record, one end (1 + 2 + 3 s).
        let b = f.cue(id).expect("the follower plays");
        assert_eq!(a.slices_left(), [[1, 2]]);
        assert_eq!(b.slices_left(), a.slices_left(), "the late command");
        assert_eq!(b.duration, a.duration);
        assert!((a.duration.unwrap() - 6.0).abs() < 1e-9, "{:?}", a.duration);
        let ps = p.e.net_state(now);
        // The third, put right by the heartbeat.
        let _ = g.e.net_correct(&show, &ps, now, &mut doubts_g);
        if let Some(c) = g.cue(id)
            && !c.seeking()
            && c.slices_left() == a.slices_left()
            && let (Some(x), Some(y)) = (c.slice_place(), a.slice_place())
            && (c.elapsed - a.elapsed).abs() < 0.01
        {
            assert_eq!(
                (x.slice, x.pass),
                (y.slice, y.pass),
                "the third at {}",
                c.elapsed
            );
            assert_eq!(c.duration, a.duration);
            g_compared += 1;
        }
        // The fourth joins in the loop's last pass.
        if joiner.is_none() && now >= fire_at + 2.3 {
            joiner = Some(Side::new(&ff, now));
        }
        if let Some(j) = &mut joiner {
            let _ = j.e.net_correct(&show, &ps, now, &mut doubts_j);
            if let Some(c) = j.cue(id).filter(|c| c.started) {
                assert_eq!(c.slices_left(), a.slices_left());
                assert!((c.duration.unwrap() - 6.0).abs() < 1e-6, "{:?}", c.duration);
                if let (Some(x), Some(y)) = (c.slice_place(), a.slice_place())
                    && (c.elapsed - a.elapsed).abs() < 0.01
                {
                    assert_eq!((x.slice, x.pass), (y.slice, y.pass));
                    compared += 1;
                }
            }
        }
        if compared >= 20 && g_compared >= 20 {
            break;
        }
    }
}
