use super::*;
use crate::show::{OutputConfig, OutputId};

fn seat() -> CanvasLayout {
    CanvasLayout::FromSeat {
        eye: [0.0, 1.5, 12.0],
        target: [0.0, 2.0, 0.0],
        fov_deg: 40.0,
    }
}

#[test]
fn a_display_writes_no_layout_and_no_extra_at_their_defaults() {
    let o = OutputConfig::new(OutputId(3), "Canvas 1".into());
    let v = serde_json::to_value(&o).unwrap();
    let m = v.as_object().unwrap();
    assert!(!m.contains_key("layout"), "{v}");
    // The private older fields stay out, and nothing else is added.
    for gone in ["placement", "display", "needs_monitor", "extra"] {
        assert!(!m.contains_key(gone), "{gone}: {v}");
    }
}

#[test]
fn an_older_display_loads_with_each_screen_its_part_and_nothing_extra() {
    // As 0.28 wrote a canvas.
    let old = r#"{"id": 3, "name": "Canvas 1", "enabled": true, "test_pattern": false,
        "corners": [[0.0,0.0],[1.0,0.0],[1.0,1.0],[0.0,1.0]], "picture": [1920, 1080]}"#;
    let o: OutputConfig = serde_json::from_str(old).unwrap();
    assert_eq!(o.layout, CanvasLayout::EachItsPart);
    assert!(o.extra.is_empty(), "{:?}", o.extra);
    // Older still: the legacy placement fields are read, never kept as extra.
    let legacy = r#"{"id": 3, "name": "Out", "enabled": true, "placement": "Auto",
        "display": {"name": "DELL", "index": 0}}"#;
    let o: OutputConfig = serde_json::from_str(legacy).unwrap();
    assert!(o.extra.is_empty(), "{:?}", o.extra);
}

#[test]
fn a_layout_is_written_and_read_back_both_ways() {
    for layout in [
        seat(),
        CanvasLayout::Across {
            eye: [0.0, 8.0, 0.0],
            target: [0.0, 0.0, 0.0],
            width: 6.0,
        },
    ] {
        let mut o = OutputConfig::new(OutputId(3), "Canvas 1".into());
        o.layout = layout;
        let text = serde_json::to_string(&o).unwrap();
        assert!(text.contains("\"layout\""), "{text}");
        let back: OutputConfig = serde_json::from_str(&text).unwrap();
        assert_eq!(back.layout, layout);
    }
}

#[test]
fn a_later_layout_and_a_later_display_field_are_kept_as_written() {
    let later = r#"{"id": 3, "name": "Canvas 1", "enabled": true,
        "layout": {"FromTwoSeats": {"blend": 0.5}}, "glow": {"on": true}}"#;
    let o: OutputConfig = serde_json::from_str(later).unwrap();
    assert!(matches!(o.layout, CanvasLayout::Other(_)), "{:?}", o.layout);
    assert!(!o.layout.is_thrown(), "drawn as each screen its part");
    assert_eq!(throw_matrix(&o.layout, 16.0 / 9.0), None);
    assert_eq!(o.extra.get("glow"), Some(&serde_json::json!({"on": true})));
    let again: serde_json::Value = serde_json::to_value(&o).unwrap();
    assert_eq!(
        again["layout"],
        serde_json::json!({"FromTwoSeats": {"blend": 0.5}})
    );
    assert_eq!(again["glow"], serde_json::json!({"on": true}));
    // A known layout whose numbers aren't is kept too, never refused.
    let bad = r#"{"id": 3, "name": "C", "enabled": true, "layout": {"FromSeat": {"eye": "x"}}}"#;
    let o: OutputConfig = serde_json::from_str(bad).unwrap();
    assert!(matches!(o.layout, CanvasLayout::Other(_)));
}

#[test]
fn the_seat_sees_its_throw_as_its_own_picture() {
    // A point straight down the aim lands in the middle; one up the seat's
    // view lands higher (smaller v); one behind the seat is black.
    let m = throw_matrix(&seat(), 16.0 / 9.0).unwrap();
    let mid = thrown(&m, [0.0, 2.0, 0.0]).unwrap();
    assert!(
        (mid[0] - 0.5).abs() < 1e-5 && (mid[1] - 0.5).abs() < 1e-5,
        "{mid:?}"
    );
    let up = thrown(&m, [0.0, 3.0, 0.0]).unwrap();
    assert!(up[1] < 0.5);
    let right = thrown(&m, [1.0, 2.0, 0.0]).unwrap();
    assert!(right[0] > 0.5);
    assert_eq!(thrown(&m, [0.0, 1.5, 14.0]), None, "behind the seat");
    assert_eq!(thrown(&m, [50.0, 2.0, 0.0]), None, "outside the throw");
    // It agrees with the seat's own camera (a viewpoint's), at its shape.
    let cam = crate::stage3d::Viewpoint {
        name: "Seat".into(),
        eye: [0.0, 1.5, 12.0],
        target: [0.0, 2.0, 0.0],
        fov_deg: 40.0,
    }
    .camera();
    for p in [[1.3, 2.7, -0.5], [-2.0, 0.4, 3.0], [0.2, 1.0, -6.0]] {
        let [x, y] = cam.project(p, (1600, 900)).unwrap();
        let (x, y) = (x / 1600.0, y / 900.0);
        let t = thrown(&m, p).unwrap();
        assert!(
            (t[0] - x).abs() < 1e-4 && (t[1] - y).abs() < 1e-4,
            "{p:?}: {t:?} {x} {y}"
        );
    }
}

#[test]
fn straight_across_doesnt_grow_with_distance() {
    let across = CanvasLayout::Across {
        eye: [0.0, 10.0, 0.0],
        target: [0.0, 0.0, 0.0],
        width: 8.0,
    };
    let m = throw_matrix(&across, 2.0).unwrap();
    // Looking straight down: the picture's top is upstage (-Z), its left -X.
    let a = thrown(&m, [-4.0, 0.0, -2.0]).unwrap();
    assert!(a[0].abs() < 1e-5 && a[1].abs() < 1e-5, "{a:?}");
    let b = thrown(&m, [4.0, 5.0, 2.0]).unwrap();
    assert!(
        (b[0] - 1.0).abs() < 1e-5 && (b[1] - 1.0).abs() < 1e-5,
        "{b:?}"
    );
    assert_eq!(
        thrown(&m, [0.0, 11.0, 0.0]),
        None,
        "behind where it is thrown from"
    );
}

#[test]
fn a_seat_that_cant_throw_throws_nothing_the_same_everywhere() {
    for layout in [
        CanvasLayout::FromSeat {
            eye: [1.0; 3],
            target: [1.0; 3],
            fov_deg: 50.0,
        },
        CanvasLayout::FromSeat {
            eye: [f32::NAN, 0.0, 0.0],
            target: [0.0; 3],
            fov_deg: 50.0,
        },
    ] {
        let m = throw_matrix(&layout, 16.0 / 9.0).unwrap();
        assert_eq!(m, NOTHING);
        assert_eq!(thrown(&m, [0.0, 0.0, -1.0]), None);
    }
    // Numbers out of bounds are brought in, never a panic.
    for fov in [f32::NAN, -5.0, 0.0, 400.0, f32::INFINITY] {
        let l = CanvasLayout::FromSeat {
            eye: [0.0, 0.0, 5.0],
            target: [0.0; 3],
            fov_deg: fov,
        };
        let m = throw_matrix(&l, f32::NAN).unwrap();
        assert!(m.iter().flatten().all(|v| v.is_finite()), "{fov}");
    }
    for width in [f32::NAN, -1.0, 0.0] {
        let l = CanvasLayout::Across {
            eye: [0.0, 0.0, 5.0],
            target: [0.0; 3],
            width,
        };
        let m = throw_matrix(&l, 0.0).unwrap();
        assert!(m.iter().flatten().all(|v| v.is_finite()), "{width}");
    }
}

#[test]
fn a_models_uvs_wrap_and_nan_is_nought() {
    assert_eq!(wrap(0.25), 0.25);
    assert_eq!(wrap(1.25), 0.25);
    assert_eq!(wrap(-0.25), 0.75);
    assert_eq!(wrap(f32::NAN), 0.0);
    assert_eq!(wrap(f32::INFINITY), 0.0);
    assert!(wrap(-1e-9) < 1.0);
}

// The contract's model screen (agent B builds on it): written and read back,
// its defaults unwritten, its pieces none until read.
#[test]
fn a_model_screen_is_a_reference_written_both_ways_with_no_pieces_until_read() {
    use crate::stage3d::{LengthUnit, LoadedModels, SurfaceShape, UpAxis, geometry};
    let shape = SurfaceShape::Model {
        path: "set/wall.glb".into(),
        object: Some("Flat 3".into()),
        units: LengthUnit::Centimetres,
        up: UpAxis::Z,
        bounds: [[-1.0, -0.5, 0.0], [1.0, 0.5, 0.1]],
        triangles: 12,
    };
    let text = serde_json::to_string(&shape).unwrap();
    assert_eq!(serde_json::from_str::<SurfaceShape>(&text).unwrap(), shape);
    let bare: SurfaceShape = serde_json::from_str(r#"{"Model": {"path": "a.obj"}}"#).unwrap();
    let again = serde_json::to_value(&bare).unwrap();
    assert_eq!(again, serde_json::json!({"Model": {"path": "a.obj"}}));
    // A later unit is read leniently, never refusing the shape.
    let later: SurfaceShape =
        serde_json::from_str(r#"{"Model": {"path": "a.obj", "units": "Cubits"}}"#).unwrap();
    assert!(matches!(
        later,
        SurfaceShape::Model {
            units: LengthUnit::Metres,
            ..
        }
    ));
    assert!(geometry::surface_mesh(&shape, LoadedModels::none()).is_empty());
    assert_eq!(LoadedModels::none().key(), 0);
}
