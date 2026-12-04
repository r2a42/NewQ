//! A simulated rig for the tests: projectors with known mappings onto a
//! surface a simulated camera sees (each projector a homography, then the
//! surface's smooth bow, as a curved screen gives), and the camera's frames
//! of whatever the projectors show: each camera pixel's light is the share of
//! its footprint in each projector that is lit (blurred by the footprint and
//! a little optical blur), plus the projectors' black level and ambient
//! light, darkened towards the corners (vignetting), through the camera's
//! gamma, with noise, quantised to 8 bits. An occluder and a light that
//! comes on during the black frames can be added.
//!
//! For the brightness and colour match each projector has its own light
//! (`Photometry`: how bright, how much darker its corners, its primaries as
//! the camera sees them, its gamma), the camera can give colour (each
//! channel through its gamma with its own noise), and its exposure can
//! change part way (an automatic exposure). `wall_light` is the truth the
//! tests measure against: the light on the surface, before the camera.

use super::Frame;
use super::fit::Homography;
use super::patterns::{Axis, Pattern};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug)]
pub struct SimProjector {
    pub size: (u32, u32),
    /// Where its picture's corners land on the (flat) surface, in camera
    /// pixels before the bow: top left, top right, bottom right, bottom left.
    pub corners: [[f64; 2]; 4],
}

/// One projector's light.
#[derive(Clone, Debug, PartialEq)]
pub struct Photometry {
    /// Its white's brightness (1: the others' as made).
    pub brightness: f64,
    /// How much darker its picture's corners are than its middle (0.3: 30%).
    pub falloff: f64,
    /// Its full red, green and blue as the camera's linear red, green and
    /// blue (columns: `primaries[c][p]` is primary `p`'s channel `c`).
    pub primaries: [[f64; 3]; 3],
    /// Its signal's gamma (light = signal^gamma, per channel).
    pub gamma: f64,
}

impl Default for Photometry {
    fn default() -> Self {
        Photometry {
            brightness: 1.0,
            falloff: 0.0,
            primaries: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            gamma: 2.2,
        }
    }
}

impl Photometry {
    /// Its light (camera-linear red, green, blue) for a signal (0..1 each)
    /// at `(u, v)` of its picture (0..1), with no black level.
    pub fn light(&self, signal: [f64; 3], u: f64, v: f64) -> [f64; 3] {
        let lin = signal.map(|s| s.clamp(0.0, 1.0).powf(self.gamma));
        let k = self.brightness * self.fall(u, v);
        let p = &self.primaries;
        [0, 1, 2].map(|c| k * (p[c][0] * lin[0] + p[c][1] * lin[1] + p[c][2] * lin[2]))
    }

    /// Its falloff's factor at `(u, v)`: 1 in the middle, `1 - falloff` at
    /// the corners.
    pub fn fall(&self, u: f64, v: f64) -> f64 {
        1.0 - self.falloff * ((u - 0.5).powi(2) + (v - 0.5).powi(2)) / 0.5
    }

    /// Its white's colour (camera-linear).
    pub fn white(&self) -> [f64; 3] {
        let p = &self.primaries;
        [0, 1, 2].map(|c| p[c][0] + p[c][1] + p[c][2])
    }
}

/// Luminance from (camera-)linear red, green and blue (BT.709's weights).
pub fn luminance(v: [f64; 3]) -> f64 {
    0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2]
}

#[derive(Clone, Debug)]
pub struct Rig {
    pub camera: (u32, u32),
    pub projectors: Vec<SimProjector>,
    /// The surface's bow, in camera pixels.
    pub bow: f64,
    /// How much darker the corners are (0.3: 30%).
    pub vignetting: f64,
    /// Noise, in levels (standard deviation).
    pub noise: f64,
    pub camera_gamma: f64,
    /// Each projector's black as a share of its white.
    pub black_level: f64,
    pub ambient: f64,
    /// Optical blur, in camera pixels.
    pub blur: f64,
    pub exposure: f64,
    /// A dark thing between the camera and the surface (camera pixels:
    /// left, top, right, bottom).
    pub occluder: Option<[f64; 4]>,
    /// A light that is on only while a projector shows black (camera
    /// pixels), and how much light it adds: black brighter than white there.
    pub black_light: Option<([f64; 4], f64)>,
    /// The camera lens's radial distortion (k1, at the corners' distance 1):
    /// another family than the fit's homography and grid.
    pub lens: f64,
    /// A bump in the surface: centre (camera pixels), width (its sigma) and
    /// how far it pushes outward from its centre at most.
    pub bump: Option<([f64; 2], f64, f64)>,
    /// Each projector's light (missing ones are plain: `Photometry::default`).
    pub photometry: Vec<Photometry>,
    /// Whether the camera gives colour (`Frame::rgb`; its luma then worked
    /// out from it, as from a real camera opened in colour).
    pub colour: bool,
    /// From this frame on the camera's exposure is this much more (an
    /// automatic exposure moving).
    pub exposure_change: Option<(u64, f64)>,
    /// A 3D world (`sim3d`) the camera and projectors are in instead of
    /// the homographies, bow, bump and camera lens: each camera pixel's
    /// projector place comes from it.
    pub world: Option<Arc<super::sim3d::World>>,
    homographies: Vec<Homography>,
    inverses: Vec<Homography>,
    /// Per projector, per camera pixel: the projector place it sees (NaN
    /// where none), and the footprint's half width in projector pixels.
    lookups: Vec<Vec<[f32; 2]>>,
    reach: Vec<f64>,
}

/// A number in 0..1 from `seed` (a hash, not a sequence).
fn hash01(seed: u64) -> f64 {
    let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    (z >> 11) as f64 / (1u64 << 53) as f64
}

impl Rig {
    /// A rig with the usual imperfections (noise, gamma, vignetting, blur,
    /// black level), no bow, occluder or extra light.
    pub fn new(camera: (u32, u32), projectors: Vec<SimProjector>) -> Rig {
        let mut r = Rig {
            camera,
            projectors,
            bow: 0.0,
            vignetting: 0.3,
            noise: 2.0,
            camera_gamma: 2.2,
            black_level: 0.004,
            ambient: 0.01,
            blur: 0.7,
            exposure: 0.8,
            occluder: None,
            black_light: None,
            lens: 0.0,
            bump: None,
            photometry: Vec::new(),
            colour: false,
            exposure_change: None,
            world: None,
            homographies: Vec::new(),
            inverses: Vec::new(),
            lookups: Vec::new(),
            reach: Vec::new(),
        };
        r.prepare();
        r
    }

    /// A rig in a 3D world (`sim3d`): its camera's picture and its
    /// projectors are the world's, with the usual imperfections.
    pub fn in_world(world: super::sim3d::World) -> Rig {
        let projectors = world
            .projectors
            .iter()
            .map(|l| SimProjector {
                size: l.pixels,
                corners: [[0.0; 2]; 4],
            })
            .collect();
        let camera = world.camera.pixels;
        let mut r = Rig::new(camera, Vec::new());
        r.projectors = projectors;
        r.world = Some(Arc::new(world));
        r.prepare();
        r
    }

    /// The lookups of a rig in a 3D world: each camera pixel's spot found
    /// once, then each projector's place for it; a footprint's reach from
    /// how far apart neighbouring pixels' places are (the median).
    fn prepare_world(&mut self, world: &super::sim3d::World) {
        let (cw, ch) = self.camera;
        let seen: Vec<Option<[f64; 3]>> = (0..ch)
            .flat_map(|y| (0..cw).map(move |x| (x, y)))
            .map(|(x, y)| world.seen([x as f64 + 0.5, y as f64 + 0.5]))
            .collect();
        self.homographies.clear();
        self.inverses.clear();
        self.lookups = (0..self.projectors.len())
            .map(|k| {
                seen.iter()
                    .map(|x| match x.and_then(|x| world.lights(k, x)) {
                        Some(p) => [p[0] as f32, p[1] as f32],
                        None => [f32::NAN, f32::NAN],
                    })
                    .collect()
            })
            .collect();
        self.reach = self
            .lookups
            .iter()
            .map(|look| {
                let mut steps: Vec<f64> = Vec::new();
                for (i, p) in look.iter().enumerate() {
                    let next = look
                        .get(i + 1)
                        .filter(|_| !(i as u32 + 1).is_multiple_of(cw));
                    if let Some(q) = next
                        && !p[0].is_nan()
                        && !q[0].is_nan()
                    {
                        steps.push(((p[0] - q[0]) as f64).hypot((p[1] - q[1]) as f64));
                    }
                }
                steps.sort_by(|a, b| a.total_cmp(b));
                let per = steps.get(steps.len() / 2).copied().unwrap_or(1.0);
                (0.5 + self.blur) * per.max(1e-6)
            })
            .collect();
    }

    /// Work out the lookups again (after changing the bow or projectors).
    pub fn prepare(&mut self) {
        if let Some(world) = self.world.clone() {
            self.prepare_world(&world);
            return;
        }
        self.homographies = self
            .projectors
            .iter()
            .map(|p| {
                let (w, h) = (p.size.0 as f64, p.size.1 as f64);
                let unit = Homography::from_unit_square(&p.corners).expect("corners");
                let scale = Homography([1.0 / w, 0.0, 0.0, 0.0, 1.0 / h, 0.0, 0.0, 0.0, 1.0]);
                scale.then(&unit)
            })
            .collect();
        self.inverses = self
            .homographies
            .iter()
            .map(|h| h.inverse().expect("invertible"))
            .collect();
        let (cw, ch) = self.camera;
        self.lookups = (0..self.projectors.len())
            .map(|k| {
                let (w, h) = self.projectors[k].size;
                let mut out = Vec::with_capacity((cw * ch) as usize);
                for y in 0..ch {
                    for x in 0..cw {
                        let c = [x as f64 + 0.5, y as f64 + 0.5];
                        match self.to_projector(k, c) {
                            Some(p)
                                if p[0] > -2.0
                                    && p[1] > -2.0
                                    && p[0] < w as f64 + 2.0
                                    && p[1] < h as f64 + 2.0 =>
                            {
                                out.push([p[0] as f32, p[1] as f32])
                            }
                            _ => out.push([f32::NAN, f32::NAN]),
                        }
                    }
                }
                out
            })
            .collect();
        // A camera pixel's footprint in each projector, from the scale at
        // the middle of its picture, plus the optical blur.
        self.reach = (0..self.projectors.len())
            .map(|k| {
                let (w, h) = self.projectors[k].size;
                let a = self.to_camera(k, [w as f64 / 2.0, h as f64 / 2.0]);
                let b = self.to_camera(k, [w as f64 / 2.0 + 10.0, h as f64 / 2.0]);
                let cam_per_proj = ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt() / 10.0;
                (0.5 + self.blur) / cam_per_proj.max(1e-6)
            })
            .collect();
    }

    /// The bow's push at camera point `c`.
    fn bow_at(&self, c: [f64; 2]) -> [f64; 2] {
        let (hw, hh) = (self.camera.0 as f64 / 2.0, self.camera.1 as f64 / 2.0);
        let u = (c[0] - hw) / hw;
        let v = (c[1] - hh) / hh;
        [
            0.3 * self.bow * u * v,
            self.bow * (u * u - 1.0 / 3.0) * (0.6 + 0.4 * v),
        ]
    }

    /// The surface's push at `c`: the bow and the bump.
    fn surface_at(&self, c: [f64; 2]) -> [f64; 2] {
        let mut b = self.bow_at(c);
        if let Some((m, sigma, amount)) = self.bump {
            let d = [c[0] - m[0], c[1] - m[1]];
            let r = (d[0] * d[0] + d[1] * d[1]).sqrt();
            if r > 1e-9 {
                let push = amount * (r / sigma) * (-(r * r) / (2.0 * sigma * sigma)).exp() * 1.65;
                b[0] += push * d[0] / r;
                b[1] += push * d[1] / r;
            }
        }
        b
    }

    /// The lens's factor at `x` (camera pixels, undistorted).
    fn lens_at(&self, x: [f64; 2]) -> f64 {
        let (hw, hh) = (self.camera.0 as f64 / 2.0, self.camera.1 as f64 / 2.0);
        let r2 = ((x[0] - hw).powi(2) + (x[1] - hh).powi(2)) / (hw * hw + hh * hh);
        1.0 + self.lens * r2
    }

    /// Where projector `k`'s place `p` (its pixels) is in the camera.
    pub fn to_camera(&self, k: usize, p: [f64; 2]) -> [f64; 2] {
        if let Some(w) = &self.world {
            return w.to_camera(k, p).unwrap_or([f64::NAN; 2]);
        }
        let q = self.homographies[k].apply(p);
        let b = self.surface_at(q);
        let x = [q[0] + b[0], q[1] + b[1]];
        let (hw, hh) = (self.camera.0 as f64 / 2.0, self.camera.1 as f64 / 2.0);
        let f = self.lens_at(x);
        [hw + (x[0] - hw) * f, hh + (x[1] - hh) * f]
    }

    /// Which place of projector `k` the camera sees at `c` (exactly: the
    /// lens and the surface undone by iteration), or None past its horizon.
    pub fn to_projector(&self, k: usize, c: [f64; 2]) -> Option<[f64; 2]> {
        if let Some(w) = &self.world {
            return w.to_projector(k, c);
        }
        let (hw, hh) = (self.camera.0 as f64 / 2.0, self.camera.1 as f64 / 2.0);
        let mut x = c;
        if self.lens != 0.0 {
            for _ in 0..40 {
                let f = self.lens_at(x);
                x = [hw + (c[0] - hw) / f, hh + (c[1] - hh) / f];
            }
        }
        let mut q = x;
        for _ in 0..40 {
            let b = self.surface_at(q);
            q = [x[0] - b[0], x[1] - b[1]];
        }
        let (p, w) = self.inverses[k].apply_w(q);
        (w > 0.0).then_some(p)
    }

    /// Projector `k`'s light.
    pub fn photometry(&self, k: usize) -> Photometry {
        self.photometry.get(k).cloned().unwrap_or_default()
    }

    /// The light on the surface at camera point `c` (camera-linear red,
    /// green, blue, before the camera: no vignetting, curve or noise), with
    /// projector `k` showing `signal(k, u, v)` at its place `(u, v)` (0..1),
    /// black level included, ambient light not.
    #[cfg(test)]
    pub fn wall_light(
        &self,
        c: [f64; 2],
        signal: &dyn Fn(usize, f64, f64) -> [f64; 3],
    ) -> [f64; 3] {
        let mut out = [0.0; 3];
        for k in 0..self.projectors.len() {
            let Some(p) = self.to_projector(k, c).filter(|p| self.inside(k, *p)) else {
                continue;
            };
            let (w, h) = self.projectors[k].size;
            let (u, v) = (p[0] / w as f64, p[1] / h as f64);
            let ph = self.photometry(k);
            let lit = ph.light(signal(k, u, v), u, v);
            let white = ph.white();
            let fall = ph.brightness * ph.fall(u, v);
            for ch in 0..3 {
                out[ch] += self.black_level * fall * white[ch] + (1.0 - self.black_level) * lit[ch];
            }
        }
        out
    }

    /// Whether projector `k`'s place `p` is inside its picture.
    #[cfg(test)]
    pub fn inside(&self, k: usize, p: [f64; 2]) -> bool {
        let (w, h) = self.projectors[k].size;
        p[0] >= 0.0 && p[1] >= 0.0 && p[0] < w as f64 && p[1] < h as f64
    }

    /// A frame, with `shown[k]` on projector `k` (None: black), the
    /// `frame`th the camera has taken (its noise).
    pub fn render(&self, shown: &[Option<Pattern>], frame: u64) -> Frame {
        let (cw, ch) = self.camera;
        // Per projector: the lit share of its columns and rows, as running
        // sums (for the share of any span).
        struct Lines {
            cols: Vec<f64>,
            rows: Vec<f64>,
        }
        let sums = |lit: &dyn Fn(u32) -> bool, n: u32| {
            let mut s = vec![0.0f64; n as usize + 1];
            for i in 0..n {
                s[i as usize + 1] = s[i as usize] + lit(i) as u32 as f64;
            }
            s
        };
        let lines: Vec<Option<Lines>> = self
            .projectors
            .iter()
            .enumerate()
            .map(|(k, p)| {
                let pattern = shown.get(k).copied().flatten()?;
                let (w, h) = p.size;
                let all = |_: u32| true;
                Some(match pattern {
                    Pattern::Black => return None,
                    Pattern::White | Pattern::Again | Pattern::Flat(_) => Lines {
                        cols: sums(&all, w),
                        rows: sums(&all, h),
                    },
                    Pattern::Stripes {
                        axis: Axis::Columns,
                        ..
                    } => Lines {
                        cols: sums(&|x| pattern.lit(x, 0, p.size), w),
                        rows: sums(&all, h),
                    },
                    Pattern::Stripes {
                        axis: Axis::Rows, ..
                    } => Lines {
                        cols: sums(&all, w),
                        rows: sums(&|y| pattern.lit(0, y, p.size), h),
                    },
                })
            })
            .collect();
        // The share of [a, b] lit, by its running sums (nothing past the ends).
        let share = |s: &[f64], a: f64, b: f64| {
            let n = (s.len() - 1) as f64;
            let at = |t: f64| {
                let t = t.clamp(0.0, n);
                let i = (t.floor() as usize).min(s.len() - 2);
                s[i] + (t - i as f64) * (s[i + 1] - s[i])
            };
            (at(b) - at(a)) / (b - a)
        };
        // Each projector's lit light per channel (camera-linear, before its
        // falloff and brightness): its white, or a flat field's colour.
        let lit_signal: Vec<[f64; 3]> = (0..self.projectors.len())
            .map(|k| match shown.get(k).copied().flatten() {
                Some(Pattern::Flat(rgb)) => rgb.map(|v| v as f64 / 255.0),
                _ => [1.0; 3],
            })
            .collect();
        let photometry: Vec<Photometry> = (0..self.projectors.len())
            .map(|k| self.photometry(k))
            .collect();
        let whites: Vec<[f64; 3]> = photometry.iter().map(|p| p.white()).collect();
        let lit_light: Vec<[f64; 3]> = (0..self.projectors.len())
            .map(|k| {
                let mut p = photometry[k].clone();
                p.brightness = 1.0;
                p.falloff = 0.0;
                p.light(lit_signal[k], 0.5, 0.5)
            })
            .collect();
        let plain: Vec<bool> = photometry
            .iter()
            .zip(&lit_signal)
            .map(|(p, s)| *p == Photometry::default() && *s == [1.0; 3])
            .collect();
        let exposure = self.exposure
            * match self.exposure_change {
                Some((from, f)) if frame >= from => f,
                _ => 1.0,
            };
        let black_on = shown.contains(&Some(Pattern::Black));
        let (hw, hh) = (cw as f64 / 2.0, ch as f64 / 2.0);
        let mut luma = Vec::with_capacity((cw * ch) as usize);
        let mut rgb = Vec::with_capacity(if self.colour {
            (cw * ch * 3) as usize
        } else {
            0
        });
        let noise_of =
            |seed: u64| (hash01(seed * 2) + hash01(seed * 2 + 1) - 1.0) * self.noise * 6f64.sqrt();
        for y in 0..ch {
            for x in 0..cw {
                let i = (y * cw + x) as usize;
                let c = [x as f64 + 0.5, y as f64 + 0.5];
                let noise = noise_of(frame * 0x8000_0000 + i as u64);
                // Each channel's own noise (colour).
                let noises = [0u64, 1, 2].map(|k| {
                    noise_of(0x2000_0000_0000_0000 + frame * 0x2_0000_0000 + i as u64 * 4 + k)
                });
                if let Some([l, t, r, b]) = self.occluder
                    && c[0] >= l
                    && c[0] < r
                    && c[1] >= t
                    && c[1] < b
                {
                    if self.colour {
                        let px = noises.map(|n| (18.0 + n).round().clamp(0.0, 255.0) as u8);
                        rgb.extend_from_slice(&px);
                        luma.push(super::luma_of(px[0], px[1], px[2]));
                    } else {
                        luma.push((18.0 + noise).round().clamp(0.0, 255.0) as u8);
                    }
                    continue;
                }
                let mut light = self.ambient;
                let mut colour = [self.ambient; 3];
                for (k, look) in self.lookups.iter().enumerate() {
                    let p = look[i];
                    if p[0].is_nan() {
                        continue;
                    }
                    let (px, py) = (p[0] as f64, p[1] as f64);
                    let r = self.reach[k];
                    let (w, h) = self.projectors[k].size;
                    let span = |a: f64, b: f64, n: f64| (b.min(n) - a.max(0.0)).max(0.0) / (b - a);
                    let full_x = span(px - r, px + r, w as f64);
                    let full_y = span(py - r, py + r, h as f64);
                    let lit = lines.get(k).and_then(|l| l.as_ref()).map_or(0.0, |lines| {
                        share(&lines.cols, px - r, px + r) * share(&lines.rows, py - r, py + r)
                    });
                    if plain[k] {
                        // Its black, wherever its picture is.
                        light += self.black_level * full_x * full_y;
                        light += (1.0 - self.black_level) * lit;
                        for v in &mut colour {
                            *v +=
                                self.black_level * full_x * full_y + (1.0 - self.black_level) * lit;
                        }
                    } else {
                        let ph = &photometry[k];
                        let fall = ph.brightness
                            * ph.fall(
                                (px / w as f64).clamp(0.0, 1.0),
                                (py / h as f64).clamp(0.0, 1.0),
                            );
                        let mut here = [0.0; 3];
                        for (ch, v) in here.iter_mut().enumerate() {
                            *v = fall
                                * (self.black_level * full_x * full_y * whites[k][ch]
                                    + (1.0 - self.black_level) * lit * lit_light[k][ch]);
                            colour[ch] += *v;
                        }
                        light += luminance(here);
                    }
                }
                if let Some(([l, t, r, b], extra)) = self.black_light
                    && black_on
                    && c[0] >= l
                    && c[0] < r
                    && c[1] >= t
                    && c[1] < b
                {
                    light += extra;
                    for v in &mut colour {
                        *v += extra;
                    }
                }
                let d2 = ((c[0] - hw) / hw).powi(2) + ((c[1] - hh) / hh).powi(2);
                let seen = exposure * (1.0 - self.vignetting * d2 / 2.0);
                let code = |light: f64, noise: f64| {
                    let v = (seen * light).clamp(0.0, 1.0);
                    (255.0 * v.powf(1.0 / self.camera_gamma) + noise)
                        .round()
                        .clamp(0.0, 255.0) as u8
                };
                if self.colour {
                    let px = [0, 1, 2].map(|k| code(colour[k], noises[k]));
                    rgb.extend_from_slice(&px);
                    luma.push(super::luma_of(px[0], px[1], px[2]));
                } else {
                    luma.push(code(light, noise));
                }
            }
        }
        if self.colour {
            Frame::from_rgb(cw, ch, rgb)
        } else {
            Frame::new(cw, ch, luma)
        }
    }

    /// A rig for trying the steps (`NEWQ_ALIGN_SIMULATE=1`): projectors of
    /// `sizes` side by side across a `camera`-sized view, each overlapping
    /// the next by about a fifth, at slightly different angles, on a gently
    /// curved screen.
    pub fn demo(camera: (u32, u32), sizes: &[(u32, u32)]) -> Rig {
        let n = sizes.len().max(1) as f64;
        // Each projector's width as a share of the camera's, overlaps of a
        // fifth of it, inside 6%..94%.
        let each = 0.88 / (n - (n - 1.0) * 0.2);
        let projectors = sizes
            .iter()
            .enumerate()
            .map(|(i, &size)| {
                let left = 0.06 + i as f64 * each * 0.8;
                let tilt = if i % 2 == 0 { 0.015 } else { -0.015 };
                let aspect = size.1 as f64 / size.0.max(1) as f64;
                let high = (each * aspect * camera.0 as f64 / camera.1 as f64).min(0.8);
                let top = 0.5 - high / 2.0;
                let corners = [
                    [left, top + tilt],
                    [left + each, top - tilt],
                    [left + each * 1.01, top + high + tilt],
                    [left - each * 0.01, top + high - tilt],
                ]
                .map(|c| [c[0] * camera.0 as f64, c[1] * camera.1 as f64]);
                SimProjector { size, corners }
            })
            .collect();
        let mut rig = Rig::new(camera, projectors);
        rig.bow = 0.02 * camera.1 as f64;
        // Projectors unlike each other, for the brightness and colour match:
        // one dimmer, each darker at its corners, their whites a little
        // warmer or cooler. (The camera itself has no falloff here.)
        rig.vignetting = 0.0;
        rig.exposure = 0.7;
        rig.photometry = (0..sizes.len())
            .map(|i| {
                let tint = [0.0, 0.08, -0.06][i % 3];
                Photometry {
                    brightness: [1.0, 0.78, 0.9][i % 3],
                    falloff: 0.3,
                    primaries: [
                        [1.0 - tint, 0.04, 0.01],
                        [0.03, 1.0, 0.05],
                        [0.01, 0.04, 1.0 + tint],
                    ],
                    gamma: 2.2,
                }
            })
            .collect();
        rig.prepare();
        rig
    }
}

/// The simulated rig as a camera: a thread renders what the projectors are
/// shown (`show`), a frame every 40 ms, one frame late as a real camera is.
pub struct SimFeed {
    shared: Arc<Mutex<SimShared>>,
    stop: Arc<AtomicBool>,
}

#[derive(Default)]
struct SimShared {
    shown: Option<(usize, Pattern)>,
    latest: Option<(u64, Frame)>,
}

impl SimFeed {
    pub fn start(rig: Rig) -> SimFeed {
        let shared = Arc::new(Mutex::new(SimShared::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (s, st) = (shared.clone(), stop.clone());
        let _ = std::thread::Builder::new()
            .name("align-sim-camera".into())
            .spawn(move || {
                let _said =
                    crate::crash::OnPanic(|| log::warn!("align: the simulated camera stopped"));
                let mut n = 0u64;
                let mut before: Option<(usize, Pattern)> = None;
                while !st.load(Ordering::Relaxed) {
                    let mut shown = vec![None; rig.projectors.len()];
                    if let Some((d, p)) = before
                        && d < shown.len()
                    {
                        shown[d] = Some(p);
                    }
                    n += 1;
                    let frame = rig.render(&shown, n);
                    let Ok(mut g) = s.lock() else { break };
                    g.latest = Some((n, frame));
                    before = g.shown;
                    drop(g);
                    std::thread::sleep(std::time::Duration::from_millis(40));
                }
            });
        SimFeed { shared, stop }
    }

    /// What the projectors show now (None: all black).
    pub fn show(&self, shown: Option<(usize, Pattern)>) {
        if let Ok(mut g) = self.shared.lock() {
            g.shown = shown;
        }
    }
}

impl super::capture::Camera for SimFeed {
    fn latest(&self) -> Option<(u64, Frame)> {
        self.shared.lock().ok()?.latest.clone()
    }
}

impl Drop for SimFeed {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
