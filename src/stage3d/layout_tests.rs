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

// ----- A canvas laid out from a seat across three screens -------------------

/// The seat the canvas is laid out from: 10 m back, at eye height, looking
/// straight up the stage, 30 degrees top to bottom.
pub(crate) const SEAT_EYE: [f32; 3] = [0.0, 1.5, 10.0];
pub(crate) const SEAT_TARGET: [f32; 3] = [0.0, 1.5, 0.0];
pub(crate) const SEAT_FOV: f32 = 30.0;

pub(crate) fn seat_layout() -> CanvasLayout {
    CanvasLayout::FromSeat {
        eye: SEAT_EYE,
        target: SEAT_TARGET,
        fov_deg: SEAT_FOV,
    }
}

/// Set canvas `canvas`'s layout.
pub(crate) fn lay_out(show: &mut crate::show::Show, canvas: OutputId, layout: CanvasLayout) {
    show.outputs
        .iter_mut()
        .find(|o| o.id == canvas)
        .unwrap()
        .layout = layout;
}

/// A show with a canvas (1920 × 1080) on three screens at different depths,
/// laid out from `SEAT_EYE`: a flat one in front, a flat one turned and
/// further back whose left edge is behind the first's right, and a curved
/// one low down whose top is behind the first's bottom (so, from the seat,
/// the screens meet). Each screen's own part is a corner of the canvas (set
/// aside while it is laid out). The canvas, the three screens, and a
/// projector standing at the seat that sees exactly the seat's picture.
pub(crate) fn seat_show() -> (
    crate::show::Show,
    OutputId,
    [crate::stage3d::SurfaceId; 3],
    crate::stage3d::ProjectorId,
) {
    use crate::stage3d::{Feed, Placement, SurfaceShape};
    let mut show = crate::show::Show::default();
    let canvas = show.add_canvas();
    let front = show.add_surface(None);
    let back = show.add_surface(Some(SurfaceShape::Flat {
        width: 3.0,
        height: 2.0,
    }));
    let low = show.add_surface(Some(SurfaceShape::Curved {
        width: 5.0,
        radius: 4.0,
        height: 1.2,
        convex: false,
    }));
    let places = [
        (front, [-1.6, 1.5, 0.0], 0.0),
        (back, [1.4, 1.8, -4.0], -25.0),
        (low, [0.0, 0.0, -2.0], 0.0),
    ];
    for (s, at, yaw) in places {
        let sf = show.stage3d.surface_mut(s).unwrap();
        sf.placement = Placement {
            position: at,
            yaw,
            ..Placement::default()
        };
        sf.feed = Feed::Display {
            output: canvas,
            region: [0.1, 0.2, 0.3, 0.3],
        };
    }
    lay_out(&mut show, canvas, seat_layout());
    let p = show.add_projector();
    let pr = show.projector_mut(p).unwrap();
    pr.placement.position = SEAT_EYE;
    pr.lens.aspect = Some(16.0 / 9.0);
    pr.lens.throw = 1.0 / (2.0 * (16.0 / 9.0) * (SEAT_FOV.to_radians() * 0.5).tan());
    (show, canvas, [front, back, low], p)
}

/// Which screen each pixel's middle of `p`'s picture at `size` meets first.
pub(crate) fn screens_seen(
    scene: &crate::render3d::Scene,
    p: &crate::stage3d::Projector,
    size: (u32, u32),
) -> Vec<Option<crate::stage3d::SurfaceId>> {
    let mut out = Vec::new();
    for y in 0..size.1 {
        for x in 0..size.0 {
            let ray = p.ray(
                (x as f32 + 0.5) / size.0 as f32,
                (y as f32 + 0.5) / size.1 as f32,
                p.aspect(size),
            );
            out.push(
                crate::render3d::pick(scene, &ray, &|_, _| true)
                    .and_then(|h| scene.parts[h.part].surface),
            );
        }
    }
    out
}

/// How many pixel pairs, side by side or one above the other, see two
/// different screens: where the screens meet in the picture.
pub(crate) fn seams(seen: &[Option<crate::stage3d::SurfaceId>], size: (u32, u32)) -> usize {
    let mut n = 0;
    for y in 0..size.1 {
        for x in 0..size.0 {
            let i = (y * size.0 + x) as usize;
            let Some(s) = seen[i] else { continue };
            if x + 1 < size.0 && seen[i + 1].is_some_and(|t| t != s) {
                n += 1;
            }
            if y + 1 < size.1 && seen[i + size.0 as usize].is_some_and(|t| t != s) {
                n += 1;
            }
        }
    }
    n
}

fn still_of(show: &crate::show::Show) -> crate::render3d::Scene {
    crate::stage3d::lensmap::still_scene(
        show,
        &show
            .stage3d
            .scene(show, None, crate::stage3d::LoadedModels::none()),
    )
}

#[test]
fn from_its_seat_a_laid_out_canvas_is_one_unbroken_picture_across_three_screens() {
    use crate::mapped::{unpack_how, unpack_place};
    use crate::stage3d::lensmap::{feeds_for, reference};
    let (mut show, canvas, screens, p) = seat_show();
    let size = (96, 54);
    let check = |show: &crate::show::Show, what: &str| {
        let scene = still_of(show);
        let pr = show.projector(p).unwrap();
        assert_eq!(feeds_for(show, p), vec![canvas], "{what}");
        let map = reference(&scene, pr, size, &[canvas]);
        let seen = screens_seen(&scene, pr, size);
        let mut on = [0usize; 3];
        for y in 0..size.1 {
            for x in 0..size.0 {
                let i = (y * size.0 + x) as usize;
                let Some(s) = seen[i] else {
                    assert_eq!(unpack_how(map.how[i]).feed, None, "{what} ({x},{y})");
                    continue;
                };
                let k = screens.iter().position(|t| *t == s).unwrap();
                on[k] += 1;
                assert_eq!(unpack_how(map.how[i]).feed, Some(0), "{what} ({x},{y})");
                // The place is the seat's own pixel: no jump where screens meet.
                let place = unpack_place(map.place[i]);
                let want = [
                    (x as f32 + 0.5) / size.0 as f32,
                    (y as f32 + 0.5) / size.1 as f32,
                ];
                assert!(
                    (place[0] - want[0]).abs() < 2e-4 && (place[1] - want[1]).abs() < 2e-4,
                    "{what} ({x},{y}) on screen {k}: {place:?}, the seat sees {want:?}"
                );
            }
        }
        assert!(
            on.iter().all(|n| *n >= 40),
            "{what}: every screen seen: {on:?}"
        );
        let seams = seams(&seen, size);
        assert!(
            seams >= 20,
            "{what}: where two screens meet sampled: {seams}"
        );
    };
    check(&show, "at home");
    // A screen moved (where a cue would leave it) still lines up.
    let sf = show.stage3d.surface_mut(screens[1]).unwrap();
    sf.placement.position = [2.0, 2.2, -6.0];
    sf.placement.yaw = 10.0;
    check(&show, "moved");
}

#[test]
fn each_screen_its_part_is_the_scene_it_always_was() {
    use crate::render3d::{CanvasFrom, Paint};
    let (mut show, canvas, _, _) = seat_show();
    let models = crate::stage3d::LoadedModels::none();
    let thrown = show.stage3d.scene(&show, None, models);
    let outputs = |s: &crate::render3d::Scene| {
        s.parts
            .iter()
            .filter_map(|p| match p.paint {
                Paint::Output { from, .. } => Some(from),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(outputs(&thrown).len(), 3);
    assert!(
        outputs(&thrown)
            .iter()
            .all(|f| matches!(f, CanvasFrom::Throw { .. }))
    );
    lay_out(&mut show, canvas, CanvasLayout::EachItsPart);
    let each = show.stage3d.scene(&show, None, models);
    assert_eq!(
        outputs(&each),
        vec![CanvasFrom::uv([0.1, 0.2, 0.3, 0.3]); 3]
    );
    // A later NewQ's layout: drawn as each its part.
    let later: CanvasLayout = serde_json::from_str(r#""Somewhere""#).unwrap();
    lay_out(&mut show, canvas, later);
    assert_eq!(show.stage3d.scene(&show, None, models), each);
    // A display with a monitor (an LED wall) is never laid out.
    lay_out(&mut show, canvas, seat_layout());
    show.outputs
        .iter_mut()
        .find(|o| o.id == canvas)
        .unwrap()
        .monitor = Some(crate::show::DisplayRef {
        name: "LED".into(),
        index: 0,
        hardware: None,
    });
    assert!(!show.is_canvas(canvas));
    assert_eq!(show.stage3d.scene(&show, None, models), each);
}

#[test]
fn straight_across_lands_where_the_room_says() {
    use crate::mapped::{unpack_how, unpack_place};
    use crate::stage3d::lensmap::reference;
    let (mut show, canvas, _, p) = seat_show();
    let width = 9.0;
    lay_out(
        &mut show,
        canvas,
        CanvasLayout::Across {
            eye: SEAT_EYE,
            target: SEAT_TARGET,
            width,
        },
    );
    // Seen from somewhere other than where it is thrown from.
    let pr = show.projector_mut(p).unwrap();
    pr.placement.position = [3.0, 4.0, 9.0];
    pr.placement.yaw = 15.0;
    pr.placement.pitch = -12.0;
    let scene = still_of(&show);
    let pr = show.projector(p).unwrap();
    let size = (64, 36);
    let map = reference(&scene, pr, size, &[canvas]);
    let height = width / (16.0 / 9.0);
    let mut fed = 0;
    for y in 0..size.1 {
        for x in 0..size.0 {
            let i = (y * size.0 + x) as usize;
            if unpack_how(map.how[i]).feed.is_none() {
                continue;
            }
            fed += 1;
            let ray = pr.ray(
                (x as f32 + 0.5) / size.0 as f32,
                (y as f32 + 0.5) / size.1 as f32,
                pr.aspect(size),
            );
            let hit = crate::render3d::pick(&scene, &ray, &|_, _| true).unwrap();
            // Parallel from +Z: the room's x and y, whatever the depth.
            let want = [
                0.5 + hit.point[0] / width,
                0.5 - (hit.point[1] - 1.5) / height,
            ];
            let place = unpack_place(map.place[i]);
            assert!(
                (place[0] - want[0]).abs() < 2e-4 && (place[1] - want[1]).abs() < 2e-4,
                "({x},{y}): {place:?} {want:?}"
            );
        }
    }
    assert!(fed > 300, "{fed}");
}
