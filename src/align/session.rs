//! What the Displays page's alignment window and the app share (the window's
//! state in `UiState::align`, the run in `app/align.rs`), and what Apply
//! writes into the show (`apply`, pure: a test checks it).

use super::Frame;
use super::capture::Progress;
use super::decode::Decoded;
use super::place::{CameraSolved, Placed, Screens};
use super::solve::{CanvasChoice, Quad, Solved};
use crate::calib::Refusal;
use crate::show::{OutputId, PartOf, Show};
use crate::stage3d::projector::AlignCamera;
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
    /// Also match the projectors' brightness and colour (flat fields after
    /// the stripes, the camera opened in colour).
    pub light: bool,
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
            light: true,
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
    /// What was read of each (shared: setting the canvas again reuses it
    /// without copying it).
    pub decoded: Vec<Arc<Decoded>>,
    /// Every display captured, its name and what was read of it, for
    /// placing the projectors on the 3D stage (`place`): those of mapped
    /// projectors are here and not in `displays` (their picture is the
    /// stage's: a 2D warp isn't theirs).
    pub stage: Vec<(OutputId, String, Arc<Decoded>)>,
}

/// The 3D part of the window (`align::place`): the camera's points as the
/// operator matches them (a draft: Apply keeps them in the show), the
/// camera solved from them, and the projectors placed.
#[derive(Default)]
pub struct PlaceUi {
    /// The camera's points being matched, and the picture's size.
    pub camera: AlignCamera,
    /// The field of view across entered (degrees; 0 until set).
    pub fov: f64,
    /// Whether the draft is set up for the result in the window: the app
    /// clears it (with the rest) when a new capture is solved, so a new
    /// capture starts again while setting the canvas again keeps it.
    pub set_up: bool,
    /// The show (`UiState::show_epoch`) the draft is for: another show
    /// starts it again.
    pub epoch: u64,
    /// The stage's screens, for the key they were made at (`Stage3d::
    /// shape_key` and the models' read state: a model read later counts).
    pub screens: Option<(u64, Arc<Screens>)>,
    /// The camera solved from the points, for the key they were solved at
    /// (`align_place::camera_key`).
    pub solved: Option<(u64, Result<CameraSolved, Refusal>)>,
    /// How many times it was solved (tests: only when the points change, not
    /// while a dot is dragged).
    pub solves: usize,
    /// The corner whose dot is being dragged (the camera is solved when it
    /// is let go).
    pub dragging: Option<usize>,
    /// Placing on a thread.
    pub placing: bool,
    pub placed: Option<Arc<PlacedRun>>,
    /// Why *Place the projectors* didn't start, in words.
    pub note: Option<String>,
}

/// The projectors placed, and what Apply writes with them.
#[derive(Clone, Debug)]
pub struct PlacedRun {
    pub placed: Vec<Placed>,
    /// The camera as it was found (kept in the show by Apply).
    pub camera: AlignCamera,
    /// The camera solve it was placed from (`PlaceUi::solved`'s key): an
    /// answer for a camera that has changed since is neither shown nor
    /// applied.
    pub camera_key: u64,
    /// What placing depended on in the show (`place::placing_key`) and the
    /// show (`UiState::show_epoch`): Apply refuses if either changed.
    pub stage_key: u64,
    pub epoch: u64,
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
    /// Place the projectors on the 3D stage from the camera solved in
    /// `PlaceUi` (on a thread).
    Place,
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
    /// Asking whether to start while cues play.
    pub confirming: bool,
    /// The show the capture was started in (`UiState::show_epoch`): a result
    /// is applied only to that show.
    pub epoch: u64,
    /// How the brightness and colour are matched (the result's *Match* and
    /// colour choice), and whether the camera's still shows the wall as it
    /// will be after.
    pub light: super::light::Choice,
    pub show_after: bool,
    /// Placing the projectors on the 3D stage.
    pub place: PlaceUi,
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
/// set to none (the map does their work), and its brightness and colour
/// match as `light` chooses (none when it wasn't captured or can't be
/// trusted: one made for an earlier warp would be wrong). Returns the
/// picture's display and the words to say; Err (and nothing written) when
/// none of the solved displays is in the show any more.
pub fn apply(
    show: &mut Show,
    outcome: &Outcome,
    light: &super::light::Choice,
) -> Result<(OutputId, String), String> {
    let here: Vec<OutputId> = outcome
        .solved
        .projectors
        .iter()
        .filter_map(|p| outcome.displays.get(p.index).map(|(id, _)| *id))
        .filter(|id| show.output(*id).is_some())
        .collect();
    if here.is_empty() {
        return Err(
            "None of the aligned displays is in the show any more: nothing was applied.".into(),
        );
    }
    let ids: Vec<OutputId> = outcome.displays.iter().map(|(id, _)| *id).collect();
    let mut shape_words = String::new();
    let (picture, made) = match shared_picture(show, &ids) {
        Some(p) => {
            // Its size is kept (cues are made for it); the canvas's shape
            // may not be its shape: said, with the size that would be.
            let have = show
                .output(p)
                .and_then(|o| o.picture)
                .unwrap_or((1920, 1080));
            let want = outcome.solved.picture;
            let ratio = |s: (u32, u32)| s.0 as f64 / s.1.max(1) as f64;
            if (ratio(have) / ratio(want) - 1.0).abs() > 0.02 {
                let name = show.output(p).map_or("", |o| o.name.as_str()).to_string();
                shape_words = format!(
                    " {name} is {}×{}, but the canvas is the shape of {}×{}: the picture is \
                     stretched to it. Set {name}'s picture size to {}×{} to keep its shape.",
                    have.0,
                    have.1,
                    want.0,
                    want.1,
                    (have.1 as f64 * ratio(want)).round(),
                    have.1
                );
            }
            (p, false)
        }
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
        o.blend.light = match &outcome.solved.light {
            Some(Ok(l)) => l
                .projectors
                .iter()
                .find(|lp| lp.index == p.index)
                .and_then(|lp| l.light_match(lp, light))
                .map(Arc::new),
            _ => None,
        };
        done.push(name.clone());
    }
    let light_words = match &outcome.solved.light {
        Some(Ok(l)) => {
            let e = l.evenness(light);
            use super::light::Colour;
            let colour = match light.colour {
                _ if !l.colour => Colour::Off,
                Colour::Matrix if !l.has_matrix() => Colour::Channels,
                c => c,
            };
            format!(
                " Brightness matched{} (the darkest white was {:.0}% of the brightest; worked \
                 out from the camera's readings, {:.0}% now: look at the projection surface).",
                match colour {
                    Colour::Off => "",
                    Colour::Channels => ", and the whites",
                    Colour::Matrix => ", and the whites and primaries",
                },
                e.before * 100.0,
                e.after * 100.0,
            )
        }
        Some(Err(_)) => " Brightness and colour weren't matched (see why above).".into(),
        None => String::new(),
    };
    let words = if made {
        format!(
            "Aligned {}. They show parts of a new display, \"Aligned picture\": send cues to \
             it. Each one's warp can still be moved by hand, and Undo puts them \
             back.{light_words}",
            done.join(", ")
        )
    } else {
        format!(
            "Aligned {}. Each one's warp can still be moved by hand, and Undo puts them \
             back.{shape_words}{light_words}",
            done.join(", ")
        )
    };
    Ok((picture, words))
}
