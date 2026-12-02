//! A canvas laid out from a seat (0.29, `.claude/notes/model-screens-plan.md`
//! section 1): how a canvas's picture lands on the screens that show it
//! (`OutputConfig::layout`), and the throw's one definition, pure.
//!
//! - *Each screen its part* (`EachItsPart`, the default): each screen shows
//!   its own rectangle of the canvas through its UVs (`Feed::Display`'s
//!   region), as before 0.29.
//! - *Seen from a seat* (`FromSeat`): the canvas is thrown from a point (eye,
//!   aim, field of view top to bottom, the canvas's own shape) onto every
//!   screen that shows it, so from that seat it is one unbroken picture across
//!   them all, whatever their depth and angle. Right from that seat only.
//! - *Straight across* (`Across`): the same thrown in parallel from a
//!   direction, `width` metres wide (its height by the canvas's shape): a wash
//!   that doesn't grow with distance.
//!
//! The throw (`throw_matrix`) is a world to canvas matrix with w,
//! column-major: a point `p` of the room goes to `c = M (p, 1)`, and it is in
//! the throw where `c.z > 0` (in front of the seat), `c.w > 0` and
//! `(c.x / c.w, c.y / c.w)` is within 0..1 (u right, v down, as a picture's
//! rows). Everywhere else is black (`thrown` gives None). For a seat,
//! `c.w = c.z` = the distance in front of the eye along its aim; across,
//! `c.w = 1`. Every user (`render3d`'s shaders, the bake, the live pass, the
//! CPU reference) applies the same matrix to the point's world position, per
//! pixel, never to interpolated UVs; a moving screen follows by itself.

use crate::render3d::maths::{self, Mat4, Vec3};
use crate::show::compat::Kept;
use serde::{Deserialize, Serialize};

/// The narrowest and widest field of view a seat is taken with (degrees, top
/// to bottom), as a viewpoint's camera has it (`Viewpoint::camera`).
pub const FOV_RANGE: (f32, f32) = (5.0, 150.0);

/// How a canvas's picture lands on the screens that show it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum CanvasLayout {
    /// Each screen shows its own part (its *Only part of the picture*).
    #[default]
    EachItsPart,
    /// Thrown from a seat: `eye` looking at `target`, `fov_deg` top to
    /// bottom, the canvas's own shape.
    FromSeat {
        eye: [f32; 3],
        target: [f32; 3],
        #[serde(default = "default_fov")]
        fov_deg: f32,
    },
    /// Thrown in parallel from `eye` towards `target`, `width` metres wide.
    Across {
        eye: [f32; 3],
        target: [f32; 3],
        width: f32,
    },
    /// A layout a later NewQ wrote that this one doesn't know: kept as it was
    /// written (and written back), drawn as *Each screen its part*.
    #[serde(untagged)]
    Other(Kept),
}

fn default_fov() -> f32 {
    50.0
}

impl CanvasLayout {
    pub fn is_default(&self) -> bool {
        *self == CanvasLayout::EachItsPart
    }

    /// Whether the canvas is thrown (a seat or across), not each its part.
    pub fn is_thrown(&self) -> bool {
        matches!(
            self,
            CanvasLayout::FromSeat { .. } | CanvasLayout::Across { .. }
        )
    }
}

/// The throw of `layout` for a canvas `aspect` wide per high (the module's
/// words): None for *Each screen its part* (and a later NewQ's layout). A
/// seat whose numbers can't make a throw (its eye at its aim, a number that
/// isn't one) throws nothing: every screen showing it is black, the same on
/// every computer and in every user.
pub fn throw_matrix(layout: &CanvasLayout, aspect: f32) -> Option<Mat4> {
    let aspect = if aspect.is_finite() && aspect > 1e-3 {
        aspect.min(1e3)
    } else {
        16.0 / 9.0
    };
    let (eye, target) = match layout {
        CanvasLayout::FromSeat { eye, target, .. } | CanvasLayout::Across { eye, target, .. } => {
            (*eye, *target)
        }
        CanvasLayout::EachItsPart | CanvasLayout::Other(_) => return None,
    };
    let Some(view) = view_of(eye, target) else {
        return Some(NOTHING);
    };
    // (Rows: u w, v w, depth, w; written column-major below.)
    let rows: [[f32; 4]; 4] = match layout {
        CanvasLayout::FromSeat { fov_deg, .. } => {
            let fov = if fov_deg.is_finite() {
                fov_deg.clamp(FOV_RANGE.0, FOV_RANGE.1)
            } else {
                default_fov()
            };
            let f = 1.0 / (fov.to_radians() * 0.5).tan();
            // In the view, x right, y up, the aim down -z; depth d = -z:
            // u = 0.5 + 0.5 f/a x/d, v = 0.5 - 0.5 f y/d.
            [
                [0.5 * f / aspect, 0.0, -0.5, 0.0],
                [0.0, -0.5 * f, -0.5, 0.0],
                [0.0, 0.0, -1.0, 0.0],
                [0.0, 0.0, -1.0, 0.0],
            ]
        }
        CanvasLayout::Across { width, .. } => {
            let w = super::geometry::size(*width);
            let h = w / aspect;
            [
                [1.0 / w, 0.0, 0.0, 0.5],
                [0.0, -1.0 / h, 0.0, 0.5],
                [0.0, 0.0, -1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ]
        }
        CanvasLayout::EachItsPart | CanvasLayout::Other(_) => return None,
    };
    let mut proj = [[0.0f32; 4]; 4];
    for (r, row) in rows.iter().enumerate() {
        for (c, v) in row.iter().enumerate() {
            proj[c][r] = *v;
        }
    }
    let m = maths::mul(&proj, &view);
    Some(if m.iter().flatten().all(|v| v.is_finite()) {
        m
    } else {
        NOTHING
    })
}

/// A throw that reaches nothing: every point black.
pub const NOTHING: Mat4 = [[0.0; 4]; 4];

/// The view from `eye` towards `target`, Y up; straight up or down, the
/// picture's top is towards -Z (upstage) looking down, +Z looking up. None
/// when the two are one place or aren't numbers.
fn view_of(eye: Vec3, target: Vec3) -> Option<Mat4> {
    if !maths::finite(eye) || !maths::finite(target) {
        return None;
    }
    let dir = maths::normalize(maths::sub(target, eye))?;
    let up = if dir[1].abs() > 0.999 {
        [0.0, 0.0, if dir[1] < 0.0 { -1.0 } else { 1.0 }]
    } else {
        [0.0, 1.0, 0.0]
    };
    maths::look_at(eye, target, up)
}

/// Where world point `p` lands on the canvas through throw `m`: `(u, v)` in
/// 0..1, or None outside the throw or behind the seat (black). The shaders'
/// sum, on the processor.
pub fn thrown(m: &Mat4, p: Vec3) -> Option<[f32; 2]> {
    let c = maths::transform4(m, [p[0], p[1], p[2], 1.0]);
    if !(c[2] > 0.0 && c[3] > 1e-6) {
        return None;
    }
    let uv = [c[0] / c[3], c[1] / c[3]];
    uv.iter().all(|v| (0.0..=1.0).contains(v)).then_some(uv)
}

/// A model's UV wrapped into 0..1 (`fract`, as WGSL's: `v - floor(v)`); NaN
/// or infinite is 0.
pub fn wrap(v: f32) -> f32 {
    if v.is_finite() {
        let f = v - v.floor();
        // (A tiny negative v can round to 1.0.)
        if f >= 1.0 { 0.0 } else { f }
    } else {
        0.0
    }
}

impl crate::show::Show {
    /// The size of canvas `output`'s picture, as every computer works it out
    /// (its own picture size, else 1920 × 1080: a canvas has no monitor).
    pub fn canvas_size(&self, output: crate::show::OutputId) -> (u32, u32) {
        self.output(output)
            .and_then(|o| o.picture)
            .filter(|(w, h)| *w > 0 && *h > 0)
            .unwrap_or((1920, 1080))
    }

    /// The throw a screen showing display `output` takes its picture by: Some
    /// only for a canvas (`is_canvas`) laid out from a seat or straight
    /// across. An LED wall's display (with a monitor) is never laid out.
    pub fn canvas_throw(&self, output: crate::show::OutputId) -> Option<Mat4> {
        let o = self.output(output)?;
        if !o.layout.is_thrown() || !self.is_canvas(output) {
            return None;
        }
        let (w, h) = self.canvas_size(output);
        throw_matrix(&o.layout, w as f32 / h as f32)
    }
}

#[cfg(test)]
#[path = "layout_tests.rs"]
pub(crate) mod tests;
