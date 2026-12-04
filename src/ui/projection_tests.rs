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

#[test]
fn picture_precision_is_set_to_16_bit_and_back_by_mouse() {
    for modern in [false, true] {
        let (mut show, mut st, display) = displays_page(modern);
        let mut w = Win::new();
        w.settle(&mut show, &mut st);
        w.press(
            &mut show,
            &mut st,
            "Displays ▸ Left ▸ Picture precision ▸ 16-bit",
        );
        assert_eq!(
            show.output(display).unwrap().precision,
            crate::show::Precision::Sixteen,
            "modern {modern}"
        );
        assert!(
            serde_json::to_string(&show)
                .unwrap()
                .contains("\"precision\":\"Sixteen\"")
        );
        w.press(
            &mut show,
            &mut st,
            "Displays ▸ Left ▸ Picture precision ▸ 16-bit, to a 10-bit monitor",
        );
        assert_eq!(
            show.output(display).unwrap().precision,
            crate::show::Precision::SixteenTo10,
            "modern {modern}"
        );
        w.press(
            &mut show,
            &mut st,
            "Displays ▸ Left ▸ Picture precision ▸ 8-bit",
        );
        assert_eq!(
            show.output(display).unwrap().precision,
            crate::show::Precision::Eight,
            "modern {modern}"
        );
        // 8-bit is nothing in the file.
        assert!(!serde_json::to_string(&show).unwrap().contains("precision"));
    }
}

#[test]
fn dynamic_range_is_offered_at_16_bits_and_set_by_mouse() {
    use crate::show::DynamicRange;
    let pq = "Displays ▸ Left ▸ Dynamic range ▸ HDR (PQ)";
    let not_offered = format!(
        "Displays ▸ Left ▸ {}",
        crate::deep::HdrShown::NotOffered.note().unwrap()
    );
    for modern in [false, true] {
        let (mut show, mut st, display) = displays_page(modern);
        let mut w = Win::new();
        w.settle(&mut show, &mut st);
        // At 8 bits: drawn, greyed out; a click does nothing.
        w.press(&mut show, &mut st, pq);
        assert_eq!(
            show.output(display).unwrap().range,
            DynamicRange::Sdr,
            "modern {modern}: greyed out at 8 bits"
        );
        assert!(!w.names().iter().any(|n| n.ends_with("SDR white")));
        // At 16 bits: HDR (PQ) is set, written, and its white level offered.
        w.press(
            &mut show,
            &mut st,
            "Displays ▸ Left ▸ Picture precision ▸ 16-bit",
        );
        w.press(&mut show, &mut st, pq);
        assert_eq!(
            show.output(display).unwrap().range,
            DynamicRange::HdrPq,
            "modern {modern}"
        );
        assert!(
            serde_json::to_string(&show)
                .unwrap()
                .contains("\"range\":\"HdrPq\"")
        );
        assert!(
            w.names().iter().any(|n| n == "Displays ▸ Left ▸ SDR white"),
            "modern {modern}: {:?}",
            w.names()
        );
        // The white level: dragged up, written; back to 203, unwritten.
        let (r, seen) = w.find("Displays ▸ Left ▸ SDR white").expect("drawn");
        assert!(seen, "modern {modern}");
        w.drag(&mut show, &mut st, r.center(), r.center() + vec2(60.0, 0.0));
        let white = show.output(display).unwrap().sdr_white;
        assert!(
            white > crate::show::SDR_WHITE && white <= crate::show::SDR_WHITE_RANGE.1,
            "modern {modern}: dragged to {white}"
        );
        assert!(serde_json::to_string(&show).unwrap().contains("sdr_white"));
        w.press(&mut show, &mut st, "Displays ▸ Left ▸ SDR white ▸ 203");
        assert_eq!(
            show.output(display).unwrap().sdr_white,
            crate::show::SDR_WHITE
        );
        // The window says it was offered none: the page says so.
        assert!(!w.names().contains(&not_offered));
        st.output_hdr
            .insert(display, crate::deep::HdrShown::NotOffered);
        w.settle(&mut show, &mut st);
        assert!(
            w.names().contains(&not_offered),
            "modern {modern}: {:?}",
            w.names()
        );
        st.output_hdr.clear();
        w.press(
            &mut show,
            &mut st,
            "Displays ▸ Left ▸ Dynamic range ▸ HDR (HLG)",
        );
        assert_eq!(
            show.output(display).unwrap().range,
            DynamicRange::HdrHlg,
            "modern {modern}"
        );
        w.press(&mut show, &mut st, "Displays ▸ Left ▸ Dynamic range ▸ SDR");
        assert_eq!(
            show.output(display).unwrap().range,
            DynamicRange::Sdr,
            "modern {modern}"
        );
        // SDR is nothing in the file.
        let text = serde_json::to_string(&show).unwrap();
        assert!(!text.contains("\"range\"") && !text.contains("sdr_white"));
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

/// Frames until `done` (an import read on its thread has been taken).
fn until(
    w: &mut Win,
    show: &mut Show,
    st: &mut UiState,
    what: &str,
    done: impl Fn(&Show, &UiState) -> bool,
) {
    let start = std::time::Instant::now();
    while !done(show, st) {
        assert!(
            start.elapsed() < std::time::Duration::from_secs(20),
            "gave up waiting for {what}"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
        w.frame(show, st, vec![]);
    }
    w.settle(show, st);
}

/// *Use an MPCDI file…* asks for a file; the file chosen is read and used
/// with its first region free; the region is chosen from the file's, the
/// file turned off and removed, each by mouse, in both interfaces; a broken
/// file says what is wrong on the row and changes nothing.
#[test]
fn an_mpcdi_file_is_chosen_its_region_picked_turned_off_and_removed_by_mouse() {
    use crate::mpcdi::tests::{TestRegion, scratch, write_file};
    let dir = scratch("ui");
    let file = dir.join("wall.mpcdi");
    let mut l = TestRegion::new("L", (64, 36), (3, 3), |u, v| [u * 0.55, v, 0.0]);
    l.buffer = "wall".into();
    let mut r = TestRegion::new("R", (64, 36), (3, 3), |u, v| [0.45 + u * 0.55, v, 0.0]);
    r.buffer = "wall".into();
    write_file(&file, "2d", &[l, r]);
    let junk = dir.join("junk.mpcdi");
    std::fs::write(&junk, b"no zip here").unwrap();
    for modern in [false, true] {
        let (mut show, mut st, display) = displays_page(modern);
        st.dialogs_asked = Some(Vec::new());
        let mut w = Win::new();
        w.settle(&mut show, &mut st);
        w.press(
            &mut show,
            &mut st,
            "Displays ▸ Left ▸ MPCDI ▸ Use an MPCDI file…",
        );
        assert_eq!(
            st.dialogs_asked.as_deref(),
            Some(&[DialogFor::MpcdiFile(display)][..]),
            "modern {modern}"
        );
        // The dialog's answer: a file that isn't one.
        let answer = DialogFor::MpcdiFile(display).answer(junk.clone(), false);
        apply(answer, &mut show, &mut w.e, &mut st);
        until(&mut w, &mut show, &mut st, "the refusal", |_, st| {
            st.mpcdi.refused.contains_key(&display)
        });
        assert!(show.output(display).unwrap().mpcdi.is_none());
        assert!(
            st.mpcdi.refused[&display].contains("junk.mpcdi can't be used: it isn't an MPCDI file"),
            "{}",
            st.mpcdi.refused[&display]
        );
        // The real one: used, with its first region.
        let answer = DialogFor::MpcdiFile(display).answer(file.clone(), false);
        apply(answer, &mut show, &mut w.e, &mut st);
        until(&mut w, &mut show, &mut st, "the file used", |show, _| {
            show.output(display).unwrap().mpcdi.is_some()
        });
        assert!(st.mpcdi.refused.is_empty(), "the refusal goes");
        let m = show.output(display).unwrap().mpcdi.clone().unwrap();
        assert_eq!(
            (m.path.as_path(), m.region.as_str(), m.on),
            (file.as_path(), "L", true)
        );
        // The app reads the file's regions (`mpcdi_live`); here, as it would.
        st.mpcdi.regions.insert(
            file.clone(),
            vec![("L".into(), "L".into()), ("R".into(), "R".into())],
        );
        w.settle(&mut show, &mut st);
        w.press(&mut show, &mut st, "Displays ▸ Left ▸ MPCDI ▸ Region");
        w.press(&mut show, &mut st, "Displays ▸ Left ▸ MPCDI ▸ Region ▸ R");
        assert_eq!(
            show.output(display).unwrap().mpcdi.as_ref().unwrap().region,
            "R"
        );
        w.press(&mut show, &mut st, "Displays ▸ Left ▸ MPCDI ▸ On");
        assert!(
            !show.output(display).unwrap().mpcdi.as_ref().unwrap().on,
            "modern {modern}"
        );
        assert!(show.mpcdi_of(display).is_none());
        w.press(&mut show, &mut st, "Displays ▸ Left ▸ MPCDI ▸ On");
        assert!(show.mpcdi_of(display).is_some());
        w.press(&mut show, &mut st, "Displays ▸ Left ▸ MPCDI ▸ Remove");
        assert!(
            show.output(display).unwrap().mpcdi.is_none(),
            "modern {modern}"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// A file chosen for a display whose answer comes after another show was
/// opened (or a test's show put in) sets nothing in it; one answered in the
/// show it was chosen in does.
#[test]
fn an_mpcdi_file_read_for_a_closed_show_sets_nothing_in_the_next() {
    let (mut show, mut st, display) = displays_page(false);
    let mut e = Engine::for_tests();
    let answered = || {
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(Ok(vec![("p1".to_string(), "p1".to_string())]))
            .unwrap();
        rx
    };
    let path = std::path::PathBuf::from("/cal/wall.mpcdi");
    st.mpcdi
        .imports
        .push((st.show_epoch, display, path.clone(), answered()));
    load_into(Show::default(), None, &mut show, &mut e, &mut st);
    assert!(mpcdi_ui::take_imports(&mut st, &show).is_empty(), "dropped");
    assert!(st.mpcdi.imports.is_empty(), "and forgotten");
    st.mpcdi
        .imports
        .push((st.show_epoch, display, path.clone(), answered()));
    let stash = st.begin_test(&mut show, &mut e, Show::default());
    assert!(mpcdi_ui::take_imports(&mut st, &show).is_empty());
    st.end_test(&mut show, &mut e, stash);
    st.mpcdi
        .imports
        .push((st.show_epoch, display, path.clone(), answered()));
    let actions = mpcdi_ui::take_imports(&mut st, &show);
    assert!(
        matches!(&actions[..], [Action::SetMpcdi(d, Some(m))] if *d == display && m.region == "p1"),
        "used in the show it was chosen in"
    );
}

/// Camera alignment's window, by mouse: Start is refused (with its words)
/// in Show mode and in Test Mode; while cues play it asks first; closing it
/// mid-capture asks the app to cancel, and closing it with a result not
/// applied lets the result go.
#[test]
fn aligning_with_a_camera_is_refused_asked_and_let_go_as_it_should() {
    use crate::align::session::{Request, Status};
    let (mut show, mut st, display) = displays_page(false);
    st.monitors.push(MonitorInfo {
        name: "Left".into(),
        model: None,
        hardware: None,
        size: (1920, 1080),
        refresh_hz: None,
        primary: false,
        basic_driver: false,
    });
    st.display_states
        .insert(display, crate::show::DisplayState::Connected(0));
    let mut w = Win::new();
    w.settle(&mut show, &mut st);
    w.press(
        &mut show,
        &mut st,
        "Displays ▸ Align projectors with a camera…",
    );
    assert!(st.align.open);
    st.align.settings.camera = "A camera".into();
    st.align.settings.displays = vec![display];
    w.settle(&mut show, &mut st);
    // Refused in Show mode and Test Mode: the button does nothing.
    for (show_mode, test) in [(true, false), (false, true)] {
        st.show_mode = show_mode;
        st.test_locked = test;
        assert!(super::align_ui::refused(&st).is_some());
        w.settle(&mut show, &mut st);
        w.press(&mut show, &mut st, "Align projectors with a camera ▸ Start");
        assert_eq!(st.align.request, None, "show mode {show_mode}, test {test}");
    }
    st.show_mode = false;
    st.test_locked = false;
    // Cues playing: it asks; "Not now" leaves it, "Start anyway" starts.
    let c = show.make_cue(CueType::Wait, None, 0);
    w.e.playhead = Some(c.id);
    show.cues.push(c);
    w.e.go(&show);
    assert!(w.e.is_active());
    w.settle(&mut show, &mut st);
    w.press(&mut show, &mut st, "Align projectors with a camera ▸ Start");
    assert!(
        st.align.confirming && st.align.request.is_none(),
        "confirming {} request {:?} active {} displays {:?} camera {:?}",
        st.align.confirming,
        st.align.request,
        w.e.is_active(),
        st.align.settings.displays,
        st.align.settings.camera
    );
    w.press(
        &mut show,
        &mut st,
        "Align projectors with a camera ▸ Not now",
    );
    assert!(!st.align.confirming && st.align.request.is_none());
    w.press(&mut show, &mut st, "Align projectors with a camera ▸ Start");
    w.press(
        &mut show,
        &mut st,
        "Align projectors with a camera ▸ Start anyway",
    );
    assert_eq!(st.align.request, Some(Request::Start));
    assert!(matches!(st.align.status, Status::Capturing(_)));
    // Closed mid-capture: the app is asked to cancel.
    st.align.request = None;
    super::align_ui::closed(&mut st);
    assert_eq!(st.align.request, Some(Request::Cancel));
    assert!(!st.align.open);
    // Closed with a result not applied: let go, nothing asked of the app.
    st.align.request = None;
    st.align.open = true;
    st.align.status = Status::Solved(std::sync::Arc::new(crate::align::tests::outcome_for(
        display, display,
    )));
    super::align_ui::closed(&mut st);
    assert!(matches!(st.align.status, Status::Idle));
    assert_eq!(st.align.request, None);
}

/// A display's brightness and colour match (camera alignment's) is said in
/// its edge blend and removed by mouse, leaving the rest of the blend; Undo
/// puts it back (an ordinary show edit, one step).
#[test]
fn a_light_match_is_shown_and_removed_by_mouse() {
    for modern in [false, true] {
        let (mut show, mut st, display) = displays_page(modern);
        let o = show.outputs.iter_mut().find(|o| o.id == display).unwrap();
        o.blend.right = 0.1;
        o.blend.light = Some(std::sync::Arc::new(crate::blend::LightMatch::new(
            None,
            [1.0, 0.9, 0.8],
            None,
        )));
        let mut w = Win::new();
        w.settle(&mut show, &mut st);
        let before = serde_json::to_string(&show).unwrap();
        st.history.reset(before.clone());
        w.press(
            &mut show,
            &mut st,
            "Displays ▸ Left ▸ Remove the brightness and colour match",
        );
        let b = &show.output(display).unwrap().blend;
        assert!(b.light.is_none(), "modern {modern}");
        assert_eq!(b.right, 0.1, "modern {modern}");
        let after = serde_json::to_string(&show).unwrap();
        st.history.observe(&after, 1.0);
        st.history
            .observe(&after, 1.0 + crate::history::SETTLE + 0.1);
        let undone = st.history.undo().expect("a step to undo");
        assert_eq!(undone, before, "modern {modern}");
        let back: Show = serde_json::from_str(&undone).unwrap();
        assert!(
            back.output(display).unwrap().blend.has_light(),
            "modern {modern}"
        );
    }
}
