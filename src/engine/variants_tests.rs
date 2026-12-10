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
}

#[test]
fn a_set_variant_cue_switches_before_what_it_continues_into_starts() {
    let Some((mut e, mut show, id, set, [_, fr])) = still_show() else {
        return;
    };
    let mut ctl = show.make_cue(CueType::Control, None, 0);
    ctl.kind = CueKind::Control(ControlCue {
        action: ControlAction::SetVariant,
        variant: Some(VariantPick { set, choice: fr }),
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
        variant: Some(VariantPick { set, choice: 999 }),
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
    // The show as opened, seen; then French chosen in the top bar (the show
    // changes at once): the engine plays English until the command's time,
    // as the followers do.
    p.follow_show_choices(&show);
    assert!(p.net_take().is_empty());
    show.choose(set, fr);
    p.follow_show_choices(&show);
    assert_eq!(p.choice_in(&show, set), Some(en), "not until its time");
    let cmds = p.net_take();
    assert_eq!(cmds, vec![Command::Choose { set, choice: fr }]);
    // Asked once: asked again, nothing more.
    p.follow_show_choices(&show);
    p.choose(&show, set, fr);
    assert_eq!(
        p.net_take(),
        vec![Command::Choose { set, choice: fr }],
        "by hand"
    );
    p.follow_show_choices(&show);
    assert!(p.net_take().is_empty());
    assert_eq!(p.choice_in(&show, set), Some(en));
    show.choose(set, en);
    p.tick_shared(&show, 1.0);
    p.net_apply(&show, &cmds[0], 0.0);
    assert_eq!(
        p.choice_in(&show, set),
        Some(fr),
        "the command is what plays"
    );
    // The show back to English (an undo): asked again, for everyone.
    p.follow_show_choices(&show);
    assert_eq!(p.net_take(), vec![Command::Choose { set, choice: en }]);
    // A follower switches only when the primary's command comes, never by
    // its copy of the show changing.
    let mut f = Engine::for_tests();
    f.net_set_mode(NetMode::Follower);
    f.follow_show_choices(&show);
    f.choose(&show, set, fr);
    let mut copy = show.clone();
    copy.choose(set, fr);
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
    f.take_choices(&show, &[(set, fr), (set + 100, 1)]);
    assert_eq!(f.choice_in(&show, set), Some(fr));
}
