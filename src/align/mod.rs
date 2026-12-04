//! Camera alignment (2D): one camera sees the whole projection surface; each
//! projector in turn throws white, black and Gray-code stripes (columns and
//! rows, each with its inverse), the camera grabs a frame after each, and
//! from what it saw every projector gets a mesh warp and a blend map so that
//! one picture lands straight and even across them (`.claude/notes/areas/
//! compositor-and-displays.md`, "Camera alignment").
//!
//! - `patterns`: what is thrown, and its pictures;
//! - `decode`: per camera pixel, which projector pixel lit it (and how surely);
//! - `fit`: a smooth, robust map from those correspondences, holes filled;
//! - `solve`: the canvas in the camera's view, each projector's part of the
//!   picture, mesh and blend map, and the words for the user;
//! - `capture`: the sequencer that shows the patterns and waits for the
//!   camera (a pure state machine, driven by the app or a test);
//! - `camera`: the frames from a camera, through FFmpeg;
//! - `session`: what the Displays page's window and the app share, and what
//!   Apply writes;
//! - `light`: the brightness and colour match: the camera's response, each
//!   projector's colour and the wall's brightness from flat fields, and what
//!   each display's light is multiplied by (`blend::LightMatch`);
//! - `place`: in 3D, each projector's place and lens on the 3D stage from
//!   what the camera saw, the camera's own place found from stage corners
//!   matched in its picture (the line-up solver, `calib`, for both);
//! - `sim`: a simulated rig (the tests', and the simulated camera offered
//!   with `NEWQ_ALIGN_SIMULATE=1`); `sim3d` its 3D world.
//!
//! Pure except `camera`. Tried only in simulation: no real camera or
//! projector has been near it.

pub mod camera;
pub mod capture;
pub mod decode;
pub mod fit;
pub mod light;
pub mod patterns;
pub(crate) mod place;
pub mod session;
pub mod sim;
pub(crate) mod sim3d;
pub mod solve;

#[cfg(test)]
mod light_tests;
#[cfg(test)]
mod place_tests;
#[cfg(test)]
pub(crate) mod tests;

use std::sync::Arc;

/// A camera frame, in grey (luma, 0-255), row by row, and its colour
/// (red, green, blue, 0-255, row by row) when the camera was opened for it
/// (the brightness and colour match).
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub luma: Arc<Vec<u8>>,
    pub rgb: Option<Arc<Vec<u8>>>,
}

/// A pixel's luma from its red, green and blue codes (BT.601's weights, in
/// 256ths, rounded).
pub fn luma_of(r: u8, g: u8, b: u8) -> u8 {
    ((77 * r as u32 + 150 * g as u32 + 29 * b as u32 + 128) >> 8) as u8
}

impl Frame {
    pub fn new(width: u32, height: u32, luma: Vec<u8>) -> Frame {
        debug_assert_eq!(luma.len(), (width * height) as usize);
        Frame {
            width,
            height,
            luma: Arc::new(luma),
            rgb: None,
        }
    }

    /// A colour frame (its luma worked out from it).
    pub fn from_rgb(width: u32, height: u32, rgb: Vec<u8>) -> Frame {
        debug_assert_eq!(rgb.len(), (width * height * 3) as usize);
        let luma = rgb
            .as_chunks::<3>()
            .0
            .iter()
            .map(|p| luma_of(p[0], p[1], p[2]))
            .collect();
        Frame {
            width,
            height,
            luma: Arc::new(luma),
            rgb: Some(Arc::new(rgb)),
        }
    }

    /// The same frame in grey only (its colour let go).
    pub fn grey(&self) -> Frame {
        Frame {
            rgb: None,
            ..self.clone()
        }
    }

    /// A frame of one level.
    pub fn flat(width: u32, height: u32, level: u8) -> Frame {
        Frame::new(width, height, vec![level; (width * height) as usize])
    }

    pub fn at(&self, x: u32, y: u32) -> u8 {
        self.luma[(y * self.width + x) as usize]
    }
}
