//! Content variants in the engine: a cue plays the file of the choice in
//! use when it starts and keeps it to its end, a "Set variant" control cue
//! switches before what it continues into starts, a switch by hand is a
//! command on a primary and nothing on a follower, and the show follows.
//! Pictures are real (FFmpeg reads two stills); time is the test's ticks.

use super::*;
use crate::net::play::Command;
use crate::show::{ControlCue, CueVariants, VariantPick};

/// A show with "Language" (English, French) and a still following it: its
/// own picture red, French's blue. None (skipped) without FFmpeg.
fn still_show() -> Option<(Engine, Show, CueId, u32, [u32; 2])> {
    let (ff, red) = crate::media::test_media("color_red.png")?;
    let dir = std::env::temp_dir().join(format!("newq_variant_stills_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let blue = dir.join("blue.png");
    image::RgbaImage::from_pixel(64, 36, image::Rgba([0, 0, 255, 255]))
        .save(&blue)
        .unwrap();
    let mut e = Engine::for_tests();
    e.ff = Some(ff);
    let mut show = Show::default();
    let set = show.add_variant_set();
    let s = show.variant_set_mut(set).unwrap();
    s.name = "Language".into();
    let [en, fr] = [0, 1].map(|i| s.choices[i].id);
    let mut c = show.make_cue(CueType::Image, Some(red), 0);
    let m = c.kind.media_mut().unwrap();
    m.transition = Transition::Cut;
    let mut v = CueVariants::following(set);
    v.files.insert(fr, blue);
    c.variants = Some(v);
    let id = c.id;
    show.cues.push(c);
    Some((e, show, id, set, [en, fr]))
}

/// Which still each picture up on the first display is, by its instance:
/// French's blue one is 64 × 36 (its frame's bytes as FFmpeg hands them
/// over, 4:2:0 or with alpha), the red one isn't.
fn colours(e: &Engine, show: &Show) -> Vec<(u64, [u8; 3])> {
    let out = show.outputs[0].id;
    let small = [64 * 36 * 3 / 2, 64 * 36 * 4];
    e.layers(out)
        .iter()
        .filter_map(|l| {
            let len = match &l.source {
                LayerSource::Video(v) => v.current()?.data.len(),
                LayerSource::Image(img, _) => img.data.len(),
                _ => return None,
            };
            Some((l.instance, if small.contains(&len) { BLUE } else { RED }))
        })
        .collect()
}

/// Tick in real time (the stills are read on threads) until `cond` holds.
fn run_until(e: &mut Engine, show: &Show, what: &str, mut cond: impl FnMut(&Engine) -> bool) {
    let t0 = Instant::now();
    while !cond(e) {
        assert!(t0.elapsed() < Duration::from_secs(10), "timed out: {what}");
        std::thread::sleep(Duration::from_millis(5));
        e.tick(show, 0.005);
    }
}

const RED: [u8; 3] = [255, 0, 0];
const BLUE: [u8; 3] = [0, 0, 255];

#[test]
fn a_cue_plays_the_choice_in_use_and_keeps_it_when_the_choice_changes() {
    let Some((mut e, mut show, id, set, [en, fr])) = still_show() else {
        return;
    };
    show.own_layers = true;
    e.fire(&show, id);
    run_until(&mut e, &show, "the red still", |e| {
        colours(e, &show).iter().any(|(_, c)| *c == RED)
    });
    let first = e.active.iter().find(|a| a.cue_id == id).unwrap();
    assert_eq!(first.choice, Some(en));
    let first = first.instance;
    // French chosen while it plays (alone: at once): it keeps its picture.
    e.choose(&show, set, fr);
    assert_eq!(e.take_show_edits(), vec![ShowEdit::Choose(set, fr)]);
    for _ in 0..20 {
        e.tick(&show, 0.005);
    }
    assert!(
        colours(&e, &show).contains(&(first, RED)),
        "the playing cue kept its picture: {:?}",
        colours(&e, &show)
    );
    // Fired again: French's file, even before the show has taken the switch.
    assert_eq!(show.active_choice(set), Some(en));
    e.fire(&show, id);
    run_until(&mut e, &show, "the blue still", |e| {
        colours(e, &show).iter().any(|(_, c)| *c == BLUE)
    });
    let second = e
        .active
        .iter()
        .find(|a| a.instance != first && a.cue_id == id);
    assert_eq!(second.map(|a| a.choice), Some(Some(fr)));
    // The show takes the switch; the engine and the show agree from then.
    assert!(ShowEdit::Choose(set, fr).apply(&mut show));
    e.follow_show_choices(&show);
    assert!(e.net_take().is_empty());
    assert!(e.take_show_edits().is_empty(), "no switch asked twice");
    assert_eq!(e.choice_in(&show, set), Some(fr));
}

#[test]
fn a_set_variant_cue_switches_before_what_it_continues_into_starts() {
    let Some((mut e, mut show, id, set, [_, fr])) = still_show() else {
        return;
    };
    let mut ctl = show.make_cue(CueType::Control, None, 0);
    ctl.kind = CueKind::Control(ControlCue {
        action: ControlAction::SetVariant,
        variant: Some(VariantPick::new(set, fr)),
        ..Default::default()
    });
    ctl.continue_mode = ContinueMode::AutoContinue;
    let ctl_id = ctl.id;
    // The control cue first, the still after it.
    show.cues.insert(0, ctl);
    e.fire(&show, ctl_id);
    run_until(&mut e, &show, "the still", |e| {
        e.active.iter().any(|a| a.cue_id == id)
    });
    let a = e.active.iter().find(|a| a.cue_id == id).unwrap();
    assert_eq!(a.choice, Some(fr), "the new choice, in the same GO");
    run_until(&mut e, &show, "the blue still", |e| {
        colours(e, &show).iter().any(|(_, c)| *c == BLUE)
    });
    assert_eq!(e.take_show_edits(), vec![ShowEdit::Choose(set, fr)]);
}

#[test]
fn a_set_variant_cue_with_nothing_to_set_says_so_and_changes_nothing() {
    let mut e = Engine::for_tests();
    let mut show = Show::default();
    let set = show.add_variant_set();
    let mut ctl = show.make_cue(CueType::Control, None, 0);
    ctl.kind = CueKind::Control(ControlCue {
        action: ControlAction::SetVariant,
        variant: Some(VariantPick::new(set, 999)),
        ..Default::default()
    });
    let id = ctl.id;
    show.cues.push(ctl);
    e.fire(&show, id);
    e.tick(&show, 0.01);
    assert!(e.take_show_edits().is_empty());
    assert!(
        e.messages.iter().any(|m| m.1.contains("no variant choice")),
        "{:?}",
        e.messages
    );
    assert_eq!(e.choice_in(&show, set), show.active_choice(set));
}

#[test]
fn a_switch_by_hand_is_a_command_on_a_primary_and_nothing_on_a_follower() {
    let mut show = Show::default();
    let set = show.add_variant_set();
    let [en, fr] = [0, 1].map(|i| show.variants[0].choices[i].id);
    let mut p = Engine::for_tests();
    p.net_set_mode(NetMode::Primary);
    p.follow_show_choices(&show);
    // French by hand: a command; the engine (and the show, which takes it
    // when it is done) stays on English until the command's time, as the
    // followers do.
    p.choose(&show, set, fr);
    assert_eq!(p.choice_in(&show, set), Some(en), "not until its time");
    let cmds = p.net_take();
    assert_eq!(cmds, vec![Command::Choose { set, choice: fr }]);
    assert!(p.take_show_edits().is_empty());
    // A show's copy saying French (an older one, a hand edit) switches nothing.
    let mut copy = show.clone();
    copy.choose(set, fr);
    p.follow_show_choices(&copy);
    assert!(p.net_take().is_empty());
    assert_eq!(p.choice_in(&copy, set), Some(en));
    p.tick_shared(&show, 1.0);
    p.net_apply(&show, &cmds[0], 0.0);
    assert_eq!(
        p.choice_in(&show, set),
        Some(fr),
        "the command is what plays"
    );
    assert_eq!(p.take_show_edits(), vec![ShowEdit::Choose(set, fr)]);
    // A follower switches only when the primary's command comes, never by
    // its copy of the show changing.
    let mut f = Engine::for_tests();
    f.net_set_mode(NetMode::Follower);
    f.follow_show_choices(&show);
    f.choose(&show, set, fr);
    f.follow_show_choices(&copy);
    assert_eq!(f.choice_in(&copy, set), Some(en));
    assert!(f.take_show_edits().is_empty());
    f.tick_shared(&show, 1.0);
    f.net_apply(&show, &Command::Choose { set, choice: fr }, 0.0);
    assert_eq!(f.choice_in(&show, set), Some(fr));
    assert_eq!(f.take_show_edits(), vec![ShowEdit::Choose(set, fr)]);
    // A choice not the show's is never switched to.
    f.net_apply(&show, &Command::Choose { set, choice: 999 }, 0.0);
    assert_eq!(f.choice_in(&show, set), Some(fr));
}

/// Review item 1: a heartbeat the primary stamped before a switch made here
/// (a Set variant cue's pre-wait ending between two heartbeats) is older
/// news: it doesn't switch back.
#[test]
fn a_heartbeat_older_than_a_switch_made_here_leaves_it() {
    let mut show = Show::default();
    let set = show.add_variant_set();
    let [en, fr] = [0, 1].map(|i| show.variants[0].choices[i].id);
    let mut f = Engine::for_tests();
    f.net_set_mode(NetMode::Follower);
    f.follow_show_choices(&show);
    f.tick_shared(&show, 10.0);
    f.set_choice(&show, set, fr);
    // Stamped 2 ms before the switch: passed by.
    f.take_choices(&show, &[(set, en)], 9.998);
    assert_eq!(f.choice_in(&show, set), Some(fr));
    // Stamped after it: the primary's word.
    f.take_choices(&show, &[(set, en)], 10.1);
    assert_eq!(f.choice_in(&show, set), Some(en));
}

/// Review item 2: a playing clip's length is its own file's, whatever is
/// chosen meanwhile (what `timeline_carry` reads through `timeline_clip`).
#[test]
fn a_clip_resolved_for_its_instance_keeps_its_length_through_a_switch() {
    let Some((ff, own)) = crate::media::test_media("testsrc_10s.mp4") else {
        return;
    };
    let other = own.with_file_name("smpte_8s.mp4");
    let mut e = Engine::for_tests();
    e.ff = Some(ff);
    let mut show = Show::default();
    let set = show.add_variant_set();
    let [en, fr] = [0, 1].map(|i| show.variants[0].choices[i].id);
    let g = show.make_cue(CueType::Group, None, 0);
    let gid = g.id;
    show.cues.push(g);
    let mut c = show.make_cue(CueType::Video, Some(own.clone()), 1);
    c.parent = Some(gid);
    let mut v = CueVariants::following(set);
    v.files.insert(fr, other.clone());
    c.variants = Some(v);
    let id = c.id;
    show.cues.push(c);
    let t0 = Instant::now();
    while !matches!(e.probe_state(&own), ProbeState::Ready(_))
        || !matches!(e.probe_state(&other), ProbeState::Ready(_))
    {
        assert!(t0.elapsed() < Duration::from_secs(10), "probes");
        std::thread::sleep(Duration::from_millis(5));
    }
    e.follow_show_choices(&show);
    // English's instance, as `played_by` gives it to the carry.
    let playing = show.cue(id).unwrap().played(Some(en)).into_owned();
    let before = e.timeline_clip(&show, &playing, 0.0).ends_at;
    assert!(before.is_some_and(|t| (t - 10.0).abs() < 0.2), "{before:?}");
    e.choose(&show, set, fr);
    assert_eq!(e.timeline_clip(&show, &playing, 0.0).ends_at, before);
    // A clip started now is French's (8 s).
    let now = e.played(&show, show.cue(id).unwrap()).into_owned();
    let after = e.timeline_clip(&show, &now, 0.0).ends_at;
    assert!(after.is_some_and(|t| (t - 8.0).abs() < 0.2), "{after:?}");
}

/// Review item 7: a follower given another show (sets of other names
/// under the same ids) takes that show's choices, not the old one's.
#[test]
fn another_shows_sets_are_taken_with_their_own_choices() {
    let mut a = Show::default();
    let set = a.add_variant_set();
    let [_, a_second] = [0, 1].map(|i| a.variants[0].choices[i].id);
    let mut f = Engine::for_tests();
    f.net_set_mode(NetMode::Follower);
    f.take_show_variants(&a);
    f.follow_show_choices(&a);
    f.tick_shared(&a, 1.0);
    f.net_apply(
        &a,
        &Command::Choose {
            set,
            choice: a_second,
        },
        0.0,
    );
    // The same show edited (its choice written in): kept.
    let mut edited = a.clone();
    edited.choose(set, a_second);
    edited.name = "edited".into();
    f.take_show_variants(&edited);
    f.follow_show_choices(&edited);
    assert_eq!(f.choice_in(&edited, set), Some(a_second));
    // Renamed only: kept (a rename on the primary switches nothing back).
    // (Its copy still says the first: what the engine plays stands.)
    let mut renamed = a.clone();
    renamed.variants[0].name = "Lingua".into();
    f.take_show_variants(&renamed);
    f.follow_show_choices(&renamed);
    assert_eq!(f.choice_in(&renamed, set), Some(a_second));
    // Another show: the same set id, its choices numbered otherwise.
    let b = another_show();
    assert_eq!(b.variants[0].id, set);
    assert!(b.variants[0].choice(a_second).is_some());
    f.take_show_variants(&b);
    f.follow_show_choices(&b);
    assert_eq!(f.choice_in(&b, set), b.active_choice(set));
    assert_ne!(f.choice_in(&b, set), Some(a_second));
}

#[test]
fn a_new_show_plays_its_own_choices() {
    let mut show = Show::default();
    let set = show.add_variant_set();
    let fr = show.variants[0].choices[1].id;
    let mut e = Engine::for_tests();
    e.choose(&show, set, fr);
    assert_eq!(e.choice_in(&show, set), Some(fr));
    e.show_opened();
    assert_eq!(e.choice_in(&show, set), show.active_choice(set));
}

#[test]
fn an_older_newqs_command_set_reads_a_switch_as_unknown() {
    // What this NewQ sends; a NewQ that doesn't know it reads `Unknown` (the
    // session stays up). Here: written and read back as itself.
    let c = Command::Choose { set: 3, choice: 5 };
    let text = serde_json::to_string(&c).unwrap();
    assert_eq!(serde_json::from_str::<Command>(&text).unwrap(), c);
    let later = r#"{"do":"choose_twice","set":1}"#;
    assert_eq!(
        serde_json::from_str::<Command>(later).unwrap(),
        Command::Unknown
    );
}

#[test]
fn a_follower_takes_the_primarys_choices_from_its_heartbeat() {
    let mut show = Show::default();
    let set = show.add_variant_set();
    let [en, fr] = [0, 1].map(|i| show.variants[0].choices[i].id);
    let mut p = Engine::for_tests();
    p.follow_show_choices(&show);
    p.choose(&show, set, fr);
    let beat = p.net_state(0.0);
    assert_eq!(beat.choices, vec![(set, fr)]);
    // Sent and read back; a heartbeat without them (an older NewQ's) has none.
    let text = serde_json::to_string(&beat).unwrap();
    let back: crate::net::play::PlayState = serde_json::from_str(&text).unwrap();
    assert_eq!(back.choices, vec![(set, fr)]);
    let plain = serde_json::to_string(&Engine::for_tests().net_state(0.0)).unwrap();
    assert!(!plain.contains("choices"), "{plain}");
    // A follower that had English (another show's switch, a lost command)
    // plays French once it takes the heartbeat; a choice the show lacks is
    // passed by.
    let mut f = Engine::for_tests();
    f.net_set_mode(NetMode::Follower);
    f.follow_show_choices(&show);
    assert_eq!(f.choice_in(&show, set), Some(en));
    f.take_choices(&show, &[(set, fr), (set + 100, 1)], 0.0);
    assert_eq!(f.choice_in(&show, set), Some(fr));
}

/// Another show whose set has the same id and whose choices include id 3
/// (French in the first), with choice 6 in use: numbered otherwise.
fn another_show() -> Show {
    let mut b = Show::default();
    let set = b.add_variant_set();
    for _ in 0..3 {
        b.add_variant_choice(set);
    }
    for gone in [2, 4, 5] {
        assert!(b.remove_variant_choice(set, gone));
    }
    assert!(b.choose(set, 6));
    b.variants[0].name = "Session".into();
    b
}

/// Review 2, item 2: the shared times of switches made here move with the
/// clock (`net_shift_shared`), and go when it is let go.
#[test]
fn switch_times_move_with_the_shared_clock() {
    let mut show = Show::default();
    let set = show.add_variant_set();
    let [en, fr] = [0, 1].map(|i| show.variants[0].choices[i].id);
    let mut f = Engine::for_tests();
    f.net_set_mode(NetMode::Follower);
    f.follow_show_choices(&show);
    f.tick_shared(&show, 1000.0);
    f.set_choice(&show, set, fr);
    f.net_shift_shared(-990.0);
    // The switch was at 10 now: a heartbeat stamped at 11 is newer.
    f.take_choices(&show, &[(set, en)], 11.0);
    assert_eq!(f.choice_in(&show, set), Some(en));
    // Let go of the clock: no switch time is kept.
    f.tick_shared(&show, 20.0);
    f.set_choice(&show, set, fr);
    f.net_leave_shared();
    f.take_choices(&show, &[(set, en)], 0.0);
    assert_eq!(f.choice_in(&show, set), Some(en));
}

/// Review 2: the ids numbered afresh past the last (the set found by its new
/// id), and the engine's choices taken afresh with them.
#[test]
fn numbered_afresh_the_set_is_found_and_the_engine_follows() {
    let mut show = Show::default();
    let first = show.add_variant_set();
    let set = show.add_variant_set();
    show.remove_variant_set(first);
    let fr = show.variants[0].choices[1].id;
    assert!(show.choose(set, fr));
    let mut e = Engine::for_tests();
    e.follow_show_choices(&show);
    assert_eq!(e.choice_in(&show, set), Some(fr));
    show.variant_high = Some(u32::MAX);
    let added = show.add_variant_set_choice_for_test(set);
    let s = &show.variants[0];
    assert_ne!(s.id, set, "numbered afresh");
    assert_eq!(s.choices.len(), 3, "added to its set: {added:?}");
    e.follow_show_choices(&show);
    assert_eq!(e.choice_in(&show, s.id), show.active_choice(s.id));
    assert_eq!(s.choice_name(e.choice_in(&show, s.id).unwrap()), "Choice B");
}
