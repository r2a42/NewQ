//! Two engines ticked by one shared clock, each with a sound card the test
//! drives (`AudioOut::with_manual_device`), playing a sound cue and a film
//! with sound from real media: the first network test on two computers saw a
//! steady 118 ms "apart" while a sound played (0.24.1). The follower's card
//! here starts its sound 120 ms late, as a slower decoder or sound device
//! does.

use super::super::*;
use crate::media::audio::{AudioOut, ManualMix, SOUND_SLACK};
use crate::net::measure::{apart_between, sound_apart_between};
use crate::show::{CueType, Show};
use std::time::{Duration, Instant};

const RATE: f64 = 48_000.0;

struct Side {
    e: Engine,
    card: ManualMix,
    /// The card's callback size, and when it began calling (shared time).
    buffer: usize,
    began: Option<f64>,
}

impl Side {
    fn new(ff: &crate::media::ffmpeg::Ffmpeg, buffer: usize) -> Side {
        let (audio, card) = AudioOut::with_manual_device();
        let mut e = Engine::for_tests();
        e.ff = Some(ff.clone());
        e.audio = audio;
        Side {
            e,
            card,
            buffer,
            began: None,
        }
    }

    /// Its card's callbacks due by shared time `now`.
    fn play_to(&mut self, now: f64) {
        let Some(b) = self.began else { return };
        let due = ((now - b).max(0.0) * RATE) as u64;
        while self.card.frames + self.buffer as u64 <= due {
            self.card.mix(self.buffer);
        }
    }

    fn cue(&self, id: CueId) -> &ActiveCue {
        self.e
            .active
            .iter()
            .find(|a| a.cue_id == id)
            .expect("the cue plays")
    }
}

/// A test's shared clock, which the test moves (CLAUDE.md, Timing tests): a
/// step a pass, never ahead of the wall clock, so real FFmpeg and the
/// decoders have had at least that time. A runner that oversleeps leaves it
/// behind; it never jumps, so no tick sees an end later than a step and a
/// frame (a stall past `ENDED_LATE_MAX` rightly starts what follows at the
/// tick that saw it: flaky-tests.md, 10 Dec).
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

    /// Wall seconds since it began: for a test's limits, never its ticks.
    fn wall(&self) -> f64 {
        self.t0.elapsed().as_secs_f64()
    }

    /// Moves it `by` and waits until the wall clock has caught up.
    fn step(&mut self, by: f64) -> f64 {
        self.now += by;
        let ahead = self.now - self.wall();
        if ahead > 0.0 {
            std::thread::sleep(Duration::from_secs_f64(ahead));
        }
        self.now
    }
}

/// The runner stalling (the test thread asleep for `secs` of wall time): the
/// test's clock goes on from where it was.
fn stall(secs: f64) {
    std::thread::sleep(Duration::from_secs_f64(secs));
}

fn cue(show: &mut Show, ty: CueType, file: &std::path::Path) -> CueId {
    let c = show.make_cue(ty, Some(file.to_path_buf()), show.cues.len());
    let id = c.id;
    show.cues.push(c);
    id
}

#[test]
fn a_sound_that_starts_late_on_one_computer_catches_up_and_the_pictures_never_differ() {
    let Some((ff, tone)) = crate::media::test_media("tone_5s.wav") else {
        return;
    };
    let Some((_, film)) = crate::media::test_media("testsrc_10s.mp4") else {
        return;
    };
    let mut show = Show::default();
    let sound = cue(&mut show, CueType::Audio, &tone);
    let video = cue(&mut show, CueType::Video, &film);
    // The primary's card: 512-frame buffers, as the Mac's were; the
    // follower's: 480, and it starts 120 ms after the cues do.
    let mut p = Side::new(&ff, 512);
    let mut f = Side::new(&ff, 480);
    p.began = Some(0.0);
    let mut clock = Clock::new();
    for s in [&mut p, &mut f] {
        s.e.tick_shared(&show, 0.0);
        s.e.load_ahead(&show, sound);
        s.e.load_ahead(&show, video);
    }
    // Got ready (a command's lead allows for it); then both fire at one
    // shared time.
    while !(p.e.prepared.len() >= 2 && f.e.prepared.len() >= 2) {
        assert!(clock.wall() < 30.0, "the cues were never got ready");
        let now = clock.step(0.01);
        for s in [&mut p, &mut f] {
            s.play_to(now);
            s.e.tick_shared(&show, now);
        }
    }
    let fire_at = clock.now + 0.3;
    let late_by = 0.12;
    let mut fired = false;
    // When the loop really fired (the first step of the clock at or past
    // `fire_at`; the primary's card has been playing all along).
    let mut fired_now = None;
    let mut checked = 0;
    let mut doubts = net::NetCorrection::default();
    loop {
        let now = clock.step(0.004);
        if !fired && now >= fire_at {
            for s in [&mut p, &mut f] {
                s.e.tick_shared(&show, fire_at);
                s.e.fire(&show, sound);
                s.e.fire(&show, video);
            }
            fired = true;
            fired_now = Some(now);
        }
        if fired && f.began.is_none() && now >= fire_at + late_by {
            f.began = Some(now);
        }
        for s in [&mut p, &mut f] {
            s.play_to(now);
            s.e.tick_shared(&show, now);
        }
        if !fired || now < fire_at + 1.5 {
            assert!(clock.wall() < fire_at + 30.0, "the cues never started");
            continue;
        }
        // Both have played a second and more.
        let (ps, fs) = (p.e.net_state(now), f.e.net_state(now));
        let (apart, compared, missing) = apart_between(&ps, &fs);
        assert_eq!(
            (compared, missing),
            (2, 0),
            "{ps:?} {fs:?} {:?} {:?}",
            p.e.take_problems(),
            f.e.take_problems()
        );
        assert!(
            apart.unwrap() < 1.0,
            "the cues' times are the shared clock's on both: {apart:?} ms apart"
        );
        // The pictures the two players are asked for are the same, and are
        // the clock's time since the cue began, not either sound card's.
        let pic = |s: &Side| match &s.cue(video).kind {
            ActiveKind::Video(v) => v.picture_at,
            _ => panic!("a film"),
        };
        let since = now - fire_at;
        assert!((pic(&p) - pic(&f)).abs() < 1e-6, "{} {}", pic(&p), pic(&f));
        assert!((pic(&f) - since).abs() < 0.02, "{} vs {since}", pic(&f));
        // The follower's sound was 120 ms behind and skipped ahead: what its
        // card was sent is 120 ms more than it has had time to play (without
        // that skip, the old report put the sound cue 120 ms "apart"). The
        // primary's never skipped.
        let reached = |s: &Side, id: CueId| match &s.cue(id).kind {
            ActiveKind::Audio(vo) => vo.reached(),
            ActiveKind::Video(v) => v.voice.as_ref().expect("its sound").reached(),
            _ => panic!("a sound"),
        };
        let skipped = reached(&f, sound) - f.card.frames as f64 / RATE;
        // (It skips each time it is more than `SOUND_SLACK` behind, so up to
        // that is left when its card begins. How late the card really began
        // is measured: at the clock's step at or past it.)
        let late = f.began.expect("its card began") - fire_at;
        assert!(late >= late_by, "{late}");
        assert!(
            skipped > late - SOUND_SLACK - 0.005 && skipped < late + 0.02,
            "the follower's sound skipped {skipped:.3} s, its card {late:.3} s late"
        );
        // The primary's card played on to the step that fired, past `fire_at`:
        // its sound begins that much behind, and is left so up to
        // `SOUND_SLACK` (beyond it, it skips back to within it). It never
        // runs ahead.
        let p_skipped = reached(&p, sound) - (p.card.frames as f64 / RATE - fire_at);
        let p_late = (fired_now.expect("fired") - fire_at).min(SOUND_SLACK);
        assert!(
            p_skipped > -p_late - 0.02 && p_skipped < 0.02,
            "the primary's sound is {p_skipped:.3} s from its card, its loop {p_late:.3} s late"
        );
        // So the sounds are as close as a sound can be kept, film and cue.
        let sounds = sound_apart_between(&ps, &fs).expect("sounds on both");
        assert!(
            sounds < (SOUND_SLACK + 0.011) * 1000.0,
            "sounds {sounds:.1} ms apart"
        );
        for id in [sound, video] {
            let s = f.cue(id);
            let behind = (now - s.anchor.unwrap()) - (now - s.sound_zero.unwrap());
            assert!(behind.abs() < SOUND_SLACK + 0.011, "{behind}");
        }
        // And nothing for the follower to put right.
        let fixed = f.e.net_correct(&show, &ps, now, &mut doubts);
        assert!(
            fixed.is_empty() && doubts.is_empty(),
            "{fixed:?} {doubts:?}"
        );
        checked += 1;
        if checked == 3 {
            break;
        }
    }
}

/// A chain of real media, each cue auto-following the last: a film with
/// sound, a sound, a timeline group of a film and a sound, a film without
/// sound, a sound with a pre-wait, then a long wait. The primary
/// ticks at 60 Hz and the follower at 165 (the 0.24.3 test's Mac and Windows
/// laptop); both do GO at one shared time, as a command makes them, and
/// every cue after it is started by each engine itself as the one before
/// ends. Each must begin at the same shared time on both (where the one
/// before ended by the clock), not at the frame each noticed the end in:
/// those differed by up to a 60 Hz frame at each link and added up (issue
/// 23 of the 0.24.3 test: cues 26 ms off, each "put right").
#[test]
fn a_chain_of_films_and_sounds_starts_each_cue_together_at_any_frame_rate() {
    use crate::show::{ContinueMode, CueKind, GroupMode};
    let Some((ff, tone)) = crate::media::test_media("tone_5s.wav") else {
        return;
    };
    let Some((_, film)) = crate::media::test_media("testsrc_10s.mp4") else {
        return;
    };
    let Some((_, smpte)) = crate::media::test_media("smpte_8s.mp4") else {
        return;
    };
    let mut show = Show::default();
    let mut ids = Vec::new();
    // (type, file, end, pre-wait, in the timeline group)
    let mut timeline = None;
    for (ty, file, end, pre_wait, clip) in [
        (CueType::Video, &film, 1.507, 0.0, false),
        (CueType::Audio, &tone, 1.213, 0.0, false),
        (CueType::Video, &smpte, 1.109, 0.0, true),
        (CueType::Audio, &tone, 0.917, 0.419, true),
        (CueType::Video, &smpte, 1.371, 0.0, false),
        (CueType::Audio, &tone, 0.917, 0.253, false),
    ] {
        if clip && timeline.is_none() {
            let mut g = show.make_cue(CueType::Group, None, show.cues.len());
            if let CueKind::Group(gc) = &mut g.kind {
                gc.mode = GroupMode::Timeline;
            }
            g.continue_mode = ContinueMode::AutoFollow;
            ids.push(g.id);
            timeline = Some(g.id);
            show.cues.push(g);
        }
        let id = cue(&mut show, ty, file);
        let c = show.cues.last_mut().expect("a cue");
        c.kind.media_mut().expect("media").end = Some(end);
        c.pre_wait = pre_wait;
        if clip {
            c.parent = timeline;
        } else {
            c.continue_mode = ContinueMode::AutoFollow;
            ids.push(id);
        }
    }
    let mut w = show.make_cue(CueType::Wait, None, show.cues.len());
    if let CueKind::Wait(x) = &mut w.kind {
        x.duration = 1000.0;
    }
    ids.push(w.id);
    show.cues.push(w);
    let mut p = Side::new(&ff, 512);
    let mut f = Side::new(&ff, 480);
    let mut clock = Clock::new();
    p.began = Some(0.0);
    f.began = Some(0.0);
    for s in [&mut p, &mut f] {
        s.e.tick_shared(&show, 0.0);
        s.e.load_ahead(&show, ids[0]);
    }
    while p.e.prepared.is_empty() || f.e.prepared.is_empty() {
        assert!(clock.wall() < 30.0, "the first cue was never got ready");
        let now = clock.step(0.01);
        for s in [&mut p, &mut f] {
            s.play_to(now);
            s.e.tick_shared(&show, now);
        }
    }
    let fire_at = clock.now + 0.2;
    // (side, its frame rate, its next tick, whether it has done the GO)
    let mut sides = [
        (p, 60.0, fire_at, false),
        (f, 165.0, fire_at + 0.0013, false),
    ];
    // Each cue's anchor on each side, as first seen (the timeline group's
    // clock's after the cues').
    let mut anchors: Vec<[Option<f64>; 2]> = vec![[None, None]; ids.len() + 1];
    let mut stalled = false;
    while anchors.iter().any(|a| a.iter().any(Option::is_none)) {
        let now = clock.step(0.001);
        // The runner stalls between the follower's tick that sees the first
        // cue end (at 1.507 s: its tick at 1.510) and the primary's (1.517).
        // On the wall clock the primary saw it 0.15 s late and began the
        // next cue then, the follower where it ended.
        if !stalled && now > fire_at + 1.512 {
            stalled = true;
            stall(0.15);
        }
        assert!(
            clock.wall() < fire_at + 60.0,
            "the chain never reached its end"
        );
        for (k, (s, hz, next, went)) in sides.iter_mut().enumerate() {
            if now < *next {
                continue;
            }
            // Its own rate, and a late wake-up as a real loop has.
            *next = (*next + 1.0 / *hz).max(now);
            s.play_to(now);
            if !*went {
                s.e.tick_shared(&show, fire_at);
                s.e.fire(&show, ids[0]);
                *went = true;
            }
            s.e.tick_shared(&show, now);
            let state = s.e.net_state(now);
            for (i, id) in ids.iter().enumerate() {
                if anchors[i][k].is_none()
                    && let Some(c) = state.cues.iter().find(|c| c.cue == *id)
                {
                    anchors[i][k] = Some(c.anchor);
                }
            }
            let key = crate::timeline::TimelineKey::Group(timeline.expect("a timeline"));
            if anchors[ids.len()][k].is_none()
                && let Some(r) = state.runs.iter().find(|r| r.key == key)
            {
                anchors[ids.len()][k] = r.anchor;
            }
        }
    }
    let mut worst: f64 = 0.0;
    for (i, a) in anchors.iter().enumerate() {
        let (pa, fa) = (a[0].unwrap_or(0.0), a[1].unwrap_or(0.0));
        eprintln!(
            "cue {i}: primary {:.4} s, follower {:.4} s, {:+.1} ms apart",
            pa - fire_at,
            fa - fire_at,
            (fa - pa) * 1000.0
        );
        worst = worst.max((fa - pa).abs());
    }
    let [(p, ..), (f, ..)] = &mut sides;
    assert!(
        worst < 0.002,
        "{:.1} ms apart; {:?} {:?}",
        worst * 1000.0,
        p.e.take_problems(),
        f.e.take_problems()
    );
}

/// A cue that a sound and a film with sound follow is seen to end 100 ms
/// past its length (a stall, or a file that ran on) on both computers, one
/// at 60 Hz and one at 165: what follows starts at the tick on each, from its
/// beginning, as 0.24.2 did. Placed back where the cue ended, the sounds
/// would skip all but `SOUND_SLACK` of those 100 ms and the film's first
/// frames would never be shown.
#[test]
fn what_follows_a_cue_seen_100_ms_past_its_end_starts_from_its_beginning() {
    use crate::show::{ContinueMode, CueKind};
    let Some((ff, tone)) = crate::media::test_media("tone_5s.wav") else {
        return;
    };
    let Some((_, film)) = crate::media::test_media("testsrc_10s.mp4") else {
        return;
    };
    let mut show = Show::default();
    let mut w = show.make_cue(CueType::Wait, None, show.cues.len());
    if let CueKind::Wait(x) = &mut w.kind {
        x.duration = 0.6;
    }
    w.continue_mode = ContinueMode::AutoFollow;
    let first = w.id;
    show.cues.push(w);
    let video = cue(&mut show, CueType::Video, &film);
    show.cues.last_mut().expect("a cue").continue_mode = ContinueMode::AutoContinue;
    let sound = cue(&mut show, CueType::Audio, &tone);
    let mut p = Side::new(&ff, 512);
    let mut f = Side::new(&ff, 480);
    let mut clock = Clock::new();
    p.began = Some(0.0);
    f.began = Some(0.0);
    for s in [&mut p, &mut f] {
        s.e.tick_shared(&show, 0.0);
        s.e.load_ahead(&show, video);
        s.e.load_ahead(&show, sound);
    }
    while !(p.e.prepared.len() >= 2 && f.e.prepared.len() >= 2) {
        assert!(clock.wall() < 30.0, "the cues were never got ready");
        let now = clock.step(0.01);
        for s in [&mut p, &mut f] {
            s.play_to(now);
            s.e.tick_shared(&show, now);
        }
    }
    let fire_at = clock.now + 0.2;
    let end = fire_at + 0.6;
    let seen = end + 0.1;
    let mut sides = [(p, 60.0, fire_at, false), (f, 165.0, fire_at, false)];
    // The tick at which each side saw the end.
    let mut saw: [Option<f64>; 2] = [None, None];
    loop {
        let now = clock.step(0.001);
        assert!(clock.wall() < fire_at + 30.0, "what follows never started");
        if now >= seen + 0.8 {
            break;
        }
        for (k, (s, hz, next, went)) in sides.iter_mut().enumerate() {
            if now < *next {
                continue;
            }
            *next = (*next + 1.0 / *hz).max(now);
            // Nothing between a frame before its end and 100 ms past it.
            if now > end - 0.005 && now < seen {
                *next = seen;
                continue;
            }
            s.play_to(now);
            if !*went {
                s.e.tick_shared(&show, fire_at);
                s.e.fire(&show, first);
                *went = true;
            }
            s.e.tick_shared(&show, now);
            if saw[k].is_none() && s.e.active.iter().any(|a| a.cue_id == video) {
                saw[k] = Some(now);
            }
        }
    }
    let now = clock.now;
    for (k, (s, ..)) in sides.iter_mut().enumerate() {
        let saw = saw[k].expect("what follows began");
        assert!(saw >= seen, "{}", saw - seen);
        let state = s.e.net_state(now);
        for id in [video, sound] {
            let at = state
                .cues
                .iter()
                .find(|c| c.cue == id)
                .map(|c| c.anchor)
                .expect("it plays");
            assert!(
                at >= saw - 0.02,
                "side {k}: placed {:.0} ms before the tick that saw the end",
                (saw - at) * 1000.0
            );
            // Its sound has played from its beginning: no more than the card
            // has had time to play since it began. Behind is allowed as far as
            // the engine lets a voice be before it catches up (`SOUND_SLACK`:
            // a decoder that hands its first sound over late, as real FFmpeg
            // on a slow runner did by 21 ms), never ahead.
            let reached = match &s.cue(id).kind {
                ActiveKind::Audio(vo) => vo.reached(),
                ActiveKind::Video(v) => v.voice.as_ref().expect("its sound").reached(),
                _ => panic!("a sound"),
            };
            let skipped = reached - (s.card.frames as f64 / RATE - at);
            assert!(
                skipped < 0.02 && skipped > -crate::media::audio::SOUND_SLACK,
                "side {k}: the sound skipped {:.0} ms; {:?}",
                skipped * 1000.0,
                s.e.take_problems()
            );
        }
        let pic = match &s.cue(video).kind {
            ActiveKind::Video(v) => v.picture_at,
            _ => panic!("a film"),
        };
        assert!(pic < now - saw + 0.02, "the film is at {pic:.3} s");
    }
}

/// A sound set to play twice, ticking by a shared clock: what follows it
/// starts after the second pass, where the clock takes it past its whole
/// length (`over_by_clock`), not after the first.
#[test]
fn what_follows_a_sound_played_twice_starts_after_both_passes() {
    use crate::show::{ContinueMode, CueKind};
    let Some((ff, tone)) = crate::media::test_media("tone_5s.wav") else {
        return;
    };
    let mut show = Show::default();
    let sound = cue(&mut show, CueType::Audio, &tone);
    {
        let c = show.cues.last_mut().expect("a cue");
        let m = c.kind.media_mut().expect("media");
        m.end = Some(0.4);
        m.loop_media = true;
        m.loop_count = 2;
        c.continue_mode = ContinueMode::AutoFollow;
    }
    let mut w = show.make_cue(CueType::Wait, None, show.cues.len());
    if let CueKind::Wait(x) = &mut w.kind {
        x.duration = 1000.0;
    }
    let after = w.id;
    show.cues.push(w);
    let mut s = Side::new(&ff, 512);
    let mut clock = Clock::new();
    s.began = Some(0.0);
    s.e.tick_shared(&show, 0.0);
    s.e.load_ahead(&show, sound);
    while s.e.prepared.is_empty() {
        assert!(clock.wall() < 30.0, "never got ready");
        let now = clock.step(0.01);
        s.play_to(now);
        s.e.tick_shared(&show, now);
    }
    let fire_at = clock.now + 0.1;
    let mut fired = false;
    let mut stalled = false;
    let at = loop {
        let now = clock.step(0.004);
        // The runner stalls as the second pass ends: on the wall clock what
        // follows began at the tick after the stall.
        if !stalled && now > fire_at + 0.79 {
            stalled = true;
            stall(0.15);
        }
        assert!(clock.wall() < fire_at + 20.0, "what follows never started");
        s.play_to(now);
        if !fired && now >= fire_at {
            s.e.tick_shared(&show, fire_at);
            s.e.fire(&show, sound);
            fired = true;
        }
        s.e.tick_shared(&show, now);
        let state = s.e.net_state(now);
        if let Some(c) = state.cues.iter().find(|c| c.cue == after) {
            break c.anchor;
        }
    };
    assert!(
        (at - fire_at - 0.8).abs() < 0.03,
        "what follows began {:.3} s after the sound",
        at - fire_at
    );
}

/// A follower whose show's sound output plays on the primary only (0.24.4's
/// display computer, item 32): its sound cue was refused ("its sound output
/// plays on other computers"), so each heartbeat found the primary's cue
/// missing and started it part way, it ended again at once, and so on for as
/// long as the cue lasted (317 times), and Test Mode said it played less than
/// the primary. Here the sound keeps its time in silence: it is playing on
/// both, nothing is put right, and a film whose sound plays elsewhere shows
/// its pictures.
#[test]
fn a_sound_that_plays_on_other_computers_is_playing_here_and_never_restarted() {
    use crate::show::AudioOutputId;
    let Some((ff, tone)) = crate::media::test_media("tone_5s.wav") else {
        return;
    };
    let Some((_, film)) = crate::media::test_media("testsrc_10s.mp4") else {
        return;
    };
    let mut show = Show::default();
    let sound = cue(&mut show, CueType::Audio, &tone);
    let video = cue(&mut show, CueType::Video, &film);
    let mut p = Side::new(&ff, 512);
    let mut f = Side::new(&ff, 480);
    // The follower: the show's (first and only) output is the primary's.
    f.e.audio = AudioOut::new();
    f.e.audio.sync_placed(&[(AudioOutputId(1), None)]);
    assert!(f.e.audio.is_elsewhere(None));
    f.e.set_log_tap(true);
    p.began = Some(0.0);
    let mut clock = Clock::new();
    for s in [&mut p, &mut f] {
        s.e.tick_shared(&show, 0.0);
        s.e.load_ahead(&show, sound);
        s.e.load_ahead(&show, video);
    }
    // (The follower's film; its sound, refused before item 32's fix, wasn't
    // got ready at all.)
    while !(p.e.prepared.len() >= 2 && !f.e.prepared.is_empty()) {
        assert!(clock.wall() < 30.0, "the cues were never got ready");
        let now = clock.step(0.01);
        for s in [&mut p, &mut f] {
            s.play_to(now);
            s.e.tick_shared(&show, now);
        }
    }
    let fire_at = clock.now + 0.2;
    let mut fired = false;
    let mut doubts = net::NetCorrection::default();
    let mut fixed: Vec<String> = Vec::new();
    let mut beat = fire_at + 0.25;
    let mut beats_with_sound = 0;
    let mut missing_at: Vec<f64> = Vec::new();
    let mut sought = false;
    // Heartbeats every quarter second, past the sound's end (4 s, with the
    // seek).
    let until = fire_at + 6.0;
    loop {
        let now = clock.step(0.004);
        if !fired && now >= fire_at {
            for s in [&mut p, &mut f] {
                s.e.tick_shared(&show, fire_at);
                s.e.fire(&show, sound);
                s.e.fire(&show, video);
            }
            fired = true;
        }
        for s in [&mut p, &mut f] {
            s.play_to(now);
            s.e.tick_shared(&show, now);
        }
        if !fired || now < beat {
            continue;
        }
        beat += 0.25;
        // Two seconds in, the sound is sought to 3 s on both, as a command
        // does it: the silent one's time moves as the primary's does.
        if !sought && now - fire_at >= 2.0 {
            for s in [&mut p, &mut f] {
                let i = s.cue(sound).instance;
                s.e.seek(&show, i, 3.0).expect("it can be sought");
            }
            sought = true;
        }
        let (ps, fs) = (p.e.net_state(now), f.e.net_state(now));
        // (Its end is by the shared clock on both, at the same tick.)
        let (_, _, missing) = apart_between(&ps, &fs);
        if missing > 0 {
            missing_at.push(now - fire_at);
        }
        if ps.cues.iter().any(|c| c.cue == sound) {
            beats_with_sound += 1;
        }
        fixed.extend(f.e.net_correct(&show, &ps, now, &mut doubts));
        if now - fire_at < 3.0 {
            // The film's pictures play here, without its sound.
            let ActiveKind::Video(v) = &f.cue(video).kind else {
                panic!("a film");
            };
            assert!(v.voice.is_none());
            if now - fire_at > 1.0 {
                assert!(
                    (v.picture_at - (now - fire_at)).abs() < 0.05,
                    "the film is at {:.3} s, {:.3} s after GO",
                    v.picture_at,
                    now - fire_at
                );
            }
        }
        if now >= until {
            break;
        }
    }
    assert!((14..=17).contains(&beats_with_sound), "{beats_with_sound}");
    assert!(
        fixed.is_empty() && missing_at.is_empty(),
        "put right: {fixed:?}; missing here at {missing_at:.2?} s"
    );
    // It plays here in silence: no sound of its own to compare.
    let fs = f.e.net_state(clock.now);
    assert!(fs.cues.iter().all(|c| c.cue != sound || c.sound.is_none()));
    let problems = f.e.take_problems();
    assert!(
        !problems.iter().any(|p| p.contains("other computers")),
        "{problems:?}"
    );
}

/// Whatever the reason a cue won't play here (here, a sound with no sound
/// device at all), the follower starts it for the primary's instance once,
/// not at every heartbeat; a new instance on the primary is tried once more.
#[test]
fn a_cue_started_to_match_the_primary_that_goes_again_is_not_started_over_and_over() {
    use crate::net::play::{CueNow, PlayState};
    let Some((ff, tone)) = crate::media::test_media("tone_5s.wav") else {
        return;
    };
    let mut show = Show::default();
    let sound = cue(&mut show, CueType::Audio, &tone);
    let mut e = Engine::for_tests();
    e.ff = Some(ff.clone());
    e.audio = AudioOut::disabled();
    e.net_set_mode(net::NetMode::Follower);
    e.set_log_tap(true);
    // The file has been read (so each start is tried at once).
    let t0 = Instant::now();
    while !matches!(e.probe.get(Some(&ff), &tone), ProbeState::Ready(_)) {
        assert!(t0.elapsed().as_secs() < 30, "the file was never read");
        std::thread::sleep(Duration::from_millis(10));
    }
    let state = |time: f64, anchor: f64, paused: bool| PlayState {
        time,
        paused,
        cues: vec![CueNow {
            cue: sound,
            anchor,
            stopping: false,
            sound: Some(anchor),
        }],
        ..Default::default()
    };
    let mut doubts = net::NetCorrection::default();
    let mut tries = 0;
    // A heartbeat at `t`: how many starts were tried.
    let mut beat = |e: &mut Engine, t: f64, anchor: f64, paused: bool| -> usize {
        e.tick_shared(&show, t);
        let fixed = e.net_correct(&show, &state(t, anchor, paused), t, &mut doubts);
        assert!(
            fixed.iter().all(|w| w == "paused" || w == "resumed"),
            "nothing began, so nothing is said: {fixed:?}"
        );
        e.tick_shared(&show, t + 0.01);
        assert!(e.active.iter().all(|a| a.cue_id != sound));
        e.take_problems()
            .iter()
            .filter(|p| p.contains("no audio output device"))
            .count()
    };
    // The primary's instance from 10 s: twenty heartbeats...
    for k in 0..20 {
        tries += beat(&mut e, 10.5 + k as f64 * 0.25, 10.0, false);
    }
    // ...then paused there from 15.1 s to 17.6 s, its anchor sliding on
    // while it stands, and going on, 2.5 s later.
    for k in 0..10 {
        let t = 15.5 + k as f64 * 0.25;
        tries += beat(&mut e, t, 10.0 + (t - 15.1), true);
    }
    for k in 0..10 {
        tries += beat(&mut e, 18.0 + k as f64 * 0.25, 12.5, false);
    }
    assert_eq!(tries, 1, "one try for the primary's instance");
    // Another instance there, from 21 s.
    for k in 0..20 {
        tries += beat(&mut e, 21.5 + k as f64 * 0.25, 21.0, false);
    }
    assert_eq!(tries, 2, "one try for each of the primary's instances");
}

/// Issue 33 of the 0.24.4 test (the cue-list part: a Mac primary that played
/// the sound and a Windows display computer that had none): a timeline
/// group's film ended on each computer when what it had of it ran out, the
/// picture on the display computer and the sound, played out by its card, on
/// the primary. Its sound ran on past its picture, so the group after it
/// started a few hundred ms apart on the two (and a frame apart where they ran
/// out together: a picture is done a frame before its end, a sound a buffer
/// after), and was "put right" every lap. Ticking by a shared clock, a film
/// is over where the clock takes it to its length, on every computer.
///
/// The shared clock is the test's own (`Clock`): one that followed the wall
/// clock jumped when a runner stalled, and an end seen more than
/// `ENDED_LATE_MAX` late is rightly placed at the tick that saw it
/// (`net_chain_tests.rs::what_follows_a_cue_seen_to_end_after_a_stall_…`), so
/// the second group began 0.11 s late on both computers alike (macOS CI, 10
/// Dec). The test stalls there itself to keep it so.
#[test]
fn the_timeline_group_after_a_film_starts_together_with_and_without_its_sound() {
    use crate::show::{ContinueMode, CueKind, GroupMode, Transition};
    use crate::timeline::TimelineKey;
    let Some((ff, film)) = crate::media::test_media("testsrc_10s.mp4") else {
        return;
    };
    let Some(longer) = crate::media::film_with_longer_sound(&ff, 0.4) else {
        return;
    };
    // Its length, as this FFmpeg reads it (its sound's: about 1.4 s).
    let len = ff
        .probe(&longer)
        .ok()
        .and_then(|i| i.duration)
        .expect("the film's length");
    assert!((len - 1.4).abs() < 0.1, "{len}");
    let mut show = Show::default();
    let group = |show: &mut Show| {
        let mut g = show.make_cue(CueType::Group, None, show.cues.len());
        if let CueKind::Group(gc) = &mut g.kind {
            gc.mode = GroupMode::Timeline;
        }
        g.continue_mode = ContinueMode::AutoFollow;
        let id = g.id;
        show.cues.push(g);
        id
    };
    // As Test Mode's trailers: a group each, a crossfade, faded in and out.
    let first = group(&mut show);
    let clip_a = cue(&mut show, CueType::Video, &longer);
    let second = group(&mut show);
    let clip_b = cue(&mut show, CueType::Video, &film);
    for (clip, parent, end) in [(clip_a, first, None), (clip_b, second, Some(0.8))] {
        let c = show.cues.iter_mut().find(|c| c.id == clip).expect("a cue");
        c.parent = Some(parent);
        let m = c.kind.media_mut().expect("media");
        m.end = end;
        m.transition = Transition::Crossfade;
        m.fade_in = 0.2;
        m.fade_out = 0.2;
    }
    let mut w = show.make_cue(CueType::Wait, None, show.cues.len());
    if let CueKind::Wait(x) = &mut w.kind {
        x.duration = 1000.0;
    }
    let wait = w.id;
    show.cues.push(w);
    // The primary plays the sound on its card; the display computer has no
    // sound output (`AudioOutputConfig::device_here`).
    let mut p = Side::new(&ff, 512);
    let mut f = Side::new(&ff, 480);
    f.e.audio = AudioOut::disabled();
    let mut clock = Clock::new();
    p.began = Some(0.0);
    for s in [&mut p, &mut f] {
        s.e.tick_shared(&show, 0.0);
        s.e.load_ahead(&show, clip_a);
    }
    while p.e.prepared.is_empty() || f.e.prepared.is_empty() {
        assert!(clock.wall() < 30.0, "the first film was never got ready");
        let now = clock.step(0.01);
        for s in [&mut p, &mut f] {
            s.play_to(now);
            s.e.tick_shared(&show, now);
        }
    }
    let fire_at = clock.now + 0.2;
    let mut sides = [(p, fire_at, false), (f, fire_at + 0.0071, false)];
    // What follows the first group, on each side: the second group's cue
    // and clock, and the wait after it.
    let key = TimelineKey::Group(second);
    let mut anchors = [[None::<f64>; 2]; 3];
    let mut stalled = false;
    while anchors.iter().any(|a| a.iter().any(Option::is_none)) {
        assert!(
            clock.wall() < fire_at + 30.0,
            "the chain never reached its end: {anchors:?}"
        );
        let now = clock.step(0.001);
        // A runner stalling as the first film ends (the 10 Dec failure was
        // one of 0.11 s): the clock goes on from where it was.
        if !stalled && now > fire_at + len - 0.02 {
            stalled = true;
            stall(0.15);
        }
        for (k, (s, next, went)) in sides.iter_mut().enumerate() {
            if now < *next {
                continue;
            }
            *next = (*next + 1.0 / 60.0).max(now);
            s.play_to(now);
            if !*went {
                s.e.tick_shared(&show, fire_at);
                s.e.fire(&show, first);
                *went = true;
            }
            s.e.tick_shared(&show, now);
            let state = s.e.net_state(now);
            for (i, id) in [second, wait].into_iter().enumerate() {
                if anchors[i][k].is_none()
                    && let Some(c) = state.cues.iter().find(|c| c.cue == id)
                {
                    anchors[i][k] = Some(c.anchor);
                }
            }
            if anchors[2][k].is_none()
                && let Some(r) = state.runs.iter().find(|r| r.key == key)
            {
                anchors[2][k] = r.anchor;
            }
        }
    }
    let mut worst: f64 = 0.0;
    // (Where each is due: the first film's length, which is its sound's,
    // and the second's after it.)
    for ((what, due), a) in [
        ("second group", len),
        ("wait", len + 0.8),
        ("second group's clock", len),
    ]
    .iter()
    .zip(anchors)
    {
        let (pa, fa) = (a[0].unwrap_or(0.0), a[1].unwrap_or(0.0));
        eprintln!(
            "{what}: primary {:.4} s, display computer {:.4} s, {:+.1} ms apart",
            pa - fire_at,
            fa - fire_at,
            (fa - pa) * 1000.0
        );
        worst = worst.max((fa - pa).abs());
        assert!(
            (pa - fire_at - due).abs() < 0.02,
            "{what} began {:.3} s after the first",
            pa - fire_at
        );
    }
    let [(p, ..), (f, ..)] = &mut sides;
    assert!(
        worst < 0.002,
        "{:.1} ms apart; {:?} {:?}",
        worst * 1000.0,
        p.e.take_problems(),
        f.e.take_problems()
    );
}
