//! Cues played as slices (`media::slices`) by the engine, with real FFmpeg
//! and sound cards the test drives (`AudioOut::with_manual_device`), on a
//! shared clock the test moves (CLAUDE.md, Timing tests): the length a cue
//! has before and after a devamp, the slice it is in, the end, a film's
//! picture along its slices, and two computers (and a third that joins late)
//! leaving a slice after the same pass.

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

/// Two computers fire a sliced sound at one shared time and are devamped at
/// one (as a network command does: each ticks to its time, then does it),
/// just before a pass's end: both leave after the same pass. A third that
/// joins after the devamp is started part way by the primary's heartbeat
/// (`net_correct`) and plays the same course, its outro where theirs is.
#[test]
fn computers_leave_a_slice_after_the_same_pass_and_a_late_one_follows() {
    let Some((ff, tone)) = crate::media::test_media("tone_5s.wav") else {
        return;
    };
    let mut show = Show::default();
    let id = vamp(&mut show, CueType::Audio, &tone);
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
    // The loop's first pass ends at 2 s: devamped 30 ms before it.
    let devamp_at = fire_at + 1.97;
    let (mut fired, mut devamped) = (false, false);
    let mut late: Option<Side> = None;
    let mut doubts = net::NetCorrection::default();
    let mut compared = 0;
    loop {
        let now = clock.step(0.004);
        assert!(clock.wall() < fire_at + 40.0, "never ended");
        if !fired && now >= fire_at {
            for s in [&mut p, &mut f] {
                s.to(&show, fire_at);
                s.e.fire(&show, id);
            }
            fired = true;
        }
        if fired && !devamped && now >= devamp_at {
            for s in [&mut p, &mut f] {
                s.to(&show, devamp_at);
                s.e.control_target(&show, ControlAction::Devamp, id, "test");
            }
            devamped = true;
        }
        for s in [&mut p, &mut f] {
            s.to(&show, now);
        }
        if let Some(l) = &mut late {
            l.to(&show, now);
        }
        if !devamped {
            continue;
        }
        let (Some(a), Some(b)) = (p.cue(id), f.cue(id)) else {
            break;
        };
        // Both: the same end (1 + 2 + 1 s), the same slices left.
        assert_eq!(a.duration, b.duration);
        assert_eq!(a.slices_left(), [[1, 2]]);
        assert_eq!(a.slices_left(), b.slices_left());
        assert!((a.duration.unwrap() - 4.0).abs() < 1e-9, "{:?}", a.duration);
        // The third computer, from the primary's heartbeat, in the second pass.
        let ps = p.e.net_state(now);
        if late.is_none() && now >= fire_at + 2.3 {
            late = Some(Side::new(&ff, now));
        }
        if let Some(l) = &mut late {
            let _ = l.e.net_correct(&show, &ps, now, &mut doubts);
            if let Some(c) = l.cue(id).filter(|c| c.started) {
                assert_eq!(c.slices_left(), a.slices_left());
                assert!((c.duration.unwrap() - 4.0).abs() < 1e-6, "{:?}", c.duration);
                let (x, y) = (c.slice_place(), a.slice_place());
                if let (Some(x), Some(y)) = (x, y)
                    && (c.elapsed - a.elapsed).abs() < 0.01
                {
                    assert_eq!((x.slice, x.pass), (y.slice, y.pass));
                    compared += 1;
                }
            }
        }
    }
    assert!(
        compared > 10,
        "the late computer was compared {compared} times"
    );
}
