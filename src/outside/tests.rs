//! Values from outside on a cue that plays (a text, drawn on a thread: no
//! media needed), with the engine ticked by a clock the test owns.

use super::*;
use crate::engine::ActiveKind;
use crate::history::{History, SETTLE};
use crate::remote::fixtures;
use crate::show::{CueType, MidiFader};
use std::time::{Duration, Instant};

/// A show with one text cue numbered "1", playing (its picture drawn).
fn playing() -> (Show, Engine, CueId) {
    let mut show = Show::default();
    let mut c = fixtures::text(&mut show, 60.0);
    c.number = "1".into();
    let id = c.id;
    show.cues.push(c);
    let mut e = fixtures::engine(&show);
    e.fire(&show, id);
    let t0 = Instant::now();
    while !e.active.iter().any(|a| a.cue_id == id && a.started) {
        assert!(
            t0.elapsed() < Duration::from_secs(10),
            "the text was never drawn"
        );
        std::thread::sleep(Duration::from_millis(1));
        e.tick(&show, 0.0);
    }
    (show, e, id)
}

fn opacity(e: &Engine, id: CueId) -> f32 {
    e.active
        .iter()
        .find(|a| a.cue_id == id)
        .unwrap()
        .opacity
        .value
}

fn x(e: &Engine, id: CueId) -> f32 {
    match &e.active.iter().find(|a| a.cue_id == id).unwrap().kind {
        ActiveKind::Image(i) => i.transform.x,
        _ => panic!("a text plays as a picture"),
    }
}

/// Tick in steps of 10 ms, `n` times, noting `read` after each.
fn ticks(show: &Show, e: &mut Engine, n: usize, read: impl Fn(&Engine) -> f32) -> Vec<f32> {
    (0..n)
        .map(|_| {
            e.tick(show, 0.01);
            read(e)
        })
        .collect()
}

#[test]
fn a_set_changes_the_cue_and_the_playing_cue_glides_there_without_a_jump() {
    let (mut show, mut e, id) = playing();
    assert_eq!(opacity(&e, id), 1.0);
    let done = set(
        &mut show,
        &mut e,
        id,
        ValueTarget::Opacity,
        0.2,
        false,
        true,
    )
    .unwrap();
    assert_eq!(
        done,
        Done {
            value: 0.2,
            live: 1,
            stored: true
        }
    );
    assert_eq!(show.cue(id).unwrap().kind.media().unwrap().opacity, 0.2);
    let seen = ticks(&show, &mut e, 20, |e| opacity(e, id));
    // Four or five ticks of 10 ms in 50 ms: no step more than a third of the way.
    let mut last = 1.0;
    for v in &seen {
        assert!(
            last - v <= 0.8 / 3.0 + 1e-4,
            "jumped from {last} to {v}: {seen:?}"
        );
        assert!(*v <= last + 1e-6, "went back: {seen:?}");
        last = *v;
    }
    assert!(seen[0] > 0.2, "not there at once: {seen:?}");
    assert!((seen[19] - 0.2).abs() < 1e-5, "{seen:?}");
}

#[test]
fn in_show_mode_the_cue_is_left_alone_and_the_playing_cue_holds_the_value() {
    let (mut show, mut e, id) = playing();
    let before = serde_json::to_string(&show).unwrap();
    let done = set(
        &mut show,
        &mut e,
        id,
        ValueTarget::Opacity,
        0.3,
        false,
        false,
    )
    .unwrap();
    assert!(!done.stored && done.live == 1);
    assert_eq!(
        serde_json::to_string(&show).unwrap(),
        before,
        "the stored cue isn't changed in Show mode"
    );
    let seen = ticks(&show, &mut e, 300, |e| opacity(e, id));
    assert!(seen[0] > 0.3);
    assert!(
        seen[10..].iter().all(|v| (v - 0.3).abs() < 1e-5),
        "holds: {seen:?}"
    );
    // A relative change starts from the value held, not the stored one.
    let done = set(
        &mut show,
        &mut e,
        id,
        ValueTarget::Opacity,
        0.1,
        true,
        false,
    )
    .unwrap();
    assert!((done.value - 0.4).abs() < 1e-6);
}

#[test]
fn position_glides_too_and_a_relative_change_adds_to_the_cue() {
    let (mut show, mut e, id) = playing();
    set(&mut show, &mut e, id, ValueTarget::X, 0.25, false, true).unwrap();
    let seen = ticks(&show, &mut e, 10, |e| x(e, id));
    assert!(seen[0] > 0.0 && seen[0] < 0.25, "{seen:?}");
    assert!((seen[9] - 0.25).abs() < 1e-5);
    let done = set(&mut show, &mut e, id, ValueTarget::X, -0.05, true, true).unwrap();
    assert!((done.value - 0.2).abs() < 1e-6);
    // Scale sets both axes.
    set(&mut show, &mut e, id, ValueTarget::Scale, 0.5, false, true).unwrap();
    let m = show.cue(id).unwrap().kind.media().unwrap();
    assert_eq!((m.transform.scale_x, m.transform.scale_y), (0.5, 0.5));
}

#[test]
fn a_level_set_glides_the_playing_level() {
    // The tick treats a level from outside as it does an opacity; a text has
    // a level the engine keeps like any cue's, so it shows the glide.
    let (show, mut e, id) = playing();
    assert_eq!(e.set_from_outside(id, ValueTarget::Level, -30.0, true), 1);
    let level = |e: &Engine| {
        e.active
            .iter()
            .find(|a| a.cue_id == id)
            .unwrap()
            .volume
            .value
    };
    let seen = ticks(&show, &mut e, 50, level);
    assert!(seen[0] < 0.0 && seen[0] > -30.0, "{seen:?}");
    assert!(
        seen.windows(2).all(|w| w[0] - w[1] <= 10.0 + 1e-3),
        "{seen:?}"
    );
    assert!(
        seen[10..].iter().all(|v| (v + 30.0).abs() < 1e-4),
        "{seen:?}"
    );
}

#[test]
fn values_are_kept_in_their_limits_and_a_kind_that_has_none_says_so() {
    let (mut show, mut e, id) = playing();
    let done = set(
        &mut show,
        &mut e,
        id,
        ValueTarget::Opacity,
        7.0,
        false,
        true,
    )
    .unwrap();
    assert_eq!(done.value, 1.0);
    assert!(
        set(
            &mut show,
            &mut e,
            id,
            ValueTarget::Opacity,
            f32::NAN,
            false,
            true
        )
        .is_err()
    );
    let err = set(&mut show, &mut e, id, ValueTarget::Level, -6.0, false, true).unwrap_err();
    assert!(err.contains("picture"), "{err}");
    let sound = show.make_cue(CueType::Audio, None, show.cues.len());
    let sid = sound.id;
    show.cues.push(sound);
    let err = set(
        &mut show,
        &mut e,
        sid,
        ValueTarget::Opacity,
        0.5,
        false,
        true,
    )
    .unwrap_err();
    assert!(err.contains("sound"), "{err}");
    // A sound that isn't playing still has its level changed, for its next GO.
    let done = set(
        &mut show,
        &mut e,
        sid,
        ValueTarget::Level,
        -6.0,
        false,
        true,
    )
    .unwrap();
    assert_eq!(
        done,
        Done {
            value: -6.0,
            live: 0,
            stored: true
        }
    );
}

#[test]
fn a_burst_of_moves_is_one_step_to_undo() {
    let (mut show, mut e, id) = playing();
    let mut h = History::default();
    let json = |s: &Show| serde_json::to_string(s).unwrap();
    h.observe(&json(&show), 0.0);
    // A fader moved for half a second, read 50 times a second.
    for i in 0..25 {
        let v = 1.0 - i as f32 / 25.0;
        set(&mut show, &mut e, id, ValueTarget::Opacity, v, false, true).unwrap();
        h.observe(&json(&show), 1.0 + f64::from(i) * 0.02);
    }
    h.observe(&json(&show), 1.5 + SETTLE + 0.1);
    let first = h.undo().expect("a step to undo");
    let back: Show = serde_json::from_str(&first).unwrap();
    assert_eq!(back.cue(id).unwrap().kind.media().unwrap().opacity, 1.0);
    assert!(h.undo().is_none(), "one step for the whole burst");
}

#[test]
fn a_midi_fader_moves_its_cue_and_learns_its_control() {
    let (mut show, mut e, id) = playing();
    let mut f = MidiFader::new(ValueTarget::Opacity);
    f.cue = "1".into();
    show.remote.midi_faders.push(f);
    assert_eq!(
        learn(&mut show, 0, 2, 7).as_deref(),
        Some("MIDI fader 1 learnt: CC 7 on channel 3")
    );
    // Another controller, or another channel, moves nothing.
    assert!(midi_cc(&mut show, &mut e, 2, 8, 0, true).is_empty());
    assert!(midi_cc(&mut show, &mut e, 1, 7, 0, true).is_empty());
    assert_eq!(show.cue(id).unwrap().kind.media().unwrap().opacity, 1.0);
    assert!(midi_cc(&mut show, &mut e, 2, 7, 0, true).is_empty());
    assert_eq!(show.cue(id).unwrap().kind.media().unwrap().opacity, 0.0);
    show.remote.midi_faders[0].cue = "9".into();
    let said = midi_cc(&mut show, &mut e, 2, 7, 127, true);
    assert!(said[0].contains("no cue numbered 9"), "{said:?}");
    assert_eq!(learn(&mut show, 5, 0, 0), None);
}
