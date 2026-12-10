//! Camera alignment in the app (`align/`, the Displays page's window
//! `ui/align_ui.rs`): the camera while the window looks through it or a
//! capture runs; the sequencer stepped each pass; its patterns drawn full
//! screen on the aligned displays' monitors, over black (nothing of the
//! show, no edge blend, no mapped or MPCDI picture: the show itself is not
//! touched, and when the overlay goes the monitors draw what they did); each
//! display's frames decoded on a thread as its sequence ends (then let go);
//! and the solve on a thread. Only this computer's displays.
//!
//! A pattern is up when every covered monitor's render thread has presented
//! the picture it was sent (`render::presented_top`: the stamp of the top
//! layer it last presented, the pattern's own texture, made new for each
//! pattern, or none for black). A capture stops, putting the displays back,
//! in Show mode, on a follower, in Test Mode (`align_ui::refused`), when
//! another show is opened, and when a chosen display loses its monitor, is
//! moved to another or its monitor changes size.

use super::App;
use crate::align::Frame;
use crate::align::camera::CameraFeed;
use crate::align::capture::{Camera, Capture, Displays};
use crate::align::decode::{Decoded, Settings as DecodeSettings, decode};
use crate::align::patterns::Pattern;
use crate::align::place::Placed;
use crate::align::session::{Outcome, PlacedRun, Request, SIMULATED_CAMERA, Status, simulate};
use crate::align::sim::{Rig, SimFeed};
use crate::align::sim3d::World;
use crate::align::solve::{CanvasChoice, ProjectorIn, SolveSettings, solve};
use crate::gpu::{self, Geometry, LayerTexture};
use crate::render::{OutputGroup, OutputLayer};
use crate::show::{ColorAdjust, Fit, OutputId};
use crate::stage3d::projector::AlignCamera;
use crossbeam_channel::Receiver;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How often the loop comes round while the camera is open.
const ALIGN_TICK: Duration = Duration::from_millis(15);
/// How long the solve waits for a display's decode.
const DECODE_WAIT: Duration = Duration::from_secs(120);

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

/// What a camera was opened for: the camera, its frames' size, and (for
/// the simulated rig, which is made for them) the displays' sizes. Any
/// difference opens it again.
#[derive(Clone, Debug, PartialEq)]
struct FeedKey {
    camera: String,
    size: (u32, u32),
    displays: Vec<(u32, u32)>,
    /// In colour (for the brightness and colour match).
    colour: bool,
    /// For the simulated rig in the 3D stage's world: the screens' key
    /// (`sim_stage_key`), else 0.
    stage: u64,
}

impl FeedKey {
    fn of(
        camera: &str,
        size: (u32, u32),
        simulated: bool,
        displays: Vec<(u32, u32)>,
        colour: bool,
    ) -> FeedKey {
        FeedKey {
            camera: camera.to_string(),
            size,
            displays: if simulated { displays } else { Vec::new() },
            colour,
            stage: 0,
        }
    }
}

/// What a chosen display was when a capture started and is now: its name,
/// its monitor then (None: windowless) and its size then, and its monitor
/// and size now (None: no monitor here).
struct DisplayThen<'a> {
    name: &'a str,
    was: Option<usize>,
    size: (u32, u32),
    now: Option<(usize, (u32, u32))>,
}

/// Why a capture must stop, in words, if it must (pure: `align_stop_reason`
/// gathers the values): a refusal, another show, or a display's monitor
/// gone, changed or resized.
fn stop_reason(
    refusal: Option<&str>,
    epoch: (u64, u64),
    displays: &[DisplayThen],
) -> Option<String> {
    if let Some(w) = refusal {
        return Some(w.to_string());
    }
    if epoch.0 != epoch.1 {
        return Some("Another show was opened.".into());
    }
    for d in displays {
        let Some(was) = d.was else {
            continue;
        };
        let name = d.name;
        match d.now {
            None => {
                return Some(format!(
                    "{name} isn't on a monitor of this computer any more."
                ));
            }
            Some((m, _)) if m != was => {
                return Some(format!("{name} was moved to another monitor."));
            }
            Some((_, size)) if size != d.size => {
                return Some(format!(
                    "{name}'s monitor changed size ({} × {} now): start again.",
                    size.0, size.1
                ));
            }
            Some(_) => {}
        }
    }
    None
}

/// A capture under way.
struct Running {
    capture: Capture,
    displays: Vec<OutputId>,
    names: Vec<String>,
    sizes: Vec<(u32, u32)>,
    /// Each display's monitor when it started (None: windowless).
    monitors: Vec<Option<usize>>,
    /// The show it was started in (`UiState::show_epoch`).
    epoch: u64,
    /// What the overlay shows: (which display, pattern); None, all black.
    asked: Option<(usize, Pattern)>,
    /// What each covered monitor was last sent: its render slot and the
    /// stamp of its top layer (0: black).
    expect: HashMap<usize, (u8, u64)>,
    /// Whether `expect` is of what is asked now (every pattern was in).
    sent: bool,
    /// Displays here with no window (only with the simulated camera): a
    /// pattern is up as soon as it is asked.
    windowless: bool,
    /// Each display's decode, once its frames are handed over.
    decodes: Vec<Option<Receiver<Arc<Decoded>>>>,
    /// Each display's white frame (for the result's still).
    whites: Vec<Option<Frame>>,
}

/// The sequencer's view of the overlay.
struct Overlay<'a> {
    asked: &'a mut Option<(usize, Pattern)>,
    sent: &'a mut bool,
    /// Whether every monitor has presented what it was sent (worked out
    /// before the step).
    presented: bool,
    windowless: bool,
}

impl Displays for Overlay<'_> {
    fn show(&mut self, which: usize, pattern: Pattern) {
        *self.asked = Some((which, pattern));
        *self.sent = false;
    }
    fn shown(&self) -> bool {
        self.windowless || (*self.sent && self.presented)
    }
    fn restore(&mut self) {
        *self.asked = None;
    }
}

impl Running {
    /// Whether every covered monitor has presented what it was last sent.
    fn presented(&self) -> bool {
        self.expect
            .values()
            .all(|(slot, stamp)| crate::render::presented_top(*slot).0 == *stamp)
    }

    /// Stop with `words` (the displays are put back).
    fn stop(&mut self, words: String) {
        let presented = self.presented();
        let mut o = Overlay {
            asked: &mut self.asked,
            sent: &mut self.sent,
            presented,
            windowless: self.windowless,
        };
        self.capture.fail(&mut o, words);
    }
}

/// The projectors being placed on a thread.
struct Placing {
    /// The answer: Err when the thread stopped unexpectedly, Ok(None) when
    /// it was stopped (`stop`).
    answer: Receiver<Result<Option<Vec<Placed>>, ()>>,
    /// Set to stop it (Cancel, the window closed, another Place).
    stop: Arc<AtomicBool>,
    camera: AlignCamera,
    camera_key: u64,
    stage_key: u64,
    epoch: u64,
}

impl Drop for Placing {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// The key of the screens a simulated 3D world is made of, and the displays
/// and their sizes: the same world while it is the same.
fn sim_stage_key(show: &crate::show::Show, displays: &[(OutputId, (u32, u32))]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |b: &[u8]| {
        for x in b {
            h ^= u64::from(*x);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    if let Ok(b) = serde_json::to_vec(&show.stage3d.surfaces) {
        eat(&b);
    }
    for (d, size) in displays {
        eat(&d.0.to_le_bytes());
        eat(&size.0.to_le_bytes());
        eat(&size.1.to_le_bytes());
    }
    h.max(1)
}

#[derive(Default)]
pub(super) struct AlignState {
    feed: Option<Feed>,
    run: Option<Running>,
    solving: Option<Receiver<Result<Outcome, String>>>,
    /// Placing the projectors on the 3D stage: the answer, the camera, the
    /// stage's key and the show it was asked in.
    placing: Option<Placing>,
    /// The simulated camera's 3D world, kept while the screens and displays
    /// are the same (so a projector truly stays where it is after Apply).
    sim_world: Option<(u64, World)>,
    /// Each monitor's pattern texture, and what it shows.
    textures: HashMap<usize, ((usize, Pattern), Arc<LayerTexture>)>,
    /// The monitors the overlay covered at the last pass.
    covered: HashSet<usize>,
    /// A monitor's previous pattern, shown until its new one is in (so the
    /// monitor doesn't flash black between patterns: a flash the camera
    /// could take for a change).
    held: HashMap<usize, Arc<LayerTexture>>,
    /// What the open camera was opened for.
    opened: Option<FeedKey>,
}

impl App {
    /// The monitor display `id` is on here and its size, if it is one of
    /// this computer's whole displays with a window.
    fn align_monitor(&self, id: OutputId) -> Option<(usize, (u32, u32))> {
        let o = self.show.output(id)?;
        if !o.is_on(self.ui.net.me.id) || o.is_sub_display() {
            return None;
        }
        let t = self.targets.get(&id)?;
        self.screens.get(&t.monitor).map(|s| (t.monitor, s.size))
    }

    /// Open the camera the window chose (or the simulated rig, for the
    /// displays chosen). False, with the reason in the window, if it can't.
    fn align_open(&mut self) -> bool {
        let s = self.ui.align.settings.clone();
        let simulated = s.camera == SIMULATED_CAMERA && simulate();
        let sizes: Vec<(u32, u32)> = s.displays.iter().map(|d| self.align_size(*d)).collect();
        // The simulated camera sees the 3D stage when every display chosen
        // is a projector's on it (with screens to see).
        let on_stage: Option<Vec<(crate::stage3d::Projector, (u32, u32))>> = simulated
            .then(|| {
                s.displays
                    .iter()
                    .zip(&sizes)
                    .map(|(d, size)| {
                        self.show
                            .stage3d
                            .projectors
                            .iter()
                            .find(|p| p.display == Some(*d))
                            .map(|p| (p.clone(), *size))
                    })
                    .collect::<Option<Vec<_>>>()
            })
            .flatten()
            .filter(|v| !v.is_empty() && !self.show.stage3d.surfaces.is_empty());
        let mut key = FeedKey::of(&s.camera, s.size, simulated, sizes.clone(), s.light);
        if on_stage.is_some() {
            let ds: Vec<(OutputId, (u32, u32))> = s
                .displays
                .iter()
                .copied()
                .zip(sizes.iter().copied())
                .collect();
            key.stage = sim_stage_key(&self.show, &ds);
        }
        // Open for these: kept. Another camera, size or rig: opened again.
        if self.align.feed.is_some() && self.align.opened.as_ref() == Some(&key) {
            return true;
        }
        self.align.feed = None;
        self.align.opened = None;
        if simulated {
            let sizes = if sizes.is_empty() {
                vec![(1280, 720), (1280, 720)]
            } else {
                sizes
            };
            let mut rig = match &on_stage {
                Some(projectors) => {
                    let kept = self
                        .align
                        .sim_world
                        .as_ref()
                        .filter(|(k, _)| *k == key.stage)
                        .map(|(_, w)| w.clone());
                    let world = kept.or_else(|| {
                        World::from_show(&self.show, &self.ui.stage.models, (960, 540), projectors)
                    });
                    match world {
                        Some(w) => {
                            self.align.sim_world = Some((key.stage, w.clone()));
                            Rig::in_world(w)
                        }
                        None => Rig::demo((960, 540), &sizes),
                    }
                }
                None => Rig::demo((960, 540), &sizes),
            };
            rig.colour = s.light;
            self.align.feed = Some(Feed::Sim(SimFeed::start(rig)));
            self.align.opened = Some(key);
            return true;
        }
        let Some(ff) = self.engine.ff.clone() else {
            self.ui.align.camera_error =
                Some("FFmpeg wasn't found, so no camera can be opened.".into());
            return false;
        };
        match CameraFeed::open(&ff, &s.camera, s.size, s.fps, s.light) {
            Ok(f) => {
                self.ui.align.camera_error = None;
                self.align.feed = Some(Feed::Camera(f));
                self.align.opened = Some(key);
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
        self.align_monitor(id).map_or_else(
            || {
                self.show
                    .output(id)
                    .and_then(|o| o.picture)
                    .unwrap_or((1280, 720))
            },
            |(_, size)| size,
        )
    }

    /// Start a capture of the chosen displays.
    fn align_start(&mut self) {
        if let Some(w) = crate::ui::align_ui::refused(&self.ui) {
            self.ui.align.status = Status::Failed(w.into());
            return;
        }
        let s = self.ui.align.settings.clone();
        if s.displays.is_empty() {
            self.ui.align.status = Status::Failed("Choose the displays to align first.".into());
            return;
        }
        let simulated = s.camera == SIMULATED_CAMERA && simulate();
        let mut names = Vec::new();
        let mut sizes = Vec::new();
        let mut monitors = Vec::new();
        let mut windowless = false;
        for d in &s.displays {
            let name = self
                .show
                .output(*d)
                .map_or_else(|| "A display".to_string(), |o| o.name.clone());
            match self.align_monitor(*d) {
                Some((m, size)) => {
                    sizes.push(size);
                    monitors.push(Some(m));
                }
                None if simulated => {
                    windowless = true;
                    sizes.push(self.align_size(*d));
                    monitors.push(None);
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
        let n = s.displays.len();
        self.align.run = Some(Running {
            capture: Capture::with_light(sizes.clone(), names.clone(), s.timing(), s.light),
            displays: s.displays.clone(),
            names,
            sizes,
            monitors,
            epoch: self.ui.show_epoch(),
            asked: None,
            expect: HashMap::new(),
            sent: false,
            windowless,
            decodes: (0..n).map(|_| None).collect(),
            whites: vec![None; n],
        });
    }

    /// Solve on a thread, from the displays' decodes (waited for there) or
    /// from what was decoded before (to set the canvas again). The displays
    /// of mapped projectors are left out of the 2D solve (their picture is
    /// the stage's); every display captured is kept for the 3D stage.
    fn align_solve(&mut self, work: Work, displays: Vec<(OutputId, String)>, canvas: CanvasChoice) {
        let two_d: Vec<bool> = displays
            .iter()
            .map(|(d, _)| self.show.mapped_projector(*d).is_none())
            .collect();
        let here = |d: &OutputId| {
            self.show
                .stage3d
                .projectors
                .iter()
                .any(|p| p.display == Some(*d))
        };
        // (Setting the canvas again: the stage's displays aren't among the 2D
        // ones, but are kept in the work.)
        let on_stage = displays.iter().any(|(d, _)| here(d))
            || matches!(&work, Work::Again(_, _, stage) if stage.iter().any(|(d, _, _)| here(d)));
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
                let (all, still, kept) = match work {
                    Work::Captured(decodes, whites) => {
                        let mut decoded = Vec::new();
                        for (i, d) in decodes.into_iter().enumerate() {
                            let got = d.and_then(|rx| rx.recv_timeout(DECODE_WAIT).ok());
                            match got {
                                Some(d) => decoded.push(d),
                                None => {
                                    let _ = tx.send(Err(format!(
                                        "Reading what the camera saw of {} didn't finish.",
                                        displays.get(i).map_or("a display", |d| d.1.as_str())
                                    )));
                                    return;
                                }
                            }
                        }
                        (decoded, still_of(&whites), None)
                    }
                    Work::Again(decoded, still, stage) => (decoded, still, Some(stage)),
                };
                let stage: Vec<(OutputId, String, Arc<Decoded>)> = kept.unwrap_or_else(|| {
                    displays
                        .iter()
                        .zip(&all)
                        .map(|((id, name), d)| (*id, name.clone(), d.clone()))
                        .collect()
                });
                let mut flat_displays = Vec::new();
                let mut decoded = Vec::new();
                for ((d, ok), dec) in displays.iter().zip(&two_d).zip(&all) {
                    if *ok {
                        flat_displays.push(d.clone());
                        decoded.push(dec.clone());
                    }
                }
                let inputs: Vec<ProjectorIn> = decoded
                    .iter()
                    .zip(&flat_displays)
                    .map(|(d, (_, name))| ProjectorIn {
                        name: name.clone(),
                        decoded: d,
                    })
                    .collect();
                let settings = SolveSettings {
                    canvas,
                    ..SolveSettings::default()
                };
                let solved = if inputs.is_empty() {
                    Ok(crate::align::solve::Solved::none(vec![
                        "Each display captured is a projector mapped on the 3D stage: place \
                         them there, below."
                            .into(),
                    ]))
                } else {
                    match solve(&inputs, &settings) {
                        // The 2D answer couldn't be had, but the projectors on
                        // the 3D stage can still be placed.
                        Err(e) if on_stage => Ok(crate::align::solve::Solved::none(vec![e])),
                        r => r,
                    }
                };
                let result = solved.map(|solved| Outcome {
                    solved,
                    still,
                    displays: flat_displays,
                    decoded,
                    stage,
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

    /// Place the projectors on the 3D stage (`align::place`) on a thread,
    /// from the result's decodes and the camera solved in the window.
    fn align_place(&mut self) {
        // One under way is stopped (dropping it sets its stop).
        self.align.placing = None;
        self.ui.align.place.placing = false;
        let note = |st: &mut crate::ui::UiState, w: &str| {
            log::warn!("align: {w}");
            st.align.place.note = Some(w.to_string());
        };
        let Status::Solved(o) = &self.ui.align.status else {
            return note(
                &mut self.ui,
                "There is no capture to place the projectors from.",
            );
        };
        let o = o.clone();
        let place = &self.ui.align.place;
        let Some((camera_key, Ok(cs))) = &place.solved else {
            return note(
                &mut self.ui,
                "The camera's place isn't found yet: match its corners.",
            );
        };
        let Some((_, screens)) = &place.screens else {
            return note(
                &mut self.ui,
                "The 3D stage's screens aren't ready yet: try again.",
            );
        };
        let targets = crate::align::place::targets(&self.show, &o.stage);
        if targets.is_empty() {
            return note(
                &mut self.ui,
                "None of the displays captured is a projector's on the 3D stage any more.",
            );
        }
        let ids: Vec<_> = targets.iter().map(|t| t.projector.id).collect();
        let stage_key = crate::align::place::placing_key(&self.show, &ids);
        let camera_key = *camera_key;
        let camera = cs.camera;
        let screens = screens.clone();
        let mut kept = place.camera.clone();
        kept.placement = Some(camera.pose.placement());
        kept.lens = Some(camera.kept_lens());
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let (tx, rx) = crossbeam_channel::bounded(1);
        let said = tx.clone();
        let spawned = std::thread::Builder::new()
            .name("align-place".into())
            .spawn(move || {
                let _said = crate::crash::OnPanic(move || {
                    log::warn!("align: placing the projectors stopped unexpectedly");
                    let _ = said.try_send(Err(()));
                });
                let placed = crate::align::place::place_all(
                    &targets,
                    &camera,
                    &screens,
                    &crate::align::place::Settings::default(),
                    &stopping,
                );
                let _ = tx.send(Ok(placed));
            });
        match spawned {
            Ok(_) => {
                self.align.placing = Some(Placing {
                    answer: rx,
                    stop,
                    camera: kept,
                    camera_key,
                    stage_key,
                    epoch: self.ui.show_epoch(),
                });
                self.ui.align.place.placing = true;
                self.ui.align.place.placed = None;
            }
            Err(e) => note(
                &mut self.ui,
                &format!("Placing the projectors couldn't start: {e}"),
            ),
        }
    }

    /// Why a running capture must stop now (another show, a display's
    /// monitor gone, moved or resized, a refusal), if it must.
    fn align_stop_reason(&self, run: &Running) -> Option<String> {
        let displays: Vec<DisplayThen> = run
            .displays
            .iter()
            .enumerate()
            .map(|(i, d)| DisplayThen {
                name: &run.names[i],
                was: run.monitors[i],
                size: run.sizes[i],
                now: self.align_monitor(*d),
            })
            .collect();
        stop_reason(
            crate::ui::align_ui::refused(&self.ui),
            (self.ui.show_epoch(), run.epoch),
            &displays,
        )
    }

    /// Each pass: the window's request, the capture's next step, the
    /// displays' frames handed to their decodes, the camera's latest frame
    /// for the window, and the solve's answer.
    pub(super) fn align_pass(&mut self) {
        if let Some(req) = self.ui.align.request.take() {
            match req {
                Request::Look(on) => {
                    self.ui.align.looking = on;
                    if on {
                        self.align_open();
                    }
                }
                Request::Start => {
                    if self.align.run.is_none() && self.align.solving.is_none() {
                        self.align_start();
                    }
                }
                Request::Cancel => {
                    if let Some(mut run) = self.align.run.take() {
                        let presented = run.presented();
                        let mut o = Overlay {
                            asked: &mut run.asked,
                            sent: &mut run.sent,
                            presented,
                            windowless: run.windowless,
                        };
                        run.capture.cancel(&mut o);
                        log::info!("align: cancelled; the displays are back as they were");
                    }
                    if self.align.solving.take().is_some() {
                        log::info!("align: working out the result was stopped");
                    }
                    self.align.placing = None;
                    self.ui.align.place.placing = false;
                    self.ui.align.status = Status::Idle;
                }
                Request::Place => self.align_place(),
                Request::Resolve(canvas) => {
                    if let Status::Solved(outcome) = &self.ui.align.status {
                        let work = Work::Again(
                            outcome.decoded.clone(),
                            outcome.still.clone(),
                            outcome.stage.clone(),
                        );
                        let displays = outcome.displays.clone();
                        self.align_solve(work, displays, canvas);
                    }
                }
            }
        }
        // The window closed: let a capture go.
        if !self.ui.align.open && self.align.run.is_some() {
            self.ui.align.request = Some(Request::Cancel);
        }
        // Something that ends a capture under way.
        if let Some(why) = self
            .align
            .run
            .as_ref()
            .and_then(|r| self.align_stop_reason(r))
            && let Some(run) = self.align.run.as_mut()
        {
            run.stop(why);
        }
        let mut finished = None;
        if let (Some(run), Some(feed)) = (self.align.run.as_mut(), self.align.feed.as_ref()) {
            let presented = run.presented();
            let mut o = Overlay {
                asked: &mut run.asked,
                sent: &mut run.sent,
                presented,
                windowless: run.windowless,
            };
            let progress = run.capture.step(Instant::now(), feed.camera(), &mut o);
            feed.show(run.asked);
            if let Some(e) = feed.error()
                && !run.capture.is_over()
            {
                run.stop(e);
            }
            // Each display's frames, once its sequence is done: decoded on a
            // thread, and let go here.
            for (d, cap) in run.capture.take_done() {
                run.whites[d] = cap.frames.get(&Pattern::White).cloned();
                let size = run.sizes[d];
                let (tx, rx) = crossbeam_channel::bounded(1);
                let spawned = std::thread::Builder::new()
                    .name("align-decode".into())
                    .spawn(move || {
                        let _said = crate::crash::OnPanic(|| {
                            log::warn!("align: reading a display's frames stopped unexpectedly")
                        });
                        let mut d = decode(&cap, size, &DecodeSettings::default());
                        d.light = crate::align::light::read(&cap, &d.lit);
                        let _ = tx.send(Arc::new(d));
                    });
                if spawned.is_ok() {
                    run.decodes[d] = Some(rx);
                }
            }
            if let Some(f) = &run.capture.failure {
                self.ui.align.status =
                    Status::Failed(format!("{f} The displays are back as they were."));
                self.align.run = None;
            } else if run.capture.finished() {
                if let Some(f) = run.capture.noise_floor() {
                    log::info!("align: captured; the camera's noise floor was {f:.1} levels");
                }
                finished = self.align.run.take();
            } else if run.capture.is_over() {
                self.align.run = None;
            } else {
                self.ui.align.status = Status::Capturing(progress);
            }
        }
        if let Some(run) = finished {
            // A new capture: the 3D part starts again (its camera points
            // from the show), and nothing placed from the last one stays.
            self.align.placing = None;
            self.ui.align.place = Default::default();
            let displays: Vec<(OutputId, String)> =
                run.displays.iter().copied().zip(run.names).collect();
            self.align_solve(
                Work::Captured(run.decodes, run.whites),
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
        if let Some(p) = &self.align.placing
            && let Ok(answer) = p.answer.try_recv()
        {
            let p = self.align.placing.take().expect("placing");
            self.ui.align.place.placing = false;
            match answer {
                Ok(Some(placed)) => {
                    for pl in &placed {
                        log::info!("align: {}", pl.words());
                    }
                    self.ui.align.place.placed = Some(Arc::new(PlacedRun {
                        placed,
                        camera: p.camera.clone(),
                        camera_key: p.camera_key,
                        stage_key: p.stage_key,
                        epoch: p.epoch,
                    }));
                }
                Ok(None) => {}
                Err(()) => {
                    self.ui.align.place.note = Some(
                        "Placing the projectors stopped unexpectedly (the log has why).".into(),
                    )
                }
            }
        }
        // The window closed: placing stops.
        if !self.ui.align.open && self.align.placing.is_some() {
            self.align.placing = None;
            self.ui.align.place.placing = false;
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
        (self.align.feed.is_some()
            || self.align.run.is_some()
            || self.align.solving.is_some()
            || self.align.placing.is_some())
        .then(|| now + ALIGN_TICK)
    }

    /// Each covered monitor's list while a capture runs: its pattern full
    /// screen (or nothing: black). Monitors whose list changed (or that the
    /// overlay just left) are in the second list. A pattern whose texture
    /// isn't in yet leaves `waiting` set (and the pattern isn't taken as
    /// sent).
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
            self.align.held.clear();
            return (out, changed);
        };
        let mut all_in = true;
        let mut covered = HashSet::new();
        let mut expect = HashMap::new();
        for (m, outputs, size) in screens {
            let Some(which) = run.displays.iter().position(|d| outputs.contains(d)) else {
                continue;
            };
            let Some(slot) = self.screens.get(m).map(|s| s.slot) else {
                continue;
            };
            covered.insert(*m);
            let list = match run.asked {
                Some((w, p)) if w == which => {
                    let fresh = self
                        .align
                        .textures
                        .get(m)
                        .is_some_and(|((w0, p0), _)| *w0 == w && *p0 == p);
                    if !fresh {
                        // A new texture for each pattern: "filled" then
                        // means this pattern is in, its stamp is its own,
                        // and its arrival redraws the monitor
                        // (`uploads_waiting`). A strip a pixel high (or
                        // wide), stretched: the same picture for a
                        // thousandth of the upload.
                        let (sw, sh, data) = p.strip(*size);
                        let img = crate::media::video::RgbaImage {
                            width: sw,
                            height: sh,
                            data,
                            depth: Default::default(),
                        };
                        let tex = super::renew_rgba(gpu, self.uploader.as_ref(), None, img);
                        if let Some((_, old)) = self.align.textures.insert(*m, ((w, p), tex))
                            && old.is_filled()
                        {
                            self.align.held.insert(*m, old);
                        }
                        changed.push(*m);
                    }
                    let tex = self.align.textures[m].1.clone();
                    if tex.is_filled() {
                        self.align.held.remove(m);
                        expect.insert(*m, (slot, tex.stamp()));
                        vec![whole(tex, *size)]
                    } else {
                        // The pattern before until this one is in.
                        all_in = false;
                        *waiting = true;
                        self.align
                            .held
                            .get(m)
                            .map_or_else(Vec::new, |t| vec![whole(t.clone(), *size)])
                    }
                }
                _ => {
                    self.align.held.remove(m);
                    if self.align.textures.remove(m).is_some() || !self.align.covered.contains(m) {
                        changed.push(*m);
                    }
                    expect.insert(*m, (slot, 0));
                    Vec::new()
                }
            };
            out.insert(*m, list);
        }
        // Monitors the overlay has left draw their own again.
        changed.extend(self.align.covered.difference(&covered).copied());
        self.align.covered = covered;
        run.expect = expect;
        run.sent = all_in && run.asked.is_some();
        (out, changed)
    }
}

/// What the solve thread works from.
enum Work {
    /// Each display's decode (None: never handed over) and white frame.
    Captured(Vec<Option<Receiver<Arc<Decoded>>>>, Vec<Option<Frame>>),
    /// The 2D displays' decodes, the still, and every display's for the
    /// 3D stage (kept as they were).
    Again(
        Vec<Arc<Decoded>>,
        Frame,
        Vec<(OutputId, String, Arc<Decoded>)>,
    ),
}

/// The camera's picture with every projector white: the brightest of their
/// white frames, pixel by pixel.
fn still_of(whites: &[Option<Frame>]) -> Frame {
    let whites: Vec<&Frame> = whites.iter().flatten().collect();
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

/// A pattern as a monitor's whole picture, stretched over it.
fn whole(texture: Arc<LayerTexture>, size: (u32, u32)) -> OutputGroup {
    OutputGroup {
        layers: vec![OutputLayer {
            texture,
            opacity: 1.0,
            fit: Fit::Stretch,
            transform: crate::show::LayerTransform::default(),
            color: ColorAdjust::default(),
            fx: Default::default(),
            mix: Default::default(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::align::patterns::{Axis, bits, sequence};
    use crate::mapped::gpu_tests::{H, W, gpu, pixel, window};

    #[test]
    fn a_capture_stops_for_a_refusal_another_show_or_a_display_that_changed() {
        let d = |was, now| DisplayThen {
            name: "Left",
            was,
            size: (1920, 1080),
            now,
        };
        let same = [d(Some(1), Some((1, (1920, 1080))))];
        assert_eq!(stop_reason(None, (3, 3), &same), None);
        assert_eq!(
            stop_reason(Some("Not in Show mode."), (3, 3), &same).as_deref(),
            Some("Not in Show mode.")
        );
        assert_eq!(
            stop_reason(None, (4, 3), &same).as_deref(),
            Some("Another show was opened.")
        );
        let gone = stop_reason(None, (3, 3), &[d(Some(1), None)]).unwrap();
        assert!(gone.contains("Left isn't on a monitor"), "{gone}");
        let moved = stop_reason(None, (3, 3), &[d(Some(1), Some((2, (1920, 1080))))]).unwrap();
        assert!(moved.contains("moved to another monitor"), "{moved}");
        let resized = stop_reason(None, (3, 3), &[d(Some(1), Some((1, (1280, 720))))]).unwrap();
        assert!(resized.contains("changed size (1280 × 720"), "{resized}");
        // A windowless display (the simulated camera's) has nothing to lose.
        assert_eq!(stop_reason(None, (3, 3), &[d(None, None)]), None);
    }

    #[test]
    fn the_camera_is_opened_again_for_another_camera_size_or_rig() {
        let a = FeedKey::of("Cam A", (1920, 1080), false, vec![(1280, 720)], false);
        assert_eq!(
            a,
            FeedKey::of("Cam A", (1920, 1080), false, vec![(800, 600)], false)
        );
        assert_ne!(
            a,
            FeedKey::of("Cam B", (1920, 1080), false, vec![(1280, 720)], false)
        );
        assert_ne!(
            a,
            FeedKey::of("Cam A", (1280, 720), false, vec![(1280, 720)], false)
        );
        let sim = FeedKey::of(
            SIMULATED_CAMERA,
            (1920, 1080),
            true,
            vec![(1280, 720)],
            false,
        );
        assert_ne!(
            sim,
            FeedKey::of(
                SIMULATED_CAMERA,
                (1920, 1080),
                true,
                vec![(1280, 720), (1280, 720)],
                false
            )
        );
        assert_ne!(sim, a);
        // In colour (the brightness and colour match) or not.
        assert_ne!(
            a,
            FeedKey::of("Cam A", (1920, 1080), false, vec![(1280, 720)], true)
        );
    }

    /// On a card (lavapipe): each pattern sent as its strip, stretched over
    /// a 64 × 36 window as the overlay draws it (`whole`), lights exactly the
    /// pixels `Pattern::lit` says, the finest stripes included (a half-texel
    /// slip would grey them).
    #[test]
    fn a_patterns_strip_stretched_over_the_monitor_is_the_pattern() {
        let Some(gpu) = gpu() else { return };
        let size = (W, H);
        let mut drawn = 0;
        for p in sequence(size) {
            if let Pattern::Stripes { axis, bit, .. } = p {
                let n = bits(if axis == Axis::Columns { W } else { H });
                if bit + 2 < n {
                    continue;
                }
            }
            let (w, h, data) = p.strip(size);
            let tex = LayerTexture::new_rgba(&gpu, w, h);
            tex.upload_rgba(&gpu.queue, &data);
            let got = window(&gpu, &mut None, 0, &[whole(Arc::new(tex), size)], &[]);
            for y in 0..H {
                for x in 0..W {
                    let want = if p.lit(x, y, size) { 255 } else { 0 };
                    let v = pixel(&got, x, y)[0];
                    assert!(
                        (v as i32 - want).abs() <= 1,
                        "{p:?} at {x},{y}: {v}, not {want}"
                    );
                }
            }
            drawn += 1;
        }
        // Black, white and the two finest bits each way, with inverses.
        assert_eq!(drawn, 10);
    }
}
