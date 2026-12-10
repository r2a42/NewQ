//! Content variants in the window, by mouse in both interfaces: the
//! *Variants* section of a cue's Basics tab, Settings ▸ Show ▸ Variants, the
//! choosers in the top bar (Show mode too), the cue list's mark; and a
//! choice switched from OSC and the web remote, the Media manager's lists.

use super::*;
use crate::show::CueVariants;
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
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 1600.0))),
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

    fn has_part(&self, part: &str) -> bool {
        self.seen.iter().any(|(t, _)| t.contains(part))
    }

    /// Where `text` was drawn last frame (the lowest, if several).
    fn at(&self, text: &str) -> Pos2 {
        self.seen
            .iter()
            .filter(|(t, _)| t == text)
            .map(|(_, r)| r.center())
            .max_by(|a, b| a.y.total_cmp(&b.y))
            .unwrap_or_else(|| panic!("{text:?} isn't drawn: {:?}", self.texts()))
    }

    /// Where `text` was drawn last frame (the highest, if several: the top bar's).
    fn top(&self, text: &str) -> Pos2 {
        self.seen
            .iter()
            .filter(|(t, _)| t == text)
            .map(|(_, r)| r.center())
            .min_by(|a, b| a.y.total_cmp(&b.y))
            .unwrap_or_else(|| panic!("{text:?} isn't drawn: {:?}", self.texts()))
    }

    fn texts(&self) -> Vec<&str> {
        self.seen.iter().map(|(t, _)| t.as_str()).collect()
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

    fn press(&mut self, show: &mut Show, st: &mut UiState, text: &str) {
        let p = self.at(text);
        self.click(show, st, p);
    }

    fn type_text(&mut self, show: &mut Show, st: &mut UiState, text: &str) {
        self.frame(show, st, vec![egui::Event::Text(text.into())]);
        self.settle(show, st);
    }
}

/// "Language" with English, French and German, and a video and a text.
fn language_show() -> (Show, u32, [u32; 3], CueId, CueId) {
    let mut show = Show::default();
    let set = show.add_variant_set();
    show.add_variant_choice(set);
    let s = show.variant_set_mut(set).unwrap();
    s.name = "Language".into();
    for (c, name) in s.choices.iter_mut().zip(["English", "French", "German"]) {
        c.name = name.into();
    }
    let ids = [0, 1, 2].map(|i| s.choices[i].id);
    let video = show.make_cue(CueType::Video, Some(PathBuf::from("/m/en.mp4")), 0);
    let mut text = show.make_cue(CueType::Text, None, 1);
    if let CueKind::Text(t) = &mut text.kind {
        t.text = "Welcome".into();
    }
    let (v, t) = (video.id, text.id);
    show.cues.push(video);
    show.cues.push(text);
    (show, set, ids, v, t)
}

#[test]
fn a_cue_follows_a_set_and_is_given_a_file_per_choice_by_mouse_in_both_interfaces() {
    for modern in [false, true] {
        let (mut show, set, [_, fr, _], video, _) = language_show();
        let mut st = UiState {
            selected: Some(video),
            ..Default::default()
        };
        st.prefs.new_layout = modern;
        st.inspector.set_tab(CueType::Video, Part::Basics);
        let mut w = Win::new();
        w.settle(&mut show, &mut st);
        assert!(w.has(variants_ui::HEADING), "modern {modern}");
        // It follows no set yet; Language is chosen from the list.
        w.press(&mut show, &mut st, variants_ui::NO_SET);
        w.press(&mut show, &mut st, "Language");
        assert_eq!(
            show.cue(video).unwrap().follows(),
            Some(set),
            "modern {modern}"
        );
        // A row per choice, the one in use marked; each plays its own file
        // until given one.
        assert!(w.has("● English"), "{:?}", w.texts());
        assert!(w.has("French"), "{:?}", w.texts());
        assert!(w.has("Its own: en.mp4"));
        // French's Choose… asks for a file of a video's kinds.
        st.dialogs_asked = Some(Vec::new());
        let ys: Vec<f32> = ["French"].iter().map(|t| w.at(t).y).collect();
        let choose = w
            .seen
            .iter()
            .filter(|(t, r)| t == "Choose…" && (r.center().y - ys[0]).abs() < 12.0)
            .map(|(_, r)| r.center())
            .next()
            .expect("French's Choose…");
        w.click(&mut show, &mut st, choose);
        let asked = st.dialogs_asked.take().unwrap();
        assert!(
            asked.contains(&DialogFor::VariantFile(video, fr, CueType::Video)),
            "{asked:?}"
        );
        // The answer gives the cue French's file.
        let a = DialogFor::VariantFile(video, fr, CueType::Video)
            .answer(PathBuf::from("/m/fr.mp4"), false);
        apply(a, &mut show, &mut w.e, &mut st);
        w.settle(&mut show, &mut st);
        let v = show.cue(video).unwrap().variants.clone().unwrap();
        assert_eq!(v.file(fr), Some(&PathBuf::from("/m/fr.mp4")));
        assert!(w.has("fr.mp4"), "{:?}", w.texts());
        // × takes it away again.
        let x = w
            .seen
            .iter()
            .filter(|(t, r)| t == "×" && (r.center().y - w.at("fr.mp4").y).abs() < 12.0)
            .map(|(_, r)| r.center())
            .next()
            .expect("French's ×");
        w.click(&mut show, &mut st, x);
        assert!(
            show.cue(video)
                .unwrap()
                .variants
                .as_ref()
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
fn a_text_is_given_words_per_choice() {
    let (mut show, set, [_, fr, _], _, text) = language_show();
    show.cues[1].variants = Some(CueVariants::following(set));
    let mut st = UiState {
        selected: Some(text),
        ..Default::default()
    };
    st.inspector.set_tab(CueType::Text, Part::Basics);
    let mut w = Win::new();
    w.settle(&mut show, &mut st);
    // French's box, by its hint (the cue's own words).
    let fr_y = w.at("French").y;
    let boxes: Vec<Pos2> = w
        .seen
        .iter()
        .filter(|(t, r)| t == "Its own: Welcome" && (r.center().y - fr_y).abs() < 14.0)
        .map(|(_, r)| r.center())
        .collect();
    w.click(&mut show, &mut st, boxes[0]);
    w.type_text(&mut show, &mut st, "Bienvenue");
    let v = show.cue(text).unwrap().variants.clone().unwrap();
    assert_eq!(v.words_for(fr).map(String::as_str), Some("Bienvenue"));
    let played = show.cue(text).unwrap().played(Some(fr)).into_owned();
    assert!(matches!(&played.kind, CueKind::Text(t) if t.text == "Bienvenue"));
}

#[test]
fn a_show_without_sets_points_to_where_they_are_made() {
    let mut show = Show::default();
    let c = show.make_cue(CueType::Image, Some(PathBuf::from("/m/a.png")), 0);
    let id = c.id;
    show.cues.push(c);
    let mut st = UiState {
        selected: Some(id),
        ..Default::default()
    };
    st.inspector.set_tab(CueType::Image, Part::Basics);
    let mut w = Win::new();
    w.settle(&mut show, &mut st);
    assert!(w.has(variants_ui::HEADING));
    assert!(w.has_part(&settings::VARIANTS.path()), "{:?}", w.texts());
    // No top-bar chooser in a show without sets.
    assert!(!w.has("Language"));
}

#[test]
fn sets_and_choices_are_made_renamed_and_removed_on_the_settings_page() {
    let mut show = Show::default();
    let mut st = UiState::default();
    let mut w = Win::new();
    apply(
        Action::OpenSettings(SettingsPage::Show),
        &mut show,
        &mut w.e,
        &mut st,
    );
    w.settle(&mut show, &mut st);
    assert!(w.has(&settings::VARIANTS.heading()), "{:?}", w.texts());
    w.press(&mut show, &mut st, "+ Variant set");
    assert_eq!(show.variants.len(), 1);
    let set = show.variants[0].id;
    assert!(w.has("in use"));
    w.press(&mut show, &mut st, "+ Choice");
    assert_eq!(show.variants[0].choices.len(), 3);
    let b = show.variants[0].choices[1].id;
    apply(Action::ChooseVariant(set, b), &mut show, &mut w.e, &mut st);
    assert_eq!(show.active_choice(set), Some(b));
    // A choice taken out (the one in use: the first is then).
    apply(Action::ChooseVariant(set, b), &mut show, &mut w.e, &mut st);
    let first = show.variants[0].choices[0].id;
    assert!(show.remove_variant_choice(set, b));
    assert_eq!(show.active_choice(set), Some(first));
    w.settle(&mut show, &mut st);
    // A name another choice of the set has is refused, and said; one no
    // other has is taken.
    show.variants[0].choices[0].name = "Choice 2".into();
    show.variants[0].choices[1].name = "Choice".into();
    w.settle(&mut show, &mut st);
    let r = w
        .seen
        .iter()
        .find(|(t, _)| t == "Choice")
        .map(|(_, r)| *r)
        .unwrap();
    w.click(
        &mut show,
        &mut st,
        Pos2::new(r.right() + 60.0, r.center().y),
    );
    w.type_text(&mut show, &mut st, " 2");
    assert_eq!(show.variants[0].choices[1].name, "Choice", "refused");
    assert!(w.has(variants_ui::NAME_TAKEN), "{:?}", w.texts());
    w.type_text(&mut show, &mut st, "b");
    assert_eq!(show.variants[0].choices[1].name, "Choice 2b");
    assert!(!w.has(variants_ui::NAME_TAKEN));
    w.press(&mut show, &mut st, "Remove set");
    assert!(show.variants.is_empty());
}

#[test]
fn the_top_bar_switches_the_choice_in_both_interfaces_and_in_show_mode() {
    for modern in [false, true] {
        for show_mode in [false, true] {
            let (mut show, set, [en, fr, _], _, _) = language_show();
            let mut st = UiState::default();
            st.prefs.new_layout = modern;
            st.show_mode = show_mode;
            let mut w = Win::new();
            w.settle(&mut show, &mut st);
            assert!(w.has("Language"), "modern {modern}: {:?}", w.texts());
            assert_eq!(show.active_choice(set), Some(en));
            let p = w.top("English");
            w.click(&mut show, &mut st, p);
            let p = w.at("French");
            w.click(&mut show, &mut st, p);
            assert_eq!(
                show.active_choice(set),
                Some(fr),
                "modern {modern}, show mode {show_mode}"
            );
            // The engine follows the show (alone: at once).
            w.e.follow_show_choices(&show);
            assert_eq!(w.e.choice_in(&show, set), Some(fr));
        }
    }
}

#[test]
fn the_cue_list_names_the_choice_a_cue_plays_and_marks_its_file_missing() {
    let (mut show, set, [_, fr, _], video, _) = language_show();
    // English's (its own) is there; French's isn't.
    let d = std::env::temp_dir().join(format!("newq_variant_list_{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let own = d.join("en.mp4");
    std::fs::write(&own, b"en").unwrap();
    show.cues[0].kind.media_mut().unwrap().file = own;
    let mut v = CueVariants::following(set);
    v.files.insert(fr, d.join("fr.mp4"));
    show.cues[0].variants = Some(v);
    let mut st = UiState::default();
    let mut w = Win::new();
    w.settle(&mut show, &mut st);
    // (The check of the files runs on a thread: its answer is waited for.)
    for _ in 0..200 {
        if st.missing.contains(&d.join("fr.mp4")) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        w.settle(&mut show, &mut st);
    }
    assert!(
        st.missing.contains(&d.join("fr.mp4")),
        "the check found it gone"
    );
    assert!(w.has_part("· English"), "{:?}", w.texts());
    assert!(
        !w.has_part("⚠ missing:"),
        "English's file is there: {:?}",
        w.texts()
    );
    show.choose(set, fr);
    w.settle(&mut show, &mut st);
    assert!(w.has_part("· French"));
    assert!(w.has_part("⚠ missing"), "{:?}", w.texts());
    // Counted with the show's missing files.
    assert_eq!(st.missing_count(&show), 1);
    let _ = video;
}

#[test]
fn a_choice_is_switched_from_osc_and_the_web_remote() {
    use crate::remote::{Command, OscValue, osc_command};
    let variant = |set: &str, choice: &str| Command::Variant {
        set: set.into(),
        choice: choice.into(),
    };
    assert_eq!(
        osc_command(
            "/newq/variant/Language",
            Some(&OscValue::Text("French".into()))
        ),
        Some(variant("Language", "French"))
    );
    assert_eq!(
        osc_command("/newq/variant/Language/French", None),
        Some(variant("Language", "French"))
    );
    assert_eq!(
        osc_command("/NEWQ/Variant/Language", Some(&OscValue::Number(2.0))),
        Some(variant("Language", "#2"))
    );
    assert_eq!(osc_command("/newq/variant/Language", None), None);
    assert_eq!(
        osc_command("/newq/variant/Language", Some(&OscValue::Number(1.5))),
        None
    );
    assert_eq!(
        crate::web::command_for("/api/variant/Language/French%20Canada"),
        Some(variant("Language", "French Canada"))
    );
    assert_eq!(crate::web::command_for("/api/variant/Language/"), None);
    let (mut show, set, [_, fr, de], _, _) = language_show();
    let mut e = Engine::for_tests();
    let mut st = UiState::default();
    run_remote(variant("language", "FRENCH"), &mut show, &mut e, &mut st);
    assert_eq!(show.active_choice(set), Some(fr));
    assert_eq!(e.choice_in(&show, set), Some(fr));
    run_remote(variant("1", "3"), &mut show, &mut e, &mut st);
    assert_eq!(show.active_choice(set), Some(de));
    run_remote(variant("Language", "Klingon"), &mut show, &mut e, &mut st);
    run_remote(variant("Session", "1"), &mut show, &mut e, &mut st);
    assert_eq!(show.active_choice(set), Some(de));
    assert!(e.messages.iter().any(|m| m.1.contains("Klingon")));
    assert!(e.messages.iter().any(|m| m.1.contains("no variant set")));
    // The web remote's state lists the sets with the one in use.
    let json = crate::web::snapshot_json(&show, &mut e);
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["variants"][0]["name"], "Language");
    assert_eq!(v["variants"][0]["choices"][2], "German");
    assert_eq!(v["variants"][0]["in_use"], 2);
    // A show without sets is answered as before.
    let plain = crate::web::snapshot_json(&Show::default(), &mut e);
    assert!(!plain.contains("variants"));
}

#[test]
fn alternative_files_are_listed_found_relinked_and_collected() {
    let d = std::env::temp_dir().join(format!("newq_variant_media_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("new")).unwrap();
    std::fs::create_dir_all(d.join("media")).unwrap();
    let (mut show, set, [_, fr, de], _, _) = language_show();
    let own = d.join("media/en.mp4");
    std::fs::write(&own, b"en").unwrap();
    show.cues[0].kind.media_mut().unwrap().file = own.clone();
    let gone = d.join("old/fr.mp4");
    let shared = own.clone();
    let mut v = CueVariants::following(set);
    v.files.insert(fr, gone.clone());
    // A choice given the cue's own file: listed once, as the cue's.
    v.files.insert(de, shared);
    show.cues[0].variants = Some(v);
    assert_eq!(relink::variant_paths(&show), vec![gone.clone()]);
    assert_eq!(
        relink::variant_files(&show),
        vec![(
            gone.clone(),
            vec!["\u{201c}1 en\u{201d} (French)".to_string()]
        )]
    );
    assert!(relink::missing_files(&show).contains(&gone));
    assert!(relink::collect_files(&show).contains(&gone));
    // Found in another folder: relinked, said as an alternative file.
    let found = d.join("new/fr.mp4");
    std::fs::write(&found, b"fr").unwrap();
    let linked = relink::relink(&mut show, &HashMap::from([(gone.clone(), found.clone())]));
    assert_eq!(linked.variants, 1);
    assert_eq!(linked.words(), "1 cue's alternative file");
    assert!(linked.one());
    assert_eq!(
        show.cues[0].variants.as_ref().unwrap().file(fr),
        Some(&found)
    );
    assert!(!relink::missing_files(&show).contains(&found));
    // In the manifest every computer is sent.
    let listed = crate::net::store::manifest::media_paths(&show);
    assert!(
        listed.contains(&found) && listed.contains(&own),
        "{listed:?}"
    );
    // Collected: copied with the others, and the cue points at the copy.
    let progress = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let got = relink::collect(
        &d.join("together"),
        &relink::collect_files(&show),
        &progress,
    );
    relink::relink(&mut show, &got.moved);
    assert_eq!(
        show.cues[0].variants.as_ref().unwrap().file(fr),
        Some(&d.join("together/fr.mp4"))
    );
    assert!(d.join("together/fr.mp4").is_file());
}

#[test]
fn templates_and_paste_properties_leave_a_cues_variants_its_own() {
    let (mut show, set, [_, fr, _], video, _) = language_show();
    let mut v = CueVariants::following(set);
    v.files.insert(fr, PathBuf::from("/m/fr.mp4"));
    show.cues[0].variants = Some(v);
    // Made the template: the template has none, nor does a cue made from it.
    show.set_template(&show.cues[0].clone());
    assert!(show.template(CueType::Video).unwrap().variants.is_none());
    let made = show.make_cue(CueType::Video, Some(PathBuf::from("/m/b.mp4")), 2);
    assert!(made.variants.is_none());
    // Duplicated in the show: kept. Pasted into another show: not its sets.
    let copied = show.copy_cues(&[video]);
    let ids = show.paste_cues(&copied, Some(video), 0, true, false);
    assert_eq!(show.cue(ids[0]).unwrap().follows(), Some(set));
    let mut other = Show::default();
    let ids = other.paste_cues(&copied, None, 0, false, false);
    assert!(other.cue(ids[0]).unwrap().variants.is_none());
    // Paste properties never carries them; editing several cues never spreads them.
    let plain = show.make_cue(CueType::Video, Some(PathBuf::from("/m/c.mp4")), 3);
    let before = serde_json::to_value(&show.cues[0]).unwrap();
    let mut after = before.clone();
    after["variants"]["files"][fr.to_string()] = "/m/other.mp4".into();
    let after: crate::show::Cue = serde_json::from_value(after).unwrap();
    let spread = crate::bulk_edit::spread(&show.cues[0], &after, &plain);
    assert!(spread.is_none_or(|c| c.variants.is_none()));
}

/// Review item 5: choices called "2" and "3". A name is a name; a place is
/// said as one (the web page's `#n`, OSC's whole number), so neither is
/// ever taken for the other.
#[test]
fn choices_named_like_numbers_are_switched_by_name_or_by_place() {
    let mut show = Show::default();
    let set = show.add_variant_set();
    let s = show.variant_set_mut(set).unwrap();
    s.name = "Lang".into();
    s.choices[0].name = "2".into();
    s.choices[1].name = "3".into();
    let [two, three] = [0, 1].map(|i| s.choices[i].id);
    let mut e = Engine::for_tests();
    let mut st = UiState::default();
    let mut go = |cmd: Option<crate::remote::Command>, show: &mut Show| {
        run_remote(cmd.expect("a command"), show, &mut e, &mut st);
        show.active_choice(set)
    };
    use crate::remote::{OscValue, osc_command};
    // By name: "3" is the choice called 3.
    let by_name = osc_command("/newq/variant/Lang", Some(&OscValue::Text("3".into())));
    assert_eq!(go(by_name, &mut show), Some(three));
    // OSC's whole number 1 is the first, the one called "2".
    let by_place = osc_command("/newq/variant/Lang", Some(&OscValue::Number(1.0)));
    assert_eq!(go(by_place, &mut show), Some(two));
    // The web page says places: #2 is the second, the one called "3".
    assert_eq!(
        go(crate::web::command_for("/api/variant/%231/%232"), &mut show),
        Some(three)
    );
    // And a name in a URL is a name.
    assert_eq!(
        go(crate::web::command_for("/api/variant/Lang/2"), &mut show),
        Some(two)
    );
}

/// /newq/variant through the OSC server's own reading (QLab's layer sees
/// every message first) and the plain OSC reading, from the bytes.
#[test]
fn a_variant_osc_message_reaches_the_switch_through_the_qlab_layer() {
    use crate::output::{OscArg, osc_message};
    let (mut show, set, [_, fr, de], _, _) = language_show();
    let packet = osc_message("/newq/variant/Language", &[OscArg::Text("French".into())]);
    let msgs = crate::qlab::messages(&packet);
    assert_eq!(msgs.len(), 1);
    let ask = crate::qlab::ask(&msgs[0].0, &msgs[0].1);
    let Some(crate::qlab::Ask::Do(cmd)) = ask else {
        panic!("not an action: {ask:?}");
    };
    let mut e = Engine::for_tests();
    let mut st = UiState::default();
    run_remote(cmd, &mut show, &mut e, &mut st);
    assert_eq!(show.active_choice(set), Some(fr));
    // A whole number, a place: the third.
    let packet = osc_message("/newq/variant/Language", &[OscArg::Int(3)]);
    let cmds = crate::remote::parse_osc(&packet);
    assert_eq!(cmds.len(), 1);
    run_remote(cmds[0].clone(), &mut show, &mut e, &mut st);
    assert_eq!(show.active_choice(set), Some(de));
}

/// The ruling on undo: a switch is operating, like the playhead. It is saved
/// with the show (which then reads as changed) but is no step to undo, keeps
/// what can be redone, and undoing or redoing an edit leaves it.
#[test]
fn a_switch_is_no_undo_step_and_undo_leaves_the_choice_in_use() {
    let (mut show, set, [en, fr, de], video, _) = language_show();
    let mut st = UiState::default();
    let mut w = Win::new();
    w.settle(&mut show, &mut st);
    assert!(!st.history.can_undo());
    // A switch alone: nothing to undo.
    apply(Action::ChooseVariant(set, fr), &mut show, &mut w.e, &mut st);
    w.settle(&mut show, &mut st);
    assert_eq!(show.active_choice(set), Some(fr));
    assert!(!st.history.can_undo(), "a switch is no step");
    // An edit, then a switch, then undo: the edit is undone, the choice stays.
    show.cue_mut(video).unwrap().name = "Renamed".into();
    st.json_stale = true;
    w.settle(&mut show, &mut st);
    st.history.end_burst();
    assert!(st.history.can_undo());
    apply(Action::ChooseVariant(set, de), &mut show, &mut w.e, &mut st);
    w.settle(&mut show, &mut st);
    apply(Action::Undo, &mut show, &mut w.e, &mut st);
    w.settle(&mut show, &mut st);
    assert_ne!(show.cue(video).unwrap().name, "Renamed");
    assert_eq!(show.active_choice(set), Some(de), "undo left the choice");
    // A switch keeps what can be redone; redo leaves the choice too.
    apply(Action::ChooseVariant(set, en), &mut show, &mut w.e, &mut st);
    w.settle(&mut show, &mut st);
    assert!(st.history.can_redo(), "the switch cleared no redo");
    apply(Action::Redo, &mut show, &mut w.e, &mut st);
    w.settle(&mut show, &mut st);
    assert_eq!(show.cue(video).unwrap().name, "Renamed");
    assert_eq!(show.active_choice(set), Some(en), "redo left the choice");
    assert!(!st.history.can_redo());
}

/// Review item 7: a follower taking another show from the primary (other
/// sets under the same ids) plays that show's choices.
#[test]
fn a_follower_taking_another_show_takes_its_choices() {
    let (show, set, [_, fr, _], _, _) = language_show();
    let mut e = Engine::for_tests();
    e.net_set_mode(crate::engine::NetMode::Follower);
    let mut st = UiState::default();
    st.took_synced_show(&show, &mut e);
    e.follow_show_choices(&show);
    e.tick_shared(&show, 1.0);
    e.net_apply(
        &show,
        &crate::net::play::Command::Choose { set, choice: fr },
        0.0,
    );
    assert_eq!(e.choice_in(&show, set), Some(fr));
    // The same set id, its choices numbered otherwise (French's id among
    // them), another in use.
    let mut other = Show::default();
    let other_set = other.add_variant_set();
    for _ in 0..3 {
        other.add_variant_choice(other_set);
    }
    for gone in [2, 4, 5] {
        assert!(other.remove_variant_choice(other_set, gone));
    }
    assert!(other.choose(other_set, 6));
    assert_eq!(other_set, set);
    assert!(other.variants[0].choice(fr).is_some());
    st.took_synced_show(&other, &mut e);
    e.follow_show_choices(&other);
    assert_eq!(e.choice_in(&other, set), other.active_choice(set));
}

/// Review 2, item 1, scenario A: French in use is taken out, and the step
/// undone. Scenario B: a choice added and put in use, the add undone, one
/// added again (never with the id the undone one had). In both, what the
/// engine plays is what the show says.
#[test]
fn undoing_around_a_switch_leaves_the_engine_and_the_show_agreeing() {
    // A
    let (mut show, set, [_, fr, _], _, _) = language_show();
    let mut st = UiState::default();
    let mut w = Win::new();
    w.settle(&mut show, &mut st);
    apply(Action::ChooseVariant(set, fr), &mut show, &mut w.e, &mut st);
    w.settle(&mut show, &mut st);
    assert!(show.remove_variant_choice(set, fr));
    st.json_stale = true;
    w.settle(&mut show, &mut st);
    st.history.end_burst();
    w.e.follow_show_choices(&show);
    assert_eq!(w.e.choice_in(&show, set), show.active_choice(set));
    apply(Action::Undo, &mut show, &mut w.e, &mut st);
    w.settle(&mut show, &mut st);
    w.e.follow_show_choices(&show);
    assert!(show.variants[0].choice(fr).is_some(), "French is back");
    assert_eq!(w.e.choice_in(&show, set), show.active_choice(set), "A");
    // B
    let (mut show, set, _, _, _) = language_show();
    let mut st = UiState::default();
    let mut w = Win::new();
    w.settle(&mut show, &mut st);
    let added = show.add_variant_choice(set).unwrap();
    st.json_stale = true;
    w.settle(&mut show, &mut st);
    st.history.end_burst();
    apply(
        Action::ChooseVariant(set, added),
        &mut show,
        &mut w.e,
        &mut st,
    );
    w.settle(&mut show, &mut st);
    apply(Action::Undo, &mut show, &mut w.e, &mut st);
    w.settle(&mut show, &mut st);
    assert!(show.variants[0].choice(added).is_none(), "the add undone");
    let again = show.add_variant_choice(set).unwrap();
    assert_ne!(again, added, "an id given once is never given again");
    w.e.follow_show_choices(&show);
    assert_eq!(w.e.choice_in(&show, set), show.active_choice(set), "B");
}

/// Review 2, nit: a control cue's Arm in the same pass as a switch stays a
/// step to undo.
#[test]
fn an_arm_in_the_same_pass_as_a_switch_is_still_a_step() {
    let (mut show, set, [_, fr, _], video, _) = language_show();
    let mut st = UiState::default();
    let mut w = Win::new();
    w.settle(&mut show, &mut st);
    assert!(!st.history.can_undo());
    variants_ui::apply_show_edits(
        &mut show,
        &mut st,
        vec![
            crate::engine::ShowEdit::Choose(set, fr),
            crate::engine::ShowEdit::Arm(video, false),
        ],
    );
    w.settle(&mut show, &mut st);
    assert!(!show.cue(video).unwrap().armed);
    assert_eq!(show.active_choice(set), Some(fr));
    assert!(st.history.can_undo(), "the Arm is a step");
    apply(Action::Undo, &mut show, &mut w.e, &mut st);
    w.settle(&mut show, &mut st);
    assert!(show.cue(video).unwrap().armed, "undone");
    assert_eq!(show.active_choice(set), Some(fr), "the switch stays");
}

/// Review 2, nit: the web page names a set and a choice by id (`@id`), so one
/// taken out between its look and its click switches nothing else.
#[test]
fn the_web_page_switches_by_id() {
    let (mut show, set, [_, fr, de], _, _) = language_show();
    let mut e = Engine::for_tests();
    let json = crate::web::snapshot_json(&show, &mut e);
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["variants"][0]["id"], set);
    assert_eq!(v["variants"][0]["choice_ids"][1], fr);
    let mut st = UiState::default();
    let path = format!("/api/variant/%40{set}/%40{de}");
    run_remote(
        crate::web::command_for(&path).unwrap(),
        &mut show,
        &mut e,
        &mut st,
    );
    assert_eq!(show.active_choice(set), Some(de));
    // German taken out, the page's old button: nothing switched.
    assert!(show.remove_variant_choice(set, de));
    let before = show.active_choice(set);
    run_remote(
        crate::web::command_for(&path).unwrap(),
        &mut show,
        &mut e,
        &mut st,
    );
    assert_eq!(show.active_choice(set), before);
}
