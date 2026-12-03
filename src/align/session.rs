//! What the Displays page's alignment window and the app share (the window's
//! state in `UiState::align`, the run in `app/align.rs`), and what Apply
//! writes into the show (`apply`, pure: a test checks it).

use super::Frame;
use super::capture::Progress;
use super::decode::Decoded;
use super::solve::{CanvasChoice, Quad, Solved};
use crate::show::{OutputId, PartOf, Show};
use std::sync::Arc;

/// The camera choice that stands for the simulated rig (`sim.rs`), offered
/// only when `NEWQ_ALIGN_SIMULATE=1` (for trying the steps without a camera).
pub const SIMULATED_CAMERA: &str = "Simulated camera (for trying)";

/// Whether the simulated camera is offered.
pub fn simulate() -> bool {
    std::env::var("NEWQ_ALIGN_SIMULATE").is_ok_and(|v| v == "1")
}

/// What the user chose.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// The camera, as a camera cue names it.
    pub camera: String,
    /// The size to take its frames at.
    pub size: (u32, u32),
    pub fps: u32,
    /// The displays to align, in order.
    pub displays: Vec<OutputId>,
    /// The latency allowance: after the camera's picture changes, how long
    /// more before a frame is taken (milliseconds).
    pub latency_ms: u32,
    /// How long a projector's white may take to show in the camera before
    /// it is taken as unseen (seconds).
    pub wait_s: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            camera: String::new(),
            size: (1920, 1080),
            fps: 30,
            displays: Vec::new(),
            latency_ms: 200,
            wait_s: 4.0,
        }
    }
}

impl Settings {
    /// The sequencer's timing for these settings (the numbers kept sane:
    /// they may come from anywhere).
    pub fn timing(&self) -> super::capture::Timing {
        let latency = self.latency_ms.min(5000);
        let wait = if self.wait_s.is_finite() {
            self.wait_s.clamp(0.5, 30.0)
        } else {
            4.0
        };
        super::capture::Timing {
            latency: std::time::Duration::from_millis(latency as u64),
            first_wait: std::time::Duration::from_secs_f32(wait),
            stripe_wait: std::time::Duration::from_secs_f32((wait * 0.4).max(0.5)),
            ..Default::default()
        }
    }
}

/// A solved alignment and what it was made from (kept so the canvas can be
/// set again without capturing again).
pub struct Outcome {
    pub solved: Solved,
    /// The camera's picture with every projector white (for the result view).
    pub still: Frame,
    /// The displays, in the order solved (`ProjectorOut::index`), and names.
    pub displays: Vec<(OutputId, String)>,
    pub decoded: Vec<Decoded>,
}

/// Where the window is.
#[derive(Clone, Default)]
pub enum Status {
    #[default]
    Idle,
    Capturing(Progress),
    Solving,
    Solved(Arc<Outcome>),
    Failed(String),
}

/// What the window asks the app for.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// Open the camera to look through it (or close it).
    Look(bool),
    Start,
    Cancel,
    /// Solve again with the canvas chosen otherwise.
    Resolve(CanvasChoice),
}

/// The window's state (in `UiState`).
#[derive(Default)]
pub struct AlignUi {
    pub open: bool,
    pub settings: Settings,
    pub status: Status,
    pub request: Option<Request>,
    /// The camera's latest frame while looking or capturing (the app puts
    /// it here at the preview governor's pace), and why the camera stopped.
    pub live: Option<(u64, Frame)>,
    pub looking: bool,
    pub camera_error: Option<String>,
    /// The canvas's corners while the user drags them on the still.
    pub corners: Option<Quad>,
    /// What the last Apply did, in words.
    pub applied: Option<String>,
    /// The show the capture was started in (`UiState::show_epoch`): a result
    /// is applied only to that show.
    pub epoch: u64,
}

/// The picture the aligned displays share: the one they already all show a
/// part of, if they do; otherwise None (Apply makes one).
pub fn shared_picture(show: &Show, displays: &[OutputId]) -> Option<OutputId> {
    let mut parts = displays.iter().map(|d| show.part_of(*d).map(|p| p.display));
    let first = parts.next()??;
    parts.all(|p| p == Some(first)).then_some(first)
}

/// Write `solved` into the show: each solved display shows its part of one
/// picture (the one they share, or a new display "Aligned picture" of the
/// solve's size, which cues are then sent to), with its mesh and its blend
/// map; its corner pin, black level and gamma are kept, its faded edges are
/// set to none (the map does their work). Returns the picture's display and
/// the words to say.
pub fn apply(show: &mut Show, outcome: &Outcome) -> (OutputId, String) {
    let ids: Vec<OutputId> = outcome.displays.iter().map(|(id, _)| *id).collect();
    let (picture, made) = match shared_picture(show, &ids) {
        Some(p) => (p, false),
        None => {
            let id = show.add_display();
            if let Some(o) = show.outputs.iter_mut().find(|o| o.id == id) {
                o.name = "Aligned picture".into();
                o.picture = Some(outcome.solved.picture);
            }
            (id, true)
        }
    };
    let mut done = Vec::new();
    for p in &outcome.solved.projectors {
        let Some((id, name)) = outcome.displays.get(p.index) else {
            continue;
        };
        let Some(o) = show.outputs.iter_mut().find(|o| o.id == *id) else {
            continue;
        };
        o.part_of = Some(PartOf {
            display: picture,
            area: p.part,
        });
        o.mesh = Some(p.mesh.clone());
        o.blend.left = 0.0;
        o.blend.right = 0.0;
        o.blend.top = 0.0;
        o.blend.bottom = 0.0;
        o.blend.map = Some(Arc::new(p.blend.clone()));
        done.push(name.clone());
    }
    let words = if made {
        format!(
            "Aligned {}. They show parts of a new display, \"Aligned picture\": send cues to \
             it. Each one's warp can still be moved by hand, and Undo puts them back.",
            done.join(", ")
        )
    } else {
        format!(
            "Aligned {}. Each one's warp can still be moved by hand, and Undo puts them back.",
            done.join(", ")
        )
    };
    (picture, words)
}
