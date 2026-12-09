//! Sound placed in the room in the whole window at 1280×760, in both
//! interfaces, driven with the mouse: speakers added and dragged on an audio
//! output's plan, a bus placed in the room, a cue's place dragged, a fade
//! cue moving it.

use crate::dock::Pane;
use crate::engine::Engine;
use crate::media::audio::MixPlan;
use crate::show::{CueKind, CueType, Show};
use crate::ui::audio_buses::{control, control_full, forget_controls};
use crate::ui::{SettingsPage, UiState, draw};
use egui::{Event, PointerButton, Pos2, RawInput, Rect, vec2};

const SIZE: egui::Vec2 = vec2(1280.0, 760.0);

struct Win {
    ctx: egui::Context,
    e: Engine,
    t: f64,
}

impl Win {
    fn new() -> Win {
        Win {
            ctx: egui::Context::default(),
            e: Engine::for_tests(),
            t: 1.0,
        }
    }

    fn frame(&mut self, show: &mut Show, st: &mut UiState, events: Vec<Event>) {
        self.t += 1.0 / 60.0;
        forget_controls(&self.ctx);
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SIZE)),
            time: Some(self.t),
            events,
            ..Default::default()
        };
        let e = &mut self.e;
        let mut out = self.ctx.run_ui(input, |ui| draw(ui, show, e, st));
        out.textures_delta.clear();
    }

    fn settle(&mut self, show: &mut Show, st: &mut UiState) {
        for _ in 0..3 {
            self.frame(show, st, vec![]);
        }
    }

    /// Where control `name` is, scrolled into sight (the wheel turned over
    /// the part of the window nearest it).
    fn reveal(&mut self, show: &mut Show, st: &mut UiState, name: &str) -> Rect {
        let window = Rect::from_min_size(Pos2::ZERO, SIZE);
        for i in 0..60 {
            let Some(r) = control(&self.ctx, name) else {
                break;
            };
            if window.shrink(4.0).contains_rect(r) && r.is_positive() {
                return r;
            }
            // Over the area that holds it: the part of it in sight is `r`
            // (empty, or upside down, when it is out of sight).
            let full = control_full(&self.ctx, name).unwrap_or(r);
            let y = full.center().y;
            let down = y > r.max.y;
            let y = if down {
                r.max.y - 10.0
            } else if y < r.min.y {
                r.min.y + 10.0
            } else {
                y
            };
            let at = window.shrink(20.0).clamp(Pos2::new(full.center().x, y));
            let delta = if i < 40 {
                if down { -60.0 } else { 60.0 }
            } else {
                -60.0
            };
            self.frame(show, st, vec![Event::PointerMoved(at)]);
            self.frame(
                show,
                st,
                vec![Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0.0, delta),
                    phase: egui::TouchPhase::Move,
                    modifiers: Default::default(),
                }],
            );
            self.settle(show, st);
        }
        control(&self.ctx, name)
            .filter(|r| window.contains_rect(*r) && r.is_positive())
            .unwrap_or_else(|| panic!("{name} isn't in sight"))
    }

    fn press(&mut self, show: &mut Show, st: &mut UiState, name: &str) {
        let p = self.reveal(show, st, name).center();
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

    /// Drag control `name` by `dx` points.
    fn drag(&mut self, show: &mut Show, st: &mut UiState, name: &str, dx: f32) {
        let from = self.reveal(show, st, name).center();
        let b = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        self.frame(show, st, vec![Event::PointerMoved(from)]);
        self.frame(show, st, vec![b(from, true)]);
        for i in 1..=8 {
            let p = from + vec2(dx * i as f32 / 8.0, 0.0);
            self.frame(show, st, vec![Event::PointerMoved(p)]);
        }
        self.frame(show, st, vec![b(from + vec2(dx, 0.0), false)]);
        self.settle(show, st);
    }
}

fn audio_page(modern: bool, show: &mut Show) -> (Win, UiState) {
    let mut st = UiState::default();
    st.prefs.new_layout = modern;
    st.layout.open(Pane::Settings);
    st.settings_page = SettingsPage::Audio;
    let mut w = Win::new();
    w.settle(show, &mut st);
    (w, st)
}

fn speaker(channel: u16, x: f32) -> crate::show::Speaker {
    crate::show::Speaker {
        channel,
        at: [x, 2.0, 0.0],
        name: String::new(),
    }
}

#[test]
fn speakers_are_added_and_dragged_on_the_plan_and_a_bus_placed_in_the_room_by_mouse() {
    for modern in [false, true] {
        let mut show = Show::default();
        show.add_audio_output();
        let (mut w, mut st) = audio_page(modern, &mut show);
        w.press(&mut show, &mut st, "Audio 1 ▸ Speakers");
        w.press(&mut show, &mut st, "Audio 1 ▸ + Add speaker");
        w.press(&mut show, &mut st, "Audio 1 ▸ + Add speaker");
        let sp = &show.audio_outputs[0].speakers;
        assert_eq!(sp.len(), 2, "modern {modern}");
        assert_eq!((sp[0].channel, sp[1].channel), (0, 1));
        let before = sp[0].at;
        // Dragged to the right on the plan: further across, no deeper.
        w.drag(&mut show, &mut st, "Audio 1 ▸ 1", 40.0);
        let after = show.audio_outputs[0].speakers[0].at;
        assert!(
            after[0] > before[0] + 0.3,
            "modern {modern}: {before:?} -> {after:?}"
        );
        assert!(
            (after[2] - before[2]).abs() < 0.05,
            "{before:?} -> {after:?}"
        );
        assert_eq!(after[1], before[1], "the height is the table's");
        // Its height in the table.
        w.drag(&mut show, &mut st, "Audio 1 ▸ speaker 2 ▸ y", 30.0);
        assert!(
            show.audio_outputs[0].speakers[1].at[1] > 2.0,
            "modern {modern}"
        );
        // A bus, placed in the room, panning by direction.
        w.press(&mut show, &mut st, "Buses ▸ + Add bus");
        assert!(MixPlan::of(&show).buses[0].matrix.len() == 2);
        w.press(&mut show, &mut st, "Bus 1 ▸ Placed in the room");
        let b = show.audio_buses[0].id;
        assert!(show.bus(b).unwrap().placed.is_some(), "modern {modern}");
        w.press(&mut show, &mut st, "Bus 1 ▸ Panning");
        w.press(&mut show, &mut st, "Bus 1 ▸ Panning ▸ By direction (VBAP)");
        assert_eq!(
            show.bus(b).unwrap().placed.as_ref().unwrap().panning,
            crate::show::Panning::Vbap,
            "modern {modern}"
        );
        let plan = MixPlan::of(&show);
        assert!(plan.buses[0].placed && plan.buses[0].width == 2);
        // Taken out of the room again.
        w.press(&mut show, &mut st, "Bus 1 ▸ Placed in the room");
        assert!(show.bus(b).unwrap().placed.is_none(), "modern {modern}");
    }
}

#[test]
fn a_cues_place_is_dragged_and_a_fade_cue_moves_it_by_mouse() {
    for modern in [false, true] {
        let mut show = Show::default();
        show.add_audio_output();
        show.audio_outputs[0].speakers = vec![speaker(0, -3.0), speaker(1, 3.0)];
        let b = show.add_bus();
        show.bus_mut(b).unwrap().placed = Some(crate::show::Placed::default());
        let mut sound = show.make_cue(CueType::Audio, None, 0);
        let sid = sound.id;
        sound.kind.media_mut().unwrap().audio_bus = Some(b);
        show.cues.push(sound);
        let mut fade = show.make_cue(CueType::Fade, None, 1);
        let fid = fade.id;
        if let CueKind::Fade(f) = &mut fade.kind {
            f.target = Some(sid);
        }
        show.cues.push(fade);
        let mut st = UiState::default();
        st.prefs.new_layout = modern;
        st.selected = Some(sid);
        // (Where the sound is: on the inspector's Levels tab, a cue's and a fade's.)
        st.inspector
            .set_tab(CueType::Audio, crate::show::props::Part::Levels);
        st.inspector
            .set_tab(CueType::Fade, crate::show::props::Part::Levels);
        let mut w = Win::new();
        w.settle(&mut show, &mut st);
        // Not placed yet: at 0, 0, 0; dragged to the right.
        assert_eq!(show.cue(sid).unwrap().kind.media().unwrap().place, None);
        w.drag(&mut show, &mut st, "Cue ▸ Place ▸ This cue", 50.0);
        let p = show.cue(sid).unwrap().kind.media().unwrap().place;
        assert!(p.is_some_and(|p| p.at[0] > 0.5), "modern {modern}: {p:?}");
        // Its spread, by its number.
        w.drag(&mut show, &mut st, "Cue ▸ Place ▸ Spread", 20.0);
        let p = show.cue(sid).unwrap().kind.media().unwrap().place.unwrap();
        assert!(p.spread > 0.0, "modern {modern}: {p:?}");
        // The fade cue: its sound moved to the left.
        st.selected = Some(fid);
        w.settle(&mut show, &mut st);
        w.press(&mut show, &mut st, "Fade ▸ Move in the room");
        w.drag(&mut show, &mut st, "Fade ▸ Place ▸ To", -120.0);
        let CueKind::Fade(f) = &show.cue(fid).unwrap().kind else {
            panic!("a fade cue")
        };
        let x = f.place.x.expect("a place to go to");
        assert!(
            x < p.at[0] - 1.0,
            "modern {modern}: {:?} from {p:?}",
            f.place
        );
        assert_eq!(
            (f.place.y, f.place.spread),
            (None, None),
            "only what the plan moves (x and z) is set"
        );
        // Only x: z unticked.
        w.press(&mut show, &mut st, "Fade ▸ Place ▸ z moves");
        let CueKind::Fade(f) = &show.cue(fid).unwrap().kind else {
            panic!("a fade cue")
        };
        assert_eq!(
            f.place.parts().map(|v| v.is_some()),
            [true, false, false, false],
            "modern {modern}: {:?}",
            f.place
        );
        // Its spread ticked: from the target's own, then changed.
        w.press(&mut show, &mut st, "Fade ▸ Place ▸ Spread moves");
        w.drag(&mut show, &mut st, "Fade ▸ Place ▸ Spread", 40.0);
        let CueKind::Fade(f) = &show.cue(fid).unwrap().kind else {
            panic!("a fade cue")
        };
        assert!(
            f.place.spread.is_some_and(|s| s > p.spread),
            "{:?}",
            f.place
        );
        // And off again.
        w.press(&mut show, &mut st, "Fade ▸ Move in the room");
        let CueKind::Fade(f) = &show.cue(fid).unwrap().kind else {
            panic!("a fade cue")
        };
        assert!(f.place.is_empty(), "modern {modern}");
    }
}

/// Looking at a fade cue that moves only x writes nothing: the show is the
/// same, byte for byte (its other parts aren't filled in).
#[test]
fn viewing_a_fade_cue_that_moves_only_x_leaves_the_show_as_it_was() {
    for modern in [false, true] {
        let mut show = Show::default();
        show.add_audio_output();
        show.audio_outputs[0].speakers = vec![speaker(0, -3.0), speaker(1, 3.0)];
        let b = show.add_bus();
        show.bus_mut(b).unwrap().placed = Some(crate::show::Placed::default());
        let mut sound = show.make_cue(CueType::Audio, None, 0);
        let sid = sound.id;
        sound.kind.media_mut().unwrap().audio_bus = Some(b);
        show.cues.push(sound);
        let mut fade = show.make_cue(CueType::Fade, None, 1);
        let fid = fade.id;
        if let CueKind::Fade(f) = &mut fade.kind {
            f.target = Some(sid);
            f.place.x = Some(2.0);
        }
        show.cues.push(fade);
        let before = serde_json::to_string(&show).unwrap();
        let mut st = UiState::default();
        st.prefs.new_layout = modern;
        st.selected = Some(fid);
        st.inspector
            .set_tab(CueType::Fade, crate::show::props::Part::Levels);
        let mut w = Win::new();
        w.settle(&mut show, &mut st);
        w.settle(&mut show, &mut st);
        assert!(
            control(&w.ctx, "Fade ▸ Place ▸ x").is_some(),
            "modern {modern}: the fade's place is shown"
        );
        assert_eq!(
            serde_json::to_string(&show).unwrap(),
            before,
            "modern {modern}"
        );
    }
}

/// Two speakers close together on the plan (their grips overlap): a drag
/// started on one moves that one, not the one drawn over it.
#[test]
fn a_drag_on_stacked_speakers_takes_the_one_nearest_the_pointer() {
    for modern in [false, true] {
        let mut show = Show::default();
        show.add_audio_output();
        show.audio_outputs[0].speakers = vec![speaker(0, 0.0), speaker(1, 0.12)];
        let (mut w, mut st) = audio_page(modern, &mut show);
        w.press(&mut show, &mut st, "Audio 1 ▸ Speakers");
        w.drag(&mut show, &mut st, "Audio 1 ▸ 1", -40.0);
        let sp = &show.audio_outputs[0].speakers;
        assert!(sp[0].at[0] < -0.3, "modern {modern}: {:?}", sp[0].at);
        assert_eq!(sp[1].at[0], 0.12, "modern {modern}: the other stays");
    }
}
