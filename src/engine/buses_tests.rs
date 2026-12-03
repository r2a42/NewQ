use super::super::*;
use crate::media::audio::{AudioOut, Generate};

/// A fade cue that fades bus `bus` to `db` over `secs` with `curve`.
fn bus_fade(show: &mut Show, bus: BusId, db: f32, secs: f64, curve: Curve) -> CueId {
    let mut c = show.make_cue(CueType::Fade, None, show.cues.len());
    if let CueKind::Fade(f) = &mut c.kind {
        f.target = None;
        f.bus = Some(bus);
        f.volume_db = Some(db);
        f.opacity = None;
        f.stop_target = false;
        f.duration = secs;
        f.curve = curve;
    }
    let id = c.id;
    show.cues.push(c);
    id
}

struct Level(f32);
impl Generate for Level {
    fn next_sample(&mut self) -> f32 {
        self.0
    }
}

fn playing(e: &Engine, id: CueId) -> bool {
    e.active.iter().any(|a| a.cue_id == id)
}

#[test]
fn a_fade_cue_fades_a_buses_level_on_the_card_and_the_bus_keeps_it() {
    let mut show = Show::default();
    let out = show.add_audio_output();
    let bus = show.add_bus();
    let fade = bus_fade(&mut show, bus, -20.0, 1.0, Curve::Linear);
    let (mut audio, mut card) = AudioOut::with_manual_device();
    audio.sync(&show.audio_outputs);
    let mut e = Engine::for_tests();
    e.audio = audio;
    e.tick(&show, 0.0);
    let v = e
        .audio
        .spawn_made_voice(Box::new(Level(0.5)), 1.0, (Some(out), 0), Some(bus))
        .unwrap();
    v.set_paused(false);
    card.mix(480);
    assert!(card.channel(0).iter().all(|s| *s == 0.5));
    e.fire(&show, fade);
    // Half way through a linear fade (in dB): -10 dB.
    for _ in 0..50 {
        e.tick(&show, 0.01);
    }
    let level = e.bus_level(bus).unwrap();
    assert!((level + 10.0).abs() < 0.01, "{level}");
    for _ in 0..60 {
        e.tick(&show, 0.01);
    }
    assert_eq!(e.bus_level(bus), Some(-20.0));
    assert!(!playing(&e, fade), "the fade cue is over");
    card.mix(480);
    card.mix(480);
    let want = 0.5 * crate::show::db_to_gain(-20.0);
    assert!(card.channel(0).iter().all(|s| (*s - want).abs() < 1e-6));
    // It keeps it through Stop all, and an edit of the bus's own level.
    e.stop_all(0.0);
    show.bus_mut(bus).unwrap().level_db = -3.0;
    e.tick(&show, 0.01);
    assert_eq!(e.bus_level(bus), Some(-20.0));
    assert!(e.bus_faded(bus));
    // Put back, it follows its own level again.
    e.reset_bus(bus);
    e.tick(&show, 0.01);
    assert_eq!(e.bus_level(bus), Some(-3.0));
    // A show opened again starts every bus at its own level.
    e.fire(&show, fade);
    e.tick(&show, 2.0);
    assert_eq!(e.bus_level(bus), Some(-20.0));
    e.show_opened();
    e.tick(&show, 0.0);
    assert_eq!(e.bus_level(bus), Some(-3.0));
}

#[test]
fn a_bus_fade_with_no_such_bus_says_so_and_ends() {
    let mut show = Show::default();
    let fade = bus_fade(&mut show, BusId(999), -20.0, 0.5, Curve::Linear);
    let mut e = Engine::for_tests();
    e.fire(&show, fade);
    for _ in 0..60 {
        e.tick(&show, 0.01);
    }
    assert!(!playing(&e, fade));
}

/// A sound's level as a gain after `t` of a one-second fade from `from` to `to` dB.
fn gain_at(curve: Curve, from: f32, to: f32, t: f64) -> f32 {
    let mut p = Param::level(from);
    p.ramp_to(to, 1.0, curve);
    p.advance(t);
    db_to_gain(p.value)
}

#[test]
fn an_equal_power_crossfade_keeps_each_side_at_minus_three_db_half_way() {
    let up = gain_at(Curve::EqualPower, MIN_DB, 0.0, 0.5);
    let down = gain_at(Curve::EqualPower, 0.0, MIN_DB, 0.5);
    for g in [up, down] {
        assert!((20.0 * g.log10() + 3.01).abs() < 0.05, "{g}");
    }
    // The power of the two together stays the same all the way.
    for t in [0.1, 0.25, 0.4, 0.6, 0.75, 0.9] {
        let (a, b) = (
            gain_at(Curve::EqualPower, MIN_DB, 0.0, t),
            gain_at(Curve::EqualPower, 0.0, MIN_DB, t),
        );
        assert!((a * a + b * b - 1.0).abs() < 1e-3, "{t}: {a} {b}");
    }
    assert_eq!(gain_at(Curve::EqualPower, MIN_DB, 0.0, 1.0), 1.0);
    assert_eq!(gain_at(Curve::EqualPower, 0.0, MIN_DB, 1.0), 0.0);
}

#[test]
fn the_curves_a_fade_takes_go_their_own_ways_and_the_old_ones_are_as_they_were() {
    // The two there were, sum for sum.
    for t in [0.0, 0.1, 0.33, 0.5, 0.9, 1.0] {
        assert_eq!(Curve::Linear.apply(t), t);
        assert_eq!(Curve::SCurve.apply(t), t * t * (3.0 - 2.0 * t));
        let mut p = Param::level(-40.0);
        p.ramp_to(0.0, 1.0, Curve::SCurve);
        p.advance(t);
        let k = (t * t * (3.0 - 2.0 * t)) as f32;
        assert_eq!(p.value, -40.0 + 40.0 * k, "an S-curve still moves the dB");
    }
    // A sound faded in from silence: exponential is slow at first (about
    // -24 dB half way), logarithmic fast (about -6 dB), each in the ranges
    // the README's table gives.
    let half = |c: Curve, from: f32, to: f32| c.value(from, to, 0.5, true);
    let e = half(Curve::Exponential, MIN_DB, 0.0);
    let l = half(Curve::Logarithmic, MIN_DB, 0.0);
    assert!((-30.0..=-20.0).contains(&e), "exponential half way {e}");
    assert!((-10.0..=-5.9).contains(&l), "logarithmic half way {l}");
    for c in Curve::FADES {
        for level in [true, false] {
            let (lo, hi) = if level { (MIN_DB, 0.0) } else { (0.0, 1.0) };
            let up: Vec<f32> = (0..=100)
                .map(|i| c.value(lo, hi, f64::from(i) / 100.0, level))
                .collect();
            assert_eq!((up[0], up[100]), (lo, hi), "{c:?} {level}");
            // Never back on itself.
            assert!(up.windows(2).all(|w| w[1] >= w[0]), "{c:?} {level}");
            // Its fade out is its fade in played backwards.
            for i in 0..=100 {
                let down = c.value(hi, lo, i as f64 / 100.0, level);
                assert!(
                    (down - up[100 - i]).abs() < 1e-3,
                    "{c:?} level {level} at {i}%: down {down}, up {}",
                    up[100 - i]
                );
            }
        }
    }
}

#[test]
fn a_sound_got_ready_before_the_first_tick_is_already_on_its_muted_bus() {
    let mut show = Show::default();
    let out = show.add_audio_output();
    let bus = show.add_bus();
    show.bus_mut(bus).unwrap().mute = true;
    let fade = bus_fade(&mut show, bus, 0.0, 1.0, Curve::Linear);
    let (mut audio, mut card) = AudioOut::with_manual_device();
    audio.sync(&show.audio_outputs);
    let mut e = Engine::for_tests();
    e.audio = audio;
    // Got ready before any tick: the mixer is given the buses first.
    e.load_ahead(&show, fade);
    let v = e
        .audio
        .spawn_made_voice(Box::new(Level(0.5)), 1.0, (Some(out), 0), Some(bus))
        .unwrap();
    v.set_paused(false);
    card.mix(480);
    assert!(
        card.last().iter().all(|s| *s == 0.0),
        "a muted bus never starts loud"
    );
}

#[test]
fn a_paused_show_holds_a_bus_fade_where_it_is() {
    let mut show = Show::default();
    let bus = show.add_bus();
    let fade = bus_fade(&mut show, bus, -20.0, 1.0, Curve::Linear);
    let mut e = Engine::for_tests();
    e.fire(&show, fade);
    for _ in 0..25 {
        e.tick(&show, 0.01);
    }
    e.set_paused(true);
    let held = e.bus_level(bus).unwrap();
    assert!(held < -3.0 && held > -7.0, "{held}");
    for _ in 0..100 {
        e.tick(&show, 0.01);
    }
    assert_eq!(e.bus_level(bus), Some(held));
    e.set_paused(false);
    for _ in 0..100 {
        e.tick(&show, 0.01);
    }
    assert_eq!(e.bus_level(bus), Some(-20.0));
}

/// A sound cue's own equal-power fade-in, out of the card: half way it is
/// about 3 dB under where it ends.
#[test]
fn an_equal_power_fade_in_is_three_db_down_half_way_on_the_card() {
    let Some((ff, tone)) = crate::media::test_media("tone_5s.wav") else {
        return;
    };
    let mut show = Show::default();
    let mut c = show.make_cue(CueType::Audio, Some(tone), 0);
    let id = c.id;
    if let Some(m) = c.kind.media_mut() {
        m.fade_in = 1.0;
        m.curve = Curve::EqualPower;
    }
    show.cues.push(c);
    let (audio, mut card) = AudioOut::with_manual_device();
    let mut e = Engine::for_tests();
    e.ff = Some(ff);
    e.audio = audio;
    e.tick(&show, 0.0);
    e.load_ahead(&show, id);
    let began = std::time::Instant::now();
    while e.prepared.is_empty() {
        assert!(began.elapsed().as_secs() < 30, "never got ready");
        std::thread::sleep(std::time::Duration::from_millis(10));
        e.tick(&show, 0.0);
    }
    // Decoded well ahead, so the card never waits for it.
    std::thread::sleep(std::time::Duration::from_millis(500));
    e.fire(&show, id);
    // Ten milliseconds a tick and a buffer; the power of each buffer.
    let mut power = Vec::new();
    for _ in 0..150 {
        e.tick(&show, 0.01);
        card.mix(480);
        let p: f64 = card
            .channel(0)
            .iter()
            .map(|s| f64::from(*s) * f64::from(*s))
            .sum::<f64>()
            / 480.0;
        power.push(p);
    }
    let db = |p: f64| 10.0 * p.log10();
    let full = db(power[140]);
    // The buffer that plays from 0.5 s (the fade began a tick or so after
    // the card started; either side of it is within the tolerance).
    let half = (49..=51).map(|i| db(power[i]) - full).collect::<Vec<_>>();
    assert!(
        half.iter().any(|d| (d + 3.0).abs() <= 0.5),
        "half way: {half:?} dB"
    );
    // A linear fade in dB would be 30 dB down there: this is not that.
    assert!(half.iter().all(|d| *d > -6.0), "{half:?}");
}

#[test]
fn stop_all_or_panic_part_way_through_a_bus_fade_leaves_the_bus_where_it_got_to() {
    for panic in [false, true] {
        let mut show = Show::default();
        let bus = show.add_bus();
        let fade = bus_fade(&mut show, bus, -30.0, 30.0, Curve::Linear);
        let mut e = Engine::for_tests();
        e.fire(&show, fade);
        for _ in 0..500 {
            e.tick(&show, 0.01);
        }
        let at = e.bus_level(bus).unwrap();
        assert!((at + 5.0).abs() < 0.1, "5 s of 30 s: {at}");
        if panic {
            e.panic(&show);
        } else {
            e.stop_all(0.0);
        }
        for _ in 0..500 {
            e.tick(&show, 0.01);
        }
        let now = e.bus_level(bus).unwrap();
        assert!((now - at).abs() < 0.05, "panic {panic}: {at} then {now}");
    }
}

/// A timeline group: a long wait to keep it running, a fade of `bus` to
/// -20 dB at 2 s over 2 s (linear), and (`pause`) a pause cue at 3 s.
fn timeline_with_a_bus_fade(pause: bool) -> (Show, CueId, BusId) {
    let mut show = Show::default();
    let bus = show.add_bus();
    let mut g = show.make_cue(CueType::Group, None, 0);
    if let CueKind::Group(gc) = &mut g.kind {
        gc.mode = GroupMode::Timeline;
    }
    let gid = g.id;
    show.cues.push(g);
    let mut w = show.make_cue(CueType::Wait, None, show.cues.len());
    if let CueKind::Wait(x) = &mut w.kind {
        x.duration = 20.0;
    }
    w.parent = Some(gid);
    show.cues.push(w);
    let f = bus_fade(&mut show, bus, -20.0, 2.0, Curve::Linear);
    let c = show.cue_mut(f).unwrap();
    c.parent = Some(gid);
    c.pre_wait = 2.0;
    if pause {
        let mut p = show.make_cue(CueType::Control, None, show.cues.len());
        if let CueKind::Control(cc) = &mut p.kind {
            cc.action = ControlAction::TimelinePause;
        }
        p.parent = Some(gid);
        p.pre_wait = 3.0;
        show.cues.push(p);
    }
    (show, gid, bus)
}

#[test]
fn a_bus_fade_on_a_timeline_waits_while_its_clock_stands() {
    let (show, g, bus) = timeline_with_a_bus_fade(true);
    let mut e = Engine::for_tests();
    e.fire(&show, g);
    for _ in 0..40 {
        e.tick(&show, 0.1);
    }
    // Paused at 3 s, half way through the fade.
    let at = e.bus_level(bus).unwrap();
    assert!((at + 10.0).abs() < 1.1, "half way at the pause: {at}");
    for _ in 0..30 {
        e.tick(&show, 0.1);
    }
    assert_eq!(e.bus_level(bus), Some(at), "it waits with the clock");
    e.go(&show);
    for _ in 0..20 {
        e.tick(&show, 0.1);
    }
    assert_eq!(e.bus_level(bus), Some(-20.0), "and goes on after GO");
}

#[test]
fn a_seek_past_a_bus_fade_leaves_the_bus_faded_and_into_one_goes_on_from_there() {
    let (show, g, bus) = timeline_with_a_bus_fade(false);
    let k = TimelineKey::Group(g);
    // Past it: faded.
    let mut e = Engine::for_tests();
    e.timeline_seek(&show, k, 10.0, true);
    e.tick(&show, 0.0);
    assert_eq!(e.bus_level(bus), Some(-20.0));
    assert!(e.bus_faded(bus));
    // Into it (3 s, half way), running: from half way to the end with the clock.
    let mut e = Engine::for_tests();
    e.timeline_run_from(&show, k, 3.0);
    e.tick(&show, 0.0);
    let at = e.bus_level(bus).unwrap();
    assert!((at + 10.0).abs() < 0.1, "half way: {at}");
    for _ in 0..12 {
        e.tick(&show, 0.1);
    }
    assert_eq!(e.bus_level(bus), Some(-20.0));
    // Before it: as the show has it.
    let mut e = Engine::for_tests();
    e.timeline_seek(&show, k, 1.0, true);
    e.tick(&show, 0.0);
    assert_eq!(e.bus_level(bus), Some(0.0));
    assert!(!e.bus_faded(bus));
}

#[test]
fn a_computer_that_joins_after_a_bus_fade_has_the_bus_faded_and_one_under_way_going() {
    let mut show = Show::default();
    let done = show.add_bus();
    let going = show.add_bus();
    let a = bus_fade(&mut show, done, -20.0, 1.0, Curve::Linear);
    let b = bus_fade(&mut show, going, -40.0, 10.0, Curve::Linear);
    let mut primary = Engine::for_tests();
    primary.fire(&show, a);
    primary.fire(&show, b);
    for _ in 0..200 {
        primary.tick(&show, 0.01);
    }
    let beat = primary.net_state(2.0);
    // Written only when a bus is faded, and read back the same.
    let text = serde_json::to_string(&beat).unwrap();
    assert!(text.contains("\"buses\""), "{text}");
    let back: crate::net::play::PlayState = serde_json::from_str(&text).unwrap();
    assert_eq!(back.buses, beat.buses);
    assert!(
        !serde_json::to_string(&Engine::for_tests().net_state(0.0))
            .unwrap()
            .contains("buses")
    );
    // The late joiner.
    let mut late = Engine::for_tests();
    let mut doubts = net::NetCorrection::default();
    late.tick(&show, 0.0);
    late.net_correct(&show, &beat, 2.0, &mut doubts);
    assert_eq!(late.bus_level(done), Some(-20.0));
    let at = late.bus_level(going).unwrap();
    assert!((at + 8.0).abs() < 0.2, "2 s of 10: {at}");
    for _ in 0..800 {
        late.tick(&show, 0.01);
    }
    assert_eq!(late.bus_level(going), Some(-40.0), "and on to its end");
}

#[test]
fn a_fade_of_a_bus_the_show_lacks_says_so_by_its_bus() {
    let mut show = Show::default();
    let fade = bus_fade(&mut show, BusId(999), -20.0, 0.5, Curve::Linear);
    let mut e = Engine::for_tests();
    e.fire(&show, fade);
    e.tick(&show, 0.01);
    let said: Vec<&String> = e.messages.iter().map(|m| &m.1).collect();
    assert!(
        said.iter().any(|m| m.contains("its bus isn't in the show")),
        "{said:?}"
    );
    assert!(
        !said.iter().any(|m| m.contains("is not playing")),
        "{said:?}"
    );
}
