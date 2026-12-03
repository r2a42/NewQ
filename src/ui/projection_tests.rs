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

impl Win {
    /// The controls noted in the last frame, by name.
    fn names(&self) -> Vec<String> {
        self.ctx
            .data(|d| d.get_temp::<Vec<(String, Rect, bool)>>(egui::Id::new("stage_sources")))
            .unwrap_or_default()
            .into_iter()
            .map(|(n, _, _)| n)
            .collect()
    }

    /// The left button down at `from`, moved to `to` in steps, let go.
    fn drag(&mut self, show: &mut Show, st: &mut UiState, from: Pos2, to: Pos2) {
        let b = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        self.frame(show, st, vec![Event::PointerMoved(from)]);
        self.frame(show, st, vec![b(from, true)]);
        for i in 1..=6 {
            let p = from + (to - from) * (i as f32 / 6.0);
            self.frame(show, st, vec![Event::PointerMoved(p)]);
        }
        self.frame(show, st, vec![b(to, false)]);
        self.settle(show, st);
    }

    fn key(&mut self, show: &mut Show, st: &mut UiState, key: egui::Key) {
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

#[test]
fn a_33_by_33_mesh_point_is_picked_nudged_and_dragged_by_mouse() {
    for modern in [false, true] {
        let (mut show, mut st, display) = displays_page(modern);
        show.outputs[0].mesh = Some(Mesh::grid(33, 33));
        st.geometry_edit = Some(display);
        // What the app hands the previews for it (nothing playing).
        st.previews = vec![PreviewOutput {
            id: display,
            name: "Left".into(),
            layers: Vec::new(),
            warp: crate::gpu::IDENTITY,
            mesh: None,
            slice: Geometry::WHOLE,
            canvas: (1920, 1080),
            picture: (1920, 1080),
        }];
        let mut w = Win::new();
        w.settle(&mut show, &mut st);
        if modern {
            // The new interface's settings take the view's place, and closing
            // them ends the edit: here the points are dragged on the Operator
            // view's preview, the edit kept on (as a popped-out preview
            // would have it).
            apply(
                Action::ShowView(modern::View::Operator),
                &mut show,
                &mut w.e,
                &mut st,
            );
            st.geometry_edit = Some(display);
            w.settle(&mut show, &mut st);
        }
        let name = format!("Mesh of display {}", display.0);
        let (r, seen) = w.find(&name).unwrap_or_else(|| {
            panic!(
                "modern {modern}: the mesh's preview is drawn; drawn: {:?}",
                w.names()
            )
        });
        assert!(seen, "modern {modern}: in sight");
        let mesh = |show: &Show| show.output(display).unwrap().mesh.clone().unwrap();
        let on_screen = |p: [f32; 2]| r.min + vec2(p[0] * r.width(), p[1] * r.height());
        // The points are only a few pixels apart: a click right on one
        // takes that one, not a neighbour.
        let k = 11 * 33 + 20;
        let at = on_screen(mesh(&show).points[k]);
        w.frame(&mut show, &mut st, vec![Event::PointerMoved(at)]);
        let b = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        w.frame(&mut show, &mut st, vec![b(true)]);
        w.frame(&mut show, &mut st, vec![b(false)]);
        w.settle(&mut show, &mut st);
        assert_eq!(
            st.selected_handle().and_then(|s| s.corner),
            Some(k),
            "modern {modern}: picked column 21, row 12 (spacing {:.1} px)",
            r.width() / 32.0
        );
        // The arrow key moves it one pixel of the picture, and nothing else.
        let before = mesh(&show);
        w.key(&mut show, &mut st, egui::Key::ArrowRight);
        let after = mesh(&show);
        assert!(
            after.points[k][0] > before.points[k][0],
            "modern {modern}: nudged right"
        );
        let moved = after
            .points
            .iter()
            .zip(&before.points)
            .filter(|(a, b)| a != b)
            .count();
        assert_eq!(moved, 1, "modern {modern}");
        // A drag of another point moves that one by the drag.
        let j = 5 * 33 + 5;
        let from = on_screen(after.points[j]);
        w.drag(&mut show, &mut st, from, from + vec2(30.0, 0.0));
        let dragged = mesh(&show);
        let dx = (dragged.points[j][0] - after.points[j][0]) * r.width();
        assert!(
            (dx - 30.0).abs() < 1.5,
            "modern {modern}: dragged {dx} px, not 30"
        );
        assert_eq!(dragged.points[j + 1], after.points[j + 1]);
        assert_eq!(dragged.points[k], after.points[k]);
    }
}
