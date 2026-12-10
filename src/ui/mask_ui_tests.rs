//! The inspector's *Blend and mask* section: on the Effects tab of every cue
//! with a picture (never a sound's), set by the mouse in both interfaces, and
//! a template's offers no track matte.

use super::*;
use crate::show::props::Part;
use egui::{Pos2, RawInput, Rect, vec2};

/// A whole window drawn frame after frame on a clock of its own, with the
/// texts each frame showed and where.
struct Win {
    ctx: egui::Context,
    e: Engine,
    t: f64,
    seen: Vec<(String, Rect)>,
}

impl Win {
    fn new() -> Win {
        Win {
            ctx: egui::Context::default(),
            e: Engine::for_tests(),
            t: 1.0,
            seen: Vec::new(),
        }
    }

    fn frame(&mut self, show: &mut Show, st: &mut UiState, events: Vec<egui::Event>) {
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
        self.seen.clear();
        for c in &out.shapes {
            walk(&c.shape, &mut self.seen);
        }
    }

    fn settle(&mut self, show: &mut Show, st: &mut UiState) {
        for _ in 0..3 {
            self.frame(show, st, vec![]);
        }
    }

    fn has(&self, text: &str) -> bool {
        self.seen.iter().any(|(t, _)| t == text)
    }

    /// Where `text` was drawn last frame (the lowest, if several: the
    /// inspector's is below the menus).
    fn at(&self, text: &str) -> Pos2 {
        self.seen
            .iter()
            .filter(|(t, _)| t == text)
            .map(|(_, r)| r.center())
            .max_by(|a, b| a.y.total_cmp(&b.y))
            .unwrap_or_else(|| panic!("{text:?} isn't drawn"))
    }

    /// Scroll the inspector (by the wheel, over its tab's heading) until
    /// `text` is in sight.
    fn bring(&mut self, show: &mut Show, st: &mut UiState, text: &str) {
        let mut last = None;
        for _ in 0..60 {
            // In sight just under the tab bar (not cut by the tab's top or
            // bottom edge), or as near as the scrolling goes.
            let top = self
                .seen
                .iter()
                .filter(|(t, _)| t == "Effects")
                .map(|(_, r)| r.center().y)
                .fold(f32::MAX, f32::min);
            let now = self.has(text).then(|| self.at(text).y);
            let down = match now {
                Some(y) if y < top + 60.0 => false,
                Some(y) if y <= top + 220.0 || last == Some(y) => return,
                _ => true,
            };
            last = now;
            let wheel = egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, if down { -60.0 } else { 60.0 }),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::NONE,
            };
            let over = Pos2::new(self.at("Basics").x, top + 80.0);
            self.frame(show, st, vec![egui::Event::PointerMoved(over), wheel]);
            self.settle(show, st);
        }
        panic!("{text:?} never came into sight");
    }

    /// Bring `text` into sight and click it.
    fn press(&mut self, show: &mut Show, st: &mut UiState, text: &str) {
        self.bring(show, st, text);
        let p = self.at(text);
        self.click(show, st, p);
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
}

fn show_of(kinds: &[CueType]) -> (Show, Vec<CueId>) {
    let mut show = Show::default();
    let mut ids = Vec::new();
    for ty in kinds {
        let c = show.make_cue(*ty, None, show.cues.len());
        ids.push(c.id);
        show.cues.push(c);
    }
    (show, ids)
}

#[test]
fn every_cue_with_a_picture_has_blend_and_mask_on_its_effects_tab() {
    let kinds = [
        CueType::Video,
        CueType::Image,
        CueType::Text,
        CueType::Shape,
        CueType::Camera,
        CueType::Shader,
        CueType::Audio,
    ];
    let (mut show, ids) = show_of(&kinds);
    let mut w = Win::new();
    for (ty, id) in kinds.into_iter().zip(ids) {
        let mut st = UiState {
            selected: Some(id),
            ..Default::default()
        };
        st.inspector.set_tab(ty, Part::Effects);
        w.settle(&mut show, &mut st);
        let picture = ty != CueType::Audio;
        assert_eq!(w.has(mask_ui::HEADING), picture, "{ty:?}");
        assert_eq!(w.has("Blend mode"), picture, "{ty:?}");
        assert_eq!(w.has("Shape mask"), picture, "{ty:?}");
        assert_eq!(w.has("Mask picture"), picture, "{ty:?}");
    }
}

#[test]
fn the_shape_mask_mode_and_mask_picture_are_set_by_mouse_in_both_interfaces() {
    for modern in [false, true] {
        let (mut show, ids) = show_of(&[CueType::Video, CueType::Image]);
        let (video, image) = (ids[0], ids[1]);
        let mut st = UiState {
            selected: Some(video),
            ..Default::default()
        };
        st.prefs.new_layout = modern;
        st.inspector.set_tab(CueType::Video, Part::Effects);
        let mut w = Win::new();
        w.settle(&mut show, &mut st);
        let media = |show: &Show| show.cue(video).unwrap().kind.media().unwrap().clone();
        // The shape mask, on.
        w.press(&mut show, &mut st, "Shape mask");
        assert!(media(&show).mask.shape.is_some(), "modern {modern}");
        // A rectangle, inverted.
        w.press(&mut show, &mut st, "Rectangle");
        assert_eq!(
            media(&show).mask.shape.unwrap().kind,
            crate::show::MaskKind::Rectangle
        );
        w.press(&mut show, &mut st, "Invert (show outside the shape)");
        assert!(media(&show).mask.shape.unwrap().invert);
        w.bring(&mut show, &mut st, "Soft edge");
        // The blend mode: Screen, from its list.
        w.press(&mut show, &mut st, "Normal");
        let p = w.at("Screen");
        w.click(&mut show, &mut st, p);
        assert_eq!(media(&show).blend, BlendMode::Screen, "modern {modern}");
        // A track matte: the other cue.
        w.press(&mut show, &mut st, "None");
        let p = w.at("Another cue (track matte)");
        w.click(&mut show, &mut st, p);
        assert_eq!(media(&show).mask.picture, None, "none chosen yet");
        w.press(&mut show, &mut st, mask_ui::CHOOSE);
        let p = w.at("2 · Image");
        w.click(&mut show, &mut st, p);
        assert_eq!(
            media(&show).mask.matte_cue(),
            Some(image),
            "modern {modern}"
        );
        w.bring(&mut show, &mut st, mask_ui::MATTE_WORDS);
        // A file asks for one.
        st.dialogs_asked = Some(Vec::new());
        w.press(&mut show, &mut st, "Another cue (track matte)");
        let p = w.at("A picture file");
        w.click(&mut show, &mut st, p);
        let asked = st.dialogs_asked.take().unwrap();
        assert!(
            asked
                .iter()
                .any(|d| matches!(d, DialogFor::MaskFile(id) if *id == video)),
            "modern {modern}"
        );
    }
}

#[test]
fn a_chosen_mask_file_is_set_on_the_cue_or_template() {
    let (mut show, ids) = show_of(&[CueType::Image]);
    let mut t = show.make_cue(CueType::Text, None, 0);
    t.id = CueId(900);
    show.templates.push(t);
    let mut e = Engine::for_tests();
    let mut st = UiState::default();
    for id in [ids[0], CueId(900)] {
        let a = DialogFor::MaskFile(id).answer(PathBuf::from("/m/oval.png"), false);
        apply(a, &mut show, &mut e, &mut st);
    }
    let file = |c: &Cue| c.kind.media().unwrap().mask.file().cloned();
    assert_eq!(file(&show.cues[0]), Some(PathBuf::from("/m/oval.png")));
    assert_eq!(file(&show.templates[0]), Some(PathBuf::from("/m/oval.png")));
}

/// A cue that takes this one as its track matte isn't offered as this
/// one's: two cues can't be each other's.
#[test]
fn a_cue_that_takes_this_one_is_not_offered_as_its_matte() {
    let (mut show, ids) = show_of(&[CueType::Video, CueType::Image, CueType::Shape]);
    show.cue_mut(ids[1])
        .unwrap()
        .kind
        .media_mut()
        .unwrap()
        .mask
        .picture = Some(crate::show::MaskPicture::cue(ids[0]));
    let mut st = UiState {
        selected: Some(ids[0]),
        ..Default::default()
    };
    st.inspector.set_tab(CueType::Video, Part::Effects);
    let mut w = Win::new();
    w.settle(&mut show, &mut st);
    w.press(&mut show, &mut st, "None");
    let p = w.at("Another cue (track matte)");
    w.click(&mut show, &mut st, p);
    w.press(&mut show, &mut st, mask_ui::CHOOSE);
    assert!(w.has("3 · Shape"), "another picture is offered");
    assert!(!w.has("2 · Image"), "not the cue that takes this one");
}

/// A cue whose track matte cue is no longer in the show says so in the
/// cue list.
#[test]
fn a_cue_whose_matte_cue_is_gone_is_marked_in_the_cue_list() {
    let (mut show, ids) = show_of(&[CueType::Video]);
    show.cue_mut(ids[0])
        .unwrap()
        .kind
        .media_mut()
        .unwrap()
        .mask
        .picture = Some(crate::show::MaskPicture::cue(CueId(4242)));
    let mut st = UiState::default();
    let mut w = Win::new();
    w.settle(&mut show, &mut st);
    assert!(
        w.seen
            .iter()
            .any(|(t, _)| t.starts_with("⚠ no track matte")),
        "marked"
    );
}

/// A mask a newer NewQ wrote, which this one can't read, is said on the
/// Effects tab.
#[test]
fn a_newer_newqs_mask_is_said_in_the_inspector() {
    let (mut show, ids) = show_of(&[CueType::Video]);
    show.cue_mut(ids[0])
        .unwrap()
        .kind
        .media_mut()
        .unwrap()
        .mask
        .unread = Some(crate::show::Kept::new(
        serde_json::json!({"picture": {"channel": "Luma"}}),
    ));
    let mut st = UiState {
        selected: Some(ids[0]),
        ..Default::default()
    };
    st.inspector.set_tab(CueType::Video, Part::Effects);
    let mut w = Win::new();
    w.settle(&mut show, &mut st);
    w.bring(&mut show, &mut st, mask_ui::NEWER_WORDS);
}
