// The alignment window's 3D part driven in the whole window (`ui::draw`),
// in both interfaces: the dots taken as they are solve the camera once,
// *Place the projectors* asks the app, and *Apply to the 3D stage* is one
// step of the undo history; refused once the stage has changed.

use super::*;
use crate::align::Frame;
use crate::align::decode::Decoded;
use crate::align::place::{Placed, PlacedOk};
use crate::align::session::{Outcome, PlacedRun, Status};
use crate::align::solve::Solved;
use crate::calib::{LensFit, Pose, Rung, Solution};
use crate::dock::Pane;
use crate::stage3d::SurfaceShape;
use crate::stage3d::projector::{Projector, ProjectorId};
use egui::{Event, Key, Modifiers, PointerButton, RawInput, vec2};

const SIZE: Vec2 = vec2(1400.0, 1300.0);

struct Win {
    ctx: egui::Context,
    e: crate::engine::Engine,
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
        let mut out = self
            .ctx
            .run_ui(input, |ui| crate::ui::draw(ui, show, e, st));
        out.textures_delta.clear();
    }

    fn settle(&mut self, show: &mut Show, st: &mut UiState) {
        for _ in 0..3 {
            self.frame(show, st, vec![]);
        }
    }

    fn find_seen(&self, name: &str) -> Option<(Rect, bool)> {
        self.ctx
            .data(|d| d.get_temp::<Vec<(String, Rect, bool)>>(egui::Id::new("stage_sources")))
            .unwrap_or_default()
            .into_iter()
            .find(|(n, _, _)| n == name)
            .map(|(_, r, seen)| (r, seen))
    }

    fn find(&self, name: &str) -> Option<Rect> {
        self.find_seen(name).map(|(r, _)| r)
    }

    /// Clicks the control `name`, scrolling the window's result to it first.
    fn press(&mut self, show: &mut Show, st: &mut UiState, name: &str) {
        for _ in 0..40 {
            let (r, seen) = self.find_seen(name).unwrap_or_else(|| panic!("no {name}"));
            if seen {
                break;
            }
            // (Inside the window, whatever is scrolled where.)
            let over = Pos2::new(r.center().x, 300.0);
            let delta = if r.center().y > over.y {
                vec2(0.0, -60.0)
            } else {
                vec2(0.0, 60.0)
            };
            self.frame(show, st, vec![Event::PointerMoved(over)]);
            self.frame(
                show,
                st,
                vec![Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta,
                    phase: egui::TouchPhase::Move,
                    modifiers: Modifiers::NONE,
                }],
            );
            self.settle(show, st);
        }
        let at = self
            .find(name)
            .unwrap_or_else(|| panic!("no {name}"))
            .center();
        self.frame(show, st, vec![Event::PointerMoved(at)]);
        for pressed in [true, false] {
            self.frame(
                show,
                st,
                vec![Event::PointerButton {
                    pos: at,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }],
            );
        }
        self.settle(show, st);
    }

    fn key(&mut self, show: &mut Show, st: &mut UiState, key: Key) {
        self.frame(
            show,
            st,
            vec![Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::COMMAND,
            }],
        );
        self.settle(show, st);
    }
}

/// A result that captured `display` only (a projector's on the stage).
fn outcome(display: crate::show::OutputId) -> Outcome {
    Outcome {
        solved: Solved::none(vec!["Only a mapped projector was captured.".into()]),
        still: Frame::flat(640, 360, 40),
        displays: Vec::new(),
        decoded: Vec::new(),
        stage: vec![(display, "Display 1".into(), Arc::new(Decoded::default()))],
    }
}

/// A show with a flat screen and a projector on its first display, and the
/// window open on a result that captured that display.
fn set_up(modern: bool) -> (Show, UiState, Win, ProjectorId) {
    let mut show = Show::default();
    let display = show.outputs[0].id;
    let s = show.add_surface(Some(SurfaceShape::Flat {
        width: 6.0,
        height: 3.0,
    }));
    show.stage3d.surface_mut(s).unwrap().placement.position = [0.0, 2.0, 0.0];
    let id = ProjectorId(show.alloc_id());
    let mut p = Projector::new(id, "Projector 1".into());
    p.display = Some(display);
    p.placement.position = [0.0, 2.0, 6.0];
    show.stage3d.projectors.push(p);
    let mut st = UiState::default();
    st.prefs.new_layout = modern;
    st.layout.open(Pane::Settings);
    st.align.open = true;
    st.align.epoch = st.show_epoch();
    st.align.status = Status::Solved(Arc::new(outcome(display)));
    let w = Win {
        ctx: egui::Context::default(),
        e: crate::engine::Engine::for_tests(),
        t: 1.0,
    };
    (show, st, w, id)
}

fn placed_at(id: ProjectorId, at: [f64; 3]) -> Placed {
    Placed {
        id,
        name: "Projector 1".into(),
        result: Ok(PlacedOk {
            solution: Solution {
                pose: Pose {
                    position: at,
                    yaw: 2.0,
                    pitch: -1.0,
                    roll: 0.5,
                },
                lens: LensFit {
                    throw: 1.7,
                    ..LensFit::default()
                },
                rung: Rung::Throw,
                rms_px: 0.3,
                max_px: 0.9,
                pixels: (1920, 1080),
                ..Solution::default()
            },
            used: 380,
            dropped: 4,
            found: 1200,
            before_px: Some(23.0),
            moved_m: 0.2,
            turned_deg: 2.3,
            lens_before: LensFit::default(),
        }),
    }
}

#[test]
fn placing_on_the_3d_stage_solves_the_camera_once_and_apply_is_one_undo_step() {
    for modern in [false, true] {
        let (mut show, mut st, mut w, id) = set_up(modern);
        w.settle(&mut show, &mut st);
        let at = |n: &str| format!("{} ▸ {n}", TITLE);
        assert!(w.find(&at(DOTS_RIGHT)).is_some(), "the 3D part is there");
        // The four corners taken where the first guess puts them: the
        // camera solved once, there.
        w.press(&mut show, &mut st, &at(DOTS_RIGHT));
        assert_eq!(st.align.place.camera.points.len(), 4);
        assert!(
            matches!(st.align.place.solved, Some((_, Ok(_)))),
            "{:?}",
            st.align.place.solved.as_ref().map(|s| s.1.as_ref().err())
        );
        let solves = st.align.place.solves;
        assert_eq!(solves, 1);
        w.settle(&mut show, &mut st);
        assert_eq!(st.align.place.solves, solves, "not again each frame");
        // The canvas set again (a new result of the same capture): the
        // points stay.
        let display = show.outputs[0].id;
        st.align.status = Status::Solved(Arc::new(outcome(display)));
        w.settle(&mut show, &mut st);
        assert_eq!(st.align.place.camera.points.len(), 4, "kept");
        // Place asks the app.
        w.press(&mut show, &mut st, &at(PLACE));
        assert_eq!(st.align.request, Some(Request::Place));
        st.align.request = None;

        // The app's answer (as `align_place` gives it), then Apply.
        let before = serde_json::to_string(&show).unwrap();
        st.history.reset(before.clone());
        let entered = show.projector(id).unwrap().clone();
        st.align.place.placed = Some(run_now(&show, &st, id));
        w.settle(&mut show, &mut st);
        assert_eq!(serde_json::to_string(&show).unwrap(), before, "nothing yet");
        w.press(&mut show, &mut st, &at(APPLY));
        let p = show.projector(id).unwrap().clone();
        assert_eq!(p.placement.position, [0.2, 2.1, 6.3]);
        assert!((p.lens.throw() - 1.7).abs() < 1e-6, "the throw worked out");
        let lu = p.line_up.clone().unwrap();
        assert_eq!(lu.solved.as_ref().unwrap().from_camera, 380);
        assert_eq!(lu.before.as_ref().unwrap().placement, entered.placement);
        assert!(!lu.is_current(), "not the hand points' answer");
        let cam = show.stage3d.camera.clone().expect("the camera kept");
        let cam = cam.known().expect("known").clone();
        assert_eq!(cam.points.len(), 4);
        assert!(
            st.align
                .applied
                .as_ref()
                .is_some_and(|w| w.contains("Placed Projector 1"))
        );
        // One undo: all of it.
        w.key(&mut show, &mut st, Key::Z);
        assert_eq!(
            show.projector(id).unwrap(),
            &entered,
            "one undo is all of it"
        );
        assert_eq!(show.stage3d.camera, None);
        assert!(!st.history.can_undo(), "and it was one step");

        w.settle(&mut show, &mut st);
        assert!(matches!(st.align.place.solved, Some((_, Ok(_)))));

        // Placed, then a dot moved (the camera solved again): the answer
        // for the camera before is neither shown nor applied.
        st.align.place.placed = Some(run_now(&show, &st, id));
        w.settle(&mut show, &mut st);
        assert!(w.find(&at(APPLY)).is_some(), "shown while current");
        st.align.place.camera.points[0].pixel[0] += 3.0;
        w.settle(&mut show, &mut st);
        assert!(w.find(&at(APPLY)).is_none(), "not shown for another camera");
        let now = serde_json::to_string(&show).unwrap();
        apply(&mut show, &mut st);
        assert_eq!(serde_json::to_string(&show).unwrap(), now, "nor applied");

        // Placed, then a screen moved: refused, and said.
        st.align.place.placed = Some(run_now(&show, &st, id));
        show.stage3d.surfaces[0].placement.position[0] = 0.5;
        w.settle(&mut show, &mut st);
        let now = serde_json::to_string(&show).unwrap();
        apply(&mut show, &mut st);
        assert_eq!(serde_json::to_string(&show).unwrap(), now, "refused");
        assert!(
            st.align
                .place
                .note
                .as_ref()
                .is_some_and(|n| n.contains("place them again"))
        );
        // A screen renamed is no reason.
        show.stage3d.surfaces[0].placement.position[0] = 0.0;
        w.settle(&mut show, &mut st);
        st.align.place.placed = Some(run_now(&show, &st, id));
        show.stage3d.surfaces[0].name = "Renamed".into();
        w.settle(&mut show, &mut st);
        assert!(w.find(&at(APPLY)).is_some(), "still current");

        // Another show opened: neither placed nor applied, and the draft
        // starts again.
        st.show_epoch += 1;
        w.settle(&mut show, &mut st);
        assert!(w.find(&at(APPLY)).is_none() && w.find(&at(DOTS_RIGHT)).is_none());
        let now = serde_json::to_string(&show).unwrap();
        apply(&mut show, &mut st);
        assert_eq!(
            serde_json::to_string(&show).unwrap(),
            now,
            "not to another show"
        );
        st.align.epoch = st.show_epoch;
        w.settle(&mut show, &mut st);
        assert!(st.align.place.placed.is_none(), "started again");
    }
}

/// The app's answer for the camera as solved now and the stage as it is.
fn run_now(show: &Show, st: &UiState, id: ProjectorId) -> Arc<PlacedRun> {
    Arc::new(PlacedRun {
        placed: vec![placed_at(id, [0.2, 2.1, 6.3])],
        camera: st.align.place.camera.clone(),
        camera_key: st.align.place.solved.as_ref().expect("solved").0,
        stage_key: crate::align::place::placing_key(show, &[id]),
        epoch: st.show_epoch(),
    })
}
