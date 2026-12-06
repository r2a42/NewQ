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
    std::thread::sleep(Duration::from_millis(500));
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
        a.tick(&show, 1, 0.0);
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
    let with = house_run(&mut e, &mut card, &show, house_cue, 100, |_| {
        a.tick(&show, 1, 0.01);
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
        a.tick(&show, 1, 0.0);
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
        a.tick(&show, 1, 0.01);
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
        a.tick(&show, 1, 0.01);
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
        a.tick(&show, 1, 0.01);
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
    a.tick(&show, 1, 0.0);
    a.cue(&show, &house, None, a_);
    a.tick(&show, 1, 0.01);
    assert!(a.is_active());
    a.tick(&show, 2, 0.01);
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
