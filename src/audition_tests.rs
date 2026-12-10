//! The audition, on the test's sound cards and the test's clock (`Engine::tick`'s
//! `dt`): its sound reaches only the audition output's channels and the house's
//! is the same sample for sample; it sends nothing; *Audition from here* follows
//! the continues and leaves the show's playhead alone.

use super::*;
use crate::media::audio::ManualMix;
use crate::show::{
    ContinueMode, CueKind, CueType, MidiKind, MidiOut, MscCommand, OscOut, SendTarget,
    TimecodeSends,
};
use std::time::{Duration, Instant};

/// The audition output of the tests: channels 3 and 4 of a four-channel card.
fn phones() -> AuditionOutput {
    AuditionOutput {
        device: Some("Headphones".into()),
        first: 2,
        channels: 2,
    }
}

/// An audition whose sound is on a four-channel test card, folded as `phones`.
fn audition_on_card(ff: Option<crate::media::ffmpeg::Ffmpeg>) -> (Audition, ManualMix) {
    let (audio, card) = AudioOut::with_manual_folded(4, phones().fold(), phones().device);
    let mut e = Engine::for_audition(ff, audio);
    e.record_sends();
    (Audition::with_engine(e, Some(phones())), card)
}

fn power(xs: &[f32]) -> f64 {
    xs.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / xs.len().max(1) as f64
}

/// A show with an audio output and two tones: the house's, on channels 1–2,
/// and one routed to channels 5–6 (which the house card hasn't).
fn two_tones() -> Option<(Show, crate::media::ffmpeg::Ffmpeg, CueId, CueId)> {
    let (ff, tone) = crate::media::test_media("tone_5s.wav")?;
    let mut show = Show::default();
    show.add_audio_output();
    let house = show.make_cue(CueType::Audio, Some(tone.clone()), 0);
    let mut far = show.make_cue(CueType::Audio, Some(tone), 1);
    if let Some(m) = far.kind.media_mut() {
        m.audio_channel = 4;
    }
    let ids = (house.id, far.id);
    show.cues.push(house);
    show.cues.push(far);
    Some((show, ff, ids.0, ids.1))
}

/// The house's engine on a two-channel card with `cue` read, decoded well
/// ahead, ready to fire.
fn house_ready(show: &Show, ff: crate::media::ffmpeg::Ffmpeg, cue: CueId) -> (Engine, ManualMix) {
    let (mut audio, card) = AudioOut::with_manual_device();
    audio.sync(&show.audio_outputs);
    let mut e = Engine::for_tests();
    e.ff = Some(ff);
    e.audio = audio;
    e.tick(show, 0.0);
    e.load_ahead(show, cue);
    let began = Instant::now();
    while !e.is_prepared(cue) {
        assert!(began.elapsed().as_secs() < 30, "never got ready");
        std::thread::sleep(Duration::from_millis(10));
        e.tick(show, 0.0);
    }
    // Decoded well ahead (more than the second compared): a condition.
    while e.sound_ready_ahead(cue).is_some_and(|s| s < 1.5) {
        assert!(began.elapsed().as_secs() < 30, "never decoded ahead");
        std::thread::sleep(Duration::from_millis(10));
        e.tick(show, 0.0);
    }
    (e, card)
}

/// What the house card plays over `n` buffers of 10 ms from the house's GO on
/// `cue`, sample by sample (as bits), with `also` run beside it each buffer.
fn house_run(
    e: &mut Engine,
    card: &mut ManualMix,
    show: &Show,
    cue: CueId,
    n: usize,
    mut also: impl FnMut(&Engine),
) -> Vec<u32> {
    e.fire(show, cue);
    e.tick(show, 0.0);
    let mut heard = Vec::new();
    for _ in 0..n {
        e.tick(show, 0.01);
        card.mix(480);
        heard.extend(card.last().iter().map(|s| s.to_bits()));
        also(e);
    }
    heard
}

#[test]
fn an_auditioned_sound_reaches_only_the_audition_channels_and_the_house_hears_no_sample_of_it() {
    let Some((show, ff, house_cue, far)) = two_tones() else {
        return;
    };
    // The house alone.
    let (mut e, mut card) = house_ready(&show, ff.clone(), house_cue);
    let alone = house_run(&mut e, &mut card, &show, house_cue, 100, |_| {});
    assert!(
        alone.iter().any(|b| f32::from_bits(*b).abs() > 1e-3),
        "the house plays its tone"
    );
    drop(e);

    // The house again, and the tone on the house's channels 5-6 auditioned
    // meanwhile (and the house's own cue too: the same file, on 1-2).
    let (mut e, mut card) = house_ready(&show, ff.clone(), house_cue);
    let (mut a, mut phones_card) = audition_on_card(Some(ff));
    a.cue(&show, &e, Some(&phones()), far);
    a.cue(&show, &e, Some(&phones()), house_cue);
    // Heard in the headphones before the house's GO (a condition, not a time).
    let began = Instant::now();
    loop {
        a.tick(&show, &e, 1, 0, 0.0);
        phones_card.mix(480);
        if power(&phones_card.channel(2)) > 1e-4 {
            break;
        }
        assert!(
            began.elapsed().as_secs() < 30,
            "the audition is never heard"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut phones_heard = [0.0f64; 4];
    let with = house_run(&mut e, &mut card, &show, house_cue, 100, |h| {
        a.tick(&show, h, 1, 0, 0.01);
        phones_card.mix(480);
        for (c, p) in phones_heard.iter_mut().enumerate() {
            *p += power(&phones_card.channel(c));
        }
    });
    // Not one sample of the house's differs.
    assert_eq!(alone.len(), with.len());
    let first_off = alone.iter().zip(&with).position(|(x, y)| x != y);
    assert_eq!(
        first_off, None,
        "the house's sound changed under an audition"
    );
    // The headphones hear it on their channels (3-4 of the card) alone.
    assert_eq!(phones_heard[0], 0.0, "channel 1 of the audition's card");
    assert_eq!(phones_heard[1], 0.0, "channel 2 of the audition's card");
    assert!(
        phones_heard[2] > 1e-3 && phones_heard[3] > 1e-3,
        "{phones_heard:?}"
    );
    // The show's engine knows nothing of it.
    assert!(e.active.iter().all(|c| c.cue_id == house_cue));
    assert_eq!(e.active.len(), 1);
    assert_eq!(a.rows().len(), 2, "both auditioned cues play");
}

#[test]
fn a_fade_auditioned_fades_the_auditions_cue_and_never_the_houses() {
    use crate::show::Curve;
    let Some((mut show, ff, house_cue, far)) = two_tones() else {
        return;
    };
    // A fade cue that takes the far tone to silence, auditioned after it.
    let mut f = show.make_cue(CueType::Fade, None, 2);
    let fade = f.id;
    if let CueKind::Fade(x) = &mut f.kind {
        x.target = Some(far);
        x.opacity = None;
        x.volume_db = Some(-120.0);
        x.stop_target = false;
        x.duration = 0.2;
        x.curve = Curve::Linear;
    }
    show.cues.push(f);
    let (e, _card) = house_ready(&show, ff.clone(), house_cue);
    let (mut a, mut phones_card) = audition_on_card(Some(ff));
    a.cue(&show, &e, Some(&phones()), far);
    let began = Instant::now();
    loop {
        a.tick(&show, &e, 1, 0, 0.0);
        phones_card.mix(480);
        if power(&phones_card.channel(2)) > 1e-4 {
            break;
        }
        assert!(
            began.elapsed().as_secs() < 30,
            "the audition is never heard"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    a.cue(&show, &e, Some(&phones()), fade);
    for _ in 0..40 {
        a.tick(&show, &e, 1, 0, 0.01);
        phones_card.mix(480);
    }
    assert!(
        power(&phones_card.channel(2)) < 1e-9,
        "faded out in the headphones: {}",
        power(&phones_card.channel(2))
    );
    assert!(e.active.is_empty() && !e.is_active());
}

/// A show of a send cue (OSC), a MIDI Show Control GO to a desk and a timecode
/// cue sending MTC and LTC, each on its own.
fn sends() -> (Show, [CueId; 3]) {
    let mut show = Show::default();
    show.add_audio_output();
    let mut osc = show.make_cue(CueType::Send, None, 0);
    if let CueKind::Send(s) = &mut osc.kind {
        s.target = SendTarget::Osc(OscOut {
            host: "127.0.0.1".into(),
            port: 53000,
            address: "/cue/1/go".into(),
            args: String::new(),
        });
    }
    let mut msc = show.make_cue(CueType::Send, None, 1);
    if let CueKind::Send(s) = &mut msc.kind {
        s.target = SendTarget::Midi(MidiOut {
            port: Some("Lighting desk".into()),
            kind: MidiKind::ShowControl(MscCommand::Go),
            cue: "12".into(),
            ..MidiOut::default()
        });
    }
    let mut tc = show.make_cue(CueType::Timecode, None, 2);
    if let CueKind::Timecode(t) = &mut tc.kind {
        t.port = Some("MTC out".into());
        t.sends = TimecodeSends::Both;
        t.duration = 5.0;
    }
    let ids = [osc.id, msc.id, tc.id];
    show.cues.extend([osc, msc, tc]);
    (show, ids)
}

#[test]
fn send_and_timecode_cues_auditioned_send_nothing_and_say_what_they_would_have_sent() {
    let (show, [osc, msc, tc]) = sends();
    let house = Engine::for_tests();
    let (mut a, mut card) = audition_on_card(None);
    for id in [osc, msc, tc] {
        a.cue(&show, &house, Some(&phones()), id);
    }
    for _ in 0..20 {
        a.tick(&show, &house, 1, 0, 0.01);
        card.mix(480);
    }
    // Nothing went to the outbox (a recording one: it would have kept them),
    // and no LTC voice was made on the audition's card.
    assert_eq!(
        a.engine().unwrap().net_sent(),
        0,
        "an audition sent a message"
    );
    assert_eq!(card.voices(), 0, "LTC was played into the headphones");
    assert_eq!(house.net_sent(), 0);
    // The timecode cue still runs its time in the audition.
    assert!(a.rows().iter().any(|r| r.cue == tc));
    let said: Vec<String> = a
        .said()
        .map(|s| format!("{}: {}", s.number, s.words))
        .collect();
    let n = |id: CueId| show.cue(id).unwrap().number.clone();
    assert_eq!(
        said,
        vec![
            format!("{}: would send OSC 127.0.0.1:53000 /cue/1/go", n(osc)),
            format!("{}: would send MIDI Lighting desk: MSC GO 12", n(msc)),
            format!(
                "{}: would send MIDI Time Code from 00:00:00:00 at 25 fps on MTC out and LTC from \
                 00:00:00:00 at 25 fps on channel 1 of its audio output",
                n(tc)
            ),
        ]
    );
}

#[test]
fn the_shows_engine_still_sends_them() {
    // (The guard is the audition's alone: fired in the show they are sent.)
    let (show, [osc, msc, _]) = sends();
    let mut house = Engine::for_tests();
    house.fire(&show, osc);
    house.fire(&show, msc);
    assert_eq!(house.net_sent(), 2);
}

/// Wait cues: A continues into B, which is followed by C when it ends; C
/// doesn't continue, so D is left.
fn chain() -> (Show, [CueId; 4]) {
    let mut show = Show::default();
    let modes = [
        ContinueMode::AutoContinue,
        ContinueMode::AutoFollow,
        ContinueMode::DoNotContinue,
        ContinueMode::DoNotContinue,
    ];
    let mut ids = [CueId(0); 4];
    for (i, mode) in modes.into_iter().enumerate() {
        let mut c = show.make_cue(CueType::Wait, None, i);
        if let CueKind::Wait(w) = &mut c.kind {
            w.duration = 1.0;
        }
        c.continue_mode = mode;
        ids[i] = c.id;
        show.cues.push(c);
    }
    (show, ids)
}

#[test]
fn audition_from_here_follows_the_continues_and_leaves_the_playhead_and_standing_by_alone() {
    let (show, [a_, b, c, d]) = chain();
    let mut house = Engine::for_tests();
    house.playhead = Some(a_);
    let plan_before = standing_by(&show, &house);
    assert_eq!(plan_before, Some(a_));
    let mut a = Audition::with_engine(Engine::for_audition(None, AudioOut::disabled()), None);
    assert!(a.play_from_here(&show, &house, None));
    let playing = |a: &Audition| a.rows().iter().map(|r| r.cue).collect::<Vec<_>>();
    assert_eq!(playing(&a), vec![a_, b], "A and the cue it continues into");
    let mut seen = HashSet::new();
    for _ in 0..300 {
        a.tick(&show, &house, 1, 0, 0.01);
        seen.extend(playing(&a));
    }
    assert!(seen.contains(&c), "B is followed by C when it ends");
    assert!(!seen.contains(&d), "C doesn't continue");
    assert!(!a.is_active(), "all ended");
    // The show: its playhead, what stands by, nothing played.
    assert_eq!(house.playhead, Some(a_));
    assert_eq!(standing_by(&show, &house), plan_before);
    assert!(!house.is_active());
}

#[test]
fn a_disarmed_cue_is_auditioned_by_hand_at_once_and_the_show_keeps_it_disarmed() {
    let (mut show, [a_, ..]) = chain();
    show.cues[0].armed = false;
    show.cues[0].pre_wait = 2.0;
    let house = Engine::for_tests();
    let mut a = Audition::with_engine(Engine::for_audition(None, AudioOut::disabled()), None);
    a.cue(&show, &house, None, a_);
    assert!(a.rows().iter().any(|r| r.cue == a_ && !r.waiting));
    assert!(!show.cues[0].armed && show.cues[0].pre_wait == 2.0);
}

#[test]
fn a_camera_or_live_sound_is_not_auditioned_and_says_why() {
    let mut show = Show::default();
    let cam = show.make_cue(CueType::Camera, None, 0);
    let live = show.make_cue(CueType::LiveAudio, None, 1);
    let ids = [cam.id, live.id];
    show.cues.extend([cam, live]);
    let house = Engine::for_tests();
    let mut a = Audition::with_engine(Engine::for_audition(None, AudioOut::disabled()), None);
    for id in ids {
        a.cue(&show, &house, None, id);
    }
    assert!(!a.is_active());
    let said: Vec<&str> = a.said().map(|s| s.words.as_str()).collect();
    assert!(said[0].starts_with("not auditioned: a camera"), "{said:?}");
    assert!(
        said[1].starts_with("not auditioned: a live sound"),
        "{said:?}"
    );
}

#[test]
fn another_show_opened_stops_the_audition() {
    let (show, [a_, ..]) = chain();
    let house = Engine::for_tests();
    let mut a = Audition::with_engine(Engine::for_audition(None, AudioOut::disabled()), None);
    a.tick(&show, &house, 1, 0, 0.0);
    a.cue(&show, &house, None, a_);
    a.tick(&show, &house, 1, 0, 0.01);
    assert!(a.is_active());
    a.tick(&show, &house, 2, 0, 0.01);
    assert!(!a.is_active());
}

#[test]
fn the_audition_copy_plays_on_this_computer_alone_without_the_houses_processing() {
    let mut show = Show::default();
    assert!(audition_copy(&show, &HashSet::new()).audio_outputs.len() == 1);
    let o = show.add_audio_output();
    show.audio_outputs[0].delay_ms = 40;
    show.audio_outputs[0].computers = vec![crate::net::node::NodeId(7)];
    let copy = audition_copy(&show, &HashSet::new());
    assert_eq!(copy.audio_outputs.len(), 1);
    assert_eq!(copy.audio_outputs[0].id, o);
    assert_eq!(copy.audio_outputs[0].delay_ms, 0);
    assert!(copy.audio_outputs[0].computers.is_empty());
    // The show itself is as it was.
    assert_eq!(show.audio_outputs[0].delay_ms, 40);
}

#[test]
fn the_audition_output_reads_old_settings_and_is_written_only_when_chosen() {
    use crate::prefs::Prefs;
    // Settings from before it: none chosen, the picture shown.
    let old: Prefs = serde_json::from_str(r#"{"hw_decode":true,"ltc_channel":2}"#).unwrap();
    assert_eq!(old.audition_output, None);
    assert!(!old.audition_picture_off && old.hw_decode);
    let json = serde_json::to_string(&old).unwrap();
    assert!(!json.contains("audition"), "{json}");
    // Chosen: written, and read back; a pair from channel 1 of the default
    // device is written as `{}`.
    let p = Prefs {
        audition_output: Some(phones()),
        audition_picture_off: true,
        ..Prefs::default()
    };
    let json = serde_json::to_string(&p).unwrap();
    assert!(
        json.contains(r#""audition_output":{"device":"Headphones","first":2}"#),
        "{json}"
    );
    assert_eq!(serde_json::from_str::<Prefs>(&json).unwrap(), p);
    let plain = Prefs {
        audition_output: Some(AuditionOutput::default()),
        ..Prefs::default()
    };
    let json = serde_json::to_string(&plain).unwrap();
    assert!(json.contains(r#""audition_output":{}"#), "{json}");
    assert_eq!(serde_json::from_str::<Prefs>(&json).unwrap(), plain);
    // One a later NewQ wrote that this one can't read is none chosen; the
    // other settings stay.
    let later: Prefs =
        serde_json::from_str(r#"{"audition_output":"in-ear mix 3","hw_decode":true}"#).unwrap();
    assert_eq!(later.audition_output, None);
    assert!(later.hw_decode);
}

#[test]
fn a_picture_is_decoded_no_larger_than_a_preview() {
    assert_eq!(preview_size((1920, 1080)), (960, 540));
    assert_eq!(preview_size((640, 360)), (640, 360));
    assert_eq!(preview_size((1080, 1920)), (304, 540));
    assert_eq!(preview_size((0, 0)), (0, 0));
}

#[test]
fn the_audition_output_is_refused_only_on_the_channels_the_house_plays_on_of_its_card() {
    let card = |key: Option<&str>, name: &str, channels: Vec<u16>| HouseCard {
        key: key.map(str::to_string),
        name: Some(name.into()),
        channels,
    };
    // The house: the system's default (which opened as "Built-in") on 1-2,
    // and a desk on 1-4.
    let house = vec![
        card(None, "Built-in", vec![0, 1]),
        card(Some("Desk"), "Desk", vec![0, 1, 2, 3]),
    ];
    let on = |device: Option<&str>, first: u16| AuditionOutput {
        device: device.map(str::to_string),
        first,
        channels: 2,
    };
    // The system's default, where the house plays on 1-2: refused.
    let why = clash(&house, &on(None, 0), Some("Built-in")).expect("refused");
    assert!(why.contains("channel 1 and 2"), "{why}");
    // Its 3-4 (headphones on a four-out interface): fine.
    assert_eq!(clash(&house, &on(None, 2), Some("Built-in")), None);
    // The default device named: the same card, by the name it opened as.
    assert!(clash(&house, &on(Some("Built-in"), 0), Some("Built-in")).is_some());
    // The system's default changed since: the house opened another card.
    let moved = vec![card(None, "USB Speakers", vec![0, 1])];
    assert_eq!(
        clash(&moved, &on(Some("Built-in"), 0), Some("Built-in")),
        None
    );
    // Before the first scan the default's name isn't known: by the key alone.
    assert!(clash(&house, &on(None, 0), None).is_some());
    // The desk: all four are the house's.
    assert!(clash(&house, &on(Some("Desk"), 2), Some("Desk")).is_some());
    // A one-channel audition on 2 of the default card.
    let mono = AuditionOutput {
        device: None,
        first: 1,
        channels: 1,
    };
    assert!(clash(&house, &mono, None).is_some());
    // Another device: fine.
    assert_eq!(
        clash(&house, &on(Some("Headphones"), 0), Some("Headphones")),
        None
    );
}

#[test]
fn the_houses_channels_are_its_cues_routes_matrices_and_ltc() {
    use crate::show::Crosspoint;
    let mut show = Show::default();
    show.add_audio_output();
    let mut pair = show.make_cue(CueType::Audio, Some("a.wav".into()), 0);
    if let Some(m) = pair.kind.media_mut() {
        m.audio_channel = 4;
    }
    let mut grid = show.make_cue(CueType::Audio, Some("b.wav".into()), 1);
    if let Some(m) = grid.kind.media_mut() {
        m.matrix = vec![Crosspoint {
            from: 0,
            to: 9,
            db: 0.0,
        }];
    }
    let mut tc = show.make_cue(CueType::Timecode, None, 2);
    if let CueKind::Timecode(t) = &mut tc.kind {
        t.sends = TimecodeSends::Ltc;
        t.ltc_channel = 12;
    }
    show.cues.extend([pair, grid, tc]);
    let house = Engine::for_tests();
    let mut used = house_channels(&show, &house);
    assert_eq!(used.len(), 1, "one card: {used:?}");
    used[0].channels.sort_unstable();
    assert_eq!(
        (used[0].key.clone(), used[0].channels.clone()),
        (None, vec![4, 5, 9, 12])
    );
}

#[test]
fn an_audition_on_the_houses_channels_plays_nothing_and_says_why() {
    let (mut show, [a_, ..]) = chain();
    show.add_audio_output();
    let mut tone = show.make_cue(CueType::Audio, Some("tone.wav".into()), 4);
    if let Some(m) = tone.kind.media_mut() {
        m.audio_channel = 0;
    }
    show.cues.push(tone);
    let house = Engine::for_tests();
    // The system's default, channels 1-2: where the tone plays.
    let mains = AuditionOutput::default();
    let mut a = Audition::with_engine(
        Engine::for_audition(None, AudioOut::disabled()),
        Some(mains.clone()),
    );
    a.cue(&show, &house, Some(&mains), a_);
    assert!(a.rows().is_empty() && !a.is_active());
    assert!(a.refused().is_some_and(|w| w.starts_with("Not auditioned")));
    // Channels 3-4 of the same card: it plays.
    let phones3 = AuditionOutput {
        first: 2,
        ..AuditionOutput::default()
    };
    let mut a = Audition::with_engine(
        Engine::for_audition(None, AudioOut::disabled()),
        Some(phones3.clone()),
    );
    a.cue(&show, &house, Some(&phones3), a_);
    assert_eq!(a.refused(), None);
    assert!(!a.rows().is_empty());
}

#[test]
fn an_audition_that_follows_into_a_camera_never_opens_it_ahead_or_at_all() {
    let Some((ff, _)) = crate::media::test_media("tone_5s.wav") else {
        return;
    };
    let mut show = Show::default();
    let mut w = show.make_cue(CueType::Wait, None, 0);
    if let CueKind::Wait(x) = &mut w.kind {
        x.duration = 0.5;
    }
    w.continue_mode = ContinueMode::AutoFollow;
    let mut cam = show.make_cue(CueType::Camera, None, 1);
    if let CueKind::Camera(c) = &mut cam.kind {
        c.device = crate::show::TEST_PATTERN_DEVICE.to_string();
    }
    let mut load = show.make_cue(CueType::Control, None, 2);
    if let CueKind::Control(c) = &mut load.kind {
        c.action = crate::show::ControlAction::Load;
        c.target = Some(cam.id);
    }
    let (wait, cam_id, load_id) = (w.id, cam.id, load.id);
    show.cues.extend([w, cam, load]);
    let (cam, load) = (cam_id, load_id);
    let house = Engine::for_tests();
    let mut a = Audition::with_engine(Engine::for_audition(Some(ff), AudioOut::disabled()), None);
    a.cue(&show, &house, None, load);
    a.cue(&show, &house, None, wait);
    for _ in 0..100 {
        a.tick(&show, &house, 1, 0, 0.01);
        let e = a.engine().unwrap();
        assert!(!e.is_prepared(cam), "the camera was opened ahead");
        assert!(e.active.iter().all(|c| c.cue_id != cam), "the camera plays");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        a.said()
            .any(|s| s.cue == cam && s.words.starts_with("not auditioned"))
    );
}

/// Two films, the first following into the second.
fn two_films() -> Option<(Show, crate::media::ffmpeg::Ffmpeg, CueId, CueId)> {
    let (ff, film) = crate::media::test_media("testsrc_10s.mp4")?;
    let mut show = Show::default();
    let mut a = show.make_cue(CueType::Video, Some(film.clone()), 0);
    a.continue_mode = ContinueMode::AutoFollow;
    let b = show.make_cue(CueType::Video, Some(film), 1);
    let ids = (a.id, b.id);
    show.cues.extend([a, b]);
    Some((show, ff, ids.0, ids.1))
}

#[test]
fn an_audition_stopped_keeps_nothing_ready_and_no_ffmpeg_running() {
    let Some((show, ff, first, next)) = two_films() else {
        return;
    };
    let house = Engine::for_tests();
    let mut a = Audition::with_engine(
        Engine::for_audition(Some(ff), AudioOut::with_playing_device()),
        None,
    );
    a.cue(&show, &house, None, first);
    let began = Instant::now();
    while !a.engine().unwrap().is_prepared(next) {
        assert!(
            began.elapsed().as_secs() < 30,
            "the next film never got ready"
        );
        std::thread::sleep(Duration::from_millis(10));
        a.tick(&show, &house, 1, 0, 0.0);
    }
    a.stop_all();
    a.tick(&show, &house, 1, 0, 0.01);
    assert!(
        !a.engine().unwrap().is_prepared(next),
        "its decoders live on"
    );
}

#[test]
fn with_no_picture_wanted_a_film_plays_its_sound_alone() {
    let Some((show, ff, first, _)) = two_films() else {
        return;
    };
    let mut house = Engine::for_tests();
    house.ff = Some(ff.clone());
    // The show's engine has read the film (as it has, the show being open).
    let m = show.cues[0].kind.media().unwrap().clone();
    let began = Instant::now();
    while !matches!(house.media_probe(&m), crate::media::ProbeState::Ready(_)) {
        assert!(began.elapsed().as_secs() < 30, "never read");
        std::thread::sleep(Duration::from_millis(10));
        house.probe.poll();
    }
    let (audio, mut card) = AudioOut::with_manual_folded(4, phones().fold(), phones().device);
    let mut a = Audition::with_engine(Engine::for_audition(Some(ff), audio), Some(phones()));
    a.set_pictures(false);
    a.cue(&show, &house, Some(&phones()), first);
    let display = show.outputs[0].id;
    let began = Instant::now();
    loop {
        // (Its fade-in runs on the ticks' time.)
        a.tick(&show, &house, 1, 0, 0.01);
        card.mix(480);
        let e = a.engine().unwrap();
        assert!(e.layers(display).is_empty(), "a picture was decoded");
        if power(&card.channel(2)) > 1e-6 {
            break;
        }
        assert!(began.elapsed().as_secs() < 30, "its sound is never heard");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(matches!(
        a.show().unwrap().cue(first).unwrap().kind,
        CueKind::Audio(_)
    ));
    // Wanted again: the next copy (at most every 0.25 s) plays pictures.
    a.set_pictures(true);
    let began = Instant::now();
    loop {
        a.tick(&show, &house, 1, 0, 0.01);
        match &a.show().unwrap().cue(first).unwrap().kind {
            CueKind::Video(_) => break,
            CueKind::Audio(_) => {}
            other => panic!("neither the film nor its sound: {other:?}"),
        }
        assert!(
            began.elapsed().as_secs() < 30,
            "pictures never wanted again"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn an_audition_output_that_was_unplugged_is_tried_again() {
    let (show, [a_, ..]) = chain();
    let gone = crate::show::AudioOutputId(1);
    let mut a = Audition::with_engine(
        Engine::for_audition(None, AudioOut::with_broken_output(gone)),
        None,
    );
    let house = Engine::for_tests();
    a.cue(&show, &house, None, a_);
    let status = |a: &Audition| {
        a.engine()
            .unwrap()
            .audio
            .device_status(Some(gone))
            .unwrap()
            .error
    };
    let before = status(&a);
    assert_eq!(before.as_deref(), Some("the interface was unplugged"));
    a.retry_failed(&["usb".to_string()]);
    assert_ne!(status(&a), before, "it was opened again");
}

#[test]
fn channels_past_the_audition_devices_are_said_to_be_silent() {
    let (show, [a_, ..]) = chain();
    // A two-channel card, the audition set to its 3-4.
    let (audio, _card) = AudioOut::with_manual_folded(2, phones().fold(), phones().device);
    let mut a = Audition::with_engine(Engine::for_audition(None, audio), Some(phones()));
    let house = Engine::for_tests();
    a.cue(&show, &house, Some(&phones()), a_);
    let why = a.silent_because(Some(&phones()), "there").expect("said");
    assert!(
        why.contains("has 2 channels") && why.contains("channels 3–4"),
        "{why}"
    );
}

#[test]
fn an_audition_is_stopped_when_a_house_cue_is_routed_onto_its_channels() {
    let (mut show, [a_, ..]) = chain();
    show.add_audio_output();
    let mut tone = show.make_cue(CueType::Audio, Some("tone.wav".into()), 4);
    let tone_id = tone.id;
    if let Some(m) = tone.kind.media_mut() {
        m.audio_channel = 0;
    }
    show.cues.push(tone);
    let house = Engine::for_tests();
    // Channels 3-4 of the system's default: the house is on 1-2.
    let out = AuditionOutput {
        first: 2,
        ..AuditionOutput::default()
    };
    let mut a = Audition::with_engine(
        Engine::for_audition(None, AudioOut::disabled()),
        Some(out.clone()),
    );
    a.cue(&show, &house, Some(&out), a_);
    a.tick(&show, &house, 1, 0, 0.01);
    a.tend(&show, &house, 0, Some(&out), None, true);
    assert!(a.is_active() && a.refused().is_none());
    // The tone is routed onto 3-4 mid-audition: the next pass's `tend`
    // (before its tick) stops it.
    let i = show.cue_index(tone_id).unwrap();
    show.cues[i].kind.media_mut().unwrap().audio_channel = 2;
    a.tend(&show, &house, 1, Some(&out), None, true);
    assert!(!a.is_active(), "it plays on, onto the house's channels");
    assert!(a.stopped().is_some_and(|w| w.contains("channel 3 and 4")));
}

#[test]
fn a_refused_audition_output_is_never_opened() {
    let (mut show, [a_, ..]) = chain();
    show.add_audio_output();
    let mut tone = show.make_cue(CueType::Audio, Some("tone.wav".into()), 4);
    if let Some(m) = tone.kind.media_mut() {
        m.audio_channel = 0;
    }
    show.cues.push(tone);
    let house = Engine::for_tests();
    let mains = AuditionOutput::default();
    let mut a = Audition::default();
    a.cue(&show, &house, Some(&mains), a_);
    assert!(a.refused().is_some());
    let e = a.engine().expect("made");
    assert_eq!(e.audio.device_status(None), None, "the device was opened");
}

#[test]
fn the_same_card_is_told_by_the_name_the_house_opened_not_the_last_scanned_default() {
    let (mut show, _) = chain();
    show.add_audio_output();
    let mut tone = show.make_cue(CueType::Audio, Some("tone.wav".into()), 4);
    if let Some(m) = tone.kind.media_mut() {
        m.audio_channel = 0;
    }
    show.cues.push(tone);
    // The house's default opened a card that calls itself this.
    let mut house = Engine::for_tests();
    let (audio, _card) = AudioOut::with_manual_device();
    house.audio = audio;
    house.audio.sync(&show.audio_outputs);
    let opened = house.audio.device_status(None).unwrap().name;
    let out = AuditionOutput {
        device: Some(opened.clone()),
        first: 0,
        channels: 2,
    };
    let mut a = Audition::with_engine(
        Engine::for_audition(None, AudioOut::disabled()),
        Some(out.clone()),
    );
    // The last scan said another card was the default (the system's default
    // has changed since, or no scan yet): still the house's card.
    a.tend(&show, &house, 0, Some(&out), Some("Another card"), true);
    assert!(a.refused().is_some(), "{opened} is the house's card");
}

#[test]
fn a_silent_mixer_that_failed_is_said_and_started_again_never_a_real_device() {
    let (show, [a_, ..]) = chain();
    crate::media::audio::FAIL_SILENT_MIXER.with(|f| f.set(true));
    let audio = AudioOut::silent();
    let mut a = Audition::with_engine(Engine::for_audition(None, audio), None);
    let house = Engine::for_tests();
    a.cue(&show, &house, None, a_);
    let why = a.silent_because(None, "there").expect("said");
    assert!(why.contains("silent mixer could not be started"), "{why}");
    // Tried again (even with no device connected): a silent mixer again,
    // not the system's default.
    a.retry_failed(&[]);
    let status = a.engine().unwrap().audio.device_status(None).unwrap();
    assert_eq!(status.error, None);
    assert_eq!(status.name, "no device (played in silence)");
    a.retry_failed(&["Speakers".to_string()]);
    let status = a.engine().unwrap().audio.device_status(None).unwrap();
    assert_eq!(status.name, "no device (played in silence)");
}

#[test]
fn disarmed_cues_and_buses_nothing_plays_on_claim_no_channel() {
    let mut show = Show::default();
    show.add_audio_output();
    let mut off = show.make_cue(CueType::Audio, Some("a.wav".into()), 0);
    off.armed = false;
    show.cues.push(off);
    // A bus with its own channels, and no cue on it.
    let _bus = show.add_bus();
    let house = Engine::for_tests();
    assert_eq!(house_channels(&show, &house), Vec::new());
    // A cue on the bus: its channels are.
    let mut on = show.make_cue(CueType::Audio, Some("b.wav".into()), 1);
    let bus = show.audio_buses[0].id;
    on.kind.media_mut().unwrap().audio_bus = Some(bus);
    show.cues.push(on);
    assert!(!house_channels(&show, &house).is_empty());
}

#[test]
fn another_audition_output_chosen_while_one_plays_stops_it() {
    let (show, [a_, ..]) = chain();
    let house = Engine::for_tests();
    let x = AuditionOutput {
        first: 2,
        ..AuditionOutput::default()
    };
    let y = AuditionOutput {
        first: 4,
        ..AuditionOutput::default()
    };
    let mut a = Audition::with_engine(
        Engine::for_audition(None, AudioOut::disabled()),
        Some(x.clone()),
    );
    a.cue(&show, &house, Some(&x), a_);
    a.tend(&show, &house, 0, Some(&x), None, true);
    assert!(a.is_active());
    a.tend(&show, &house, 0, Some(&y), None, true);
    assert!(!a.is_active(), "it plays on the old output, unchecked");
    assert_eq!(a.stopped(), None, "not a refusal");
}

#[test]
fn a_house_cue_disarmed_while_it_sounds_still_claims_its_channels() {
    let Some((mut show, ff, house_cue, _)) = two_tones() else {
        return;
    };
    let (mut e, _card) = house_ready(&show, ff, house_cue);
    e.fire(&show, house_cue);
    e.tick(&show, 0.0);
    assert!(e.active.iter().any(|c| c.cue_id == house_cue));
    let i = show.cue_index(house_cue).unwrap();
    show.cues[i].armed = false;
    let cards = house_channels(&show, &e);
    assert!(
        cards
            .iter()
            .any(|c| c.channels.contains(&0) && c.channels.contains(&1)),
        "{cards:?}"
    );
}

#[test]
fn the_audition_device_is_checked_again_once_open_before_anything_plays() {
    use crate::media::audio::Fold;
    let (mut show, [a_, ..]) = chain();
    show.add_audio_output();
    show.audio_outputs[0].device = Some("Desk".into());
    let mut tone = show.make_cue(CueType::Audio, Some("tone.wav".into()), 4);
    tone.kind.media_mut().unwrap().audio_channel = 0;
    show.cues.push(tone);
    // The house: the desk, which calls itself as the test card does.
    let mut house = Engine::for_tests();
    house.audio =
        AudioOut::with_manual_folded(2, Fold { first: 0, count: 2 }, Some("Desk".into())).0;
    house.audio.sync(&show.audio_outputs);
    // The audition: the system's default, which turns out (once opened) to
    // be the same card by its name.
    let mut a = Audition {
        audio_for_test: Some(|| {
            AudioOut::with_manual_folded(4, Fold { first: 0, count: 2 }, None).0
        }),
        ..Audition::default()
    };
    let mains = AuditionOutput::default();
    a.cue(&show, &house, Some(&mains), a_);
    assert!(a.refused().is_some(), "not looked at once open");
    assert!(!a.is_active(), "it played on the house's card");
}

/// A random group or a shuffled playlist auditioned draws from the audition's
/// own engine: the show's random state (its next pick, which a show network
/// shares) is as it was.
#[test]
fn auditioning_a_random_group_leaves_the_shows_draws_alone() {
    use crate::show::GroupMode;
    let mut show = Show::default();
    let mut ids = Vec::new();
    for mode in [GroupMode::Random, GroupMode::Playlist] {
        let mut g = show.make_cue(CueType::Group, None, show.cues.len());
        if let CueKind::Group(gc) = &mut g.kind {
            gc.mode = mode;
            gc.shuffle = true;
        }
        let gid = g.id;
        show.cues.push(g);
        for _ in 0..4 {
            let mut c = show.make_cue(CueType::Wait, None, show.cues.len());
            if let CueKind::Wait(w) = &mut c.kind {
                w.duration = 0.2;
            }
            c.parent = Some(gid);
            show.cues.push(c);
        }
        ids.push(gid);
    }
    let house = Engine::for_tests();
    let before = house.draws().clone();
    let next: Vec<_> = ids.iter().map(|g| house.group_next(&show, *g)).collect();
    let mut a = Audition::with_engine(Engine::for_audition(None, AudioOut::disabled()), None);
    for _ in 0..5 {
        for g in &ids {
            a.cue(&show, &house, None, *g);
        }
        for _ in 0..100 {
            a.tick(&show, &house, 1, 0, 0.01);
        }
    }
    let drew = a.engine().map(|e| e.draws().counts.values().sum::<u64>());
    assert!(drew.is_some_and(|n| n >= 10), "the audition drew: {drew:?}");
    assert_eq!(house.draws(), &before);
    let after: Vec<_> = ids.iter().map(|g| house.group_next(&show, *g)).collect();
    assert_eq!(after, next, "the show's next picks are unchanged");
}
