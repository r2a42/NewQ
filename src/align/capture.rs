//! The capture sequencer: shows each projector's patterns in turn (the
//! others black) and grabs a camera frame after each, never on a fixed sleep
//! alone: after a picture is up (the displays say they have presented it,
//! `Displays::shown`, within `Timing::show_wait`) it waits for the camera's
//! picture to *change* from the frame taken last (the show's own picture,
//! for the very first), then for the latency allowance, then for two frames
//! in a row that are alike (the change has settled), and takes the second.
//!
//! Frames are compared by the means of 8 × 8 blocks (`Blocks`), so a noisy
//! camera's grain averages out, and a block has changed only when it moved
//! by more than the larger of `Timing::noise` (the decode's own least
//! contrast) and three times the camera's noise floor, measured on the first
//! picture from two frames of the same black.
//!
//! - A projector whose white makes no change in the camera within
//!   `Timing::first_wait` is one the camera can't see: it is named, its
//!   other patterns are skipped, and the rest carry on.
//! - Stripes too fine for the camera look the same as their inverse: when an
//!   inverse makes no change within `Timing::stripe_wait`, the finer stripes
//!   of that axis are skipped (the decode stops at the coarser ones anyway).
//! - A picture never presented (`show_wait`), or a camera that sends no new
//!   frame (`camera_wait`), stops the capture with words (`Capture::failure`).
//! - Cancelling, finishing or failing puts the displays back as they were
//!   (`Displays::restore`); nothing of the show is touched meanwhile.
//! - Each display's frames are handed over as soon as its sequence is done
//!   (`take_done`), so the app decodes them on a thread and lets them go.
//!
//! Pure: driven by `step` with a clock, a camera and displays the caller
//! owns (the app's, or a test's fakes).

use super::Frame;
use super::decode::Captures;
use super::patterns::{Pattern, light_sequence, sequence};
use std::time::{Duration, Instant};

/// The camera, as the sequencer sees it: its latest frame and that frame's
/// number (higher for each new frame).
pub trait Camera {
    fn latest(&self) -> Option<(u64, Frame)>;
}

/// The displays being aligned.
pub trait Displays {
    /// Show `pattern` full screen on display `which` (its place in the list
    /// being aligned), and black on all the others.
    fn show(&mut self, which: usize, pattern: Pattern);
    /// Whether what was last asked for has been presented on the monitors.
    fn shown(&self) -> bool;
    /// Put every display back as it was.
    fn restore(&mut self);
}

/// How long to wait, and for what.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timing {
    /// After the camera's picture changes, how long more before frames are
    /// looked at (the camera's and projector's own delay, auto exposure).
    pub latency: Duration,
    /// How long a projector's white may take to change the camera's picture
    /// before the projector is taken as unseen.
    pub first_wait: Duration,
    /// How long other pictures may take to change it (or to settle) before
    /// they are taken as they are (too fine stripes look the same as their
    /// inverse).
    pub stripe_wait: Duration,
    /// The least change of a block's mean, in levels, that counts (the
    /// decode's `min_contrast`; raised to three times the measured noise
    /// floor on a noisy camera).
    pub noise: u8,
    /// How long without a new frame from the camera before the capture
    /// stops instead of waiting for ever.
    pub camera_wait: Duration,
    /// How long the displays may take to present a picture before the
    /// capture stops.
    pub show_wait: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            latency: Duration::from_millis(200),
            first_wait: Duration::from_secs(4),
            stripe_wait: Duration::from_millis(1500),
            noise: super::decode::Settings::default().min_contrast,
            camera_wait: Duration::from_secs(5),
            show_wait: Duration::from_secs(5),
        }
    }
}

/// A frame as the means of its 8 × 8 blocks (sampled every other pixel each
/// way): what frames are compared by.
#[derive(Clone, Debug, PartialEq)]
pub struct Blocks {
    width: u32,
    height: u32,
    means: Vec<f32>,
}

/// The side of a block, in pixels.
const BLOCK: u32 = 8;

impl Blocks {
    pub fn of(f: &Frame) -> Blocks {
        let (bw, bh) = (f.width.div_ceil(BLOCK), f.height.div_ceil(BLOCK));
        let mut sums = vec![0u32; (bw * bh) as usize];
        let mut counts = vec![0u32; (bw * bh) as usize];
        for y in (0..f.height).step_by(2) {
            let row = (y * f.width) as usize;
            let by = (y / BLOCK) * bw;
            for x in (0..f.width).step_by(2) {
                let k = (by + x / BLOCK) as usize;
                sums[k] += f.luma[row + x as usize] as u32;
                counts[k] += 1;
            }
        }
        Blocks {
            width: f.width,
            height: f.height,
            means: sums
                .iter()
                .zip(&counts)
                .map(|(s, c)| *s as f32 / (*c).max(1) as f32)
                .collect(),
        }
    }

    /// The share of blocks that moved by more than `level` (1 for frames of
    /// different sizes).
    pub fn changed(&self, other: &Blocks, level: f32) -> f32 {
        if (self.width, self.height) != (other.width, other.height) {
            return 1.0;
        }
        let n = self
            .means
            .iter()
            .zip(&other.means)
            .filter(|(a, b)| (*a - *b).abs() > level)
            .count();
        n as f32 / self.means.len().max(1) as f32
    }

    /// How far blocks moved between two frames of the same picture: the
    /// 99th percentile (the camera's noise floor).
    pub fn floor(&self, other: &Blocks) -> f32 {
        let mut d: Vec<f32> = self
            .means
            .iter()
            .zip(&other.means)
            .map(|(a, b)| (a - b).abs())
            .collect();
        if d.is_empty() {
            return 0.0;
        }
        let k = (d.len() * 99 / 100).min(d.len() - 1);
        *d.select_nth_unstable_by(k, |a, b| a.total_cmp(b)).1
    }
}

/// The share of blocks that may differ between two frames called alike.
const ALIKE: f32 = 0.002;

#[derive(Clone, Debug, PartialEq)]
enum Phase {
    /// Waiting (since the first step, `since`) for the camera's first
    /// frame: what it sees of the show before anything is shown.
    NotStarted {
        since: Option<Instant>,
    },
    /// Asked the displays at `since`; waiting for them to present it.
    Showing {
        since: Instant,
    },
    /// Up since `since`; waiting for the camera's picture to change.
    Changing {
        since: Instant,
    },
    /// Changed (or waited long enough) at `since`; waiting until `until`,
    /// then for a frame newer than the one seen at `until` (`after`), then
    /// for the next one alike it (`first`).
    Settling {
        since: Instant,
        until: Instant,
        after: Option<u64>,
        changed: bool,
        first: Option<(u64, Blocks)>,
    },
    Finished,
    Cancelled,
}

/// Where the capture is, for the progress bar and words.
#[derive(Clone, Debug, PartialEq)]
pub struct Progress {
    /// Pictures done, of how many (at most: skipped ones count as done).
    pub done: usize,
    pub of: usize,
    pub words: String,
    pub finished: bool,
    pub cancelled: bool,
}

/// The sequencer.
pub struct Capture {
    sizes: Vec<(u32, u32)>,
    names: Vec<String>,
    timing: Timing,
    /// The pictures to show: (display, pattern), in order.
    todo: Vec<(usize, Pattern)>,
    at: usize,
    phase: Phase,
    /// The blocks of the frame taken for the last picture (at the start,
    /// the camera's picture of the show).
    reference: Option<Blocks>,
    /// The camera's noise floor, once measured.
    floor: Option<f32>,
    /// The latest frame's blocks, by its number.
    cache: Option<(u64, Blocks)>,
    /// How much of the camera's picture changed for the current display's
    /// white (sets how much a stripe picture must change).
    white_changed: f32,
    pub captures: Vec<Captures>,
    /// Displays whose frames were handed over (`take_done`).
    handed: Vec<bool>,
    pub unseen: Vec<bool>,
    /// Why it stopped, when it failed (the displays are put back).
    pub failure: Option<String>,
}

impl Capture {
    /// A capture of displays of `sizes` pixels (named `names`).
    #[cfg(test)]
    pub fn new(sizes: Vec<(u32, u32)>, names: Vec<String>, timing: Timing) -> Capture {
        Capture::with_light(sizes, names, timing, false)
    }

    /// The same, and with `light` each display's flat fields after its
    /// stripes (`patterns::light_sequence`) for the brightness and colour
    /// match. The first display's white again comes last of all, so the
    /// camera's exposure is checked across the whole capture.
    pub fn with_light(
        sizes: Vec<(u32, u32)>,
        names: Vec<String>,
        timing: Timing,
        light: bool,
    ) -> Capture {
        let mut todo = Vec::new();
        let n = sizes.len();
        for (d, size) in sizes.iter().enumerate() {
            todo.extend(sequence(*size).into_iter().map(|p| (d, p)));
            if light {
                todo.extend(
                    light_sequence()
                        .into_iter()
                        .filter(|p| !(d == 0 && n > 1 && *p == Pattern::Again))
                        .map(|p| (d, p)),
                );
            }
        }
        if light && n > 1 {
            todo.push((0, Pattern::Again));
        }
        let n = sizes.len();
        Capture {
            sizes,
            names,
            timing,
            todo,
            at: 0,
            phase: Phase::NotStarted { since: None },
            reference: None,
            floor: None,
            cache: None,
            white_changed: 0.0,
            captures: vec![Captures::default(); n],
            handed: vec![false; n],
            unseen: vec![false; n],
            failure: None,
        }
    }

    pub fn is_over(&self) -> bool {
        matches!(self.phase, Phase::Finished | Phase::Cancelled)
    }

    pub fn finished(&self) -> bool {
        self.phase == Phase::Finished
    }

    /// The camera's noise floor (block means' levels), once measured.
    pub fn noise_floor(&self) -> Option<f32> {
        self.floor
    }

    /// Stop, and put the displays back.
    pub fn cancel(&mut self, displays: &mut dyn Displays) {
        if !self.is_over() {
            displays.restore();
            self.phase = Phase::Cancelled;
        }
    }

    /// Stop with `words`, and put the displays back.
    pub fn fail(&mut self, displays: &mut dyn Displays, words: String) {
        log::warn!("align: {words}");
        self.failure = Some(words);
        self.cancel(displays);
    }

    /// The displays whose sequences are done and whose frames haven't been
    /// handed over yet: their frames, moved out.
    pub fn take_done(&mut self) -> Vec<(usize, Captures)> {
        let mut out = Vec::new();
        for d in 0..self.sizes.len() {
            let done = self.finished()
                || !self.todo[self.at.min(self.todo.len())..]
                    .iter()
                    .any(|t| t.0 == d);
            if done && !self.handed[d] {
                self.handed[d] = true;
                out.push((d, std::mem::take(&mut self.captures[d])));
            }
        }
        out
    }

    fn name(&self, d: usize) -> &str {
        self.names.get(d).map_or("A display", |n| n.as_str())
    }

    fn progress(&self) -> Progress {
        let of = self.todo.len();
        let words = match (&self.phase, &self.failure) {
            (Phase::Finished, _) => "Captured.".into(),
            (Phase::Cancelled, Some(f)) => format!("{f} The displays are back as they were."),
            (Phase::Cancelled, None) => "Cancelled: the displays are back as they were.".into(),
            _ => match self.todo.get(self.at) {
                Some((d, p)) => format!("{}: {}", self.name(*d), p.words(self.sizes[*d])),
                None => String::new(),
            },
        };
        Progress {
            done: self.at.min(of),
            of,
            words,
            finished: self.phase == Phase::Finished,
            cancelled: self.phase == Phase::Cancelled,
        }
    }

    /// Ask the displays for the current picture (or finish).
    fn ask(&mut self, now: Instant, displays: &mut dyn Displays) {
        match self.todo.get(self.at) {
            Some((d, p)) => {
                displays.show(*d, *p);
                self.phase = Phase::Showing { since: now };
            }
            None => {
                displays.restore();
                self.phase = Phase::Finished;
            }
        }
    }

    /// Move on past the current picture, skipping what `skip` says.
    fn next(
        &mut self,
        now: Instant,
        displays: &mut dyn Displays,
        skip: impl Fn(&(usize, Pattern)) -> bool,
    ) {
        self.at += 1;
        while self.todo.get(self.at).is_some_and(&skip) {
            self.at += 1;
        }
        self.ask(now, displays);
    }

    /// The camera's latest frame and its blocks (made once per frame).
    fn latest(&mut self, camera: &dyn Camera) -> Option<(u64, Frame, Blocks)> {
        let (n, f) = camera.latest()?;
        match &self.cache {
            Some((m, b)) if *m == n => Some((n, f, b.clone())),
            _ => {
                let b = Blocks::of(&f);
                self.cache = Some((n, b.clone()));
                Some((n, f, b))
            }
        }
    }

    /// The least change of a block that counts.
    fn level(&self) -> f32 {
        (self.timing.noise as f32).max(3.0 * self.floor.unwrap_or(0.0))
    }

    /// Go on as far as `now` allows. Call it often (each pass of the app's
    /// loop, or a test's tick).
    pub fn step(
        &mut self,
        now: Instant,
        camera: &dyn Camera,
        displays: &mut dyn Displays,
    ) -> Progress {
        if let Phase::NotStarted { since } = self.phase {
            // What the camera sees before anything is shown (the show's
            // picture): the first picture waits for a change from it. A
            // camera just opened may have sent nothing yet: wait for it.
            let since = since.unwrap_or(now);
            match self.latest(camera) {
                Some((_, _, b)) => {
                    self.reference = Some(b);
                    self.ask(now, displays);
                }
                None if now >= since + self.timing.camera_wait => {
                    self.fail(displays, "The camera sent no picture.".into());
                }
                None => self.phase = Phase::NotStarted { since: Some(since) },
            }
            return self.progress();
        }
        // A few transitions can happen in one step.
        for _ in 0..6 {
            match self.phase.clone() {
                Phase::NotStarted { .. } | Phase::Finished | Phase::Cancelled => break,
                Phase::Showing { since } => {
                    if displays.shown() {
                        self.phase = Phase::Changing { since: now };
                    } else {
                        if now >= since + self.timing.show_wait {
                            let d = self.todo[self.at].0;
                            let words = format!(
                                "{} didn't show its pattern within {} s: is its window drawing?",
                                self.name(d),
                                self.timing.show_wait.as_secs()
                            );
                            self.fail(displays, words);
                        }
                        break;
                    }
                }
                Phase::Changing { since } => {
                    let Some((d, p)) = self.todo.get(self.at).copied() else {
                        self.ask(now, displays);
                        continue;
                    };
                    let level = self.level();
                    let latest = self.latest(camera);
                    let changed = match (&latest, &self.reference) {
                        // No picture to change from.
                        (_, None) => true,
                        (Some((_, _, b)), Some(r)) => {
                            let share = b.changed(r, level);
                            let need = if p == Pattern::White {
                                0.002
                            } else {
                                (0.25 * self.white_changed).max(0.001)
                            };
                            share >= need
                        }
                        (None, Some(_)) => false,
                    };
                    let wait = if p == Pattern::White {
                        self.timing.first_wait
                    } else {
                        self.timing.stripe_wait
                    };
                    let settle = |changed| Phase::Settling {
                        since: now,
                        until: now + self.timing.latency,
                        after: None,
                        changed,
                        first: None,
                    };
                    if changed {
                        self.phase = settle(true);
                    } else if now >= since + wait {
                        if p == Pattern::White {
                            // Never seen: skip the rest of this display.
                            self.unseen[d] = true;
                            self.next(now, displays, |t| t.0 == d);
                            break;
                        }
                        self.phase = settle(false);
                    } else {
                        break;
                    }
                }
                Phase::Settling {
                    since,
                    until,
                    after,
                    changed,
                    first,
                } => {
                    if now < until {
                        break;
                    }
                    let latest = self.latest(camera);
                    let Some(after) = after else {
                        self.phase = Phase::Settling {
                            since,
                            until,
                            after: Some(latest.as_ref().map_or(0, |(n, _, _)| *n)),
                            changed,
                            first,
                        };
                        continue;
                    };
                    let newest = first.as_ref().map_or(after, |(n, _)| *n);
                    let Some((n, frame, blocks)) = latest.filter(|(n, _, _)| *n > newest) else {
                        if now >= until + self.timing.camera_wait {
                            let words = "The camera stopped sending pictures.".to_string();
                            self.fail(displays, words);
                        }
                        break;
                    };
                    // Settled: two frames in a row alike (or waited long
                    // enough for it).
                    let alike = first
                        .as_ref()
                        .is_some_and(|(_, b)| blocks.changed(b, self.level()) <= ALIKE);
                    let tired = first.is_some() && now >= since + self.timing.stripe_wait;
                    if !(alike || tired) {
                        self.phase = Phase::Settling {
                            since,
                            until,
                            after: Some(after),
                            changed,
                            first: Some((n, blocks)),
                        };
                        break;
                    }
                    if self.floor.is_none()
                        && let Some((_, b)) = &first
                    {
                        // Two frames of the first picture (black): the
                        // camera's noise.
                        self.floor = Some(blocks.floor(b));
                    }
                    let (d, p) = self.todo[self.at];
                    if p == Pattern::White {
                        let level = self.level();
                        self.white_changed = self
                            .reference
                            .as_ref()
                            .map_or(1.0, |r| blocks.changed(r, level));
                    }
                    // Colour only where the light match reads it (a stripe
                    // picture's would triple what is kept).
                    let frame = match p {
                        Pattern::Stripes { .. } => frame.grey(),
                        _ => frame,
                    };
                    self.captures[d].frames.insert(p, frame);
                    self.reference = Some(blocks);
                    // An inverse that changed nothing: its stripes are too
                    // fine to see, and so are the finer ones of that axis.
                    match p {
                        Pattern::Stripes {
                            axis,
                            inverse: true,
                            ..
                        } if !changed => self.next(now, displays, |t| {
                            t.0 == d && matches!(t.1, Pattern::Stripes { axis: a, .. } if a == axis)
                        }),
                        _ => self.next(now, displays, |_| false),
                    }
                }
            }
        }
        self.progress()
    }
}

#[cfg(test)]
mod tests {
    use super::super::patterns::Axis;
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    /// What the fake displays were asked, shared with the fake camera.
    #[derive(Default)]
    struct Shared {
        /// The current picture: (display, pattern), None when restored.
        showing: Option<(usize, Pattern)>,
        /// How many frames until what is shown is presented.
        upload: u32,
        asked: Vec<(usize, Pattern)>,
        restored: u32,
        /// Never present anything (a window that doesn't draw).
        stuck: bool,
    }

    struct FakeDisplays(Rc<RefCell<Shared>>);

    impl Displays for FakeDisplays {
        fn show(&mut self, which: usize, pattern: Pattern) {
            let mut s = self.0.borrow_mut();
            s.showing = Some((which, pattern));
            s.upload = 2;
            s.asked.push((which, pattern));
        }
        fn shown(&self) -> bool {
            let s = self.0.borrow();
            s.upload == 0 && !s.stuck
        }
        fn restore(&mut self) {
            let mut s = self.0.borrow_mut();
            s.showing = None;
            s.restored += 1;
        }
    }

    /// The level a picture shows as: display `blind` is never seen, stripes
    /// from bit `blur_from` on look grey.
    fn level(p: Option<(usize, Pattern)>, blind: Option<usize>, blur_from: u8) -> u8 {
        // (Black is 20, not 0, so a noisy camera's grain isn't clipped.)
        match p {
            None => 20,
            Some((d, _)) if Some(d) == blind => 20,
            Some((_, Pattern::Black)) => 20,
            Some((d, Pattern::White | Pattern::Again)) => 200 + d as u8,
            Some((d, Pattern::Flat([r, g, b]))) => 60 + d as u8 + (r / 3 + g / 2 + b / 10) / 2,
            Some((_, Pattern::Stripes { bit, .. })) if bit >= blur_from => 100,
            Some((d, Pattern::Stripes { axis, bit, inverse })) => {
                (30 + d * 70) as u8 + bit * 6 + inverse as u8 * 40 + (axis == Axis::Rows) as u8
            }
        }
    }

    /// A number in 0..1 from `seed`.
    fn hash01(seed: u64) -> f64 {
        let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
    }

    /// A camera that sees what was shown `latency` frames ago, as a 64 × 32
    /// frame of that picture's level, with `noise` levels of grain.
    struct FakeCamera {
        /// The level each frame shows.
        seen: Vec<u8>,
        latency: usize,
        noise: f64,
        /// It sends nothing until it has this many frames.
        silent: usize,
    }

    impl Camera for FakeCamera {
        fn latest(&self) -> Option<(u64, Frame)> {
            let n = self.seen.len();
            if n == 0 || n <= self.silent {
                return None;
            }
            let v = self.seen[n.saturating_sub(1 + self.latency)] as f64;
            let luma = (0..64 * 32u64)
                .map(|i| {
                    let g = (hash01(n as u64 * 100_000 + i * 2)
                        + hash01(n as u64 * 100_000 + i * 2 + 1)
                        - 1.0)
                        * self.noise
                        * 6f64.sqrt();
                    (v + g).round().clamp(0.0, 255.0) as u8
                })
                .collect();
            Some((n as u64, Frame::new(64, 32, luma)))
        }
    }

    /// The mean level of a frame.
    fn mean(f: &Frame) -> f64 {
        f.luma.iter().map(|v| *v as f64).sum::<f64>() / f.luma.len() as f64
    }

    struct Run {
        latency: usize,
        blind: Option<usize>,
        blur_from: u8,
        stop_after: Option<usize>,
        /// The level the camera sees before anything is shown (the show).
        before: u8,
        /// Ticks before the camera sends its first frame.
        silent: usize,
        noise: f64,
        timing: Timing,
    }

    impl Default for Run {
        fn default() -> Self {
            Run {
                latency: 1,
                blind: None,
                blur_from: 99,
                stop_after: None,
                before: 0,
                silent: 0,
                noise: 0.0,
                timing: Timing::default(),
            }
        }
    }

    /// Run a capture of `sizes` with the fakes, a frame every 33 ms, until
    /// it is over; returns the capture, the shared state and the progress.
    fn run(sizes: Vec<(u32, u32)>, r: Run) -> (Capture, Rc<RefCell<Shared>>, Vec<Progress>) {
        let shared = Rc::new(RefCell::new(Shared::default()));
        let mut displays = FakeDisplays(shared.clone());
        let mut camera = FakeCamera {
            seen: Vec::new(),
            latency: r.latency,
            noise: r.noise,
            silent: r.silent,
        };
        let names = (0..sizes.len())
            .map(|i| format!("Display {}", i + 1))
            .collect();
        let mut c = Capture::new(sizes, names, r.timing);
        let start = Instant::now();
        let mut log = Vec::new();
        for tick in 0..20_000u32 {
            let now = start + Duration::from_millis(33 * tick as u64);
            let level_now = {
                let mut s = shared.borrow_mut();
                s.upload = s.upload.saturating_sub(1);
                if s.asked.is_empty() && s.restored == 0 {
                    r.before
                } else {
                    level(s.showing, r.blind, r.blur_from)
                }
            };
            camera.seen.push(level_now);
            log.push(c.step(now, &camera, &mut displays));
            if r.stop_after == Some(tick as usize) {
                c.cancel(&mut displays);
            }
            if c.is_over() {
                break;
            }
        }
        (c, shared, log)
    }

    /// Every frame taken is of its own picture (its mean within `tol` of
    /// its level).
    fn each_of_its_own(c: &Capture, sizes: &[(u32, u32)], tol: f64) {
        for (d, size) in sizes.iter().enumerate() {
            let seq = sequence(*size);
            assert_eq!(c.captures[d].frames.len(), seq.len(), "display {d}");
            for p in seq {
                let got = mean(&c.captures[d].frames[&p]);
                let want = level(Some((d, p)), None, 99) as f64;
                assert!(
                    (got - want).abs() <= tol,
                    "display {d} {p:?}: {got} not {want}"
                );
            }
        }
    }

    #[test]
    fn each_frame_taken_is_of_its_own_picture_after_the_camera_caught_up() {
        // A camera 5 frames behind: a frame taken on a timer would be of the
        // picture before.
        let sizes = vec![(64, 32), (32, 16)];
        let (c, shared, _) = run(
            sizes.clone(),
            Run {
                latency: 5,
                ..Run::default()
            },
        );
        assert!(c.finished());
        assert_eq!(shared.borrow().restored, 1, "put back once, at the end");
        assert!(shared.borrow().showing.is_none());
        each_of_its_own(&c, &sizes, 0.0);
        assert_eq!(c.unseen, vec![false, false]);
    }

    /// The very first picture (black) waits for the camera to leave the
    /// show's picture, though the camera is later than the latency
    /// allowance (here 20 frames, 660 ms, against 200 ms; the show's picture
    /// stays settled all that time). Before, the first picture had nothing
    /// to change from and its frame was of the show.
    #[test]
    fn the_first_picture_waits_for_the_camera_to_leave_the_shows_picture() {
        let sizes = vec![(64, 32)];
        let (c, _, _) = run(
            sizes.clone(),
            Run {
                latency: 20,
                before: 128,
                ..Run::default()
            },
        );
        assert!(c.finished());
        each_of_its_own(&c, &sizes, 0.0);
    }

    /// A camera just opened, that sends nothing for its first half second,
    /// then the show's picture for longer than the allowance: the first
    /// picture still waits for a change from the show's picture (before,
    /// with no frame at the first step, it had nothing to change from).
    #[test]
    fn a_camera_slow_to_send_its_first_frame_is_waited_for() {
        let sizes = vec![(64, 32)];
        let (c, shared, _) = run(
            sizes.clone(),
            Run {
                latency: 30,
                before: 128,
                silent: 15,
                ..Run::default()
            },
        );
        assert!(c.finished());
        // Nothing was asked of the displays until the camera's first frame.
        assert!(!shared.borrow().asked.is_empty());
        each_of_its_own(&c, &sizes, 0.0);
    }

    /// A noisy, high-gain camera (grain of 12 levels a pixel): nothing is
    /// taken as changed by noise alone (the floor is measured and the
    /// threshold rises over it), and every frame is still of its picture.
    #[test]
    fn a_noisy_camera_neither_fools_the_change_nor_the_settle() {
        let sizes = vec![(64, 32), (64, 32)];
        let (c, _, _) = run(
            sizes.clone(),
            Run {
                latency: 3,
                before: 60,
                noise: 12.0,
                ..Run::default()
            },
        );
        assert!(c.finished());
        let floor = c.noise_floor().expect("measured");
        assert!(floor > 3.0 && floor < 20.0, "floor {floor}");
        each_of_its_own(&c, &sizes, 2.0);
        assert_eq!(c.unseen, vec![false, false]);
    }

    /// With a noisy camera, a projector it can't see is still named: the
    /// noise never counts as its white.
    #[test]
    fn a_noisy_camera_doesnt_make_an_unseen_projector_seen() {
        let (c, _, _) = run(
            vec![(64, 32), (64, 32)],
            Run {
                blind: Some(1),
                noise: 12.0,
                ..Run::default()
            },
        );
        assert!(c.finished());
        assert_eq!(c.unseen, vec![false, true]);
    }

    #[test]
    fn a_projector_the_camera_cant_see_is_named_and_skipped() {
        let (c, shared, _) = run(
            vec![(64, 32), (64, 32), (64, 32)],
            Run {
                blind: Some(1),
                ..Run::default()
            },
        );
        assert!(c.finished());
        assert_eq!(c.unseen, vec![false, true, false]);
        assert!(!c.captures[1].frames.contains_key(&Pattern::White));
        assert!(c.captures[1].frames.len() <= 1, "its black at most");
        assert_eq!(c.captures[2].frames.len(), sequence((64, 32)).len());
        // Display 2 was shown its black and white and nothing more.
        let asked: Vec<Pattern> = shared
            .borrow()
            .asked
            .iter()
            .filter(|(d, _)| *d == 1)
            .map(|(_, p)| *p)
            .collect();
        assert_eq!(asked, vec![Pattern::Black, Pattern::White]);
    }

    #[test]
    fn stripes_too_fine_to_see_end_their_axis_without_waiting_for_each() {
        // 1024 wide: 10 bits a way; from bit 6 on they look grey.
        let (c, _, _) = run(
            vec![(1024, 1024)],
            Run {
                blur_from: 6,
                ..Run::default()
            },
        );
        assert!(c.finished());
        let f = &c.captures[0].frames;
        for axis in [Axis::Columns, Axis::Rows] {
            let bits: Vec<u8> = f
                .keys()
                .filter_map(|p| match p {
                    Pattern::Stripes {
                        axis: a,
                        bit,
                        inverse: true,
                    } if *a == axis => Some(*bit),
                    _ => None,
                })
                .collect();
            // Bit 6's inverse was taken (after its wait) and nothing finer.
            assert_eq!(bits.iter().max(), Some(&6), "{axis:?}: {bits:?}");
        }
    }

    /// Each display's frames are handed over once its sequence is done, and
    /// only then.
    #[test]
    fn a_displays_frames_are_handed_over_when_its_sequence_ends() {
        let shared = Rc::new(RefCell::new(Shared::default()));
        let mut displays = FakeDisplays(shared.clone());
        let mut camera = FakeCamera {
            seen: Vec::new(),
            latency: 1,
            noise: 0.0,
            silent: 0,
        };
        let names = vec!["A".to_string(), "B".to_string()];
        let mut c = Capture::new(vec![(64, 32), (64, 32)], names, Timing::default());
        let start = Instant::now();
        let mut handed = Vec::new();
        for tick in 0..20_000u64 {
            let l = {
                let mut s = shared.borrow_mut();
                s.upload = s.upload.saturating_sub(1);
                level(s.showing, None, 99)
            };
            camera.seen.push(l);
            c.step(
                start + Duration::from_millis(33 * tick),
                &camera,
                &mut displays,
            );
            for (d, cap) in c.take_done() {
                // Handed over while the other is still to come (A), or at
                // the end (B), whole.
                assert_eq!(cap.frames.len(), sequence((64, 32)).len());
                handed.push((d, c.is_over()));
            }
            if c.is_over() {
                break;
            }
        }
        assert_eq!(handed, vec![(0, false), (1, true)]);
        assert!(c.captures.iter().all(|cap| cap.frames.is_empty()));
    }

    /// A camera that stops sending frames: the capture stops after
    /// `camera_wait`, says so, and puts the displays back.
    #[test]
    fn a_camera_that_stops_sending_stops_the_capture_and_puts_the_displays_back() {
        let shared = Rc::new(RefCell::new(Shared::default()));
        let mut displays = FakeDisplays(shared.clone());
        // One frame, then nothing new.
        let camera = FakeCamera {
            seen: vec![0],
            latency: 0,
            noise: 0.0,
            silent: 0,
        };
        let mut c = Capture::new(vec![(64, 32)], vec!["Display 1".into()], Timing::default());
        let start = Instant::now();
        let mut last = None;
        for tick in 0..2000u64 {
            shared.borrow_mut().upload = 0;
            last = Some(c.step(
                start + Duration::from_millis(33 * tick),
                &camera,
                &mut displays,
            ));
            if c.is_over() {
                break;
            }
        }
        assert!(c.failure.is_some() && c.is_over() && !c.finished());
        assert_eq!(shared.borrow().restored, 1);
        assert!(shared.borrow().showing.is_none());
        let p = last.unwrap();
        assert!(
            p.cancelled && p.words.contains("stopped sending"),
            "{}",
            p.words
        );
    }

    /// Displays that never present the picture: the capture stops after
    /// `show_wait` with words naming the display, and puts them back.
    #[test]
    fn a_display_that_never_presents_stops_the_capture() {
        let shared = Rc::new(RefCell::new(Shared {
            stuck: true,
            ..Shared::default()
        }));
        let mut displays = FakeDisplays(shared.clone());
        let camera = FakeCamera {
            seen: vec![0, 0],
            latency: 0,
            noise: 0.0,
            silent: 0,
        };
        let mut c = Capture::new(vec![(64, 32)], vec!["Left".into()], Timing::default());
        let start = Instant::now();
        let mut ticks = 0;
        for tick in 0..2000u64 {
            ticks = tick;
            c.step(
                start + Duration::from_millis(33 * tick),
                &camera,
                &mut displays,
            );
            if c.is_over() {
                break;
            }
        }
        assert!(c.is_over() && !c.finished());
        let f = c.failure.clone().unwrap();
        assert!(f.contains("Left didn't show its pattern"), "{f}");
        assert!(ticks * 33 >= 5000, "it waited {} ms", ticks * 33);
        assert_eq!(shared.borrow().restored, 1);
    }

    #[test]
    fn cancelling_stops_at_once_and_puts_the_displays_back() {
        let (c, shared, log) = run(
            vec![(64, 32), (64, 32)],
            Run {
                stop_after: Some(40),
                ..Run::default()
            },
        );
        assert!(c.is_over() && !c.finished());
        let s = shared.borrow();
        assert_eq!(s.restored, 1);
        assert!(s.showing.is_none());
        let asked = s.asked.len();
        drop(s);
        assert!(log.last().is_some_and(|p| !p.finished));
        // Steps after cancelling ask for nothing.
        let mut displays = FakeDisplays(shared.clone());
        let mut c = c;
        let camera = FakeCamera {
            seen: vec![0],
            latency: 0,
            noise: 0.0,
            silent: 0,
        };
        let p = c.step(Instant::now(), &camera, &mut displays);
        assert!(p.cancelled);
        assert_eq!(shared.borrow().asked.len(), asked);
        assert_eq!(shared.borrow().restored, 1);
    }
}
