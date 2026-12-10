//! Slice markers and the level envelope in the show file: an old show reads
//! with neither and saves the same bytes, neither is written when empty, both
//! are read back, a marker's one play isn't written, and what is played is
//! the normalised plan whatever the file says.

use crate::show::*;
use serde_json::json;

#[test]
fn an_old_show_reads_with_no_slices_or_envelope_and_saves_the_same_bytes() {
    let dir = std::env::temp_dir().join(format!("newq_slices_old_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // A show as 0.48 wrote it: a looping sound, a video.
    let old = r#"{"version":1,"name":"x","outputs":[],"next_id":5,"cues":[
      {"id":1,"number":"1","name":"a","kind":{"Audio":{"file":"a.wav","output":null,"start":1.0,"end":3.0,"loop_media":true,"loop_count":0}}},
      {"id":2,"number":"2","name":"b","kind":{"Video":{"file":"b.mp4","output":null}}}]}"#;
    let path = dir.join("old.newq");
    std::fs::write(&path, old).unwrap();
    let show = Show::load(&path).unwrap();
    for c in &show.cues {
        let m = c.kind.media().unwrap();
        assert!(m.slice_markers.is_empty() && m.envelope.is_empty());
        // Played as before slices.
        assert_eq!(m.slice_plan(Some(10.0), true), None);
    }
    show.save(&path).unwrap();
    let first = std::fs::read_to_string(&path).unwrap();
    assert!(!first.contains("slice_markers"), "{first}");
    assert!(!first.contains("envelope"), "{first}");
    let again = Show::load(&path).unwrap();
    again.save(&path).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), first);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn markers_and_points_are_written_and_read_back() {
    let mut show = Show::default();
    let mut cue = show.make_cue(CueType::Audio, Some("/m/a.wav".into()), 0);
    let m = cue.kind.media_mut().unwrap();
    m.slice_markers = vec![
        SliceMarker { at: 1.0, plays: 1 },
        SliceMarker { at: 3.0, plays: 0 },
    ];
    m.envelope = vec![
        Keyframe {
            t: 0.5,
            v: -6.0,
            curve: Curve::Linear,
        },
        Keyframe {
            t: 2.0,
            v: 0.0,
            curve: Curve::SCurve,
        },
    ];
    let v = serde_json::to_value(&cue).unwrap();
    let a = &v["kind"]["Audio"];
    assert_eq!(
        a["slice_markers"],
        json!([{"at": 1.0}, {"at": 3.0, "plays": 0}]),
        "one play isn't written"
    );
    assert_eq!(
        a["envelope"],
        json!([{"t": 0.5, "v": -6.0}, {"t": 2.0, "v": 0.0, "curve": "SCurve"}])
    );
    let back: Cue = serde_json::from_value(v).unwrap();
    assert_eq!(back.kind.media(), cue.kind.media());
    // A newer NewQ's curve is kept as written (and eased as an S-curve here).
    let mut v = serde_json::to_value(&cue).unwrap();
    v["kind"]["Audio"]["envelope"][1]["curve"] = json!("Bounce");
    let back: Cue = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(&back).unwrap()["kind"]["Audio"]["envelope"][1]["curve"],
        json!("Bounce")
    );
}

#[test]
fn the_plan_is_the_markers_made_safe_and_the_loop_is_the_last_slice() {
    let mut show = Show::default();
    let mut cue = show.make_cue(CueType::Audio, Some("/m/a.wav".into()), 0);
    let m = cue.kind.media_mut().unwrap();
    m.start = 0.5;
    m.end = Some(20.0); // past the file's end: the file's end
    m.loop_media = true;
    m.loop_count = 0;
    m.play_on = true;
    m.slice_markers = vec![
        SliceMarker { at: 3.0, plays: 0 },
        SliceMarker { at: 1.0, plays: 1 },
        SliceMarker {
            at: f64::NAN,
            plays: 4,
        },
    ];
    let p = m.slice_plan(Some(8.0), true).unwrap();
    let cuts: Vec<(f64, f64, Option<u32>)> =
        p.slices.iter().map(|s| (s.from, s.to, s.plays)).collect();
    assert_eq!(
        cuts,
        [(0.5, 1.0, Some(1)), (1.0, 3.0, None), (3.0, 8.0, None)]
    );
    // Played on past the last slice to the end of the file only for a sound
    // (a video's picture has no tail) and not with a keyframed speed.
    assert_eq!(p.tail_to, None, "the out point is the file's end");
    m.end = Some(6.0);
    assert_eq!(m.slice_plan(Some(8.0), true).unwrap().tail_to, Some(8.0));
    assert_eq!(m.slice_plan(Some(8.0), false).unwrap().tail_to, None);
    // Without the file's length, the out point bounds it (and nothing is
    // played on); with neither, or no markers or envelope: as before.
    assert_eq!(m.slice_plan(None, true).unwrap().tail_to, None);
    let mut open = m.clone();
    open.end = None;
    assert_eq!(open.slice_plan(None, true), None);
    m.slice_markers.clear();
    assert_eq!(m.slice_plan(Some(8.0), true), None);
    // An envelope alone plays the cue as one slice (so the readers know
    // where in the file they are).
    m.envelope = vec![Keyframe {
        t: 1.0,
        v: -3.0,
        curve: Curve::Linear,
    }];
    assert_eq!(m.slice_plan(Some(8.0), true).unwrap().slices.len(), 1);
}

#[test]
fn a_cue_decodes_differently_with_other_slices_or_envelope() {
    let mut show = Show::default();
    let cue = show.make_cue(CueType::Audio, Some("/m/a.wav".into()), 0);
    let a = cue.kind.media().unwrap().clone();
    let mut b = a.clone();
    b.slice_markers.push(SliceMarker { at: 1.0, plays: 2 });
    assert!(!a.decodes_like(&b));
    let mut c = a.clone();
    c.envelope.push(Keyframe {
        t: 1.0,
        v: -3.0,
        curve: Curve::Linear,
    });
    assert!(!a.decodes_like(&c));
}
