//! Camera alignment in the app (`align/`, the Displays page's window
//! `ui/align_ui.rs`): the camera while the window looks through it or a
//! capture runs; the sequencer stepped each pass; its patterns drawn full
//! screen on the aligned displays' monitors, over black (nothing of the
//! show, no edge blend, no mapped or MPCDI picture: the show itself is not
//! touched, and when the overlay goes the monitors draw what they did); and
//! the decode and solve on a thread. Only this computer's displays.

use super::App;
use crate::align::Frame;
use crate::align::camera::CameraFeed;
use crate::align::capture::{Camera, Capture, Displays};
use crate::align::decode::{Captures, Settings as DecodeSettings, decode};
use crate::align::patterns::Pattern;
use crate::align::session::{Outcome, Request, SIMULATED_CAMERA, Status, simulate};
use crate::align::sim::{Rig, SimFeed};
use crate::align::solve::{CanvasChoice, ProjectorIn, SolveSettings, solve};
use crate::gpu::{self, Geometry, LayerTexture};
use crate::render::{OutputGroup, OutputLayer};
use crate::show::{ColorAdjust, Fit, OutputId};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How often the loop comes round while the camera is open.
const ALIGN_TICK: Duration = Duration::from_millis(15);

/// The camera: a real one, or the simulated rig.
enum Feed {
    Camera(CameraFeed),
    Sim(SimFeed),
}

impl Feed {
    fn camera(&self) -> &dyn Camera {
        match self {
            Feed::Camera(c) => c,
            Feed::Sim(s) => s,
        }
    }

    fn error(&self) -> Option<String> {
        match self {
            Feed::Camera(c) => c.error(),
            Feed::Sim(_) => None,
        }
    }

    /// Tell the simulated rig what the projectors show.
    fn show(&self, shown: Option<(usize, Pattern)>) {
        if let Feed::Sim(s) = self {
            s.show(shown);
        }
    }
}

/// A capture under way.
struct Running {
    capture: Capture,
    displays: Vec<OutputId>,
    names: Vec<String>,
    sizes: Vec<(u32, u32)>,
    /// What the overlay shows: (which display, pattern); None, all black.
    asked: Option<(usize, Pattern)>,
    /// Passes drawn with `asked` up on every monitor since it was asked.
    drawn: u32,
    /// Displays here with no window (only with the simulated camera): a
    /// pattern is up as soon as it is asked.
    windowless: bool,
}

/// The sequencer's view of the overlay.
struct Overlay<'a> {
    asked: &'a mut Option<(usize, Pattern)>,
    drawn: &'a mut u32,
    windowless: bool,
}

impl Displays for Overlay<'_> {
    fn show(&mut self, which: usize, pattern: Pattern) {
        *self.asked = Some((which, pattern));
        *self.drawn = 0;
    }
    fn shown(&self) -> bool {
        self.windowless || *self.drawn >= 2
    }
    fn restore(&mut self) {
        *self.asked = None;
    }
}

#[derive(Default)]
pub(super) struct AlignState {
    feed: Option<Feed>,
    run: Option<Running>,
    solving: Option<crossbeam_channel::Receiver<Result<Outcome, String>>>,
    /// Each monitor's pattern texture, and what it shows.
    textures: HashMap<usize, ((usize, Pattern), Arc<LayerTexture>)>,
    /// The monitors the overlay covered at the last pass.
    covered: HashSet<usize>,
}

impl App {
    /// The size of the monitor display `id` is on here, if it is one of this
    /// computer's whole displays with a window.
    fn align_monitor(&self, id: OutputId) -> Option<(u32, u32)> {
        let o = self.show.output(id)?;
        if !o.is_on(self.ui.net.me.id) || o.is_sub_display() {
            return None;
        }
        let t = self.targets.get(&id)?;
        self.screens.get(&t.monitor).map(|s| s.size)
    }

    /// Open the camera the window chose (or the simulated rig, for the
    /// displays chosen). None, with the reason in the window, if it can't.
    fn align_open(&mut self) -> bool {
        if self.align.feed.is_some() {
            return true;
        }
        let s = self.ui.align.settings.clone();
        if s.camera == SIMULATED_CAMERA && simulate() {
            let sizes: Vec<(u32, u32)> = s.displays.iter().map(|d| self.align_size(*d)).collect();
            let sizes = if sizes.is_empty() {
                vec![(1280, 720), (1280, 720)]
            } else {
                sizes
            };
            self.align.feed = Some(Feed::Sim(SimFeed::start(Rig::demo((960, 540), &sizes))));
            return true;
        }
        let Some(ff) = self.engine.ff.clone() else {
            self.ui.align.camera_error =
                Some("FFmpeg wasn't found, so no camera can be opened.".into());
            return false;
        };
        match CameraFeed::open(&ff, &s.camera, s.size, s.fps) {
            Ok(f) => {
                self.ui.align.camera_error = None;
                self.align.feed = Some(Feed::Camera(f));
                true
            }
            Err(e) => {
                self.ui.align.camera_error = Some(e);
                false
            }
        }
    }

    /// A display's size for alignment: its monitor's, or (simulated, with
    /// no window) its picture's or 1280 × 720.
    fn align_size(&self, id: OutputId) -> (u32, u32) {
        self.align_monitor(id).unwrap_or_else(|| {
            self.show
                .output(id)
                .and_then(|o| o.picture)
                .unwrap_or((1280, 720))
        })
    }

    /// Start a capture of the chosen displays.
    fn align_start(&mut self) {
        let s = self.ui.align.settings.clone();
        if s.displays.is_empty() {
            self.ui.align.status = Status::Failed("Choose the displays to align first.".into());
            return;
        }
        let simulated = s.camera == SIMULATED_CAMERA && simulate();
        let mut names = Vec::new();
        let mut sizes = Vec::new();
        let mut windowless = false;
        for d in &s.displays {
            let name = self
                .show
                .output(*d)
                .map_or_else(|| "A display".to_string(), |o| o.name.clone());
            match self.align_monitor(*d) {
                Some(size) => sizes.push(size),
                None if simulated => {
                    windowless = true;
                    sizes.push(self.align_size(*d));
                }
                None => {
                    self.ui.align.status = Status::Failed(format!(
                        "{name} isn't shown on a monitor of this computer, so it can't show the \
                         patterns: choose its monitor first."
                    ));
                    return;
                }
            }
            names.push(name);
        }
        if simulated {
            // The rig is made for these displays.
            self.align.feed = None;
        }
        if !self.align_open() {
            self.ui.align.status = Status::Failed(
                self.ui
                    .align
                    .camera_error
                    .clone()
                    .unwrap_or_else(|| "The camera couldn't be opened.".into()),
            );
            return;
        }
        log::info!(
            "align: capturing {} display(s): {}",
            names.len(),
            names.join(", ")
        );
        self.align.run = Some(Running {
            capture: Capture::new(sizes.clone(), names.clone(), s.timing()),
            displays: s.displays.clone(),
            names,
            sizes,
            asked: None,
            drawn: 0,
            windowless,
        });
    }

    /// Solve `captures` (or decoded readings, to set the canvas again) on a
    /// thread.
    fn align_solve(&mut self, work: Work, displays: Vec<(OutputId, String)>, canvas: CanvasChoice) {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let said = tx.clone();
        let spawned = std::thread::Builder::new()
            .name("align-solve".into())
            .spawn(move || {
                let _said = crate::crash::OnPanic(move || {
                    let _ = said.try_send(Err(
                        "Working out the alignment failed unexpectedly (the log has why)."
                            .to_string(),
                    ));
                });
                let (decoded, still) = match work {
                    Work::Captured(captures, sizes) => {
                        let decoded: Vec<_> = captures
                            .iter()
                            .zip(&sizes)
                            .map(|(c, size)| decode(c, *size, &DecodeSettings::default()))
                            .collect();
                        (decoded, still_of(&captures))
                    }
                    Work::Again(decoded, still) => (decoded, still),
                };
                let inputs: Vec<ProjectorIn> = decoded
                    .iter()
                    .zip(&displays)
                    .map(|(d, (_, name))| ProjectorIn {
                        name: name.clone(),
                        decoded: d,
                    })
                    .collect();
                let settings = SolveSettings {
                    canvas,
                    ..SolveSettings::default()
                };
                let result = solve(&inputs, &settings).map(|solved| Outcome {
                    solved,
                    still,
                    displays: displays.clone(),
                    decoded: decoded.clone(),
                });
                let _ = tx.send(result);
            });
        match spawned {
            Ok(_) => {
                self.align.solving = Some(rx);
                self.ui.align.status = Status::Solving;
            }
            Err(e) => {
                self.ui.align.status =
                    Status::Failed(format!("Working out the alignment couldn't start: {e}"));
            }
        }
    }

    /// Each pass: the window's request, the capture's next step, the
    /// camera's latest frame for the window, and the solve's answer.
    pub(super) fn align_pass(&mut self) {
        if let Some(req) = self.ui.align.request.take() {
            match req {
                Request::Look(on) => {
                    self.ui.align.looking = on;
                    if on {
                        self.align.feed = None;
                        self.align_open();
                    }
                }
                Request::Start => {
                    if self.align.run.is_none() && self.align.solving.is_none() {
                        self.align_start();
                    }
                }
                Request::Cancel => {
                    if let Some(run) = self.align.run.as_mut() {
                        let mut o = Overlay {
                            asked: &mut run.asked,
                            drawn: &mut run.drawn,
                            windowless: run.windowless,
                        };
                        run.capture.cancel(&mut o);
                    }
                    self.align.run = None;
                    self.align.solving = None;
                    self.ui.align.status = Status::Idle;
                    log::info!("align: cancelled; the displays are back as they were");
                }
                Request::Resolve(canvas) => {
                    if let Status::Solved(outcome) = &self.ui.align.status {
                        let work = Work::Again(outcome.decoded.clone(), outcome.still.clone());
                        let displays = outcome.displays.clone();
                        self.align_solve(work, displays, canvas);
                    }
                }
            }
        }
        // The window closed: let the camera go (and stop a capture).
        if !self.ui.align.open && self.align.run.is_some() {
            self.ui.align.request = Some(Request::Cancel);
        }
        let mut finished = None;
        if let (Some(run), Some(feed)) = (self.align.run.as_mut(), self.align.feed.as_ref()) {
            let mut o = Overlay {
                asked: &mut run.asked,
                drawn: &mut run.drawn,
                windowless: run.windowless,
            };
            let progress = run.capture.step(Instant::now(), feed.camera(), &mut o);
            feed.show(run.asked);
            if let Some(e) = feed.error() {
                run.capture.cancel(&mut Overlay {
                    asked: &mut run.asked,
                    drawn: &mut run.drawn,
                    windowless: run.windowless,
                });
                self.ui.align.status = Status::Failed(e);
                self.align.run = None;
            } else if run.capture.stalled {
                // (It has put the displays back already.)
                self.ui.align.status = Status::Failed(progress.words);
                self.align.run = None;
            } else if run.capture.finished() {
                finished = self.align.run.take();
            } else {
                self.ui.align.status = Status::Capturing(progress);
            }
        }
        if let Some(run) = finished {
            let displays: Vec<(OutputId, String)> =
                run.displays.iter().copied().zip(run.names).collect();
            self.align_solve(
                Work::Captured(run.capture.captures, run.sizes),
                displays,
                CanvasChoice::Largest,
            );
            if !self.ui.align.looking {
                self.align.feed = None;
            }
        }
        if let Some(rx) = &self.align.solving
            && let Ok(result) = rx.try_recv()
        {
            self.align.solving = None;
            self.ui.align.corners = None;
            self.ui.align.status = match result {
                Ok(o) => {
                    for w in &o.solved.words {
                        log::info!("align: {w}");
                    }
                    Status::Solved(Arc::new(o))
                }
                Err(e) => {
                    log::warn!("align: {e}");
                    Status::Failed(e)
                }
            };
        }
        // Nothing needs the camera: let it go.
        let wanted = self.align.run.is_some() || (self.ui.align.open && self.ui.align.looking);
        if !wanted {
            self.align.feed = None;
            self.ui.align.live = None;
        }
        if let Some(feed) = &self.align.feed {
            if let Some(e) = feed.error() {
                self.ui.align.camera_error = Some(e);
            }
            // (An Arc clone: the window draws it at the preview governor's
            // pace.)
            self.ui.align.live = feed.camera().latest();
        }
    }

    pub(super) fn align_wake(&self, now: Instant) -> Option<Instant> {
        (self.align.feed.is_some() || self.align.run.is_some() || self.align.solving.is_some())
            .then(|| now + ALIGN_TICK)
    }

    /// Each covered monitor's list while a capture runs: its pattern full
    /// screen (or nothing: black). Monitors whose list changed (or that the
    /// overlay just left) are in the second list. A pattern whose texture
    /// isn't in yet leaves `waiting` set.
    pub(super) fn align_lists(
        &mut self,
        gpu: &gpu::Gpu,
        screens: &[(usize, Vec<OutputId>, (u32, u32))],
        waiting: &mut bool,
    ) -> (HashMap<usize, Vec<OutputGroup>>, Vec<usize>) {
        let mut out = HashMap::new();
        let mut changed = Vec::new();
        let Some(run) = self.align.run.as_mut() else {
            changed.extend(self.align.covered.drain());
            self.align.textures.clear();
            return (out, changed);
        };
        let mut all_in = true;
        let mut covered = HashSet::new();
        for (m, outputs, size) in screens {
            let Some(which) = run.displays.iter().position(|d| outputs.contains(d)) else {
                continue;
            };
            covered.insert(*m);
            let list = match run.asked {
                Some((w, p)) if w == which => {
                    let fresh = self.align.textures.get(m).is_some_and(|((w0, p0), t)| {
                        *w0 == w && *p0 == p && (t.width, t.height) == *size
                    });
                    if !fresh {
                        let img = crate::media::video::RgbaImage {
                            width: size.0,
                            height: size.1,
                            data: p.rgba(*size),
                        };
                        // A new texture for each pattern: "filled" then
                        // means this pattern is in (a reused one is filled
                        // with the last, and the sequencer would take its
                        // picture under this one's name); its arrival
                        // redraws the monitor (`uploads_waiting`).
                        let tex = super::renew_rgba(gpu, self.uploader.as_ref(), None, img);
                        self.align.textures.insert(*m, ((w, p), tex));
                        changed.push(*m);
                    }
                    let tex = self.align.textures[m].1.clone();
                    if tex.is_filled() {
                        vec![whole(tex, *size)]
                    } else {
                        all_in = false;
                        *waiting = true;
                        Vec::new()
                    }
                }
                _ => {
                    if self.align.textures.remove(m).is_some() || !self.align.covered.contains(m) {
                        changed.push(*m);
                    }
                    Vec::new()
                }
            };
            out.insert(*m, list);
        }
        // Monitors the overlay has left draw their own again.
        changed.extend(self.align.covered.difference(&covered).copied());
        self.align.covered = covered;
        if all_in && run.asked.is_some() {
            run.drawn = run.drawn.saturating_add(1);
        }
        (out, changed)
    }
}

/// What the solve thread works from.
enum Work {
    Captured(Vec<Captures>, Vec<(u32, u32)>),
    Again(Vec<crate::align::decode::Decoded>, Frame),
}

/// The camera's picture with every projector white: the brightest of their
/// white frames, pixel by pixel.
fn still_of(captures: &[Captures]) -> Frame {
    let whites: Vec<&Frame> = captures
        .iter()
        .filter_map(|c| c.frames.get(&Pattern::White))
        .collect();
    let Some(first) = whites.first() else {
        return Frame::flat(16, 9, 0);
    };
    let mut luma = first.luma.as_ref().clone();
    let n = luma.len();
    for w in whites.iter().skip(1).filter(|w| w.luma.len() == n) {
        for (a, b) in luma.iter_mut().zip(w.luma.iter()) {
            *a = (*a).max(*b);
        }
    }
    Frame::new(first.width, first.height, luma)
}

/// A pattern as a monitor's whole picture, pixel for pixel.
fn whole(texture: Arc<LayerTexture>, size: (u32, u32)) -> OutputGroup {
    OutputGroup {
        layers: vec![OutputLayer {
            texture,
            opacity: 1.0,
            fit: Fit::Stretch,
            transform: crate::show::LayerTransform::default(),
            color: ColorAdjust::default(),
            fx: Default::default(),
        }],
        geometry: Geometry {
            canvas: size,
            warp: gpu::IDENTITY,
            pin: gpu::IDENTITY,
            mesh: None,
            slice: Geometry::WHOLE,
        },
    }
}
