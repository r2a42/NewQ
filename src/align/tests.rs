//! Camera alignment by simulation (`sim.rs`): known projectors on a curved
//! surface, a camera with noise, gamma, vignetting, blur and black level;
//! the real decode and solve; and the result measured through what ships
//! (`Mesh::eval`, `BlendMap::share_at`) against the rig's true mappings.

use super::Frame;
use super::capture::{Camera, Capture, Displays, Timing};
use super::decode::{Captures, Decoded, Settings, decode};
use super::fit::Homography;
use super::patterns::{Pattern, sequence};
use super::sim::{Rig, SimProjector};
use super::solve::{CanvasChoice, ProjectorIn, SolveSettings, Solved, folds, solve};
use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

/// A projector whose corners are given as fractions of the camera's picture.
pub(super) fn projector(
    size: (u32, u32),
    camera: (u32, u32),
    corners: [[f64; 2]; 4],
) -> SimProjector {
    SimProjector {
        size,
        corners: corners.map(|c| [c[0] * camera.0 as f64, c[1] * camera.1 as f64]),
    }
}

/// Two projectors side by side, at slightly different angles, overlapping by
/// about a quarter of each, on a surface bowed by `bow` of the camera's height.
pub(super) fn two(camera: (u32, u32), size: (u32, u32), bow: f64) -> Rig {
    let mut rig = Rig::new(
        camera,
        vec![
            projector(
                size,
                camera,
                [[0.08, 0.16], [0.56, 0.13], [0.57, 0.80], [0.10, 0.84]],
            ),
            projector(
                size,
                camera,
                [[0.44, 0.14], [0.93, 0.18], [0.91, 0.85], [0.43, 0.80]],
            ),
        ],
    );
    rig.bow = bow * camera.1 as f64;
    rig.prepare();
    rig
}

/// Three across.
pub(super) fn three(camera: (u32, u32), size: (u32, u32), bow: f64) -> Rig {
    let mut rig = Rig::new(
        camera,
        vec![
            projector(
                size,
                camera,
                [[0.05, 0.25], [0.39, 0.22], [0.40, 0.72], [0.06, 0.75]],
            ),
            projector(
                size,
                camera,
                [[0.32, 0.23], [0.68, 0.24], [0.67, 0.74], [0.33, 0.73]],
            ),
            projector(
                size,
                camera,
                [[0.61, 0.21], [0.95, 0.25], [0.94, 0.76], [0.60, 0.72]],
            ),
        ],
    );
    rig.bow = bow * camera.1 as f64;
    rig.prepare();
    rig
}

/// Every projector's patterns straight through the rig (one frame each).
fn capture(rig: &Rig) -> Vec<Captures> {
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
            c
        })
        .collect()
}

fn decode_all(rig: &Rig, captures: &[Captures]) -> Vec<Decoded> {
    captures
        .iter()
        .enumerate()
        .map(|(k, c)| decode(c, rig.projectors[k].size, &Settings::default()))
        .collect()
}

pub(super) fn solve_all(decoded: &[Decoded], canvas: CanvasChoice) -> Result<Solved, String> {
    let inputs: Vec<ProjectorIn> = decoded
        .iter()
        .enumerate()
        .map(|(i, d)| ProjectorIn {
            name: format!("Display {}", i + 1),
            decoded: d,
        })
        .collect();
    solve(
        &inputs,
        &SolveSettings {
            canvas,
            ..SolveSettings::default()
        },
    )
}

/// What was measured.
#[derive(Debug)]
struct Measured {
    /// Per projector: RMS and largest error, in its pixels, of where its
    /// mesh puts canvas points against where they truly are.
    mesh: Vec<(f64, f64)>,
    /// The largest |sum of the shares - 1| over the canvas, where two or
    /// more projectors overlap and where one is alone.
    overlap: f64,
    alone: f64,
    overlap_points: usize,
    folds: usize,
    /// The largest change of one projector's share between neighbouring
    /// points (1/200 of the canvas apart): a seam is a big step.
    step: f64,
}

/// Measure `solved` against the rig's truth, through `Mesh::eval` and
/// `BlendMap::share_at` (what the shaders do), leaving out camera points
/// for which `skip` is true.
fn measure(rig: &Rig, solved: &Solved, skip: &dyn Fn([f64; 2]) -> bool) -> Measured {
    let canvas = Homography::from_unit_square(&solved.canvas).unwrap();
    let mut mesh = Vec::new();
    let mut folded = 0;
    for out in &solved.projectors {
        let k = out.index;
        let (w, h) = rig.projectors[k].size;
        folded += folds(&out.mesh, w as f64 / h as f64);
        let [x, y, pw, ph] = out.part.map(|v| v as f64);
        let (mut sum, mut n, mut worst) = (0.0, 0usize, 0.0f64);
        for j in 0..=120 {
            for i in 0..=120 {
                let (u, v) = (i as f64 / 120.0, j as f64 / 120.0);
                let c = canvas.apply([x + u * pw, y + v * ph]);
                if skip(c) {
                    continue;
                }
                let Some(truth) = rig.to_projector(k, c) else {
                    continue;
                };
                // Only where it lights the canvas.
                if !rig.inside(k, truth)
                    || [x + u * pw, y + v * ph]
                        .iter()
                        .any(|t| !(0.0..=1.0).contains(t))
                {
                    continue;
                }
                let m = out.mesh.eval(u as f32, v as f32);
                let got = [m[0] as f64 * w as f64, m[1] as f64 * h as f64];
                let e = ((got[0] - truth[0]).powi(2) + (got[1] - truth[1]).powi(2)).sqrt();
                sum += e * e;
                n += 1;
                worst = worst.max(e);
            }
        }
        mesh.push(((sum / n.max(1) as f64).sqrt(), worst));
    }
    let (mut overlap, mut alone, mut overlap_points) = (0.0f64, 0.0f64, 0usize);
    // Each projector's drawn share at each point (None: skipped), for steps.
    const N: usize = 200;
    let mut drawn = vec![vec![None::<f64>; (N + 1) * (N + 1)]; solved.projectors.len()];
    // Up to the canvas's own edge.
    for j in 0..=N {
        for i in 0..=N {
            let q = [i as f64 / N as f64, j as f64 / N as f64];
            let c = canvas.apply(q);
            if skip(c) {
                continue;
            }
            let mut total = 0.0;
            let mut covering = 0;
            for (n, out) in solved.projectors.iter().enumerate() {
                let k = out.index;
                let (w, h) = rig.projectors[k].size;
                drawn[n][j * (N + 1) + i] = Some(0.0);
                let Some(p) = rig.to_projector(k, c) else {
                    continue;
                };
                if !rig.inside(k, p) {
                    continue;
                }
                covering += 1;
                let [x, y, pw, ph] = out.part;
                let in_part = (q[0] as f32) >= x
                    && (q[0] as f32) <= x + pw
                    && (q[1] as f32) >= y
                    && (q[1] as f32) <= y + ph;
                if in_part {
                    let s = out
                        .blend
                        .share_at((p[0] / w as f64) as f32, (p[1] / h as f64) as f32)
                        as f64;
                    total += s;
                    drawn[n][j * (N + 1) + i] = Some(s);
                }
            }
            let off = (total - 1.0).abs();
            if covering >= 2 {
                overlap = overlap.max(off);
                overlap_points += 1;
            } else if covering == 1 {
                alone = alone.max(off);
            }
        }
    }
    let mut step = 0.0f64;
    for d in &drawn {
        for j in 0..=N {
            for i in 0..=N {
                let here = d[j * (N + 1) + i];
                for (a, b) in [(i + 1, j), (i, j + 1)] {
                    if a <= N
                        && b <= N
                        && let (Some(x), Some(y)) = (here, d[b * (N + 1) + a])
                    {
                        step = step.max((x - y).abs());
                    }
                }
            }
        }
    }
    Measured {
        mesh,
        overlap,
        alone,
        overlap_points,
        folds: folded,
        step,
    }
}

fn check(m: &Measured, rms: f64, max: f64, blend: f64) {
    for (k, (r, x)) in m.mesh.iter().enumerate() {
        assert!(
            *r < rms,
            "projector {k}: RMS {r:.3} px (limit {rms}); {m:?}"
        );
        assert!(
            *x < max,
            "projector {k}: largest {x:.3} px (limit {max}); {m:?}"
        );
    }
    assert!(m.overlap_points > 100, "too few overlap points: {m:?}");
    assert!(
        m.overlap <= blend,
        "overlap sums off by {:.4}; {m:?}",
        m.overlap
    );
    assert!(m.alone <= blend, "lone sums off by {:.4}; {m:?}", m.alone);
    assert_eq!(m.folds, 0, "folded cells: {m:?}");
    assert!(
        m.step <= STEP,
        "a share steps by {:.3} (limit {STEP}); {m:?}",
        m.step
    );
}

/// The most one projector's share may change between neighbouring measured
/// points (1/200 of the canvas apart): more is a seam.
const STEP: f64 = 0.12;

/// The headline case: two 1280 × 720 projectors on a curved screen seen by
/// a 1920 × 1080 camera, through noise, gamma, vignetting, blur and black
/// level. Under 1 projector pixel RMS and 3 at most, shares summing to 1
/// within 0.02, no fold.
#[test]
fn two_projectors_on_a_curved_screen_line_up_within_a_pixel() {
    let rig = two((1920, 1080), (1280, 720), 0.025);
    let decoded = decode_all(&rig, &capture(&rig));
    let solved = solve_all(&decoded, CanvasChoice::Largest).expect("solved");
    assert_eq!(solved.projectors.len(), 2);
    let m = measure(&rig, &solved, &|_| false);
    eprintln!(
        "two projectors, 1920x1080 camera: {m:?}\n{}",
        solved.words.join("\n")
    );
    check(&m, 1.0, 3.0, 0.02);
}

/// Three across, smaller (960 × 540 camera, 640 × 360 projectors), the
/// canvas set by four corners instead of the largest rectangle.
#[test]
fn three_projectors_blend_to_one_with_corners_the_user_placed() {
    let camera = (960, 540);
    let rig = three(camera, (640, 360), 0.02);
    let decoded = decode_all(&rig, &capture(&rig));
    let quad = [[90.0, 150.0], [880.0, 145.0], [885.0, 380.0], [95.0, 385.0]];
    let solved = solve_all(&decoded, CanvasChoice::Corners(quad)).expect("solved");
    assert_eq!(solved.projectors.len(), 3);
    assert_eq!(solved.canvas, quad);
    let m = measure(&rig, &solved, &|_| false);
    eprintln!("three projectors: {m:?}\n{}", solved.words.join("\n"));
    check(&m, 1.0, 3.0, 0.02);
    // The middle one shares on both sides: its part is inside the canvas.
    let middle = &solved.projectors[1];
    assert!(
        middle.part[0] > 0.1 && middle.part[0] + middle.part[2] < 0.9,
        "{:?}",
        middle.part
    );
}

/// Something between the camera and the screen (a pole): no readings
/// there; the fit fills the hole from around it and the mesh neither folds
/// nor strays.
#[test]
fn an_occluded_patch_is_filled_and_folds_nothing() {
    let camera = (960, 540);
    let mut rig = two(camera, (640, 360), 0.02);
    let pole = [430.0, 150.0, 470.0, 380.0];
    rig.occluder = Some(pole);
    let decoded = decode_all(&rig, &capture(&rig));
    let solved = solve_all(&decoded, CanvasChoice::Largest).expect("solved");
    assert_eq!(solved.projectors.len(), 2);
    // The canvas isn't cut by the hole.
    let width = solved.canvas[1][0] - solved.canvas[0][0];
    assert!(width > 700.0, "canvas {:?}", solved.canvas);
    let m = measure(&rig, &solved, &|_| false);
    eprintln!("occluded: {m:?}");
    // Inside the hole the map is a fill, not a reading: still within 0.02.
    check(&m, 1.0, 3.0, 0.02);
    let outside = measure(&rig, &solved, &|c| {
        c[0] > pole[0] - 20.0
            && c[0] < pole[2] + 20.0
            && c[1] > pole[1] - 20.0
            && c[1] < pole[3] + 20.0
    });
    check(&outside, 1.0, 3.0, 0.02);
}

/// A projector aimed off to one side, which the camera never sees: named in
/// words, and the others are solved.
#[test]
fn a_projector_the_camera_cant_see_is_named_not_a_crash() {
    let camera = (960, 540);
    let mut rig = two(camera, (640, 360), 0.0);
    rig.projectors.push(projector(
        (640, 360),
        camera,
        [[1.3, 0.2], [1.9, 0.2], [1.9, 0.8], [1.3, 0.8]],
    ));
    rig.prepare();
    let decoded = decode_all(&rig, &capture(&rig));
    let solved = solve_all(&decoded, CanvasChoice::Largest).expect("solved");
    assert_eq!(solved.projectors.len(), 2);
    assert_eq!(solved.unseen.len(), 1);
    assert_eq!(solved.unseen[0].0, 2);
    assert!(
        solved.unseen[0]
            .1
            .contains("The camera didn't see Display 3"),
        "{}",
        solved.unseen[0].1
    );
    assert!(!solved.words.iter().any(|w| w.contains("Display 3")));
    // None seen at all: an error in words, not a panic.
    let mut dark = rig.clone();
    dark.projectors = vec![rig.projectors[2].clone()];
    dark.prepare();
    let decoded = decode_all(&dark, &capture(&dark));
    let err = solve_all(&decoded, CanvasChoice::Largest).unwrap_err();
    assert!(err.contains("The camera didn't see Display 1"), "{err}");
}

/// A light that comes on while the projectors show black (or the camera's
/// exposure jumping): there black is brighter than white, so a threshold
/// between them would be upside down. Bits read from each stripe picture
/// against its inverse aren't fooled: no reading there is wrong.
#[test]
fn black_brighter_than_white_never_flips_a_bit() {
    let camera = (960, 540);
    let mut rig = two(camera, (640, 360), 0.02);
    let lamp = [150.0, 150.0, 400.0, 380.0];
    rig.black_light = Some((lamp, 1.5));
    let captures = capture(&rig);
    // It is upside down there.
    let at = |p: Pattern, x: u32, y: u32| captures[0].frames[&p].at(x, y);
    assert!(at(Pattern::Black, 250, 250) > at(Pattern::White, 250, 250));
    let decoded = decode_all(&rig, &captures);
    let mut inside = 0;
    for s in &decoded[0].samples {
        let c = [s.cam[0] as f64, s.cam[1] as f64];
        if c[0] < lamp[0] || c[0] > lamp[2] || c[1] < lamp[1] || c[1] > lamp[3] {
            continue;
        }
        inside += 1;
        let truth = rig.to_projector(0, c).unwrap();
        // Within its own range (half of it, plus the camera pixel's reach).
        let limit = s.spread as f64 * 12f64.sqrt() / 2.0 + 1.5;
        let e = (truth[0] - s.proj[0] as f64)
            .abs()
            .max((truth[1] - s.proj[1] as f64).abs());
        assert!(
            e <= limit,
            "a reading at {c:?} is {e:.1} px off (limit {limit:.1})"
        );
    }
    assert!(inside > 10_000, "readings under the lamp: {inside}");
    let solved = solve_all(&decoded, CanvasChoice::Largest).expect("solved");
    check(&measure(&rig, &solved, &|_| false), 1.0, 3.0, 0.02);
}

/// The rig as the sequencer's camera and displays: the camera sees what the
/// displays showed a frame ago (and nothing until the upload is done).
pub(super) struct SimCamera<'a> {
    pub(super) rig: &'a Rig,
    /// The latest frame, and its number.
    pub(super) frame: RefCell<Option<(u64, Frame)>>,
}

impl Camera for SimCamera<'_> {
    fn latest(&self) -> Option<(u64, Frame)> {
        self.frame.borrow().clone()
    }
}

pub(super) struct SimDisplays {
    pub(super) showing: Cell<Option<(usize, Pattern)>>,
    pub(super) upload: Cell<u32>,
    pub(super) restored: Cell<u32>,
}

impl Displays for SimDisplays {
    fn show(&mut self, which: usize, pattern: Pattern) {
        self.showing.set(Some((which, pattern)));
        self.upload.set(1);
    }
    fn shown(&self) -> bool {
        self.upload.get() == 0
    }
    fn restore(&mut self) {
        self.showing.set(None);
        self.restored.set(self.restored.get() + 1);
    }
}

/// The whole path: the sequencer shows the patterns on simulated displays,
/// the simulated camera sees them a frame late, the frames it takes are
/// decoded and solved, and the displays are put back.
#[test]
fn the_sequencer_with_a_late_camera_captures_what_solves() {
    let camera_size = (640, 360);
    let rig = two(camera_size, (480, 270), 0.02);
    let camera = SimCamera {
        rig: &rig,
        frame: RefCell::new(None),
    };
    let mut displays = SimDisplays {
        showing: Cell::new(None),
        upload: Cell::new(0),
        restored: Cell::new(0),
    };
    let sizes: Vec<(u32, u32)> = rig.projectors.iter().map(|p| p.size).collect();
    let names = vec!["Left".to_string(), "Right".to_string()];
    let mut c = Capture::new(sizes, names, Timing::default());
    let start = Instant::now();
    // The picture before the capture: the show's, a mid grey.
    let mut before = None::<(usize, Pattern)>;
    for tick in 0..4000u64 {
        let now = start + Duration::from_millis(33 * tick);
        // The camera's frame of what was up a frame ago.
        let mut shown = vec![None; rig.projectors.len()];
        if let Some((d, p)) = before {
            shown[d] = Some(p);
        }
        let frame = if tick == 0 {
            Frame::flat(camera_size.0, camera_size.1, 128)
        } else {
            camera.rig.render(&shown, tick)
        };
        *camera.frame.borrow_mut() = Some((tick + 1, frame));
        before = displays.showing.get();
        displays.upload.set(displays.upload.get().saturating_sub(1));
        c.step(now, &camera, &mut displays);
        if c.is_over() {
            break;
        }
    }
    assert!(c.finished());
    assert_eq!(displays.restored.get(), 1);
    assert!(displays.showing.get().is_none());
    // (The finest stripes of a 480-wide projector over ~300 camera pixels
    // look the same as their inverse: the decode stops before them.)
    let decoded: Vec<Decoded> = c
        .captures
        .iter()
        .enumerate()
        .map(|(k, cap)| decode(cap, rig.projectors[k].size, &Settings::default()))
        .collect();
    let solved = solve_all(&decoded, CanvasChoice::Largest).expect("solved");
    let m = measure(&rig, &solved, &|_| false);
    eprintln!("through the sequencer: {m:?}");
    check(&m, 1.0, 3.0, 0.02);
}

/// A small solved alignment of two simulated projectors, for displays
/// `left` and `right` (the UI's tests use it too).
pub(crate) fn outcome_for(
    left: crate::show::OutputId,
    right: crate::show::OutputId,
) -> super::session::Outcome {
    let camera = (640, 360);
    let rig = two(camera, (480, 270), 0.02);
    let decoded = decode_all(&rig, &capture(&rig));
    let solved = solve_all(&decoded, CanvasChoice::Largest).expect("solved");
    super::session::Outcome {
        solved,
        still: Frame::flat(camera.0, camera.1, 0),
        displays: vec![(left, "Left".into()), (right, "Right".into())],
        decoded: decoded.into_iter().map(std::sync::Arc::new).collect(),
        stage: Vec::new(),
    }
}

/// Apply writes each display's part of one picture, its mesh and its blend
/// map (keeping its corner pin, gamma and black level, its faded edges set
/// to none); with no picture shared it makes one; nothing else changes; and
/// the show round-trips through its file.
#[test]
fn apply_writes_parts_meshes_and_blend_maps_and_nothing_else() {
    use super::session::{apply, shared_picture};
    use crate::show::{OutputId, Show};
    let mut show = Show::default();
    let left = show.outputs[0].id;
    let right = show.add_display();
    show.outputs[0].blend.right = 0.15;
    show.outputs[0].blend.black = 0.01;
    show.outputs[0].blend.gamma = 2.4;
    let outcome = outcome_for(left, right);
    let before = show.clone();
    // Not sharing a picture: one is made.
    assert_eq!(shared_picture(&show, &[left, right]), None);
    let (picture, words) = apply(&mut show, &outcome, &Default::default()).expect("applied");
    assert!(words.contains("Aligned picture"), "{words}");
    assert_eq!(show.outputs.len(), before.outputs.len() + 1);
    let pic = show.output(picture).unwrap();
    assert_eq!(pic.name, "Aligned picture");
    assert_eq!(pic.picture, Some(outcome.solved.picture));
    for (id, out) in [
        (left, &outcome.solved.projectors[0]),
        (right, &outcome.solved.projectors[1]),
    ] {
        let o = show.output(id).unwrap();
        assert_eq!(show.part_of(id).map(|p| p.display), Some(picture));
        assert_eq!(o.part_of.unwrap().area, out.part);
        assert!(
            o.mesh
                .as_ref()
                .is_some_and(|m| m.is_valid() && m.cols() == 33)
        );
        assert!(o.blend.edges_off());
        assert_eq!(o.blend.map.as_deref(), Some(&out.blend));
        let was = before.output(id).unwrap();
        assert_eq!(o.corners, was.corners);
        assert_eq!(o.blend.gamma, was.blend.gamma);
        assert_eq!(o.blend.black, was.blend.black);
    }
    // Through the file and back, the same.
    let text = serde_json::to_string(&show).unwrap();
    let back: Show = serde_json::from_str(&text).unwrap();
    assert_eq!(serde_json::to_string(&back).unwrap(), text);
    // Again, now that they share it: no new display.
    let n = show.outputs.len();
    assert_eq!(shared_picture(&show, &[left, right]), Some(picture));
    let (again, words) = apply(&mut show, &outcome, &Default::default()).expect("applied");
    assert_eq!((again, show.outputs.len()), (picture, n));
    assert!(!words.contains("new display"), "{words}");
    assert!(!words.contains("stretched"), "the same shape: {words}");
    // A shared picture of another shape is kept, and said so with the size
    // that would keep the canvas's shape.
    show.outputs
        .iter_mut()
        .find(|o| o.id == picture)
        .unwrap()
        .picture = Some((1000, 1000));
    let (_, words) = apply(&mut show, &outcome, &Default::default()).expect("applied");
    assert!(
        words.contains("1000×1000") && words.contains("stretched"),
        "{words}"
    );
    assert_eq!(show.output(picture).unwrap().picture, Some((1000, 1000)));
    // None of the displays left: refused, nothing written (no empty
    // "Aligned picture").
    let mut empty = Show::default();
    let before = serde_json::to_string(&empty).unwrap();
    let e = apply(
        &mut empty,
        &outcome_for(OutputId(900), OutputId(901)),
        &Default::default(),
    )
    .unwrap_err();
    assert!(e.contains("nothing was applied"), "{e}");
    assert_eq!(serde_json::to_string(&empty).unwrap(), before);
}

/// A projector inside another's picture (a fill-in, as for a dark corner):
/// the outer one has no overlap's edge, and its weight is in the same units
/// as the inner one's (before, it was 1 against pixels squared, and the
/// inner one took everything up to a pixel from its edge: a seam). The
/// shares sum to one and change smoothly.
#[test]
fn a_fill_in_projector_inside_another_blends_smoothly() {
    let camera = (960, 540);
    let mut rig = Rig::new(
        camera,
        vec![
            projector(
                (640, 360),
                camera,
                [[0.06, 0.08], [0.94, 0.06], [0.95, 0.92], [0.05, 0.94]],
            ),
            projector(
                (640, 360),
                camera,
                [[0.35, 0.3], [0.68, 0.32], [0.67, 0.66], [0.34, 0.65]],
            ),
        ],
    );
    rig.bow = 0.01 * camera.1 as f64;
    rig.prepare();
    let decoded = decode_all(&rig, &capture(&rig));
    let solved = solve_all(&decoded, CanvasChoice::Largest).expect("solved");
    let m = measure(&rig, &solved, &|_| false);
    eprintln!("fill-in: {m:?}");
    check(&m, 1.0, 3.0, 0.02);
}

/// Another family of distortion than the fit's (a homography plus a smooth
/// grid): the camera's lens bends lines radially and a bump pushes the
/// surface out (a Gaussian, not a polynomial). Still within a pixel.
#[test]
fn a_lens_and_a_bump_the_fit_doesnt_model_still_line_up() {
    let camera = (960, 540);
    let mut rig = two(camera, (640, 360), 0.01);
    rig.lens = -0.06;
    rig.bump = Some(([520.0, 280.0], 50.0, 5.0));
    rig.prepare();
    let decoded = decode_all(&rig, &capture(&rig));
    let solved = solve_all(&decoded, CanvasChoice::Largest).expect("solved");
    let m = measure(&rig, &solved, &|_| false);
    eprintln!("lens and bump: {m:?}");
    check(&m, 1.0, 3.0, 0.02);
}

/// Two projectors that barely overlap (about 2% of the camera's picture,
/// fewer than four points of the blend map): the result's words name the
/// narrow overlap; a wide one isn't named.
#[test]
fn a_narrow_overlap_is_named_in_the_words() {
    let camera = (960, 540);
    let mut rig = Rig::new(
        camera,
        vec![
            projector(
                (640, 360),
                camera,
                [[0.06, 0.2], [0.51, 0.2], [0.51, 0.8], [0.06, 0.8]],
            ),
            projector(
                (640, 360),
                camera,
                [[0.49, 0.2], [0.94, 0.2], [0.94, 0.8], [0.49, 0.8]],
            ),
        ],
    );
    rig.prepare();
    let decoded = decode_all(&rig, &capture(&rig));
    let solved = solve_all(&decoded, CanvasChoice::Largest).expect("solved");
    assert!(
        solved.words.iter().any(|w| w.contains("overlap is narrow")),
        "{:?}",
        solved.words
    );
    let wide = two(camera, (640, 360), 0.0);
    let decoded = decode_all(&wide, &capture(&wide));
    let solved = solve_all(&decoded, CanvasChoice::Largest).expect("solved");
    assert!(
        !solved.words.iter().any(|w| w.contains("narrow")),
        "{:?}",
        solved.words
    );
}

/// A mesh with a point that isn't a number is folded, whatever turned first.
#[test]
fn a_mesh_that_isnt_numbers_is_folded() {
    let mut m = crate::mesh::Mesh::grid(5, 5);
    *m.point_mut(2, 2) = [f32::NAN, 0.5];
    assert!(folds(&m, 1.0) > 0);
    let mut m = crate::mesh::Mesh::grid(5, 5);
    *m.point_mut(0, 0) = [f32::NAN, f32::NAN];
    assert!(folds(&m, 1.0) > 0);
}
