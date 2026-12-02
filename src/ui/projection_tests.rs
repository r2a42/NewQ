//! Projection line-up on Settings ▸ Displays, by mouse at 1280 × 760 in
//! both interfaces: the black-level lift, the finer mesh, MPCDI files.

use super::*;
use egui::{Event, PointerButton, Pos2, RawInput, Rect, vec2};

const SIZE: egui::Vec2 = vec2(1280.0, 760.0);

struct Win {
    ctx: egui::Context,
    e: Engine,
    t: f64,
}

impl Win {
    fn frame(&mut self, show: &mut Show, st: &mut UiState, events: Vec<Event>) {
        self.t += 1.0 / 60.0;
        self.ctx.data_mut(|d| {
            d.remove::<Vec<(String, Rect, bool)>>(egui::Id::new("stage_sources"));
        });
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

    fn find(&self, name: &str) -> Option<(Rect, bool)> {
        self.ctx
            .data(|d| d.get_temp::<Vec<(String, Rect, bool)>>(egui::Id::new("stage_sources")))
            .unwrap_or_default()
            .into_iter()
            .find(|(n, _, _)| n == name)
            .map(|(_, r, seen)| (r, seen))
    }

    /// Clicks the control `name`, scrolling the page to it first.
    fn press(&mut self, show: &mut Show, st: &mut UiState, name: &str) {
        for _ in 0..40 {
            match self.find(name) {
                Some((_, true)) => break,
                Some((r, false)) => {
                    let at = Pos2::new(SIZE.x * 0.6, SIZE.y * 0.5);
                    let down = if r.center().y > SIZE.y * 0.5 {
                        -80.0
                    } else {
                        80.0
                    };
                    self.frame(show, st, vec![Event::PointerMoved(at)]);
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
                    self.settle(show, st);
                }
                None => panic!("{name} isn't drawn"),
            }
        }
        let (r, seen) = self.find(name).expect("drawn");
        assert!(seen, "{name} is in sight");
        let p = r.center();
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

    fn new() -> Win {
        Win {
            ctx: egui::Context::default(),
            e: Engine::for_tests(),
            t: 1.0,
        }
    }
}

/// A show whose first display ("Left") is a projector with a monitor, on the
/// Displays page, in the interface asked for.
fn displays_page(modern: bool) -> (Show, UiState, OutputId) {
    let mut show = Show::default();
    let display = show.outputs[0].id;
    show.outputs[0].name = "Left".into();
    show.outputs[0].monitor = Some(crate::show::DisplayRef {
        name: "Left".into(),
        index: 0,
        hardware: None,
    });
    let mut st = UiState::default();
    st.prefs.new_layout = modern;
    st.layout.open(Pane::Settings);
    st.settings_page = SettingsPage::Displays;
    (show, st, display)
}

#[test]
fn the_black_level_lift_is_set_and_turned_off_by_mouse() {
    for modern in [false, true] {
        let (mut show, mut st, display) = displays_page(modern);
        // A blended projector: its edge blend is open.
        show.outputs[0].blend.right = 0.1;
        let mut w = Win::new();
        w.settle(&mut show, &mut st);
        w.press(&mut show, &mut st, "Displays ▸ Left ▸ Black level");
        let black = show.output(display).unwrap().blend.black;
        assert!(
            black > 0.02 && black <= crate::show::MOST_BLACK,
            "modern {modern}: the slider's middle sets a level ({black})"
        );
        w.press(&mut show, &mut st, "Displays ▸ Left ▸ Black level ▸ Off");
        assert_eq!(
            show.output(display).unwrap().blend.black,
            0.0,
            "modern {modern}"
        );
        // Off is nothing in the file.
        assert!(!serde_json::to_string(&show).unwrap().contains("\"black\""));
    }
}
