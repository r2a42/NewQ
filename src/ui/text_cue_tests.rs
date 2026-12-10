//! A text cue's pages in the whole window at 1280×760, in both interfaces, by
//! mouse: the toolbar styling the words selected, the Style tab, and a font
//! this computer hasn't said in the inspector and the status bar.

use super::*;
use crate::engine::Engine;
use crate::show::props::Part;
use crate::show::{TextFont, TextSpan};
use crate::ui::{UiState, draw};
use egui::text::{CCursor, CCursorRange};
use egui::{Event, PointerButton, Pos2, RawInput, Rect, vec2};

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
        let mut spots = Vec::new();
        fn walk(s: &egui::Shape, out: &mut Vec<(String, Pos2)>) {
            match s {
                egui::Shape::Text(t) => out.push((
                    t.galley.text().to_string(),
                    t.pos + t.galley.rect.center().to_vec2(),
                )),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        for c in &out.shapes {
            walk(&c.shape, &mut spots);
        }
        self.spots = spots;
    }

    fn settle(&mut self, show: &mut Show, st: &mut UiState) {
        for _ in 0..3 {
            self.frame(show, st, vec![]);
        }
    }

    fn has(&self, words: &str) -> bool {
        self.spots.iter().any(|(t, _)| t.trim() == words)
    }

    fn has_start(&self, words: &str) -> bool {
        self.spots
            .iter()
            .any(|(t, _)| t.trim_start().starts_with(words))
    }

    fn at(&self, words: &str) -> Pos2 {
        self.spots
            .iter()
            .find(|(t, _)| t.trim() == words)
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
        assert!(Rect::from_min_size(Pos2::ZERO, SIZE).contains(p), "{p:?}");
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

    /// Select characters `from..to` in the text box of cue `id`, as a drag would.
    fn select(&mut self, id: CueId, from: usize, to: usize) {
        let mut s =
            egui::text_edit::TextEditState::load(&self.ctx, words_id(id)).unwrap_or_default();
        s.cursor.set_char_range(Some(CCursorRange::two(
            CCursor::new(from),
            CCursor::new(to),
        )));
        s.store(&self.ctx, words_id(id));
        self.ctx.memory_mut(|m| m.request_focus(words_id(id)));
    }
}

fn text_show() -> (Show, CueId) {
    let mut show = Show::default();
    show.add_display();
    let mut c = show.make_cue(CueType::Text, None, 0);
    if let CueKind::Text(t) = &mut c.kind {
        t.text = "Hello world".into();
    }
    let id = c.id;
    show.cues.push(c);
    (show, id)
}

fn text_of(show: &Show, id: CueId) -> &TextCue {
    match &show.cue(id).unwrap().kind {
        CueKind::Text(t) => t,
        _ => panic!("not a text"),
    }
}

#[test]
fn the_toolbar_styles_the_words_selected_and_style_has_the_look() {
    for modern in [false, true] {
        let (mut show, id) = text_show();
        let mut st = UiState::default();
        st.prefs.new_layout = modern;
        st.selected = Some(id);
        let mut w = Win::new(&mut show, &mut st);
        assert!(
            w.has("B") && w.has("I") && w.has("Plain"),
            "modern {modern}: {:?}",
            w.spots.iter().map(|s| &s.0).collect::<Vec<_>>()
        );
        assert!(
            w.has_start("Select words in the box"),
            "{:?}",
            w.spots.iter().map(|s| &s.0).collect::<Vec<_>>()
        );
        // "world" selected, then B: a bold span over it, and only it.
        w.select(id, 6, 11);
        w.settle(&mut show, &mut st);
        assert!(w.has_start("5 letters selected"), "modern {modern}");
        w.click(&mut show, &mut st, "B");
        let t = text_of(&show, id);
        assert_eq!(
            t.spans,
            vec![TextSpan {
                from: 6,
                to: 11,
                bold: Some(true),
                ..TextSpan::default()
            }],
            "modern {modern}"
        );
        assert!(!t.bold, "the cue's own stays");
        // Again: off.
        w.select(id, 6, 11);
        w.click(&mut show, &mut st, "B");
        assert!(text_of(&show, id).spans.is_empty());
        // Nothing selected: I is the whole text's.
        w.select(id, 3, 3);
        w.click(&mut show, &mut st, "I");
        assert!(text_of(&show, id).italic);
        assert!(text_of(&show, id).spans.is_empty());

        // The Style tab: the font and the look (its lower rows are below the
        // fold here: the inspector's baseline test sees the whole tab).
        w.click(&mut show, &mut st, "Style");
        assert_eq!(st.inspector.tab(CueType::Text), Part::Style);
        for words in [
            "Font",
            "Family",
            crate::fonts::OWN_FONT,
            "Font file",
            "Add a font file…",
            "Size",
            "Shadow",
            "Bold",
            "Italic",
        ] {
            assert!(w.has(words), "{words} (modern {modern})");
        }
    }
}

#[test]
fn a_font_this_computer_hasnt_is_said_in_the_inspector_and_the_status_bar() {
    crate::fonts::system();
    let (mut show, id) = text_show();
    assert!(font_chip(&show).is_none());
    if let CueKind::Text(t) = &mut show.cue_mut(id).unwrap().kind {
        t.font = TextFont {
            family: "No Such Family 7f3a".into(),
            ..TextFont::default()
        };
    }
    let chip = font_chip(&show).expect("said");
    assert!(chip.short.contains("No Such Family 7f3a"), "{}", chip.short);
    assert!(font_trouble(text_of(&show, id)).is_some());
    let mut st = UiState {
        selected: Some(id),
        ..Default::default()
    };
    let w = Win::new(&mut show, &mut st);
    assert!(w.has_start("⚠ \"No Such Family 7f3a\" isn't installed"));
    assert!(w.has_start("⚠ Font \"No Such Family 7f3a\" not on this computer"));
}

#[test]
fn a_missing_font_file_is_missing_media() {
    let (mut show, id) = text_show();
    let gone = std::env::temp_dir().join("newq-no-such-font-7f3a.ttf");
    if let CueKind::Text(t) = &mut show.cue_mut(id).unwrap().kind {
        t.media.file = gone.clone();
    }
    assert_eq!(crate::relink::missing(&show), vec![(id, gone.clone())]);
    assert_eq!(crate::relink::missing_files(&show), vec![gone]);
    // (No family is missing: the file is the cue's font.)
    assert!(font_chip(&show).is_none());
}

#[test]
fn words_dragged_over_in_the_box_are_what_the_toolbar_styles() {
    for modern in [false, true] {
        dragged(modern);
    }
}

fn dragged(modern: bool) {
    let (mut show, id) = text_show();
    let mut st = UiState {
        selected: Some(id),
        ..Default::default()
    };
    st.prefs.new_layout = modern;
    let mut w = Win::new(&mut show, &mut st);
    // The words' galley: from its left to its middle is "Hello".
    let (galley_text, centre) = w
        .spots
        .iter()
        .find(|(t, _)| t == "Hello world")
        .cloned()
        .expect("the box");
    assert_eq!(galley_text, "Hello world");
    let width = 11.0 * 6.5;
    let (from, to) = (
        egui::pos2(centre.x - width / 2.0 - 2.0, centre.y),
        egui::pos2(centre.x - 3.0, centre.y),
    );
    let b = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    w.frame(&mut show, &mut st, vec![Event::PointerMoved(from)]);
    w.frame(&mut show, &mut st, vec![b(from, true)]);
    w.frame(&mut show, &mut st, vec![Event::PointerMoved(to)]);
    w.frame(&mut show, &mut st, vec![b(to, false)]);
    // (One frame, as egui gives when nothing more happens.)
    assert!(
        w.has_start("letters selected") || w.spots.iter().any(|s| s.0.contains("letters selected")),
        "{:?}",
        w.spots.iter().map(|s| &s.0).collect::<Vec<_>>()
    );
    // A button of the toolbar styles it and keeps it selected.
    let (_, italic) = w
        .spots
        .iter()
        .find(|(t, _)| t == " I ")
        .cloned()
        .expect("the I button");
    w.frame(&mut show, &mut st, vec![Event::PointerMoved(italic)]);
    w.frame(&mut show, &mut st, vec![b(italic, true)]);
    w.frame(&mut show, &mut st, vec![b(italic, false)]);
    w.frame(&mut show, &mut st, vec![]);
    let CueKind::Text(t) = &show.cue(id).unwrap().kind else {
        panic!()
    };
    assert_eq!(
        t.spans
            .iter()
            .find(|s| s.italic == Some(true))
            .map(|s| (s.from, s.to)),
        Some((0, 5)),
        "{:?}",
        t.spans
    );
    assert!(
        w.spots.iter().any(|s| s.0.contains("letters selected")),
        "still selected: {:?}",
        w.spots.iter().map(|s| &s.0).collect::<Vec<_>>()
    );
    // A click elsewhere on the page (a label of Basics) lets it go: the
    // toolbar styles the whole text again.
    let (_, away) = w
        .spots
        .iter()
        .find(|(t, _)| t == "Number")
        .cloned()
        .expect("Basics' Number");
    w.frame(&mut show, &mut st, vec![Event::PointerMoved(away)]);
    w.frame(&mut show, &mut st, vec![b(away, true)]);
    w.frame(&mut show, &mut st, vec![b(away, false)]);
    w.frame(&mut show, &mut st, vec![]);
    assert!(
        !w.spots.iter().any(|s| s.0.contains("letters selected")),
        "{:?}",
        w.spots.iter().map(|s| &s.0).collect::<Vec<_>>()
    );
}
