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
    assert_eq!(deep(&show), vec![1, 3, 4]);
    // Only the projector showing part of it at 16: the wide display's cues
    // are seen at 16 there.
    show.outputs[0].precision = Precision::Eight;
    show.outputs[1].precision = Precision::Sixteen;
    assert_eq!(deep(&show), vec![1, 2, 3, 4]);
    // An unrelated display at 16: only the canvas (no monitor) follows it.
    show.outputs[1].precision = Precision::Eight;
    show.outputs[4].precision = Precision::Sixteen;
    assert_eq!(deep(&show), vec![4, 5]);
    // A newer NewQ's value is 8-bit here.
    show.outputs[4].precision = Precision::Other(Kept::new(json!("ThirtyTwo")));
    assert!(deep(&show).is_empty());
}
