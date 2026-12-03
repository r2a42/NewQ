//! Sound placed in the room as the show plays: a fade cue moving a cue's
//! place, on the test's sound card and on the test's clock
//! (`Engine::tick`'s `dt`, a timeline's clock, the heartbeat's time).

use super::super::*;
use crate::media::audio::AudioOut;

/// A show with two speakers on the card's two channels, 6 m apart, a bus
/// placed in the room, a tone on it at the left speaker, and a fade cue
/// that moves it to the right one over `secs` (linear).
fn room(secs: f64) -> Option<(Show, Ffmpeg, CueId, CueId, BusId)> {
    let (ff, tone) = crate::media::test_media("tone_5s.wav")?;
    let mut show = Show::default();
    show.add_audio_output();
    show.audio_outputs[0].speakers = vec![
        Speaker {
            channel: 0,
            at: [-3.0, 2.0, 0.0],
            name: "L".into(),
        },
        Speaker {
            channel: 1,
            at: [3.0, 2.0, 0.0],
            name: "R".into(),
        },
    ];
    let bus = show.add_bus();
    show.bus_mut(bus).unwrap().placed = Some(Placed::default());
    let mut c = show.make_cue(CueType::Audio, Some(tone), 0);
    let sound = c.id;
    if let Some(m) = c.kind.media_mut() {
        m.audio_bus = Some(bus);
        m.place = Some(Place {
            at: [-3.0, 2.0, 0.0],
            spread: 0.0,
        });
        m.loop_media = true;
    }
    show.cues.push(c);
    let mut f = show.make_cue(CueType::Fade, None, 1);
    let fade = f.id;
    if let CueKind::Fade(x) = &mut f.kind {
        x.target = Some(sound);
        x.opacity = None;
        x.volume_db = None;
        x.stop_target = false;
        x.duration = secs;
        x.curve = Curve::Linear;
        x.place.x = Some(3.0);
    }
    show.cues.push(f);
    Some((show, ff, sound, fade, bus))
}

/// The engine, on the test's card.
fn on_card(show: &Show, ff: Ffmpeg) -> (Engine, crate::media::audio::ManualMix) {
    let (mut audio, card) = AudioOut::with_manual_device();
    audio.sync(&show.audio_outputs);
    let mut e = Engine::for_tests();
    e.ff = Some(ff);
    e.audio = audio;
    (e, card)
}

/// The engine on the card, the sound got ready and started.
fn start(show: &Show, ff: Ffmpeg, sound: CueId) -> (Engine, crate::media::audio::ManualMix) {
    let (mut e, card) = on_card(show, ff);
    e.tick(show, 0.0);
    e.load_ahead(show, sound);
    let began = std::time::Instant::now();
    while e.prepared.is_empty() {
        assert!(began.elapsed().as_secs() < 30, "never got ready");
        std::thread::sleep(std::time::Duration::from_millis(10));
        e.tick(show, 0.0);
    }
    // Decoded well ahead, so the card never waits for it.
    std::thread::sleep(std::time::Duration::from_millis(500));
    e.fire(show, sound);
    e.tick(show, 0.0);
    (e, card)
}

fn x(e: &Engine, show: &Show, cue: CueId) -> f32 {
    e.place_now(show, cue).expect("placed and playing").at[0]
}

fn power(xs: &[f32]) -> f64 {
    xs.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / xs.len().max(1) as f64
}

#[test]
fn a_fade_cue_moves_a_sound_across_the_speakers_on_the_card() {
    let Some((show, ff, sound, fade, _)) = room(1.0) else {
        return;
    };
    let (mut e, mut card) = start(&show, ff, sound);
    // At the left speaker: the right one is silent (all but DBAP's floor).
    for _ in 0..5 {
        e.tick(&show, 0.01);
        card.mix(480);
    }
    let (l, r) = (power(&card.channel(0)), power(&card.channel(1)));
    assert!(l > 1e-4 && r < l * 1e-6, "{l} {r}");
    e.fire(&show, fade);
    // (A second and a third of sound in all, inside what the decoder has
    // queued: the card here is mixed far faster than real time.)
    let mut half = None;
    for k in 0..120 {
        e.tick(&show, 0.01);
        card.mix(480);
        if k == 49 {
            let at = x(&e, &show, sound);
            assert!(at.abs() < 0.15, "half way across: {at}");
            half = Some((at, power(&card.channel(0)), power(&card.channel(1))));
        }
    }
    // Half way: each speaker as DBAP designs it for where the sound is
    // (6 dB a doubling: power by the square of the distances), within 0.5 dB.
    let (at, l, r) = half.unwrap();
    let want = 20.0 * f64::from((3.0 - at) / (at + 3.0)).log10();
    let db = 10.0 * (l / r).log10();
    assert!(
        (db - want).abs() < 0.5,
        "half way {db} dB, designed {want} dB"
    );
    // At the end: on the right, and it stays there.
    assert_eq!(x(&e, &show, sound), 3.0);
    let (l, r) = (power(&card.channel(0)), power(&card.channel(1)));
    assert!(r > 1e-4 && l < r * 1e-6, "{l} {r}");
}

#[test]
fn a_move_stands_while_the_show_is_paused_and_stop_all_leaves_it_where_it_got_to() {
    let Some((show, ff, sound, fade, _)) = room(4.0) else {
        return;
    };
    let (mut e, _card) = start(&show, ff, sound);
    e.fire(&show, fade);
    for _ in 0..100 {
        e.tick(&show, 0.01);
    }
    let at = x(&e, &show, sound);
    assert!((at + 1.5).abs() < 0.05, "a quarter of the way: {at}");
    e.set_paused(true);
    for _ in 0..100 {
        e.tick(&show, 0.01);
    }
    assert_eq!(x(&e, &show, sound), at, "it waits with the show");
    e.set_paused(false);
    for _ in 0..100 {
        e.tick(&show, 0.01);
    }
    let at = x(&e, &show, sound);
    assert!(at.abs() < 0.05, "half way: {at}");
    // Stop all, fading out over two seconds: the sound stays where it was.
    e.stop_all(2.0);
    for _ in 0..100 {
        e.tick(&show, 0.01);
    }
    assert_eq!(x(&e, &show, sound), at);
}

/// A timeline: the tone from 0, the move at 2 s over 2 s, a pause at 3 s.
fn on_a_timeline(show: &mut Show, sound: CueId, fade: CueId) -> CueId {
    let mut g = show.make_cue(CueType::Group, None, 0);
    if let CueKind::Group(gc) = &mut g.kind {
        gc.mode = GroupMode::Timeline;
    }
    let gid = g.id;
    show.cues.insert(0, g);
    show.cue_mut(sound).unwrap().parent = Some(gid);
    let f = show.cue_mut(fade).unwrap();
    f.parent = Some(gid);
    f.pre_wait = 2.0;
    let mut p = show.make_cue(CueType::Control, None, show.cues.len());
    if let CueKind::Control(cc) = &mut p.kind {
        cc.action = ControlAction::TimelinePause;
    }
    p.parent = Some(gid);
    p.pre_wait = 3.0;
    show.cues.push(p);
    gid
}

fn clock(e: &Engine, g: CueId) -> (RunState, f64) {
    e.timeline_clock(TimelineKey::Group(g)).expect("a run")
}

#[test]
fn a_move_on_a_timeline_keeps_to_its_clock_and_is_chased_on_a_seek() {
    let Some((mut show, ff, sound, fade, _)) = room(2.0) else {
        return;
    };
    let g = on_a_timeline(&mut show, sound, fade);
    let (mut e, _card) = on_card(&show, ff.clone());
    e.fire(&show, g);
    // Its sound under way before the clock is let run (a loaded machine can
    // take a while to start FFmpeg; the clock here moves only by the test).
    let began = std::time::Instant::now();
    while !e.active.iter().any(|a| a.cue_id == sound && a.started) {
        assert!(began.elapsed().as_secs() < 60, "the sound never started");
        e.tick(&show, 0.0);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // Cued (the tone read ahead), then running to its pause at 3 s.
    let began = std::time::Instant::now();
    while !(matches!(clock(&e, g).0, RunState::Paused { .. }) && clock(&e, g).1 > 2.9) {
        assert!(
            began.elapsed().as_secs() < 60,
            "never paused: {:?}",
            clock(&e, g)
        );
        e.tick(&show, 0.05);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let at = x(&e, &show, sound);
    assert!(at.abs() < 0.2, "half way at the pause: {at}");
    for _ in 0..30 {
        e.tick(&show, 0.1);
    }
    assert_eq!(x(&e, &show, sound), at, "it waits with the clock");
    e.go(&show);
    for _ in 0..20 {
        e.tick(&show, 0.1);
    }
    assert_eq!(x(&e, &show, sound), 3.0, "and goes on after GO");

    // A seek past it: moved.
    let k = TimelineKey::Group(g);
    let (mut e, _c1) = on_card(&show, ff.clone());
    e.timeline_seek(&show, k, 4.5, true);
    e.tick(&show, 0.0);
    let began = std::time::Instant::now();
    while e.place_now(&show, sound).is_none() {
        assert!(began.elapsed().as_secs() < 30, "never up");
        std::thread::sleep(std::time::Duration::from_millis(5));
        e.tick(&show, 0.0);
    }
    assert_eq!(x(&e, &show, sound), 3.0);
    // Into it (2.5 s, a quarter), running: on from there with the clock.
    let (mut e, _c2) = on_card(&show, ff);
    e.timeline_run_from(&show, k, 2.5);
    e.tick(&show, 0.0);
    let began = std::time::Instant::now();
    while e.place_now(&show, sound).is_none() {
        assert!(began.elapsed().as_secs() < 30, "never up");
        std::thread::sleep(std::time::Duration::from_millis(5));
        e.tick(&show, 0.0);
    }
    let (_, pos) = clock(&e, g);
    let at = x(&e, &show, sound);
    let want = -3.0 + 6.0 * ((pos - 2.0) / 2.0) as f32;
    assert!((at - want).abs() < 0.1, "at {pos}: {at}, not {want}");
    // On to the end of the move (past the pause cue at 3 s), as the clock goes.
    let began = std::time::Instant::now();
    while clock(&e, g).1 < 4.5 {
        assert!(
            began.elapsed().as_secs() < 60,
            "never got there: {:?}",
            clock(&e, g)
        );
        let (state, pos) = clock(&e, g);
        // (The clip can be between its old and new decoders a moment.)
        let at = e.place_now(&show, sound).map_or(f32::NAN, |p| p.at[0]);
        if pos > 2.0 && pos < 3.9 && !at.is_nan() {
            let want = -3.0 + 6.0 * ((pos - 2.0) / 2.0) as f32;
            assert!(
                (at - want).abs() < 0.2,
                "at {pos} ({state:?}): {at}, not {want}"
            );
        }
        if matches!(state, RunState::Paused { .. }) {
            e.go(&show);
        }
        e.tick(&show, 0.05);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(x(&e, &show, sound), 3.0);
}

#[test]
fn a_computer_that_joins_late_has_the_sound_where_the_primary_moved_it() {
    let Some((show, ff, sound, fade, _)) = room(10.0) else {
        return;
    };
    let (mut primary, _card) = start(&show, ff.clone(), sound);
    primary.fire(&show, fade);
    for _ in 0..200 {
        primary.tick(&show, 0.01);
    }
    let beat = primary.net_state(2.0);
    let text = serde_json::to_string(&beat).unwrap();
    assert!(text.contains("\"places\""), "{text}");
    let back: crate::net::play::PlayState = serde_json::from_str(&text).unwrap();
    assert_eq!(back.places, beat.places);
    // None moved: not written.
    let (quiet, _c) = start(&show, ff.clone(), sound);
    assert!(
        !serde_json::to_string(&quiet.net_state(0.0))
            .unwrap()
            .contains("places")
    );
    // The late one plays the sound at its own place, then hears the beat.
    let (mut late, _c2) = start(&show, ff, sound);
    assert_eq!(x(&late, &show, sound), -3.0);
    let mut doubts = net::NetCorrection::default();
    late.net_correct(&show, &back, 2.0, &mut doubts);
    let at = x(&late, &show, sound);
    assert!((at - (-3.0 + 6.0 * 0.2)).abs() < 0.05, "2 s of 10: {at}");
    for _ in 0..900 {
        late.tick(&show, 0.01);
    }
    assert_eq!(x(&late, &show, sound), 3.0, "and on to its end");
    // The primary has it at its own place again (no entry for it): so here.
    let mut back_home = back.clone();
    back_home.places.clear();
    late.net_correct(&show, &back_home, 12.0, &mut doubts);
    assert_eq!(x(&late, &show, sound), -3.0, "back at its own place");
    // A fade moving it here is left alone (the primary's will say so).
    late.fire(&show, fade);
    late.tick(&show, 0.5);
    late.net_correct(&show, &back_home, 12.5, &mut doubts);
    assert!(x(&late, &show, sound) > -3.0, "a fade here keeps it");
}

/// A second fade cue moving another part (z) while the first still moves x:
/// x goes on with its own fade (not back to where it began), z with its own.
#[test]
fn a_fade_of_one_part_leaves_another_fades_move_of_another_going() {
    let Some((mut show, ff, sound, fade, _)) = room(4.0) else {
        return;
    };
    let mut f = show.make_cue(CueType::Fade, None, show.cues.len());
    let deep = f.id;
    if let CueKind::Fade(x) = &mut f.kind {
        x.target = Some(sound);
        x.opacity = None;
        x.volume_db = None;
        x.stop_target = false;
        x.duration = 1.0;
        x.curve = Curve::Linear;
        x.place.z = Some(5.0);
    }
    show.cues.push(f);
    let (mut e, _card) = start(&show, ff, sound);
    e.fire(&show, fade);
    for _ in 0..100 {
        e.tick(&show, 0.01);
    }
    let at = x(&e, &show, sound);
    assert!((at + 1.5).abs() < 0.05, "a quarter of the way: {at}");
    e.fire(&show, deep);
    for _ in 0..50 {
        e.tick(&show, 0.01);
    }
    let p = e.place_now(&show, sound).unwrap();
    assert!((p.at[0] + 0.75).abs() < 0.05, "x went on: {p:?}");
    assert!((p.at[2] - 2.5).abs() < 0.1, "z half way: {p:?}");
    for _ in 0..300 {
        e.tick(&show, 0.01);
    }
    let p = e.place_now(&show, sound).unwrap();
    assert_eq!((p.at[0], p.at[2]), (3.0, 5.0));
}

/// A fade cue of the spread alone: to `spread` over `secs` (linear).
fn spread_fade(show: &mut Show, sound: CueId, spread: f32, secs: f64) -> CueId {
    let mut f = show.make_cue(CueType::Fade, None, show.cues.len());
    let id = f.id;
    if let CueKind::Fade(x) = &mut f.kind {
        x.target = Some(sound);
        x.opacity = None;
        x.volume_db = None;
        x.stop_target = false;
        x.duration = secs;
        x.curve = Curve::Linear;
        x.place.spread = Some(spread);
    }
    show.cues.push(f);
    id
}

/// x with 7.5 s of its move left and the spread with 1 s of its own: a
/// computer that joins then has each arrive on its own time.
#[test]
fn a_late_joiner_has_each_part_arrive_on_its_own_time() {
    let Some((mut show, ff, sound, fade, _)) = room(10.0) else {
        return;
    };
    let wide = spread_fade(&mut show, sound, 2.0, 1.5);
    let (mut primary, _c) = start(&show, ff.clone(), sound);
    primary.fire(&show, fade);
    for _ in 0..200 {
        primary.tick(&show, 0.01);
    }
    primary.fire(&show, wide);
    for _ in 0..50 {
        primary.tick(&show, 0.01);
    }
    let beat = primary.net_state(2.5);
    let back: crate::net::play::PlayState =
        serde_json::from_str(&serde_json::to_string(&beat).unwrap()).unwrap();
    let (mut late, _c2) = start(&show, ff, sound);
    let mut doubts = net::NetCorrection::default();
    late.net_correct(&show, &back, 2.5, &mut doubts);
    let p = late.place_now(&show, sound).unwrap();
    assert!((p.at[0] - (-3.0 + 6.0 * 0.25)).abs() < 0.05, "{p:?}");
    assert!((p.spread - 2.0 / 3.0).abs() < 0.05, "{p:?}");
    for _ in 0..100 {
        late.tick(&show, 0.01);
    }
    let p = late.place_now(&show, sound).unwrap();
    assert_eq!(p.spread, 2.0, "the spread is there after its 1 s");
    assert!(
        (p.at[0] - (-3.0 + 6.0 * 0.35)).abs() < 0.05,
        "x still on its way: {p:?}"
    );
    for _ in 0..700 {
        late.tick(&show, 0.01);
    }
    assert!(
        (x(&late, &show, sound) - 3.0).abs() < 0.03,
        "x nearly there"
    );
    for _ in 0..60 {
        late.tick(&show, 0.01);
    }
    assert_eq!(x(&late, &show, sound), 3.0, "and x after its 7.5 s");
}

/// On a timeline: x moves from 2 s to 10 s, the spread from 6 s to 8 s. Run
/// from 7 s, each goes on with its own time left (x 3 s, the spread 1 s).
#[test]
fn a_seek_into_two_moves_has_each_part_arrive_on_its_own_time() {
    let Some((mut show, ff, sound, fade, _)) = room(8.0) else {
        return;
    };
    let wide = spread_fade(&mut show, sound, 2.0, 2.0);
    let mut g = show.make_cue(CueType::Group, None, 0);
    if let CueKind::Group(gc) = &mut g.kind {
        gc.mode = GroupMode::Timeline;
    }
    let gid = g.id;
    show.cues.insert(0, g);
    show.cue_mut(sound).unwrap().parent = Some(gid);
    let f = show.cue_mut(fade).unwrap();
    f.parent = Some(gid);
    f.pre_wait = 2.0;
    let w = show.cue_mut(wide).unwrap();
    w.parent = Some(gid);
    w.pre_wait = 6.0;
    let (mut e, _c) = on_card(&show, ff);
    e.timeline_run_from(&show, TimelineKey::Group(gid), 7.0);
    let began = std::time::Instant::now();
    let mut seen_half = false;
    loop {
        assert!(
            began.elapsed().as_secs() < 60,
            "never got there: {:?}",
            clock(&e, gid)
        );
        let (_, pos) = clock(&e, gid);
        if let Some(p) = e.place_now(&show, sound) {
            if pos > 7.2 && pos < 7.9 {
                let want = 2.0 * ((pos - 6.0) / 2.0) as f32;
                assert!((p.spread - want).abs() < 0.1, "at {pos}: {p:?}");
                seen_half = true;
            }
            if (8.05..9.9).contains(&pos) {
                assert_eq!(p.spread, 2.0, "at {pos}: {p:?}");
                let want = -3.0 + 6.0 * ((pos - 2.0) / 8.0) as f32;
                assert!((p.at[0] - want).abs() < 0.1, "at {pos}: {p:?}");
            }
            if pos >= 10.05 {
                assert_eq!(p.at[0], 3.0, "at {pos}: {p:?}");
                break;
            }
        }
        e.tick(&show, 0.05);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(seen_half, "the spread was seen on its way");
}

fn panned(e: &Engine, cue: CueId) -> bool {
    e.active
        .iter()
        .find(|a| a.cue_id == cue)
        .and_then(|a| a.voice())
        .expect("its voice")
        .is_panned()
}

/// A cue's bus edited while it plays: its sound stays in the strip it was
/// made for, so it is panned by that bus, not the one the show now names
/// (either way round), and a cue taken out of the show keeps being panned.
#[test]
fn a_playing_cue_is_panned_by_the_bus_its_sound_is_in_not_the_one_edited_in() {
    let Some((mut show, ff, sound, _, placed)) = room(1.0) else {
        return;
    };
    let plain = show.add_bus();
    // On the placed bus, then moved to the plain one while it plays.
    let (mut e, _c) = start(&show, ff.clone(), sound);
    e.tick(&show, 0.01);
    assert!(panned(&e, sound));
    show.cue_mut(sound)
        .unwrap()
        .kind
        .media_mut()
        .unwrap()
        .audio_bus = Some(plain);
    for _ in 0..3 {
        e.tick(&show, 0.01);
    }
    assert!(panned(&e, sound), "still in the placed bus's strip");
    // And taken out of the show: still panned where it was.
    let mut gone = show.clone();
    gone.cues.retain(|c| c.id != sound);
    e.tick(&gone, 0.01);
    assert!(panned(&e, sound));
    // On the plain bus, then moved to the placed one while it plays.
    let (mut e, _c) = start(&show, ff, sound);
    e.tick(&show, 0.01);
    assert!(!panned(&e, sound));
    show.cue_mut(sound)
        .unwrap()
        .kind
        .media_mut()
        .unwrap()
        .audio_bus = Some(placed);
    for _ in 0..3 {
        e.tick(&show, 0.01);
    }
    assert!(!panned(&e, sound), "its sound is in the plain bus's strip");
}

/// A speaker on a channel the device hasn't (6, on a card of 2) is left out
/// of the panning: a sound between it and the one that is there plays on
/// that one at its whole level, none of it lost to a channel that isn't.
#[test]
fn a_speaker_on_a_channel_the_device_lacks_takes_no_share_of_the_sound() {
    let Some((mut show, ff, sound, _, _)) = room(1.0) else {
        return;
    };
    show.audio_outputs[0].speakers[1].channel = 5;
    let m = show.cue_mut(sound).unwrap().kind.media_mut().unwrap();
    m.place = Some(Place {
        at: [0.0, 2.0, 0.0],
        spread: 0.0,
    });
    let (mut e, mut card) = start(&show, ff, sound);
    for _ in 0..30 {
        e.tick(&show, 0.01);
        card.mix(480);
    }
    let between = power(&card.channel(0));
    // At the speaker itself (a live edit, followed): the same.
    let m = show.cue_mut(sound).unwrap().kind.media_mut().unwrap();
    m.place = Some(Place {
        at: [-3.0, 2.0, 0.0],
        spread: 0.0,
    });
    for _ in 0..30 {
        e.tick(&show, 0.01);
        card.mix(480);
    }
    let at = power(&card.channel(0));
    let db = 10.0 * (between / at).log10();
    assert!(db.abs() < 0.1, "between the two: {db} dB");
}
