// Camera alignment in 3D (`place`), in simulation end to end: a known stage
// (a flat screen, two walls at an angle, a curved screen), a known camera and
// known projectors; their Gray-code patterns rendered by `sim::Rig` in a 3D
// world (`sim3d`), decoded by the real decode, then placed. The projectors
// stand off where the show has them, with a wrong lens entered where the
// stage can say what the lens is, and the answer is held to the truth.

use super::decode::{Captures, Decoded, Settings as DecodeSettings, decode};
use super::patterns::sequence;
use super::place::*;
use super::sim::Rig;
use super::sim3d::{Lamp, World};
use crate::calib::linalg;
use crate::calib::{LensFit, Note, Pose, Problem, Refusal, RoomPoint, Rung};
use crate::show::Show;
use crate::stage3d::projector::{AlignCamera, Lens, LinePoint, Projector, ProjectorId};
use crate::stage3d::{Facet, LoadedModels, Placement, SurfaceId, SurfaceShape, geometry};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

const CAMERA: (u32, u32) = (1280, 720);
const PIXELS: (u32, u32) = (1280, 800);

/// A projector as it truly stands: where, its turn (yaw, pitch, roll) and
/// lens (throw, shift).
#[derive(Clone, Copy, Debug)]
struct Truth {
    at: [f64; 3],
    turn: [f64; 3],
    throw: f64,
    shift: [f64; 2],
}

impl Truth {
    fn lamp(&self) -> Lamp {
        Lamp {
            pose: Pose {
                position: self.at,
                yaw: self.turn[0],
                pitch: self.turn[1],
                roll: self.turn[2],
            },
            lens: LensFit {
                throw: self.throw,
                shift: self.shift,
                aspect: PIXELS.0 as f64 / PIXELS.1 as f64,
            },
            pixels: PIXELS,
        }
    }
}

/// The stage of the test: one or more screens.
fn stage(shapes: &[(SurfaceShape, Placement)]) -> (Show, Vec<SurfaceId>) {
    let mut show = Show::default();
    let ids = shapes
        .iter()
        .map(|(shape, at)| {
            let id = show.add_surface(Some(shape.clone()));
            show.stage3d.surface_mut(id).unwrap().placement = *at;
            id
        })
        .collect();
    (show, ids)
}

fn at(position: [f32; 3]) -> Placement {
    Placement {
        position,
        ..Placement::default()
    }
}

fn screens_of(show: &Show) -> Screens {
    Screens::of(&show.stage3d.scene(show, None, LoadedModels::none()))
}

/// The camera of the tests: `at`, looking at `target`, `fov` across.
fn camera_at(at: [f64; 3], target: [f64; 3], fov: f64) -> CameraFix {
    let d = linalg::sub(target, at);
    let d = linalg::unit(d).unwrap();
    let yaw = (-d[0]).atan2(-d[2]).to_degrees();
    let pitch = d[1].asin().to_degrees();
    CameraFix::new(
        Pose {
            position: at,
            yaw,
            pitch,
            roll: 0.0,
        },
        fov,
        CAMERA,
    )
}

/// Each projector's patterns through the rig, decoded.
fn capture_and_decode(rig: &Rig) -> Vec<Arc<Decoded>> {
    let mut frame = 0;
    (0..rig.projectors.len())
        .map(|k| {
            let mut c = Captures::default();
            for p in sequence(rig.projectors[k].size) {
                let mut shown = vec![None; rig.projectors.len()];
                shown[k] = Some(p);
                frame += 1;
                c.frames.insert(p, rig.render(&shown, frame));
            }
            Arc::new(decode(
                &c,
                rig.projectors[k].size,
                &DecodeSettings::default(),
            ))
        })
        .collect()
}

/// The show's projector for a truth: standing `off` metres and `turned`
/// degrees from it, with lens `entered`.
fn entered(n: u64, t: &Truth, off: [f64; 3], turned: [f64; 3], lens: Lens) -> Projector {
    let mut p = Projector::new(ProjectorId(n), format!("Projector {n}"));
    p.placement = Placement {
        position: [0, 1, 2].map(|k| (t.at[k] + off[k]) as f32),
        yaw: (t.turn[0] + turned[0]) as f32,
        pitch: (t.turn[1] + turned[1]) as f32,
        roll: (t.turn[2] + turned[2]) as f32,
    };
    p.lens = lens;
    p.resolution = Some(PIXELS);
    p
}

fn lens(throw: f64, shift: [f64; 2]) -> Lens {
    Lens {
        throw: throw as f32,
        shift: shift.map(|v| v as f32),
        ..Lens::default()
    }
}

/// How far the answer is from the truth: metres, degrees, the throw's share
/// off, the shift's distance, and the RMS and worst pixel error of the
/// answer over the truth's light on the screens (a grid over its picture).
#[derive(Debug)]
struct Off {
    metres: f64,
    degrees: f64,
    throw: f64,
    shift: f64,
    rms_px: f64,
    max_px: f64,
}

fn off(ok: &PlacedOk, t: &Truth, screens: &Screens) -> Off {
    let s = &ok.solution;
    let lamp = t.lamp();
    let metres = linalg::norm(linalg::sub(s.pose.position, t.at));
    let degrees = linalg::angle_between(&s.pose.turn(), &lamp.pose.turn()).to_degrees();
    let mut sum = 0.0;
    let mut n = 0;
    let mut max: f64 = 0.0;
    for j in 0..=16 {
        for i in 0..=24 {
            let p = [
                PIXELS.0 as f64 * i as f64 / 24.0,
                PIXELS.1 as f64 * j as f64 / 16.0,
            ];
            let Some((o, d)) = crate::calib::ray(&lamp.pose, &lamp.lens, PIXELS, p) else {
                continue;
            };
            let Some(h) = screens.hit(o, d) else {
                continue;
            };
            let q = crate::calib::project_pose(&s.pose, &s.lens, PIXELS, h.point).unwrap();
            let e = (q[0] - p[0]).hypot(q[1] - p[1]);
            sum += e * e;
            n += 1;
            max = max.max(e);
        }
    }
    Off {
        metres,
        degrees,
        throw: (s.lens.throw / t.throw - 1.0).abs(),
        shift: (s.lens.shift[0] - t.shift[0]).hypot(s.lens.shift[1] - t.shift[1]),
        rms_px: (sum / n.max(1) as f64).sqrt(),
        max_px: max,
    }
}

/// The whole way: the world, the frames, the decode, and `place_all` with
/// the camera `seen_as` (the true one, or one solved from clicked corners).
fn run(
    show: &Show,
    camera: CameraFix,
    seen_as: CameraFix,
    truths: &[Truth],
    projectors: &[Projector],
    touch: impl FnOnce(&mut Rig),
) -> (Vec<Placed>, Screens) {
    let screens = screens_of(show);
    let world = World {
        screens: screens.clone(),
        camera,
        projectors: truths.iter().map(|t| t.lamp()).collect(),
    };
    let mut rig = Rig::in_world(world);
    touch(&mut rig);
    rig.prepare();
    let decoded = capture_and_decode(&rig);
    let targets: Vec<Target> = projectors
        .iter()
        .zip(decoded)
        .map(|(p, d)| Target {
            projector: p.clone(),
            decoded: d,
        })
        .collect();
    let placed = place_all(
        &targets,
        &seen_as,
        &screens,
        &Settings::default(),
        &AtomicBool::new(false),
    )
    .expect("not stopped");
    (placed, screens)
}

fn flat_stage() -> (Show, Vec<SurfaceId>) {
    stage(&[(
        SurfaceShape::Flat {
            width: 8.0,
            height: 3.0,
        },
        at([0.0, 2.0, 0.0]),
    )])
}

/// The flat screen's projectors: two side by side overlapping in the
/// middle, and a third aimed away from every screen.
fn flat_truths() -> [Truth; 3] {
    [
        Truth {
            at: [-1.8, 2.1, 7.0],
            turn: [2.0, -1.5, 0.6],
            throw: 1.8,
            shift: [0.0, 0.05],
        },
        Truth {
            at: [1.7, 1.9, 7.2],
            turn: [-2.5, 0.8, -0.4],
            throw: 1.9,
            shift: [0.02, 0.0],
        },
        // Looking off to the side: its light is on no screen.
        Truth {
            at: [5.0, 2.0, 6.0],
            turn: [-100.0, 0.0, 0.0],
            throw: 1.8,
            shift: [0.0, 0.0],
        },
    ]
}

/// The flat screen: the poses to within a few millimetres and a tenth of a
/// degree, under a pixel against the truth; the lens is as entered (one flat
/// surface can't say it) and the words say so; the projector aimed away is
/// left as it was, in words.
#[test]
fn a_flat_screen_places_each_projector_and_names_the_one_it_cant_see() {
    let (show, _) = flat_stage();
    let truths = flat_truths();
    let projectors: Vec<Projector> = truths
        .iter()
        .enumerate()
        .map(|(i, t)| {
            entered(
                i as u64 + 1,
                t,
                [0.2, -0.1, 0.25],
                [2.0, -1.5, 1.0],
                lens(t.throw, t.shift),
            )
        })
        .collect();
    let camera = camera_at([0.4, 2.6, 9.5], [0.0, 2.0, 0.0], 55.0);
    let (placed, screens) = run(&show, camera, camera, &truths, &projectors, |r| {
        // Something in the way of part of the camera's view.
        r.occluder = Some([300.0, 500.0, 380.0, 720.0]);
    });
    for pl in &placed {
        eprintln!("{}", pl.words());
    }
    for (k, t) in truths[..2].iter().enumerate() {
        let ok = placed[k].result.as_ref().expect("placed");
        let o = off(ok, t, &screens);
        eprintln!("flat {k}: {o:?} from {} of {} points", ok.used, ok.found);
        assert!(o.metres < 0.02, "{o:?}");
        assert!(o.degrees < 0.1, "{o:?}");
        assert!(o.rms_px < 0.5 && o.max_px < 1.0, "{o:?}");
        assert_eq!(ok.solution.rung, Rung::Pose);
        assert!(ok.solution.notes.contains(&Note::Flat));
        assert!(ok.used >= 200, "{}", ok.used);
        assert!(ok.before_px.is_some_and(|b| b > 20.0), "{:?}", ok.before_px);
        let w = placed[k].words();
        assert!(w.contains("Using the lens you entered"), "{w}");
        assert!(w.contains("one flat surface"), "{w}");
    }
    let away = &placed[2];
    assert!(away.result.is_err());
    let w = away.words();
    assert!(
        w.contains("didn't see its light") && w.contains("left as it was"),
        "{w}"
    );
}

/// Two walls at an angle: each projector's light crosses the corner, so its
/// throw and shift are worked out too (from a wrong lens entered).
#[test]
fn two_walls_at_an_angle_give_the_pose_the_throw_and_the_shift() {
    let facets: Vec<Facet> = geometry::angled_wall(2, 1, 4.5, 3.0, 80.0);
    let (show, _) = stage(&[(SurfaceShape::Faceted { facets }, at([0.0, 2.0, 0.0]))]);
    let truths = [
        Truth {
            at: [-0.4, 2.2, 7.0],
            turn: [3.0, -1.0, 0.5],
            throw: 1.75,
            shift: [0.03, 0.08],
        },
        Truth {
            at: [0.5, 1.8, 6.8],
            turn: [-3.5, 1.2, -0.3],
            throw: 1.85,
            shift: [-0.02, -0.05],
        },
    ];
    let projectors: Vec<Projector> = truths
        .iter()
        .enumerate()
        .map(|(i, t)| {
            entered(
                i as u64 + 1,
                t,
                [-0.15, 0.1, 0.3],
                [-1.5, 1.0, -0.8],
                lens(1.5, [0.0, 0.0]),
            )
        })
        .collect();
    let camera = camera_at([-0.5, 2.8, 9.0], [0.0, 2.0, 0.5], 60.0);
    let (placed, screens) = run(&show, camera, camera, &truths, &projectors, |_| {});
    for (k, t) in truths.iter().enumerate() {
        eprintln!("{}", placed[k].words());
        let ok = placed[k].result.as_ref().expect("placed");
        let o = off(ok, t, &screens);
        eprintln!("walls {k}: {o:?} from {} of {} points", ok.used, ok.found);
        assert_eq!(ok.solution.rung, Rung::Shift, "{:?}", ok.solution.notes);
        assert!(o.metres < 0.03, "{o:?}");
        assert!(o.degrees < 0.2, "{o:?}");
        assert!(o.throw < 0.01, "{o:?}");
        assert!(o.shift < 0.01, "{o:?}");
        assert!(o.rms_px < 0.5 && o.max_px < 1.0, "{o:?}");
        assert!(placed[k].words().contains("lens shift"));
    }
}

/// A curved screen with three projectors, the outer two spilling past its
/// ends (light the camera sees on nothing), through noise and blur.
#[test]
fn three_projectors_on_a_curved_screen_are_placed_within_a_pixel() {
    let (show, _) = stage(&[(
        SurfaceShape::Curved {
            width: 9.0,
            radius: 6.0,
            height: 3.0,
            convex: false,
        },
        at([0.0, 2.0, 0.0]),
    )]);
    let truths = [
        Truth {
            at: [-2.6, 2.1, 7.5],
            turn: [-4.0, -1.0, 0.3],
            throw: 2.0,
            shift: [0.0, 0.06],
        },
        Truth {
            at: [0.1, 2.3, 7.8],
            turn: [0.5, -2.0, -0.5],
            throw: 2.1,
            shift: [0.04, 0.0],
        },
        Truth {
            at: [2.7, 1.9, 7.4],
            turn: [4.5, 0.5, 0.2],
            throw: 1.95,
            shift: [-0.03, -0.04],
        },
    ];
    let projectors: Vec<Projector> = truths
        .iter()
        .enumerate()
        .map(|(i, t)| {
            entered(
                i as u64 + 1,
                t,
                [0.1, 0.15, -0.2],
                [1.0, 1.5, -1.0],
                lens(1.8, [0.0, 0.0]),
            )
        })
        .collect();
    let camera = camera_at([0.3, 2.9, 10.0], [0.0, 2.0, 1.0], 55.0);
    let (placed, screens) = run(&show, camera, camera, &truths, &projectors, |r| {
        r.noise = 3.0;
        r.blur = 1.0;
    });
    for (k, t) in truths.iter().enumerate() {
        eprintln!("{}", placed[k].words());
        let ok = placed[k].result.as_ref().expect("placed");
        let o = off(ok, t, &screens);
        eprintln!("curved {k}: {o:?} from {} of {} points", ok.used, ok.found);
        assert_eq!(ok.solution.rung, Rung::Shift, "{:?}", ok.solution.notes);
        // (Along the lens's axis distance and throw trade against each
        // other: a few centimetres there is a hundredth of a pixel.)
        assert!(o.metres < 0.05, "{o:?}");
        assert!(o.degrees < 0.2, "{o:?}");
        assert!(o.throw < 0.01, "{o:?}");
        assert!(o.rms_px < 0.5 && o.max_px < 1.0, "{o:?}");
    }
}

/// The camera's own place from corners clicked in its picture: exact clicks
/// give the camera itself; clicks a few pixels off still place the
/// projectors usably, or the camera or a projector is refused in words.
#[test]
fn the_camera_is_found_from_corners_and_clicks_a_few_pixels_off_still_serve() {
    let facets: Vec<Facet> = geometry::angled_wall(2, 1, 4.5, 3.0, 80.0);
    let (show, _) = stage(&[(SurfaceShape::Faceted { facets }, at([0.0, 2.0, 0.0]))]);
    let truth = camera_at([-0.5, 2.8, 9.0], [0.0, 2.0, 0.5], 60.0);
    let screens = screens_of(&show);
    // Every corner of the stage, matched where the camera truly sees it.
    let corners = stage_corners(&show.stage3d, &|s| {
        crate::ui::stage_lineup::corners(s, LoadedModels::none())
    });
    assert_eq!(corners.len(), 6, "two facets share an edge");
    let clicked = |wobble: f64| AlignCamera {
        points: corners
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let room = crate::calib::to_room(&show.stage3d, c).unwrap();
                let p = truth.project(room).unwrap();
                // A fixed pattern of misses, up to `wobble` pixels.
                let a = i as f64 * 2.4;
                LinePoint {
                    pixel: [
                        (p[0] + wobble * a.cos()) as f32,
                        (p[1] + wobble * a.sin()) as f32,
                    ],
                    ..c.clone()
                }
            })
            .collect(),
        pixels: CAMERA,
        ..Default::default()
    };
    // From the first guess, a field of view entered wrong.
    let mut guess = first_guess(&show.stage3d, &screens, CAMERA).unwrap();
    guess.lens.throw = throw_for_fov(50.0);
    let exact = solve_camera(&show.stage3d, &clicked(0.0), CAMERA, &guess).expect("solved");
    let c = exact.camera;
    eprintln!("exact: {} {:?} {:?}", exact.words(), c.pose, truth.pose);
    assert!(linalg::norm(linalg::sub(c.pose.position, truth.pose.position)) < 1e-3);
    assert!(linalg::angle_between(&c.pose.turn(), &truth.pose.turn()).to_degrees() < 0.01);
    assert!((c.fov() - 60.0).abs() < 0.05, "{}", c.fov());
    assert_eq!(exact.solution.rung, Rung::Throw);
    let words = exact.words();
    assert!(words.contains("Worked out its field of view"), "{words}");

    // Clicked up to 3 px off.
    let rough = solve_camera(&show.stage3d, &clicked(3.0), CAMERA, &guess);
    let truths = [Truth {
        at: [-0.4, 2.2, 7.0],
        turn: [3.0, -1.0, 0.5],
        throw: 1.75,
        shift: [0.03, 0.08],
    }];
    let projectors = [entered(
        1,
        &truths[0],
        [-0.15, 0.1, 0.3],
        [-1.5, 1.0, -0.8],
        lens(1.5, [0.0, 0.0]),
    )];
    match rough {
        Ok(cs) => {
            eprintln!("camera clicked 3 px off: {}", cs.words());
            let (placed, screens) = run(&show, truth, cs.camera, &truths, &projectors, |_| {});
            eprintln!("{}", placed[0].words());
            match &placed[0].result {
                Ok(ok) => {
                    let o = off(ok, &truths[0], &screens);
                    eprintln!("with the rough camera: {o:?}");
                    // Usable: within centimetres and a fraction of a degree.
                    assert!(o.metres < 0.15, "{o:?}");
                    assert!(o.degrees < 1.0, "{o:?}");
                    assert!(o.throw < 0.05, "{o:?}");
                }
                Err(w) => assert!(!w.is_empty()),
            }
        }
        Err(r) => {
            let w = camera_refusal_words(&r);
            eprintln!("refused: {w}");
            assert!(w.contains("camera"), "{w}");
        }
    }

    // Four corners on one flat screen: the field of view is as entered,
    // and said.
    let flat = AlignCamera {
        points: clicked(0.0).points.into_iter().take(4).collect(),
        ..clicked(0.0)
    };
    let mut wrong = flat.clone();
    wrong.points.truncate(3);
    assert!(matches!(
        solve_camera(&show.stage3d, &wrong, CAMERA, &guess),
        Err(Refusal::TooFew { have: 3 })
    ));
    assert!(camera_refusal_words(&Refusal::TooFew { have: 3 }).contains("at least four"));
    if let Ok(cs) = solve_camera(&show.stage3d, &flat, CAMERA, &guess) {
        assert_eq!(cs.solution.rung, Rung::Pose);
        assert!((cs.camera.fov() - 50.0).abs() < 1e-6);
    }
}

/// The trimmed refit: points far off (misread stripes, a reflection) are
/// left out and the rest fit; the solver alone is pulled by them.
#[test]
fn a_trimmed_refit_leaves_out_points_far_off() {
    let t = Truth {
        at: [0.3, 2.0, 7.0],
        turn: [1.0, -2.0, 0.5],
        throw: 1.8,
        shift: [0.0, 0.05],
    };
    let lamp = t.lamp();
    let (show, _) = stage(&[(
        SurfaceShape::Curved {
            width: 9.0,
            radius: 6.0,
            height: 3.0,
            convex: false,
        },
        at([0.0, 2.0, 0.0]),
    )]);
    let screens = screens_of(&show);
    let mut points = Vec::new();
    for j in 0..20 {
        for i in 0..30 {
            let p = [
                PIXELS.0 as f64 * (i as f64 + 0.5) / 30.0,
                PIXELS.1 as f64 * (j as f64 + 0.5) / 20.0,
            ];
            let (o, d) = crate::calib::ray(&lamp.pose, &lamp.lens, PIXELS, p).unwrap();
            let Some(h) = screens.hit(o, d) else { continue };
            // Every seventh point misread by tens of pixels.
            let n = points.len();
            let q = if n % 7 == 3 {
                [p[0] + 40.0 + (n % 5) as f64 * 7.0, p[1] - 25.0]
            } else {
                p
            };
            points.push(RoomPoint::new(h.point, q));
        }
    }
    let bad = points
        .iter()
        .enumerate()
        .filter(|(n, _)| n % 7 == 3)
        .count();
    let p = entered(
        1,
        &t,
        [0.2, 0.2, 0.2],
        [2.0, 2.0, 2.0],
        lens(1.6, [0.0, 0.0]),
    );
    let problem = Problem::new(&p, PIXELS, points);
    let plain = crate::calib::solve(&problem).unwrap();
    let robust = solve_robust(problem).unwrap();
    assert_eq!(robust.dropped, bad, "exactly the misread ones go");
    let s = &robust.solution;
    assert!(s.rms_px < 1e-3, "{}", s.rms_px);
    assert!(linalg::norm(linalg::sub(s.pose.position, t.at)) < 1e-3);
    assert!((s.lens.throw / t.throw - 1.0).abs() < 1e-4);
    assert!(
        plain.rms_px > 5.0,
        "the solver alone is pulled: {}",
        plain.rms_px
    );

    // `trim` itself: the median times three, never under 1.5 px.
    let keep = trim(&[Some(0.2), Some(0.3), None, Some(0.25), Some(1.4), Some(9.0)]);
    assert_eq!(keep, [true, true, false, true, true, false]);
    let keep = trim(&[Some(2.0), Some(2.2), Some(7.0), Some(2.1)]);
    assert_eq!(keep, [true, true, false, true]);
    assert!(trim(&[None, None]).iter().all(|k| !k));
}

/// The screens' ray test agrees with `render3d::pick` on the same scene.
#[test]
fn the_screens_ray_test_is_picks() {
    let facets: Vec<Facet> = geometry::angled_wall(3, 2, 2.0, 1.5, 25.0);
    let (show, ids) = stage(&[
        (SurfaceShape::Faceted { facets }, at([0.0, 2.0, 0.0])),
        (
            SurfaceShape::Curved {
                width: 3.0,
                radius: 2.0,
                height: 1.0,
                convex: true,
            },
            at([0.5, 1.2, 1.5]),
        ),
    ]);
    let scene = show.stage3d.scene(&show, None, LoadedModels::none());
    let screens = Screens::of(&scene);
    let camera = camera_at([0.7, 2.5, 8.0], [0.0, 2.0, 0.0], 60.0);
    let mut met = 0;
    let mut disagree = 0;
    for j in 0..40 {
        for i in 0..64 {
            let c = [20.0 * i as f64 + 10.0, 18.0 * j as f64 + 9.0];
            let (o, d) = camera.ray(c).unwrap();
            let ours = screens.hit(o, d);
            let ray = crate::render3d::Ray {
                origin: o.map(|v| v as f32),
                dir: d.map(|v| v as f32),
            };
            let theirs = crate::render3d::pick(&scene, &ray, &|_, p| p.surface.is_some());
            match (ours, theirs) {
                (Some(a), Some(b)) => {
                    met += 1;
                    assert_eq!(a.part, b.part);
                    assert!((a.distance - b.distance as f64).abs() < 1e-3);
                    assert!(ids.contains(&a.surface));
                }
                (None, None) => {}
                // A ray along a seam may go either way between the two.
                (a, b) => {
                    let p = a.map(|h| h.point).or(b.map(|h| h.point.map(|v| v as f64)));
                    eprintln!("disagree at {c:?}: {p:?}");
                    disagree += 1;
                }
            }
        }
    }
    assert!(met > 500, "{met}");
    assert!(disagree * 100 <= met, "{disagree} of {met}");
}

/// A camera much finer than the projector: neighbouring grid nodes read the
/// same projector pixel. They are kept once, so the solver (which refuses
/// two points at one pixel) still places it.
#[test]
fn a_camera_finer_than_the_projector_still_places_it() {
    let (show, _) = flat_stage();
    let small = (48, 30);
    let lamp = Lamp {
        pose: Pose {
            position: [0.2, 2.0, 7.0],
            yaw: 1.0,
            pitch: -0.5,
            roll: 0.2,
        },
        lens: LensFit {
            throw: 1.8,
            shift: [0.0, 0.0],
            aspect: 1.6,
        },
        pixels: small,
    };
    let screens = screens_of(&show);
    let camera = camera_at([0.4, 2.6, 9.5], [0.0, 2.0, 0.0], 55.0);
    let mut rig = Rig::in_world(World {
        screens: screens.clone(),
        camera,
        projectors: vec![lamp],
    });
    rig.prepare();
    let decoded = capture_and_decode(&rig).remove(0);
    let found = correspondences(
        &decoded,
        &camera,
        &screens,
        &Settings::default(),
        &AtomicBool::new(false),
    );
    for (i, a) in found.points.iter().enumerate() {
        for b in &found.points[i + 1..] {
            let d = (a.0.pixel[0] - b.0.pixel[0]).hypot(a.0.pixel[1] - b.0.pixel[1]);
            assert!(d >= 0.75, "two points {d} px apart");
        }
    }
    let mut p = Projector::new(ProjectorId(1), "Small".into());
    p.placement = Placement {
        position: [0.3, 2.1, 7.2],
        yaw: 2.0,
        ..Placement::default()
    };
    p.lens = lens(1.8, [0.0, 0.0]);
    p.resolution = Some(small);
    let placed = place(
        &Target {
            projector: p,
            decoded,
        },
        &camera,
        &screens,
        &Settings::default(),
        &AtomicBool::new(false),
    )
    .expect("not stopped");
    eprintln!("{}", placed.words());
    let ok = placed.result.expect("placed");
    let d = linalg::norm(linalg::sub(ok.solution.pose.position, lamp.pose.position));
    assert!(d < 0.05, "{d}");
}

/// A flat screen of `n` × `n` quads (2n² triangles), as a model screen is
/// read: a scene part of its own.
fn dense_screen(n: usize) -> crate::render3d::Scene {
    use crate::render3d::scene::{Mesh, Paint, Part};
    let mut mesh = Mesh::default();
    for j in 0..=n {
        for i in 0..=n {
            mesh.positions.push([
                -4.0 + 8.0 * i as f32 / n as f32,
                0.5 + 3.0 * j as f32 / n as f32,
                0.0,
            ]);
        }
    }
    let row = n as u32 + 1;
    for j in 0..n as u32 {
        for i in 0..n as u32 {
            let a = j * row + i;
            mesh.indices
                .extend_from_slice(&[a, a + 1, a + row + 1, a, a + row + 1, a + row]);
        }
    }
    crate::render3d::Scene {
        throws: Vec::new(),
        parts: vec![Part {
            surface: Some(SurfaceId(1)),
            mesh: Arc::new(mesh),
            mesh_key: 1,
            transform: crate::render3d::maths::IDENTITY,
            paint: Paint::Colour([1.0; 4]),
            lit: false,
            catch: Default::default(),
        }],
    }
}

/// A model-sized screen (51 200 triangles): a ray tries a few dozen of them,
/// not all (the boxes' hierarchy), and still meets the right spot.
#[test]
fn a_model_sized_screen_is_met_by_trying_few_triangles() {
    let screens = Screens::of(&dense_screen(160));
    let camera = camera_at([0.4, 2.6, 9.5], [0.0, 2.0, 0.0], 55.0);
    let mut rays = 0u64;
    for j in 0..20 {
        for i in 0..32 {
            let c = [40.0 * i as f64 + 20.0, 36.0 * j as f64 + 18.0];
            let (o, d) = camera.ray(c).unwrap();
            rays += 1;
            if let Some(h) = screens.hit(o, d) {
                // On the plane z = 0, where the ray crosses it.
                let t = -o[2] / d[2];
                let want = linalg::add(o, linalg::scale(d, t));
                assert!(linalg::norm(linalg::sub(h.point, want)) < 1e-9);
            }
        }
    }
    let per_ray = screens.tested() / rays;
    assert!(per_ray < 200, "{per_ray} triangles tried a ray");
}

/// Rays are cast only for the points the solver will get (the budget and a
/// half), not for every node read; and a stop set stops it before any ray.
#[test]
fn rays_are_cast_for_the_budget_only_and_a_stop_stops_it() {
    let (show, _) = flat_stage();
    let truths = flat_truths();
    let screens = screens_of(&show);
    let camera = camera_at([0.4, 2.6, 9.5], [0.0, 2.0, 0.0], 55.0);
    let mut rig = Rig::in_world(World {
        screens: screens.clone(),
        camera,
        projectors: vec![truths[0].lamp()],
    });
    rig.prepare();
    let decoded = capture_and_decode(&rig).remove(0);
    let s = Settings::default();
    let before = screens.tested();
    let found = correspondences(&decoded, &camera, &screens, &s, &AtomicBool::new(false));
    assert!(found.read > 4 * s.most, "{} nodes read", found.read);
    assert!(
        found.rays <= 5 * (s.most + s.most / 2),
        "{} rays",
        found.rays
    );
    assert_eq!(found.points.len(), s.most);
    assert!(screens.tested() > before);
    // Stopped: nothing cast, nothing placed.
    let before = screens.tested();
    let stop = AtomicBool::new(true);
    let found = correspondences(&decoded, &camera, &screens, &s, &stop);
    assert!(found.stopped && found.rays == 0 && found.points.is_empty());
    let p = entered(1, &truths[0], [0.1; 3], [1.0; 3], lens(1.8, [0.0, 0.05]));
    let targets = [Target {
        projector: p,
        decoded,
    }];
    assert!(place_all(&targets, &camera, &screens, &s, &stop).is_none());
    assert_eq!(screens.tested(), before, "no ray was cast");
}

/// Two screens meeting at an edge share two corners: offered once each, so
/// *These dots are right* gives a set the camera's solve takes (two dots at
/// one spot would be refused as the same spot).
#[test]
fn two_screens_sharing_an_edge_give_dots_the_camera_solves_from() {
    let (show, _) = stage(&[
        (
            SurfaceShape::Flat {
                width: 4.0,
                height: 3.0,
            },
            Placement {
                position: [-1.879_385, 2.0, 0.684_04],
                yaw: 20.0,
                ..Placement::default()
            },
        ),
        (
            SurfaceShape::Flat {
                width: 4.0,
                height: 3.0,
            },
            Placement {
                position: [1.879_385, 2.0, 0.684_04],
                yaw: -20.0,
                ..Placement::default()
            },
        ),
    ]);
    // Where the two meet: each one's inner edge at the same spot.
    let corners = stage_corners(&show.stage3d, &|s| {
        crate::ui::stage_lineup::corners(s, LoadedModels::none())
    });
    let rooms: Vec<_> = corners
        .iter()
        .map(|c| crate::calib::to_room(&show.stage3d, c).unwrap())
        .collect();
    let all = 8;
    assert!(corners.len() < all, "{} corners", corners.len());
    for (i, a) in rooms.iter().enumerate() {
        for b in &rooms[i + 1..] {
            assert!(linalg::norm(linalg::sub(*a, *b)) > 1e-3);
        }
    }
    let screens = screens_of(&show);
    let guess = first_guess(&show.stage3d, &screens, CAMERA).unwrap();
    let points = dots_as_drawn(&show.stage3d, &guess, &corners, &[]);
    assert_eq!(points.len(), corners.len());
    // Again: the same, not twice.
    assert_eq!(
        dots_as_drawn(&show.stage3d, &guess, &corners, &points).len(),
        points.len()
    );
    let cam = AlignCamera {
        points,
        pixels: CAMERA,
        ..Default::default()
    };
    let solved = solve_camera(&show.stage3d, &cam, CAMERA, &guess).expect("solved");
    assert!(solved.solution.rms_px < 0.01);
}

/// What placing depends on: the screens' place and shape and the placed
/// projectors being there; not a name, nor another projector.
#[test]
fn the_placing_key_follows_the_screens_and_the_projectors_placed_only() {
    let (mut show, ids) = flat_stage();
    let truths = flat_truths();
    let a = entered(1, &truths[0], [0.0; 3], [0.0; 3], lens(1.8, [0.0; 2]));
    let b = entered(2, &truths[1], [0.0; 3], [0.0; 3], lens(1.8, [0.0; 2]));
    show.stage3d.projectors = vec![a.clone(), b];
    let key = placing_key(&show, &[a.id]);
    show.stage3d.surface_mut(ids[0]).unwrap().name = "Renamed".into();
    show.stage3d.projectors[0].name = "Renamed too".into();
    show.stage3d.projectors[1].placement.position[0] += 1.0;
    assert_eq!(placing_key(&show, &[a.id]), key);
    show.stage3d.surface_mut(ids[0]).unwrap().placement.position[2] += 0.1;
    let moved = placing_key(&show, &[a.id]);
    assert_ne!(moved, key);
    show.stage3d.projectors.remove(0);
    assert_ne!(placing_key(&show, &[a.id]), moved);
}

/// No sentence in the new files has a run of spaces in it (a string carried
/// onto the next line without its backslash).
#[test]
fn no_words_have_runs_of_spaces() {
    for file in [
        "src/align/place.rs",
        "src/align/sim3d.rs",
        "src/ui/align_place.rs",
        "src/app/align.rs",
    ] {
        let text = std::fs::read_to_string(file).unwrap().replace("\r\n", "\n");
        for (n, line) in text.lines().enumerate() {
            // The parts of the line between quotes.
            for (k, part) in line.split('"').enumerate() {
                if k % 2 == 1 && part.contains("   ") {
                    panic!("{file}:{}: {line}", n + 1);
                }
            }
        }
    }
}
