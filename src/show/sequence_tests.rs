//! The show file's side of image sequences (`media::sequence`): a video cue
//! made of numbered stills. Old files load as they did, nothing is written
//! for a cue that isn't one, and a newer NewQ's value is read leniently.

use crate::show::*;
use serde_json::{Value, json};

fn sequence_cue(show: &mut Show) -> Cue {
    let mut cue = show.make_cue(CueType::Video, Some("/m/shot_%04d.png".into()), 0);
    cue.kind.media_mut().unwrap().sequence = Some(ImageSequence {
        start: 1,
        count: 240,
        fps: 24.0,
    });
    cue
}

#[test]
fn a_cue_that_is_no_sequence_writes_nothing_for_it_and_old_files_load_as_they_did() {
    let mut show = Show::default();
    let cue = show.make_cue(CueType::Video, Some("a.mp4".into()), 0);
    let v = serde_json::to_value(&cue).unwrap();
    assert!(v["kind"]["Video"].get("sequence").is_none());
    // What every NewQ before this one wrote reads with no sequence.
    let back: Cue = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(back.kind.media().unwrap().sequence, None);
    assert_eq!(
        serde_json::to_value(&back).unwrap(),
        v,
        "written back as read"
    );
    let m = back.kind.media().unwrap();
    assert_eq!(m.files_used(), vec![PathBuf::from("a.mp4")]);
    assert_eq!(m.probe_file(), PathBuf::from("a.mp4"));
}

#[test]
fn a_sequence_is_written_and_read_back() {
    let mut show = Show::default();
    let cue = sequence_cue(&mut show);
    let v = serde_json::to_value(&cue).unwrap();
    assert_eq!(
        v["kind"]["Video"]["sequence"],
        json!({"start": 1, "count": 240, "fps": 24.0})
    );
    assert_eq!(v["kind"]["Video"]["file"], json!("/m/shot_%04d.png"));
    let back: Cue = serde_json::from_value(v).unwrap();
    let m = back.kind.media().unwrap();
    assert_eq!(m.sequence, cue.kind.media().unwrap().sequence);
    assert_eq!(m.files_used().len(), 240);
    assert_eq!(m.files_used()[0], PathBuf::from("/m/shot_0001.png"));
    assert_eq!(m.probe_file(), PathBuf::from("/m/shot_0001.png"));
    // Without a rate, the default.
    let mut v = serde_json::to_value(&cue).unwrap();
    v["kind"]["Video"]["sequence"]
        .as_object_mut()
        .unwrap()
        .remove("fps");
    let back: Cue = serde_json::from_value(v).unwrap();
    assert_eq!(back.kind.media().unwrap().sequence.unwrap().fps, 25.0);
}

#[test]
fn the_pattern_is_saved_beside_the_show_and_read_back_whole() {
    let dir = std::env::temp_dir().join(format!("newq_seq_show_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut show = Show::default();
    let mut cue = sequence_cue(&mut show);
    cue.kind.media_mut().unwrap().file = dir.join("frames").join("shot_%04d.png");
    show.cues.push(cue);
    let path = dir.join("seq.newq");
    show.save(&path).unwrap();
    let raw: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let written = raw["cues"][0]["kind"]["Video"]["file"].as_str().unwrap();
    assert_eq!(
        Path::new(written),
        Path::new("frames").join("shot_%04d.png")
    );
    let back = Show::load(&path).unwrap();
    let m = back.cues[0].kind.media().unwrap();
    assert_eq!(m.file, dir.join("frames").join("shot_%04d.png"));
    assert_eq!(m.sequence.unwrap().count, 240);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_newer_newqs_sequence_fields_are_passed_over_and_an_unreadable_one_keeps_the_cue_whole() {
    let mut show = Show::default();
    let cue = sequence_cue(&mut show);
    let mut v = serde_json::to_value(&cue).unwrap();
    // A field this NewQ doesn't know: read past.
    v["kind"]["Video"]["sequence"]["colourspace"] = json!("ACEScg");
    let back: Cue = serde_json::from_value(v).unwrap();
    assert_eq!(back.kind.media().unwrap().sequence.unwrap().count, 240);
    // A value of a kind this NewQ can't read: the cue is kept as written and
    // never played (`CueKind::Unknown`), not played as something else.
    let mut v = serde_json::to_value(&cue).unwrap();
    v["kind"]["Video"]["sequence"]["fps"] = json!({"num": 24000, "den": 1001});
    let odd: Cue = serde_json::from_value(v.clone()).unwrap();
    assert!(matches!(odd.kind, CueKind::Unknown(_)), "{:?}", odd.kind);
    assert_eq!(
        serde_json::to_value(&odd).unwrap(),
        v,
        "written back as read"
    );
}

#[test]
fn what_an_older_newq_makes_of_a_sequence_is_a_missing_file() {
    // An older NewQ reads the cue as a video of its file, the pattern, which
    // no disk has: the missing-media path. It drops `sequence` on saving;
    // read back here, the cue is a video of a file that isn't there.
    let mut show = Show::default();
    let cue = sequence_cue(&mut show);
    let mut v = serde_json::to_value(&cue).unwrap();
    v["kind"]["Video"]
        .as_object_mut()
        .unwrap()
        .remove("sequence");
    let back: Cue = serde_json::from_value(v).unwrap();
    let m = back.kind.media().unwrap();
    assert_eq!(m.sequence, None);
    assert!(!m.file.is_file());
    assert!(crate::media::sequence::looks_like_pattern(&m.file));
}

#[test]
fn the_sequence_is_part_of_what_a_preload_was_made_for() {
    let mut show = Show::default();
    let cue = sequence_cue(&mut show);
    let a = cue.kind.media().unwrap().clone();
    let mut b = a.clone();
    assert!(a.decodes_like(&b));
    b.sequence.as_mut().unwrap().fps = 30.0;
    assert!(!a.decodes_like(&b));
}

#[test]
fn a_sequence_whose_file_is_no_pattern_is_kept_and_never_read_as_one() {
    // A hand-edited file, or a newer NewQ's other form: the cue is kept as
    // written, its file is the one it names, and it is not taken for frames.
    let mut show = Show::default();
    let mut cue = sequence_cue(&mut show);
    cue.kind.media_mut().unwrap().file = "/m/render_folder".into();
    let v = serde_json::to_value(&cue).unwrap();
    let back: Cue = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(&back).unwrap(),
        v,
        "written back as read"
    );
    let m = back.kind.media().unwrap();
    assert!(m.unreadable_sequence());
    assert_eq!(m.sequence_here(), None);
    assert_eq!(m.files_used(), vec![PathBuf::from("/m/render_folder")]);
    assert_eq!(m.probe_file(), PathBuf::from("/m/render_folder"));
    assert!(
        crate::net::store::manifest::sequences(&{
            let mut s = Show::default();
            s.cues.push(back.clone());
            s
        })
        .is_empty()
    );
    // A pattern is read as one.
    assert!(
        !sequence_cue(&mut show)
            .kind
            .media()
            .unwrap()
            .unreadable_sequence()
    );
}

#[test]
fn the_first_number_stays_within_what_ffmpeg_takes() {
    // `-start_number` is a signed 32-bit number.
    let s = ImageSequence {
        start: u32::MAX - 10,
        count: 50,
        fps: 25.0,
    }
    .safe();
    assert!(u64::from(s.start) + u64::from(s.count) <= i32::MAX as u64);
    assert_eq!(s.count, 50);
}
