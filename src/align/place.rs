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
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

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

/// One triangle in the room, and which part it is of.
#[derive(Clone, Copy, Debug)]
struct Tri {
    a: V3,
    e1: V3,
    e2: V3,
    /// Index into `Screens::parts`.
    part: u32,
}

/// A node of the triangles' box hierarchy: its box, and either its two
/// children (`kids`) or its triangles (`tris`, a range of `Screens::order`).
#[derive(Clone, Debug)]
struct Node {
    lo: V3,
    hi: V3,
    kids: Option<(u32, u32)>,
    tris: (u32, u32),
}

/// Triangles a leaf of the hierarchy holds at most.
const LEAF: usize = 8;

/// The stage's screens as the scene places them, their triangles turned into
/// the room once (in f64) and put in a hierarchy of boxes, for casting many
/// rays: `render3d::pick`'s sum (Möller–Trumbore, both faces), without
/// turning the mesh again each ray or trying every triangle (a model screen
/// can have hundreds of thousands). The venue isn't in it: light the camera
/// sees is on a screen.
#[derive(Clone, Debug, Default)]
pub struct Screens {
    tris: Vec<Tri>,
    /// Each part's screen and scene part.
    parts: Vec<(SurfaceId, usize)>,
    nodes: Vec<Node>,
    /// The leaves' triangles, in the hierarchy's order.
    order: Vec<u32>,
    /// How many triangles rays have been tested against (shared by clones):
    /// the work, counted for the tests.
    tested: Arc<std::sync::atomic::AtomicU64>,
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

fn tri_box(t: &Tri) -> (V3, V3) {
    let b = linalg::add(t.a, t.e1);
    let c = linalg::add(t.a, t.e2);
    let lo = [0, 1, 2].map(|k| t.a[k].min(b[k]).min(c[k]));
    let hi = [0, 1, 2].map(|k| t.a[k].max(b[k]).max(c[k]));
    (lo, hi)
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
            let index = out.parts.len() as u32;
            let mut any = false;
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
                any = true;
                out.tris.push(Tri {
                    a: *a,
                    e1: linalg::sub(*b, *a),
                    e2: linalg::sub(*c, *a),
                    part: index,
                });
            }
            if any {
                out.parts.push((surface, i));
            }
        }
        out.build();
        out
    }

    /// The hierarchy: each node split at the middle of its triangles along
    /// its box's longest side, down to `LEAF` triangles.
    fn build(&mut self) {
        self.order = (0..self.tris.len() as u32).collect();
        self.nodes.clear();
        if self.tris.is_empty() {
            return;
        }
        let boxes: Vec<(V3, V3)> = self.tris.iter().map(tri_box).collect();
        let mut pending = vec![(0usize, self.order.len(), None::<(usize, bool)>)];
        while let Some((from, to, parent)) = pending.pop() {
            let mut lo = [f64::INFINITY; 3];
            let mut hi = [f64::NEG_INFINITY; 3];
            for &t in &self.order[from..to] {
                let (a, b) = boxes[t as usize];
                for k in 0..3 {
                    lo[k] = lo[k].min(a[k]);
                    hi[k] = hi[k].max(b[k]);
                }
            }
            let me = self.nodes.len();
            self.nodes.push(Node {
                lo,
                hi,
                kids: None,
                tris: (from as u32, to as u32),
            });
            if let Some((p, second)) = parent {
                let kids = self.nodes[p].kids.get_or_insert((0, 0));
                if second {
                    kids.1 = me as u32;
                } else {
                    kids.0 = me as u32;
                }
            }
            if to - from <= LEAF {
                continue;
            }
            let axis = (0..3)
                .max_by(|&a, &b| (hi[a] - lo[a]).total_cmp(&(hi[b] - lo[b])))
                .unwrap_or(0);
            let mid = (from + to) / 2;
            let centre = |t: &u32| {
                let (a, b) = boxes[*t as usize];
                a[axis] + b[axis]
            };
            self.order[from..to]
                .select_nth_unstable_by(mid - from, |x, y| centre(x).total_cmp(&centre(y)));
            self.nodes[me].kids = Some((0, 0));
            pending.push((mid, to, Some((me, true))));
            pending.push((from, mid, Some((me, false))));
        }
    }

    pub fn is_empty(&self) -> bool {
        self.tris.is_empty()
    }

    /// How many triangles rays have been tested against so far.
    #[cfg(test)]
    pub fn tested(&self) -> u64 {
        self.tested.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The box round every screen (for a first guess of the camera).
    fn bounds(&self) -> Option<(V3, V3)> {
        self.nodes.first().map(|n| (n.lo, n.hi))
    }

    /// The nearest screen the ray from `origin` along `dir` (one long) meets.
    pub fn hit(&self, origin: V3, dir: V3) -> Option<ScreenHit> {
        let mut best: Option<(f64, u32)> = None;
        let mut tested = 0u64;
        let mut pending: Vec<u32> = Vec::with_capacity(64);
        if !self.nodes.is_empty() {
            pending.push(0);
        }
        while let Some(n) = pending.pop() {
            let node = &self.nodes[n as usize];
            let within = best.map_or(f64::INFINITY, |b| b.0);
            if !meets_box(origin, dir, node.lo, node.hi, within) {
                continue;
            }
            match node.kids {
                Some((a, b)) => {
                    pending.push(b);
                    pending.push(a);
                }
                None => {
                    for &t in &self.order[node.tris.0 as usize..node.tris.1 as usize] {
                        tested += 1;
                        if let Some(d) = meets_triangle(origin, dir, &self.tris[t as usize])
                            && best.is_none_or(|b| d < b.0)
                        {
                            best = Some((d, t));
                        }
                    }
                }
            }
        }
        self.tested
            .fetch_add(tested, std::sync::atomic::Ordering::Relaxed);
        let (d, ti) = best?;
        let t = &self.tris[ti as usize];
        let n = linalg::unit(linalg::cross(t.e1, t.e2))?;
        let n = if linalg::dot(n, dir) <= 0.0 {
            n
        } else {
            linalg::scale(n, -1.0)
        };
        let (surface, part) = self.parts[t.part as usize];
        Some(ScreenHit {
            point: linalg::add(origin, linalg::scale(dir, d)),
            distance: d,
            normal: n,
            surface,
            part,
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
    let mut out: Vec<LinePoint> = Vec::new();
    let mut rooms: Vec<[f64; 3]> = Vec::new();
    for s in stage.surfaces.iter().filter(|s| s.visible) {
        for c in corners(&s.shape) {
            let p = LinePoint::on_screen(s.id, c, [0.0; 2]);
            // A corner two screens share (an edge where they meet) is one
            // spot in the room: offered once, or the camera's solve would
            // refuse the two as the same spot.
            let Some(room) = calib::to_room(stage, &p) else {
                continue;
            };
            if rooms
                .iter()
                .any(|r| linalg::norm(linalg::sub(*r, room)) < SAME_CORNER)
            {
                continue;
            }
            rooms.push(room);
            out.push(p);
        }
    }
    out
}

/// Two corners closer than this (metres) are one spot.
const SAME_CORNER: f64 = 1e-3;
/// Two dots closer than this in the camera's picture (pixels) can't both be
/// matched there.
const SAME_DOT: f64 = 1.0;

/// *These dots are right*: `points` with every corner of `corners` the
/// camera (as guessed) sees in its picture matched where it is drawn; a
/// corner whose dot is within `SAME_DOT` of one already matched is left out
/// (two corners on one line of sight: the solve would refuse the pair).
pub fn dots_as_drawn(
    stage: &Stage3d,
    camera: &CameraFix,
    corners: &[LinePoint],
    points: &[LinePoint],
) -> Vec<LinePoint> {
    let mut out = points.to_vec();
    let (w, h) = (camera.pixels.0 as f64, camera.pixels.1 as f64);
    for c in corners {
        let Some(room) = calib::to_room(stage, c) else {
            continue;
        };
        let Some(p) = camera.project(room) else {
            continue;
        };
        if !(p[0] >= 0.0 && p[1] >= 0.0 && p[0] <= w && p[1] <= h) {
            continue;
        }
        let pixel = [p[0] as f32, p[1] as f32];
        let same = |o: &LinePoint| o.surface == c.surface && o.at == c.at;
        if let Some(o) = out.iter_mut().find(|o| same(o)) {
            o.pixel = pixel;
            continue;
        }
        let near = out.iter().any(|o| {
            ((o.pixel[0] - pixel[0]) as f64).hypot((o.pixel[1] - pixel[1]) as f64) < SAME_DOT
        });
        if !near {
            out.push(LinePoint { pixel, ..c.clone() });
        }
    }
    out
}

/// What placing depends on in the show: each visible screen's id, place and
/// shape, and which of `projectors` are still there. Placed projectors are
/// applied only while it is the same (a name or another projector changed
/// is no reason to place again).
pub fn placing_key(show: &Show, projectors: &[ProjectorId]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |b: &[u8]| {
        for x in b {
            h ^= u64::from(*x);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    for s in show.stage3d.surfaces.iter().filter(|s| s.visible) {
        eat(&s.id.0.to_le_bytes());
        if let Ok(b) = serde_json::to_vec(&(&s.placement, &s.shape)) {
            eat(&b);
        }
    }
    for id in projectors {
        eat(&id.0.to_le_bytes());
        eat(&[show.projector(*id).is_some() as u8]);
    }
    h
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
    /// How many rays were cast (five a node cast).
    pub rays: usize,
    /// Stopped part way (`correspondences`' `stop`).
    pub stopped: bool,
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
/// The readings first (cheap, no rays): every grid node's fitted projector
/// pixel, twins left out, thinned to `Settings::most` and a half again (for
/// the ones the rays drop); only those are cast. Stops, with what it has,
/// when `stop` is set (checked every node).
pub fn correspondences(
    d: &Decoded,
    camera: &CameraFix,
    screens: &Screens,
    s: &Settings,
    stop: &AtomicBool,
) -> Found {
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
    // The readings by camera pixel: only those there are (a projector lights
    // a part of the camera's picture).
    let mut read: HashMap<u32, ([f32; 2], f32)> = HashMap::with_capacity(d.samples.len());
    for sm in &d.samples {
        let (x, y) = (sm.cam[0].floor() as i64, sm.cam[1].floor() as i64);
        if x >= 0 && y >= 0 && (x as u32) < cw && (y as u32) < ch {
            read.insert(y as u32 * cw + x as u32, (sm.proj, sm.spread));
        }
    }
    let (pw, ph) = (d.projector.0 as f64, d.projector.1 as f64);
    let step = s.step.max(1);
    let half = s.half.max(1) as i64;
    let need = (s.fill * ((2 * half + 1) * (2 * half + 1)) as f64).ceil() as usize;
    // Each node's reading: its camera pixel and the projector pixel.
    let mut nodes: Vec<([f64; 2], [f64; 2])> = Vec::new();
    let mut rows = Vec::new();
    let mut y = half as u32;
    while (y as i64) + half < ch as i64 {
        if stop.load(Ordering::Relaxed) {
            out.stopped = true;
            return out;
        }
        let mut x = half as u32;
        while (x as i64) + half < cw as i64 {
            rows.clear();
            let mut spread2 = 0.0;
            for dy in -half..=half {
                for dx in -half..=half {
                    let i = (y as i64 + dy) as u32 * cw + (x as i64 + dx) as u32;
                    if let Some((p, sp)) = read.get(&i) {
                        let sp = *sp as f64;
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
            nodes.push((
                [
                    (here.0 as f64 + 0.5) * to_cam[0],
                    (here.1 as f64 + 0.5) * to_cam[1],
                ],
                proj,
            ));
        }
        y += step;
    }
    drop(read);
    // Two nodes at one projector pixel (a camera much finer than the
    // projector) tell the solver nothing more and are refused by it as the
    // same: the first is kept. (Found through a grid of projector pixels.)
    let mut cells: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    let mut kept: Vec<([f64; 2], [f64; 2])> = Vec::with_capacity(nodes.len());
    for n in nodes {
        let cell = (n.1[0].floor() as i64, n.1[1].floor() as i64);
        let twin = (-1..=1).any(|dx| {
            (-1..=1).any(|dy| {
                cells.get(&(cell.0 + dx, cell.1 + dy)).is_some_and(|ks| {
                    ks.iter()
                        .any(|&k| (kept[k].1[0] - n.1[0]).hypot(kept[k].1[1] - n.1[1]) < 0.75)
                })
            })
        });
        if !twin {
            cells.entry(cell).or_default().push(kept.len());
            kept.push(n);
        }
    }
    // Every k-th, in the grid's order (spread over the whole picture), a
    // half again of the budget: the rays drop some.
    let most = s.most.max(1);
    let cast = thin(kept, most + most / 2);
    for (c, proj) in cast {
        if stop.load(Ordering::Relaxed) {
            out.stopped = true;
            return out;
        }
        out.rays += 5;
        match meet(camera, screens, c, half as f64 * to_cam[0], s) {
            Meet::Point(h) => out.points.push((RoomPoint::new(h.point, proj), h.surface)),
            Meet::Nothing => out.missed += 1,
            Meet::Grazing => out.grazing += 1,
            Meet::Edge => out.edges += 1,
        }
    }
    // A spot on the screen met twice (two nodes on one spot) goes too.
    let mut spots: Vec<(RoomPoint, SurfaceId)> = Vec::with_capacity(out.points.len());
    for p in std::mem::take(&mut out.points) {
        if !spots
            .iter()
            .rev()
            .take(32)
            .any(|k| linalg::norm(linalg::sub(k.0.world, p.0.world)) < 2e-3)
        {
            spots.push(p);
        }
    }
    out.all = spots.len();
    out.points = thin(spots, most);
    out
}

/// At most `most` of `v`, every k-th in its order.
fn thin<T: Clone>(v: Vec<T>, most: usize) -> Vec<T> {
    if v.len() <= most {
        return v;
    }
    let k = v.len() as f64 / most as f64;
    let n = v.len();
    (0..most)
        .map(|i| v[((i as f64 * k) as usize).min(n - 1)].clone())
        .collect()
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
/// None when `stop` was set part way.
pub fn place(
    t: &Target,
    camera: &CameraFix,
    screens: &Screens,
    s: &Settings,
    stop: &AtomicBool,
) -> Option<Placed> {
    let p = &t.projector;
    let d = &t.decoded;
    let fail = |why: String| Placed {
        id: p.id,
        name: p.name.clone(),
        result: Err(why),
    };
    if d.samples.is_empty() {
        return Some(fail(if d.seen < 0.001 {
            "the camera didn't see its light at all.".into()
        } else {
            "the camera saw its light but couldn't read its stripes.".into()
        }));
    }
    let found = correspondences(d, camera, screens, s, stop);
    if found.stopped {
        return None;
    }
    if found.points.is_empty() {
        return Some(fail(if found.rays > 0 && found.missed * 10 >= found.rays {
            "its light the camera saw isn't on any screen of the 3D stage (is the camera's \
             place right, and are the screens where they stand in the room?)."
                .into()
        } else {
            "the camera didn't see its light on any screen of the 3D stage.".into()
        }));
    }
    if found.points.len() < MIN_POINTS {
        return Some(fail(format!(
            "the camera found only {} points of its light on the screens: too few to place it.",
            found.points.len()
        )));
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
        Err(r) => return Some(fail(projector_refusal_words(&r))),
    };
    if robust.used < MIN_POINTS {
        return Some(fail(format!(
            "only {} of the points the camera found agree with each other: too few to place it.",
            robust.used
        )));
    }
    if stop.load(Ordering::Relaxed) {
        return None;
    }
    let sol = robust.solution;
    let moved_m = linalg::norm(linalg::sub(sol.pose.position, before.position));
    let turned_deg = linalg::angle_between(&before.turn(), &sol.pose.turn()).to_degrees();
    Some(Placed {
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
    })
}

/// Place every target (each on its own; the order kept).
/// None when `stop` was set part way (Cancel, a new Place).
pub fn place_all(
    targets: &[Target],
    camera: &CameraFix,
    screens: &Screens,
    s: &Settings,
    stop: &AtomicBool,
) -> Option<Vec<Placed>> {
    targets
        .iter()
        .map(|t| place(t, camera, screens, s, stop))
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
    show.stage3d.camera = Some(crate::stage3d::projector::KeptCamera::Known(camera.clone()));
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
