use super::*;
use crate::stage3d::{Feed, ScreenKind, Stage3d, Surface, SurfaceId, WHOLE};

const HD: f32 = 16.0 / 9.0;

fn close(a: [f32; 3], b: [f32; 3], tol: f32) -> bool {
    (0..3).all(|i| (a[i] - b[i]).abs() <= tol)
}

fn projector(position: [f32; 3]) -> Projector {
    let mut p = Projector::new(ProjectorId(1), "P".into());
    p.placement.position = position;
    p
}

fn flat(w: f32, h: f32, placement: Placement) -> Surface {
    Surface {
        id: SurfaceId(5),
        name: "Screen".into(),
        visible: true,
        placement,
        shape: SurfaceShape::Flat {
            width: w,
            height: h,
        },
        feed: Feed::None,
        gain: 1.0,
        rear: false,
        kind: None,
        extra: Default::default(),
    }
}

/// The scene of just these screens (what a footprint is found on).
fn scene_of(surfaces: Vec<Surface>) -> Scene {
    let stage = Stage3d {
        surfaces,
        ..Stage3d::default()
    };
    stage.scene(&Show::default(), None, crate::stage3d::LoadedModels::none())
}

fn all(_: usize, _: &Part) -> bool {
    true
}

#[test]
fn the_lens_looks_down_its_own_minus_z_with_up_its_pictures_top() {
    let mut p = projector([1.0, 2.0, 3.0]);
    assert!(close(p.axis(), [0.0, 0.0, -1.0], 1e-6));
    assert!(close(p.up(), [0.0, 1.0, 0.0], 1e-6));
    assert!(close(p.right(), [1.0, 0.0, 0.0], 1e-6));
    // Positive pitch tips the lens up; positive yaw turns it to the left
    // (+Z towards +X, so -Z towards -X).
    p.placement.pitch = 30.0;
    assert!(p.axis()[1] > 0.49 && p.axis()[1] < 0.51);
    p.placement.pitch = 0.0;
    p.placement.yaw = 90.0;
    assert!(close(p.axis(), [-1.0, 0.0, 0.0], 1e-6));
    // A point straight ahead is in the middle of the picture, at its depth.
    let p = projector([0.0; 3]);
    let ([u, v], depth) = p.in_picture([0.0, 0.0, -7.0], HD).unwrap();
    assert!((u - 0.5).abs() < 1e-6 && (v - 0.5).abs() < 1e-6 && (depth - 7.0).abs() < 1e-5);
    assert!(p.in_picture([0.0, 0.0, 7.0], HD).is_none(), "behind");
}

#[test]
fn the_throw_ratio_is_distance_over_width() {
    let mut p = projector([0.0; 3]);
    p.lens.throw = 2.0;
    let (w, h) = p.picture_at(10.0, HD);
    assert!((w - 5.0).abs() < 1e-5 && (h - 2.8125).abs() < 1e-5);
    assert!((p.distance_for(5.0) - 10.0).abs() < 1e-5);
    // A ray through the picture's right edge, 10 m out, is 2.5 m across.
    let r = p.ray(1.0, 0.5, HD);
    let t = 10.0 / -r.dir[2];
    assert!((r.dir[0] * t - 2.5).abs() < 1e-4);
    // Silly numbers are kept within bounds; a range written backwards is put
    // right before it is used.
    p.lens.throw = f32::NAN;
    assert_eq!(p.lens.throw(), DEFAULT_THROW);
    p.lens.throw = 0.0;
    assert_eq!(p.lens.throw(), MIN_THROW);
    p.lens.zoom = Some([4.0, 2.0]);
    assert_eq!(p.lens.zoom(), Some((2.0, 4.0)));
    assert_eq!(p.lens.nearest(9.0), 4.0);
    assert!(p.lens.reaches(3.0) && !p.lens.reaches(1.0));
    p.lens.zoom = Some([f32::NAN, 2.0]);
    assert_eq!(p.lens.zoom(), None);
    p.lumens = -5.0;
    assert_eq!(p.lumens(), 0.0);
    p.lumens = f32::INFINITY;
    assert_eq!(p.lumens(), DEFAULT_LUMENS);
    p.lens.shift = [9.0, f32::NAN];
    assert_eq!(p.lens.shift(), [MAX_SHIFT, 0.0]);
}

#[test]
fn half_a_picture_of_shift_up_puts_its_bottom_edge_on_the_axis() {
    let mut p = projector([0.0; 3]);
    p.lens.shift = [0.0, 0.5];
    let f = p.frustum(HD);
    assert!(f.bottom.abs() < 1e-6);
    let bottom_middle = p.ray(0.5, 1.0, HD);
    assert!(close(bottom_middle.dir, [0.0, 0.0, -1.0], 1e-6));
    let ([u, v], _) = p.in_picture([0.0, 0.0, -4.0], HD).unwrap();
    assert!((u - 0.5).abs() < 1e-5 && (v - 1.0).abs() < 1e-5);
    // A quarter to the right: the axis a quarter of the way in from the left.
    p.lens.shift = [0.25, 0.0];
    let ([u, v], _) = p.in_picture([0.0, 0.0, -4.0], HD).unwrap();
    assert!((u - 0.25).abs() < 1e-5 && (v - 0.5).abs() < 1e-5);
}

#[test]
fn the_look_through_camera_sees_the_lenss_picture_corner_for_corner() {
    let mut p = projector([2.0, 5.0, 14.0]);
    p.lens.throw = 1.8;
    p.lens.shift = [0.1, 0.3];
    p.placement.yaw = 8.0;
    p.placement.pitch = -12.0;
    p.placement.roll = 3.0;
    let size = (1920, 1080);
    let cam = p.camera(HD);
    for (u, v) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0), (0.3, 0.7)] {
        let r = p.ray(u, v, HD);
        let at = [
            r.origin[0] + r.dir[0] * 9.0,
            r.origin[1] + r.dir[1] * 9.0,
            r.origin[2] + r.dir[2] * 9.0,
        ];
        let px = cam.project(at, size).unwrap();
        assert!(
            (px[0] - u * 1920.0).abs() < 0.5 && (px[1] - v * 1080.0).abs() < 0.5,
            "({u}, {v}) -> {px:?}"
        );
    }
}

#[test]
fn fit_to_a_flat_screen_lands_the_pictures_corners_on_its_corners() {
    let placements = [
        Placement {
            position: [0.0, 3.0, -5.0],
            ..Placement::default()
        },
        Placement {
            position: [4.0, 6.0, -8.0],
            yaw: 30.0,
            pitch: 10.0,
            roll: 0.0,
        },
        Placement {
            position: [-3.0, 2.0, 1.0],
            yaw: -50.0,
            pitch: -5.0,
            roll: 4.0,
        },
    ];
    for (k, place) in placements.into_iter().enumerate() {
        for rear in [false, true] {
            let mut s = flat(6.0, 3.375, place);
            s.rear = rear;
            // (A touch bigger to be found on: a ray down the exact edge may
            // pass either side of it.)
            let scene = scene_of(vec![flat(6.01, 3.385, place)]);
            let mut p = projector([0.0; 3]);
            p.lens.throw = 1.5;
            p.lens.shift = [0.05, 0.2];
            p.placement = p.fit_to(&s, HD).unwrap();
            let fp = p.footprint(&scene, &all, HD, 4);
            let m = s.placement.matrix();
            // Seen from the projector's side, its top-left corner.
            let x = if rear { 3.0 } else { -3.0 };
            let want = [
                geometry::point(&m, [x, 1.6875, 0.0]),
                geometry::point(&m, [-x, 1.6875, 0.0]),
                geometry::point(&m, [-x, -1.6875, 0.0]),
                geometry::point(&m, [x, -1.6875, 0.0]),
            ];
            for (i, w) in want.iter().enumerate() {
                let got = fp.corners[i].unwrap_or_else(|| panic!("{k} {rear}: corner {i}"));
                assert!(close(got, *w, 0.01), "{k} {rear}: corner {i} {got:?} {w:?}");
            }
            // Square on and 9 m away (6 m × 1.5).
            let d = p.to_lens(geometry::point(&m, [0.0; 3]));
            assert!((-d[2] - 9.0).abs() < 1e-3, "{k} {rear}: {d:?}");
            let on = p.on_flat(&s, HD).unwrap();
            assert!(on.fills > 0.999, "{}", on.fills);
            assert!(on.spill.iter().all(|v| *v < 1e-3), "{:?}", on.spill);
        }
    }
}

#[test]
fn a_screen_of_another_shape_is_filled_without_spilling() {
    // A 4:3 screen: the 16:9 picture fills its width; a tall one, its height.
    let s = flat(4.0, 3.0, Placement::default());
    let mut p = projector([0.0; 3]);
    p.placement = p.fit_to(&s, HD).unwrap();
    let on = p.on_flat(&s, HD).unwrap();
    assert!((on.size.0 - 4.0).abs() < 1e-3 && (on.size.1 - 2.25).abs() < 1e-3);
    assert!((on.fills - 0.75).abs() < 1e-3);
    let tall = flat(2.0, 3.0, Placement::default());
    p.placement = p.fit_to(&tall, HD).unwrap();
    let on = p.on_flat(&tall, HD).unwrap();
    assert!((on.size.0 - 2.0).abs() < 1e-3, "{:?}", on.size);
    // A curved wall: the projector on its axis, in front.
    let curve = Surface {
        shape: SurfaceShape::Curved {
            width: 12.0,
            radius: 8.0,
            height: 3.4,
            convex: false,
        },
        ..flat(1.0, 1.0, Placement::default())
    };
    let placed = p.fit_to(&curve, HD).unwrap();
    assert!(placed.position[0].abs() < 1e-3 && placed.position[2] > 5.0);
    let unknown = Surface {
        shape: SurfaceShape::Unknown(serde_json::json!({"Dome": {}})),
        ..flat(1.0, 1.0, Placement::default())
    };
    assert!(p.fit_to(&unknown, HD).is_none());
}

#[test]
fn spill_and_fill_on_a_flat_screen_are_measured() {
    // Square on, 12 m back with a throw of 1.5: a picture 8 m by 4.5 m on a
    // 4 m by 2.25 m screen spills 2 m left and right, 1.125 m top and bottom.
    let s = flat(4.0, 2.25, Placement::default());
    let p = projector([0.0, 0.0, 12.0]);
    let on = p.on_flat(&s, HD).unwrap();
    assert!((on.fills - 1.0).abs() < 1e-4);
    for (got, want) in on.spill.iter().zip([2.0, 2.0, 1.125, 1.125]) {
        assert!((got - want).abs() < 1e-3, "{:?}", on.spill);
    }
    // 3 m back: 2 m by 1.125 m, a quarter of the screen, no spill.
    let p = projector([0.0, 0.0, 3.0]);
    let on = p.on_flat(&s, HD).unwrap();
    assert!((on.fills - 0.25).abs() < 1e-3, "{}", on.fills);
    assert!(on.spill.iter().all(|v| *v == 0.0));
    // Moved 1.5 m right: a quarter of it (0.5 m) over the right edge.
    let p = projector([1.5, 0.0, 3.0]);
    let on = p.on_flat(&s, HD).unwrap();
    assert!((on.spill[1] - 0.5).abs() < 1e-3, "{:?}", on.spill);
    assert!((on.fills - 0.1875).abs() < 1e-3, "{}", on.fills);
    // Turned away: its picture never reaches the screen's plane.
    let mut away = projector([0.0, 0.0, 3.0]);
    away.placement.yaw = 180.0;
    assert!(away.on_flat(&s, HD).is_none());
}

#[test]
fn pointing_at_a_spot_puts_the_pictures_middle_there_even_when_shifted() {
    for shift in [[0.0, 0.0], [0.0, 0.5], [0.3, -0.4]] {
        let mut p = projector([3.0, 8.0, 15.0]);
        p.lens.shift = shift;
        p.placement.roll = 2.0;
        let target = [-1.0, 2.5, -6.0];
        assert!(p.aim_at(target, HD));
        let r = p.ray(0.5, 0.5, HD);
        let to = geometry::normalize(geometry::sub(target, r.origin));
        assert!(close(r.dir, to, 1e-4), "{shift:?}: {:?} {to:?}", r.dir);
        assert_eq!(p.placement.roll, 2.0, "the roll is kept");
    }
    let mut p = projector([1.0; 3]);
    assert!(!p.aim_at([1.0; 3], HD), "not at itself");
}

#[test]
fn which_lens_from_here() {
    // 12 m from a 4 m wide 16:9 screen: a throw of 3, a long zoom.
    let s = flat(4.0, 2.25, Placement::default());
    let p = projector([0.0, 0.0, 12.0]);
    let t = p.throw_for(&s, HD).unwrap();
    assert!((t - 3.0).abs() < 1e-4, "{t}");
    assert_eq!(LensPreset::for_throw(t), Some(LensPreset::LongZoom));
    assert_eq!(LensPreset::for_throw(0.26), Some(LensPreset::UltraShort));
    assert_eq!(LensPreset::for_throw(1.0), None, "between the usual ones");
    assert_eq!(LensPreset::for_throw(f32::NAN), None);
    // A preset set to a throw it can reach keeps it; a fixed lens is itself.
    let lens = LensPreset::LongZoom.lens(Some(t));
    assert_eq!((lens.throw, lens.zoom), (3.0, Some([2.0, 4.0])));
    assert_eq!(LensPreset::of(&lens), Some(LensPreset::LongZoom));
    let fixed = LensPreset::Short.lens(Some(3.0));
    assert_eq!((fixed.throw, fixed.zoom), (0.5, None));
    assert_eq!(LensPreset::of(&fixed), Some(LensPreset::Short));
    assert_eq!(LensPreset::of(&Lens::default()), None);
}

#[test]
fn a_pixel_is_the_picture_width_over_its_pixels() {
    // A picture 6 m wide over 1920 pixels: 3.125 mm a pixel.
    let mut p = projector([0.0, 0.0, 9.0]);
    p.lens.throw = 1.5;
    let px = p
        .pixel_size_at([0.0; 3], Some([0.0, 0.0, 1.0]), (1920, 1080), HD)
        .unwrap();
    assert!((px - 0.003125).abs() < 1e-6, "{px}");
    assert_eq!(p.pixel_size_at([0.0; 3], None, (1920, 1080), HD), Some(px));
    // On a wall turned 60°, a pixel covers twice the area: √2 the side.
    let n = [60f32.to_radians().sin(), 0.0, 60f32.to_radians().cos()];
    let slant = p
        .pixel_size_at([0.0; 3], Some(n), (1920, 1080), HD)
        .unwrap();
    assert!((slant / px - 2f32.sqrt()).abs() < 1e-3, "{}", slant / px);
    assert!(
        p.pixel_size_at([0.0, 0.0, 20.0], None, (1920, 1080), HD)
            .is_none()
    );
    // Its pixels: the display's where known, else its own, else 1920 × 1080.
    let mut q = projector([0.0; 3]);
    assert_eq!(q.pixels(None), DEFAULT_PIXELS);
    q.resolution = Some((1920, 1200));
    assert_eq!(q.pixels(None), (1920, 1200));
    assert_eq!(q.pixels(Some((3840, 2160))), (3840, 2160));
    q.resolution = Some((0, 5));
    assert_eq!(q.pixels(None), DEFAULT_PIXELS);
    assert!((q.aspect((1920, 1200)) - 1.6).abs() < 1e-6);
    q.lens.aspect = Some(2.39);
    assert_eq!(q.aspect((1920, 1080)), 2.39);
}

#[test]
fn the_cone_goes_to_where_the_picture_lands_or_out_into_the_room() {
    let s = flat(6.0, 3.375, Placement::default());
    let scene = scene_of(vec![flat(6.01, 3.385, Placement::default())]);
    let mut p = projector([0.0; 3]);
    p.placement = p.fit_to(&s, HD).unwrap();
    let fp = p.footprint(&scene, &all, HD, 8);
    assert_eq!(fp.outline.len(), 1, "one piece all the way round");
    assert_eq!(fp.outline[0].len(), 33);
    assert!(
        fp.outline[0].iter().all(|q| q[2].abs() < 1e-3),
        "on the screen"
    );
    let cone = p.cone(&fp, HD, 20.0);
    assert_eq!(cone.len(), 4, "four edges, the outline is the far end");
    // Turned away from everything: no outline, a cone 20 m long.
    p.placement.yaw += 180.0;
    let fp = p.footprint(&scene, &all, HD, 8);
    assert!(fp.outline.is_empty() && fp.corners.iter().all(Option::is_none));
    let cone = p.cone(&fp, HD, 20.0);
    assert_eq!(cone.len(), 8);
    for [a, b] in &cone[..4] {
        let d = geometry::sub(*b, *a);
        assert!((geometry::dot(d, d).sqrt() - 20.0).abs() < 1e-3);
    }
}

#[test]
fn projectors_are_written_only_with_what_isnt_their_default() {
    let mut show = Show::default();
    let display = show.outputs[0].id;
    let id = show.add_projector();
    let json = serde_json::to_string(&show.stage3d).unwrap();
    for absent in [
        "visible",
        "lens",
        "lumens",
        "display",
        "resolution",
        "model",
        "gain",
        "rear",
        "mapped",
        "fine",
        "line_up",
        "extra",
    ] {
        assert!(!json.contains(absent), "{absent} in {json}");
    }
    assert!(json.contains("\"name\":\"Projector 1\""), "{json}");
    let p = show.projector_mut(id).unwrap();
    p.lens.throw = 2.5;
    p.lens.zoom = Some([2.0, 4.0]);
    p.lumens = 12_000.0;
    p.display = Some(display);
    let json = serde_json::to_string(&show).unwrap();
    let back: Show = serde_json::from_str(&json).unwrap();
    assert_eq!(back.stage3d.projectors, show.stage3d.projectors);
    let stage = serde_json::to_string(&back.stage3d).unwrap();
    assert!(
        !stage.contains("shift") && !stage.contains("gamma"),
        "{stage}"
    );
    // Ids are the show's.
    assert!(id.0 > display.0);
    assert_eq!(show.add_projector(), ProjectorId(id.0 + 1));
    assert_eq!(show.stage3d.projectors[1].name, "Projector 2");
}

/// A stage as 0.25 writes it (fields in its order, no projectors).
const STAGE_025: &str = r#"{"venue":{"sample":"BlackBox"},"surfaces":[{"id":4,"name":"Screen 1","placement":{"position":[0.0,1.125,0.0]},"shape":{"Flat":{"width":4.0,"height":2.25}},"feed":{"Display":{"output":1}}},{"id":5,"name":"Wall","visible":false,"shape":{"Curved":{"width":12.0,"radius":8.0,"height":3.4}}}],"viewpoints":[{"name":"Desk","eye":[0.0,2.0,15.0],"target":[0.0,2.0,0.0]}],"units":"Feet"}"#;

#[test]
fn a_025_stage_is_written_back_byte_for_byte() {
    let stage: Stage3d = serde_json::from_str(STAGE_025).unwrap();
    assert!(stage.projectors.is_empty());
    assert_eq!(stage.surfaces[0].gain, 1.0);
    assert!(!stage.surfaces[1].rear);
    assert_eq!(serde_json::to_string(&stage).unwrap(), STAGE_025);
}

#[test]
fn a_later_newqs_projector_keeps_what_this_one_doesnt_know() {
    let mut show = Show::default();
    let id = show.add_projector();
    let mut json: serde_json::Value = serde_json::to_value(&show).unwrap();
    let p = &mut json["stage3d"]["projectors"][0];
    p["mapped"] = true.into();
    p["line_up"] = serde_json::json!({
        "points": [{ "at": [1.0, 2.0, 3.0], "pixel": [4.0, 5.0], "weight": 2.0 }],
        "pixels": [1920, 1080],
        "solved": { "rung": "Distortion", "rms_px": 0.4, "residuals": [0.1] },
        "drafts": 3
    });
    p["holo"] = serde_json::json!({ "beams": 2 });
    p["lens"] = serde_json::json!({ "throw": 2.0, "distortion": [0.1, 0.0] });
    // A second one written with almost nothing: every field has a default.
    json["stage3d"]["projectors"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({ "hologram": 1 }));
    let text = serde_json::to_string(&json).unwrap();
    let dir = std::env::temp_dir().join(format!("newq-projectors-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("later.newq");
    std::fs::write(&path, &text).unwrap();
    let back = Show::load(&path).expect("a later NewQ's projectors load");
    let ps = &back.stage3d.projectors;
    assert_eq!(ps.len(), 2);
    assert_eq!(ps[0].id, id);
    assert_eq!(ps[0].lens.throw, 2.0);
    // The bare one got an id of its own and a default lens.
    assert_ne!(ps[1].id, ProjectorId(0));
    assert_ne!(ps[1].id, id);
    assert!(back.next_id > ps[1].id.0);
    assert_eq!(ps[1].lumens, DEFAULT_LUMENS);
    // This NewQ reads the mapping fields it knows, and a later rung as one
    // it doesn't.
    assert!(ps[0].mapped);
    let line_up = ps[0].line_up.as_ref().expect("its line-up is read");
    assert_eq!(line_up.points[0].at, [1.0, 2.0, 3.0]);
    assert_eq!(line_up.points[0].pixel, [4.0, 5.0]);
    assert!(line_up.points[0].on);
    assert_eq!(line_up.pixels, (1920, 1080));
    let solved = line_up.solved.as_ref().unwrap();
    assert!(
        matches!(&solved.rung, crate::stage3d::projector::Rung::Unknown(v) if v == "Distortion"),
        "{:?}",
        solved.rung
    );
    assert_eq!(solved.rms_px, 0.4);
    // Saved again, the later fields are written as they were.
    back.save(&path).unwrap();
    let again: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let p = &again["stage3d"]["projectors"][0];
    assert_eq!(p["mapped"], true);
    assert_eq!(p["line_up"]["points"][0]["weight"], 2.0);
    assert_eq!(p["line_up"]["drafts"], 3);
    assert_eq!(p["line_up"]["solved"]["residuals"][0], 0.1);
    assert_eq!(p["holo"]["beams"], 2);
    assert_eq!(p["lens"]["distortion"][0], 0.1);
    assert_eq!(again["stage3d"]["projectors"][1]["hologram"], 1);
    // A later rung is written back as it was, not as "Unknown".
    assert_eq!(p["line_up"]["solved"]["rung"], "Distortion");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_later_newqs_fine_tune_and_line_up_of_a_new_shape_are_kept_as_written() {
    let mut show = Show::default();
    show.add_projector();
    let mut json: serde_json::Value = serde_json::to_value(&show).unwrap();
    let p = &mut json["stage3d"]["projectors"][0];
    // Shapes this NewQ can't read: a fine-tune as a list of patches, a
    // line-up as words.
    let fine = serde_json::json!({ "patches": [[0.1, 0.2], [0.3, 0.4]], "kind": "bezier" });
    let line_up = serde_json::json!("from-camera-calibration-v9");
    p["fine"] = fine.clone();
    p["line_up"] = line_up.clone();
    p["mapped"] = true.into();
    let text = serde_json::to_string(&json).unwrap();
    let back: Show = serde_json::from_str(&text).expect("it loads");
    let q = &back.stage3d.projectors[0];
    // Here they are nothing: no fine-tune, no line-up.
    assert!(q.fine.is_none() && q.line_up.is_none());
    assert!(q.mapped);
    // Written back unchanged.
    let again: serde_json::Value = serde_json::to_value(&back).unwrap();
    let p = &again["stage3d"]["projectors"][0];
    assert_eq!(p["fine"], fine);
    assert_eq!(p["line_up"], line_up);
    assert_eq!(
        serde_json::to_string(&again["stage3d"]["projectors"][0]).unwrap(),
        serde_json::to_string(&json["stage3d"]["projectors"][0]).unwrap(),
        "the projector round-trips as it was written"
    );
    // A line-up whose answer or "before" is of a later shape is kept whole,
    // and a later kind of `mapped` is kept too (and is not mapped here).
    let mut later = json.clone();
    let lp = &mut later["stage3d"]["projectors"][0];
    let deep = serde_json::json!({
        "points": [{ "at": [1.0, 2.0, 3.0], "pixel": [4.0, 5.0] }],
        "solved": { "rung": "Pose", "rms_px": { "per_point": [0.1] } },
        "before": { "placement": "as found by the camera" }
    });
    lp["line_up"] = deep.clone();
    lp["mapped"] = serde_json::json!({ "mode": "auto" });
    let back: Show = serde_json::from_str(&serde_json::to_string(&later).unwrap()).unwrap();
    let q = &back.stage3d.projectors[0];
    assert!(q.line_up.is_none() && !q.mapped);
    let again = serde_json::to_value(&back).unwrap();
    assert_eq!(again["stage3d"]["projectors"][0]["line_up"], deep);
    assert_eq!(
        again["stage3d"]["projectors"][0]["mapped"],
        serde_json::json!({ "mode": "auto" })
    );
    // A fine-tune made here replaces the kept one (one key, this NewQ's).
    let mut edited = back.clone();
    edited.stage3d.projectors[0].fine = Some(crate::mesh::Mesh::grid(3, 3));
    let text = serde_json::to_string(&edited).unwrap();
    assert_eq!(text.matches("\"fine\"").count(), 1, "{text}");
    let read: Show = serde_json::from_str(&text).unwrap();
    assert_eq!(
        read.stage3d.projectors[0].fine,
        Some(crate::mesh::Mesh::grid(3, 3))
    );
}

#[test]
fn a_display_is_one_projector_at_most_and_never_a_sub_display() {
    let mut show = Show::default();
    let d = show.outputs[0].id;
    let a = show.add_projector();
    let b = show.add_projector();
    show.projector_mut(a).unwrap().display = Some(d);
    assert!(show.projector_display_refused(d, a).is_none());
    assert!(show.projector_display_refused(d, b).is_some());
    // A hand-edited file giving it to both: the second lets it go.
    show.projector_mut(b).unwrap().display = Some(d);
    show.sanitize_stage();
    assert_eq!(show.projector(a).unwrap().display, Some(d));
    assert_eq!(show.projector(b).unwrap().display, None);
    // A display that shows the stage can't be one.
    show.outputs[0].source = Some(crate::stage3d::StageSource::default());
    assert!(show.projector_display_refused(d, a).is_some());
    show.sanitize_stage();
    assert_eq!(show.projector(a).unwrap().display, None);
    show.outputs[0].source = None;
    // A display removed leaves its projector with none.
    let e = show.add_display();
    show.projector_mut(a).unwrap().display = Some(e);
    show.remove_output(e);
    assert_eq!(show.projector(a).unwrap().display, None);
}

#[test]
fn projectors_bodies_come_after_the_screens_and_stay_behind_the_lens() {
    let mut show = Show::default();
    let s = show.add_surface(None);
    show.stage3d.surface_mut(s).unwrap().feed = Feed::Display {
        output: show.outputs[0].id,
        region: WHOLE,
    };
    let a = show.add_projector();
    let b = show.add_projector();
    show.projector_mut(b).unwrap().placement.position = [4.0, 2.0, 10.0];
    let scene = show
        .stage3d
        .scene(&show, None, crate::stage3d::LoadedModels::none());
    assert_eq!(scene.parts.len(), 3);
    assert_eq!(show.stage3d.projectors_from(&scene), 1);
    assert_eq!(show.stage3d.part_surface(&scene, 0), Some(s));
    assert_eq!(show.stage3d.part_surface(&scene, 1), None);
    assert_eq!(show.stage3d.part_projector(&scene, 1), Some(a));
    assert_eq!(show.stage3d.part_projector(&scene, 2), Some(b));
    assert_eq!(show.stage3d.part_projector(&scene, 0), None);
    assert!(scene.parts[1].lit);
    // Its box is behind the lens: looking through it never sees inside.
    let body = crate::stage3d::projector_body();
    assert!(body.positions.iter().all(|p| p[2] >= 0.03));
    // A hidden one isn't drawn.
    show.projector_mut(a).unwrap().visible = false;
    let scene = show
        .stage3d
        .scene(&show, None, crate::stage3d::LoadedModels::none());
    assert_eq!(scene.parts.len(), 2);
    assert_eq!(show.stage3d.part_projector(&scene, 1), Some(b));
}

/// The mapping fields (mapping plan, round 1): left out at their defaults, so
/// a show that doesn't map is written as 0.27.2 wrote it; written and read
/// back when set; one a later NewQ wrote in a way this one can't read is
/// left out rather than stopping the show from loading.
#[test]
fn a_projectors_mapping_fields_are_written_only_when_set_and_read_leniently() {
    use crate::stage3d::projector::{Before, LinePoint, LineUp, Rung, Solved};
    let mut show = Show::default();
    let display = show.outputs[0].id;
    let id = show.add_projector();
    let plain = serde_json::to_value(&show.stage3d.projectors[0]).unwrap();
    for absent in ["mapped", "fine", "line_up"] {
        assert!(plain.get(absent).is_none(), "{absent} in {plain}");
    }
    assert!(show.mapped_projector(display).is_none());
    // Set, they go round.
    let p = show.projector_mut(id).unwrap();
    p.display = Some(display);
    p.mapped = true;
    p.fine = Some(crate::mesh::Mesh::grid(3, 3));
    p.line_up = Some(LineUp {
        points: vec![
            LinePoint {
                at: [0.5, 1.0, 0.0],
                surface: Some(crate::stage3d::SurfaceId(4)),
                pixel: [10.0, 20.5],
                on: true,
                extra: Default::default(),
            },
            LinePoint {
                at: [3.0, 0.0, -2.0],
                surface: None,
                pixel: [1900.0, 1000.0],
                on: false,
                extra: Default::default(),
            },
        ],
        pixels: (1920, 1080),
        solved: Some(Solved {
            rung: Rung::Throw,
            rms_px: 0.7,
            max_px: 1.5,
            pixels: (1920, 1080),
            points_key: 42,
            places_key: 0,
            from_camera: 0,
            extra: Default::default(),
        }),
        before: Some(Before::default()),
        extra: Default::default(),
    });
    let json = serde_json::to_string(&show).unwrap();
    let back: Show = serde_json::from_str(&json).unwrap();
    assert_eq!(back.stage3d.projectors, show.stage3d.projectors);
    assert_eq!(back.mapped_projector(display).map(|p| p.id), Some(id));
    // A point that is on, and one with no screen, write neither.
    let v = serde_json::to_value(&back.stage3d.projectors[0]).unwrap();
    let first = &v["line_up"]["points"][0];
    assert!(first.get("on").is_none(), "{first}");
    assert_eq!(v["line_up"]["points"][1]["on"], false);
    assert!(v["line_up"]["points"][1].get("surface").is_none());
    // An empty line-up writes nothing but itself.
    assert_eq!(
        serde_json::to_value(LineUp::default()).unwrap(),
        serde_json::json!({})
    );
    // Fields this NewQ can't read: the show loads, they are left out.
    let mut odd = serde_json::to_value(&show).unwrap();
    let p = &mut odd["stage3d"]["projectors"][0];
    p["mapped"] = "sometimes".into();
    p["fine"] = serde_json::json!({ "spline": "nurbs" });
    p["line_up"] = serde_json::json!([1, 2, 3]);
    let back: Show = serde_json::from_value(odd).expect("still loads");
    let p = &back.stage3d.projectors[0];
    assert!(!p.mapped && p.fine.is_none() && p.line_up.is_none());
}

/// A canvas is worked out: a whole display with no monitor that a screen
/// shows, and never a mapped projector's own display.
#[test]
fn a_canvas_is_a_display_with_no_monitor_that_a_screen_shows() {
    let mut show = Show::default();
    let canvas = show.add_display();
    assert!(!show.is_canvas(canvas), "no screen shows it yet");
    show.add_surface(None);
    show.stage3d.surfaces[0].feed = crate::stage3d::Feed::whole_picture(&show, canvas);
    assert!(show.is_canvas(canvas));
    // With a monitor it is a display (an LED wall's), not a canvas.
    show.outputs[1].monitor = Some(crate::show::DisplayRef {
        name: "LED".into(),
        index: 1,
        hardware: None,
    });
    assert!(!show.is_canvas(canvas));
    show.outputs[1].monitor = None;
    // A mapped projector's display is never one, whatever feeds what.
    let id = show.add_projector();
    let p = show.projector_mut(id).unwrap();
    p.display = Some(canvas);
    p.mapped = true;
    assert!(!show.is_canvas(canvas));
    assert!(!show.is_canvas(crate::show::OutputId(9999)));
    assert!(!show.movable(show.stage3d.surfaces[0].id));
}

// ----- Mapping's rules (mapping plan 4.1, 4.3 and 8) -------------------------

/// A show with `screens` flat screens side by side 6 m apart, each showing
/// a display of its own with no monitor, and one projector standing back far
/// enough to take them all in, its display `Proj`.
fn mapped_room(screens: usize) -> (Show, ProjectorId, OutputId, Vec<SurfaceId>, Vec<OutputId>) {
    let mut show = Show::default();
    let proj = show.outputs[0].id;
    let mut ids = Vec::new();
    let mut canvases = Vec::new();
    for i in 0..screens {
        let c = show.add_canvas();
        let s = show.add_surface(None);
        let x = (i as f32 - (screens as f32 - 1.0) / 2.0) * 6.0;
        let sf = show.stage3d.surface_mut(s).unwrap();
        sf.placement.position = [x, 2.0, 0.0];
        sf.feed = Feed::Display {
            output: c,
            region: WHOLE,
        };
        ids.push(s);
        canvases.push(c);
    }
    let p = show.add_projector();
    let pr = show.projector_mut(p).unwrap();
    pr.placement.position = [0.0, 2.0, 40.0];
    pr.lens.throw = 0.8;
    pr.display = Some(proj);
    (show, p, proj, ids, canvases)
}

#[test]
fn a_screen_works_out_its_kind_where_things_stand_unless_one_is_chosen() {
    let (mut show, p, _, s, _) = mapped_room(1);
    let s = s[0];
    // A projector reaches it: projection, from the side `rear` says.
    assert_eq!(show.screen_kind(s), Some(ScreenKind::Front));
    show.stage3d.surface_mut(s).unwrap().rear = true;
    assert_eq!(show.screen_kind(s), Some(ScreenKind::Rear));
    show.stage3d.surface_mut(s).unwrap().rear = false;
    // Turned away, nothing reaches it: an LED wall.
    show.projector_mut(p).unwrap().placement.yaw = 180.0;
    assert_eq!(show.screen_kind(s), Some(ScreenKind::Led));
    // Chosen, it is what was chosen, wherever the projectors are.
    let sf = show.stage3d.surface_mut(s).unwrap();
    sf.choose_kind(Some(ScreenKind::Rear));
    assert!(sf.rear);
    assert_eq!(show.screen_kind(s), Some(ScreenKind::Rear));
    let sf = show.stage3d.surface_mut(s).unwrap();
    sf.choose_kind(Some(ScreenKind::Led));
    assert!(!sf.rear, "an LED wall is never rear");
    show.projector_mut(p).unwrap().placement.yaw = 0.0;
    assert_eq!(show.screen_kind(s), Some(ScreenKind::Led));
    // In the file: "Projection" or "Led"; worked out, nothing at all.
    let json = serde_json::to_value(show.stage3d.surface(s).unwrap()).unwrap();
    assert_eq!(json["kind"], "Led");
    let sf = show.stage3d.surface_mut(s).unwrap();
    sf.choose_kind(Some(ScreenKind::Front));
    let json = serde_json::to_value(&*sf).unwrap();
    assert_eq!(json["kind"], "Projection");
    assert!(json.get("rear").is_none());
    sf.choose_kind(None);
    let json = serde_json::to_value(&*sf).unwrap();
    assert!(json.get("kind").is_none(), "{json}");
}

#[test]
fn a_screen_a_cue_moves_into_a_beam_is_projection_though_its_home_is_out_of_it() {
    use crate::show::{CueKind, CueType, ScreenTarget};
    let (mut show, _, _, s, _) = mapped_room(1);
    let s = s[0];
    // Home far off to the side, out of the beam: LED.
    show.stage3d.surface_mut(s).unwrap().placement.position = [200.0, 2.0, 0.0];
    assert_eq!(show.screen_kind(s), Some(ScreenKind::Led));
    // A cue takes it into the beam: projection, judged from the show (never
    // per frame, so it doesn't flip as it travels).
    let mut c = show.make_cue(CueType::Screen, None, 0);
    if let CueKind::Screen(sc) = &mut c.kind {
        sc.screen = Some(s);
        sc.to = ScreenTarget {
            x: Some(0.0),
            ..ScreenTarget::default()
        };
    }
    show.cues.push(c);
    assert_eq!(show.screen_kind(s), Some(ScreenKind::Front));
    // A cue that keeps it out of the beam changes nothing.
    if let CueKind::Screen(sc) = &mut show.cues[0].kind {
        sc.to.x = Some(150.0);
    }
    assert_eq!(show.screen_kind(s), Some(ScreenKind::Led));
}

#[test]
fn nothing_mapping_adds_is_written_at_its_defaults_and_an_old_show_reads_the_same() {
    let (mut show, p, ..) = mapped_room(2);
    // A 0.27 show (no kind, no mapped, no fine-tune, no line-up) reads as
    // one with every new thing at its default.
    let text = serde_json::to_string(&show.stage3d).unwrap();
    for key in ["\"kind\"", "\"mapped\"", "\"fine\"", "\"line_up\""] {
        assert!(!text.contains(key), "{key} in {text}");
    }
    let back: Stage3d = serde_json::from_str(&text).unwrap();
    assert!(
        back.surfaces
            .iter()
            .all(|s| s.kind.is_none() && s.extra.is_empty())
    );
    assert!(
        back.projectors
            .iter()
            .all(|p| !p.mapped && p.fine.is_none())
    );
    assert!(back.extra.is_empty());
    assert_eq!(serde_json::to_string(&back).unwrap(), text);
    // Switched on and off again, it writes what it wrote before.
    show.projector_mut(p).unwrap().mapped = true;
    show.projector_mut(p).unwrap().mapped = false;
    assert_eq!(serde_json::to_string(&show.stage3d).unwrap(), text);
}

#[test]
fn a_mapped_projector_shows_at_most_four_canvases_in_the_order_of_the_screens() {
    let (mut show, p, _, screens, canvases) = mapped_room(5);
    let f = show.mapped_feeds(p);
    assert_eq!(f.screens, screens, "it reaches all five");
    assert_eq!(f.used, canvases[..4].to_vec());
    assert_eq!(f.left_out, vec![canvases[4]]);
    // An LED screen, or a hidden one, is no feed.
    show.stage3d
        .surface_mut(screens[0])
        .unwrap()
        .choose_kind(Some(ScreenKind::Led));
    show.stage3d.surface_mut(screens[1]).unwrap().visible = false;
    let f = show.mapped_feeds(p);
    assert_eq!(f.used, canvases[2..].to_vec());
    assert!(f.left_out.is_empty());
    // Two screens of one canvas count it once.
    show.stage3d.surface_mut(screens[3]).unwrap().feed = Feed::Display {
        output: canvases[2],
        region: WHOLE,
    };
    let f = show.mapped_feeds(p);
    assert_eq!(f.used, vec![canvases[2], canvases[4]]);
    assert_eq!(f.screens.len(), 3);
    // The file isn't changed by any of this.
    let before = serde_json::to_string(&show).unwrap();
    show.sanitize_stage();
    assert_eq!(serde_json::to_string(&show).unwrap(), before);
}

#[test]
fn a_mapped_projectors_display_is_on_no_screen_and_shows_no_stage() {
    let (mut show, p, proj, screens, canvases) = mapped_room(1);
    assert!(show.is_canvas(canvases[0]));
    assert!(show.mapped_refused(p).is_none());
    // A screen showing the projector's display: ticking is refused, naming it.
    show.stage3d.surface_mut(screens[0]).unwrap().feed = Feed::Display {
        output: proj,
        region: WHOLE,
    };
    assert_eq!(
        show.mapped_refused(p),
        Some(MappedRefused::OnAScreen(vec![screens[0]]))
    );
    // The way out: a new canvas for the screen.
    let c = show.new_canvas_for(screens[0]).unwrap();
    assert!(show.is_canvas(c));
    assert!(show.mapped_refused(p).is_none());
    show.projector_mut(p).unwrap().mapped = true;
    assert!(show.mapped_projector(proj).is_some());
    assert!(!show.is_canvas(proj));
    // It can't then be given a display a screen shows, nor show the stage.
    assert!(show.projector_display_refused(c, p).is_some());
    assert_eq!(
        show.stage_source_refused(proj),
        Some(crate::stage3d::MAPPED_SHOWS_NO_STAGE)
    );
    // A hand-written file that has a screen on it: the screen shows nothing.
    show.stage3d.surface_mut(screens[0]).unwrap().feed = Feed::Display {
        output: proj,
        region: WHOLE,
    };
    show.sanitize_stage();
    assert_eq!(show.stage3d.surface(screens[0]).unwrap().feed, Feed::None);
    assert!(show.projector(p).unwrap().mapped, "the tick is kept");
    // With no display it can't be mapped.
    show.projector_mut(p).unwrap().display = None;
    assert_eq!(show.mapped_refused(p), Some(MappedRefused::NoDisplay));
}

#[test]
fn a_fine_tune_or_line_up_points_change_no_scene_key() {
    let (mut show, p, ..) = mapped_room(1);
    let key = show.stage3d.shape_key();
    let pr = show.projector_mut(p).unwrap();
    pr.fine = Some(crate::mesh::Mesh::grid(3, 3));
    pr.line_up = Some(LineUp {
        pixels: (1920, 1080),
        ..Default::default()
    });
    assert_eq!(show.stage3d.shape_key(), key);
    show.projector_mut(p).unwrap().placement.position[0] = 1.0;
    assert_ne!(show.stage3d.shape_key(), key, "a move is in it");
}

/// A line-up is out of date once a screen (or the venue) its points are on
/// has been moved in the model; a cue's move, another projector's or a
/// screen it has no point on doesn't count, and one kept before this was
/// recorded never reads so.
#[test]
fn a_line_up_reads_as_out_of_date_once_its_screen_is_moved_in_the_model() {
    let mut show = Show::default();
    show.add_surface(None);
    show.add_surface(None);
    let (on, other) = (show.stage3d.surfaces[0].id, show.stage3d.surfaces[1].id);
    let point = |surface| LinePoint {
        at: [0.5, 0.5, 0.0],
        surface,
        pixel: [10.0, 20.0],
        on: true,
        extra: Default::default(),
    };
    let points = vec![point(Some(on)), point(None)];
    let key = places_key(&show.stage3d, &points);
    assert_ne!(key, 0);
    let mut lu = LineUp {
        points: points.clone(),
        pixels: (1920, 1080),
        ..Default::default()
    };
    lu.solved = Some(Solved {
        points_key: lu.points_key(),
        places_key: key,
        ..Default::default()
    });
    assert!(lu.is_current() && !lu.places_moved(&show.stage3d));
    // Written, read back: the same.
    let back: LineUp = serde_json::from_str(&serde_json::to_string(&lu).unwrap()).unwrap();
    assert!(!back.places_moved(&show.stage3d));

    // A screen it has no point on, moved: still current.
    show.stage3d.surface_mut(other).unwrap().placement.position[0] += 1.0;
    assert!(!lu.places_moved(&show.stage3d));
    // Its own screen moved, or the venue (a point is on the room): out of date.
    let mut moved = show.clone();
    moved.stage3d.surface_mut(on).unwrap().placement.yaw += 5.0;
    assert!(lu.places_moved(&moved.stage3d));
    let mut room = show.clone();
    room.stage3d.venue = Some(crate::stage3d::Venue::new("room.glb".into()));
    assert!(lu.places_moved(&room.stage3d), "a point is on the room");
    // Moved back: current again.
    let mut back_home = moved.clone();
    back_home.stage3d.surface_mut(on).unwrap().placement.yaw -= 5.0;
    assert!(!lu.places_moved(&back_home.stage3d));

    // Kept by an older NewQ (no key): never out of date, and none written.
    let mut old = lu.clone();
    old.solved.as_mut().unwrap().places_key = 0;
    assert!(!old.places_moved(&moved.stage3d));
    let v = serde_json::to_value(&old).unwrap();
    assert!(v["solved"].get("places_key").is_none(), "{v}");
}

/// The alignment camera (`Stage3d::camera`) and a line-up placed by the
/// camera (`Solved::from_camera`): an older file reads with neither, neither
/// is written at its default, both round-trip, a later NewQ's fields in
/// them are kept, an unreadable camera doesn't stop the show loading, and
/// the camera changes no part of the scene (`shape_key`).
#[test]
fn the_alignment_camera_and_a_camera_placement_are_kept_unwritten_at_default() {
    // An older stage and line-up: none, 0.
    let old: Stage3d = serde_json::from_str(r#"{"surfaces":[]}"#).unwrap();
    assert_eq!(old.camera, None);
    let s: Solved = serde_json::from_str(r#"{"rung":"Throw","rms_px":0.5}"#).unwrap();
    assert_eq!(s.from_camera, 0);
    // Not written at the default.
    let json = serde_json::to_string(&Stage3d::default()).unwrap();
    assert!(!json.contains("camera"), "{json}");
    let json = serde_json::to_string(&Solved::default()).unwrap();
    assert!(!json.contains("from_camera"), "{json}");
    let json = serde_json::to_string(&AlignCamera::default()).unwrap();
    assert_eq!(json, "{}");
    // Round trip.
    let cam = AlignCamera {
        points: vec![LinePoint::on_screen(
            SurfaceId(5),
            [1.0, 0.5, 0.0],
            [640.0, 300.0],
        )],
        pixels: (1280, 720),
        placement: Some(Placement {
            position: [0.5, 2.0, 9.0],
            yaw: 3.0,
            ..Placement::default()
        }),
        lens: Some(Lens {
            throw: 0.9,
            ..Lens::default()
        }),
        extra: Default::default(),
    };
    let mut stage = Stage3d {
        surfaces: vec![flat(4.0, 2.0, Placement::default())],
        ..Stage3d::default()
    };
    let key = stage.shape_key();
    stage.camera = Some(KeptCamera::Known(cam.clone()));
    assert_eq!(
        stage.shape_key(),
        key,
        "the camera changes no part of the scene"
    );
    let back: Stage3d = serde_json::from_str(&serde_json::to_string(&stage).unwrap()).unwrap();
    assert_eq!(back.camera, Some(KeptCamera::Known(cam)));
    let s = Solved {
        from_camera: 1234,
        ..Solved::default()
    };
    let back: Solved = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
    assert_eq!(back.from_camera, 1234);
    // A later NewQ's fields kept and written back.
    let later: Stage3d = serde_json::from_str(
        r#"{"camera":{"pixels":[1280,720],"distortion":[0.1,0.0]},"surfaces":[]}"#,
    )
    .unwrap();
    let c = later.camera.as_ref().unwrap().known().unwrap();
    assert_eq!(c.pixels, (1280, 720));
    assert!(
        serde_json::to_string(&later)
            .unwrap()
            .contains("distortion")
    );
    let s: Solved = serde_json::from_str(r#"{"from_camera":7,"how":"rays"}"#).unwrap();
    assert_eq!(s.from_camera, 7);
    assert!(serde_json::to_string(&s).unwrap().contains("rays"));
    // A camera this NewQ can't read (a later kind, or a part of it in a
    // shape it doesn't know, one point among good ones) doesn't stop the show
    // loading: it is kept whole as it was written, written back, not used.
    for written in [
        r#""a later kind""#,
        r#"{"placement":7,"pixels":[640,360]}"#,
        r#"{"points":[{"at":[0,0,0],"pixel":[1,2]},{"at":"far"}],"pixels":[640,360]}"#,
    ] {
        let json = format!(r#"{{"camera":{written},"surfaces":[]}}"#);
        let odd: Stage3d = serde_json::from_str(&json).unwrap();
        let raw: serde_json::Value = serde_json::from_str(written).unwrap();
        assert_eq!(odd.camera, Some(KeptCamera::Kept(raw.clone())), "{written}");
        assert!(odd.camera.as_ref().unwrap().known().is_none());
        let back = serde_json::to_value(&odd).unwrap();
        assert_eq!(back["camera"], raw, "written back as it was");
    }
}
