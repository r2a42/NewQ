//! Arranging pictures on the preview by mouse (`ui::preview_edit`), in both
//! interfaces: the classic Preview pane and the new interface's Editor picture.

use super::preview_edit::Guides;
use super::*;
use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, vec2};

const SIZE: egui::Vec2 = vec2(1280.0, 760.0);

struct Win {
    ctx: egui::Context,
    e: Engine,
    t: f64,
    mods: Modifiers,
    size: egui::Vec2,
}

impl Win {
    fn new() -> Win {
        Win {
            ctx: egui::Context::default(),
            e: Engine::for_tests(),
            t: 1.0,
            mods: Modifiers::NONE,
            size: SIZE,
        }
    }

    fn frame(&mut self, show: &mut Show, st: &mut UiState, mut events: Vec<Event>) {
        self.t += 1.0 / 60.0;
        events.insert(0, Event::ModifiersChanged(self.mods));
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

    fn settle(&mut self, show: &mut Show, st: &mut UiState) {
        for _ in 0..3 {
            self.frame(show, st, vec![]);
        }
    }

    fn get<T: Clone + Send + Sync + 'static>(&self, name: &'static str, host: u8) -> Option<T> {
        self.ctx.data(|d| d.get_temp::<T>(test_key(name, host)))
    }

    /// The picture's rect on screen (zoomed and panned).
    fn picture(&self, host: u8) -> Rect {
        self.get::<Rect>("preview_edit_rect", host)
            .expect("the preview is drawn")
    }

    fn boxes(&self, host: u8) -> Vec<(CueId, [Pos2; 4], bool)> {
        self.get("preview_edit_boxes", host).unwrap_or_default()
    }

    fn button(&self, p: Pos2, pressed: bool) -> Event {
        Event::PointerButton {
            pos: p,
            button: PointerButton::Primary,
            pressed,
            modifiers: self.mods,
        }
    }

    /// A drag from `from` to `to` in a few steps, `pause` seconds held
    /// still half way.
    fn drag(&mut self, show: &mut Show, st: &mut UiState, from: Pos2, to: Pos2, pause: f64) {
        self.frame(show, st, vec![Event::PointerMoved(from)]);
        let b = self.button(from, true);
        self.frame(show, st, vec![b]);
        for k in 1..=6 {
            let p = from + (to - from) * (k as f32 / 6.0);
            self.frame(show, st, vec![Event::PointerMoved(p)]);
            if k == 3 && pause > 0.0 {
                self.t += pause;
                self.frame(show, st, vec![]);
            }
        }
        let b = self.button(to, false);
        self.frame(show, st, vec![b]);
        self.settle(show, st);
    }

    fn click(&mut self, show: &mut Show, st: &mut UiState, at: Pos2) {
        self.drag(show, st, at, at, 0.0);
    }

    fn key(&mut self, show: &mut Show, st: &mut UiState, key: egui::Key) {
        let ev = |pressed| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: self.mods,
        };
        self.frame(show, st, vec![ev(true), ev(false)]);
        self.settle(show, st);
    }

    /// Fire `id` and tick the engine until its picture is up on `out`.
    fn up(&mut self, show: &Show, id: CueId, out: OutputId) {
        self.e.fire(show, id);
        let t0 = std::time::Instant::now();
        while !self.e.layers(out).iter().any(|l| {
            self.e
                .active
                .iter()
                .any(|a| a.instance == l.instance && a.cue_id == id)
        }) {
            assert!(t0.elapsed().as_secs() < 10, "the picture never came up");
            std::thread::sleep(std::time::Duration::from_millis(5));
            self.e.tick(show, 0.02);
        }
    }
}

fn preview_of(o: OutputId) -> PreviewOutput {
    PreviewOutput {
        id: o,
        name: "Display 1".into(),
        layers: Vec::new(),
        warp: crate::gpu::IDENTITY,
        mesh: None,
        slice: Geometry::WHOLE,
        canvas: (1920, 1080),
        picture: (1920, 1080),
    }
}

/// A show with shape cues at half size on its display, the first selected.
fn setup(modern: bool, shapes: usize) -> (Show, UiState, Vec<CueId>, OutputId, u8) {
    let mut show = Show::default();
    let out = show.outputs[0].id;
    let mut ids = Vec::new();
    for n in 0..shapes {
        let mut c = show.make_cue(CueType::Shape, None, show.cues.len());
        if let Some(m) = c.kind.media_mut() {
            m.output = Some(out);
            m.transition = Transition::Cut;
            m.layer = n as i32;
            m.transform.scale_x = 0.5;
            m.transform.scale_y = 0.5;
        }
        ids.push(c.id);
        show.cues.push(c);
    }
    let mut st = UiState::default();
    st.prefs.new_layout = modern;
    st.previews.push(preview_of(out));
    st.selected = ids.first().copied();
    let host = if modern {
        crate::dock::EDITOR_PREVIEW
    } else {
        0
    };
    (show, st, ids, out, host)
}

fn transform(show: &Show, id: CueId) -> LayerTransform {
    show.cue(id).unwrap().kind.media().unwrap().transform
}

/// The middle of a box's corners.
fn middle(c: [Pos2; 4]) -> Pos2 {
    Pos2::new(
        c.iter().map(|p| p.x).sum::<f32>() / 4.0,
        c.iter().map(|p| p.y).sum::<f32>() / 4.0,
    )
}

#[test]
fn a_picture_moves_as_far_as_the_pointer_as_one_undo_step_in_both_interfaces() {
    for modern in [false, true] {
        let (mut show, mut st, ids, _, host) = setup(modern, 1);
        let mut w = Win::new();
        w.settle(&mut show, &mut st);
        let pic = w.picture(host);
        let boxes = w.boxes(host);
        assert_eq!(boxes.len(), 1, "the selected picture has its box");
        let from = middle(boxes[0].1);
        // Held still longer than the history's pause half way: still one step.
        // Clear of every line it could snap to.
        let by = vec2(pic.width() * 0.13, pic.height() * 0.07);
        w.drag(&mut show, &mut st, from, from + by, 2.0);
        let t = transform(&show, ids[0]);
        assert!((t.x - 0.13).abs() < 1e-3, "{modern}: {t:?}");
        assert!((t.y - 0.07).abs() < 1e-3, "{modern}: {t:?}");
        assert_eq!((t.scale_x, t.scale_y), (0.5, 0.5));
        assert!(st.dirty, "the show is unsaved");
        let mut e = Engine::for_tests();
        apply(Action::Undo, &mut show, &mut e, &mut st);
        let t = transform(&show, ids[0]);
        assert_eq!((t.x, t.y), (0.0, 0.0), "{modern}: one undo puts it back");
        assert!(!st.history.can_undo(), "{modern}: the drag was one step");
    }
}

#[test]
fn a_corner_keeps_the_shape_shift_frees_it_and_alt_crops() {
    let (mut show, mut st, ids, _, host) = setup(false, 1);
    let mut w = Win::new();
    w.settle(&mut show, &mut st);
    let br = w.boxes(host)[0].1[2];
    w.drag(&mut show, &mut st, br, br + vec2(60.0, 10.0), 0.0);
    let t = transform(&show, ids[0]);
    assert!(t.scale_x > 0.55, "{t:?}");
    assert!(
        (t.scale_x - t.scale_y).abs() < 1e-4,
        "the shape is kept: {t:?}"
    );
    // The top-left corner stayed.
    let before = LayerTransform {
        scale_x: 0.5,
        scale_y: 0.5,
        ..Default::default()
    };
    let tl = |t: LayerTransform| {
        preview_edit::Placed::new((1920, 1080), (1920, 1080), Fit::Contain, t).corners()[0]
    };
    assert!(
        (tl(t) - tl(before)).length() < 0.5,
        "{:?} {:?}",
        tl(t),
        tl(before)
    );

    // Shift frees the shape.
    let br = w.boxes(host)[0].1[2];
    w.mods = Modifiers::SHIFT;
    w.drag(&mut show, &mut st, br, br + vec2(40.0, -30.0), 0.0);
    let t2 = transform(&show, ids[0]);
    assert!(t2.scale_x > t.scale_x && t2.scale_y < t.scale_y, "{t2:?}");

    // Alt on the right edge crops it; the scale stays.
    w.mods = Modifiers::ALT;
    let c = w.boxes(host)[0].1;
    let right = Pos2::new((c[1].x + c[2].x) / 2.0, (c[1].y + c[2].y) / 2.0);
    w.drag(&mut show, &mut st, right, right - vec2(30.0, 0.0), 0.0);
    let t3 = transform(&show, ids[0]);
    assert!(t3.crop[2] > 0.05, "{t3:?}");
    assert_eq!((t3.scale_x, t3.scale_y), (t2.scale_x, t2.scale_y));
    assert!(
        t3.crop
            .iter()
            .all(|v| (0.0..=preview_edit::MOST_CROP).contains(v))
    );
    // Dragged far past the other side: never inverted.
    let c = w.boxes(host)[0].1;
    let right = Pos2::new((c[1].x + c[2].x) / 2.0, (c[1].y + c[2].y) / 2.0);
    w.drag(&mut show, &mut st, right, right - vec2(900.0, 0.0), 0.0);
    let t4 = transform(&show, ids[0]);
    assert!(
        t4.crop[0] + t4.crop[2] <= preview_edit::MOST_CROP + 1e-5,
        "{t4:?}"
    );
}

#[test]
fn snapping_takes_hold_and_ctrl_lets_go() {
    for ctrl in [false, true] {
        let (mut show, mut st, ids, _, host) = setup(false, 1);
        // Not half the display, so its two sides aren't equally near a line.
        if let Some(m) = show.cue_mut(ids[0]).and_then(|c| c.kind.media_mut()) {
            m.transform.scale_x = 0.4;
            m.transform.scale_y = 0.4;
        }
        let mut w = Win::new();
        w.settle(&mut show, &mut st);
        let pic = w.picture(host);
        let c = w.boxes(host)[0].1;
        // Its left edge to 3 points short of the display's left edge.
        let by = vec2(pic.left() + 3.0 - c[0].x, 0.0);
        w.mods = if ctrl {
            Modifiers::COMMAND
        } else {
            Modifiers::NONE
        };
        // Held at the end to read the guide.
        let from = middle(c);
        w.frame(&mut show, &mut st, vec![Event::PointerMoved(from)]);
        let b = w.button(from, true);
        w.frame(&mut show, &mut st, vec![b]);
        w.frame(&mut show, &mut st, vec![Event::PointerMoved(from + by)]);
        w.frame(&mut show, &mut st, vec![]);
        let guides = w.get::<Guides>("preview_edit_guides", host).unwrap();
        let b = w.button(from + by, false);
        w.frame(&mut show, &mut st, vec![b]);
        w.settle(&mut show, &mut st);
        let t = transform(&show, ids[0]);
        let left = preview_edit::Placed::new((1920, 1080), (1920, 1080), Fit::Contain, t)
            .bounds()
            .min
            .x;
        if ctrl {
            assert_eq!(guides.x, None);
            assert!(left > 5.0, "Ctrl: no snap ({left})");
        } else {
            assert_eq!(guides.x, Some(0.0), "the guide on the display's edge");
            assert!(left.abs() < 0.01, "snapped to the edge ({left})");
        }
    }
}

#[test]
fn show_mode_has_no_handles_and_drags_nothing() {
    let (mut show, mut st, ids, _, host) = setup(false, 1);
    st.show_mode = true;
    let mut w = Win::new();
    w.settle(&mut show, &mut st);
    assert!(w.boxes(host).is_empty(), "no handles in Show mode");
    let pic = w.picture(host);
    w.drag(
        &mut show,
        &mut st,
        pic.center(),
        pic.center() + vec2(50.0, 0.0),
        0.0,
    );
    assert!(transform(&show, ids[0]).x == 0.0, "nothing moved");
    // Nor a zoom.
    w.frame(
        &mut show,
        &mut st,
        vec![Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, 200.0),
            phase: egui::TouchPhase::Move,
            modifiers: Modifiers::NONE,
        }],
    );
    w.settle(&mut show, &mut st);
    assert_eq!(w.picture(host), pic);
}

#[test]
fn a_picture_not_playing_is_a_ghost_and_its_box_stays_when_it_plays() {
    let (mut show, mut st, ids, out, host) = setup(false, 1);
    let mut w = Win::new();
    w.settle(&mut show, &mut st);
    let ghost = w.boxes(host);
    assert_eq!(ghost.len(), 1);
    assert!(!ghost[0].2, "not playing: a ghost");
    w.up(&show, ids[0], out);
    w.settle(&mut show, &mut st);
    let up = w.boxes(host);
    assert!(up[0].2, "playing: drawn up");
    for (a, b) in ghost[0].1.iter().zip(up[0].1) {
        assert!((*a - b).length() < 0.5, "the same box: {a:?} {b:?}");
    }
    // A sound has none.
    let mut a = show.make_cue(CueType::Audio, None, 0);
    a.kind.media_mut().unwrap().output = Some(out);
    st.selected = Some(a.id);
    show.cues.push(a);
    w.settle(&mut show, &mut st);
    assert!(w.boxes(host).is_empty());
}

#[test]
fn clicking_a_picture_selects_its_cue_and_empty_space_keeps_the_selection() {
    let (mut show, mut st, ids, out, host) = setup(false, 2);
    // The second on top, moved right: its right half is its own.
    if let Some(m) = show.cue_mut(ids[1]).and_then(|c| c.kind.media_mut()) {
        m.transform.x = 0.2;
    }
    let mut w = Win::new();
    w.up(&show, ids[0], out);
    w.up(&show, ids[1], out);
    w.settle(&mut show, &mut st);
    let pic = w.picture(host);
    // Where both are: the top one.
    let both = pic.center() + vec2(pic.width() * 0.1, 0.0);
    w.click(&mut show, &mut st, both);
    assert_eq!(st.selected, Some(ids[1]));
    // Nothing there: the selection stays.
    w.click(&mut show, &mut st, pic.left_top() + vec2(4.0, 4.0));
    assert_eq!(st.selected, Some(ids[1]));
    // A click selects; it moves nothing, and edits nothing.
    assert_eq!(transform(&show, ids[1]).x, 0.2);
    assert!(!st.history.can_undo(), "a click is no edit");
    assert!(!st.dirty, "a click leaves the show saved");
}

#[test]
fn the_wheel_zooms_f_fits_and_the_arrows_nudge() {
    let (mut show, mut st, ids, _, host) = setup(false, 2);
    let mut w = Win::new();
    w.settle(&mut show, &mut st);
    let fit = w.picture(host);
    let at = fit.center() + vec2(60.0, 20.0);
    w.frame(&mut show, &mut st, vec![Event::PointerMoved(at)]);
    w.frame(
        &mut show,
        &mut st,
        vec![Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, 200.0),
            phase: egui::TouchPhase::Move,
            modifiers: Modifiers::NONE,
        }],
    );
    for _ in 0..30 {
        w.frame(&mut show, &mut st, vec![]);
    }
    let zoomed = w.picture(host);
    assert!(zoomed.width() > fit.width() * 1.2, "{zoomed:?} {fit:?}");
    // The spot under the pointer stayed under it.
    let u = |r: Rect| (at - r.min) / r.size();
    assert!((u(zoomed) - u(fit)).length() < 0.01);
    w.key(&mut show, &mut st, egui::Key::F);
    assert_eq!(w.picture(host), fit, "F fits again");

    // A click in the preview, then the arrows: 1 display pixel, 10 with Shift.
    let c = middle(w.boxes(host)[0].1);
    w.click(&mut show, &mut st, c);
    assert_eq!(st.preview_edit.focus, Some(host));
    w.key(&mut show, &mut st, egui::Key::ArrowRight);
    w.mods = Modifiers::SHIFT;
    w.key(&mut show, &mut st, egui::Key::ArrowDown);
    let t = transform(&show, ids[0]);
    assert!((t.x - 1.0 / 1920.0).abs() < 1e-6, "{t:?}");
    assert!((t.y - 10.0 / 1080.0).abs() < 1e-6, "{t:?}");
    assert_eq!(
        st.selected,
        Some(ids[0]),
        "the arrows didn't move the selection"
    );
    // A click elsewhere gives the arrows back to the cue list.
    w.mods = Modifiers::NONE;
    w.click(&mut show, &mut st, Pos2::new(400.0, 420.0));
    assert_eq!(st.preview_edit.focus, None);
    let before = transform(&show, ids[0]);
    w.key(&mut show, &mut st, egui::Key::ArrowDown);
    assert_eq!(st.selected, Some(ids[1]), "↓ moves the selection");
    assert_eq!(transform(&show, ids[0]), before, "and moves no picture");
}

#[test]
fn a_playing_picture_follows_the_drag_live() {
    let (mut show, mut st, ids, out, host) = setup(false, 1);
    let mut w = Win::new();
    w.up(&show, ids[0], out);
    w.settle(&mut show, &mut st);
    let pic = w.picture(host);
    let from = middle(w.boxes(host)[0].1);
    let to = from + vec2(pic.width() * 0.13, pic.height() * 0.07);
    // Held: the picture on the display has moved before the button is let go.
    w.frame(&mut show, &mut st, vec![Event::PointerMoved(from)]);
    let b = w.button(from, true);
    w.frame(&mut show, &mut st, vec![b]);
    w.frame(&mut show, &mut st, vec![Event::PointerMoved(to)]);
    w.frame(&mut show, &mut st, vec![]);
    w.e.tick(&show, 0.02);
    let live =
        w.e.layers(out)
            .iter()
            .find(|l| {
                w.e.active
                    .iter()
                    .any(|a| a.instance == l.instance && a.cue_id == ids[0])
            })
            .map(|l| l.transform)
            .expect("up");
    assert!(
        (live.x - 0.13).abs() < 1e-3 && (live.y - 0.07).abs() < 1e-3,
        "{live:?}"
    );
    assert_eq!(live, transform(&show, ids[0]));
    let b = w.button(to, false);
    w.frame(&mut show, &mut st, vec![b]);
}

fn wheel(w: &mut Win, show: &mut Show, st: &mut UiState, at: Pos2) {
    w.frame(show, st, vec![Event::PointerMoved(at)]);
    w.frame(
        show,
        st,
        vec![Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, 200.0),
            phase: egui::TouchPhase::Move,
            modifiers: Modifiers::NONE,
        }],
    );
    for _ in 0..30 {
        w.frame(show, st, vec![]);
    }
}

fn space(pressed: bool) -> Event {
    Event::Key {
        key: egui::Key::Space,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn space_is_always_go_over_a_preview_and_there_is_no_pan_at_fit() {
    let (mut show, mut st, ids, _, host) = setup(false, 1);
    let mut w = Win::new();
    w.settle(&mut show, &mut st);
    let fit = w.picture(host);
    // A drag on nothing at 100 % pans nothing.
    let empty = fit.left_top() + vec2(6.0, 6.0);
    w.drag(&mut show, &mut st, empty, empty + vec2(40.0, 25.0), 0.0);
    assert_eq!(w.picture(host), fit, "no pan at fit");
    // Space over the preview, after that click on nothing: GO.
    w.e.playhead = Some(ids[0]);
    w.frame(&mut show, &mut st, vec![Event::PointerMoved(fit.center())]);
    w.frame(&mut show, &mut st, vec![space(true), space(false)]);
    w.settle(&mut show, &mut st);
    assert!(
        w.e.active.iter().any(|a| a.cue_id == ids[0]),
        "GO fired at fit"
    );
    // Zoomed in, pointing at it: still GO.
    w.e = Engine::for_tests();
    w.e.playhead = Some(ids[0]);
    wheel(&mut w, &mut show, &mut st, fit.center());
    assert!(w.picture(host).width() > fit.width() * 1.2);
    w.frame(&mut show, &mut st, vec![Event::PointerMoved(fit.center())]);
    w.frame(&mut show, &mut st, vec![space(true), space(false)]);
    w.settle(&mut show, &mut st);
    assert!(
        w.e.active.iter().any(|a| a.cue_id == ids[0]),
        "GO fired zoomed"
    );
    // Zoomed, a drag on nothing pans, once past the slop.
    let before = w.picture(host);
    let bars_empty = fit.left_top() + vec2(3.0, 3.0);
    w.frame(&mut show, &mut st, vec![Event::PointerMoved(bars_empty)]);
    let b = w.button(bars_empty, true);
    w.frame(&mut show, &mut st, vec![b]);
    w.frame(
        &mut show,
        &mut st,
        vec![Event::PointerMoved(bars_empty + vec2(1.0, 0.0))],
    );
    assert_eq!(w.picture(host), before, "inside the slop: no pan");
    let b = w.button(bars_empty + vec2(1.0, 0.0), false);
    w.frame(&mut show, &mut st, vec![b]);
}

#[test]
fn a_popped_out_preview_drags_as_one_undo_step_and_nudges() {
    let (mut show, mut st, ids, _, host) = setup(false, 1);
    st.layout.pop_out(Pane::Preview(0));
    let mut w = Win::new();
    let pop = egui::Context::default();
    let mut pt = 1.0;
    // A frame of the main window, then one of the pop-out with `events`.
    let mut both = |w: &mut Win, show: &mut Show, st: &mut UiState, events: Vec<Event>| {
        w.frame(show, st, vec![]);
        pt += 1.0 / 60.0;
        let mut ev = vec![Event::ModifiersChanged(w.mods)];
        ev.extend(events);
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
            time: Some(pt),
            events: ev,
            ..Default::default()
        };
        let e = &mut w.e;
        let mut out = pop.run_ui(input, |ui| draw_popout(ui, Pane::Preview(0), show, e, st));
        out.textures_delta.clear();
    };
    for _ in 0..3 {
        both(&mut w, &mut show, &mut st, vec![]);
    }
    let boxes: Vec<(CueId, [Pos2; 4], bool)> = pop
        .data(|d| d.get_temp(test_key("preview_edit_boxes", host)))
        .unwrap_or_default();
    assert_eq!(boxes.len(), 1, "the pop-out shows the box");
    let pic: Rect = pop
        .data(|d| d.get_temp(test_key("preview_edit_rect", host)))
        .unwrap();
    let from = middle(boxes[0].1);
    let to = from + vec2(pic.width() * 0.13, pic.height() * 0.07);
    let btn = |p, pressed| Event::PointerButton {
        pos: p,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    both(&mut w, &mut show, &mut st, vec![Event::PointerMoved(from)]);
    both(&mut w, &mut show, &mut st, vec![btn(from, true)]);
    both(&mut w, &mut show, &mut st, vec![Event::PointerMoved(to)]);
    w.t += 2.0;
    both(&mut w, &mut show, &mut st, vec![]);
    both(&mut w, &mut show, &mut st, vec![btn(to, false)]);
    for _ in 0..3 {
        both(&mut w, &mut show, &mut st, vec![]);
    }
    let t = transform(&show, ids[0]);
    assert!((t.x - 0.13).abs() < 1e-3, "{t:?}");
    // The arrows, pressed in the pop-out, nudge.
    assert_eq!(st.preview_edit.focus, Some(host));
    let key = |pressed| Event::Key {
        key: egui::Key::ArrowLeft,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    both(&mut w, &mut show, &mut st, vec![key(true), key(false)]);
    for _ in 0..3 {
        both(&mut w, &mut show, &mut st, vec![]);
    }
    let t2 = transform(&show, ids[0]);
    assert!((t2.x - (t.x - 1.0 / 1920.0)).abs() < 1e-6, "{t2:?}");
    // Undo: the nudge, then the whole drag.
    let mut e = Engine::for_tests();
    apply(Action::Undo, &mut show, &mut e, &mut st);
    assert_eq!(transform(&show, ids[0]).x, t.x);
    apply(Action::Undo, &mut show, &mut e, &mut st);
    assert_eq!(transform(&show, ids[0]).x, 0.0);
    assert!(!st.history.can_undo(), "the drag was one step");
}

/// A popped-out Preview pane's window, drawn after each main frame.
struct Pop {
    ctx: egui::Context,
    t: f64,
}

impl Pop {
    fn new() -> Pop {
        Pop {
            ctx: egui::Context::default(),
            t: 1.0,
        }
    }

    /// A frame of the main window (with `main`), then one of the pop-out (with `here`).
    fn both(
        &mut self,
        w: &mut Win,
        show: &mut Show,
        st: &mut UiState,
        main: Vec<Event>,
        here: Vec<Event>,
    ) {
        w.frame(show, st, main);
        self.t += 1.0 / 60.0;
        let mut ev = vec![Event::ModifiersChanged(w.mods)];
        ev.extend(here);
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
            time: Some(self.t),
            events: ev,
            ..Default::default()
        };
        let e = &mut w.e;
        let mut out = self
            .ctx
            .run_ui(input, |ui| draw_popout(ui, Pane::Preview(0), show, e, st));
        out.textures_delta.clear();
    }
}

fn press(p: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos: p,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn arrow(key: egui::Key) -> Vec<Event> {
    let k = |pressed| Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    vec![k(true), k(false)]
}

#[test]
fn a_click_in_another_window_gives_the_arrows_back_to_the_cue_list() {
    let (mut show, mut st, ids, _, host) = setup(false, 2);
    st.layout.pop_out(Pane::Preview(0));
    let mut w = Win::new();
    let mut pop = Pop::new();
    for _ in 0..3 {
        pop.both(&mut w, &mut show, &mut st, vec![], vec![]);
    }
    let boxes: Vec<(CueId, [Pos2; 4], bool)> = pop
        .ctx
        .data(|d| d.get_temp(test_key("preview_edit_boxes", host)))
        .unwrap_or_default();
    let c = middle(boxes[0].1);
    // A click on the picture in the pop-out: its arrows.
    pop.both(
        &mut w,
        &mut show,
        &mut st,
        vec![],
        vec![Event::PointerMoved(c)],
    );
    pop.both(&mut w, &mut show, &mut st, vec![], vec![press(c, true)]);
    pop.both(&mut w, &mut show, &mut st, vec![], vec![press(c, false)]);
    assert_eq!(st.preview_edit.focus, Some(host));
    // A click in the main window's cue list, then ↓: the selection moves.
    let list = Pos2::new(400.0, 420.0);
    pop.both(
        &mut w,
        &mut show,
        &mut st,
        vec![Event::PointerMoved(list)],
        vec![],
    );
    pop.both(&mut w, &mut show, &mut st, vec![press(list, true)], vec![]);
    pop.both(&mut w, &mut show, &mut st, vec![press(list, false)], vec![]);
    let before = transform(&show, ids[0]);
    pop.both(
        &mut w,
        &mut show,
        &mut st,
        arrow(egui::Key::ArrowDown),
        vec![],
    );
    for _ in 0..3 {
        pop.both(&mut w, &mut show, &mut st, vec![], vec![]);
    }
    assert_eq!(st.selected, Some(ids[1]), "↓ moved the selection");
    assert_eq!(transform(&show, ids[0]), before, "no picture moved");
    assert!(!st.history.can_undo(), "the show wasn't edited");
}

#[test]
fn choosing_a_cue_another_way_gives_the_arrows_back() {
    let (mut show, mut st, ids, _, host) = setup(false, 2);
    let mut w = Win::new();
    w.settle(&mut show, &mut st);
    let c = middle(w.boxes(host)[0].1);
    w.click(&mut show, &mut st, c);
    assert_eq!(st.preview_edit.focus, Some(host));
    let mut e = Engine::for_tests();
    apply(Action::Select(ids[1]), &mut show, &mut e, &mut st);
    assert_eq!(st.preview_edit.focus, None);
}

#[test]
fn a_drag_whose_preview_goes_away_ends_as_one_step() {
    let (mut show, mut st, ids, _, host) = setup(false, 1);
    let mut w = Win::new();
    w.settle(&mut show, &mut st);
    let pic = w.picture(host);
    let from = middle(w.boxes(host)[0].1);
    let to = from + vec2(pic.width() * 0.13, pic.height() * 0.07);
    w.frame(&mut show, &mut st, vec![Event::PointerMoved(from)]);
    w.frame(&mut show, &mut st, vec![press(from, true)]);
    w.frame(&mut show, &mut st, vec![Event::PointerMoved(to)]);
    w.frame(&mut show, &mut st, vec![]);
    assert!(st.preview_edit.dragging());
    // The classic Preview pane is no longer drawn (the new interface's Editor has its own).
    st.prefs.new_layout = true;
    // (Once its preview has missed frames and a moment has passed.)
    let t0 = std::time::Instant::now();
    while st.preview_edit.dragging() {
        assert!(
            t0.elapsed().as_secs() < 5,
            "the drag ended with its preview"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
        w.frame(&mut show, &mut st, vec![]);
    }
    w.frame(&mut show, &mut st, vec![press(to, false)]);
    w.settle(&mut show, &mut st);
    let moved = transform(&show, ids[0]);
    assert!((moved.x - 0.13).abs() < 1e-3);
    let mut e = Engine::for_tests();
    apply(Action::Undo, &mut show, &mut e, &mut st);
    assert_eq!(transform(&show, ids[0]).x, 0.0, "one step, closed");
}

#[test]
fn a_show_opened_during_a_drag_is_not_edited_by_it() {
    let (mut show, mut st, _, _, host) = setup(false, 1);
    let mut w = Win::new();
    w.settle(&mut show, &mut st);
    let pic = w.picture(host);
    let from = middle(w.boxes(host)[0].1);
    w.frame(&mut show, &mut st, vec![Event::PointerMoved(from)]);
    w.frame(&mut show, &mut st, vec![press(from, true)]);
    w.frame(
        &mut show,
        &mut st,
        vec![Event::PointerMoved(from + vec2(20.0, 0.0))],
    );
    assert!(st.preview_edit.dragging());
    // Another show, with a cue of the same id, comes in under the held button.
    let (other, _, other_ids, _, _) = setup(false, 1);
    show = other;
    st.show_epoch += 1;
    let to = from + vec2(pic.width() * 0.2, 0.0);
    w.frame(&mut show, &mut st, vec![Event::PointerMoved(to)]);
    w.frame(&mut show, &mut st, vec![]);
    w.frame(&mut show, &mut st, vec![press(to, false)]);
    w.settle(&mut show, &mut st);
    assert_eq!(
        transform(&show, other_ids[0]).x,
        0.0,
        "the new show is untouched"
    );
    assert!(!st.preview_edit.dragging());
}

#[test]
fn a_drag_out_and_back_within_the_slop_still_follows() {
    let (mut show, mut st, ids, _, host) = setup(false, 1);
    let mut w = Win::new();
    w.settle(&mut show, &mut st);
    let pic = w.picture(host);
    let from = middle(w.boxes(host)[0].1);
    w.frame(&mut show, &mut st, vec![Event::PointerMoved(from)]);
    w.frame(&mut show, &mut st, vec![press(from, true)]);
    w.frame(
        &mut show,
        &mut st,
        vec![Event::PointerMoved(from + vec2(30.0, 0.0))],
    );
    assert!(transform(&show, ids[0]).x > 0.0);
    w.frame(
        &mut show,
        &mut st,
        vec![Event::PointerMoved(from + vec2(1.0, 0.0))],
    );
    w.frame(
        &mut show,
        &mut st,
        vec![press(from + vec2(1.0, 0.0), false)],
    );
    w.settle(&mut show, &mut st);
    let x = transform(&show, ids[0]).x;
    assert!(
        x.abs() < 3.0 / pic.width(),
        "it came back with the pointer: {x}"
    );
}

#[test]
fn a_text_on_a_display_of_another_shape_is_boxed_as_it_is_drawn() {
    let mut show = Show::default();
    let home = show.outputs[0].id;
    let other = show.add_display();
    let mut c = show.make_cue(CueType::Text, None, 0);
    if let Some(m) = c.kind.media_mut() {
        m.output = Some(home);
        m.also_on = vec![other];
        m.fit = Fit::Contain;
    }
    let id = c.id;
    show.cues.push(c);
    let mut st = UiState::default();
    st.previews.push(preview_of(home));
    let mut p = preview_of(other);
    p.canvas = (1024, 768);
    p.picture = (1024, 768);
    p.name = "Display 2".into();
    st.previews.push(p);
    st.layout.preview_mut(0).output = Some(other);
    st.selected = Some(id);
    let mut w = Win::new();
    w.settle(&mut show, &mut st);
    let pic = w.picture(0);
    let b = w.boxes(0);
    assert_eq!(b.len(), 1);
    let c = b[0].1;
    // Text is stretched over each display (`Fit::Stretch`): the whole of it.
    assert!((c[0] - pic.min).length() < 0.5, "{c:?} {pic:?}");
    assert!((c[2] - pic.max).length() < 0.5, "{c:?} {pic:?}");
}

#[test]
fn a_picture_held_by_an_outside_value_is_not_boxed_as_up() {
    let (mut show, mut st, ids, out, host) = setup(false, 1);
    let mut w = Win::new();
    w.up(&show, ids[0], out);
    w.settle(&mut show, &mut st);
    assert!(w.boxes(host)[0].2, "up where it is stored");
    // An outside fader takes its position: it isn't where the box says.
    let reached =
        w.e.set_from_outside(ids[0], crate::show::ValueTarget::X, 0.3, true);
    assert_eq!(reached, 1);
    for _ in 0..5 {
        w.e.tick(&show, 0.02);
    }
    w.settle(&mut show, &mut st);
    assert!(
        !w.boxes(host)[0].2,
        "drawn as a ghost: something else holds it"
    );
    // A drag says so.
    let pic = w.picture(host);
    let from = middle(w.boxes(host)[0].1);
    w.frame(&mut show, &mut st, vec![Event::PointerMoved(from)]);
    w.frame(&mut show, &mut st, vec![press(from, true)]);
    w.frame(
        &mut show,
        &mut st,
        vec![Event::PointerMoved(from + vec2(pic.width() * 0.1, 0.0))],
    );
    let words = st.preview_edit.readout.clone().unwrap_or_default();
    assert!(words.contains("holds"), "{words}");
    w.frame(&mut show, &mut st, vec![press(from, false)]);
}

#[test]
fn a_zoom_stays_drawable_when_the_preview_grows() {
    let (mut show, mut st, _, _, host) = setup(false, 1);
    let mut w = Win::new();
    w.size = vec2(640.0, 400.0);
    w.settle(&mut show, &mut st);
    let fit = w.picture(host);
    for _ in 0..6 {
        wheel(&mut w, &mut show, &mut st, fit.center());
    }
    w.size = vec2(4000.0, 2400.0);
    for _ in 0..4 {
        w.frame(&mut show, &mut st, vec![]);
    }
    let r = w.picture(host);
    let ppp = w.ctx.pixels_per_point();
    assert!(
        r.width().max(r.height()) * ppp <= 6000.5,
        "{r:?} drawn {} px across",
        r.width() * ppp
    );
}

#[test]
fn a_go_during_a_drag_leaves_the_drag_one_step() {
    let (mut show, mut st, ids, _, host) = setup(false, 2);
    let mut w = Win::new();
    w.settle(&mut show, &mut st);
    w.e.playhead = Some(ids[1]);
    let pic = w.picture(host);
    let from = middle(w.boxes(host)[0].1);
    let half = from + vec2(pic.width() * 0.06, 0.0);
    let to = from + vec2(pic.width() * 0.13, pic.height() * 0.07);
    w.frame(&mut show, &mut st, vec![Event::PointerMoved(from)]);
    w.frame(&mut show, &mut st, vec![press(from, true)]);
    w.frame(&mut show, &mut st, vec![Event::PointerMoved(half)]);
    // GO from the keyboard, mid-drag.
    w.frame(&mut show, &mut st, arrow(egui::Key::Num0));
    w.frame(&mut show, &mut st, vec![Event::PointerMoved(to)]);
    w.frame(&mut show, &mut st, vec![press(to, false)]);
    w.settle(&mut show, &mut st);
    assert!(w.e.active.iter().any(|a| a.cue_id == ids[1]), "GO fired");
    let mut e = Engine::for_tests();
    apply(Action::Undo, &mut show, &mut e, &mut st);
    assert_eq!(
        transform(&show, ids[0]).x,
        0.0,
        "one undo undoes the whole drag"
    );
}

impl Pop {
    /// A frame of the pop-out alone (the main window not drawn meanwhile).
    fn only(&mut self, w: &mut Win, show: &mut Show, st: &mut UiState, here: Vec<Event>) {
        self.t += 1.0 / 60.0;
        let mut ev = vec![Event::ModifiersChanged(w.mods)];
        ev.extend(here);
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
            time: Some(self.t),
            events: ev,
            ..Default::default()
        };
        let e = &mut w.e;
        let mut out = self
            .ctx
            .run_ui(input, |ui| draw_popout(ui, Pane::Preview(0), show, e, st));
        out.textures_delta.clear();
    }

    fn boxes(&self, host: u8) -> Vec<(CueId, [Pos2; 4], bool)> {
        self.ctx
            .data(|d| d.get_temp(test_key("preview_edit_boxes", host)))
            .unwrap_or_default()
    }
}

/// Real time passes (a window at rest draws nothing meanwhile).
fn rest(ms: u64) {
    let t0 = std::time::Instant::now();
    while t0.elapsed() < std::time::Duration::from_millis(ms) {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[test]
fn a_preview_at_rest_still_knows_its_pictures_and_its_arrows() {
    let (mut show, mut st, ids, out, host) = setup(false, 2);
    if let Some(m) = show.cue_mut(ids[1]).and_then(|c| c.kind.media_mut()) {
        m.transform.x = 0.2;
    }
    let mut w = Win::new();
    w.up(&show, ids[0], out);
    w.up(&show, ids[1], out);
    w.settle(&mut show, &mut st);
    let pic = w.picture(host);
    // Where only the second is.
    let only_second = pic.min + vec2(pic.width() * 1600.0 / 1920.0, pic.height() * 0.5);
    // More than a second with nothing drawn, then one steady click.
    rest(1100);
    w.frame(
        &mut show,
        &mut st,
        vec![Event::PointerMoved(only_second), press(only_second, true)],
    );
    w.frame(&mut show, &mut st, vec![press(only_second, false)]);
    w.settle(&mut show, &mut st);
    assert_eq!(st.selected, Some(ids[1]), "the click selected its picture");
    assert_eq!(st.preview_edit.focus, Some(host));
    // At rest again, then an arrow: the picture moves, not the selection.
    rest(1100);
    w.frame(&mut show, &mut st, arrow(egui::Key::ArrowRight));
    w.settle(&mut show, &mut st);
    assert_eq!(st.selected, Some(ids[1]));
    assert!(
        (transform(&show, ids[1]).x - (0.2 + 1.0 / 1920.0)).abs() < 1e-6,
        "{:?}",
        transform(&show, ids[1])
    );
}

/// A pop-out with its drag under way on the first cue; the main window has
/// had its frames between.
fn pop_drag() -> (Show, UiState, Vec<CueId>, Win, Pop, Pos2, Rect) {
    let (mut show, mut st, ids, _, host) = setup(false, 1);
    st.layout.pop_out(Pane::Preview(0));
    let mut w = Win::new();
    let mut pop = Pop::new();
    for _ in 0..3 {
        pop.both(&mut w, &mut show, &mut st, vec![], vec![]);
    }
    let pic: Rect = pop
        .ctx
        .data(|d| d.get_temp(test_key("preview_edit_rect", host)))
        .unwrap();
    let from = middle(pop.boxes(host)[0].1);
    pop.both(
        &mut w,
        &mut show,
        &mut st,
        vec![],
        vec![Event::PointerMoved(from)],
    );
    pop.both(&mut w, &mut show, &mut st, vec![], vec![press(from, true)]);
    pop.both(
        &mut w,
        &mut show,
        &mut st,
        vec![],
        vec![Event::PointerMoved(from + vec2(20.0, 0.0))],
    );
    assert!(st.preview_edit.dragging());
    (show, st, ids, w, pop, from, pic)
}

#[test]
fn a_pop_out_drag_does_not_edit_a_show_opened_meanwhile() {
    let (_, mut st, _, mut w, mut pop, from, pic) = pop_drag();
    let (other, _, other_ids, _, _) = setup(false, 1);
    let mut show = other;
    st.show_epoch += 1;
    // The pop-out draws before the main window has noticed.
    let to = from + vec2(pic.width() * 0.2, 0.0);
    pop.only(&mut w, &mut show, &mut st, vec![Event::PointerMoved(to)]);
    pop.only(&mut w, &mut show, &mut st, vec![]);
    assert_eq!(
        transform(&show, other_ids[0]).x,
        0.0,
        "the new show is untouched"
    );
    pop.only(&mut w, &mut show, &mut st, vec![press(to, false)]);
}

#[test]
fn a_pop_out_drag_lives_through_main_frames_without_it() {
    let (mut show, mut st, ids, mut w, mut pop, from, pic) = pop_drag();
    // The main window draws a few times in a row (a discarded pass too).
    for _ in 0..3 {
        w.frame(&mut show, &mut st, vec![]);
    }
    assert!(st.preview_edit.dragging(), "still dragging");
    let to = from + vec2(pic.width() * 0.13, 0.0);
    pop.both(
        &mut w,
        &mut show,
        &mut st,
        vec![],
        vec![Event::PointerMoved(to)],
    );
    pop.both(&mut w, &mut show, &mut st, vec![], vec![press(to, false)]);
    for _ in 0..3 {
        pop.both(&mut w, &mut show, &mut st, vec![], vec![]);
    }
    assert!((transform(&show, ids[0]).x - 0.13).abs() < 1e-3);
}

#[test]
fn a_picture_dragged_between_engine_ticks_stays_up() {
    let (mut show, mut st, ids, out, host) = setup(false, 1);
    let mut w = Win::new();
    w.up(&show, ids[0], out);
    w.settle(&mut show, &mut st);
    let pic = w.picture(host);
    let from = middle(w.boxes(host)[0].1);
    w.frame(&mut show, &mut st, vec![Event::PointerMoved(from)]);
    w.frame(&mut show, &mut st, vec![press(from, true)]);
    w.frame(
        &mut show,
        &mut st,
        vec![Event::PointerMoved(from + vec2(pic.width() * 0.1, 0.0))],
    );
    // No engine tick: its picture hasn't caught up yet, nothing holds it.
    w.frame(&mut show, &mut st, vec![]);
    assert!(w.boxes(host)[0].2, "drawn up mid-drag");
    let words = st.preview_edit.readout.clone().unwrap_or_default();
    assert!(!words.contains("holds"), "{words}");
    w.frame(&mut show, &mut st, vec![press(from, false)]);
}

#[test]
fn a_picture_turned_by_no_number_is_not_held() {
    let (mut show, mut st, ids, out, host) = setup(false, 1);
    if let Some(m) = show.cue_mut(ids[0]).and_then(|c| c.kind.media_mut()) {
        m.transform.rotation = f32::NAN;
    }
    let mut w = Win::new();
    w.up(&show, ids[0], out);
    for _ in 0..3 {
        w.e.tick(&show, 0.02);
    }
    w.settle(&mut show, &mut st);
    assert!(w.boxes(host)[0].2, "up, not held");
}

#[test]
fn deleting_a_picture_mid_drag_is_a_step_of_its_own() {
    let (mut show, mut st, ids, _, host) = setup(false, 1);
    let mut w = Win::new();
    w.settle(&mut show, &mut st);
    let pic = w.picture(host);
    let from = middle(w.boxes(host)[0].1);
    let to = from + vec2(pic.width() * 0.13, pic.height() * 0.07);
    w.frame(&mut show, &mut st, vec![Event::PointerMoved(from)]);
    w.frame(&mut show, &mut st, vec![press(from, true)]);
    w.frame(&mut show, &mut st, vec![Event::PointerMoved(to)]);
    w.frame(&mut show, &mut st, vec![]);
    w.frame(&mut show, &mut st, arrow(egui::Key::Delete));
    w.frame(&mut show, &mut st, vec![press(to, false)]);
    w.settle(&mut show, &mut st);
    assert!(show.cue(ids[0]).is_none(), "deleted");
    let mut e = Engine::for_tests();
    apply(Action::Undo, &mut show, &mut e, &mut st);
    let t = transform(&show, ids[0]);
    assert!(
        (t.x - 0.13).abs() < 1e-3,
        "back, where it was dragged to: {t:?}"
    );
    apply(Action::Undo, &mut show, &mut e, &mut st);
    assert_eq!(transform(&show, ids[0]).x, 0.0, "then the drag");
}

/// A selected picture's shape mask: its middle handle moves the mask (not
/// the picture) as one undo step; on a corner the picture's own handle and
/// the mask's share, the picture's is taken.
#[test]
fn a_masks_handles_drag_the_mask_and_a_pictures_corner_wins_a_tie() {
    let (mut show, mut st, ids, _, host) = setup(false, 1);
    let whole = crate::show::MaskShape {
        width: 1.0,
        height: 1.0,
        ..Default::default()
    };
    show.cue_mut(ids[0])
        .unwrap()
        .kind
        .media_mut()
        .unwrap()
        .mask
        .shape = Some(whole.clone());
    let mut w = Win::new();
    w.settle(&mut show, &mut st);
    let c = w.boxes(host)[0].1;
    // The shared corner: the picture's handle.
    w.drag(&mut show, &mut st, c[2], c[2] + vec2(60.0, 10.0), 0.0);
    let t = transform(&show, ids[0]);
    assert!(t.scale_x > 0.55, "the picture was scaled: {t:?}");
    let mask = |show: &Show| {
        show.cue(ids[0])
            .unwrap()
            .kind
            .media()
            .unwrap()
            .mask
            .shape
            .clone()
            .unwrap()
    };
    assert_eq!(mask(&show), whole, "the mask wasn't touched");
    // The middle: the mask moves, the picture doesn't, one undo step.
    let c = w.boxes(host)[0].1;
    let mid = middle(c);
    let before = transform(&show, ids[0]);
    w.drag(&mut show, &mut st, mid, mid + vec2(30.0, 0.0), 0.0);
    assert!(mask(&show).x > 0.02, "{:?}", mask(&show));
    assert_eq!(transform(&show, ids[0]), before);
    let mut e = Engine::for_tests();
    apply(Action::Undo, &mut show, &mut e, &mut st);
    assert_eq!(mask(&show), whole, "one undo puts the mask back");
}
