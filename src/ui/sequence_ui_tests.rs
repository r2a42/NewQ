//! Image sequences in the whole window at 1280×760, in both interfaces, by
//! mouse: *Cue ▸ Add ▸ Image sequence…*, the question when a picked picture
//! is a frame of one, and the cue's page (its frames and its rate). The file
//! dialogs are stood in for: their thread's look beside the pick is made
//! here (`look_beside`), and their answer applied as the app does.

use super::*;
use crate::engine::Engine;
use crate::show::{CueType, Show};
use crate::ui::{DialogFor, UiState, apply, draw};
use egui::{Event, PointerButton, Pos2, RawInput, Rect, vec2};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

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
        self.spots = out
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some((
                    t.galley.text().to_string(),
                    t.pos + t.galley.rect.center().to_vec2(),
                )),
                _ => None,
            })
            .collect();
    }

    fn settle(&mut self, show: &mut Show, st: &mut UiState) {
        for _ in 0..3 {
            self.frame(show, st, vec![]);
        }
    }

    fn has(&self, words: &str) -> bool {
        self.spots.iter().any(|(t, _)| t == words)
    }

    fn at(&self, words: &str) -> Pos2 {
        self.spots
            .iter()
            .rev()
            .find(|(t, _)| t == words)
            .map(|(_, p)| *p)
            .unwrap_or_else(|| {
                panic!(
                    "no {words:?} in {:?}",
                    self.spots.iter().map(|s| &s.0).collect::<Vec<_>>()
                )
            })
    }

    fn hover(&mut self, show: &mut Show, st: &mut UiState, words: &str) {
        let p = self.at(words);
        self.frame(show, st, vec![Event::PointerMoved(p)]);
        self.settle(show, st);
    }

    fn click(&mut self, show: &mut Show, st: &mut UiState, words: &str) {
        let p = self.at(words);
        assert!(
            Rect::from_min_size(Pos2::ZERO, SIZE).contains(p),
            "{words} in the window"
        );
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

    /// Frames until `cond` holds (a thread reads a folder meanwhile).
    fn until(
        &mut self,
        show: &mut Show,
        st: &mut UiState,
        what: &str,
        cond: impl Fn(&Win) -> bool,
    ) {
        let t0 = Instant::now();
        while !cond(self) {
            assert!(
                t0.elapsed() < Duration::from_secs(20),
                "never: {what}: {:?}",
                self.spots.iter().map(|s| &s.0).collect::<Vec<_>>()
            );
            std::thread::sleep(Duration::from_millis(10));
            self.frame(show, st, vec![]);
        }
    }

    /// Cue ▸ Add ▸ `item`, which asks for a file: the dialog it asked for.
    fn add(&mut self, show: &mut Show, st: &mut UiState, item: &str) -> DialogFor {
        st.dialogs_asked = Some(Vec::new());
        self.click(show, st, "Cue");
        self.hover(show, st, "Add");
        self.click(show, st, item);
        let asked = st.dialogs_asked.take().unwrap_or_default();
        assert_eq!(asked.len(), 1, "{item}: {asked:?}");
        asked[0].clone()
    }

    /// The file dialog picked `path`: its thread looks beside it, and its
    /// answer is applied.
    fn picked(&mut self, show: &mut Show, st: &mut UiState, dialog: DialogFor, path: &Path) {
        let folder = matches!(dialog, DialogFor::AddSequenceFolder);
        look_beside(&st.seq_offer, path, folder);
        apply(
            dialog.answer(path.to_path_buf(), false),
            show,
            &mut self.e,
            st,
        );
        self.settle(show, st);
    }
}

/// Six numbered pictures (not real ones: nothing here decodes them) and
/// another picture in a folder of their own.
fn frames(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "newq_test_sequence_ui_{name}_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    for n in 1..=6 {
        std::fs::write(d.join(format!("shot_{n:04}.png")), b"x").unwrap();
    }
    std::fs::write(d.join("logo.png"), b"x").unwrap();
    d
}

fn sequence_of(show: &Show) -> Option<(PathBuf, crate::show::ImageSequence)> {
    show.cues.iter().find_map(|c| {
        let m = c.kind.file_media()?;
        Some((m.file.clone(), m.sequence?))
    })
}

#[test]
fn an_image_sequence_is_added_from_the_cue_menu_and_its_rate_is_set_on_its_page() {
    let d = frames("add");
    for modern in [false, true] {
        for folder in [false, true] {
            let mut show = Show::default();
            let mut st = UiState::default();
            st.prefs.new_layout = modern;
            let mut w = Win::new(&mut show, &mut st);
            let (item, pick) = if folder {
                ("🎞 Image sequence from a folder…", d.clone())
            } else {
                ("🎞 Image sequence…", d.join("shot_0003.png"))
            };
            let dialog = w.add(&mut show, &mut st, item);
            assert_eq!(
                dialog,
                if folder {
                    DialogFor::AddSequenceFolder
                } else {
                    DialogFor::AddSequence
                }
            );
            w.picked(&mut show, &mut st, dialog, &pick);
            let (file, seq) = sequence_of(&show).expect("a sequence cue");
            assert_eq!(file, d.join("shot_%04d.png"), "modern {modern}");
            assert_eq!((seq.start, seq.count, seq.fps), (1, 6, 25.0));
            let c = show
                .cues
                .iter()
                .find(|c| c.kind.file_media().is_some())
                .unwrap();
            assert_eq!(c.kind.cue_type(), CueType::Video);
            assert_eq!(c.name, "shot_####.png");
            assert_eq!(st.selected, Some(c.id), "the new cue is picked");
            // Its page: what it is, and its rate.
            let summary = "shot_####.png: 6 frames (0001 to 0006) at 25 a second, 0:00.2";
            w.until(&mut show, &mut st, "its page", |w| w.has(summary));
            assert!(
                w.has("Image sequence") && w.has("Frame rate"),
                "modern {modern}"
            );
            w.click(&mut show, &mut st, "30");
            assert_eq!(sequence_of(&show).unwrap().1.fps, 30.0, "modern {modern}");
            w.until(&mut show, &mut st, "the new rate said", |w| {
                w.has("shot_####.png: 6 frames (0001 to 0006) at 30 a second, 0:00.2")
            });
        }
    }
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_picked_picture_that_is_a_frame_of_a_sequence_asks_and_a_lone_one_does_not() {
    let d = frames("ask");
    let picture = format!("{} {}", CueType::Image.icon(), CueType::Image.label());
    let picture = format!("{picture}…");
    for modern in [false, true] {
        for whole in [true, false] {
            let mut show = Show::default();
            let mut st = UiState::default();
            st.prefs.new_layout = modern;
            let mut w = Win::new(&mut show, &mut st);
            let before = show.cues.len();
            let dialog = w.add(&mut show, &mut st, &picture);
            assert_eq!(dialog, DialogFor::AddCue(CueType::Image));
            w.picked(&mut show, &mut st, dialog, &d.join("shot_0002.png"));
            assert_eq!(show.cues.len(), before, "asked first, nothing added yet");
            assert!(w.has("An image sequence?"), "modern {modern}");
            if whole {
                // Esc is Cancel: nothing added.
                let esc = |pressed| Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: Default::default(),
                };
                w.frame(&mut show, &mut st, vec![esc(true), esc(false)]);
                w.settle(&mut show, &mut st);
                assert!(st.seq_question.is_none() && !w.has("An image sequence?"));
                assert_eq!(show.cues.len(), before);
                let dialog = w.add(&mut show, &mut st, &picture);
                w.picked(&mut show, &mut st, dialog, &d.join("shot_0002.png"));
                assert!(w.has("An image sequence?"));
            }
            if whole {
                w.click(&mut show, &mut st, "Use the whole sequence (6 frames)");
                let (file, seq) = sequence_of(&show).expect("a sequence cue");
                assert_eq!(file, d.join("shot_%04d.png"));
                assert_eq!((seq.start, seq.count), (1, 6));
            } else {
                w.click(&mut show, &mut st, "Just this picture");
                assert!(sequence_of(&show).is_none());
                let c = show.cues.last().unwrap();
                assert_eq!(c.kind.cue_type(), CueType::Image);
                assert_eq!(c.kind.file_media().unwrap().file, d.join("shot_0002.png"));
            }
            assert_eq!(show.cues.len(), before + 1);
            assert!(st.seq_question.is_none() && !w.has("An image sequence?"));
            // A picture with no numbered fellows is added as it always was.
            let dialog = w.add(&mut show, &mut st, &picture);
            w.picked(&mut show, &mut st, dialog, &d.join("logo.png"));
            assert_eq!(show.cues.len(), before + 2, "modern {modern}");
            assert!(st.seq_question.is_none());
            assert_eq!(
                show.cues.last().unwrap().kind.file_media().unwrap().file,
                d.join("logo.png")
            );
        }
    }
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn locating_or_changing_a_sequences_file_asks_for_one_of_its_pictures() {
    let mut show = Show::default();
    let film = show.make_cue(CueType::Video, Some("/m/a.mp4".into()), 0);
    let mut seq = show.make_cue(CueType::Video, Some("/m/shot_%04d.png".into()), 1);
    seq.kind.media_mut().unwrap().sequence = Some(crate::show::ImageSequence {
        start: 1,
        count: 3,
        fps: 25.0,
    });
    let (f, s) = (film.id, seq.id);
    show.cues.push(film);
    show.cues.push(seq);
    use crate::ui::picks_a_frame;
    for (id, want) in [(f, false), (s, true)] {
        assert_eq!(
            picks_a_frame(&show, &DialogFor::LocateFile(id, CueType::Video)),
            want
        );
        assert_eq!(
            picks_a_frame(&show, &DialogFor::BrowseFile(id, CueType::Video)),
            want
        );
    }
    assert!(!picks_a_frame(&show, &DialogFor::AddCue(CueType::Video)));
}

#[test]
fn a_pattern_an_older_newq_left_can_be_played_as_a_sequence_again() {
    let d = frames("older");
    let mut show = Show::default();
    let mut st = UiState::default();
    let c = show.make_cue(CueType::Video, Some(d.join("shot_%04d.png")), 0);
    st.selected = Some(c.id);
    show.cues.push(c);
    let mut w = Win::new(&mut show, &mut st);
    w.until(&mut show, &mut st, "the offer", |w| {
        w.has("Play its 6 frames as a sequence")
    });
    w.click(&mut show, &mut st, "Play its 6 frames as a sequence");
    let (_, seq) = sequence_of(&show).expect("a sequence again");
    assert_eq!((seq.start, seq.count, seq.fps), (1, 6, 25.0));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn changing_relinking_and_checking_a_sequence_list_no_folder_on_the_main_loop() {
    // What the main loop does with a sequence reads no folder: the dialogs'
    // threads and the check's thread do that.
    let d = frames("main_loop");
    let other = d.join("other");
    std::fs::create_dir_all(&other).unwrap();
    for n in 1..=6 {
        std::fs::write(other.join(format!("take_{n:03}.png")), b"x").unwrap();
    }
    let mut show = Show::default();
    let mut c = show.make_cue(CueType::Video, Some(d.join("shot_%04d.png")), 0);
    c.kind.media_mut().unwrap().sequence = Some(crate::show::ImageSequence {
        start: 1,
        count: 6,
        fps: 25.0,
    });
    let id = c.id;
    show.cues.push(c);
    let mut st = UiState::default();
    let mut e = Engine::for_tests();
    let listed = || crate::media::sequence::LISTED.with(|l| l.get());
    let before = listed();
    st.check_media(&show);
    let _ = crate::relink::missing_files(&show);
    // Browse… to a frame of another sequence (no dialog thread: its name).
    apply(
        Action::SetCueFile(id, other.join("take_002.png")),
        &mut show,
        &mut e,
        &mut st,
    );
    let m = show.cue(id).unwrap().kind.media().unwrap().clone();
    assert_eq!(m.file, other.join("take_%03d.png"));
    assert!(m.sequence.is_some());
    // Located elsewhere, and a suggestion used.
    apply(
        Action::RelinkCue(id, d.join("shot_0001.png")),
        &mut show,
        &mut e,
        &mut st,
    );
    assert_eq!(
        show.cue(id).unwrap().kind.media().unwrap().file,
        d.join("shot_%04d.png")
    );
    apply(
        Action::RelinkMany(vec![(d.join("shot_0001.png"), other.join("take_001.png"))]),
        &mut show,
        &mut e,
        &mut st,
    );
    assert_eq!(listed(), before, "a folder was listed on the main loop");
    let _ = std::fs::remove_dir_all(&d);
}
