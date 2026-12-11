//! Content variants in the show file and how a cue plays with a choice: an
//! old show reads with none and saves the same bytes, nothing is written
//! while there are none, a later NewQ's fields are kept, alternative files
//! are saved beside the show as a cue's file is, and each kind plays the
//! file (or words) of the choice it is given.

use crate::show::*;
use serde_json::json;
use std::borrow::Cow;

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("newq_variants_{name}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A show with "Language" (English, French, German) and a video, a sound,
/// a still and a text following it.
pub(crate) fn language_show() -> (Show, u32, [u32; 3]) {
    let mut show = Show::default();
    let set = show.add_variant_set();
    show.add_variant_choice(set).unwrap();
    let s = show.variant_set_mut(set).unwrap();
    s.name = "Language".into();
    s.choices[0].name = "English".into();
    s.choices[1].name = "French".into();
    s.choices[2].name = "German".into();
    let [en, fr, de] = [0, 1, 2].map(|i| s.choices[i].id);
    for (ty, file) in [
        (CueType::Video, "/m/en.mp4"),
        (CueType::Audio, "/m/en.wav"),
        (CueType::Image, "/m/en.png"),
    ] {
        let mut cue = show.make_cue(ty, Some(PathBuf::from(file)), 0);
        let mut v = CueVariants::following(set);
        v.files.insert(fr, PathBuf::from(file.replace("en", "fr")));
        cue.variants = Some(v);
        show.cues.push(cue);
    }
    let mut text = show.make_cue(CueType::Text, None, 0);
    if let CueKind::Text(t) = &mut text.kind {
        t.text = "Welcome".into();
    }
    let mut v = CueVariants::following(set);
    v.words.insert(fr, "Bienvenue".into());
    v.words.insert(de, "Willkommen".into());
    text.variants = Some(v);
    show.cues.push(text);
    (show, set, [en, fr, de])
}

fn file_of(c: &Cue) -> PathBuf {
    c.kind.media().unwrap().file.clone()
}

fn words_of(c: &Cue) -> String {
    match &c.kind {
        CueKind::Text(t) => t.text.clone(),
        _ => unreachable!(),
    }
}

/// A path written from the root, as loading a show in `dir` reads it: itself
/// on Unix, on the show's drive on Windows.
#[allow(clippy::join_absolute_paths)]
fn as_loaded(dir: &std::path::Path, written: &str) -> PathBuf {
    dir.join(written)
}

#[test]
fn an_old_show_reads_with_no_variants_and_saves_the_same_bytes() {
    let dir = temp("old");
    let old = r#"{"version":1,"name":"x","outputs":[],"next_id":5,"cues":[
      {"id":1,"number":"1","name":"a","kind":{"Video":{"file":"a.mp4","output":null}}}]}"#;
    let path = dir.join("old.newq");
    std::fs::write(&path, old).unwrap();
    let show = Show::load(&path).unwrap();
    assert!(show.variants.is_empty());
    assert!(show.cues[0].variants.is_none());
    show.save(&path).unwrap();
    let first = std::fs::read_to_string(&path).unwrap();
    assert!(!first.contains("variants"), "{first}");
    let again = Show::load(&path).unwrap();
    again.save(&path).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), first);
}

#[test]
fn nothing_is_written_while_there_are_none_and_sets_are_read_back() {
    let mut show = Show::default();
    let c = show.make_cue(CueType::Video, Some("/m/a.mp4".into()), 0);
    show.cues.push(c);
    let v = serde_json::to_value(&show).unwrap();
    assert!(v.get("variants").is_none(), "{v}");
    assert!(v["cues"][0].get("variants").is_none(), "{v}");
    // A set with nothing given yet, and a cue following it with nothing given.
    let set = show.add_variant_set();
    show.cues[0].variants = Some(CueVariants::following(set));
    let v = serde_json::to_value(&show).unwrap();
    assert_eq!(v["cues"][0]["variants"], json!({"set": set}), "{v}");
    let back: Show = serde_json::from_value(v).unwrap();
    assert_eq!(back.variants, show.variants);
    assert_eq!(back.cues[0].variants, show.cues[0].variants);
}

#[test]
fn a_later_newqs_fields_are_kept() {
    let v = json!({
        "version": 2, "name": "x", "outputs": [], "next_id": 9,
        "variants": [
            {"id": 1, "name": "Language", "active": 3, "colour": "blue",
             "choices": [{"id": 2, "name": "English"}, {"id": 3, "name": "French", "flag": "fr"}]}
        ],
        "cues": [
            {"id": 1, "number": "1", "name": "a", "kind": {"Video": {"file": "/a.mp4", "output": null}},
             "variants": {"set": 1, "files": {"3": "/fr.mp4"}, "fades": true}},
            {"id": 2, "number": "2", "name": "b",
             "kind": {"Control": {"action": "SetVariant", "target": null,
                                  "variant": {"set": 1, "choice": 3, "fade": 2.0}}}}
        ]
    });
    let show: Show = serde_json::from_value(v).unwrap();
    let s = &show.variants[0];
    assert_eq!(s.extra["colour"], "blue");
    assert_eq!(s.choices[1].extra["flag"], "fr");
    let cv = show.cues[0].variants.as_ref().unwrap();
    assert_eq!(cv.extra["fades"], true);
    assert_eq!(cv.file(3), Some(&PathBuf::from("/fr.mp4")));
    assert!(
        show.cues[1].kind.is_known(),
        "a known pick with a field more"
    );
    // Written back with what this NewQ didn't know.
    let out = serde_json::to_value(&show).unwrap();
    assert_eq!(out["variants"][0]["colour"], "blue");
    assert_eq!(out["variants"][0]["choices"][1]["flag"], "fr");
    assert_eq!(out["cues"][0]["variants"]["fades"], true);
    assert_eq!(out["cues"][1]["kind"]["Control"]["variant"]["fade"], 2.0);
}

/// The ruling: a value a later NewQ wrote that this one can't read is never
/// dropped. A cue whose variants (or a Set variant cue whose pick) can't be
/// read is `CueKind::Unknown`: kept as written, never played.
#[test]
fn a_cue_whose_variants_cant_be_read_is_unknown_and_written_back_as_it_was() {
    let cues = json!([
        {"id": 1, "number": "1", "name": "a", "notes": "", "pre_wait": 0.0,
         "continue_mode": "DoNotContinue",
         "kind": {"Video": {"file": "/a.mp4", "output": null}},
         "variants": {"set": "Language", "by": ["French"]}},
        {"id": 2, "number": "2", "name": "b", "notes": "", "pre_wait": 0.0,
         "continue_mode": "DoNotContinue",
         "kind": {"Control": {"action": "SetVariant", "target": null,
                              "variant": {"set": "Language", "choice": "French"}}}}
    ]);
    let v = json!({"version": 2, "name": "x", "outputs": [], "next_id": 9, "cues": cues});
    let dir = temp("unread");
    let path = dir.join("later.newq");
    std::fs::write(&path, serde_json::to_string_pretty(&v).unwrap()).unwrap();
    let show = Show::load(&path).unwrap();
    for c in &show.cues {
        assert!(!c.kind.is_known(), "{c:?}");
        assert!(!c.kind.plays_here());
        assert!(c.variants.is_none());
    }
    assert_eq!(show.cues[0].extra["variants"], cues[0]["variants"]);
    // Each written back as it was read, and again byte for byte.
    let out = serde_json::to_value(&show).unwrap();
    assert_eq!(out["cues"], cues);
    show.save(&path).unwrap();
    let first = std::fs::read_to_string(&path).unwrap();
    Show::load(&path).unwrap().save(&path).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), first);
}

#[test]
fn ids_taken_out_are_never_given_again_and_picks_of_them_are_forgotten() {
    let (mut show, set, [en, fr, de]) = language_show();
    let mut ctl = show.make_cue(CueType::Control, None, 0);
    ctl.kind = CueKind::Control(ControlCue {
        action: ControlAction::SetVariant,
        variant: Some(VariantPick::new(set, de)),
        ..Default::default()
    });
    show.cues.push(ctl);
    let picks = |show: &Show| {
        show.cues
            .iter()
            .filter_map(|c| match &c.kind {
                CueKind::Control(k) => k.variant.clone(),
                _ => None,
            })
            .count()
    };
    // German (the highest id) taken out: a choice added is not given its id,
    // nor after a save and a load; the Set variant cue to German sets nothing.
    assert!(show.remove_variant_choice(set, de));
    assert_eq!(picks(&show), 0, "the pick of German is forgotten");
    assert_eq!(show.variant_high, Some(de));
    let dir = temp("high");
    let path = dir.join("high.newq");
    show.save(&path).unwrap();
    let mut back = Show::load(&path).unwrap();
    let new = back.add_variant_choice(set).unwrap();
    assert!(new > de, "{new} after {de}");
    assert_eq!(back.variant_high, None, "unwritten once the ids show it");
    // A set taken out likewise; its picks go with it.
    let other = back.add_variant_set();
    let top = back.variants[1].choices[1].id;
    back.cues[4].kind = CueKind::Control(ControlCue {
        action: ControlAction::SetVariant,
        variant: Some(VariantPick::new(other, top)),
        ..Default::default()
    });
    back.remove_variant_set(other);
    assert_eq!(picks(&back), 0);
    assert!(back.add_variant_set() > top);
    // Untouched: a choice taken out below the highest keeps nothing written.
    let (mut plain, set, _) = language_show();
    assert!(plain.remove_variant_choice(set, fr));
    assert_eq!(plain.variant_high, None);
    let _ = en;
}

#[test]
fn past_the_last_id_the_ids_are_numbered_afresh() {
    let (mut show, set, [en, fr, _]) = language_show();
    let mut ctl = show.make_cue(CueType::Control, None, 0);
    ctl.kind = CueKind::Control(ControlCue {
        action: ControlAction::SetVariant,
        variant: Some(VariantPick::new(set, fr)),
        ..Default::default()
    });
    show.cues.push(ctl);
    show.choose(set, fr);
    show.variant_high = Some(u32::MAX);
    let added = show.add_variant_choice(set).unwrap();
    assert!(added < 100, "numbered afresh: {added}");
    // Everything that named a set or choice names the same one still.
    let s = &show.variants[0];
    assert_eq!(s.name, "Language");
    assert_eq!(s.choice_name(s.active_choice().unwrap()), "French");
    let set = s.id;
    let fr = s.choice_called("French").unwrap();
    assert_eq!(show.cues[0].follows(), Some(set));
    assert_eq!(
        show.cues[0].variants.as_ref().unwrap().file(fr),
        Some(&PathBuf::from("/m/fr.mp4"))
    );
    match &show.cues[4].kind {
        CueKind::Control(k) => assert_eq!(k.variant, Some(VariantPick::new(set, fr))),
        _ => unreachable!(),
    }
    let _ = en;
}

#[test]
fn a_resolved_cue_follows_no_set_and_is_never_resolved_again() {
    let (show, _, [en, fr, de]) = language_show();
    let video = &show.cues[0];
    // English gives nothing: its own file, and no set to resolve by again.
    let once = video.played(Some(en));
    assert!(once.variants.is_none());
    assert_eq!(file_of(&once.played(Some(fr))), PathBuf::from("/m/en.mp4"));
    let fr_once = video.played(Some(fr));
    assert_eq!(
        file_of(&fr_once.played(Some(de))),
        PathBuf::from("/m/fr.mp4")
    );
    // The file alone, with no copy of the cue.
    assert_eq!(
        video.played_file(Some(fr)),
        Some(&PathBuf::from("/m/fr.mp4"))
    );
    assert_eq!(video.played_file(Some(en)), None);
    assert!(matches!(video.played(None), Cow::Borrowed(_)));
}

#[test]
fn a_remote_names_by_place_with_a_hash_and_by_name_first() {
    let mut show = Show::default();
    let set = show.add_variant_set();
    let s = show.variant_set_mut(set).unwrap();
    s.name = "Lang".into();
    s.choices[0].name = "2".into();
    s.choices[1].name = "3".into();
    let [two, three] = [0, 1].map(|i| s.choices[i].id);
    let s = show.variant_set(set).unwrap();
    assert_eq!(s.choice_called("2"), Some(two), "the name first");
    assert_eq!(s.choice_called("#2"), Some(three), "a place");
    assert_eq!(s.choice_called("#1"), Some(two));
    assert_eq!(s.choice_called("#3"), None);
    assert_eq!(s.choice_called("1"), Some(two), "no name 1: the first");
    assert_eq!(show.variant_set_called("#1"), Some(set));
    assert_eq!(show.variant_set_called("lang"), Some(set));
}

#[test]
fn names_that_repeat_in_a_hand_edited_file_are_made_unique() {
    let dir = temp("names");
    let path = dir.join("names.newq");
    let v = json!({
        "version": 2, "name": "x", "outputs": [], "next_id": 1, "cues": [],
        "variants": [
            {"id": 1, "name": "Language", "active": 2,
             "choices": [{"id": 2, "name": "French"}, {"id": 3, "name": "french"}]},
            {"id": 4, "name": "language", "active": 5, "choices": [{"id": 5, "name": "x"}]}
        ]
    });
    std::fs::write(&path, v.to_string()).unwrap();
    let show = Show::load(&path).unwrap();
    assert_eq!(show.variants[0].choices[1].name, "french (2)");
    assert_eq!(show.variants[1].name, "language (2)");
    assert!(show.set_name_taken(4, "LANGUAGE"));
    assert!(!show.set_name_taken(1, "Language"));
    assert!(show.choice_name_taken(1, 3, "French"));
}

#[test]
fn each_kind_plays_the_file_or_words_of_its_choice_or_its_own() {
    let (show, _, [en, fr, de]) = language_show();
    let [video, sound, still, text] = [0, 1, 2, 3].map(|i| &show.cues[i]);
    for (c, own) in [
        (video, "/m/en.mp4"),
        (sound, "/m/en.wav"),
        (still, "/m/en.png"),
    ] {
        assert_eq!(file_of(&c.played(Some(en))), PathBuf::from(own));
        assert_eq!(
            file_of(&c.played(Some(fr))),
            PathBuf::from(own.replace("en", "fr"))
        );
        // German gives nothing: its own.
        assert_eq!(file_of(&c.played(Some(de))), PathBuf::from(own));
        assert_eq!(file_of(&c.played(None)), PathBuf::from(own));
    }
    assert_eq!(words_of(&text.played(Some(en))), "Welcome");
    assert_eq!(words_of(&text.played(Some(fr))), "Bienvenue");
    assert_eq!(words_of(&text.played(Some(de))), "Willkommen");
    // The show's choice in use is the first until another is chosen.
    assert_eq!(show.choice_for(video), Some(en));
}

#[test]
fn a_texts_alternative_words_have_none_of_its_own_words_styling() {
    let (mut show, _, [_, fr, _]) = language_show();
    if let CueKind::Text(t) = &mut show.cues[3].kind {
        t.spans.push(TextSpan {
            from: 0,
            to: 3,
            bold: Some(true),
            ..Default::default()
        });
    }
    let played = show.cues[3].played(Some(fr));
    let CueKind::Text(t) = &played.kind else {
        unreachable!()
    };
    assert!(t.spans.is_empty());
}

#[test]
fn an_image_sequence_and_a_clock_do_not_vary() {
    let (mut show, _, [_, fr, _]) = language_show();
    show.cues[0].kind.media_mut().unwrap().sequence = Some(ImageSequence {
        start: 0,
        count: 10,
        fps: 25.0,
    });
    assert_eq!(
        file_of(&show.cues[0].played(Some(fr))),
        PathBuf::from("/m/en.mp4")
    );
    if let CueKind::Text(t) = &mut show.cues[3].kind {
        t.source = TextSource::Clock {
            hour24: true,
            seconds: false,
        };
    }
    assert_eq!(words_of(&show.cues[3].played(Some(fr))), "Welcome");
}

#[test]
fn alternative_files_are_saved_beside_the_show_and_read_back_whole() {
    let dir = temp("paths");
    let (mut show, _, [_, fr, _]) = language_show();
    let path = dir.join("show.newq");
    let beside = dir.join("media/fr.mp4");
    show.cues[0]
        .variants
        .as_mut()
        .unwrap()
        .files
        .insert(fr, beside.clone());
    show.save(&path).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let file: serde_json::Value = serde_json::from_str(&text).unwrap();
    let written = file["cues"][0]["variants"]["files"][fr.to_string()]
        .as_str()
        .unwrap();
    assert_eq!(
        PathBuf::from(written),
        PathBuf::from("media").join("fr.mp4")
    );
    let back = Show::load(&path).unwrap();
    assert_eq!(
        back.cues[0].variants.as_ref().unwrap().file(fr),
        Some(&beside)
    );
    // Listed once each, in the cues' order; the words are no files.
    assert_eq!(
        back.variant_paths(),
        vec![
            beside,
            // (As loading reads a path written from the root: on Windows,
            // on the show's drive.)
            as_loaded(&dir, "/m/fr.wav"),
            as_loaded(&dir, "/m/fr.png")
        ]
    );
}

#[test]
fn choices_are_found_by_name_or_number_and_chosen() {
    let (mut show, set, [en, fr, de]) = language_show();
    assert_eq!(show.variant_set_called(" language "), Some(set));
    assert_eq!(show.variant_set_called("1"), Some(set));
    assert_eq!(show.variant_set_called("2"), None);
    let s = show.variant_set(set).unwrap();
    assert_eq!(s.choice_called("FRENCH"), Some(fr));
    assert_eq!(s.choice_called("3"), Some(de));
    assert_eq!(s.choice_called("0"), None);
    assert_eq!(s.choice_called("Spanish"), None);
    assert!(show.choose(set, fr));
    assert!(!show.choose(set, fr), "already");
    assert!(!show.choose(set, 999));
    assert_eq!(show.active_choice(set), Some(fr));
    assert_eq!(show.choices_in_use(), vec![(set, fr)]);
    // Removing the choice in use goes back to the first; what the cues gave
    // for it goes with it.
    assert!(show.remove_variant_choice(set, fr));
    assert_eq!(show.active_choice(set), Some(en));
    assert_eq!(show.cues[0].variants.as_ref().unwrap().file(fr), None);
    assert!(show.remove_variant_choice(set, de));
    assert!(!show.remove_variant_choice(set, en), "never the last");
    show.remove_variant_set(set);
    assert!(show.variants.is_empty());
    assert!(show.cues.iter().all(|c| c.variants.is_none()));
}

#[test]
fn ids_that_repeat_in_a_hand_edited_file_are_made_unique() {
    let dir = temp("ids");
    let path = dir.join("ids.newq");
    let v = json!({
        "version": 2, "name": "x", "outputs": [], "next_id": 1, "cues": [],
        "variants": [
            {"id": 1, "name": "A", "active": 2, "choices": [{"id": 2, "name": "x"}, {"id": 2, "name": "y"}]},
            {"id": 1, "name": "B", "active": 0, "choices": [{"id": 3, "name": "z"}]}
        ]
    });
    std::fs::write(&path, v.to_string()).unwrap();
    let show = Show::load(&path).unwrap();
    let mut ids: Vec<u32> = show
        .variants
        .iter()
        .flat_map(|s| std::iter::once(s.id).chain(s.choices.iter().map(|c| c.id)))
        .collect();
    let n = ids.len();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), n);
    // A set whose `active` isn't one of its choices uses its first.
    let b = &show.variants[1];
    assert_eq!(b.choice_name(b.active_choice().unwrap()), "z");
}

/// Review 2, item 3: `"variants": null` is no set, not a cue to keep unread.
#[test]
fn null_variants_read_as_none() {
    assert_eq!(
        Option::<CueVariants>::deserialize(&serde_json::Value::Null).unwrap(),
        None
    );
    let c: Cue = serde_json::from_value(json!({
        "id": 1, "number": "1", "name": "a", "variants": null,
        "kind": {"Video": {"file": "/a.mp4", "output": null}}
    }))
    .unwrap();
    assert!(matches!(c.kind, CueKind::Video(_)));
    assert!(c.variants.is_none());
}

/// Review 2, item 4: the repair's renumbering. `active` is taken from what
/// it was (not from a choice numbered earlier in the same pass); an old id
/// held twice names its first holder; a cue following a set the show
/// hasn't is left as it was.
#[test]
fn the_repairs_renumbering_keeps_each_reference_on_its_own() {
    let dir = temp("renumber");
    let path = dir.join("renumber.newq");
    let v = json!({
        "version": 2, "name": "x", "outputs": [], "next_id": 9,
        "variants": [
            // Its choices listed 3 then 2, 3 in use: renumbered 3→2, 2→3.
            {"id": 1, "name": "A", "active": 3,
             "choices": [{"id": 3, "name": "three"}, {"id": 2, "name": "two"}]},
            // Its id repeats choice 2's.
            {"id": 2, "name": "B", "active": 7, "choices": [{"id": 7, "name": "seven"}]}
        ],
        "cues": [
            {"id": 1, "number": "1", "name": "a",
             "kind": {"Video": {"file": "/a.mp4", "output": null}},
             "variants": {"set": 1, "files": {"2": "/two.mp4", "3": "/three.mp4"}}},
            {"id": 2, "number": "2", "name": "b",
             "kind": {"Video": {"file": "/b.mp4", "output": null}},
             "variants": {"set": 40, "files": {"41": "/x.mp4"}}}
        ]
    });
    std::fs::write(&path, v.to_string()).unwrap();
    let show = Show::load(&path).unwrap();
    let a = &show.variants[0];
    assert_eq!(a.choice_name(a.active_choice().unwrap()), "three");
    let cv = show.cues[0].variants.as_ref().unwrap();
    assert_eq!(cv.set, a.id);
    let two = a.choice_called("two").unwrap();
    let three = a.choice_called("three").unwrap();
    assert_eq!(cv.file(two), Some(&as_loaded(&dir, "/two.mp4")));
    assert_eq!(cv.file(three), Some(&as_loaded(&dir, "/three.mp4")));
    let b = &show.variants[1];
    assert_eq!(b.choice_name(b.active_choice().unwrap()), "seven");
    // A set the show hasn't: as written.
    let other = show.cues[1].variants.as_ref().unwrap();
    assert_eq!(other.set, 40);
    assert_eq!(other.file(41), Some(&as_loaded(&dir, "/x.mp4")));
}
