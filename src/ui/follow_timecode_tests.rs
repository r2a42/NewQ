//! LTC's settings in a cue's inspector, in the whole window at 1280×760 in
//! both interfaces, driven with the mouse and the keys: a timeline group's
//! "Follows timecode" (ticked, its start typed as a timecode, its "Then"
//! chosen, unticked again: the show then written as before), and a timecode
//! cue sending LTC (its output's channel and drop frame).

use super::timeline::{CODE_AT_START, FOLLOWS_TIMECODE};
use crate::engine::Engine;
use crate::show::{CueKind, CueType, GroupMode, Show, TimelineSettings};
use crate::timeline::{CodeStops, FollowTimecode};
use crate::ui::{UiState, draw};
use egui::{Event, Key, PointerButton, Pos2, RawInput, Rect, vec2};

const SIZE: egui::Vec2 = vec2(1280.0, 760.0);

struct Win {
    ctx: egui::Context,
    e: Engine,
    t: f64,
    spots: Vec<(String, Pos2)>,
}

impl Win {
    fn new(show: &mut Show, st: &mut UiState) -> Win {
        let mut w = Win {
            ctx: egui::Context::default(),
            e: Engine::for_tests(),
            t: 1.0,
            spots: Vec::new(),
        };
        w.settle(show, st);
        w
    }

    fn frame(&mut self, show: &mut Show, st: &mut UiState, events: Vec<Event>) {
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
        self.spots = out
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some((
                    t.galley.text().to_string(),
                    t.pos + t.galley.rect.center().to_vec2(),
                )),
                _ => None,
            })
            .collect();
    }

    fn settle(&mut self, show: &mut Show, st: &mut UiState) {
        for _ in 0..3 {
            self.frame(show, st, vec![]);
        }
    }

    fn has(&self, words: &str) -> bool {
        self.spots.iter().any(|(t, _)| t == words)
    }

    fn at(&self, words: &str) -> Pos2 {
        self.spots
            .iter()
            .rev()
            .find(|(t, _)| t == words)
            .map(|(_, p)| *p)
            .unwrap_or_else(|| {
                panic!(
                    "no {words:?} in {:?}",
                    self.spots.iter().map(|s| &s.0).collect::<Vec<_>>()
                )
            })
    }

    fn click(&mut self, show: &mut Show, st: &mut UiState, words: &str) {
        let p = self.at(words);
        assert!(
            Rect::from_min_size(Pos2::ZERO, SIZE).contains(p),
            "{words} is in the window"
        );
        let b = |pressed| Event::PointerButton {
            pos: p,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        self.frame(show, st, vec![Event::PointerMoved(p)]);
        self.frame(show, st, vec![b(true)]);
        self.frame(show, st, vec![b(false)]);
        self.settle(show, st);
    }

    /// Turns the wheel over the text `words` (the inspector scrolls).
    fn wheel(&mut self, show: &mut Show, st: &mut UiState, words: &str, down: f32) {
        let p = self.at(words);
        self.frame(show, st, vec![Event::PointerMoved(p)]);
        self.frame(
            show,
            st,
            vec![Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, down),
                phase: egui::TouchPhase::Move,
                modifiers: Default::default(),
            }],
        );
        for _ in 0..30 {
            self.frame(show, st, vec![]);
        }
    }

    fn key(&mut self, show: &mut Show, st: &mut UiState, key: Key) {
        let k = |pressed| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Default::default(),
        };
        self.frame(show, st, vec![k(true), k(false)]);
        self.settle(show, st);
    }
}

fn settings(show: &Show) -> Option<&TimelineSettings> {
    show.cues.iter().find_map(|c| match &c.kind {
        CueKind::Group(g) if g.mode == GroupMode::Timeline => g.timeline.as_ref(),
        _ => None,
    })
}

fn follow(show: &Show) -> Option<&FollowTimecode> {
    settings(show)?.timecode.as_ref()
}

#[test]
fn a_timeline_group_is_set_to_follow_timecode_with_the_mouse_in_both_interfaces() {
    for modern in [false, true] {
        let mut show = Show::default();
        let mut g = show.make_cue(CueType::Group, None, 0);
        let id = g.id;
        if let CueKind::Group(gc) = &mut g.kind {
            gc.mode = GroupMode::Timeline;
            gc.timeline = Some(TimelineSettings::for_editor());
        }
        show.cues.push(g);
        let mut t = show.make_cue(CueType::Text, None, 1);
        t.parent = Some(id);
        show.cues.push(t);
        let before = serde_json::to_string(&show).unwrap();
        let mut st = UiState::default();
        st.prefs.new_layout = modern;
        st.selected = Some(id);
        let mut w = Win::new(&mut show, &mut st);
        assert!(!w.has(CODE_AT_START), "modern {modern}: nothing while off");
        w.click(&mut show, &mut st, FOLLOWS_TIMECODE);
        assert_eq!(
            follow(&show),
            Some(&FollowTimecode::default()),
            "modern {modern}"
        );
        // Further down the inspector, a little at a time, until the last row
        // is in view.
        for _ in 0..20 {
            if w.has("Then") && w.at("Then").y < SIZE.y - 30.0 {
                break;
            }
            w.wheel(&mut show, &mut st, CODE_AT_START, -40.0);
        }
        for words in [
            CODE_AT_START,
            "Freewheel",
            "Then",
            "00:00:00",
            "2.0",
            "Pause",
        ] {
            assert!(w.has(words), "modern {modern}: {words:?}: {:?}", w.spots);
        }
        // The code at its start, typed: 01:00:00 (the usual hour's offset).
        w.click(&mut show, &mut st, "00:00:00");
        w.frame(&mut show, &mut st, vec![Event::Text("01:00:00".into())]);
        w.key(&mut show, &mut st, Key::Enter);
        assert_eq!(
            follow(&show).map(|f| f.offset),
            Some(-3600.0),
            "modern {modern}: {:?}",
            w.spots
        );
        assert!(w.has("01:00:00"), "modern {modern}");
        // Then: carry on.
        w.click(&mut show, &mut st, "Pause");
        w.click(&mut show, &mut st, "Carry on");
        assert_eq!(
            follow(&show).map(|f| f.then),
            Some(CodeStops::CarryOn),
            "modern {modern}"
        );
        // Unticked: the show is as it was.
        w.click(&mut show, &mut st, FOLLOWS_TIMECODE);
        assert_eq!(follow(&show), None, "modern {modern}");
        assert_eq!(
            serde_json::to_string(&show).unwrap(),
            before,
            "modern {modern}"
        );
    }
}

#[test]
fn the_code_at_the_start_reads_and_prints_as_a_clock() {
    use super::timeline::{clock_text, parse_clock};
    assert_eq!(clock_text(3600.0), "01:00:00");
    assert_eq!(clock_text(3725.5), "01:02:05.50");
    assert_eq!(clock_text(f64::NAN), "00:00:00");
    assert_eq!(parse_clock("01:00:00", 25), Some(3600.0));
    assert_eq!(parse_clock(" 1:02:05.5 ", 25), Some(3725.5));
    assert_eq!(parse_clock("59:30", 25), Some(3570.0));
    assert_eq!(parse_clock("90", 25), Some(90.0));
    // With frames, at the rate coming in.
    let near = |t: &str, fps: u32, want: f64| {
        let got = parse_clock(t, fps).unwrap();
        assert!((got - want).abs() < 1e-9, "{t}: {got}");
    };
    near("01:00:00:12", 25, 3600.48);
    near("01:00:00:15", 30, 3600.5);
    assert_eq!(parse_clock("10:00:00:00", 24), Some(36_000.0));
    // That is the timeline's 0 exactly at that code.
    let f = crate::timeline::FollowTimecode {
        offset: -parse_clock("01:00:00:12", 25).unwrap(),
        ..Default::default()
    };
    let at = crate::timecode::Timecode::new(1, 0, 0, 12);
    assert!(f.clock_at(at, crate::timecode::Rate::Fps25, false).abs() < 1e-6);
    for bad in [
        "",
        "a:b",
        "-5",
        "25:00:00",
        "inf",
        "1:2:3:25",
        "1:2:3:x",
        "1:2:3:4:5",
        "1.5:0:0:0",
    ] {
        assert_eq!(parse_clock(bad, 25), None, "{bad}");
    }
}

#[test]
fn a_timecode_cue_is_set_to_send_ltc_with_the_mouse_in_both_interfaces() {
    use crate::show::TimecodeSends;
    use crate::timecode::Rate;
    let tc = |show: &Show| -> crate::show::TimecodeCue {
        show.cues
            .iter()
            .find_map(|c| match &c.kind {
                CueKind::Timecode(t) => Some(t.clone()),
                _ => None,
            })
            .expect("a timecode cue")
    };
    for modern in [false, true] {
        let mut show = Show::default();
        let c = show.make_cue(CueType::Timecode, None, 0);
        let id = c.id;
        show.cues.push(c);
        let before = serde_json::to_string(&show).unwrap();
        let mut st = UiState::default();
        st.prefs.new_layout = modern;
        st.selected = Some(id);
        let mut w = Win::new(&mut show, &mut st);
        let reveal = |w: &mut Win, show: &mut Show, st: &mut UiState, words: &str| {
            for _ in 0..20 {
                if w.has(words) && w.at(words).y < SIZE.y - 30.0 {
                    return;
                }
                w.wheel(show, st, "Sends", -40.0);
            }
        };
        reveal(&mut w, &mut show, &mut st, "Rate");
        assert!(!w.has("LTC channel"), "modern {modern}: MTC alone at first");
        w.click(&mut show, &mut st, "MIDI Time Code");
        w.click(&mut show, &mut st, "Both");
        assert_eq!(tc(&show).sends, TimecodeSends::Both, "modern {modern}");
        reveal(&mut w, &mut show, &mut st, "LTC level");
        for words in [
            "MIDI output",
            "LTC audio output",
            "LTC channel",
            "LTC level",
        ] {
            assert!(w.has(words), "modern {modern}: {words:?}");
        }
        // 29.97 counts drop frame when ticked.
        reveal(&mut w, &mut show, &mut st, "Rate");
        w.click(&mut show, &mut st, Rate::default().label());
        w.click(&mut show, &mut st, Rate::Fps2997.label());
        assert_eq!(tc(&show).rate, Rate::Fps2997, "modern {modern}");
        reveal(&mut w, &mut show, &mut st, "Drop frame");
        w.click(&mut show, &mut st, "Drop frame");
        assert!(tc(&show).drop_frame, "modern {modern}");
        // Back to MIDI Time Code alone at 25: nothing of LTC written.
        w.click(&mut show, &mut st, "Drop frame");
        w.click(&mut show, &mut st, Rate::Fps2997.label());
        w.click(&mut show, &mut st, Rate::default().label());
        w.click(&mut show, &mut st, "Both");
        w.click(&mut show, &mut st, "MIDI Time Code");
        assert!(!w.has("LTC channel"), "modern {modern}");
        assert_eq!(
            serde_json::to_string(&show).unwrap(),
            before,
            "modern {modern}"
        );
    }
}
