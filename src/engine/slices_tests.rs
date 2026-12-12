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

/// A counted last slice (four plays) devamped 0.3 s before a pass ends: the
/// pass playing is its last (no margin: nothing comes after), and the cue
/// is gone at that length, with no part of another pass played.
#[test]
fn a_counted_last_slice_devamped_ends_at_the_end_of_its_pass() {
    let Some((ff, tone)) = crate::media::test_media("tone_5s.wav") else {
        return;
    };
    let mut show = Show::default();
    let mut c = show.make_cue(CueType::Audio, Some(tone), 0);
    let m = c.kind.media_mut().unwrap();
    m.end = Some(2.0);
    m.slice_markers = vec![SliceMarker { at: 1.0, plays: 1 }];
    m.loop_media = true;
    m.loop_count = 4;
    let id = c.id;
    show.cues.push(c);
    let mut s = Side::new(&ff, 0.0);
    let mut clock = Clock::new();
    start(&mut s, &show, &mut clock, id);
    assert_eq!(s.cue(id).unwrap().duration, Some(5.0));
    while s.cue(id).unwrap().elapsed < 2.7 {
        assert!(clock.wall() < 30.0);
        let now = clock.step(0.004);
        s.to(&show, now);
    }
    s.e.control_target(&show, ControlAction::Devamp, id, "test");
    assert_eq!(s.cue(id).unwrap().duration, Some(3.0));
    let mut last = 0.0;
    while let Some(a) = s.cue(id) {
        last = a.elapsed;
        assert!(clock.wall() < 40.0, "never ended");
        let now = clock.step(0.004);
        s.to(&show, now);
    }
    assert!(last < 3.0 + 0.01, "it played on to {last}");
}

/// A primary and a follower playing the vamp, fired at one shared time; the
/// follower's own devamp (`Some`) at cue time 1.5, the primary's not.
fn two_playing(
    ff: &crate::media::ffmpeg::Ffmpeg,
    tone: &std::path::Path,
) -> (Show, CueId, Side, Side, Clock, f64) {
    two_playing_as(ff, tone, CueType::Audio)
}

/// `two_playing`, of a cue of `ty`.
fn two_playing_as(
    ff: &crate::media::ffmpeg::Ffmpeg,
    tone: &std::path::Path,
    ty: CueType,
) -> (Show, CueId, Side, Side, Clock, f64) {
    let mut show = Show::default();
    let id = vamp(&mut show, ty, tone);
    let mut p = Side::new(ff, 0.0);
    let mut g = Side::new(ff, 0.0);
    let mut clock = Clock::new();
    for s in [&mut p, &mut g] {
        s.e.tick_shared(&show, 0.0);
        s.e.load_ahead(&show, id);
    }
    while !(p.e.prepared.len() == 1 && g.e.prepared.len() == 1) {
        assert!(clock.wall() < 30.0, "never got ready");
        let now = clock.step(0.01);
        for s in [&mut p, &mut g] {
            s.to(&show, now);
        }
    }
    let fire_at = clock.now + 0.2;
    for s in [&mut p, &mut g] {
        s.to(&show, fire_at);
        s.e.fire(&show, id);
    }
    clock.now = fire_at;
    // Both started, then the follower devamped by itself at 1.5 s.
    loop {
        assert!(clock.wall() < fire_at + 30.0, "never started");
        let now = clock.step(0.004);
        for s in [&mut p, &mut g] {
            s.to(&show, now);
        }
        if g.cue(id).is_some_and(|a| a.started && a.elapsed >= 1.5)
            && p.cue(id).is_some_and(|a| a.started)
        {
            break;
        }
    }
    g.e.control_target(&show, ControlAction::Devamp, id, "by itself");
    assert_eq!(g.cue(id).unwrap().slices_left(), [[1, 2]]);
    (show, id, p, g, clock, fire_at)
}

/// The primary's record is taken only once it has differed at two
/// heartbeats in a row, and is said as a correction; the follower's decoders
/// are then started again a little ahead of where it is, its time and anchor
/// never moved (R21).
/// A film made here with a sound: `secs` long, 25 frames a second, a tone.
fn film_with_sound(ff: &crate::media::ffmpeg::Ffmpeg, secs: u32) -> Option<std::path::PathBuf> {
    let dir = std::env::temp_dir().join(format!("newq_slices_film_{}", std::process::id()));
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("sound_{secs}.mp4"));
    if !path.is_file() {
        let made = ff
            .command()
            .args([
                "-y",
                "-f",
                "lavfi",
                "-i",
                &format!("testsrc=size=160x120:rate=25:duration={secs}"),
                "-f",
                "lavfi",
                "-i",
                &format!("sine=frequency=440:duration={secs}"),
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-shortest",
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

/// The primary's record is taken only once it has differed at two
/// heartbeats in a row, and is said as a correction; the follower's decoders
/// are then started again a little ahead of where it is and come in only
/// when the cue gets there: its time goes on by the shared clock all along
/// (the old sound and picture playing meanwhile), its anchor never moves,
/// and the new sound and picture are where the cue is, not ahead (R21). A
/// sound cue and a film with sound.
#[test]
fn a_followers_different_slices_are_put_right_after_two_heartbeats_without_moving_its_time() {
    let Some((ff, tone)) = crate::media::test_media("tone_5s.wav") else {
        return;
    };
    let Some(film) = film_with_sound(&ff, 6) else {
        return;
    };
    for (ty, file) in [(CueType::Audio, tone), (CueType::Video, film)] {
        put_right_in_step(&ff, &file, ty);
    }
}

fn put_right_in_step(ff: &crate::media::ffmpeg::Ffmpeg, file: &std::path::Path, ty: CueType) {
    let (show, id, mut p, mut g, mut clock, _) = two_playing_as(ff, file, ty);
    // At 2.3 s its readers may be past 3 s, where its own record ends the
    // vamp and the primary's doesn't: they must start again.
    while g.cue(id).unwrap().elapsed < 2.3 {
        let now = clock.step(0.004);
        for s in [&mut p, &mut g] {
            s.to(&show, now);
        }
    }
    let mut doubts = net::NetCorrection::default();
    let now = clock.now;
    let ps = p.e.net_state(now);
    assert!(ps.cues.iter().all(|c| c.left.is_empty()));
    // One heartbeat: a doubt only.
    let done = g.e.net_correct(&show, &ps, now, &mut doubts);
    assert_eq!(g.cue(id).unwrap().slices_left(), [[1, 2]], "{done:?}");
    assert!(!done.iter().any(|d| d.contains("slices")), "{done:?}");
    // The same heartbeat again (the same seq): now it is taken.
    let (anchor, elapsed) = {
        let a = g.cue(id).unwrap();
        (a.anchor, a.elapsed)
    };
    let done = g.e.net_correct(&show, &ps, now, &mut doubts);
    assert!(
        done.iter().any(|d| d.contains("slices put right")),
        "{done:?}"
    );
    let a = g.cue(id).unwrap();
    assert!(a.slices_left().is_empty());
    assert_eq!(a.duration, None, "the vamp goes round again");
    // Its readers on the primary's course, started ahead of where it is,
    // keeping its time.
    let seek = a.seeking.as_ref().expect("its decoders start again");
    let base = seek.base;
    assert!(base > elapsed, "{base} {elapsed}");
    // The old decoders play the course they had until the new come in.
    let old = a.course.as_ref().unwrap().course.clone();
    assert!(!std::sync::Arc::ptr_eq(
        &old,
        &seek.course.as_ref().unwrap().course
    ));
    assert!(seek.keep_time);
    assert!(!a.restart_owed);
    let mut landed = false;
    let mut after = 0;
    for _ in 0..600 {
        let now = clock.step(0.004);
        for s in [&mut p, &mut g] {
            s.to(&show, now);
        }
        let a = g.cue(id).expect("plays on");
        // Its time is the shared clock's all along, the restart under way too.
        assert_eq!(a.anchor, anchor, "its anchor never moved");
        let by_clock = now - a.anchor.unwrap();
        assert!(
            (a.elapsed - by_clock).abs() < 1e-6,
            "{ty:?}: {} {by_clock}",
            a.elapsed
        );
        if a.seeking.is_some() {
            assert!(std::sync::Arc::ptr_eq(
                &old,
                &a.course.as_ref().unwrap().course
            ));
            continue;
        }
        if !landed {
            // Came in only once the cue got to where its decoders begin.
            landed = true;
            assert_eq!(a.seek_base, base);
            assert!(
                a.elapsed >= base - 1e-9,
                "{ty:?}: in at {} before {base}",
                a.elapsed
            );
        }
        // Its sound where the cue is (a card's buffer either way), never ahead;
        // its picture no further on than the cue's.
        let (voice, picture) = match &a.kind {
            ActiveKind::Audio(vo) => (Some(vo), None),
            ActiveKind::Video(v) => (v.voice.as_ref(), Some(v)),
            _ => panic!("a sound or a film"),
        };
        let vo = voice.expect("its sound");
        let sound = a.seek_base + vo.reached();
        assert!(
            sound <= a.elapsed + 0.015 && sound >= a.elapsed - 0.06,
            "{ty:?}: its sound at {sound}, the cue at {}",
            a.elapsed
        );
        if let Some(v) = picture
            && let Some(f) = v.player.current()
        {
            assert!(
                f.pts <= v.picture_at + 1.0 / 25.0 + 1e-6,
                "{ty:?}: its picture at {} for {}",
                f.pts,
                v.picture_at
            );
        }
        after += 1;
        if after > 100 {
            break;
        }
    }
    assert!(landed, "{ty:?}: the new decoders came in");
    let now_course = &g.cue(id).unwrap().course.as_ref().unwrap().course;
    assert!(
        !std::sync::Arc::ptr_eq(&old, now_course),
        "the new course once in"
    );
    assert!(now_course.leaves().is_empty());
}

/// Put right while a jump is under way (got ready on the old record): the
/// restart is owed, and follows once the jump has come in.
#[test]
fn slices_put_right_during_a_jump_start_again_after_it() {
    let Some((ff, tone)) = crate::media::test_media("tone_5s.wav") else {
        return;
    };
    let (show, id, mut p, mut g, mut clock, _) = two_playing(&ff, &tone);
    let inst = g.cue(id).unwrap().instance;
    let to = g.cue(id).unwrap().elapsed;
    g.e.seek(&show, inst, to).unwrap();
    assert!(g.cue(id).unwrap().seeking.is_some());
    let mut doubts = net::NetCorrection::default();
    let ps = p.e.net_state(clock.now);
    for _ in 0..2 {
        let _ = g.e.net_correct(&show, &ps, clock.now, &mut doubts);
    }
    let a = g.cue(id).unwrap();
    assert!(a.slices_left().is_empty());
    assert!(a.restart_owed, "owed: the jump is under way");
    assert!(!a.seeking.as_ref().unwrap().keep_time, "still the jump");
    let mut restarted = false;
    for _ in 0..1000 {
        assert!(clock.wall() < 60.0);
        let now = clock.step(0.004);
        for s in [&mut p, &mut g] {
            s.to(&show, now);
        }
        let a = g.cue(id).expect("plays on");
        if a.seeking.as_ref().is_some_and(|s| s.keep_time) {
            assert!(!a.restart_owed);
            restarted = true;
            break;
        }
    }
    assert!(restarted, "the owed restart followed the jump");
}

/// A Devamp cue with a pre-wait, fired at one shared time on two computers
/// that tick at different moments: due when the margin has just passed a
/// pass's end (by 5 ms), and seen by one of them at a tick 2 ms after it was
/// due, whose last tick was 15 ms before (when the margin was short of that
/// end). Worked out at its due time, both leave after the same pass.
#[test]
fn a_pre_waited_devamp_picks_the_same_pass_on_computers_ticking_at_other_times() {
    let Some((ff, tone)) = crate::media::test_media("tone_5s.wav") else {
        return;
    };
    let mut show = Show::default();
    let id = vamp(&mut show, CueType::Audio, &tone);
    let mut d = show.make_cue(CueType::Control, None, show.cues.len());
    d.kind = CueKind::Control(ControlCue {
        action: ControlAction::Devamp,
        target: Some(id),
        ..Default::default()
    });
    d.pre_wait = 1.005;
    let devamp = d.id;
    show.cues.push(d);
    let mut p = Side::new(&ff, 0.0);
    let mut f = Side::new(&ff, 0.0);
    let mut clock = Clock::new();
    for s in [&mut p, &mut f] {
        s.e.tick_shared(&show, 0.0);
        s.e.load_ahead(&show, id);
    }
    while !(p.e.prepared.len() == 1 && f.e.prepared.len() == 1) {
        assert!(clock.wall() < 30.0, "never got ready");
        let now = clock.step(0.01);
        for s in [&mut p, &mut f] {
            s.to(&show, now);
        }
    }
    let fire_at = clock.now + 0.2;
    for s in [&mut p, &mut f] {
        s.to(&show, fire_at);
        s.e.fire(&show, id);
    }
    clock.now = fire_at;
    // The cues' time 1.0 (both by the shared clock): the devamp is fired, due
    // at their 2.005 s; the margin (1 s) then reaches 3.005, past the end of
    // the loop's second pass (3 s): it leaves after its third.
    let fire_devamp = fire_at + 1.0;
    let due = fire_devamp + 1.005;
    // The primary ticks every 4 ms; the follower every 17 ms, one of its ticks
    // 2 ms after the devamp is due.
    let mut next_f = due + 0.002 - 0.017 * 200.0;
    while next_f < fire_at {
        next_f += 0.017;
    }
    let mut fired = false;
    loop {
        assert!(clock.wall() < fire_at + 30.0);
        let now = clock.step(0.001);
        if !fired && now >= fire_devamp {
            for s in [&mut p, &mut f] {
                s.to(&show, fire_devamp);
                s.e.fire(&show, devamp);
            }
            fired = true;
        }
        if ((now - fire_at) * 1000.0).round() as i64 % 4 == 0 {
            p.to(&show, now);
        }
        if now >= next_f - 1e-9 {
            f.to(&show, next_f);
            next_f += 0.017;
        }
        if now > due + 0.1 {
            break;
        }
    }
    let (a, b) = (p.cue(id).unwrap(), f.cue(id).unwrap());
    assert_eq!(a.slices_left(), [[1, 3]]);
    assert_eq!(b.slices_left(), a.slices_left());
    assert_eq!(b.duration, a.duration);
}

#[test]
fn the_margin_is_the_files_eight_frames_at_least_a_second() {
    use super::margin_for;
    assert_eq!(margin_for(25.0, false, 1.0), 1.0);
    assert_eq!(margin_for(2.0, false, 1.0), 4.0);
    // A decoded film's frames come at its rate in the cue's time at any speed;
    // a Hap film's are the file's, longer at a slow speed.
    assert_eq!(margin_for(2.0, false, 0.5), 4.0);
    assert_eq!(margin_for(2.0, true, 0.5), 8.0);
    assert_eq!(margin_for(8.0, true, 0.25), 4.0);
    // Faster than its own speed, no less than at it.
    assert_eq!(margin_for(2.0, true, 2.0), 4.0);
    assert_eq!(margin_for(f64::NAN, true, 1.0), 1.0);
}

/// A Devamp cue auto-followed from a wait (no pre-wait of its own), on two
/// computers that tick at different moments: the wait ends when the margin
/// is 5 ms short of a pass's end, and one of them sees that end at a tick
/// 8 ms after it (by when the margin is past that end). Worked out at the
/// shared time it was due, both leave after the same pass.
#[test]
fn an_auto_followed_devamp_picks_the_same_pass_on_computers_ticking_at_other_times() {
    let Some((ff, tone)) = crate::media::test_media("tone_5s.wav") else {
        return;
    };
    let mut show = Show::default();
    let id = vamp(&mut show, CueType::Audio, &tone);
    let mut w = show.make_cue(CueType::Wait, None, show.cues.len());
    if let CueKind::Wait(wc) = &mut w.kind {
        wc.duration = 0.995;
    }
    w.continue_mode = crate::show::ContinueMode::AutoFollow;
    let wait = w.id;
    show.cues.push(w);
    let mut d = show.make_cue(CueType::Control, None, show.cues.len());
    d.kind = CueKind::Control(ControlCue {
        action: ControlAction::Devamp,
        target: Some(id),
        ..Default::default()
    });
    show.cues.push(d);
    let mut p = Side::new(&ff, 0.0);
    let mut f = Side::new(&ff, 0.0);
    let mut clock = Clock::new();
    for s in [&mut p, &mut f] {
        s.e.tick_shared(&show, 0.0);
        s.e.load_ahead(&show, id);
    }
    while !(p.e.prepared.len() == 1 && f.e.prepared.len() == 1) {
        assert!(clock.wall() < 30.0, "never got ready");
        let now = clock.step(0.01);
        for s in [&mut p, &mut f] {
            s.to(&show, now);
        }
    }
    let fire_at = clock.now + 0.2;
    for s in [&mut p, &mut f] {
        s.to(&show, fire_at);
        s.e.fire(&show, id);
    }
    clock.now = fire_at;
    // The wait fired at the cues' 1.0 s ends at their 1.995 s; the margin
    // then reaches 2.995, short of the loop's second pass's end: after it.
    let fire_wait = fire_at + 1.0;
    let due = fire_wait + 0.995;
    let mut next_f = due + 0.008 - 0.017 * 200.0;
    while next_f < fire_at {
        next_f += 0.017;
    }
    let mut fired = false;
    loop {
        assert!(clock.wall() < fire_at + 30.0);
        let now = clock.step(0.001);
        if !fired && now >= fire_wait {
            for s in [&mut p, &mut f] {
                s.to(&show, fire_wait);
                s.e.fire(&show, wait);
            }
            fired = true;
        }
        if ((now - fire_at) * 1000.0).round() as i64 % 4 == 0 {
            p.to(&show, now);
        }
        if now >= next_f - 1e-9 {
            f.to(&show, next_f);
            next_f += 0.017;
        }
        if now > due + 0.1 {
            break;
        }
    }
    let (a, b) = (p.cue(id).unwrap(), f.cue(id).unwrap());
    assert_eq!(a.slices_left(), [[1, 2]]);
    assert_eq!(b.slices_left(), a.slices_left());
}

/// An owed restart that can't be done (here: no FFmpeg for a moment) stays
/// owed and is done at a later tick.
#[test]
fn an_owed_restart_that_fails_is_tried_again() {
    let Some((ff, tone)) = crate::media::test_media("tone_5s.wav") else {
        return;
    };
    let (show, id, mut p, mut g, mut clock, _) = two_playing(&ff, &tone);
    while g.cue(id).unwrap().elapsed < 2.3 {
        let now = clock.step(0.004);
        for s in [&mut p, &mut g] {
            s.to(&show, now);
        }
    }
    g.e.ff = None;
    let mut doubts = net::NetCorrection::default();
    let ps = p.e.net_state(clock.now);
    for _ in 0..2 {
        let _ = g.e.net_correct(&show, &ps, clock.now, &mut doubts);
    }
    let a = g.cue(id).unwrap();
    assert!(a.slices_left().is_empty());
    assert!(a.seeking.is_none(), "it couldn't start again");
    assert!(a.restart_owed, "still owed");
    for _ in 0..5 {
        let now = clock.step(0.004);
        for s in [&mut p, &mut g] {
            s.to(&show, now);
        }
    }
    assert!(
        g.cue(id).unwrap().restart_owed,
        "still owed after failing again"
    );
    g.e.ff = Some(ff.clone());
    // Tried again at its next turn (`RESTART_EVERY` after the last).
    let tried = g.cue(id).unwrap().restart_tried.expect("tried");
    loop {
        let now = clock.step(0.004);
        for s in [&mut p, &mut g] {
            s.to(&show, now);
        }
        let a = g.cue(id).unwrap();
        if !a.restart_owed {
            assert!(a.age - tried >= super::RESTART_EVERY);
            break;
        }
        assert!(
            a.age - tried < super::RESTART_EVERY + 0.1,
            "not tried again"
        );
    }
    let a = g.cue(id).unwrap();
    assert!(a.restart_tried.is_none() && !a.restart_failed);
    assert!(
        a.seeking.as_ref().is_some_and(|s| s.keep_time),
        "started again"
    );
}

/// An owed restart that keeps failing is tried again only every
/// `RESTART_EVERY` of the cue's time, not at every tick.
#[test]
fn a_failing_owed_restart_is_tried_again_only_now_and_then() {
    let Some((ff, tone)) = crate::media::test_media("tone_5s.wav") else {
        return;
    };
    let (show, id, mut p, mut g, mut clock, _) = two_playing(&ff, &tone);
    while g.cue(id).unwrap().elapsed < 2.3 {
        let now = clock.step(0.004);
        for s in [&mut p, &mut g] {
            s.to(&show, now);
        }
    }
    g.e.ff = None;
    let mut doubts = net::NetCorrection::default();
    let ps = p.e.net_state(clock.now);
    for _ in 0..2 {
        let _ = g.e.net_correct(&show, &ps, clock.now, &mut doubts);
    }
    let a = g.cue(id).unwrap();
    assert!(a.restart_owed && a.restart_failed);
    let mut last = a.restart_tried.expect("its try");
    let mut tries = 1;
    // (Its old readers end it at 4 s: their record left the loop after two
    // passes.)
    while g.cue(id).unwrap().elapsed < 3.6 {
        let now = clock.step(0.004);
        for s in [&mut p, &mut g] {
            s.to(&show, now);
        }
        let a = g.cue(id).unwrap();
        assert!(a.restart_owed, "still owed");
        let t = a.restart_tried.expect("tried");
        if t != last {
            assert!(
                t - last >= super::RESTART_EVERY,
                "tried again {} s after the last",
                t - last
            );
            last = t;
            tries += 1;
        }
    }
    assert!(tries >= 2, "tried again now and then: {tries}");
}

/// An owed restart whose file isn't here any more (gone from the store):
/// nothing to start again from, so it is no longer owed and the cue plays on
/// as it is (no card drawn and thrown away at each tick).
#[test]
fn an_owed_restart_whose_file_has_gone_is_let_go() {
    use crate::net::media::{Finder, Local};
    use crate::net::store::manifest::Facts;
    struct Gone;
    impl Finder for Gone {
        fn local(&self, _: &std::path::Path) -> Local {
            Local::NotFound
        }
        fn facts(&self, _: &std::path::Path) -> Option<Facts> {
            None
        }
        fn generation(&self) -> u64 {
            0
        }
    }
    let Some((ff, tone)) = crate::media::test_media("tone_5s.wav") else {
        return;
    };
    let (show, id, mut p, mut g, mut clock, _) = two_playing(&ff, &tone);
    while g.cue(id).unwrap().elapsed < 2.3 {
        let now = clock.step(0.004);
        for s in [&mut p, &mut g] {
            s.to(&show, now);
        }
    }
    g.e.set_media_finder(Some(std::sync::Arc::new(Gone)));
    let mut doubts = net::NetCorrection::default();
    let ps = p.e.net_state(clock.now);
    for _ in 0..2 {
        let _ = g.e.net_correct(&show, &ps, clock.now, &mut doubts);
    }
    let a = g.cue(id).unwrap();
    assert!(a.slices_left().is_empty(), "the record is taken");
    assert!(a.seeking.is_none());
    assert!(!a.restart_owed, "not owed: its file isn't here");
    assert!(!a.restart_failed && a.restart_tried.is_none());
    let now = clock.step(0.004);
    for s in [&mut p, &mut g] {
        s.to(&show, now);
    }
    assert!(
        matches!(g.cue(id).unwrap().kind, ActiveKind::Audio(_)),
        "plays on"
    );
}

/// Put right just before its old record ends (its readers left the loop
/// after two passes: at 4 s): its decoders start again past that, and the
/// old sound runs out before they come in. The cue isn't over: it goes on,
/// and the new sound comes in at its time.
#[test]
fn a_put_right_whose_old_sound_runs_out_first_doesnt_end_the_cue() {
    let Some((ff, tone)) = crate::media::test_media("tone_5s.wav") else {
        return;
    };
    let (show, id, mut p, mut g, mut clock, _) = two_playing(&ff, &tone);
    assert_eq!(g.cue(id).unwrap().duration, Some(4.0));
    while g.cue(id).unwrap().elapsed < 3.85 {
        let now = clock.step(0.004);
        for s in [&mut p, &mut g] {
            s.to(&show, now);
        }
    }
    let mut doubts = net::NetCorrection::default();
    let ps = p.e.net_state(clock.now);
    for _ in 0..2 {
        let _ = g.e.net_correct(&show, &ps, clock.now, &mut doubts);
    }
    let a = g.cue(id).unwrap();
    let base = a.seeking.as_ref().expect("started again").base;
    assert!(base > 4.05, "{base}");
    let mut ran_out = false;
    loop {
        assert!(clock.wall() < 60.0, "never came in");
        let now = clock.step(0.004);
        for s in [&mut p, &mut g] {
            s.to(&show, now);
        }
        let a = g.cue(id).expect("the cue goes on");
        if a.seeking.is_none() {
            assert_eq!(a.seek_base, base);
            break;
        }
        if let ActiveKind::Audio(vo) = &a.kind {
            ran_out |= vo.finished();
        }
    }
    assert!(ran_out, "the old sound ran out before the new came in");
    for _ in 0..50 {
        let now = clock.step(0.004);
        for s in [&mut p, &mut g] {
            s.to(&show, now);
        }
    }
    let a = g.cue(id).expect("the cue goes on");
    assert!(a.course.as_ref().unwrap().course.leaves().is_empty());
    let ActiveKind::Audio(vo) = &a.kind else {
        panic!("a sound");
    };
    assert!(!vo.finished(), "the new sound plays");
}

/// What a cue that ended starts acts as late as it is up to
/// `ENDED_LATE_MAX`; further behind, at this tick (as `chain_backdate`
/// places it).
#[test]
fn what_follows_acts_late_only_by_a_frame_or_two() {
    assert_eq!(due_late(0.02), 0.02);
    assert_eq!(due_late(-0.01), 0.0);
    assert_eq!(due_late(ENDED_LATE_MAX + 0.01), 0.0);
    assert_eq!(due_late(f64::NAN), 0.0);
}

/// Whether a film is Hap is its file's codec, not whether this computer's
/// card can take Hap: every computer works out the same margin.
#[test]
fn a_hap_films_margin_is_the_files_on_every_computer() {
    use crate::media::ffmpeg::{ColorMatrix, MediaInfo, VideoInfo};
    let info = |codec: &str| MediaInfo {
        duration: Some(10.0),
        video: Some(VideoInfo {
            width: 64,
            height: 64,
            fps: 2.0,
            matrix: ColorMatrix::Bt709,
            has_alpha: false,
            bits: 8,
            codec: codec.into(),
            pix_fmt: String::new(),
            coded: (64, 64),
            interlaced: false,
            sequence: None,
        }),
        has_audio: false,
        audio_channels: 0,
        is_still: false,
    };
    // (No card here takes Hap in the tests: `video::plays_as_hap` says no.)
    assert_eq!(super::devamp_margin(&info("hap"), 0.5), 8.0);
    assert_eq!(super::devamp_margin(&info("h264"), 0.5), 4.0);
}
