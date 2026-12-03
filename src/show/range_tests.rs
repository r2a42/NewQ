//! A display's dynamic range and SDR white in the show file: an old file
//! reads as SDR at 203 nits, neither is written at its default, a newer
//! NewQ's range is kept and sent as SDR; HDR only at 16 bits.

use crate::show::*;
use serde_json::json;

#[test]
fn the_range_is_sdr_in_an_old_file_and_unwritten_at_its_defaults() {
    let show = Show::default();
    let v = serde_json::to_value(&show.outputs[0]).unwrap();
    // What every NewQ before this one wrote: neither field.
    assert!(v.get("range").is_none(), "{v}");
    assert!(v.get("sdr_white").is_none(), "{v}");
    let back: OutputConfig = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(back.range, DynamicRange::Sdr);
    assert_eq!(back.sdr_white, SDR_WHITE);
    // HDR and a white level are written, and read back.
    let mut o = back.clone();
    o.range = DynamicRange::HdrPq;
    o.sdr_white = 300.0;
    let w = serde_json::to_value(&o).unwrap();
    assert_eq!(w["range"], json!("HdrPq"));
    assert_eq!(w["sdr_white"], json!(300.0));
    let back: OutputConfig = serde_json::from_value(w).unwrap();
    assert_eq!(back.range, DynamicRange::HdrPq);
    assert_eq!(back.sdr_white, 300.0);
    o.range = DynamicRange::HdrHlg;
    let w = serde_json::to_value(&o).unwrap();
    assert_eq!(w["range"], json!("HdrHlg"));
    // A whole show at its defaults writes the same bytes as before.
    let text = serde_json::to_string(&show).unwrap();
    assert!(
        !text.contains("range") && !text.contains("sdr_white"),
        "{text}"
    );
}

#[test]
fn a_newer_newqs_range_is_kept_and_sent_as_sdr() {
    for newer in [json!("HdrDolbyVision"), json!({"Hdr": {"curve": "PQ+"}})] {
        let mut v = serde_json::to_value(Show::default().outputs[0].clone()).unwrap();
        v["range"] = newer.clone();
        v["precision"] = json!("Sixteen");
        let o: OutputConfig = serde_json::from_value(v.clone()).unwrap();
        assert!(matches!(o.range, DynamicRange::Other(_)), "{newer}");
        assert!(!o.range.is_hdr());
        assert_eq!(o.range.label(), "A newer NewQ's (SDR here)");
        assert_eq!(serde_json::to_value(&o).unwrap(), v, "written back as read");
        let show = Show {
            outputs: vec![o],
            ..Default::default()
        };
        assert_eq!(show.range_of(show.outputs[0].id), DynamicRange::Sdr);
    }
}

#[test]
fn hdr_is_sent_only_at_16_bits_and_a_sub_display_follows_its_display() {
    let mut show = Show::default();
    let id = show.outputs[0].id;
    let mut sub = OutputConfig::new(OutputId(77), "Inset".into());
    sub.within = Some(id);
    // A sub display's own setting is not its own.
    sub.range = DynamicRange::HdrHlg;
    sub.precision = Precision::Sixteen;
    show.outputs.push(sub);
    show.outputs[0].range = DynamicRange::HdrPq;
    // At 8 bits HDR is kept in the file but not sent.
    assert_eq!(show.range_of(id), DynamicRange::Sdr);
    assert_eq!(show.range_of(OutputId(77)), DynamicRange::Sdr);
    assert!(serde_json::to_string(&show).unwrap().contains("HdrPq"));
    for p in [Precision::Sixteen, Precision::SixteenTo10] {
        show.outputs[0].precision = p;
        assert_eq!(show.range_of(id), DynamicRange::HdrPq, "{p:?}");
        assert_eq!(show.range_of(OutputId(77)), DynamicRange::HdrPq, "{p:?}");
    }
    show.outputs[0].precision = Precision::Other(Kept::new(json!("ThirtyTwo")));
    assert_eq!(show.range_of(id), DynamicRange::Sdr);
    assert_eq!(show.range_of(OutputId(99)), DynamicRange::Sdr);
}

#[test]
fn a_files_white_level_is_kept_within_range_without_a_clamp() {
    let (lo, hi) = SDR_WHITE_RANGE;
    assert_eq!(sdr_white_nits(SDR_WHITE), SDR_WHITE);
    assert_eq!(sdr_white_nits(-5.0), lo);
    assert_eq!(sdr_white_nits(0.0), lo);
    assert_eq!(sdr_white_nits(1e9), hi);
    assert_eq!(sdr_white_nits(f32::NAN), SDR_WHITE);
    assert_eq!(sdr_white_nits(f32::INFINITY), hi);
    assert_eq!(sdr_white_nits(f32::NEG_INFINITY), lo);
    // From a file: read within range.
    let mut v = serde_json::to_value(Show::default().outputs[0].clone()).unwrap();
    v["sdr_white"] = json!(-40.0);
    let o: OutputConfig = serde_json::from_value(v).unwrap();
    assert_eq!(o.sdr_white, lo);
    let mut sub = OutputConfig::new(OutputId(5), "Inset".into());
    sub.within = Some(o.id);
    sub.sdr_white = 500.0;
    let show = Show {
        outputs: vec![o, sub],
        ..Default::default()
    };
    assert_eq!(show.sdr_white_of(show.outputs[0].id), lo);
    assert_eq!(show.sdr_white_of(OutputId(5)), lo, "its display's");
    assert_eq!(show.sdr_white_of(OutputId(99)), SDR_WHITE);
}

/// A white level no `f32` holds (`1e39` would read as an infinity, which
/// JSON writes as `null`, which wouldn't load), or no number at all, is read
/// within range, and the show saves and loads again: no value stops a show
/// loading.
#[test]
fn any_white_level_in_a_file_loads_and_saves_and_loads_again() {
    let (lo, hi) = SDR_WHITE_RANGE;
    for (written, read) in [
        ("1e39", hi),
        ("-1e39", lo),
        ("1e300", hi),
        ("5000", hi),
        ("null", SDR_WHITE),
        ("\"bright\"", SDR_WHITE),
        ("[1, 2]", SDR_WHITE),
        ("300.5", 300.5),
    ] {
        let mut text = serde_json::to_string(&Show::default()).unwrap();
        let key = "\"outputs\":[{";
        let at = text.find(key).expect("a display") + key.len();
        text.insert_str(at, &format!("\"sdr_white\":{written},"));
        let show: Show = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{written}: {e}"));
        assert_eq!(show.outputs[0].sdr_white, read, "{written}");
        let saved = serde_json::to_string(&show).unwrap();
        assert!(!saved.contains("\"sdr_white\":null"), "{written}: {saved}");
        let again: Show =
            serde_json::from_str(&saved).unwrap_or_else(|e| panic!("{written}, saved: {e}"));
        assert_eq!(again.outputs[0].sdr_white, read, "{written}, saved");
    }
}
