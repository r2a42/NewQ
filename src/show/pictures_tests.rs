//! The show file's side of the "live and generated pictures" release:
//! deinterlacing, a live source's sound and the shader cue. Old files load as
//! they did, a default is never written, and a newer NewQ's values are kept.

use crate::show::*;
use serde_json::{Value, json};

fn video_cue_json(show: &mut Show) -> Value {
    let cue = show.make_cue(CueType::Video, Some("a.mp4".into()), 0);
    serde_json::to_value(&cue).unwrap()
}

#[test]
fn deinterlacing_is_automatic_in_an_old_file_and_unwritten_until_changed() {
    let mut show = Show::default();
    let v = video_cue_json(&mut show);
    // What every NewQ before this one wrote: no such field.
    assert!(v["kind"]["Video"].get("deinterlace").is_none());
    let cue: Cue = serde_json::from_value(v.clone()).unwrap();
    let m = cue.kind.media().unwrap();
    assert_eq!(m.deinterlace, Deinterlace::Auto);
    // Off and On are written, and read back.
    for d in [Deinterlace::Off, Deinterlace::On] {
        let mut c = cue.clone();
        c.kind.media_mut().unwrap().deinterlace = d;
        let w = serde_json::to_value(&c).unwrap();
        assert_eq!(
            w["kind"]["Video"]["deinterlace"],
            serde_json::to_value(d).unwrap()
        );
        let back: Cue = serde_json::from_value(w).unwrap();
        assert_eq!(back.kind.media().unwrap().deinterlace, d);
    }
    // A camera's too.
    let cam = show.make_cue(CueType::Camera, None, 0);
    let w = serde_json::to_value(&cam).unwrap();
    assert!(w["kind"]["Camera"]["media"].get("deinterlace").is_none());
}

#[test]
fn a_newer_newqs_deinterlacing_is_kept_and_acts_as_automatic() {
    let mut show = Show::default();
    let mut v = video_cue_json(&mut show);
    v["kind"]["Video"]["deinterlace"] = json!({"Motion": {"strength": 2}});
    let cue: Cue = serde_json::from_value(v.clone()).unwrap();
    let d = cue.kind.media().unwrap().deinterlace;
    assert!(matches!(d, Deinterlace::Other(_)));
    assert_eq!(d.here(), Deinterlace::Auto);
    assert!(d.wanted(true) && !d.wanted(false));
    assert_eq!(
        serde_json::to_value(&cue).unwrap(),
        v,
        "written back as read"
    );
}

#[test]
fn deinterlacing_is_part_of_what_a_preload_was_made_for() {
    let mut a = MediaCue::new("a.mp4".into(), None);
    let b = a.clone();
    assert!(a.decodes_like(&b));
    a.deinterlace = Deinterlace::On;
    assert!(!a.decodes_like(&b), "a change opens the file again");
    assert!(Deinterlace::On.wanted(false) && !Deinterlace::Off.wanted(true));
}

#[test]
fn a_cameras_sound_is_off_in_an_old_file_and_unwritten_until_used() {
    let mut show = Show::default();
    let cam = show.make_cue(CueType::Camera, None, 0);
    let v = serde_json::to_value(&cam).unwrap();
    let c = &v["kind"]["Camera"];
    for field in ["sound", "sound_input", "sound_channel"] {
        assert!(
            c.get(field).is_none(),
            "{field} is not written at its default"
        );
    }
    let back: Cue = serde_json::from_value(v).unwrap();
    let CueKind::Camera(c) = &back.kind else {
        panic!("a camera");
    };
    assert!(!c.sound && c.sound_input.is_none() && c.sound_channel == 0);
    // Used, it is written and read back.
    let mut cam = back.clone();
    if let CueKind::Camera(c) = &mut cam.kind {
        c.sound = true;
        c.sound_input = Some("USB Capture".into());
        c.sound_channel = 2;
    }
    let w = serde_json::to_value(&cam).unwrap();
    assert_eq!(w["kind"]["Camera"]["sound"], json!(true));
    let again: Cue = serde_json::from_value(w).unwrap();
    assert_eq!(
        serde_json::to_value(&again).unwrap(),
        serde_json::to_value(&cam).unwrap()
    );
}

#[test]
fn a_shader_cues_file_travels_and_is_found_missing_and_relinked_like_media() {
    let mut show = Show::default();
    let mut c = show.make_cue(CueType::Shader, None, 0);
    let gone = std::path::PathBuf::from("/no/such/place/wash.wgsl");
    c.kind.media_mut().unwrap().file = gone.clone();
    let id = c.id;
    show.cues.push(c);
    // In the manifest (it goes to the other computers), with no FFprobe facts.
    assert_eq!(
        crate::net::store::manifest::media_paths(&show),
        vec![gone.clone()]
    );
    assert!(crate::net::store::manifest::is_model_part(&gone));
    // Missing, then relinked.
    assert_eq!(crate::relink::missing(&show), vec![(id, gone.clone())]);
    let here = std::path::PathBuf::from("/show/shaders/wash.wgsl");
    let moved = std::collections::HashMap::from([(gone, here.clone())]);
    assert_eq!(crate::relink::apply(&mut show, &moved), 1);
    assert_eq!(show.cue(id).unwrap().kind.media().unwrap().file, here);
    // It is no media file: FFmpeg is never asked to decode it.
    assert!(show.cue(id).unwrap().kind.file_media().is_none());
}

#[test]
fn a_fade_cue_without_shader_targets_is_written_as_before() {
    let mut show = Show::default();
    let f = show.make_cue(CueType::Fade, None, 0);
    let v = serde_json::to_value(&f).unwrap();
    assert!(v["kind"]["Fade"].get("shader").is_none());
    let back: Cue = serde_json::from_value(v).unwrap();
    let CueKind::Fade(fade) = &back.kind else {
        panic!("a fade");
    };
    assert!(fade.shader.is_empty());
    // A shader cue is written under its own kind (an older NewQ keeps it as
    // Unknown) and read back as a shader here.
    let s = show.make_cue(CueType::Shader, None, 0);
    let w = serde_json::to_value(&s).unwrap();
    assert!(w["kind"].get("Shader").is_some());
    let again: Cue = serde_json::from_value(w).unwrap();
    assert_eq!(again.kind.cue_type(), CueType::Shader);
}
