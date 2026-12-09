//! Buses, speaker processing, a cue's bus and a fade cue on a bus, in the
//! whole window at 1280×760 in both interfaces, driven with the mouse.

use super::{control, control_full, forget_controls};
use crate::dock::Pane;
use crate::engine::Engine;
use crate::media::audio::MixPlan;
use crate::show::{CueKind, CueType, Curve, Show};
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

#[test]
fn buses_and_speaker_processing_are_set_up_on_the_audio_page_by_mouse() {
    for modern in [false, true] {
        let mut show = Show::default();
        show.add_audio_output();
        let (mut w, mut st) = audio_page(modern, &mut show);
        assert!(MixPlan::of(&show).is_empty());
        // Buses: two, the first muted, quieter, its second channel also on
        // the device's first, ducked under the second.
        w.press(&mut show, &mut st, "Buses ▸ + Add bus");
        w.press(&mut show, &mut st, "Buses ▸ + Add bus");
        assert_eq!(show.audio_buses.len(), 2, "modern {modern}");
        let b = show.audio_buses[0].id;
        let vo = show.audio_buses[1].id;
        w.press(&mut show, &mut st, "Bus 1 ▸ Mute");
        assert!(show.bus(b).unwrap().mute, "modern {modern}");
        w.drag(&mut show, &mut st, "Bus 1 ▸ Level", -60.0);
        assert!(show.bus(b).unwrap().level_db < -1.0, "modern {modern}");
        w.press(&mut show, &mut st, "Bus 1 matrix 2→1");
        assert!(
            show.bus(b)
                .unwrap()
                .matrix
                .iter()
                .any(|p| (p.from, p.to) == (1, 0)),
            "modern {modern}: {:?}",
            show.bus(b).unwrap().matrix
        );
        w.press(&mut show, &mut st, "Bus 1 ▸ Processing");
        w.press(&mut show, &mut st, "Bus 1 ▸ Ducked by");
        w.press(&mut show, &mut st, "Bus 1 ▸ Ducked by ▸ Bus 2");
        assert_eq!(
            show.bus(b).unwrap().processing.duck.map(|d| d.by),
            Some(vo),
            "modern {modern}"
        );
        // The audio output's processing: a peak boosted, a limiter, a delay.
        w.press(&mut show, &mut st, "Audio 1 ▸ Processing");
        w.press(&mut show, &mut st, "Audio 1 ▸ Add Peak");
        w.drag(&mut show, &mut st, "Audio 1 ▸ EQ 1 ▸ Gain", 40.0);
        w.press(&mut show, &mut st, "Audio 1 ▸ Limiter");
        w.drag(&mut show, &mut st, "Audio 1 ▸ Delay", 30.0);
        let p = &show.audio_outputs[0].processing;
        assert_eq!(p.eq.len(), 1, "modern {modern}");
        assert!(p.eq[0].gain_db > 0.5, "modern {modern}: {:?}", p.eq);
        assert!(p.limiter.is_some(), "modern {modern}");
        assert!(p.delay_ms > 0.0, "modern {modern}");
        // The mixer is asked for all of it.
        let plan = MixPlan::of(&show);
        assert_eq!((plan.outputs.len(), plan.buses.len()), (1, 2));
        // A bus taken away.
        w.press(&mut show, &mut st, "Bus 2 ▸ Remove");
        assert_eq!(show.audio_buses.len(), 1, "modern {modern}");
        assert_eq!(show.bus(b).unwrap().processing.duck, None);
    }
}

#[test]
fn a_cue_is_sent_to_a_bus_and_a_fade_cue_fades_a_bus_with_an_equal_power_curve() {
    for modern in [false, true] {
        let mut show = Show::default();
        show.add_audio_output();
        let b = show.add_bus();
        let sound = show.make_cue(CueType::Audio, None, 0);
        let sid = sound.id;
        show.cues.push(sound);
        let fade = show.make_cue(CueType::Fade, None, 1);
        let fid = fade.id;
        show.cues.push(fade);
        let mut st = UiState::default();
        st.prefs.new_layout = modern;
        st.selected = Some(sid);
        // (The bus is on the inspector's Levels tab.)
        st.inspector
            .set_tab(CueType::Audio, crate::show::props::Part::Levels);
        let mut w = Win::new();
        w.settle(&mut show, &mut st);
        w.press(&mut show, &mut st, "Cue ▸ Bus");
        w.press(&mut show, &mut st, "Cue ▸ Bus ▸ Bus 1");
        assert_eq!(
            show.cue(sid).unwrap().kind.media().unwrap().audio_bus,
            Some(b),
            "modern {modern}"
        );
        // The fade cue: a bus, faded with an equal-power curve.
        st.selected = Some(fid);
        w.settle(&mut show, &mut st);
        w.press(&mut show, &mut st, "Fade ▸ A bus");
        w.press(&mut show, &mut st, "fade_curve");
        w.press(&mut show, &mut st, "fade_curve ▸ Equal power");
        st.inspector
            .set_tab(CueType::Fade, crate::show::props::Part::Levels);
        w.settle(&mut show, &mut st);
        w.drag(&mut show, &mut st, "Fade ▸ Bus level", -40.0);
        let CueKind::Fade(f) = &show.cue(fid).unwrap().kind else {
            panic!("a fade cue")
        };
        assert_eq!(f.bus, Some(b), "modern {modern}");
        assert_eq!(f.curve, Curve::EqualPower, "modern {modern}");
        assert!(
            f.volume_db.is_some_and(|v| v < -10.0),
            "modern {modern}: {f:?}"
        );
        assert!(!f.stop_target && f.opacity.is_none());
        // And back to fading a cue (on Basics).
        st.inspector
            .set_tab(CueType::Fade, crate::show::props::Part::Basics);
        w.settle(&mut show, &mut st);
        w.press(&mut show, &mut st, "Fade ▸ A cue");
        let CueKind::Fade(f) = &show.cue(fid).unwrap().kind else {
            panic!("a fade cue")
        };
        assert_eq!(f.bus, None, "modern {modern}");
    }
}

/// A sixteen-channel file's grid: its thirteenth row is scrolled to and its
/// crosspoint to device channel 6 clicked on, by mouse.
#[test]
fn a_sixteen_channel_grid_is_scrolled_and_clicked_by_mouse() {
    let ctx = egui::Context::default();
    let mut points: Vec<crate::show::Crosspoint> = Vec::new();
    let mut t = 1.0;
    let mut frame = |points: &mut Vec<crate::show::Crosspoint>, events: Vec<Event>| {
        t += 1.0 / 60.0;
        forget_controls(&ctx);
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 400.0))),
            time: Some(t),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                super::crosspoint_grid(ui, "Cue matrix", points, 16, 8, "In");
            });
        });
        out.textures_delta.clear();
    };
    for _ in 0..3 {
        frame(&mut points, vec![]);
    }
    // Only the rows in sight are drawn: the thirteenth isn't, at first.
    let target = "Cue matrix 13→6";
    assert!(control_full(&ctx, target).is_none());
    let over = control(&ctx, "Cue matrix 2→1")
        .expect("row 2 drawn")
        .center();
    let mut spot = None;
    for _ in 0..30 {
        if let Some(r) = control(&ctx, target).filter(|r| r.is_positive() && r.height() > 15.0) {
            spot = Some(r.center());
            break;
        }
        frame(&mut points, vec![Event::PointerMoved(over)]);
        frame(
            &mut points,
            vec![Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, -40.0),
                phase: egui::TouchPhase::Move,
                modifiers: Default::default(),
            }],
        );
        for _ in 0..3 {
            frame(&mut points, vec![]);
        }
    }
    let p = spot.expect("row 13 scrolled into sight");
    let b = |pressed| Event::PointerButton {
        pos: p,
        button: PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    frame(&mut points, vec![Event::PointerMoved(p)]);
    frame(&mut points, vec![b(true)]);
    frame(&mut points, vec![b(false)]);
    assert_eq!(
        points,
        vec![crate::show::Crosspoint {
            from: 12,
            to: 5,
            db: 0.0
        }]
    );
}
