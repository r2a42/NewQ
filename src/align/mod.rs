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
//! - `camera`: the frames from a camera, through FFmpeg.
//!
//! Pure except `camera`. Tried only in simulation (`sim`, the tests): no real
//! camera or projector has been near it.

// (Until the app uses it, in the next commit.)
#![allow(dead_code)]

pub mod camera;
pub mod capture;
pub mod decode;
pub mod fit;
pub mod patterns;
pub mod solve;

#[cfg(test)]
pub mod sim;
#[cfg(test)]
mod tests;

use std::sync::Arc;

/// A camera frame, in grey (luma, 0-255), row by row.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub luma: Arc<Vec<u8>>,
}

impl Frame {
    pub fn new(width: u32, height: u32, luma: Vec<u8>) -> Frame {
        debug_assert_eq!(luma.len(), (width * height) as usize);
        Frame {
            width,
            height,
            luma: Arc::new(luma),
        }
    }

    /// A frame of one level.
    pub fn flat(width: u32, height: u32, level: u8) -> Frame {
        Frame::new(width, height, vec![level; (width * height) as usize])
    }

    pub fn at(&self, x: u32, y: u32) -> u8 {
        self.luma[(y * self.width + x) as usize]
    }

    /// How much of `other` differs from this frame by more than `noise`
    /// levels, as a share of the pixels looked at (every 4th pixel each
    /// way). 1 for frames of different sizes.
    pub fn changed_share(&self, other: &Frame, noise: u8) -> f32 {
        if self.width != other.width || self.height != other.height {
            return 1.0;
        }
        let (mut seen, mut changed) = (0u32, 0u32);
        for y in (0..self.height).step_by(4) {
            let row = (y * self.width) as usize;
            for x in (0..self.width as usize).step_by(4) {
                seen += 1;
                if self.luma[row + x].abs_diff(other.luma[row + x]) > noise {
                    changed += 1;
                }
            }
        }
        changed as f32 / seen.max(1) as f32
    }
}

/// A point in the camera's picture or a projector's, in pixels (x right, y
/// down; a pixel's centre is at its index plus a half).
pub type Px = [f64; 2];
