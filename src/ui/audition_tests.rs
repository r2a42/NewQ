//! Audition in the whole window, at 1280×760 in both interfaces, by mouse and
//! key: a cue's right-click menu auditions it, the Audition window lists it
//! and stops it, Alt+Space auditions the selected cue and is never a GO. Then
//! through `apply` with the show's engine on a test sound card: in Show mode,
//! with the house playing, an audition changes no sample the house hears and
//! no layer it sees; and on a show network's primary it is never sent.

#![allow(clippy::field_reassign_with_default)]

use super::*;
use crate::audition::{Audition, AuditionOutput};
use crate::engine::NetMode;
use crate::media::audio::{AudioOut, ManualMix};
use egui::{Event, Key, PointerButton, Pos2, RawInput, Rect, vec2};

const SIZE: egui::Vec2 = vec2(1280.0, 760.0);

struct Win {
    ctx: egui::Context,
    e: Engine,
    t: f64,
}

impl Win {
    fn new(show: &mut Show, st: &mut UiState) -> Win {
        let mut w = Win {
            ctx: egui::Context::default(),
            e: Engine::for_tests(),
            t: 1.0,
        };
        w.settle(show, st);
        w
    }

    fn frame_with(
        &mut self,
        show: &mut Show,
        st: &mut UiState,
        events: Vec<Event>,
        _modifiers: egui::Modifiers,
    ) {
        self.t += 1.0 / 60.0;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SIZE)),
            time: Some(self.t),
            events,
            ..Default::default()
        };
        let e = &mut self.e;
        let mut out = self.ctx.run_ui(input, |ui| draw(ui, show, e, st));
        out.textures_delta.clear();
        // The app's pass: the audition runs on beside the show.
        let epoch = st.show_epoch();
        st.audition.tick(show, epoch, 1.0 / 60.0);
    }

    fn frame(&mut self, show: &mut Show, st: &mut UiState, events: Vec<Event>) {
        self.frame_with(show, st, events, Default::default());
    }

    fn settle(&mut self, show: &mut Show, st: &mut UiState) {
        for _ in 0..3 {
            self.frame(show, st, vec![]);
        }
    }

    fn row(&mut self, show: &mut Show, st: &mut UiState, id: CueId) -> Rect {
        self.frame(show, st, vec![]);
        let rows: Vec<(CueId, Rect)> = self
            .ctx
            .data(|d| d.get_temp(egui::Id::new("cue_rows")))
            .expect("the cue list was drawn");
        rows.iter().find(|r| r.0 == id).expect("its row").1
    }

    fn press(&mut self, show: &mut Show, st: &mut UiState, at: Pos2, button: PointerButton) {
        assert!(
            Rect::from_min_size(Pos2::ZERO, SIZE).contains(at),
            "{at:?} is in the window"
        );
        let b = |pressed| Event::PointerButton {
            pos: at,
            button,
            pressed,
            modifiers: Default::default(),
        };
        self.frame(show, st, vec![Event::PointerMoved(at)]);
        self.frame(show, st, vec![b(true)]);
        self.frame(show, st, vec![b(false)]);
        self.settle(show, st);
    }

    fn click(&mut self, show: &mut Show, st: &mut UiState, rect: Option<Rect>, what: &str) {
        let r = rect.unwrap_or_else(|| panic!("{what} was not drawn"));
        self.press(show, st, r.center(), PointerButton::Primary);
    }

    fn alt_space(&mut self, show: &mut Show, st: &mut UiState) {
        let alt = egui::Modifiers::ALT;
        let k = |pressed| Event::Key {
            key: Key::Space,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: alt,
        };
        self.frame_with(show, st, vec![Event::ModifiersChanged(alt)], alt);
        self.frame_with(show, st, vec![k(true)], alt);
        self.frame_with(show, st, vec![k(false)], alt);
        self.frame(show, st, vec![Event::ModifiersChanged(Default::default())]);
        self.settle(show, st);
    }
}

/// Two wait cues (an audition of either plays half a minute).
fn two_cues() -> (Show, CueId, CueId) {
    let mut show = Show::default();
    let mut ids = Vec::new();
    for name in ["Walk-in", "Preset"] {
        let mut c = show.make_cue(CueType::Wait, None, show.cues.len());
        if let CueKind::Wait(w) = &mut c.kind {
            w.duration = 30.0;
        }
        c.name = name.into();
        ids.push(c.id);
        show.cues.push(c);
    }
    (show, ids[0], ids[1])
}

/// The audition with an engine of the tests' (its sound nowhere).
fn quiet_audition() -> Audition {
    Audition::with_engine(Engine::for_audition(None, AudioOut::disabled()), None)
}

fn auditioning(st: &UiState) -> Vec<CueId> {
    st.audition.rows().iter().map(|r| r.cue).collect()
}

#[test]
fn a_cue_is_auditioned_from_its_menu_stopped_in_the_window_and_by_alt_space_in_both_interfaces() {
    for modern in [false, true] {
        for show_mode in [false, true] {
            let (mut show, a, b) = two_cues();
            let mut st = UiState::default();
            st.prefs.new_layout = modern;
            st.show_mode = show_mode;
            st.audition = quiet_audition();
            st.selected = Some(a);
            let mut w = Win::new(&mut show, &mut st);
            w.e.playhead = Some(a);
            let case = format!("modern {modern}, show mode {show_mode}");

            // Right-click the second cue (the first stands by): its menu's
            // Audition.
            let at = w.row(&mut show, &mut st, b).center() + vec2(40.0, 0.0);
            w.press(&mut show, &mut st, at, PointerButton::Secondary);
            let item = w.ctx.data(|d| d.get_temp(egui::Id::new("menu_audition")));
            w.click(&mut show, &mut st, item, "the menu's Audition");
            assert_eq!(auditioning(&st), vec![b], "{case}");
            assert!(st.show_audition, "{case}: the Audition window opens");
            // The show: nothing played, standing by and the selection where
            // they were (the right click had moved them).
            assert!(!w.e.is_active(), "{case}");
            assert_eq!(w.e.playhead, Some(a), "{case}");
            assert_eq!(st.selected, Some(a), "{case}");

            // The window lists it; its Stop stops it.
            w.settle(&mut show, &mut st);
            let stop = audition::noted(&w.ctx, "audition_stop_0");
            w.click(&mut show, &mut st, stop, "the row's Stop");
            assert!(auditioning(&st).is_empty(), "{case}");

            // Alt+Space auditions the selected cue, and is no GO.
            st.selected = Some(b);
            w.alt_space(&mut show, &mut st);
            assert_eq!(auditioning(&st), vec![b], "{case}");
            assert!(!w.e.is_active(), "{case}: Alt+Space fired the show");
            assert_eq!(w.e.playhead, Some(a), "{case}");

            // Stop all, from the window.
            let all = audition::noted(&w.ctx, "audition_stop_all");
            w.click(&mut show, &mut st, all, "Stop all");
            assert!(auditioning(&st).is_empty(), "{case}");
            assert!(!w.e.is_active(), "{case}");
        }
    }
}

/// The audition output of the tests: channels 3-4 of a four-channel card.
fn phones() -> AuditionOutput {
    AuditionOutput {
        device: Some("Headphones".into()),
        first: 2,
        channels: 2,
    }
}

/// A tone and a red still on the first display: the house's cues.
fn house_show() -> Option<(Show, crate::media::ffmpeg::Ffmpeg, CueId, CueId, OutputId)> {
    let (ff, tone) = crate::media::test_media("tone_5s.wav")?;
    let (_, red) = crate::media::test_media("color_red.png")?;
    let mut show = Show::default();
    show.add_audio_output();
    let display = show.outputs[0].id;
    let sound = show.make_cue(CueType::Audio, Some(tone), 0);
    let still = show.make_cue(CueType::Image, Some(red), 1);
    let ids = (sound.id, still.id);
    show.cues.push(sound);
    show.cues.push(still);
    Some((show, ff, ids.0, ids.1, display))
}

/// The show's engine on a two-channel test card, the tone decoded well ahead.
fn house_engine(
    show: &Show,
    ff: crate::media::ffmpeg::Ffmpeg,
    sound: CueId,
) -> (Engine, ManualMix) {
    let (mut audio, card) = AudioOut::with_manual_device();
    audio.sync(&show.audio_outputs);
    let mut e = Engine::for_tests();
    e.ff = Some(ff);
    e.audio = audio;
    e.tick(show, 0.0);
    e.load_ahead(show, sound);
    let began = std::time::Instant::now();
    while !e.is_prepared(sound) {
        assert!(began.elapsed().as_secs() < 30, "never got ready");
        std::thread::sleep(std::time::Duration::from_millis(10));
        e.tick(show, 0.0);
    }
    std::thread::sleep(std::time::Duration::from_millis(500));
    (e, card)
}

/// Each pass's layers on the display: (instance, opacity's bits).
type Seen = Vec<Vec<(u64, u32)>>;

/// What the house hears (each sample's bits) and sees (each layer: its
/// instance, cue's place in the stack and opacity) over a second from its GO
/// on both cues; `meanwhile` is done once both are fired.
fn house_run(
    show: &Show,
    ff: crate::media::ffmpeg::Ffmpeg,
    (sound, still): (CueId, CueId),
    display: OutputId,
    st: &mut UiState,
    meanwhile: impl FnOnce(&mut Show, &mut Engine, &mut UiState),
) -> (Vec<u32>, Seen, Engine) {
    let mut show = show.clone();
    let (mut e, mut card) = house_engine(&show, ff, sound);
    e.fire(&show, sound);
    e.fire(&show, still);
    e.tick(&show, 0.0);
    // The still on the display before the comparison starts (a condition).
    let began = std::time::Instant::now();
    while e.layers(display).is_empty() {
        assert!(began.elapsed().as_secs() < 30, "the still never showed");
        std::thread::sleep(std::time::Duration::from_millis(10));
        e.tick(&show, 0.0);
    }
    meanwhile(&mut show, &mut e, st);
    let (mut heard, mut seen) = (Vec::new(), Vec::new());
    for _ in 0..100 {
        e.tick(&show, 0.01);
        card.mix(480);
        heard.extend(card.last().iter().map(|s| s.to_bits()));
        seen.push(
            e.layers(display)
                .iter()
                .map(|l| (l.instance, l.opacity.to_bits()))
                .collect(),
        );
        let epoch = st.show_epoch();
        st.audition.tick(&show, epoch, 0.01);
    }
    (heard, seen, e)
}

#[test]
fn in_show_mode_with_the_house_playing_an_audition_changes_nothing_the_house_hears_or_sees() {
    let Some((show, ff, sound, still, display)) = house_show() else {
        return;
    };
    let mut st = UiState::default();
    st.show_mode = true;
    let (heard, seen, e) = house_run(
        &show,
        ff.clone(),
        (sound, still),
        display,
        &mut st,
        |_, _, _| {},
    );
    assert!(
        heard.iter().any(|b| f32::from_bits(*b).abs() > 1e-3),
        "the house plays"
    );
    assert!(seen.iter().all(|l| l.len() == 1), "and shows its still");
    drop(e);

    // Again, both of its cues auditioned meanwhile, in Show mode, by `apply`.
    let mut st = UiState::default();
    st.show_mode = true;
    st.prefs.audition_output = Some(phones());
    let (audio, mut phones_card) =
        AudioOut::with_manual_folded(4, phones().fold(), phones().device);
    st.audition = Audition::with_engine(
        Engine::for_audition(Some(ff.clone()), audio),
        Some(phones()),
    );
    let (heard2, seen2, e) = house_run(
        &show,
        ff,
        (sound, still),
        display,
        &mut st,
        |show, e, st| {
            let playhead = e.playhead;
            apply(Action::AuditionCue(sound), show, e, st);
            apply(Action::AuditionCue(still), show, e, st);
            assert_eq!(e.playhead, playhead);
        },
    );
    assert_eq!(heard.len(), heard2.len());
    assert_eq!(
        heard.iter().zip(&heard2).position(|(x, y)| x != y),
        None,
        "the house heard the audition"
    );
    assert_eq!(seen, seen2, "the house's display changed under an audition");
    assert_eq!(
        e.active.len(),
        2,
        "the show's engine has its two cues alone"
    );
    assert_eq!(auditioning(&st).len(), 2, "both auditioned");
    // And the headphones hear it, once it is read (a condition, not a time).
    let began = std::time::Instant::now();
    loop {
        let epoch = st.show_epoch();
        st.audition.tick(&show, epoch, 0.01);
        phones_card.mix(480);
        let p = |c: usize| phones_card.channel(c).iter().map(|s| s * s).sum::<f32>();
        assert_eq!((p(0), p(1)), (0.0, 0.0), "outside the audition's channels");
        if p(2) > 0.0 && p(3) > 0.0 {
            break;
        }
        assert!(
            began.elapsed().as_secs() < 30,
            "never heard in the headphones"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn an_audition_on_a_show_networks_primary_is_never_sent_and_a_follower_plays_it_here() {
    let (mut show, a, _) = two_cues();
    let mut st = UiState::default();
    st.audition = quiet_audition();
    let mut e = Engine::for_tests();
    e.net_set_mode(NetMode::Primary);
    apply(Action::AuditionCue(a), &mut show, &mut e, &mut st);
    apply(Action::AuditionFromHere, &mut show, &mut e, &mut st);
    apply(Action::AuditionStopAll, &mut show, &mut e, &mut st);
    apply(Action::AuditionCue(a), &mut show, &mut e, &mut st);
    assert!(
        e.net_take().is_empty(),
        "the primary's gate took an audition"
    );
    assert_eq!(auditioning(&st), vec![a]);
    // (The gate is on: the show's own fire is taken, to be sent.)
    apply(Action::FireCue(a), &mut show, &mut e, &mut st);
    assert_eq!(e.net_take().len(), 1);

    // A follower: the audition plays here, and the show's engine does nothing.
    let mut st = UiState::default();
    st.audition = quiet_audition();
    let mut f = Engine::for_tests();
    f.net_set_mode(NetMode::Follower);
    apply(Action::AuditionCue(a), &mut show, &mut f, &mut st);
    assert_eq!(auditioning(&st), vec![a]);
    assert!(!f.is_active() && f.net_take().is_empty());
}

#[test]
fn a_test_running_stops_the_audition_and_refuses_another() {
    let (mut show, a, _) = two_cues();
    let mut st = UiState::default();
    st.audition = quiet_audition();
    let mut e = Engine::for_tests();
    apply(Action::AuditionCue(a), &mut show, &mut e, &mut st);
    assert_eq!(auditioning(&st), vec![a]);
    st.test_locked = true;
    apply(Action::AuditionCue(a), &mut show, &mut e, &mut st);
    assert!(auditioning(&st).is_empty());
    assert!(
        st.audition_note
            .as_deref()
            .is_some_and(|n| n.contains("test"))
    );
}

/// A follower of a show network (locked: the show is run from the primary).
fn follower(st: &mut UiState) {
    use crate::net::hub::NetView;
    use crate::net::node::{Identity, NetworkId, Role};
    st.net = std::sync::Arc::new(NetView {
        me: Identity {
            on: true,
            network: Some(NetworkId(7)),
            role: Role::Display,
            ..Default::default()
        },
        ..Default::default()
    });
    assert!(network::locked(st));
}

#[test]
fn on_a_followers_locked_window_alt_space_auditions_here_and_space_does_nothing() {
    for modern in [false, true] {
        let (mut show, a, _) = two_cues();
        let mut st = UiState::default();
        st.prefs.new_layout = modern;
        st.audition = quiet_audition();
        st.selected = Some(a);
        follower(&mut st);
        let mut w = Win::new(&mut show, &mut st);
        w.e.net_set_mode(NetMode::Follower);
        w.alt_space(&mut show, &mut st);
        assert_eq!(auditioning(&st), vec![a], "modern {modern}");
        assert!(
            !w.e.is_active() && w.e.net_take().is_empty(),
            "modern {modern}"
        );
    }
}

#[test]
fn alt_space_in_a_displays_window_auditions_and_is_no_go() {
    let (mut show, a, _) = two_cues();
    let mut st = UiState::default();
    st.audition = quiet_audition();
    st.selected = Some(a);
    let mut e = Engine::for_tests();
    e.playhead = Some(a);
    assert!(output_key(
        Key::Space,
        egui::Modifiers::ALT,
        &mut show,
        &mut e,
        &mut st
    ));
    assert_eq!(auditioning(&st), vec![a]);
    assert!(!e.is_active());
    assert_eq!(e.playhead, Some(a));
}

#[test]
fn the_audition_picture_asks_the_preview_governor() {
    let (mut show, a, _) = two_cues();
    let mut st = UiState::default();
    st.audition = quiet_audition();
    st.show_audition = true;
    let display = show.outputs[0].id;
    st.audition_preview = Some(PreviewOutput {
        id: display,
        name: "Main".into(),
        layers: Vec::new(),
        warp: crate::gpu::IDENTITY,
        mesh: None,
        slice: Geometry::WHOLE,
        canvas: (1920, 1080),
        picture: (1920, 1080),
    });
    let mut w = Win::new(&mut show, &mut st);
    apply(Action::AuditionCue(a), &mut show, &mut w.e, &mut st);
    st.preview_governor.asked.borrow_mut().clear();
    w.settle(&mut show, &mut st);
    assert!(
        st.preview_governor
            .asked
            .borrow()
            .contains(&audition::AUDITION_PREVIEW),
        "{:?}",
        st.preview_governor.asked.borrow()
    );
    assert!(audition::noted(&w.ctx, "audition_picture").is_some());
    // No picture asked for: not drawn, and the governor isn't asked.
    st.prefs.audition_picture_off = true;
    st.preview_governor.asked.borrow_mut().clear();
    w.settle(&mut show, &mut st);
    assert!(
        !st.preview_governor
            .asked
            .borrow()
            .contains(&audition::AUDITION_PREVIEW)
    );
}

#[test]
fn a_send_cue_auditioned_by_hand_is_not_armed_for_a_later_audition_from_here() {
    let mut show = Show::default();
    let send = show.make_cue(CueType::Send, None, 0);
    let mut wait = show.make_cue(CueType::Wait, None, 1);
    if let CueKind::Wait(x) = &mut wait.kind {
        x.duration = 5.0;
    }
    wait.pre_wait = 1.0;
    let (s, wid) = (send.id, wait.id);
    show.cues.push(send);
    show.cues.push(wait);
    let mut st = UiState::default();
    st.audition = quiet_audition();
    let mut e = Engine::for_tests();
    // By hand: no pre-wait. Then from here on it: its pre-wait, as in the show.
    apply(Action::AuditionCue(wid), &mut show, &mut e, &mut st);
    assert!(
        st.audition
            .rows()
            .iter()
            .any(|r| r.cue == wid && !r.waiting)
    );
    apply(Action::AuditionStopAll, &mut show, &mut e, &mut st);
    apply(Action::AuditionCue(s), &mut show, &mut e, &mut st);
    e.playhead = Some(wid);
    apply(Action::AuditionFromHere, &mut show, &mut e, &mut st);
    assert!(
        st.audition.rows().iter().any(|r| r.cue == wid && r.waiting),
        "its pre-wait is waited: {:?}",
        st.audition.rows()
    );
}
