//! A timeline that follows timecode (`timeline_follow`, `timeline::follow`),
//! through the engine: LTC frames come in as the LTC reader sends them
//! (`Engine::on_code`) and the engine ticks by a time the test owns, 60 times
//! a second (by `tick`, or by `tick_shared` as a show network's computers do).

use super::*;
use crate::engine::NetMode;
use crate::net::play::Command as NetCommand;
use crate::timecode::{Rate, Source, Timecode};
use crate::timeline::CodeStops;
use crate::timeline::FollowTimecode;
use crate::timeline::follow::MAX_SLEW;

const DT: f64 = 1.0 / 60.0;

/// A desk sending LTC at 25 frames a second (or `rate`, counted with
/// `drop`) from `code` seconds (real ones: frames counted times a frame's
/// length), at `speed`.
struct Desk {
    code: f64,
    rate: Rate,
    drop: bool,
    speed: f64,
    on: bool,
    sent: Option<u64>,
    /// Ticking by a shared clock: its time.
    shared: Option<f64>,
}

impl Desk {
    fn new(code: f64) -> Desk {
        Desk {
            code,
            rate: Rate::Fps25,
            drop: false,
            speed: 1.0,
            on: true,
            sent: None,
            shared: None,
        }
    }

    /// One tick: the frame begun since the last (if any) comes in, then the
    /// engine ticks.
    fn tick(&mut self, e: &mut Engine, show: &Show) {
        self.code += DT * self.speed;
        let n = (self.code / self.rate.frame_seconds()).floor() as u64;
        if self.on && self.sent != Some(n) {
            self.sent = Some(n);
            let tc = Timecode::from_count(n, self.rate, self.drop);
            e.on_code(show, Source::Ltc, tc, self.rate, self.drop);
        }
        match &mut self.shared {
            Some(now) => {
                *now += DT;
                e.tick_shared(show, *now);
            }
            None => e.tick(show, DT),
        }
    }

    fn run(&mut self, e: &mut Engine, show: &Show, secs: f64) {
        for _ in 0..(secs / DT).round() as usize {
            self.tick(e, show);
        }
    }
}

/// A timeline group following timecode with `follow`, holding a text clip
/// ten minutes long. Its clips are ready the tick after they are cued (a
/// test of the clock alone, on the time it owns).
fn following(follow: FollowTimecode) -> (Show, CueId) {
    ALWAYS_CUED.with(|c| c.set(true));
    let mut show = Show::default();
    let g = group(&mut show);
    if let CueKind::Group(gc) = &mut show.cue_mut(g).unwrap().kind {
        gc.timeline = Some(TimelineSettings {
            timecode: Some(follow),
            ..TimelineSettings::for_editor()
        });
    }
    let t = text(&mut show, Some(600.0));
    child(&mut show, g, t, 0.0);
    (show, g)
}

fn an_hour_off() -> FollowTimecode {
    FollowTimecode {
        offset: -3600.0,
        ..FollowTimecode::default()
    }
}

fn off_by(e: &mut Engine, show: &Show, g: CueId, desk: &Desk, offset: f64) -> f64 {
    view(e, show, key(g)).pos - (desk.code + offset)
}

#[test]
fn a_timeline_follows_ltc_from_its_offset_and_through_varispeed_without_jumps() {
    let (show, g) = following(an_hour_off());
    let mut e = Engine::for_tests();
    // 00:59:58:00: before the timeline's 0.
    let mut desk = Desk::new(3598.0);
    desk.run(&mut e, &show, 1.5);
    assert_eq!(view(&mut e, &show, key(g)).state, RunState::Stopped);
    // The code reaches 01:00:00:00: it starts there.
    desk.run(&mut e, &show, 2.5);
    assert_eq!(view(&mut e, &show, key(g)).state, RunState::Running);
    let off = off_by(&mut e, &show, g, &desk, -3600.0);
    assert!(off.abs() < 0.03, "{off} s off the code");
    // A tape 4% fast: followed by the slew, never placed again.
    let mark = view(&mut e, &show, key(g)).mark;
    desk.speed = 1.04;
    let mut before = view(&mut e, &show, key(g)).pos;
    for _ in 0..600 {
        desk.tick(&mut e, &show);
        let v = view(&mut e, &show, key(g));
        let step = (v.pos - before) / DT;
        assert!(
            (1.0 - MAX_SLEW - 1e-6..=1.0 + MAX_SLEW + 1e-6).contains(&step),
            "a step of {step}×"
        );
        assert_eq!(v.mark, mark, "placed again");
        before = v.pos;
    }
    let off = off_by(&mut e, &show, g, &desk, -3600.0);
    assert!(off.abs() < 0.04, "{off} s off a code 4% fast");
}

#[test]
fn the_timeline_is_at_its_0_at_its_start_code_at_every_rate() {
    let rates = [
        (Rate::Fps24, false),
        (Rate::Fps25, false),
        (Rate::Fps2997, true),
        (Rate::Fps2997, false),
        (Rate::Fps30, false),
    ];
    for (rate, drop) in rates {
        for h in [1u8, 10] {
            let what = format!("{} from {h:02}:00:00:00", rate.label_drop(drop));
            let (show, g) = following(FollowTimecode {
                offset: -f64::from(h) * 3600.0,
                ..FollowTimecode::default()
            });
            let mut e = Engine::for_tests();
            // The start's label, in real seconds of this clock.
            let start = Timecode::new(h, 0, 0, 0).seconds(rate, drop);
            let mut desk = Desk::new(start - 1.0);
            desk.rate = rate;
            desk.drop = drop;
            desk.run(&mut e, &show, 0.8);
            assert_eq!(
                view(&mut e, &show, key(g)).state,
                RunState::Stopped,
                "{what}: before its start code"
            );
            desk.run(&mut e, &show, 2.2);
            let v = view(&mut e, &show, key(g));
            assert_eq!(v.state, RunState::Running, "{what}");
            // As far in as the code is past its start label, in real time.
            let off = v.pos - (desk.code - start);
            assert!(off.abs() < 0.03, "{what}: {off} s off");
        }
    }
}

#[test]
fn a_jump_in_the_code_is_one_jump_of_the_timeline() {
    let (show, g) = following(FollowTimecode::default());
    let mut e = Engine::for_tests();
    let mut desk = Desk::new(10.0);
    desk.run(&mut e, &show, 2.0);
    let first = view(&mut e, &show, key(g)).mark;
    desk.code += 20.0;
    let mut marks = vec![first];
    for _ in 0..240 {
        desk.tick(&mut e, &show);
        let m = view(&mut e, &show, key(g)).mark;
        if marks.last() != Some(&m) {
            marks.push(m);
        }
    }
    // Placed once (cueing, then running: the mark counts the state too).
    assert!(marks.len() <= 3, "{marks:?}");
    assert_eq!(view(&mut e, &show, key(g)).state, RunState::Running);
    let off = off_by(&mut e, &show, g, &desk, 0.0);
    assert!(off.abs() < 0.03, "{off}");
}

#[test]
fn when_the_code_stops_the_timeline_freewheels_then_pauses_or_carries_on() {
    for then in CodeStops::ALL {
        let (show, g) = following(FollowTimecode {
            then,
            ..FollowTimecode::default()
        });
        let mut e = Engine::for_tests();
        let mut desk = Desk::new(5.0);
        desk.run(&mut e, &show, 2.0);
        desk.on = false;
        let mut lost = None;
        for i in 1..=240 {
            desk.tick(&mut e, &show);
            let v = view(&mut e, &show, key(g));
            if v.state != RunState::Running && lost.is_none() {
                lost = Some(i as f64 * DT);
            }
        }
        match then {
            CodeStops::Stop => {
                let lost = lost.expect("paused");
                assert!((1.9..2.2).contains(&lost), "paused after {lost} s");
                assert!(matches!(
                    view(&mut e, &show, key(g)).state,
                    RunState::Paused { .. }
                ));
            }
            CodeStops::CarryOn => assert_eq!(lost, None, "carried on"),
        }
        // The code comes back elsewhere: the timeline runs from there.
        desk.code = 40.0;
        desk.on = true;
        desk.run(&mut e, &show, 2.0);
        assert_eq!(view(&mut e, &show, key(g)).state, RunState::Running);
        let off = off_by(&mut e, &show, g, &desk, 0.0);
        assert!(off.abs() < 0.03, "{then:?}: {off}");
    }
}

#[test]
fn the_code_going_back_before_the_timelines_start_stops_it_until_it_comes_round() {
    let (show, g) = following(an_hour_off());
    let mut e = Engine::for_tests();
    let mut desk = Desk::new(3601.0);
    desk.run(&mut e, &show, 2.0);
    assert_eq!(view(&mut e, &show, key(g)).state, RunState::Running);
    desk.code = 3595.0;
    desk.run(&mut e, &show, 2.0);
    assert_eq!(view(&mut e, &show, key(g)).state, RunState::Stopped);
    desk.run(&mut e, &show, 4.0);
    assert_eq!(view(&mut e, &show, key(g)).state, RunState::Running);
    let off = off_by(&mut e, &show, g, &desk, -3600.0);
    assert!(off.abs() < 0.03, "{off}");
}

#[test]
fn a_timeline_that_does_not_follow_timecode_moves_exactly_as_before() {
    let (mut show, g) = following(FollowTimecode::default());
    if let CueKind::Group(gc) = &mut show.cue_mut(g).unwrap().kind {
        gc.timeline = Some(TimelineSettings::for_editor());
    }
    let mut fed = Engine::for_tests();
    let mut quiet = Engine::for_tests();
    fed.timeline_run(&show, key(g));
    quiet.timeline_run(&show, key(g));
    let mut desk = Desk::new(30.0);
    for _ in 0..300 {
        desk.tick(&mut fed, &show);
        quiet.tick(&show, DT);
        assert_eq!(
            view(&mut fed, &show, key(g)).pos.to_bits(),
            view(&mut quiet, &show, key(g)).pos.to_bits()
        );
    }
    assert!(fed.runs.chases.is_empty());
}

#[test]
fn by_a_shared_clock_the_anchor_follows_the_code() {
    let (show, g) = following(FollowTimecode::default());
    let mut e = Engine::for_tests();
    let mut desk = Desk::new(10.0);
    desk.shared = Some(1000.0);
    desk.run(&mut e, &show, 2.0);
    assert_eq!(view(&mut e, &show, key(g)).state, RunState::Running);
    desk.speed = 0.96;
    desk.run(&mut e, &show, 10.0);
    let off = off_by(&mut e, &show, g, &desk, 0.0);
    assert!(off.abs() < 0.04, "{off}");
    // Its clock is its anchor's distance from the shared time.
    let (_, _, pos, anchor) = e
        .runs
        .net_runs()
        .into_iter()
        .find(|r| r.0 == key(g))
        .unwrap();
    let anchor = anchor.expect("anchored");
    let shared = desk.shared.unwrap();
    assert!(
        (shared - anchor - pos).abs() < 1e-6,
        "{} vs {pos}",
        shared - anchor
    );
}

#[test]
fn a_primary_sends_its_start_timed_ahead_and_a_follower_reads_no_timecode() {
    // The primary: the start is caught by its gate, to be done everywhere at
    // one shared time, where the code will be by then.
    let (show, g) = following(FollowTimecode::default());
    let mut p = Engine::for_tests();
    p.net_set_mode(NetMode::Primary);
    p.net_set_lead(0.2);
    let mut desk = Desk::new(10.0);
    desk.run(&mut p, &show, 0.5);
    let sent = p.net_take();
    let starts: Vec<f64> = sent
        .iter()
        .filter_map(|c| match c {
            NetCommand::TimelineRunFrom { key: k, pos } if *k == key(g) => Some(*pos),
            _ => None,
        })
        .collect();
    assert_eq!(starts.len(), 1, "{sent:?}");
    // Sent at the first frame heard (10.0 s or a frame on), 0.2 s ahead.
    assert!((10.15..10.32).contains(&starts[0]), "{}", starts[0]);
    assert_eq!(
        view(&mut p, &show, key(g)).state,
        RunState::Stopped,
        "not done until its time"
    );
    // Done at its time (as the leader does), the primary follows from there
    // and sends nothing more.
    p.net_apply(&show, &sent[0], 0.0);
    desk.run(&mut p, &show, 2.0);
    assert!(p.net_take().is_empty());
    assert_eq!(view(&mut p, &show, key(g)).state, RunState::Running);
    let off = off_by(&mut p, &show, g, &desk, 0.0);
    assert!(off.abs() < 0.03, "{off}");

    // A follower with timecode of its own coming in: ignored.
    let mut f = Engine::for_tests();
    f.net_set_mode(NetMode::Follower);
    let mut desk = Desk::new(10.0);
    desk.run(&mut f, &show, 2.0);
    assert_eq!(view(&mut f, &show, key(g)).state, RunState::Stopped);
    assert!(f.net_take().is_empty() && f.runs.chases.is_empty());
}

#[test]
fn a_clip_on_a_slewed_clock_keeps_to_the_clock() {
    let Some((mut e, path)) = with_media("testsrc_10s.mp4") else {
        return;
    };
    let mut show = Show::default();
    let g = group(&mut show);
    if let CueKind::Group(gc) = &mut show.cue_mut(g).unwrap().kind {
        gc.timeline = Some(TimelineSettings {
            timecode: Some(FollowTimecode::default()),
            ..TimelineSettings::for_editor()
        });
    }
    let clip = file(&mut show, CueType::Video, path, 10.0);
    let clip = child(&mut show, g, clip, 0.0);
    let mut desk = Desk::new(1.0);
    desk.speed = 1.05;
    // Ticks of show time, with the decoders' threads given a moment.
    let t0 = Instant::now();
    while view(&mut e, &show, key(g)).state != RunState::Running || !playing(&e, clip) {
        assert!(t0.elapsed() < Duration::from_secs(20), "never ran");
        std::thread::sleep(Duration::from_millis(2));
        // While its clips are got ready no show time passes (a slow machine's
        // decoders would otherwise leave the code seconds on).
        if view(&mut e, &show, key(g)).state == RunState::Cueing {
            e.tick(&show, 0.0);
        } else {
            desk.tick(&mut e, &show);
        }
    }
    for _ in 0..180 {
        std::thread::sleep(Duration::from_millis(2));
        desk.tick(&mut e, &show);
    }
    let pos = view(&mut e, &show, key(g)).pos;
    let el = elapsed(&e, clip);
    assert!(
        (el - pos).abs() < 0.02,
        "the clip at {el}, its clock at {pos}"
    );
    let off = off_by(&mut e, &show, g, &desk, 0.0);
    assert!(off.abs() < 0.04, "{off}");
}

#[test]
fn a_follower_eases_its_clock_to_the_primarys_rather_than_jumping() {
    let (show, g) = following(FollowTimecode::default());
    let mut f = Engine::for_tests();
    f.net_set_mode(NetMode::Follower);
    let mut now = 500.0;
    f.tick_shared(&show, now);
    f.net_apply(
        &show,
        &NetCommand::TimelineRunFrom {
            key: key(g),
            pos: 10.0,
        },
        0.0,
    );
    for _ in 0..30 {
        now += DT;
        f.tick_shared(&show, now);
    }
    assert_eq!(view(&mut f, &show, key(g)).state, RunState::Running);
    let anchor = |f: &Engine| {
        f.runs
            .net_runs()
            .into_iter()
            .find(|r| r.0 == key(g))
            .and_then(|r| r.3)
            .unwrap()
    };
    // The primary's clock is 0.2 s on (its code ran fast): eased there.
    let to = anchor(&f) - 0.2;
    f.runs.ease_to(key(g), to);
    let mut before = view(&mut f, &show, key(g)).pos;
    for _ in 0..180 {
        now += DT;
        f.tick_shared(&show, now);
        let pos = view(&mut f, &show, key(g)).pos;
        let step = (pos - before) / DT;
        assert!(
            (1.0 - 1e-6..=1.0 + MAX_SLEW + 1e-6).contains(&step),
            "a step of {step}×"
        );
        before = pos;
    }
    assert_eq!(anchor(&f), to);
    assert!(f.runs.easing.is_empty());
    // The shared clock moved meanwhile: where it is eased to moves with it.
    f.runs.ease_to(key(g), to - 0.1);
    f.runs.net_shift(5.0);
    assert_eq!(f.runs.easing.get(&key(g)), Some(&(to + 4.9)));
    // No longer by a shared clock: nothing is eased.
    f.runs.net_unanchor();
    assert!(f.runs.easing.is_empty());
}

/// Heartbeats from a primary whose timecode-following clock is 0.2 s on: the
/// follower eases there, and is in step all the while (no doubt raised, no
/// correction counted, beat after beat).
#[test]
fn a_follower_easing_to_the_primary_is_in_step_and_counts_no_corrections() {
    let (show, g) = following(FollowTimecode::default());
    let mut f = Engine::for_tests();
    f.net_set_mode(NetMode::Follower);
    let mut now = 500.0;
    f.tick_shared(&show, now);
    f.net_apply(
        &show,
        &NetCommand::TimelineRunFrom {
            key: key(g),
            pos: 10.0,
        },
        0.0,
    );
    for _ in 0..30 {
        now += DT;
        f.tick_shared(&show, now);
    }
    let mine = |f: &Engine| {
        f.runs
            .net_runs()
            .into_iter()
            .find(|r| r.0 == key(g))
            .and_then(|r| r.3)
            .unwrap()
    };
    let theirs = mine(&f) - 0.2;
    let mut doubts = crate::engine::NetCorrection::default();
    let mut done = Vec::new();
    for beat in 0..12 {
        // The primary's heartbeat: as this computer is, but its clock on.
        let mut s = f.net_state(now);
        for r in &mut s.runs {
            if r.key == key(g) {
                r.anchor = Some(theirs);
                r.pos = now - theirs;
            }
        }
        done.extend(f.net_correct(&show, &s, now, &mut doubts));
        assert!(doubts.is_empty(), "beat {beat}: a doubt while easing");
        for _ in 0..30 {
            now += DT;
            f.tick_shared(&show, now);
        }
    }
    assert!(done.is_empty(), "{done:?}");
    assert!((mine(&f) - theirs).abs() < 1e-9, "eased there");
}

#[test]
fn a_locate_past_the_end_stops_the_timeline_once_and_a_locate_back_runs_it() {
    let (show, g) = following(FollowTimecode::default());
    let mut e = Engine::for_tests();
    let mut desk = Desk::new(10.0);
    desk.run(&mut e, &show, 1.0);
    assert_eq!(view(&mut e, &show, key(g)).state, RunState::Running);
    // Ten minutes long: 15 minutes in is past its end.
    desk.code = 900.0;
    desk.run(&mut e, &show, 6.0);
    assert_eq!(view(&mut e, &show, key(g)).state, RunState::Stopped);
    let said = |e: &Engine| {
        e.messages
            .iter()
            .filter(|m| m.1.contains("past the timeline's end"))
            .count()
    };
    assert_eq!(said(&e), 1, "{:?}", e.messages);
    desk.code = 20.0;
    desk.run(&mut e, &show, 1.0);
    assert_eq!(view(&mut e, &show, key(g)).state, RunState::Running);
    let off = off_by(&mut e, &show, g, &desk, 0.0);
    assert!(off.abs() < 0.03, "{off}");
}
