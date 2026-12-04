//! Camera alignment in 3D: each projector's place and lens on the 3D stage
//! from what the alignment camera saw (disguise's OmniCal job), the bridge
//! between the 2D capture (`decode`: per camera pixel, the projector pixel
//! that lit it) and the line-up solver (`calib`: from room points and the
//! projector pixels on them, the projector's pose and lens).
//!
//! 1. **Where the camera is** (`solve_camera`): the operator matches at
//!    least four corners of the stage's screens to where they are in the
//!    camera's still (`projector::AlignCamera::points`, kept as a line-up
//!    keeps its points), and the camera is solved as if it were a
//!    projector: the same pinhole sum, its picture the "pixels". Its throw
//!    (its field of view) is worked out from six or more points not on one
//!    flat surface; else it is as entered. Its shift is never freed (a
//!    camera's lens is centred, near enough), so a few points pin it down.
//! 2. **Camera pixel → room point** (`correspondences`): on a grid of camera
//!    pixels, each node's projector pixel is a local affine fit of the
//!    decoded samples around it (sub-pixel from many quantised readings; a
//!    poor fit is a fold or a depth edge, left out), and the camera's ray
//!    through the node meets the stage's screens (`Screens`, the screens'
//!    triangles as the scene places them, turned into the room once) at a
//!    room point. A node whose ray meets nothing, meets its screen at a
//!    grazing angle, or whose neighbours' rays meet another screen or a
//!    surface turned another way (an edge, a crease) is left out.
//! 3. **Per projector** (`place`): those room points and projector pixels
//!    (at most `Settings::most`, spread over the grid) solved by
//!    `calib::solve` from where the projector stands, then refitted with the
//!    points far off left out (`trim`: a trimmed refit, for the reflections,
//!    stray light and misread stripes a camera sees, which the solver's own
//!    leave-one-out, made for a handful of clicked points, can't take).
//!    Refused, or too few points, it is left as it was, in words.
//! 4. **Apply** (`apply`): each placed projector's placement and lens as
//!    line-up's Done writes them, its line-up's `before` kept (*Back to
//!    before line-up*), its `solved` marked `from_camera`; the camera kept
//!    (`Stage3d::camera`). One undo step (an `Action`).
//!
//! Pure: no GPU, UI, files or clock. Tried only in simulation
//! (`sim3d`, `place_tests.rs`): a pinhole camera, no lens distortion.

use super::decode::Decoded;
use crate::calib::linalg::{self, V3};
use crate::calib::{self, Freedom, LensFit, LensPart, Note, Pose, Problem, Refusal, RoomPoint};
use crate::calib::{Rung, Solution};
use crate::render3d::Scene;
use crate::show::Show;
use crate::stage3d::projector::{AlignCamera, Before, Lens, LinePoint, Projector, ProjectorId};
use crate::stage3d::{Stage3d, SurfaceId};
use std::sync::Arc;

/// The camera's field of view across when nothing better is known
/// (degrees): an ordinary webcam's or a zoom lens's wide end.
pub const DEFAULT_FOV: f64 = 60.0;
/// The fewest points a projector is placed from.
pub const MIN_POINTS: usize = 12;
/// A trimmed refit leaves out points this many times the median error off,
/// and never one within `TRIM_FLOOR_PX`.
const TRIM_TIMES: f64 = 3.0;
const TRIM_FLOOR_PX: f64 = 1.5;
/// How many refits at most.
const TRIM_ROUNDS: usize = 4;

/// The throw (distance per width) of a lens `fov` degrees across.
pub fn throw_for_fov(fov: f64) -> f64 {
    let f = if fov.is_finite() { fov } else { DEFAULT_FOV };
    // (Constant bounds: a lens 1° to 170° across.)
    1.0 / (2.0 * (f.clamp(1.0, 170.0).to_radians() / 2.0).tan())
}

/// The field of view across (degrees) of a lens of throw `throw`.
pub fn fov_of(throw: f64) -> f64 {
    (2.0 * (0.5 / throw.max(1e-6)).atan()).to_degrees()
}

// ---------------------------------------------------------------- screens

/// One triangle in the room.
#[derive(Clone, Copy, Debug)]
struct Tri {
    a: V3,
    e1: V3,
    e2: V3,
}

/// One part of the scene: its screen, box and triangles.
#[derive(Clone, Debug)]
struct Group {
    surface: SurfaceId,
    part: usize,
    lo: V3,
    hi: V3,
    tris: std::ops::Range<usize>,
}

/// The stage's screens as the scene places them, their triangles turned into
/// the room once (in f64), for casting many rays: `render3d::pick`'s sum
/// (Möller–Trumbore, both faces), without turning the mesh again each ray.
/// The venue isn't in it: light the camera sees is on a screen.
#[derive(Clone, Debug, Default)]
pub struct Screens {
    tris: Vec<Tri>,
    groups: Vec<Group>,
}

/// Where a ray met a screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenHit {
    pub point: V3,
    /// Metres along the ray.
    pub distance: f64,
    /// The face, one long, turned towards where the ray came from.
    pub normal: V3,
    pub surface: SurfaceId,
    /// The scene part (a facet, a piece).
    pub part: usize,
}

impl Screens {
    /// The screens of `scene` (the parts with a screen that aren't lit: the
    /// venue and the projectors' bodies are left out).
    pub fn of(scene: &Scene) -> Screens {
        let mut out = Screens::default();
        for (i, part) in scene.parts.iter().enumerate() {
            let Some(surface) = part.surface else {
                continue;
            };
            if part.lit {
                continue;
            }
            let m = &part.transform;
            let world: Vec<V3> = part
                .mesh
                .positions
                .iter()
                .map(|p| {
                    let p = p.map(|v| v as f64);
                    [0, 1, 2].map(|r| {
                        m[0][r] as f64 * p[0]
                            + m[1][r] as f64 * p[1]
                            + m[2][r] as f64 * p[2]
                            + m[3][r] as f64
                    })
                })
                .collect();
            let first = out.tris.len();
            let mut lo = [f64::INFINITY; 3];
            let mut hi = [f64::NEG_INFINITY; 3];
            for t in part.mesh.indices.as_chunks::<3>().0 {
                let (Some(a), Some(b), Some(c)) = (
                    world.get(t[0] as usize),
                    world.get(t[1] as usize),
                    world.get(t[2] as usize),
                ) else {
                    continue;
                };
                if ![a, b, c].iter().all(|p| p.iter().all(|v| v.is_finite())) {
                    continue;
                }
                for p in [a, b, c] {
                    for k in 0..3 {
                        lo[k] = lo[k].min(p[k]);
                        hi[k] = hi[k].max(p[k]);
                    }
                }
                out.tris.push(Tri {
                    a: *a,
                    e1: linalg::sub(*b, *a),
                    e2: linalg::sub(*c, *a),
                });
            }
            if out.tris.len() > first {
                out.groups.push(Group {
                    surface,
                    part: i,
                    lo,
                    hi,
                    tris: first..out.tris.len(),
                });
            }
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.tris.is_empty()
    }

    /// Every corner of the screens' boxes (for a first guess of the camera).
    fn bounds(&self) -> Option<(V3, V3)> {
        let mut it = self.groups.iter();
        let g = it.next()?;
        let (mut lo, mut hi) = (g.lo, g.hi);
        for g in it {
            for k in 0..3 {
                lo[k] = lo[k].min(g.lo[k]);
                hi[k] = hi[k].max(g.hi[k]);
            }
        }
        Some((lo, hi))
    }

    /// The nearest screen the ray from `origin` along `dir` (one long) meets.
    pub fn hit(&self, origin: V3, dir: V3) -> Option<ScreenHit> {
        let mut best: Option<(f64, usize, usize)> = None;
        for (gi, g) in self.groups.iter().enumerate() {
            let within = best.map_or(f64::INFINITY, |b| b.0);
            if !meets_box(origin, dir, g.lo, g.hi, within) {
                continue;
            }
            for ti in g.tris.clone() {
                if let Some(d) = meets_triangle(origin, dir, &self.tris[ti])
                    && best.is_none_or(|b| d < b.0)
                {
                    best = Some((d, gi, ti));
                }
            }
        }
        let (d, gi, ti) = best?;
        let t = &self.tris[ti];
        let n = linalg::unit(linalg::cross(t.e1, t.e2))?;
        let n = if linalg::dot(n, dir) <= 0.0 {
            n
        } else {
            linalg::scale(n, -1.0)
        };
        let g = &self.groups[gi];
        Some(ScreenHit {
            point: linalg::add(origin, linalg::scale(dir, d)),
            distance: d,
            normal: n,
            surface: g.surface,
            part: g.part,
        })
    }
}

/// Whether the ray meets the box nearer than `within` (the slab test).
fn meets_box(o: V3, d: V3, lo: V3, hi: V3, within: f64) -> bool {
    let (mut a, mut b) = (0.0f64, within);
    for i in 0..3 {
        if d[i].abs() < 1e-15 {
            if o[i] < lo[i] - 1e-9 || o[i] > hi[i] + 1e-9 {
                return false;
            }
            continue;
        }
        let (mut t0, mut t1) = ((lo[i] - o[i]) / d[i], (hi[i] - o[i]) / d[i]);
        if t0 > t1 {
            std::mem::swap(&mut t0, &mut t1);
        }
        a = a.max(t0);
        b = b.min(t1);
        if a > b + 1e-9 {
            return false;
        }
    }
    true
}

/// Möller–Trumbore, both faces: how far along the ray it meets the triangle.
fn meets_triangle(o: V3, d: V3, t: &Tri) -> Option<f64> {
    let p = linalg::cross(d, t.e2);
    let det = linalg::dot(t.e1, p);
    if !det.is_finite() || det.abs() < 1e-15 {
        return None;
    }
    let inv = 1.0 / det;
    let s = linalg::sub(o, t.a);
    let u = linalg::dot(s, p) * inv;
    if !(-1e-12..=1.0 + 1e-12).contains(&u) {
        return None;
    }
    let q = linalg::cross(s, t.e1);
    let v = linalg::dot(d, q) * inv;
    if v < -1e-12 || u + v > 1.0 + 1e-12 {
        return None;
    }
    let dist = linalg::dot(t.e2, q) * inv;
    (dist > 1e-9 && dist.is_finite()).then_some(dist)
}

// ---------------------------------------------------------------- the camera

/// A camera in the room: where it is, its lens (in a projector's terms) and
/// its picture's size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraFix {
    pub pose: Pose,
    pub lens: LensFit,
    pub pixels: (u32, u32),
}

impl CameraFix {
    /// The ray through picture point `px` (pixels): its start and direction.
    pub fn ray(&self, px: [f64; 2]) -> Option<(V3, V3)> {
        calib::ray(&self.pose, &self.lens, self.pixels, px)
    }

    /// Where room point `x` is in its picture (pixels); None behind it.
    pub fn project(&self, x: V3) -> Option<[f64; 2]> {
        calib::project_pose(&self.pose, &self.lens, self.pixels, x)
    }

    /// Its field of view across (degrees).
    pub fn fov(&self) -> f64 {
        fov_of(self.lens.throw)
    }

    /// A camera of `pixels` with field of view `fov`, at `pose`.
    pub fn new(pose: Pose, fov: f64, pixels: (u32, u32)) -> CameraFix {
        CameraFix {
            pose,
            lens: LensFit {
                throw: throw_for_fov(fov),
                shift: [0.0; 2],
                aspect: pixels.0.max(1) as f64 / pixels.1.max(1) as f64,
            },
            pixels,
        }
    }

    /// The camera the stage keeps, for a picture of `pixels` (None until it
    /// has been found).
    pub fn kept(cam: &AlignCamera, pixels: (u32, u32)) -> Option<CameraFix> {
        let placement = cam.placement?;
        let lens = cam.lens.clone().unwrap_or_default();
        Some(CameraFix {
            pose: Pose::of(&placement),
            lens: LensFit {
                throw: lens.throw() as f64,
                shift: lens.shift().map(|v| v as f64),
                aspect: pixels.0.max(1) as f64 / pixels.1.max(1) as f64,
            },
            pixels,
        })
    }

    /// Its lens as the stage keeps it.
    pub fn kept_lens(&self) -> Lens {
        Lens {
            throw: self.lens.throw as f32,
            shift: self.lens.shift.map(|v| v as f32),
            ..Lens::default()
        }
    }
}

/// A turn (yaw, pitch; degrees) that points the lens's −Z along `d`.
fn facing(d: V3) -> (f64, f64) {
    let d = linalg::unit(d).unwrap_or([0.0, 0.0, -1.0]);
    let yaw = (-d[0]).atan2(-d[2]).to_degrees();
    let pitch = d[1].clamp(-1.0, 1.0).asin().to_degrees();
    (yaw, pitch)
}

/// A first guess of where the camera is, when nothing better is known: in
/// front of the screens (the way they face, on average), far enough back to
/// see them all with a lens `DEFAULT_FOV` across, looking at their middle.
/// The operator moves the corners from there.
pub fn first_guess(stage: &Stage3d, screens: &Screens, pixels: (u32, u32)) -> Option<CameraFix> {
    let (lo, hi) = screens.bounds()?;
    let middle = linalg::scale(linalg::add(lo, hi), 0.5);
    let radius = (linalg::norm(linalg::sub(hi, lo)) / 2.0).max(0.5);
    let mut front = [0.0; 3];
    for s in stage.surfaces.iter().filter(|s| s.visible) {
        let p = Pose::of(&s.placement);
        let z = linalg::mul_v(&p.turn(), [0.0, 0.0, 1.0]);
        front = linalg::add(front, z);
    }
    let front = linalg::unit(front).unwrap_or([0.0, 0.0, 1.0]);
    let back = radius / (DEFAULT_FOV.to_radians() / 2.0 * 0.85).tan();
    let position = linalg::add(middle, linalg::scale(front, back));
    let (yaw, pitch) = facing(linalg::sub(middle, position));
    Some(CameraFix::new(
        Pose {
            position,
            yaw,
            pitch,
            roll: 0.0,
        },
        DEFAULT_FOV,
        pixels,
    ))
}

/// The stage's corners the operator can match in the camera's picture: each
/// visible screen's mesh corners (in its own frame, as a line-up keeps a
/// point), from `corners`.
pub fn stage_corners(
    stage: &Stage3d,
    corners: &dyn Fn(&crate::stage3d::SurfaceShape) -> Vec<[f32; 3]>,
) -> Vec<LinePoint> {
    let mut out = Vec::new();
    for s in stage.surfaces.iter().filter(|s| s.visible) {
        for c in corners(&s.shape) {
            out.push(LinePoint::on_screen(s.id, c, [0.0; 2]));
        }
    }
    out
}

/// The camera solved from its points: where it is and its lens.
#[derive(Clone, Debug, PartialEq)]
pub struct CameraSolved {
    pub camera: CameraFix,
    pub solution: Solution,
}

/// Solve the camera from `cam`'s points (in a picture of `pixels`), from
/// `guess` (its place and lens as last known or first guessed). Its throw is
/// worked out where the points allow (six or more, not on one flat
/// surface), else it is `guess`'s; its shift is kept at `guess`'s.
pub fn solve_camera(
    stage: &Stage3d,
    cam: &AlignCamera,
    pixels: (u32, u32),
    guess: &CameraFix,
) -> Result<CameraSolved, Refusal> {
    let scale = if cam.pixels.0 > 0 && cam.pixels.1 > 0 && cam.pixels != pixels {
        [
            pixels.0 as f64 / cam.pixels.0 as f64,
            pixels.1 as f64 / cam.pixels.1 as f64,
        ]
    } else {
        [1.0, 1.0]
    };
    let lu = crate::stage3d::projector::LineUp {
        points: cam.points.clone(),
        pixels,
        ..Default::default()
    };
    let mut points = calib::room_points(stage, &lu)?;
    for p in &mut points {
        p.pixel = [p.pixel[0] * scale[0], p.pixel[1] * scale[1]];
    }
    let lens = LensFit {
        aspect: pixels.0.max(1) as f64 / pixels.1.max(1) as f64,
        ..guess.lens
    };
    let problem = Problem {
        points,
        pixels,
        lens,
        start: Some(guess.pose),
        free: Freedom {
            throw: true,
            shift: false,
            aspect: false,
        },
        key: 0,
    };
    let solution = calib::solve(&problem)?;
    Ok(CameraSolved {
        camera: CameraFix {
            pose: solution.pose,
            lens: solution.lens,
            pixels,
        },
        solution,
    })
}

fn px(v: f64) -> String {
    if v < 10.0 {
        format!("{v:.1}")
    } else {
        format!("{v:.0}")
    }
}

impl CameraSolved {
    /// How well the camera's place fits its points, and its lens, in words.
    pub fn words(&self) -> String {
        let s = &self.solution;
        let mut w: Vec<String> = Vec::new();
        if let Some(o) = s.worst {
            w.push(format!(
                "Point {} is {} px off: is it on the right corner? Without it the others agree \
                 to within {} px.",
                o.point + 1,
                px(o.off_px),
                px(o.rest_px.max(0.05))
            ));
        } else if s.max_px < 0.5 {
            w.push("The camera's place fits its points to within half a pixel.".into());
        } else {
            w.push(format!(
                "The camera's place fits its points to within about {} pixels.",
                px(s.max_px)
            ));
        }
        if s.rung >= Rung::Throw {
            w.push(format!(
                "Worked out its field of view from them: {:.1}° across.",
                self.camera.fov()
            ));
        } else {
            w.push(format!(
                "Using the field of view entered: {:.1}° across.",
                self.camera.fov()
            ));
        }
        for n in &s.notes {
            match n {
                Note::Flat => w.push(
                    "These points are all on one flat surface, so the camera's field of view \
                     can't be worked out from them: enter it (its lens, or measured), or add \
                     points on a screen turned another way. A wrong one moves every projector."
                        .into(),
                ),
                Note::TooFewFor { .. } => w.push(
                    "With six points or more, not all on one flat surface, NewQ works out its \
                     field of view too."
                        .into(),
                ),
                Note::Unsure { .. } | Note::AtLimit { .. } => w.push(
                    "The points don't pin its field of view down, so it is as entered: spread \
                     them wider and deeper."
                        .into(),
                ),
                Note::CantTellWhich => w.push(
                    "With four points one in the wrong place can't be told from the others: add \
                     another."
                        .into(),
                ),
                Note::ShiftMayBeWrong | Note::Unknown => {}
            }
        }
        w.join(" ")
    }
}

/// Why the camera couldn't be placed, in words.
pub fn camera_refusal_words(r: &Refusal) -> String {
    match r {
        Refusal::TooFew { have } => format!(
            "The camera's place needs at least four corners matched in its picture; there {} \
             {have}.",
            if *have == 1 { "is" } else { "are" }
        ),
        Refusal::NoPicture => "The camera's picture has no size yet.".into(),
        Refusal::Behind => "No place for the camera has all the corners in front of it: check \
                            each is matched to the right corner."
            .into(),
        Refusal::Mirrored => "The corners fit the camera's picture flipped left to right: is it \
                              set to mirror its picture? Turn that off."
            .into(),
        other => other.words(),
    }
}

// ---------------------------------------------------------------- pairs

/// How the camera's readings are turned into points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    /// Camera pixels between the grid's nodes.
    pub step: u32,
    /// A node's window reaches this many camera pixels each way (its
    /// neighbours' rays are this far off too).
    pub half: u32,
    /// The share of a window's pixels that must have a reading.
    pub fill: f64,
    /// A ray meeting its screen at a smaller cosine than this is grazing.
    pub grazing: f64,
    /// Neighbouring rays' faces turned more than this apart (cosine) are
    /// an edge or a crease.
    pub crease: f64,
    /// At most this many points per projector go to the solver.
    pub most: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            step: 6,
            half: 3,
            fill: 0.6,
            // 75°.
            grazing: 0.26,
            // 6°.
            crease: 0.9945,
            most: 400,
        }
    }
}

/// What a projector's readings gave.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Found {
    /// Room point and projector pixel (`RoomPoint`), with its screen.
    pub points: Vec<(RoomPoint, SurfaceId)>,
    /// Grid nodes with a good reading.
    pub read: usize,
    /// Of those, whose ray met no screen.
    pub missed: usize,
    /// Met a screen at a grazing angle.
    pub grazing: usize,
    /// Near an edge, a crease or another screen (or the fit was poor there).
    pub edges: usize,
    /// How many there were before thinning to `Settings::most`.
    pub all: usize,
}

/// Least squares of `v ≈ a + b·dx + c·dy` over `rows` (dx, dy, v, weight):
/// `a` and the RMS left.
fn affine(rows: &[(f64, f64, [f64; 2], f64)]) -> Option<([f64; 2], f64)> {
    let mut m = [[0.0; 3]; 3];
    let mut r = [[0.0; 3]; 2];
    for &(x, y, v, w) in rows {
        let f = [1.0, x, y];
        for i in 0..3 {
            for j in 0..3 {
                m[i][j] += w * f[i] * f[j];
            }
            for k in 0..2 {
                r[k][i] += w * f[i] * v[k];
            }
        }
    }
    let inv = linalg::inverse(&m)?;
    let coef = [linalg::mul_v(&inv, r[0]), linalg::mul_v(&inv, r[1])];
    let mut sum = 0.0;
    for &(x, y, v, _) in rows {
        for k in 0..2 {
            let e = coef[k][0] + coef[k][1] * x + coef[k][2] * y - v[k];
            sum += e * e;
        }
    }
    let rms = (sum / rows.len().max(1) as f64).sqrt();
    Some(([coef[0][0], coef[1][0]], rms))
}

/// From projector `d`'s readings, seen by `camera`, room points on `screens`
/// paired with the projector pixels that light them (the module's step 2).
pub fn correspondences(d: &Decoded, camera: &CameraFix, screens: &Screens, s: &Settings) -> Found {
    let mut out = Found::default();
    let (cw, ch) = d.camera;
    if cw == 0 || ch == 0 || d.samples.is_empty() {
        return out;
    }
    // The decode's camera pixels in the solved camera's (the same frame,
    // unless it was opened at another size since).
    let to_cam = [
        camera.pixels.0 as f64 / cw as f64,
        camera.pixels.1 as f64 / ch as f64,
    ];
    let mut grid: Vec<Option<([f32; 2], f32)>> = vec![None; (cw * ch) as usize];
    for sm in &d.samples {
        let (x, y) = (sm.cam[0].floor() as i64, sm.cam[1].floor() as i64);
        if x >= 0 && y >= 0 && (x as u32) < cw && (y as u32) < ch {
            grid[(y as u32 * cw + x as u32) as usize] = Some((sm.proj, sm.spread));
        }
    }
    let (pw, ph) = (d.projector.0 as f64, d.projector.1 as f64);
    let step = s.step.max(1);
    let half = s.half.max(1) as i64;
    let need = (s.fill * ((2 * half + 1) * (2 * half + 1)) as f64).ceil() as usize;
    let mut rows = Vec::new();
    let mut y = half as u32;
    while (y as i64) + half < ch as i64 {
        let mut x = half as u32;
        while (x as i64) + half < cw as i64 {
            rows.clear();
            let mut spread2 = 0.0;
            for dy in -half..=half {
                for dx in -half..=half {
                    let i = ((y as i64 + dy) as u32 * cw + (x as i64 + dx) as u32) as usize;
                    if let Some((p, sp)) = grid[i] {
                        let sp = sp as f64;
                        spread2 += sp * sp;
                        rows.push((
                            dx as f64,
                            dy as f64,
                            [p[0] as f64, p[1] as f64],
                            1.0 / (sp * sp + 1.0 / 12.0),
                        ));
                    }
                }
            }
            let here = (x, y);
            x += step;
            if rows.len() < need {
                continue;
            }
            let Some((proj, rms)) = affine(&rows) else {
                continue;
            };
            out.read += 1;
            // A quantised reading is off by its spread: a fit much worse is
            // two surfaces (a fold, an edge) or a misread.
            let spread = (spread2 / rows.len() as f64).sqrt();
            if rms > 2.0 * spread + 0.5 {
                out.edges += 1;
                continue;
            }
            if !(proj[0] >= 0.0 && proj[1] >= 0.0 && proj[0] <= pw && proj[1] <= ph) {
                continue;
            }
            let c = [
                (here.0 as f64 + 0.5) * to_cam[0],
                (here.1 as f64 + 0.5) * to_cam[1],
            ];
            match meet(camera, screens, c, half as f64 * to_cam[0], s) {
                Meet::Point(h) => out.points.push((RoomPoint::new(h.point, proj), h.surface)),
                Meet::Nothing => out.missed += 1,
                Meet::Grazing => out.grazing += 1,
                Meet::Edge => out.edges += 1,
            }
        }
        y += step;
    }
    out.all = out.points.len();
    // Two points at one projector pixel or one spot on the screen (a camera
    // much finer than the projector) tell the solver nothing more and are
    // refused by it as the same: the first is kept.
    // (Found through a grid of projector pixels: neighbours only.)
    let mut cells: std::collections::HashMap<(i64, i64), Vec<usize>> = Default::default();
    let mut kept: Vec<(RoomPoint, SurfaceId)> = Vec::with_capacity(out.points.len());
    for p in std::mem::take(&mut out.points) {
        let cell = (p.0.pixel[0].floor() as i64, p.0.pixel[1].floor() as i64);
        let twin = (-1..=1).any(|dx| {
            (-1..=1).any(|dy| {
                cells.get(&(cell.0 + dx, cell.1 + dy)).is_some_and(|ks| {
                    ks.iter().any(|&k| {
                        let k = &kept[k].0;
                        (k.pixel[0] - p.0.pixel[0]).hypot(k.pixel[1] - p.0.pixel[1]) < 0.75
                            || linalg::norm(linalg::sub(k.world, p.0.world)) < 2e-3
                    })
                })
            })
        });
        if !twin {
            cells.entry(cell).or_default().push(kept.len());
            kept.push(p);
        }
    }
    out.points = kept;
    if out.points.len() > s.most.max(1) {
        // Every k-th, in the grid's order: spread over the whole picture.
        let k = out.points.len() as f64 / s.most.max(1) as f64;
        let n = out.points.len();
        out.points = (0..s.most.max(1))
            .map(|i| out.points[((i as f64 * k) as usize).min(n - 1)].clone())
            .collect();
    }
    out
}

enum Meet {
    Point(ScreenHit),
    Nothing,
    Grazing,
    Edge,
}

/// The camera's ray through `c` on the screens, if it is a good point: not
/// grazing, and its neighbours `reach` pixels each way on the same screen,
/// turned the same way, the point between them.
fn meet(camera: &CameraFix, screens: &Screens, c: [f64; 2], reach: f64, s: &Settings) -> Meet {
    let Some((o, d)) = camera.ray(c) else {
        return Meet::Nothing;
    };
    let Some(h) = screens.hit(o, d) else {
        return Meet::Nothing;
    };
    if linalg::dot(h.normal, d).abs() < s.grazing {
        return Meet::Grazing;
    }
    let around = |dx: f64, dy: f64| {
        let (o, d) = camera.ray([c[0] + dx, c[1] + dy])?;
        screens.hit(o, d)
    };
    for (a, b) in [
        (around(-reach, 0.0), around(reach, 0.0)),
        (around(0.0, -reach), around(0.0, reach)),
    ] {
        let (Some(a), Some(b)) = (a, b) else {
            return Meet::Edge;
        };
        for n in [&a, &b] {
            if n.surface != h.surface || linalg::dot(n.normal, h.normal) < s.crease {
                return Meet::Edge;
            }
        }
        let mid = linalg::scale(linalg::add(a.point, b.point), 0.5);
        let apart = linalg::norm(linalg::sub(a.point, b.point));
        if linalg::norm(linalg::sub(mid, h.point)) > 0.05 * apart + 1e-4 {
            return Meet::Edge;
        }
    }
    Meet::Point(h)
}

// ---------------------------------------------------------------- the solve

/// Which points a trimmed refit keeps: those within `TRIM_TIMES` the median
/// error (and all within `TRIM_FLOOR_PX`). A point with no error (switched
/// off, behind) isn't kept.
pub fn trim(residuals: &[Option<f64>]) -> Vec<bool> {
    let mut e: Vec<f64> = residuals.iter().flatten().copied().collect();
    if e.is_empty() {
        return vec![false; residuals.len()];
    }
    e.sort_by(|a, b| a.total_cmp(b));
    let median = e[e.len() / 2];
    let cut = (TRIM_TIMES * median).max(TRIM_FLOOR_PX);
    residuals
        .iter()
        .map(|r| r.is_some_and(|v| v <= cut))
        .collect()
}

/// A solve from many points: `calib::solve`, then refits with the points
/// `trim` leaves out switched off, until none more go (`TRIM_ROUNDS` at
/// most), each from the last answer.
#[derive(Clone, Debug, PartialEq)]
pub struct Robust {
    pub solution: Solution,
    /// Points used in the end, and left out.
    pub used: usize,
    pub dropped: usize,
}

pub fn solve_robust(mut problem: Problem) -> Result<Robust, Refusal> {
    let mut solution = calib::solve(&problem)?;
    for _ in 0..TRIM_ROUNDS {
        let keep = trim(&solution.residuals);
        let mut changed = false;
        for (p, k) in problem.points.iter_mut().zip(&keep) {
            if p.on && !k {
                p.on = false;
                changed = true;
            }
        }
        if !changed {
            break;
        }
        problem.start = Some(solution.pose);
        solution = calib::solve(&problem)?;
    }
    let used = problem.points.iter().filter(|p| p.on).count();
    Ok(Robust {
        solution,
        used,
        dropped: problem.points.len() - used,
    })
}

/// A projector to place: as it stands in the show, its display's name and
/// what the camera read of it.
#[derive(Clone, Debug)]
pub struct Target {
    pub projector: Projector,
    pub decoded: Arc<Decoded>,
}

/// A projector placed.
#[derive(Clone, Debug, PartialEq)]
pub struct PlacedOk {
    pub solution: Solution,
    pub used: usize,
    pub dropped: usize,
    /// The points found before thinning.
    pub found: usize,
    /// How far off (RMS pixels) the same points were where it stood.
    pub before_px: Option<f64>,
    /// How far it moves (metres) and turns (degrees).
    pub moved_m: f64,
    pub turned_deg: f64,
    /// The lens before.
    pub lens_before: LensFit,
}

/// What became of a projector.
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub id: ProjectorId,
    pub name: String,
    pub result: Result<PlacedOk, String>,
}

/// Place one projector (the module's step 3).
pub fn place(t: &Target, camera: &CameraFix, screens: &Screens, s: &Settings) -> Placed {
    let p = &t.projector;
    let d = &t.decoded;
    let fail = |why: String| Placed {
        id: p.id,
        name: p.name.clone(),
        result: Err(why),
    };
    if d.samples.is_empty() {
        return fail(if d.seen < 0.001 {
            "the camera didn't see its light at all.".into()
        } else {
            "the camera saw its light but couldn't read its stripes.".into()
        });
    }
    let found = correspondences(d, camera, screens, s);
    if found.points.is_empty() {
        return fail(if found.read > 0 && found.missed * 2 >= found.read {
            "its light the camera saw isn't on any screen of the 3D stage (is the camera's \
             place right, and are the screens where they stand in the room?)."
                .into()
        } else {
            "the camera didn't see its light on any screen of the 3D stage.".into()
        });
    }
    if found.points.len() < MIN_POINTS {
        return fail(format!(
            "the camera found only {} points of its light on the screens: too few to place it.",
            found.points.len()
        ));
    }
    let pixels = d.projector;
    let points: Vec<RoomPoint> = found.points.iter().map(|(r, _)| r.clone()).collect();
    let problem = Problem::new(p, pixels, points);
    let lens_before = problem.lens;
    let before = Pose::of(&p.placement);
    let before_px = {
        let mut sum = 0.0;
        let mut all = true;
        for r in &problem.points {
            match calib::project_pose(&before, &lens_before, pixels, r.world) {
                Some(q) => sum += (q[0] - r.pixel[0]).powi(2) + (q[1] - r.pixel[1]).powi(2),
                None => all = false,
            }
        }
        all.then(|| (sum / problem.points.len() as f64).sqrt())
    };
    let robust = match solve_robust(problem) {
        Ok(r) => r,
        Err(r) => return fail(projector_refusal_words(&r)),
    };
    if robust.used < MIN_POINTS {
        return fail(format!(
            "only {} of the points the camera found agree with each other: too few to place it.",
            robust.used
        ));
    }
    let sol = robust.solution;
    let moved_m = linalg::norm(linalg::sub(sol.pose.position, before.position));
    let turned_deg = linalg::angle_between(&before.turn(), &sol.pose.turn()).to_degrees();
    Placed {
        id: p.id,
        name: p.name.clone(),
        result: Ok(PlacedOk {
            solution: sol,
            used: robust.used,
            dropped: robust.dropped,
            found: found.all,
            before_px,
            moved_m,
            turned_deg,
            lens_before,
        }),
    }
}

/// Place every target (each on its own; the order kept).
pub fn place_all(
    targets: &[Target],
    camera: &CameraFix,
    screens: &Screens,
    s: &Settings,
) -> Vec<Placed> {
    targets
        .iter()
        .map(|t| place(t, camera, screens, s))
        .collect()
}

/// Why a projector couldn't be placed from the camera's points, in words.
fn projector_refusal_words(r: &Refusal) -> String {
    match r {
        Refusal::Behind => "no place for it has the points the camera found in front of it \
                            (is the camera's place right?)."
            .into(),
        Refusal::Mirrored => "its picture fits flipped left to right: is it set to rear \
                              projection, or going through a mirror?"
            .into(),
        Refusal::InALine | Refusal::InALineInPicture => {
            "the points the camera found of its light are all in one line.".into()
        }
        _ => {
            let w = r.words();
            format!("{}{}", w[..1].to_lowercase(), &w[1..])
        }
    }
}

fn group_thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

impl Placed {
    /// What was found, in words: the figures before and after, what of the
    /// lens was worked out, how far it moves; or why it is left as it was.
    pub fn words(&self) -> String {
        let ok = match &self.result {
            Err(why) => return format!("{}: {why} It is left as it was.", self.name),
            Ok(ok) => ok,
        };
        let s = &ok.solution;
        let mut w = vec![format!(
            "{}: placed from {} points the camera found, to within about {} px (worst {}).",
            self.name,
            group_thousands(ok.used),
            px(s.rms_px),
            px(s.max_px)
        )];
        if let Some(b) = ok.before_px {
            w.push(format!("Where it stood it was {} px off.", px(b)));
        }
        if ok.dropped > 0 {
            w.push(format!(
                "{} points that disagreed were left out.",
                group_thousands(ok.dropped)
            ));
        }
        w.push(s.lens_words());
        for n in &s.notes {
            let says = match n {
                Note::Flat => Some(
                    "Its light is all on one flat surface, so its lens can't be worked out from \
                     it: it is as entered."
                        .to_string(),
                ),
                Note::Unsure { part } | Note::AtLimit { part } => Some(format!(
                    "Its {} isn't pinned down by what the camera saw, so it is as entered.",
                    part_words(*part)
                )),
                Note::ShiftMayBeWrong => Some(
                    "If its lens is shifted, enter roughly how much: a wrong shift moves where \
                     it seems to be."
                        .to_string(),
                ),
                Note::TooFewFor { .. } | Note::CantTellWhich | Note::Unknown => None,
            };
            if let Some(says) = says {
                w.push(says);
            }
        }
        w.push(format!(
            "It moves {:.0} cm and turns {:.1}°.",
            ok.moved_m * 100.0,
            ok.turned_deg
        ));
        w.join(" ")
    }
}

fn part_words(p: LensPart) -> &'static str {
    p.words()
}

/// Write what was placed into the show: each placed projector's placement
/// and lens (as line-up's Done does), its line-up's `before` kept (the first
/// one stays), its `solved` from the camera; and the camera (`Stage3d::camera`).
/// A projector left as it was, or gone from the show, is untouched. Returns
/// the words; Err (and nothing written) when none was placed.
pub fn apply(show: &mut Show, camera: &AlignCamera, placed: &[Placed]) -> Result<String, String> {
    let mut done = Vec::new();
    let mut left = Vec::new();
    for pl in placed {
        let Ok(ok) = &pl.result else {
            left.push(pl.name.clone());
            continue;
        };
        let Some(p) = show.projector_mut(pl.id) else {
            left.push(pl.name.clone());
            continue;
        };
        let sol = &ok.solution;
        let before = Before {
            placement: p.placement,
            lens: p.lens.clone(),
            extra: Default::default(),
        };
        p.placement = sol.placement();
        p.lens = sol.lens_onto(&p.lens, sol.pixels);
        let mut lu = p.line_up.take().unwrap_or_default();
        if lu.before.is_none() {
            lu.before = Some(before);
        }
        let mut solved = sol.solved();
        solved.from_camera = ok.used as u32;
        lu.solved = Some(solved);
        p.line_up = Some(lu);
        done.push(pl.name.clone());
    }
    if done.is_empty() {
        return Err("No projector was placed, so nothing was applied.".into());
    }
    show.stage3d.camera = Some(camera.clone());
    let mut w = format!(
        "Placed {} on the 3D stage from what the camera saw. Undo puts {} back.",
        done.join(", "),
        if done.len() == 1 { "it" } else { "them" }
    );
    if !left.is_empty() {
        w.push_str(&format!(" {} left as it was.", left.join(", ")));
    }
    Ok(w)
}

/// The projectors on `show`'s 3D stage whose display was captured (in the
/// stage's order), each with what was read of its display.
pub fn targets(
    show: &Show,
    stage: &[(crate::show::OutputId, String, Arc<Decoded>)],
) -> Vec<Target> {
    show.stage3d
        .projectors
        .iter()
        .filter_map(|p| {
            let d = p.display?;
            let (_, _, decoded) = stage.iter().find(|(id, _, _)| *id == d)?;
            Some(Target {
                projector: p.clone(),
                decoded: decoded.clone(),
            })
        })
        .collect()
}
