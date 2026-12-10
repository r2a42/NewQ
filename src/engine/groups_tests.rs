//! The group modes: start first and enter, random, a looping and a shuffled
//! playlist. Wait cues on fixed ticks (the test owns the clock), draws from a
//! fixed seed (`engine/draws.rs`).

use super::*;
use crate::net::play::PlayState;

fn wait_cue(show: &mut Show, secs: f64) -> CueId {
    let mut c = show.make_cue(CueType::Wait, None, show.cues.len());
    if let CueKind::Wait(w) = &mut c.kind {
        w.duration = secs;
    }
    let id = c.id;
    show.cues.push(c);
    id
}

/// A group of wait cues of `secs` each, set up by `set`.
fn group(show: &mut Show, secs: &[f64], set: impl FnOnce(&mut GroupCue)) -> (CueId, Vec<CueId>) {
    let mut g = show.make_cue(CueType::Group, None, show.cues.len());
    if let CueKind::Group(gc) = &mut g.kind {
        set(gc);
    }
    let gid = g.id;
    show.cues.push(g);
    let kids = secs
        .iter()
        .map(|s| {
            let id = wait_cue(show, *s);
            let i = show.cue_index(id).unwrap();
            show.cues[i].parent = Some(gid);
            id
        })
        .collect();
    (gid, kids)
}

fn engine(seed: u64) -> Engine {
    let mut e = Engine::for_tests();
    e.set_draw_seed(seed);
    e
}

fn playing(e: &Engine, id: CueId) -> bool {
    e.active.iter().any(|a| a.cue_id == id && !a.stopping)
}

/// The children of `kids` playing now.
fn on(e: &Engine, kids: &[CueId]) -> Vec<CueId> {
    kids.iter().copied().filter(|k| playing(e, *k)).collect()
}

/// Tick in steps of `dt` for `secs`, noting each child as it starts.
fn run(e: &mut Engine, show: &Show, kids: &[CueId], secs: f64, log: &mut Vec<CueId>) {
    let dt = 0.05;
    let mut t = 0.0;
    while t < secs - 1e-9 {
        e.tick(show, dt);
        t += dt;
        for k in on(e, kids) {
            if log.last() != Some(&k) {
                log.push(k);
            }
        }
    }
}

#[test]
fn a_random_group_plays_one_child_the_same_for_the_same_seed() {
    let mut show = Show::default();
    let (g, kids) = group(&mut show, &[1.0, 1.0, 1.0, 1.0], |g| {
        g.mode = GroupMode::Random;
    });
    let picks = |seed| {
        let mut e = engine(seed);
        let mut seen = Vec::new();
        for _ in 0..12 {
            // Known before it is fired.
            let next = e.group_next(&show, g).unwrap();
            e.fire(&show, g);
            let now = on(&e, &kids);
            assert_eq!(now, vec![next], "one child, the one said to be next");
            seen.push(next);
            // It ends with its child.
            e.tick(&show, 1.05);
            e.tick(&show, 0.01);
            assert!(!playing(&e, g) && on(&e, &kids).is_empty());
        }
        (seen, e.draws().count(g))
    };
    let (a, n) = picks(11);
    assert_eq!(n, 12, "each fire is a draw");
    assert_eq!(a, picks(11).0, "the same seed draws the same");
    assert_ne!(a, picks(12).0, "another seed draws otherwise");
    // Random length: each child is 1 s, so the group is too.
    let mut e = engine(1);
    assert_eq!(e.cue_duration(&show, show.cue(g).unwrap()), Some(Some(1.0)));
}

#[test]
fn a_random_group_that_does_not_repeat_plays_every_child_before_any_again() {
    let mut show = Show::default();
    let (g, kids) = group(&mut show, &[0.5; 5], |g| {
        g.mode = GroupMode::Random;
        g.no_repeat = true;
    });
    let mut e = engine(99);
    let mut seen = Vec::new();
    for _ in 0..20 {
        e.fire(&show, g);
        seen.extend(on(&e, &kids));
        e.tick(&show, 0.6);
        e.tick(&show, 0.01);
    }
    for round in seen.chunks(5) {
        let mut r = round.to_vec();
        r.sort();
        assert_eq!(r, kids, "every child once a round: {seen:?}");
    }
    assert!(seen.windows(2).all(|w| w[0] != w[1]), "{seen:?}");
}

#[test]
fn a_shuffled_looping_playlist_plays_each_pass_in_a_new_order_never_twice_in_a_row() {
    let mut show = Show::default();
    let (g, kids) = group(&mut show, &[1.0; 4], |g| {
        g.mode = GroupMode::Playlist;
        g.looping = true;
        g.shuffle = true;
    });
    let mut e = engine(5);
    assert_eq!(
        e.cue_duration(&show, show.cue(g).unwrap()),
        Some(None),
        "it loops"
    );
    let first = e.group_next(&show, g).unwrap();
    e.fire(&show, g);
    let mut log = on(&e, &kids);
    assert_eq!(log, vec![first]);
    run(&mut e, &show, &kids, 4.0 * 6.0 + 0.5, &mut log);
    assert!(log.len() >= 24, "six passes: {log:?}");
    let passes: Vec<&[CueId]> = log.chunks(4).take(6).collect();
    for p in &passes {
        let mut s = p.to_vec();
        s.sort();
        assert_eq!(s, kids, "each pass plays every child once: {log:?}");
    }
    assert!(
        log.windows(2).all(|w| w[0] != w[1]),
        "never twice in a row: {log:?}"
    );
    assert!(
        passes.windows(2).any(|w| w[0] != w[1]),
        "a new order on some pass: {log:?}"
    );
    // A shuffled pass is a draw of its own.
    assert!(e.draws().count(g) >= 6);
    // While it plays, the next child is this pass's next.
    let a = e.active.iter().find(|a| a.cue_id == g).unwrap();
    let ActiveKind::Group(gs) = &a.kind else {
        unreachable!()
    };
    let expect = gs.children.get(gs.next).copied();
    if let Some(x) = expect {
        assert_eq!(e.group_next(&show, g), Some(x));
    }
}

#[test]
fn a_looping_playlist_goes_round_in_order_until_stopped_then_nothing_starts() {
    let mut show = Show::default();
    let (g, kids) = group(&mut show, &[1.0, 1.0, 1.0], |g| {
        g.mode = GroupMode::Playlist;
        g.looping = true;
    });
    let mut e = engine(1);
    e.fire(&show, g);
    let mut log = on(&e, &kids);
    run(&mut e, &show, &kids, 7.5, &mut log);
    let want: Vec<CueId> = kids.iter().cycle().take(log.len()).copied().collect();
    assert_eq!(log, want);
    assert!(log.len() >= 7, "{log:?}");
    assert!(playing(&e, g));
    // Stop with a fade: the child fades out, the group is gone and nothing
    // starts again.
    e.stop_cue(g, 0.5);
    assert!(!playing(&e, g));
    for _ in 0..80 {
        e.tick(&show, 0.05);
    }
    assert!(!e.is_active(), "nothing left playing");
    // Fade out (the children's own fade-out) and Stop all too.
    for stop in 0..2 {
        e.fire(&show, g);
        run(&mut e, &show, &kids, 3.5, &mut Vec::new());
        assert!(playing(&e, g));
        if stop == 0 {
            e.fade_out_cue(&show, g);
        } else {
            e.stop_all(0.0);
        }
        for _ in 0..80 {
            e.tick(&show, 0.05);
        }
        assert!(!e.is_active(), "stop {stop}: nothing left playing");
    }
}

#[test]
fn a_looping_playlist_of_cues_that_take_no_time_ends_after_one_pass() {
    // Two, twenty (a pass of many ticks), films that can't start (no FFmpeg
    // here), and three such films with a pre-wait each (time passes, but
    // nothing plays): none goes round again, each says why.
    for case in 0..4 {
        let mut show = Show::default();
        let n = match case {
            0 => 2,
            3 => 3,
            _ => 20,
        };
        let (g, kids) = group(&mut show, &vec![0.0; n], |g| {
            g.mode = GroupMode::Playlist;
            g.looping = true;
        });
        if case >= 2 {
            for k in &kids {
                let i = show.cue_index(*k).unwrap();
                let mut film = show.make_cue(CueType::Video, None, i);
                film.id = *k;
                film.parent = Some(g);
                if case == 3 {
                    film.pre_wait = 0.2;
                }
                show.cues[i] = film;
            }
        }
        let mut e = engine(1);
        e.set_log_tap(true);
        e.fire(&show, g);
        let mut starts = 0;
        for _ in 0..600 {
            e.tick(&show, 1.0 / 60.0);
            starts += on(&e, &kids).len();
        }
        assert!(!playing(&e, g) && on(&e, &kids).is_empty(), "case {case}");
        assert!(
            starts <= n * 2,
            "case {case}: one pass, not round and round ({starts})"
        );
        let said = e.take_problems();
        assert!(
            said.iter()
                .any(|m| m.contains("no child of the loop played")),
            "case {case}: said why: {said:?}"
        );
    }
}

#[test]
fn a_loop_of_short_stingers_keeps_going_round() {
    // Five cues of 0.03 s: 0.15 s a pass in all, though none alone is long.
    let mut show = Show::default();
    let (g, kids) = group(&mut show, &[0.03; 5], |g| {
        g.mode = GroupMode::Playlist;
        g.looping = true;
    });
    let mut e = engine(1);
    e.set_log_tap(true);
    e.fire(&show, g);
    let mut log = on(&e, &kids);
    let mut t = 0.0;
    // At a real frame rate: each child starts and ends between two looks.
    while t < 3.0 {
        e.tick(&show, 1.0 / 60.0);
        t += 1.0 / 60.0;
        for k in on(&e, &kids) {
            if log.last() != Some(&k) {
                log.push(k);
            }
        }
    }
    assert!(playing(&e, g), "still going round: {:?}", e.take_problems());
    assert!(log.len() > 10, "{log:?}");
}

#[test]
fn a_frame_stall_doesnt_end_a_loop() {
    // One 0.2 s sting, ticked at 60 Hz with a 0.25 s stall now and then.
    let mut show = Show::default();
    let (g, _) = group(&mut show, &[0.2], |g| {
        g.mode = GroupMode::Playlist;
        g.looping = true;
    });
    let mut e = engine(1);
    e.set_log_tap(true);
    e.fire(&show, g);
    for _ in 0..40 {
        for dt in [0.016, 0.25, 0.016] {
            e.tick(&show, dt);
        }
    }
    assert!(playing(&e, g), "still going round");
    assert!(e.take_problems().is_empty());
}

#[test]
fn a_loop_of_a_send_with_a_pre_wait_goes_round() {
    // "Send every second": a send cue (no length) with a 1 s pre-wait.
    use crate::show::{OscOut, SendTarget};
    let mut show = Show::default();
    let (g, _) = group(&mut show, &[], |g| {
        g.mode = GroupMode::Playlist;
        g.looping = true;
    });
    let mut c = show.make_cue(CueType::Send, None, show.cues.len());
    if let CueKind::Send(s) = &mut c.kind {
        s.target = SendTarget::Osc(OscOut {
            address: "/tick".into(),
            ..OscOut::default()
        });
    }
    c.pre_wait = 1.0;
    c.parent = Some(g);
    show.cues.push(c);
    let mut e = engine(1);
    e.set_log_tap(true);
    e.fire(&show, g);
    for _ in 0..(60 * 5 + 30) {
        e.tick(&show, 1.0 / 60.0);
    }
    assert!(playing(&e, g), "{:?}", e.take_problems());
    assert_eq!(e.outbox.sent().len(), 5, "one a second");
}

#[test]
fn a_go_to_a_child_of_an_entered_group_puts_the_playhead_there() {
    let mut show = Show::default();
    let (_g, kids) = group(&mut show, &[30.0, 30.0, 30.0], |g| {
        g.mode = GroupMode::Enter
    });
    let mut go_to = show.make_cue(CueType::Control, None, show.cues.len());
    if let CueKind::Control(c) = &mut go_to.kind {
        c.action = ControlAction::GoTo;
        c.target = Some(kids[2]);
    }
    let gid = go_to.id;
    show.cues.push(go_to);
    let mut e = engine(1);
    e.fire(&show, gid);
    assert_eq!(e.playhead, Some(kids[2]));
    e.go(&show);
    assert_eq!(on(&e, &kids), vec![kids[2]]);
}

#[test]
fn the_cues_got_ready_ahead_go_as_go_does_into_an_entered_group() {
    // A auto-continues into G (enter) [1 auto-continue, 2, 3]: one GO on A
    // starts A, 1 and 2.
    let mut show = Show::default();
    let a = wait_cue(&mut show, 30.0);
    show.cues[0].continue_mode = ContinueMode::AutoContinue;
    let (g, kids) = group(&mut show, &[30.0, 30.0, 30.0], |g| {
        g.mode = GroupMode::Enter
    });
    let k0 = show.cue_index(kids[0]).unwrap();
    show.cues[k0].continue_mode = ContinueMode::AutoContinue;
    let ai = show.cue_index(a).unwrap();
    let chain: Vec<CueId> = show.go_chain(ai).map(|i| show.cues[i].id).collect();
    assert_eq!(chain, vec![a, g, kids[0], kids[1]]);
    let mut e = engine(1);
    e.playhead = Some(a);
    e.go(&show);
    assert_eq!(on(&e, &kids), vec![kids[0], kids[1]]);
    assert_eq!(e.playhead, Some(kids[2]));
}

#[test]
fn an_empty_enter_group_in_a_chain_says_the_chain_stops() {
    let mut show = Show::default();
    let a = wait_cue(&mut show, 30.0);
    show.cues[0].continue_mode = ContinueMode::AutoContinue;
    let (g, kids) = group(&mut show, &[30.0], |g| g.mode = GroupMode::Enter);
    let ki = show.cue_index(kids[0]).unwrap();
    show.cues[ki].armed = false;
    let after = wait_cue(&mut show, 30.0);
    let mut e = engine(1);
    e.set_log_tap(true);
    e.playhead = Some(a);
    e.go(&show);
    assert!(!playing(&e, g) && !playing(&e, after));
    let said: Vec<String> = e.take_log_tap().into_iter().map(|l| l.1).collect();
    assert!(
        said.iter().any(|m| m.contains("what led to it stops here")),
        "{said:?}"
    );
    // The playhead goes past it.
    assert_eq!(e.playhead, Some(after));
}

#[test]
fn a_mode_changed_from_enter_takes_the_playhead_to_the_group() {
    let mut show = Show::default();
    let (g, kids) = group(&mut show, &[30.0, 30.0], |g| g.mode = GroupMode::Enter);
    let mut e = engine(1);
    e.playhead = Some(kids[1]);
    e.keep_playheads_on_stops(&show);
    assert_eq!(e.playhead, Some(kids[1]));
    let gi = show.cue_index(g).unwrap();
    if let CueKind::Group(gc) = &mut show.cues[gi].kind {
        gc.mode = GroupMode::Playlist;
    }
    e.sync_lists(&show);
    assert_eq!(e.playhead, Some(g));
}

#[test]
fn the_draws_of_a_group_that_is_gone_are_let_go() {
    let mut show = Show::default();
    let (g, _) = group(&mut show, &[1.0, 1.0], |g| g.mode = GroupMode::Random);
    let mut e = engine(1);
    e.fire(&show, g);
    assert_eq!(e.draws().count(g), 1);
    e.sync_lists(&show);
    assert_eq!(e.draws().count(g), 1, "kept while the group is there");
    e.stop_all(0.0);
    let i = show.cue_index(g).unwrap();
    show.delete_many(&[show.cues[i].id]).unwrap();
    e.sync_lists(&show);
    assert!(e.draws().counts.is_empty());
}

#[test]
fn start_first_and_enter_takes_the_playhead_into_the_group() {
    let mut show = Show::default();
    let before = wait_cue(&mut show, 1.0);
    let (g, kids) = group(&mut show, &[5.0, 5.0, 5.0], |g| g.mode = GroupMode::Enter);
    // The second child auto-continues into the third.
    let i = show.cue_index(kids[1]).unwrap();
    show.cues[i].continue_mode = ContinueMode::AutoContinue;
    let after = wait_cue(&mut show, 1.0);
    let mut e = engine(1);
    e.playhead = Some(before);
    e.go(&show);
    assert_eq!(e.playhead, Some(g));
    // GO on the group: its first child, and the playhead goes in.
    assert_eq!(e.go_plan(&show), GoPlan::Cue(Some(g)));
    e.go(&show);
    assert_eq!(on(&e, &kids), vec![kids[0]]);
    assert!(playing(&e, g));
    assert_eq!(e.playhead, Some(kids[1]));
    assert_eq!(e.go_plan(&show), GoPlan::Cue(Some(kids[1])));
    // The next GO: the second child, which continues into the third; the
    // playhead goes past both, out of the group.
    e.go(&show);
    assert_eq!(on(&e, &kids), kids);
    assert_eq!(e.playhead, Some(after));
    e.go(&show);
    assert!(playing(&e, after));
    // The group's length is its first child's.
    assert_eq!(e.cue_duration(&show, show.cue(g).unwrap()), Some(Some(5.0)));
    // A child at the playhead that is disarmed is passed over.
    let j = show.cue_index(kids[1]).unwrap();
    show.cues[j].armed = false;
    e.stop_all(0.0);
    e.playhead = Some(kids[1]);
    e.go(&show);
    assert_eq!(on(&e, &kids), vec![kids[2]]);
    assert_eq!(e.playhead, Some(after));
}

#[test]
fn a_random_group_started_by_a_cue_in_a_playlist_plays_inside_it() {
    // Groups don't nest; a playlist's child can start a random group.
    let mut show = Show::default();
    let (r, picks) = group(&mut show, &[1.0, 1.0, 1.0], |g| g.mode = GroupMode::Random);
    let (p, _) = group(&mut show, &[], |g| g.mode = GroupMode::Playlist);
    let mut start = show.make_cue(CueType::Control, None, show.cues.len());
    if let CueKind::Control(c) = &mut start.kind {
        c.action = ControlAction::Start;
        c.target = Some(r);
    }
    start.parent = Some(p);
    let start_id = start.id;
    show.cues.push(start);
    let i = show.cue_index(start_id).unwrap();
    assert_eq!(show.cues[i].parent, Some(p));
    let mut e = engine(3);
    let next = e.group_next(&show, r).unwrap();
    e.fire(&show, p);
    e.tick(&show, 0.01);
    assert!(playing(&e, r));
    assert_eq!(on(&e, &picks), vec![next]);
}

#[test]
fn a_group_in_a_newer_newqs_mode_is_kept_and_never_played() {
    let mut show = Show::default();
    let (g, kids) = group(&mut show, &[1.0, 1.0], |g| g.mode = GroupMode::Playlist);
    let json = serde_json::to_string(&show).unwrap();
    let newer = json.replace(r#""mode":"Playlist""#, r#""mode":"Spiral""#);
    assert_ne!(json, newer);
    let back: Show = serde_json::from_str(&newer).unwrap();
    let CueKind::Group(gc) = &back.cue(g).unwrap().kind else {
        panic!("still a group: its children stay its own");
    };
    assert!(matches!(gc.mode, GroupMode::Other(_)));
    assert_eq!(back.children(g).len(), 2);
    // Written back as it was read.
    assert_eq!(serde_json::to_string(&back).unwrap(), newer);
    assert!(!back.cue(g).unwrap().kind.plays_here());
    // The new mode's own settings are kept too, and it counts as a cue that
    // can't play here (the follower's and the file's notes, QLab's isBroken).
    // (A field it doesn't know is written after the ones it does.)
    let with = newer.replace(r#""collapsed":false}"#, r#""collapsed":false,"turns":3}"#);
    assert_ne!(with, newer);
    let (read, unknown) = crate::net::play::read_show(&with).unwrap();
    assert_eq!(unknown, 1);
    assert_eq!(serde_json::to_string(&read).unwrap(), with);
    // Not played as another mode: not at all; a child on its own still is.
    let mut e = engine(1);
    e.set_log_tap(true);
    e.fire(&back, g);
    assert!(!e.is_active());
    assert_eq!(e.cue_duration(&back, back.cue(g).unwrap()), Some(Some(0.0)));
    e.fire(&back, kids[0]);
    assert!(playing(&e, kids[0]));
}

#[test]
fn old_groups_load_the_same_and_the_new_settings_are_written_only_when_set() {
    let old = r#"{"mode":"Playlist","collapsed":false}"#;
    let g: GroupCue = serde_json::from_str(old).unwrap();
    assert_eq!(g.mode, GroupMode::Playlist);
    assert!(!g.looping && !g.shuffle && !g.no_repeat);
    assert_eq!(serde_json::to_string(&g).unwrap(), old, "written as before");
    let g: GroupCue = serde_json::from_str(r#"{"collapsed":true}"#).unwrap();
    assert_eq!(g.mode, GroupMode::Timeline);
    let set = GroupCue {
        mode: GroupMode::Random,
        looping: true,
        shuffle: true,
        no_repeat: true,
        ..Default::default()
    };
    let text = serde_json::to_string(&set).unwrap();
    assert_eq!(
        text,
        r#"{"mode":"Random","collapsed":false,"loop":true,"shuffle":true,"no_repeat":true}"#
    );
    assert_eq!(serde_json::from_str::<GroupCue>(&text).unwrap(), set);
    // A Loop or Shuffle left from when it was a playlist does nothing in
    // another mode, nor on a slide show.
    assert!(!set.loops() && !set.shuffles());
}

#[test]
fn a_test_shows_draws_are_put_aside_with_the_playheads() {
    let mut show = Show::default();
    let (g, _) = group(&mut show, &[1.0, 1.0], |g| g.mode = GroupMode::Random);
    let mut e = engine(8);
    e.fire(&show, g);
    let before = e.draws().clone();
    let state = e.take_list_state();
    // Test Mode's show draws from a state of its own.
    for _ in 0..5 {
        e.stop_all(0.0);
        e.fire(&show, g);
    }
    assert_ne!(e.draws(), &before);
    e.stop_all(0.0);
    e.restore_list_state(state);
    assert_eq!(e.draws(), &before, "the show's draws are as they were");
}

#[test]
fn a_heartbeat_carries_the_draws_and_a_follower_takes_them() {
    let mut show = Show::default();
    let (g, _) = group(&mut show, &[1.0, 1.0, 1.0], |g| g.mode = GroupMode::Random);
    let mut primary = engine(1);
    // (Drawn alone: a primary's own fire is caught by its gate and done at
    // its shared time, as the World tests do it.)
    for _ in 0..3 {
        primary.fire(&show, g);
        primary.stop_all(0.0);
    }
    assert_eq!(primary.draws().count(g), 3);
    primary.net_set_mode(NetMode::Primary);
    let s = primary.net_state(10.0);
    let json = serde_json::to_string(&s).unwrap();
    let back: PlayState = serde_json::from_str(&json).unwrap();
    assert_eq!(back.draws.as_ref(), Some(primary.draws()));
    // An older NewQ's heartbeat has none; one that can't be read is none.
    let old = json.replace(r#","draws":"#, r#","old_draws":"#);
    assert_eq!(serde_json::from_str::<PlayState>(&old).unwrap().draws, None);
    let bad = json.replacen('{', r#"{"draws":{"seed":"x"},"#, 1);
    let bad = bad.replace(
        &format!(
            r#","draws":{}"#,
            serde_json::to_string(primary.draws()).unwrap()
        ),
        "",
    );
    assert_eq!(serde_json::from_str::<PlayState>(&bad).unwrap().draws, None);
    // A follower takes them at its first heartbeat: its next pick is the primary's.
    let mut f = engine(2);
    f.net_set_mode(NetMode::Follower);
    let mut doubts = NetCorrection::default();
    f.net_correct(&show, &back, 10.0, &mut doubts);
    assert_eq!(f.draws(), primary.draws());
    assert_eq!(f.group_next(&show, g), primary.group_next(&show, g));
    // After that, a difference must be seen twice with the same state there
    // (a draw done here a moment before the primary's heartbeat said so
    // isn't undone).
    f.draws.counts.insert(g, 1);
    f.net_correct(&show, &back, 10.25, &mut doubts);
    assert_eq!(f.draws().count(g), 1, "seen once");
    f.net_correct(&show, &back, 10.5, &mut doubts);
    assert_eq!(f.draws(), primary.draws(), "seen twice: taken");
    // With the same seed a group drawn further here is never stepped back
    // (a draw the primary's heartbeat hasn't said yet), nor is it a doubt.
    f.draws.counts.insert(g, 50);
    for t in [11.0, 11.25, 11.5] {
        f.net_correct(&show, &back, t, &mut doubts);
    }
    assert_eq!(f.draws().count(g), 50);
    assert!(doubts.is_empty());
    // Still ahead of a primary that hasn't moved: a draw it never made. Its
    // counts are taken back.
    f.net_correct(&show, &back, 11.75, &mut doubts);
    assert_eq!(f.draws().count(g), primary.draws().count(g));
    // Behind with the same seed: the primary's count (per group, the most).
    f.draws.counts.insert(g, 1);
    let other = CueId(999);
    f.draws.counts.insert(other, 7);
    for t in [12.0, 12.25] {
        f.net_correct(&show, &back, t, &mut doubts);
    }
    assert_eq!(f.draws().count(g), primary.draws().count(g));
    assert_eq!(f.draws().count(other), 7, "a group only it has is kept");
}

/// How many times each of `ids` was started while GO was pressed `gos` times
/// (each GO a second apart, ticking between), and the playhead at the end.
fn go_through(show: &Show, e: &mut Engine, gos: usize, ids: &[CueId]) -> Vec<usize> {
    let mut starts = vec![0; ids.len()];
    let mut was: Vec<bool> = ids.iter().map(|i| playing(e, *i)).collect();
    let mut note = |e: &Engine, starts: &mut Vec<usize>| {
        for (n, id) in ids.iter().enumerate() {
            let now = e.active.iter().any(|a| a.cue_id == *id);
            if now && !was[n] {
                starts[n] += 1;
            }
            was[n] = now;
        }
    };
    for _ in 0..gos {
        e.go(show);
        note(e, &mut starts);
        for _ in 0..10 {
            e.tick(show, 0.1);
            note(e, &mut starts);
        }
    }
    starts
}

#[test]
fn a_continue_chain_that_leaves_an_enter_group_takes_the_playhead_past_it() {
    // G (enter) [A auto-continue, B auto-continue], H, I: GO on G plays A, B
    // and H; the playhead goes to I, and H is never started twice.
    let mut show = Show::default();
    let (g, kids) = group(&mut show, &[30.0, 30.0], |g| g.mode = GroupMode::Enter);
    for k in &kids {
        let i = show.cue_index(*k).unwrap();
        show.cues[i].continue_mode = ContinueMode::AutoContinue;
    }
    let h = wait_cue(&mut show, 30.0);
    let i = wait_cue(&mut show, 30.0);
    let mut e = engine(1);
    e.playhead = Some(g);
    let starts = go_through(&show, &mut e, 1, &[kids[0], kids[1], h, i]);
    assert_eq!(starts, vec![1, 1, 1, 0]);
    assert_eq!(e.playhead, Some(i), "past what is already playing");
    let starts = go_through(&show, &mut e, 1, &[kids[0], kids[1], h, i]);
    assert_eq!(starts, vec![0, 0, 0, 1]);

    // A single child that auto-continues: out to H.
    let mut show = Show::default();
    let (g, kids) = group(&mut show, &[30.0], |g| g.mode = GroupMode::Enter);
    let ki = show.cue_index(kids[0]).unwrap();
    show.cues[ki].continue_mode = ContinueMode::AutoContinue;
    let h = wait_cue(&mut show, 30.0);
    let i = wait_cue(&mut show, 30.0);
    let mut e = engine(1);
    e.playhead = Some(g);
    let starts = go_through(&show, &mut e, 1, &[kids[0], h, i]);
    assert_eq!(starts, vec![1, 1, 0]);
    assert_eq!(e.playhead, Some(i));
}

#[test]
fn an_enter_groups_own_continue_is_not_followed() {
    // G (enter, auto-continue) [A, B], H: GO through all of it, H starts once.
    let mut show = Show::default();
    let (g, kids) = group(&mut show, &[30.0, 30.0], |g| g.mode = GroupMode::Enter);
    let gi = show.cue_index(g).unwrap();
    show.cues[gi].continue_mode = ContinueMode::AutoContinue;
    let h = wait_cue(&mut show, 30.0);
    let mut e = engine(1);
    e.playhead = Some(g);
    let starts = go_through(&show, &mut e, 3, &[kids[0], kids[1], h]);
    assert_eq!(starts, vec![1, 1, 1]);
    assert_eq!(e.playhead, None);
    // Auto-follow neither: nothing starts H when the group ends.
    show.cues[gi].continue_mode = ContinueMode::AutoFollow;
    let mut e = engine(1);
    e.playhead = Some(g);
    e.go(&show);
    for _ in 0..400 {
        e.tick(&show, 0.1);
    }
    assert!(!playing(&e, h), "the group's auto-follow isn't followed");
    // It is kept in the file as it was.
    let text = serde_json::to_string(&show.cues[gi]).unwrap();
    assert!(text.contains("AutoFollow"));
}
