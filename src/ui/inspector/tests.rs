//! The inspector in tabs: no control lost, the chosen tab remembered.

use super::super::apply as ui_apply;
use super::*;
use crate::engine::Engine;
use crate::show::props::parts_of;
use crate::show::{
    Animated, ColorAdjust, ControlAction, Effect, EffectKind, GroupMode, MotionTrack, SlideShow,
};
use egui::{Pos2, RawInput, Rect, vec2};
use std::collections::{BTreeMap, BTreeSet};

/// A cue of each kind, with what makes the inspector draw its rarer rows
/// switched on (open sections, a placed bus, a timeline clip, a slide…), and
/// the show around it. Named for the baseline file.
pub(super) fn fixtures() -> Vec<(&'static str, Show, CueId)> {
    let mut out = Vec::new();
    let base = || {
        let mut show = Show::default();
        show.add_display();
        show.add_display();
        show.add_audio_output();
        show.audio_outputs[0].speakers = vec![
            crate::show::Speaker {
                channel: 0,
                at: [-3.0, 2.0, 0.0],
                name: String::new(),
            },
            crate::show::Speaker {
                channel: 1,
                at: [3.0, 2.0, 0.0],
                name: String::new(),
            },
        ];
        let placed = show.add_bus();
        show.bus_mut(placed).unwrap().placed = Some(crate::show::Placed::default());
        let plain = show.add_bus();
        (show, placed, plain)
    };
    // Everything a media cue's sections can show.
    let busy = |m: &mut MediaCue| {
        m.transform.x = 0.1;
        m.color = ColorAdjust {
            brightness: 0.2,
            ..ColorAdjust::default()
        };
        *m.motion.track_mut(MotionTrack::X) = Some(Animated::new(0.0));
        m.effects.push(Effect::new(EffectKind::VIDEO[0]));
        m.effects.push(Effect::new(EffectKind::AUDIO[0]));
        m.loop_media = true;
        m.loop_count = 0;
    };
    let push = |show: &mut Show, ty: CueType, f: &mut dyn FnMut(&mut Cue)| -> CueId {
        let mut c = show.make_cue(ty, None, show.cues.len());
        f(&mut c);
        let id = c.id;
        show.cues.push(c);
        id
    };
    for (name, ty, room) in [
        ("video", CueType::Video, false),
        ("video in the room", CueType::Video, true),
        ("image", CueType::Image, false),
        ("audio", CueType::Audio, false),
        ("audio in the room", CueType::Audio, true),
        ("text", CueType::Text, false),
        ("clock", CueType::Clock, false),
        ("shape", CueType::Shape, false),
        ("shader", CueType::Shader, false),
        ("live audio", CueType::LiveAudio, false),
    ] {
        let (mut show, placed, plain) = base();
        let id = push(&mut show, ty, &mut |c| {
            let m = c.kind.media_mut().unwrap();
            busy(m);
            if room {
                m.audio_bus = Some(placed);
            } else {
                m.audio_bus = Some(plain);
                m.matrix = vec![crate::show::Crosspoint {
                    from: 0,
                    to: 0,
                    db: 0.0,
                }];
            }
        });
        out.push((name, show, id));
    }
    for (name, device) in [
        ("camera, sound from an input", "/dev/video0"),
        (
            "camera, sound with the picture",
            crate::show::TEST_PATTERN_DEVICE,
        ),
        ("camera, no sound to take", ""),
    ] {
        let (mut show, _, _) = base();
        let id = push(&mut show, CueType::Camera, &mut |c| {
            if let CueKind::Camera(cam) = &mut c.kind {
                cam.device = device.to_string();
                cam.sound = true;
                busy(&mut cam.media);
            }
        });
        out.push((name, show, id));
    }
    // Fades: of a sound in the room, of a shader, of a bus.
    {
        let (mut show, placed, _) = base();
        let sound = push(&mut show, CueType::Audio, &mut |c| {
            c.kind.media_mut().unwrap().audio_bus = Some(placed);
        });
        let id = push(&mut show, CueType::Fade, &mut |c| {
            if let CueKind::Fade(f) = &mut c.kind {
                f.target = Some(sound);
                f.matrix.push(crate::show::Crosspoint {
                    from: 0,
                    to: 0,
                    db: 0.0,
                });
            }
        });
        out.push(("fade", show, id));
    }
    {
        let (mut show, _, _) = base();
        let shader = push(&mut show, CueType::Shader, &mut |_| {});
        let id = push(&mut show, CueType::Fade, &mut |c| {
            if let CueKind::Fade(f) = &mut c.kind {
                f.target = Some(shader);
            }
        });
        out.push(("fade of a shader", show, id));
    }
    {
        let (mut show, _, plain) = base();
        let id = push(&mut show, CueType::Fade, &mut |c| {
            if let CueKind::Fade(f) = &mut c.kind {
                f.bus = Some(plain);
                f.target = None;
            }
        });
        out.push(("fade of a bus", show, id));
    }
    for (name, ty) in [
        ("stop", CueType::Stop),
        ("wait", CueType::Wait),
        ("send", CueType::Send),
        ("timecode", CueType::Timecode),
        ("screen", CueType::Screen),
        ("control", CueType::Control),
    ] {
        let (mut show, _, _) = base();
        let id = push(&mut show, ty, &mut |_| {});
        out.push((name, show, id));
    }
    {
        let (mut show, _, _) = base();
        let id = push(&mut show, CueType::Control, &mut |c| {
            if let CueKind::Control(k) = &mut c.kind {
                k.action = ControlAction::TIMELINE[0];
            }
        });
        out.push(("control of a timeline", show, id));
    }
    // Groups: a playlist, a timeline with a clip in it, a slide show with a slide.
    {
        let (mut show, _, _) = base();
        let id = push(&mut show, CueType::Group, &mut |c| {
            if let CueKind::Group(g) = &mut c.kind {
                g.mode = GroupMode::Playlist;
            }
        });
        out.push(("group", show, id));
    }
    {
        let (mut show, _, _) = base();
        let group = push(&mut show, CueType::Group, &mut |c| {
            if let CueKind::Group(g) = &mut c.kind {
                g.mode = GroupMode::Timeline;
            }
        });
        let clip = push(&mut show, CueType::Video, &mut |c| c.parent = Some(group));
        out.push(("timeline group", show.clone(), group));
        out.push(("clip", show, clip));
    }
    {
        let (mut show, _, _) = base();
        let group = push(&mut show, CueType::Group, &mut |c| {
            if let CueKind::Group(g) = &mut c.kind {
                g.slides = Some(SlideShow::default());
            }
        });
        let slide = push(&mut show, CueType::Image, &mut |c| c.parent = Some(group));
        out.push(("slide show", show.clone(), group));
        out.push(("slide", show, slide));
    }
    {
        let (mut show, _, _) = base();
        let id = push(&mut show, CueType::Wait, &mut |c| {
            c.kind = CueKind::Unknown(serde_json::json!({"Hologram": {"depth": 3}}));
        });
        out.push(("unknown", show, id));
    }
    out
}

/// Every piece of text drawn in a frame's shapes.
pub(super) fn texts(shapes: &[egui::epaint::ClippedShape]) -> BTreeSet<String> {
    fn walk(s: &egui::Shape, out: &mut BTreeSet<String>) {
        match s {
            egui::Shape::Text(t) => {
                let text = t.galley.text().trim();
                if !text.is_empty() {
                    out.insert(text.to_string());
                }
            }
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    for c in shapes {
        walk(&c.shape, &mut out);
    }
    out
}

/// A label as compared: without the "•" a section's title has when it is set
/// and the count in brackets ("Effects (2) •" is "Effects").
pub(super) fn normal(label: &str) -> String {
    let s = label.trim_end_matches('•').trim_end();
    let s = match (s.rfind(" ("), s.ends_with(')')) {
        (Some(i), true) if s[i + 2..s.len() - 1].chars().all(|c| c.is_ascii_digit()) => &s[..i],
        _ => s,
    };
    s.to_string()
}

/// The texts a frame of `draw` shows, on a window tall enough for everything.
pub(super) fn frame_texts(
    ctx: &egui::Context,
    t: &mut f64,
    draw: &mut dyn FnMut(&mut Ui),
) -> BTreeSet<String> {
    let mut all = BTreeSet::new();
    // A few frames: egui lays some things out on the second.
    for _ in 0..3 {
        *t += 1.0 / 60.0;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 9000.0))),
            time: Some(*t),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| draw(ui));
        out.textures_delta.clear();
        all = texts(&out.shapes);
    }
    all.into_iter().map(|s| normal(&s)).collect()
}

/// The baseline: each fixture's texts as the inspector drew them before it
/// was split into tabs (one long form), "fixture<TAB>text" a line. Written
/// once, from that form (commit b2af1a3's `write_the_baseline_when_asked`),
/// and never again: it is what the tabs are held to.
const BEFORE: &str = include_str!("before_tabs.txt");

fn baseline() -> BTreeMap<String, BTreeSet<String>> {
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for line in BEFORE.lines() {
        let line = line.trim_end_matches('\r');
        // (Values alone, "0.00" or "·", are not controls.)
        if let Some((k, v)) = line
            .split_once('\t')
            .filter(|(_, v)| v.chars().any(char::is_alphabetic))
        {
            out.entry(k.to_string()).or_default().insert(v.to_string());
        }
    }
    out
}

/// What the whole inspector shows of a fixture, tab after tab.
fn all_tabs(show: &mut Show, id: CueId) -> BTreeSet<String> {
    let ctx = egui::Context::default();
    let mut e = Engine::for_tests();
    let mut st = UiState {
        selected: Some(id),
        ..Default::default()
    };
    let mut t = 1.0;
    let mut all = BTreeSet::new();
    let ty = show.cue(id).unwrap().kind.cue_type();
    for tab in parts_of(ty) {
        st.inspector.set_tab(ty, *tab);
        all.extend(frame_texts(&ctx, &mut t, &mut |ui| {
            let mut actions = Vec::new();
            inspector(ui, show, &mut e, &mut st, &mut actions);
        }));
    }
    all
}

/// Texts the tabs say otherwise on purpose: the header's "🎬 Video cue" is
/// now its icon, then the cue's number and name, then "Video cue".
/// And a shader cue no longer shows an audio matrix it was given (by the
/// fixture: a shader has no sound, and its page never offered one).
fn said_otherwise(fixture: &str, text: &str) -> bool {
    let header = text.ends_with(" cue") && !text.starts_with(|c: char| c.is_alphanumeric());
    let shader_matrix = fixture == "shader" && ["2", "In 1", "In 2", "·"].contains(&text)
        || text.starts_with("Audio matrix") && fixture == "shader";
    header || shader_matrix
}

#[test]
fn every_control_drawn_before_the_tabs_is_in_some_tab() {
    let before = baseline();
    assert!(!before.is_empty(), "the baseline is there");
    let mut missing = Vec::new();
    for (name, mut show, id) in fixtures() {
        let Some(want) = before.get(name) else {
            panic!("no baseline for {name}");
        };
        let have = all_tabs(&mut show, id);
        for w in want {
            if !have.contains(w) && !said_otherwise(name, w) {
                missing.push(format!("{name}: {w}"));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "not in any tab:\n{}",
        missing.join("\n")
    );
}

/// A window drawn whole (`ui::draw`), frame after frame, on a clock of its own.
struct Win {
    ctx: egui::Context,
    e: Engine,
    t: f64,
    size: egui::Vec2,
}

impl Win {
    fn new(size: egui::Vec2) -> Win {
        Win {
            ctx: egui::Context::default(),
            e: Engine::for_tests(),
            t: 1.0,
            size,
        }
    }

    fn frame_with(
        &mut self,
        show: &mut Show,
        st: &mut UiState,
        events: Vec<egui::Event>,
        modifiers: egui::Modifiers,
    ) {
        self.t += 1.0 / 60.0;
        self.ctx.data_mut(|d| {
            d.remove::<Vec<(Part, Rect)>>(egui::Id::new("inspector_tabs"));
            d.remove::<Vec<(PropGroup, Rect)>>(egui::Id::new("paste_boxes"));
            d.remove::<Rect>(egui::Id::new("template_make"));
            d.remove::<Rect>(egui::Id::new("template_reset"));
        });
        // (Held keys reach egui as an event of their own, as egui-winit sends it.)
        let events = std::iter::once(egui::Event::ModifiersChanged(modifiers))
            .chain(events)
            .collect();
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.t),
            events,
            ..Default::default()
        };
        let e = &mut self.e;
        let mut out = self.ctx.run_ui(input, |ui| draw(ui, show, e, st));
        out.textures_delta.clear();
    }

    fn frame(&mut self, show: &mut Show, st: &mut UiState, events: Vec<egui::Event>) {
        self.frame_with(show, st, events, egui::Modifiers::NONE);
    }

    fn settle(&mut self, show: &mut Show, st: &mut UiState) {
        for _ in 0..3 {
            self.frame(show, st, vec![]);
        }
    }

    fn click(&mut self, show: &mut Show, st: &mut UiState, p: Pos2) {
        let b = |pressed| egui::Event::PointerButton {
            pos: p,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        self.frame(show, st, vec![egui::Event::PointerMoved(p)]);
        self.frame(show, st, vec![b(true)]);
        self.frame(show, st, vec![b(false)]);
        self.settle(show, st);
    }

    fn tabs(&self) -> Vec<(Part, Rect)> {
        self.ctx
            .data(|d| d.get_temp::<Vec<(Part, Rect)>>(egui::Id::new("inspector_tabs")))
            .unwrap_or_default()
    }

    fn tab_rect(&self, p: Part) -> Rect {
        self.tabs()
            .into_iter()
            .find(|t| t.0 == p)
            .unwrap_or_else(|| panic!("no {p:?} tab"))
            .1
    }

    fn rect(&self, name: &str) -> Rect {
        self.ctx
            .data(|d| d.get_temp::<Rect>(egui::Id::new(name)))
            .unwrap_or_else(|| panic!("no {name}"))
    }
}

fn three_cues() -> (Show, CueId, CueId, CueId) {
    let mut show = Show::default();
    let mut ids = Vec::new();
    for ty in [CueType::Video, CueType::Audio, CueType::Video] {
        let c = show.make_cue(ty, None, show.cues.len());
        ids.push(c.id);
        show.cues.push(c);
    }
    (show, ids[0], ids[1], ids[2])
}

#[test]
fn each_kind_has_its_tabs_and_the_chosen_one_is_kept_per_kind() {
    for modern in [false, true] {
        let (mut show, video, audio, video2) = three_cues();
        let mut st = UiState::default();
        st.prefs.new_layout = modern;
        st.selected = Some(video);
        let mut w = Win::new(vec2(1280.0, 760.0));
        w.settle(&mut show, &mut st);
        let names: Vec<Part> = w.tabs().iter().map(|t| t.0).collect();
        assert_eq!(names, parts_of(CueType::Video), "modern {modern}");
        // Geometry, by a click.
        w.click(&mut show, &mut st, w.tab_rect(Part::Geometry).center());
        assert_eq!(st.inspector.tab(CueType::Video), Part::Geometry);
        // A sound has no Geometry: Basics.
        st.selected = Some(audio);
        w.settle(&mut show, &mut st);
        let names: Vec<Part> = w.tabs().iter().map(|t| t.0).collect();
        assert_eq!(names, parts_of(CueType::Audio), "modern {modern}");
        assert!(!names.contains(&Part::Geometry));
        assert_eq!(st.inspector.tab(CueType::Audio), Part::Basics);
        w.click(&mut show, &mut st, w.tab_rect(Part::Levels).center());
        assert_eq!(st.inspector.tab(CueType::Audio), Part::Levels);
        // Back on a video (another one): Geometry still.
        st.selected = Some(video2);
        w.settle(&mut show, &mut st);
        assert_eq!(st.inspector.tab(CueType::Video), Part::Geometry);
        st.selected = Some(audio);
        w.settle(&mut show, &mut st);
        assert_eq!(st.inspector.tab(CueType::Audio), Part::Levels);
    }
}

#[test]
fn a_tab_the_kind_has_not_falls_back_to_basics() {
    let mut s = State::default();
    s.set_tab(CueType::Wait, Part::Geometry);
    assert_eq!(s.tab(CueType::Wait), Part::Basics);
    s.set_tab(CueType::Video, Part::Effects);
    assert_eq!(s.tab(CueType::Video), Part::Effects);
    assert_eq!(s.tab(CueType::Image), Part::Basics, "per kind");
}

#[test]
fn ctrl_and_a_digit_picks_a_tab_while_the_inspector_has_the_focus() {
    let (mut show, video, audio, _) = three_cues();
    let mut st = UiState {
        selected: Some(video),
        ..Default::default()
    };
    let mut w = Win::new(vec2(1280.0, 760.0));
    w.settle(&mut show, &mut st);
    let key = |key| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::COMMAND,
    };
    // Not clicked in yet: the keys are left alone.
    w.frame_with(
        &mut show,
        &mut st,
        vec![key(Key::Num2)],
        egui::Modifiers::COMMAND,
    );
    w.settle(&mut show, &mut st);
    assert_eq!(st.inspector.tab(CueType::Video), Part::Basics);
    // A click in the inspector (on its Basics tab) gives it the focus.
    w.click(&mut show, &mut st, w.tab_rect(Part::Basics).center());
    for (k, want) in [
        (Key::Num2, Part::Triggers),
        (Key::Num6, Part::Effects),
        (Key::Num4, Part::Levels),
    ] {
        w.frame_with(&mut show, &mut st, vec![key(k)], egui::Modifiers::COMMAND);
        w.settle(&mut show, &mut st);
        assert_eq!(st.inspector.tab(CueType::Video), want);
    }
    // A sound's fifth tab is Effects (it has no Geometry).
    st.selected = Some(audio);
    w.settle(&mut show, &mut st);
    w.frame_with(
        &mut show,
        &mut st,
        vec![key(Key::Num5)],
        egui::Modifiers::COMMAND,
    );
    w.settle(&mut show, &mut st);
    assert_eq!(st.inspector.tab(CueType::Audio), Part::Effects);
    // A click elsewhere (the cue list, far left) takes the focus away.
    w.click(&mut show, &mut st, pos2(5.0, 300.0));
    w.frame_with(
        &mut show,
        &mut st,
        vec![key(Key::Num1)],
        egui::Modifiers::COMMAND,
    );
    w.settle(&mut show, &mut st);
    assert_eq!(st.inspector.tab(CueType::Audio), Part::Effects);
}

#[test]
fn a_long_tab_scrolls_and_its_last_row_is_never_cut() {
    for modern in [false, true] {
        let mut show = Show::default();
        show.add_display();
        let mut c = show.make_cue(CueType::Video, None, 0);
        c.kind.media_mut().unwrap().effects = vec![
            Effect::new(EffectKind::VIDEO[0]),
            Effect::new(EffectKind::VIDEO[1]),
            Effect::new(EffectKind::AUDIO[0]),
        ];
        let id = c.id;
        show.cues.push(c);
        let mut st = UiState::default();
        st.prefs.new_layout = modern;
        st.selected = Some(id);
        st.inspector.set_tab(CueType::Video, Part::Effects);
        let mut w = Win::new(vec2(1280.0, 760.0));
        w.settle(&mut show, &mut st);
        let end = |w: &Win| {
            w.ctx
                .data(|d| d.get_temp::<(f32, Rect)>(egui::Id::new("inspector_end")))
                .unwrap()
        };
        let (bottom, clip) = end(&w);
        assert!(
            bottom > clip.bottom(),
            "modern {modern}: the tab is longer than the pane"
        );
        // Scrolled to its end: the whole of it is in sight, with room under the last row.
        let at = clip.center();
        for _ in 0..40 {
            w.frame(&mut show, &mut st, vec![egui::Event::PointerMoved(at)]);
            w.frame(
                &mut show,
                &mut st,
                vec![egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0.0, -200.0),
                    phase: egui::TouchPhase::Move,
                    modifiers: Default::default(),
                }],
            );
        }
        w.settle(&mut show, &mut st);
        let (bottom, clip) = end(&w);
        assert!(
            bottom <= clip.bottom() + 1.0,
            "modern {modern}: {bottom} under {clip:?}"
        );
    }
}

#[test]
fn ctrl_alt_c_and_v_copy_and_paste_properties_and_plain_ones_cues() {
    let show = Show::default();
    let st = UiState::default();
    let run = |events: Vec<egui::Event>, modifiers: egui::Modifiers| {
        let ctx = egui::Context::default();
        let events = std::iter::once(egui::Event::ModifiersChanged(modifiers))
            .chain(events)
            .collect();
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
            events,
            ..Default::default()
        };
        let mut actions = Vec::new();
        let mut out = ctx.run_ui(input, |ui| keyboard(ui.ctx(), &show, &st, &mut actions));
        out.textures_delta.clear();
        actions
    };
    let alt = egui::Modifiers::COMMAND | egui::Modifiers::ALT;
    // (egui sends Ctrl+Alt+C as a copy, with the keys held in the modifiers.)
    assert!(matches!(
        run(vec![egui::Event::Copy], alt)[..],
        [Action::Inspector(Do::CopyProperties(None))]
    ));
    assert!(matches!(
        run(vec![egui::Event::Paste("x".into())], alt)[..],
        [Action::Inspector(Do::AskPasteProperties)]
    ));
    assert!(matches!(
        run(vec![egui::Event::Copy], egui::Modifiers::COMMAND)[..],
        [Action::Copy]
    ));
    assert!(matches!(
        run(
            vec![egui::Event::Paste("x".into())],
            egui::Modifiers::COMMAND
        )[..],
        [Action::Paste]
    ));
    assert!(run(vec![egui::Event::Cut], alt).is_empty());
}

#[test]
fn paste_properties_asks_which_and_is_one_undo_step() {
    let mut show = Show::default();
    let mut ids = Vec::new();
    for ty in [CueType::Video, CueType::Image, CueType::Audio] {
        let c = show.make_cue(ty, None, show.cues.len());
        ids.push(c.id);
        show.cues.push(c);
    }
    let (video, image, audio) = (ids[0], ids[1], ids[2]);
    {
        let c = show.cues.iter_mut().find(|c| c.id == video).unwrap();
        c.notes = "pasted".into();
        let m = c.kind.media_mut().unwrap();
        m.layer = 5;
        m.fade_in = 3.0;
    }
    let mut st = UiState::default();
    let mut w = Win::new(vec2(1280.0, 760.0));
    st.selected = Some(video);
    w.settle(&mut show, &mut st);
    ui_apply(
        Action::Inspector(Do::CopyProperties(None)),
        &mut show,
        &mut w.e,
        &mut st,
    );
    st.select_many(vec![image, audio], audio);
    // Long enough for the history to have taken the show as it is.
    for _ in 0..60 {
        w.frame(&mut show, &mut st, vec![]);
    }
    let before = serde_json::to_string(&show).unwrap();
    ui_apply(
        Action::Inspector(Do::AskPasteProperties),
        &mut show,
        &mut w.e,
        &mut st,
    );
    w.settle(&mut show, &mut st);
    let boxes = |w: &Win| {
        w.ctx
            .data(|d| d.get_temp::<Vec<(PropGroup, Rect)>>(egui::Id::new("paste_boxes")))
            .unwrap_or_default()
    };
    let offered: Vec<PropGroup> = boxes(&w).iter().map(|b| b.0).collect();
    // A picture and a sound: Levels for the one, Geometry for the other
    // (and from a video, no text's Style).
    let all_but_style: Vec<PropGroup> = PropGroup::ALL
        .into_iter()
        .filter(|g| *g != PropGroup::Style)
        .collect();
    assert_eq!(offered, all_but_style, "every group applies to one of them");
    // Untick all but Geometry and Notes, then Paste.
    for g in all_but_style {
        if ![PropGroup::Geometry, PropGroup::Notes].contains(&g) {
            let r = boxes(&w).into_iter().find(|b| b.0 == g).unwrap().1;
            w.click(&mut show, &mut st, r.center());
        }
    }
    let paste = w.rect("paste_button");
    w.click(&mut show, &mut st, paste.center());
    assert!(!st.inspector.pasting, "the dialog is closed");
    let m = |show: &Show, id| show.cue(id).unwrap().kind.media().unwrap().clone();
    assert_eq!(m(&show, image).layer, 5, "geometry onto the picture");
    assert_eq!(m(&show, audio).layer, 0, "not onto the sound");
    assert_eq!(m(&show, image).fade_in, 1.0, "Time wasn't ticked");
    assert_eq!(show.cue(audio).unwrap().notes, "pasted");
    // Remembered for next time.
    let mut ticked = st.inspector.ticked.clone().unwrap();
    ticked.sort();
    assert_eq!(ticked, [PropGroup::Geometry, PropGroup::Notes]);
    // One undo puts all of it back.
    for _ in 0..60 {
        w.frame(&mut show, &mut st, vec![]);
    }
    ui_apply(Action::Undo, &mut show, &mut w.e, &mut st);
    assert_eq!(serde_json::to_string(&show).unwrap(), before);
}

#[test]
fn the_templates_page_makes_edits_and_resets_a_kinds_template() {
    for modern in [false, true] {
        let (mut show, video, _, _) = three_cues();
        let mut st = UiState::default();
        st.prefs.new_layout = modern;
        st.layout.open(crate::dock::Pane::Settings);
        st.settings_page = SettingsPage::Show;
        // Tall enough for the whole of the Show page.
        let mut w = Win::new(vec2(1280.0, 2400.0));
        w.settle(&mut show, &mut st);
        assert!(show.templates.is_empty());
        let make = w.rect("template_make");
        w.click(&mut show, &mut st, make.center());
        assert!(show.template(CueType::Video).is_some(), "modern {modern}");
        w.settle(&mut show, &mut st);
        // Its tabs are drawn.
        let names: Vec<Part> = w.tabs().iter().map(|t| t.0).collect();
        assert_eq!(names, parts_of(CueType::Video));
        // A cue made the template from its menu replaces it; Reset forgets it.
        ui_apply(
            Action::Inspector(Do::MakeTemplate(video)),
            &mut show,
            &mut w.e,
            &mut st,
        );
        assert_eq!(show.templates.len(), 1);
        w.settle(&mut show, &mut st);
        let reset = w.rect("template_reset");
        w.click(&mut show, &mut st, reset.center());
        assert!(show.templates.is_empty(), "modern {modern}");
    }
}

#[test]
fn a_template_hides_what_is_a_cues_own() {
    let (mut show, video, _, _) = three_cues();
    show.new_template(CueType::Video);
    let mut e = Engine::for_tests();
    let mut st = UiState::default();
    let ctx = egui::Context::default();
    let mut t = 1.0;
    let mut seen = BTreeSet::new();
    for tab in parts_of(CueType::Video) {
        st.inspector.set_tab(CueType::Video, *tab);
        seen.extend(frame_texts(&ctx, &mut t, &mut |ui| {
            let mut actions = Vec::new();
            templates_section(ui, &mut show, &mut e, &mut st, &mut actions);
        }));
    }
    for gone in ["Number", "Name", "File", "Browse…", "Hotkey", "MIDI note"] {
        assert!(!seen.contains(gone), "{gone} isn't a template's");
    }
    for kept in [
        "Layer", "Fade out", "Volume", "Pre-wait", "Effects", "Notes",
    ] {
        assert!(seen.contains(kept), "{kept} is");
    }
    let _ = video;
}

#[test]
fn every_kinds_template_draws_on_every_tab_with_nothing_that_acts_on_a_cue() {
    let mut show = Show::default();
    show.add_display();
    let mut e = Engine::for_tests();
    let mut st = UiState::default();
    let ctx = egui::Context::default();
    let mut t = 1.0;
    for ty in crate::show::props::TEMPLATE_KINDS {
        show.new_template(ty);
        st.inspector.template_kind = Some(ty);
        for tab in parts_of(ty) {
            st.inspector.set_tab(ty, *tab);
            let mut actions = Vec::new();
            let seen = frame_texts(&ctx, &mut t, &mut |ui| {
                templates_section(ui, &mut show, &mut e, &mut st, &mut actions);
            });
            for gone in ["Browse…", "Shader file", "Number", "Hotkey", "Put at ▸"] {
                assert!(!seen.contains(gone), "{ty:?} {tab:?}: {gone}");
            }
            assert!(actions.is_empty(), "{ty:?} {tab:?}: drawing asks nothing");
        }
    }
}

/// What `keyboard` asks for one frame of `events` with `modifiers` held,
/// and whether it put anything on the system clipboard.
fn keys_on(
    st: &UiState,
    events: Vec<egui::Event>,
    modifiers: egui::Modifiers,
) -> (Vec<Action>, bool) {
    keys_in(&Show::default(), st, events, modifiers)
}

fn keys_in(
    show: &Show,
    st: &UiState,
    events: Vec<egui::Event>,
    modifiers: egui::Modifiers,
) -> (Vec<Action>, bool) {
    let ctx = egui::Context::default();
    let events = std::iter::once(egui::Event::ModifiersChanged(modifiers))
        .chain(events)
        .collect();
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
        events,
        ..Default::default()
    };
    let mut actions = Vec::new();
    let mut out = ctx.run_ui(input, |ui| keyboard(ui.ctx(), show, st, &mut actions));
    out.textures_delta.clear();
    let copied = out
        .platform_output
        .commands
        .iter()
        .any(|c| matches!(c, egui::OutputCommand::CopyText(_)));
    (actions, copied)
}

fn key(k: Key, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::Key {
        key: k,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

#[test]
fn with_the_paste_dialog_open_esc_closes_it_and_nothing_edits_the_cues_behind() {
    let mut st = UiState::default();
    st.inspector.pasting = true;
    let none = egui::Modifiers::NONE;
    let cmd = egui::Modifiers::COMMAND;
    let (a, _) = keys_on(&st, vec![key(Key::Escape, none)], none);
    assert!(
        matches!(a[..], [Action::Inspector(Do::CancelPaste)]),
        "Esc closes it, no fade-out"
    );
    for (k, m) in [
        (Key::Delete, none),
        (Key::A, none),
        (Key::ArrowDown, none),
        (Key::ArrowUp, cmd),
        (Key::D, cmd),
        (Key::Z, cmd),
        (Key::Y, cmd),
    ] {
        let (a, _) = keys_on(&st, vec![key(k, m)], m);
        assert!(a.is_empty(), "{k:?} acts on nothing behind the dialog");
    }
    for e in [egui::Event::Cut, egui::Event::Paste("x".into())] {
        let (a, _) = keys_on(&st, vec![e], cmd);
        assert!(a.is_empty());
    }
    // GO is GO.
    let (a, _) = keys_on(&st, vec![key(Key::Space, none)], none);
    assert!(matches!(a[..], [Action::Space(_)]));
    let (a, _) = keys_on(&st, vec![key(Key::Num0, none)], none);
    assert!(matches!(a[..], [Action::Go]));
    // Closed: Esc is the fade-out as ever.
    st.inspector.pasting = false;
    let (a, _) = keys_on(&st, vec![key(Key::Escape, none)], none);
    assert!(matches!(a[..], [Action::Panic]));
}

#[test]
fn ctrl_alt_x_leaves_the_system_clipboard_alone() {
    let st = UiState::default();
    let alt = egui::Modifiers::COMMAND | egui::Modifiers::ALT;
    let (a, copied) = keys_on(&st, vec![egui::Event::Cut], alt);
    assert!(a.is_empty() && !copied);
    let (_, copied) = keys_on(&st, vec![egui::Event::Copy], alt);
    assert!(copied, "a copy of properties does put some text there");
}

#[test]
fn opening_a_show_or_a_new_one_closes_the_dialog_and_keeps_the_copy() {
    let (mut show, video, _, _) = three_cues();
    let mut e = Engine::for_tests();
    let mut st = UiState {
        selected: Some(video),
        ..Default::default()
    };
    ui_apply(
        Action::Inspector(Do::CopyProperties(None)),
        &mut show,
        &mut e,
        &mut st,
    );
    ui_apply(
        Action::Inspector(Do::AskPasteProperties),
        &mut show,
        &mut e,
        &mut st,
    );
    assert!(st.inspector.pasting && st.inspector.has_copied());
    super::super::load_into(Show::default(), None, &mut show, &mut e, &mut st);
    assert!(!st.inspector.pasting, "the dialog closes");
    assert!(
        st.inspector.has_copied(),
        "the copy is kept, to paste into this show"
    );
}

/// A show with a video on the second display and a picture on the first,
/// the same ids in every copy of it.
fn routed() -> (Show, CueId, CueId) {
    let mut show = Show::default();
    let second = show.add_display();
    let v = show.make_cue(CueType::Video, None, 0);
    let p = show.make_cue(CueType::Image, None, 1);
    let (vid, pid) = (v.id, p.id);
    show.cues.push(v);
    show.cues.push(p);
    show.cues[0].kind.media_mut().unwrap().output = Some(second);
    (show, vid, pid)
}

fn paste_geometry(show: &mut Show, e: &mut Engine, st: &mut UiState, onto: CueId) {
    st.selected = Some(onto);
    ui_apply(
        Action::Inspector(Do::PasteProperties(vec![PropGroup::Geometry])),
        show,
        e,
        st,
    );
}

#[test]
fn a_copy_lives_through_a_test_and_another_show_keeps_its_own_routing() {
    let (mut show, video, picture) = routed();
    let second = show.outputs[1].id;
    let mut e = Engine::for_tests();
    let mut st = UiState {
        selected: Some(video),
        ..Default::default()
    };
    ui_apply(
        Action::Inspector(Do::CopyProperties(None)),
        &mut show,
        &mut e,
        &mut st,
    );
    // A Test Mode test, and back: the same show.
    let stash = st.begin_test(&mut show, &mut e, Show::default());
    st.end_test(&mut show, &mut e, stash);
    paste_geometry(&mut show, &mut e, &mut st, picture);
    let out = |show: &Show| show.cue(picture).unwrap().kind.media().unwrap().output;
    assert_eq!(
        out(&show),
        Some(second),
        "the same show: the display is pasted"
    );
    // Another show with the same ids: it keeps its own.
    let (other, _, _) = routed();
    super::super::load_into(other, None, &mut show, &mut e, &mut st);
    let first = show.outputs[0].id;
    paste_geometry(&mut show, &mut e, &mut st, picture);
    assert_eq!(out(&show), Some(first), "another show: its own display");
}

#[test]
fn a_show_taken_from_the_network_is_another_show_for_the_copy() {
    let (mut show, video, picture) = routed();
    let mut e = Engine::for_tests();
    let mut st = UiState {
        selected: Some(video),
        ..Default::default()
    };
    ui_apply(
        Action::Inspector(Do::CopyProperties(None)),
        &mut show,
        &mut e,
        &mut st,
    );
    ui_apply(
        Action::Inspector(Do::AskPasteProperties),
        &mut show,
        &mut e,
        &mut st,
    );
    assert!(st.inspector.pasting);
    st.took_synced_show(&show, &mut e);
    assert!(!st.inspector.pasting, "the show taken closes the dialog");
    paste_geometry(&mut show, &mut e, &mut st, picture);
    let first = show.outputs[0].id;
    assert_eq!(
        show.cue(picture).unwrap().kind.media().unwrap().output,
        Some(first)
    );
}

#[test]
fn show_mode_and_a_test_close_the_dialog() {
    let (mut show, video, _) = routed();
    let mut e = Engine::for_tests();
    let mut st = UiState {
        selected: Some(video),
        ..Default::default()
    };
    ui_apply(
        Action::Inspector(Do::CopyProperties(None)),
        &mut show,
        &mut e,
        &mut st,
    );
    let ask = |show: &mut Show, e: &mut Engine, st: &mut UiState| {
        ui_apply(Action::Inspector(Do::AskPasteProperties), show, e, st);
        assert!(st.inspector.pasting);
    };
    ask(&mut show, &mut e, &mut st);
    super::super::set_show_mode(&mut st, &mut e, true);
    assert!(!st.inspector.pasting, "show mode closes it");
    super::super::set_show_mode(&mut st, &mut e, false);
    ask(&mut show, &mut e, &mut st);
    let stash = st.begin_test(&mut show, &mut e, Show::default());
    assert!(!st.inspector.pasting, "a test closes it");
    st.end_test(&mut show, &mut e, stash);
}

#[test]
fn hotkeys_work_behind_the_dialog_and_copy_does_not() {
    let (mut show, video, _) = routed();
    show.cues[0].hotkey = Some("Q".into());
    let mut st = UiState::default();
    st.inspector.pasting = true;
    let none = egui::Modifiers::NONE;
    let (a, _) = keys_in(&show, &st, vec![key(Key::Q, none)], none);
    assert!(
        matches!(a[..], [Action::FireCue(id)] if id == video),
        "a hotkey fires"
    );
    // (Show mode closes the dialog, so the presenter's keys never meet it;
    // should both be so, they still go through: a safety net.)
    st.show_mode = true;
    let (a, _) = keys_in(&show, &st, vec![key(Key::ArrowRight, none)], none);
    assert!(
        matches!(a[..], [Action::Remote(_)]),
        "the presenter's forward"
    );
    st.show_mode = false;
    for m in [
        egui::Modifiers::COMMAND,
        egui::Modifiers::COMMAND | egui::Modifiers::ALT,
    ] {
        let (a, copied) = keys_in(&show, &st, vec![egui::Event::Copy], m);
        assert!(a.is_empty() && !copied, "no copy behind the dialog");
    }
}

#[test]
fn the_dialog_opens_in_the_window_that_asked() {
    let (mut show, video, _) = routed();
    let mut e = Engine::for_tests();
    let mut st = UiState {
        selected: Some(video),
        ..Default::default()
    };
    ui_apply(
        Action::Inspector(Do::CopyProperties(None)),
        &mut show,
        &mut e,
        &mut st,
    );
    st.layout.pop_out(crate::dock::Pane::Inspector);
    let pop = egui::Context::default();
    let main = egui::Context::default();
    let alt = egui::Modifiers::COMMAND | egui::Modifiers::ALT;
    let boxes = |ctx: &egui::Context| {
        ctx.data(|d| d.get_temp::<Vec<(PropGroup, Rect)>>(egui::Id::new("paste_boxes")))
            .is_some_and(|b| !b.is_empty())
    };
    let mut t = 1.0;
    let mut run = |ctx: &egui::Context,
                   popout: bool,
                   events: Vec<egui::Event>,
                   show: &mut Show,
                   e: &mut Engine,
                   st: &mut UiState| {
        t += 1.0 / 60.0;
        ctx.data_mut(|d| d.remove::<Vec<(PropGroup, Rect)>>(egui::Id::new("paste_boxes")));
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 700.0))),
            time: Some(t),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            if popout {
                super::super::draw_popout(ui, crate::dock::Pane::Inspector, show, e, st)
            } else {
                draw(ui, show, e, st)
            }
        });
        out.textures_delta.clear();
    };
    // Ctrl+Alt+V in the pop-out.
    run(
        &pop,
        true,
        vec![
            egui::Event::ModifiersChanged(alt),
            egui::Event::Paste("x".into()),
        ],
        &mut show,
        &mut e,
        &mut st,
    );
    for _ in 0..3 {
        run(&main, false, vec![], &mut show, &mut e, &mut st);
        run(&pop, true, vec![], &mut show, &mut e, &mut st);
    }
    assert!(st.inspector.pasting);
    assert!(boxes(&pop), "drawn in the pop-out");
    run(&main, false, vec![], &mut show, &mut e, &mut st);
    assert!(!boxes(&main), "not in the main window");
    // Docked back: the main window has it.
    st.layout.dock_back(crate::dock::Pane::Inspector);
    for _ in 0..3 {
        run(&main, false, vec![], &mut show, &mut e, &mut st);
    }
    assert!(boxes(&main));
}

#[test]
fn an_images_hold_for_says_that_zero_holds_it_until_stopped() {
    const NOTE: &str = "0 holds it until stopped";
    let time_tab = |name: &str| {
        let (_, mut show, id) = fixtures().into_iter().find(|f| f.0 == name).unwrap();
        let ctx = egui::Context::default();
        let mut e = Engine::for_tests();
        let mut st = UiState {
            selected: Some(id),
            ..Default::default()
        };
        let ty = show.cue(id).unwrap().kind.cue_type();
        st.inspector.set_tab(ty, crate::show::props::Part::Time);
        let mut t = 1.0;
        frame_texts(&ctx, &mut t, &mut |ui| {
            let mut actions = Vec::new();
            inspector(ui, &mut show, &mut e, &mut st, &mut actions);
        })
    };
    let image = time_tab("image");
    assert!(image.contains("Hold for"), "{image:?}");
    assert!(image.contains(NOTE), "{image:?}");
    // The other cues held for a time don't claim it.
    let text = time_tab("text");
    assert!(text.contains("Hold for"), "{text:?}");
    assert!(!text.contains(NOTE), "{text:?}");
}
