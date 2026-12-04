//! The simulated rig in 3D (`sim::Rig::in_world`): the 3D stage's screens,
//! a pinhole camera and projectors at known places with known lenses. A
//! camera pixel sees the first screen its ray meets; a projector lights
//! that spot with the pixel its own sum puts it at, if the spot is in its
//! picture and nothing stands between (its own ray from there meets the
//! same spot first). `sim::Rig` renders and the real decode reads, so a test
//! from it runs the whole way: patterns, frames, decode, `place`.
//!
//! For the app's simulated camera (`NEWQ_ALIGN_SIMULATE=1`), `from_show`
//! makes the world of the show's own stage: the camera at `place::
//! first_guess`, each projector truly standing a little off where the show
//! has it (`TRULY_OFF`), so placing it moves it.

use super::place::{CameraFix, Screens};
use crate::calib::linalg::{self, V3};
use crate::calib::{self, LensFit, Pose};

/// A projector as it truly stands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lamp {
    pub pose: Pose,
    pub lens: LensFit,
    pub pixels: (u32, u32),
}

#[derive(Clone, Debug)]
pub struct World {
    pub screens: Screens,
    pub camera: CameraFix,
    pub projectors: Vec<Lamp>,
}

/// How far off where the show has it each projector truly stands in the
/// app's simulated world: metres along x, y, z, and degrees of yaw, pitch
/// and roll (turned by the projector's place in the list, so they differ).
pub const TRULY_OFF: ([f64; 3], [f64; 3]) = ([0.12, -0.06, 0.09], [1.2, -0.8, 0.4]);

impl World {
    /// The spot camera pixel `c` sees, if it sees a screen.
    pub fn seen(&self, c: [f64; 2]) -> Option<V3> {
        let (o, d) = self.camera.ray(c)?;
        Some(self.screens.hit(o, d)?.point)
    }

    /// The pixel of projector `k` that lights room spot `x` (None: outside
    /// its picture, behind it, or something is in the way).
    pub fn lights(&self, k: usize, x: V3) -> Option<[f64; 2]> {
        let l = self.projectors.get(k)?;
        let p = calib::project_pose(&l.pose, &l.lens, l.pixels, x)?;
        let (w, h) = (l.pixels.0 as f64, l.pixels.1 as f64);
        if !(p[0] > -2.0 && p[1] > -2.0 && p[0] < w + 2.0 && p[1] < h + 2.0) {
            return None;
        }
        let (o, d) = calib::ray(&l.pose, &l.lens, l.pixels, p)?;
        let first = self.screens.hit(o, d)?;
        let far = linalg::norm(linalg::sub(x, o));
        (linalg::norm(linalg::sub(first.point, x)) <= 1e-6 * far + 1e-5).then_some(p)
    }

    /// Which place of projector `k` the camera sees at `c`.
    pub fn to_projector(&self, k: usize, c: [f64; 2]) -> Option<[f64; 2]> {
        self.lights(k, self.seen(c)?)
    }

    /// Where projector `k`'s pixel `p` lands in the camera.
    pub fn to_camera(&self, k: usize, p: [f64; 2]) -> Option<[f64; 2]> {
        let l = self.projectors.get(k)?;
        let (o, d) = calib::ray(&l.pose, &l.lens, l.pixels, p)?;
        let h = self.screens.hit(o, d)?;
        // Seen only if the camera's own ray meets it first.
        let c = self.camera.project(h.point)?;
        let back = self.seen(c)?;
        (linalg::norm(linalg::sub(back, h.point)) <= 1e-6 * h.distance + 1e-5).then_some(c)
    }

    /// The world of `show`'s stage for the app's simulated camera: the
    /// camera at `first_guess` with a picture of `camera`, and each of
    /// `projectors` (as the show has them, with their pictures' sizes)
    /// truly standing `TRULY_OFF` from there. None without screens.
    pub fn from_show(
        show: &crate::show::Show,
        models: &crate::stage3d::LoadedModels,
        camera: (u32, u32),
        projectors: &[(crate::stage3d::Projector, (u32, u32))],
    ) -> Option<World> {
        let scene = show.stage3d.scene(show, None, models);
        let screens = Screens::of(&scene);
        let camera = super::place::first_guess(&show.stage3d, &screens, camera)?;
        let projectors = projectors
            .iter()
            .enumerate()
            .map(|(i, (p, pixels))| {
                let sign = if i % 2 == 0 { 1.0 } else { -1.0 };
                let mut pose = Pose::of(&p.placement);
                let (m, a) = TRULY_OFF;
                for k in 0..3 {
                    pose.position[k] += sign * m[k];
                }
                pose.yaw += sign * a[0];
                pose.pitch += a[1];
                pose.roll += sign * a[2];
                Lamp {
                    pose,
                    lens: LensFit::of(p, *pixels),
                    pixels: *pixels,
                }
            })
            .collect();
        Some(World {
            screens,
            camera,
            projectors,
        })
    }
}
