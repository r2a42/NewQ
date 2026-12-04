//! A display's picture precision in the show file: an old file reads as
//! 8-bit, 8-bit is never written, a newer NewQ's value is kept and drawn at
//! 8 bits; and which displays' cues are decoded deep.

use crate::show::*;
use serde_json::json;

fn display(id: u64, name: &str) -> OutputConfig {
    let mut o = OutputConfig::new(OutputId(id), name.into());
    o.monitor = Some(DisplayRef {
        name: name.into(),
        index: id as usize,
        hardware: None,
    });
    o
}

#[test]
fn precision_is_8_bit_in_an_old_file_and_unwritten_at_8_bit() {
    let show = Show::default();
    let v = serde_json::to_value(&show.outputs[0]).unwrap();
    // What every NewQ before this one wrote: no such field.
    assert!(v.get("precision").is_none(), "{v}");
    let back: OutputConfig = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(back.precision, Precision::Eight);
    // 16-bit is written, and read back.
    let mut o = back.clone();
    o.precision = Precision::Sixteen;
    let w = serde_json::to_value(&o).unwrap();
    assert_eq!(w["precision"], json!("Sixteen"));
    let back: OutputConfig = serde_json::from_value(w).unwrap();
    assert_eq!(back.precision, Precision::Sixteen);
    // A whole show at 8 bits writes the same bytes as before the field was.
    let text = serde_json::to_string(&show).unwrap();
    assert!(!text.contains("precision"));
}

#[test]
fn a_newer_newqs_precision_is_kept_and_drawn_at_8_bits() {
    for newer in [json!("ThirtyTwo"), json!({"Float": {"bits": 32}})] {
        let mut v = serde_json::to_value(Show::default().outputs[0].clone()).unwrap();
        v["precision"] = newer.clone();
        let o: OutputConfig = serde_json::from_value(v.clone()).unwrap();
        assert!(matches!(o.precision, Precision::Other(_)), "{newer}");
        assert!(!o.precision.is_deep());
        assert_eq!(o.precision.label(), "A newer NewQ's (8-bit here)");
        assert_eq!(serde_json::to_value(&o).unwrap(), v, "written back as read");
    }
}

#[test]
fn a_sub_display_is_drawn_at_its_displays_precision() {
    let mut show = Show {
        outputs: vec![display(1, "Left"), display(2, "Right")],
        ..Default::default()
    };
    let mut sub = OutputConfig::new(OutputId(3), "Inset".into());
    sub.within = Some(OutputId(1));
    show.outputs.push(sub);
    assert_eq!(show.precision_of(OutputId(3)), Precision::Eight);
    show.outputs[0].precision = Precision::Sixteen;
    assert_eq!(show.precision_of(OutputId(3)), Precision::Sixteen);
    assert_eq!(show.precision_of(OutputId(2)), Precision::Eight);
    assert_eq!(show.precision_of(OutputId(99)), Precision::Eight);
}

#[test]
fn cues_are_decoded_deep_only_where_a_16_bit_display_shows_them() {
    let mut show = Show::default();
    let mut part = display(2, "Right half");
    part.part_of = Some(PartOf {
        display: OutputId(1),
        area: [0.5, 0.0, 0.5, 1.0],
    });
    let mut sub = OutputConfig::new(OutputId(3), "Inset".into());
    sub.within = Some(OutputId(1));
    let mut canvas = OutputConfig::new(OutputId(4), "Canvas".into());
    canvas.picture = Some((1920, 1080));
    show.outputs = vec![display(1, "Wide"), part, sub, canvas, display(5, "Other")];
    let deep =
        |s: &Show| -> Vec<u64> { (1..=6).filter(|i| s.decodes_deep(OutputId(*i))).collect() };
    assert!(deep(&show).is_empty(), "all 8-bit: nothing deep");
    // The wide display at 16: its cues and its sub display's.
    show.outputs[0].precision = Precision::Sixteen;
    assert_eq!(deep(&show), vec![1, 3]);
    // Only the projector showing part of it at 16: the wide display's cues
    // are seen at 16 there.
    show.outputs[0].precision = Precision::Eight;
    show.outputs[1].precision = Precision::SixteenTo10;
    assert_eq!(deep(&show), vec![1, 2, 3]);
    // An unrelated display at 16: only its own.
    show.outputs[1].precision = Precision::Eight;
    show.outputs[4].precision = Precision::Sixteen;
    assert_eq!(deep(&show), vec![5]);
    // A display with no monitor set to 16 switches nothing on, its own
    // cues included (no window of its own; a canvas is deep only when a
    // 16-bit display shows the stage: below).
    show.outputs[4].precision = Precision::Eight;
    show.outputs[3].precision = Precision::Sixteen;
    assert!(deep(&show).is_empty(), "{:?}", deep(&show));
    // A wide picture with no monitor of its own that 16-bit projectors
    // show parts of: decoded deep, though its own setting is 8.
    show.outputs[3].precision = Precision::Eight;
    show.outputs[0].monitor = None;
    show.outputs[0].picture = Some((3840, 1080));
    show.outputs[1].precision = Precision::Sixteen;
    assert_eq!(deep(&show), vec![1, 2, 3]);
    // Its own 16 alone (no projector at 16) is nothing: no window of its own.
    show.outputs[1].precision = Precision::Eight;
    show.outputs[0].precision = Precision::Sixteen;
    assert!(deep(&show).is_empty());
    // A newer NewQ's value is 8-bit here.
    show.outputs[0].monitor = Some(DisplayRef {
        name: "Wide".into(),
        index: 1,
        hardware: None,
    });
    show.outputs[0].precision = Precision::Other(Kept::new(json!("ThirtyTwo")));
    assert!(deep(&show).is_empty());
}

#[test]
fn sixteen_to_a_10_bit_monitor_is_written_and_an_older_reader_keeps_it() {
    let mut o = Show::default().outputs[0].clone();
    o.precision = Precision::SixteenTo10;
    let w = serde_json::to_value(&o).unwrap();
    assert_eq!(w["precision"], json!("SixteenTo10"));
    let back: OutputConfig = serde_json::from_value(w.clone()).unwrap();
    assert_eq!(back.precision, Precision::SixteenTo10);
    assert!(back.precision.is_deep() && back.precision.sends_ten_bits());
    assert!(Precision::Sixteen.is_deep() && !Precision::Sixteen.sends_ten_bits());
    // A NewQ that knew only 8 and 16 bits (this kind as it first was)
    // reads it as a newer NewQ's, keeps it as written and draws at 8.
    #[derive(Debug, serde::Serialize, serde::Deserialize)]
    enum Before {
        Eight,
        Sixteen,
        #[serde(untagged)]
        Other(Kept),
    }
    let read: Before = serde_json::from_value(w["precision"].clone()).unwrap();
    assert!(matches!(read, Before::Other(_)), "{read:?}");
    assert_eq!(serde_json::to_value(&read).unwrap(), json!("SixteenTo10"));
    let _ = (Before::Eight, Before::Sixteen);
}

/// A canvas on a screen of the 3D stage, and a sub display in it: decoded
/// deep while a 16-bit display (with a monitor) shows the stage, so the low
/// bits reach that display through its 16-bit feed; not for an 8-bit one,
/// not for a 16-bit display that doesn't show the stage, and not once no
/// screen shows the canvas.
#[test]
fn a_canvas_on_a_screen_is_decoded_deep_when_a_16_bit_display_shows_the_stage() {
    use crate::stage3d::{Feed, StageSource, WHOLE};
    let mut show = Show::default();
    let mut view = display(1, "Stage view");
    view.source = Some(StageSource::default());
    let mut canvas = OutputConfig::new(OutputId(2), "Canvas".into());
    canvas.picture = Some((1920, 1080));
    let mut sub = OutputConfig::new(OutputId(3), "Inset".into());
    sub.within = Some(OutputId(2));
    show.outputs = vec![view, canvas, sub, display(4, "Other")];
    let s = show.add_surface(None);
    show.stage3d.surface_mut(s).unwrap().feed = Feed::Display {
        output: OutputId(2),
        region: WHOLE,
    };
    assert!(show.is_canvas(OutputId(2)));
    let deep =
        |s: &Show| -> Vec<u64> { (1..=5).filter(|i| s.decodes_deep(OutputId(*i))).collect() };
    assert!(deep(&show).is_empty(), "all 8-bit: nothing deep");
    show.outputs[0].precision = Precision::Sixteen;
    assert_eq!(deep(&show), vec![1, 2, 3]);
    // A 16-bit display that doesn't show the stage: only its own.
    show.outputs[0].precision = Precision::Eight;
    show.outputs[3].precision = Precision::SixteenTo10;
    assert_eq!(deep(&show), vec![4]);
    // The stage view at 16 but the screen hidden: only the view.
    show.outputs[0].precision = Precision::Sixteen;
    show.outputs[3].precision = Precision::Eight;
    show.stage3d.surface_mut(s).unwrap().visible = false;
    assert_eq!(deep(&show), vec![1]);
    show.stage3d.surface_mut(s).unwrap().visible = true;
    assert_eq!(deep(&show), vec![1, 2, 3]);
    // An 8-bit display that shows the stage and is a screen's feed: its
    // cues are decoded deep (the 16-bit view sees them), but its own
    // picture isn't drawn at 16 (`drawn_deep`: its stage target stays 8).
    let mut eight = display(5, "8-bit stage view");
    eight.source = Some(StageSource::default());
    show.outputs.push(eight);
    let s2 = show.add_surface(None);
    show.stage3d.surface_mut(s2).unwrap().feed = Feed::Display {
        output: OutputId(5),
        region: WHOLE,
    };
    assert!(show.decodes_deep(OutputId(5)) && !show.drawn_deep(OutputId(5)));
    assert!(show.drawn_deep(OutputId(1)));
    show.outputs.pop();
    show.stage3d.surfaces.retain(|x| x.id != s2);
    // No screen shows the canvas: only the view.
    show.stage3d.surface_mut(s).unwrap().feed = Feed::default();
    assert_eq!(deep(&show), vec![1]);
}
