//! The waveform editor by mouse, in both interfaces: slice markers and
//! envelope points added by a click, dragged, taken away by a right-click,
//! each edit one undo step (a drag held still too), and each slice's plays
//! written over it.

use super::super::*;
use super::{Mode, add_marker, add_point, move_marker, move_point};
use crate::media::waveform::Waveform;
use crate::show::props::Part;
use egui::{Event, PointerButton, Pos2, RawInput, Rect, vec2};

struct Win {
    ctx: egui::Context,
    e: Engine,
    t: f64,
    seen: Vec<String>,
    /// Where each text was drawn last frame.
    at: Vec<(String, Rect)>,
}

impl Win {
    fn new() -> Win {
        Win {
            ctx: egui::Context::default(),
            e: Engine::for_tests(),
            t: 1.0,
            seen: Vec::new(),
            at: Vec::new(),
        }
    }

    fn frame(&mut self, show: &mut Show, st: &mut UiState, events: Vec<Event>) {
        self.t += 1.0 / 60.0;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 4000.0))),
            time: Some(self.t),
            events,
            ..Default::default()
        };
        let e = &mut self.e;
        let mut out = self.ctx.run_ui(input, |ui| draw(ui, show, e, st));
        out.textures_delta.clear();
        fn walk(s: &egui::Shape, out: &mut Vec<(String, Rect)>) {
            match s {
                egui::Shape::Text(t) => {
                    let text = t.galley.text().trim().to_string();
                    if !text.is_empty() {
                        out.push((text, t.galley.rect.translate(t.pos.to_vec2())));
                    }
                }
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut seen = Vec::new();
        for c in &out.shapes {
            walk(&c.shape, &mut seen);
        }
        self.at = seen.clone();
        self.seen = seen.into_iter().map(|(t, _)| t).collect();
    }

    fn settle(&mut self, show: &mut Show, st: &mut UiState) {
        for _ in 0..3 {
            self.frame(show, st, vec![]);
        }
    }

    /// The waveform's rect.
    fn wave(&self) -> Rect {
        self.ctx
            .data(|d| d.get_temp::<Rect>(egui::Id::new("wave_edit_rect")))
            .expect("the waveform is drawn")
    }

    /// The point `k` of the way across the waveform, `y` of the way down.
    fn spot(&self, k: f32, y: f32) -> Pos2 {
        let r = self.wave();
        Pos2::new(r.left() + k * r.width(), r.top() + y * r.height())
    }

    fn button(p: Pos2, button: PointerButton, pressed: bool) -> Event {
        Event::PointerButton {
            pos: p,
            button,
            pressed,
            modifiers: Default::default(),
        }
    }

    /// A drag in steps, held still `pause` seconds half way.
    fn drag(&mut self, show: &mut Show, st: &mut UiState, from: Pos2, to: Pos2, pause: f64) {
        self.frame(show, st, vec![Event::PointerMoved(from)]);
        self.frame(
            show,
            st,
            vec![Self::button(from, PointerButton::Primary, true)],
        );
        for k in 1..=6 {
            let p = from + (to - from) * (k as f32 / 6.0);
            self.frame(show, st, vec![Event::PointerMoved(p)]);
            if k == 3 && pause > 0.0 {
                self.t += pause;
                self.frame(show, st, vec![]);
            }
        }
        self.frame(
            show,
            st,
            vec![Self::button(to, PointerButton::Primary, false)],
        );
        self.settle(show, st);
    }

    fn click_with(&mut self, show: &mut Show, st: &mut UiState, p: Pos2, b: PointerButton) {
        self.frame(show, st, vec![Event::PointerMoved(p)]);
        self.frame(show, st, vec![Self::button(p, b, true)]);
        self.frame(show, st, vec![Self::button(p, b, false)]);
        self.settle(show, st);
    }

    fn click(&mut self, show: &mut Show, st: &mut UiState, p: Pos2) {
        self.click_with(show, st, p, PointerButton::Primary);
    }

    /// Click the text `text` (the lowest drawn: the inspector's).
    fn press(&mut self, show: &mut Show, st: &mut UiState, text: &str) {
        let p = self
            .at
            .iter()
            .filter(|(t, _)| t == text)
            .map(|(_, r)| r.center())
            .max_by(|a, b| a.y.total_cmp(&b.y))
            .unwrap_or_else(|| panic!("{text:?} isn't drawn"));
        self.click(show, st, p);
    }
}

fn sound_show(win: &mut Win) -> (Show, CueId) {
    let mut show = Show::default();
    let c = show.make_cue(CueType::Audio, Some(PathBuf::from("/m/vamp.wav")), 0);
    let id = c.id;
    show.cues.push(c);
    let peaks: Vec<f32> = (0..1000)
        .map(|i| ((i as f32) * 0.05).sin().abs() * 0.8)
        .collect();
    win.e.waveforms.put(
        Path::new("/m/vamp.wav"),
        Waveform {
            duration: 10.0,
            peaks,
        },
    );
    (show, id)
}

fn media(show: &Show, id: CueId) -> MediaCue {
    show.cue(id).unwrap().kind.media().unwrap().clone()
}

fn undo(show: &mut Show, st: &mut UiState) {
    let mut e = Engine::for_tests();
    apply(Action::Undo, show, &mut e, st);
}

#[test]
fn slice_markers_are_added_dragged_and_taken_away_by_mouse_one_undo_step_each() {
    for modern in [false, true] {
        let mut w = Win::new();
        let (mut show, id) = sound_show(&mut w);
        let mut st = UiState {
            selected: Some(id),
            ..Default::default()
        };
        st.prefs.new_layout = modern;
        st.inspector.set_tab(CueType::Audio, Part::Time);
        w.settle(&mut show, &mut st);
        w.press(&mut show, &mut st, Mode::Slices.label());
        // A click at 30 % of the way: a marker at 3 s.
        let p = w.spot(0.3, 0.5);
        w.click(&mut show, &mut st, p);
        let m = media(&show, id);
        assert_eq!(m.slice_markers.len(), 1, "{modern}");
        assert!(
            (m.slice_markers[0].at - 3.0).abs() < 0.03,
            "{modern}: {:?}",
            m.slice_markers
        );
        // Its slices' plays are written over them.
        assert!(
            w.seen.iter().filter(|t| *t == "×1").count() >= 2,
            "{modern}: {:?}",
            w.seen
        );
        // Dragged to 50 %, held still half way past the history's pause.
        let to = w.spot(0.5, 0.5);
        w.drag(&mut show, &mut st, p, to, 2.0);
        let m = media(&show, id);
        assert_eq!(m.slice_markers.len(), 1, "moved, not added");
        assert!(
            (m.slice_markers[0].at - 5.0).abs() < 0.03,
            "{modern}: {:?}",
            m.slice_markers
        );
        // One undo puts the drag back whole; one more takes the click's marker away.
        undo(&mut show, &mut st);
        let m = media(&show, id);
        assert!(
            (m.slice_markers[0].at - 3.0).abs() < 0.03,
            "{modern}: {:?}",
            m.slice_markers
        );
        undo(&mut show, &mut st);
        assert!(media(&show, id).slice_markers.is_empty(), "{modern}");
        assert!(!st.history.can_undo(), "{modern}: two steps");
        // Again, and a right-click takes it away (a step of its own).
        w.settle(&mut show, &mut st);
        let p = w.spot(0.4, 0.5);
        w.click(&mut show, &mut st, p);
        assert_eq!(media(&show, id).slice_markers.len(), 1);
        w.click_with(&mut show, &mut st, p, PointerButton::Secondary);
        assert!(media(&show, id).slice_markers.is_empty(), "{modern}");
        undo(&mut show, &mut st);
        assert_eq!(media(&show, id).slice_markers.len(), 1, "{modern}");
        // A loop until devamped says so over its slice.
        show.cue_mut(id)
            .unwrap()
            .kind
            .media_mut()
            .unwrap()
            .slice_markers[0]
            .plays = 0;
        w.settle(&mut show, &mut st);
        assert!(w.seen.iter().any(|t| t == "loop"), "{modern}");
    }
}

#[test]
fn envelope_points_are_added_on_the_line_dragged_and_taken_away_one_undo_step_each() {
    let mut w = Win::new();
    let (mut show, id) = sound_show(&mut w);
    let mut st = UiState {
        selected: Some(id),
        ..Default::default()
    };
    st.inspector.set_tab(CueType::Audio, Part::Time);
    w.settle(&mut show, &mut st);
    w.press(&mut show, &mut st, Mode::Envelope.label());
    // A click anywhere at 20 %: a point at 2 s on the line (0 dB with none).
    let p = w.spot(0.2, 0.9);
    w.click(&mut show, &mut st, p);
    let m = media(&show, id);
    assert_eq!(m.envelope.len(), 1);
    assert!((m.envelope[0].t - 2.0).abs() < 0.03, "{:?}", m.envelope);
    assert_eq!(m.envelope[0].v, 0.0, "on the line as it was");
    // Dragged from where it is drawn down to the bottom: silent there.
    let r = w.wave();
    let at = Pos2::new(p.x, super::db_to_y(0.0, r));
    let low = Pos2::new(w.spot(0.6, 0.0).x, r.bottom());
    w.drag(&mut show, &mut st, at, low, 1.0);
    let m = media(&show, id);
    assert_eq!(m.envelope.len(), 1);
    assert!((m.envelope[0].t - 6.0).abs() < 0.03, "{:?}", m.envelope);
    assert_eq!(m.envelope[0].v, crate::show::MIN_DB);
    // One undo: back at 2 s and 0 dB.
    undo(&mut show, &mut st);
    let m = media(&show, id);
    assert!(
        (m.envelope[0].t - 2.0).abs() < 0.03 && m.envelope[0].v == 0.0,
        "{:?}",
        m.envelope
    );
    // A right-click on it takes it away.
    w.settle(&mut show, &mut st);
    w.click_with(&mut show, &mut st, at, PointerButton::Secondary);
    assert!(media(&show, id).envelope.is_empty());
    undo(&mut show, &mut st);
    assert_eq!(media(&show, id).envelope.len(), 1);
}

#[test]
fn markers_and_points_keep_their_order_when_moved() {
    let mut m = MediaCue::new(PathBuf::from("/m/a.wav"), None);
    assert_eq!(add_marker(&mut m, 3.0), 0);
    assert_eq!(add_marker(&mut m, 1.0), 0);
    assert_eq!(add_marker(&mut m, 1.0004), 0, "the one there");
    assert_eq!(move_marker(&mut m, 0, 5.0), 1);
    let at: Vec<f64> = m.slice_markers.iter().map(|s| s.at).collect();
    assert_eq!(at, [3.0, 5.0]);
    assert_eq!(add_point(&mut m, 1.0), 0);
    assert_eq!(move_point(&mut m, 0, 2.0, -6.0), 0);
    // A point added between two is on their line.
    assert_eq!(add_point(&mut m, 4.0), 1);
    assert_eq!(move_point(&mut m, 1, 4.0, -18.0), 1);
    assert_eq!(add_point(&mut m, 3.0), 1);
    assert_eq!(m.envelope[1].v, -12.0);
    // Levels are kept to the editor's range.
    move_point(&mut m, 0, 2.0, 99.0);
    assert_eq!(m.envelope[0].v, crate::show::ENVELOPE_MAX_DB);
}
