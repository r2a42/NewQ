//! Blend modes and masks in the show file: an old file reads as Normal with
//! no mask and saves the same bytes, neither is written at its default, a
//! newer NewQ's mode, shape, source, channel and fields are kept as written
//! (drawn as Normal / no mask here), and mask files are saved beside the
//! show as a cue's file is.

use crate::show::*;
use serde_json::json;

fn video_show() -> Show {
    let mut show = Show::default();
    let cue = show.make_cue(CueType::Video, Some(PathBuf::from("/m/a.mp4")), 0);
    show.cues.push(cue);
    show
}

#[test]
fn an_old_show_reads_as_normal_with_no_mask_and_saves_the_same_bytes() {
    let dir = std::env::temp_dir().join(format!("newq_masks_old_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // A show as 0.47 wrote it: no blend, no mask.
    let old = r#"{"version":1,"name":"x","outputs":[],"next_id":5,"cues":[
      {"id":1,"number":"1","name":"a","kind":{"Video":{"file":"a.mp4","output":null}}},
      {"id":2,"number":"2","name":"b","kind":{"Image":{"file":"b.png","output":null}}}]}"#;
    let path = dir.join("old.newq");
    std::fs::write(&path, old).unwrap();
    let show = Show::load(&path).unwrap();
    for c in &show.cues {
        let m = c.kind.media().unwrap();
        assert_eq!(m.blend, BlendMode::Normal);
        assert!(m.mask.is_empty());
        assert!(!m.mask.masks());
    }
    // Saved, nothing of either is written: the bytes are what a NewQ
    // without them writes (the same show saved twice is byte for byte).
    show.save(&path).unwrap();
    let first = std::fs::read_to_string(&path).unwrap();
    assert!(!first.contains("\"blend\""), "{first}");
    assert!(!first.contains("\"mask\""), "{first}");
    let again = Show::load(&path).unwrap();
    again.save(&path).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), first);
}

#[test]
fn defaults_are_not_written_and_settings_are_read_back() {
    let mut show = video_show();
    let v = serde_json::to_value(&show.cues[0]).unwrap();
    let media = &v["kind"]["Video"];
    assert!(media.get("blend").is_none(), "{v}");
    assert!(media.get("mask").is_none(), "{v}");
    let m = show.cues[0].kind.media_mut().unwrap();
    m.blend = BlendMode::Screen;
    m.mask.shape = Some(MaskShape {
        kind: MaskKind::Rectangle,
        invert: true,
        ..Default::default()
    });
    m.mask.picture = Some(MaskPicture::file(PathBuf::from("/m/mask.png")));
    let v = serde_json::to_value(&show.cues[0]).unwrap();
    let media = &v["kind"]["Video"];
    assert_eq!(media["blend"], json!("Screen"));
    assert_eq!(media["mask"]["shape"]["kind"], json!("Rectangle"));
    assert_eq!(media["mask"]["shape"]["invert"], json!(true));
    assert_eq!(
        media["mask"]["picture"]["from"],
        json!({"File": "/m/mask.png"})
    );
    // A luma mask that isn't inverted writes neither.
    assert!(media["mask"]["picture"].get("channel").is_none(), "{v}");
    assert!(media["mask"]["picture"].get("invert").is_none(), "{v}");
    let back: Cue = serde_json::from_value(v).unwrap();
    assert_eq!(back.kind.media(), show.cues[0].kind.media());
    // A track matte names its cue.
    let m = show.cues[0].kind.media_mut().unwrap();
    m.mask.picture = Some(MaskPicture {
        channel: MaskChannel::Alpha,
        ..MaskPicture::cue(CueId(7))
    });
    let v = serde_json::to_value(&show.cues[0]).unwrap();
    assert_eq!(
        v["kind"]["Video"]["mask"]["picture"],
        json!({"from": {"Cue": 7}, "channel": "Alpha"})
    );
    let back: Cue = serde_json::from_value(v).unwrap();
    assert_eq!(back.kind.media().unwrap().mask.matte_cue(), Some(CueId(7)));
}

#[test]
fn a_newer_newqs_blend_mode_and_mask_kinds_are_kept_and_drawn_as_none() {
    let show = video_show();
    let mut v = serde_json::to_value(&show.cues[0]).unwrap();
    let media = v["kind"]["Video"].as_object_mut().unwrap();
    media.insert("blend".into(), json!({"HueShift": {"by": 0.25}}));
    media.insert(
        "mask".into(),
        json!({
            "shape": {"kind": "Star", "x": 0.25, "y": 0.0, "width": 0.5, "height": 0.5,
                      "feather": 0.125, "points": 5},
            "picture": {"from": {"Gradient": {"angle": 30}}, "channel": "Saturation"},
            "track": 3
        }),
    );
    let cue: Cue = serde_json::from_value(v.clone()).unwrap();
    let m = cue.kind.media().unwrap();
    assert!(cue.kind.is_known(), "the cue still plays");
    assert!(matches!(m.blend, BlendMode::Other(_)));
    assert_eq!(m.blend.here(), BlendMode::Normal);
    assert_eq!(m.blend.code(), 0);
    let shape = m.mask.shape.as_ref().unwrap();
    assert!(matches!(shape.kind, MaskKind::Other(_)));
    assert!(!shape.draws());
    assert_eq!(shape.extra.get("points"), Some(&json!(5)));
    let pic = m.mask.picture.as_ref().unwrap();
    assert!(matches!(pic.from, MaskFrom::Other(_)));
    assert!(matches!(pic.channel, MaskChannel::Other(_)));
    assert!(!pic.draws());
    assert!(!m.mask.masks(), "nothing here masks the picture");
    assert_eq!(m.mask.extra.get("track"), Some(&json!(3)));
    // Written back as it was read.
    assert_eq!(serde_json::to_value(&cue).unwrap(), v);
}

#[test]
fn a_mask_that_cant_be_read_masks_nothing_and_is_written_back_as_read() {
    for unreadable in [
        json!({"shape": {"x": "left"}}),
        json!({"picture": {"channel": "Luma"}}),
    ] {
        let show = video_show();
        let mut v = serde_json::to_value(&show.cues[0]).unwrap();
        v["kind"]["Video"]["mask"] = unreadable.clone();
        let text = serde_json::to_string(&v).unwrap();
        let cue: Cue = serde_json::from_str(&text).unwrap();
        assert!(cue.kind.is_known(), "the cue still plays");
        let m = &cue.kind.media().unwrap().mask;
        assert!(!m.masks(), "it masks nothing here");
        assert!(m.shape.is_none() && m.picture.is_none());
        // Written back as read, byte for byte.
        assert_eq!(serde_json::to_value(&cue).unwrap(), v);
        let written = serde_json::to_string(&cue).unwrap();
        let mask_text = serde_json::to_string(&unreadable).unwrap();
        assert!(
            written.contains(&format!("\"mask\":{mask_text}")),
            "{written}"
        );
        // A mask given here takes its place.
        let mut cue = cue;
        cue.kind.media_mut().unwrap().mask.shape = Some(MaskShape::default());
        let w = serde_json::to_value(&cue).unwrap();
        assert!(w["kind"]["Video"]["mask"]["shape"].is_object());
    }
}

#[test]
fn a_shapes_numbers_are_made_safe_to_draw() {
    let wild = MaskShape {
        x: f32::NAN,
        y: 90.0,
        width: -1.0,
        height: f32::INFINITY,
        feather: 7.0,
        ..Default::default()
    };
    assert_eq!(
        wild.safe(),
        [
            0.0,
            masks::MASK_MOST_OFF,
            0.0,
            1.0,
            masks::MASK_MOST_FEATHER
        ]
    );
    assert_eq!(MaskShape::default().safe(), [0.0, 0.0, 0.8, 0.8, 0.05]);
}

#[test]
fn mask_files_are_saved_beside_the_show_and_listed_once() {
    let dir = std::env::temp_dir().join(format!("newq_masks_rel_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut show = Show::default();
    let mask = dir.join("masks").join("oval.png");
    for _ in 0..2 {
        let mut cue = show.make_cue(CueType::Image, Some(dir.join("a.png")), 0);
        cue.kind.media_mut().unwrap().mask.picture = Some(MaskPicture::file(mask.clone()));
        show.cues.push(cue);
    }
    let mut t = show.make_cue(CueType::Text, None, 0);
    t.kind.media_mut().unwrap().mask.picture =
        Some(MaskPicture::file(dir.join("masks").join("t.png")));
    show.templates.push(t);
    assert_eq!(show.mask_paths(), vec![mask.clone()]);
    assert_eq!(
        show.template_mask_paths(),
        vec![dir.join("masks").join("t.png")]
    );
    let path = dir.join("show.newq");
    show.save(&path).unwrap();
    let raw: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let written = &raw["cues"][0]["kind"]["Image"]["mask"]["picture"]["from"]["File"];
    assert_eq!(
        PathBuf::from(written.as_str().unwrap()),
        PathBuf::from("masks").join("oval.png")
    );
    let back = Show::load(&path).unwrap();
    assert_eq!(back.mask_paths(), vec![mask]);
    assert_eq!(
        back.templates[0].kind.media().unwrap().mask.file(),
        Some(&dir.join("masks").join("t.png"))
    );
}
